//! Expression lowering: one dispatcher over the [`ast::Expr`] alternatives plus
//! a helper per expression family.
//!
//! [`HirLowerer::lower_expr`] owns the outer node allocation; every helper below
//! returns either an [`HirExprKind`] or an already-allocated [`HirExprId`] so the
//! arena insertion order stays identical to the original single-pass chain.

use kor_base::{SymId, TextSpan};
use kor_syntax::{AstNode, SyntaxKind, ast};

use crate::hir::{HirElse, HirExpr, HirExprId, HirExprKind, HirPattern, HirSwitchArm, UnaryOp};

use super::{HirLowerer, binary_op, parse_byte_literal, parse_int, span_of};

impl HirLowerer<'_> {
    pub(super) fn lower_expr(&mut self, expression: &ast::Expr) -> HirExprId {
        let span = span_of(expression.syntax());
        if let Some(paren) = expression.paren_expr() {
            return self.expr_or_missing(paren.expr(), span);
        }
        let kind = self.lower_expr_kind(expression, span);
        self.module.exprs.alloc(HirExpr { span, kind })
    }

    /// Routes one [`ast::Expr`] node to the helper that owns its family. Every
    /// alternative is a distinct syntax kind, so a node matches exactly once.
    fn lower_expr_kind(&mut self, expression: &ast::Expr, span: TextSpan) -> HirExprKind {
        if let Some(literal) = expression.literal() {
            return self.lower_literal(&literal, span);
        }
        if let Some(identifier) = expression.ident_ref() {
            return HirExprKind::LocalRef(self.name_of(identifier.ident()));
        }
        if let Some(dot) = expression.dot_variant() {
            return HirExprKind::DotVariant(self.name_of(dot.name()));
        }
        if expression.this_expr().is_some() {
            return HirExprKind::This;
        }
        if let Some(prefix) = expression.prefix_expr() {
            return self.lower_prefix(&prefix, span);
        }
        if let Some(binary) = expression.binary_expr() {
            return self.lower_binary(&binary, span);
        }
        if let Some(tuple) = expression.tuple_expr() {
            return HirExprKind::Tuple(
                tuple
                    .exprs()
                    .map(|expression| self.lower_expr(&expression))
                    .collect(),
            );
        }
        if let Some(tuple_field) = expression.tuple_field_expr() {
            let base = self.expr_or_missing(tuple_field.base(), span);
            let index = tuple_field
                .index()
                .and_then(|token| token.text().parse::<u32>().ok())
                .unwrap_or(0);
            return HirExprKind::TupleField { base, index };
        }
        if let Some(call) = expression.call_expr() {
            return self.lower_call(&call, span);
        }
        if let Some(field) = expression.field_expr() {
            return self.lower_field_access(&field, span);
        }
        if let Some(deref) = expression.postfix_deref_expr() {
            let base = self.expr_or_missing(deref.base(), span);
            return HirExprKind::Deref(base);
        }
        if let Some(index_expr) = expression.index_expr() {
            return self.lower_index(&index_expr, span);
        }
        if let Some(range) = expression.range_expr() {
            return self.lower_range(&range, span);
        }
        if let Some(struct_lit) = expression.struct_lit_expr() {
            return self.lower_struct_lit(&struct_lit, span);
        }
        if let Some(array_lit) = expression.array_lit_expr() {
            return self.lower_array_lit(&array_lit, span);
        }
        if let Some(if_expr) = expression.if_expr() {
            return self.lower_if_kind(&if_expr);
        }
        if let Some(switch) = expression.switch_expr() {
            return self.lower_switch(&switch, span);
        }
        if let Some(while_expr) = expression.while_expr() {
            let cond = self.expr_or_missing(while_expr.cond(), span);
            let body = self.block_or_empty(while_expr.body(), span);
            return HirExprKind::While { cond, body };
        }
        if let Some(loop_expr) = expression.loop_expr() {
            let body = self.block_or_empty(loop_expr.body(), span);
            return HirExprKind::Loop { body };
        }
        if let Some(for_expr) = expression.for_expr() {
            return self.lower_for(&for_expr, span);
        }
        if let Some(throw) = expression.throw_expr() {
            let value = self.expr_or_missing(throw.value(), span);
            return HirExprKind::Throw(value);
        }
        if let Some(catch) = expression.catch_expr() {
            let expr = self.expr_or_missing(catch.expr(), span);
            let fallback = self.expr_or_missing(catch.fallback(), span);
            return HirExprKind::Catch { expr, fallback };
        }
        if let Some(inst) = expression.type_inst_expr() {
            let base = self.expr_or_missing(inst.base(), span);
            let type_args = inst
                .type_arg_list()
                .map(|list| self.generic_args(&list))
                .unwrap_or_default();
            return HirExprKind::TypeInst { base, type_args };
        }
        if let Some(raw) = expression.raw_block_expr() {
            let body = self.block_or_empty(raw.body(), span);
            return HirExprKind::RawBlock(body);
        }
        if let Some(block) = expression.block() {
            return HirExprKind::Block(self.lower_block(&block));
        }
        HirExprKind::Missing
    }

    fn lower_prefix(&mut self, prefix: &ast::PrefixExpr, span: TextSpan) -> HirExprKind {
        let op = prefix.op().map(|token| token.kind());
        let operand = self.expr_or_missing(prefix.operand(), span);
        match op {
            Some(SyntaxKind::Minus) => HirExprKind::Unary {
                op: UnaryOp::Neg,
                operand,
            },
            Some(SyntaxKind::Bang) => HirExprKind::Unary {
                op: UnaryOp::Not,
                operand,
            },
            Some(SyntaxKind::Tilde) => HirExprKind::Unary {
                op: UnaryOp::BitNot,
                operand,
            },
            Some(SyntaxKind::Move) => HirExprKind::Move(operand),
            Some(SyntaxKind::Inout) | Some(SyntaxKind::In) => HirExprKind::Inout(operand),
            Some(SyntaxKind::Try) => HirExprKind::Try(operand),
            _ => HirExprKind::Missing,
        }
    }

    fn lower_binary(&mut self, binary: &ast::BinaryExpr, span: TextSpan) -> HirExprKind {
        let left = self.expr_or_missing(binary.left(), span);
        let right = self.expr_or_missing(binary.right(), span);
        let op = binary.op().map(|token| token.kind());
        if op == Some(SyntaxKind::QuestionQuestion) {
            return HirExprKind::Coalesce {
                lhs: left,
                rhs: right,
            };
        }
        HirExprKind::Binary {
            op: binary_op(op),
            lhs: left,
            rhs: right,
        }
    }

    fn lower_call(&mut self, call: &ast::CallExpr, span: TextSpan) -> HirExprKind {
        let mut args = Vec::new();
        let mut arg_names = Vec::new();
        if let Some(list) = call.arg_list() {
            for arg in list.args() {
                arg_names.push(arg.name().map(|token| self.interner.intern(token.text())));
                args.push(self.expr_or_missing(arg.value(), span));
            }
        }
        let (callee, type_args) = self.split_type_inst(call.callee());
        let simple = callee
            .as_ref()
            .and_then(|callee| callee.ident_ref())
            .and_then(|identifier| identifier.ident())
            .map(|token| self.interner.intern(token.text()));
        if let Some(callee) = simple {
            return HirExprKind::Call {
                callee,
                type_args,
                args,
                arg_names,
            };
        }
        if let Some(field) = callee.as_ref().and_then(|callee| callee.field_expr()) {
            let receiver = self.expr_or_missing(field.base(), span);
            let method = self.name_of(field.name());
            return HirExprKind::MethodCall {
                receiver,
                method,
                type_args,
                args,
                arg_names,
            };
        }
        HirExprKind::Missing
    }

    fn lower_field_access(&mut self, field: &ast::FieldExpr, span: TextSpan) -> HirExprKind {
        let base = self.expr_or_missing(field.base(), span);
        let name = self.name_of(field.name());
        let is_lens = field
            .syntax()
            .children_with_tokens()
            .filter_map(|element| element.into_token())
            .any(|token| token.kind() == SyntaxKind::ColonColon);
        if is_lens {
            HirExprKind::FieldLens { base, field: name }
        } else {
            HirExprKind::FieldAccess { base, field: name }
        }
    }

    fn lower_for(&mut self, for_expr: &ast::ForExpr, span: TextSpan) -> HirExprKind {
        let binding = self.name_of(for_expr.binding());
        let iterable = self.expr_or_missing(for_expr.iterable(), span);
        let body = self.block_or_empty(for_expr.body(), span);
        let is_meta = for_expr
            .syntax()
            .children_with_tokens()
            .filter_map(|element| element.into_token())
            .any(|token| token.kind() == SyntaxKind::Meta);
        if is_meta {
            HirExprKind::MetaFor {
                binding,
                iterable,
                body,
                span,
            }
        } else {
            HirExprKind::For {
                binding,
                iterable,
                body,
                span,
            }
        }
    }

    fn lower_switch(&mut self, switch: &ast::SwitchExpr, span: TextSpan) -> HirExprKind {
        let scrutinee = self.expr_or_missing(switch.scrutinee(), span);
        let arms = switch
            .switch_arms()
            .map(|arm| self.lower_switch_arm(&arm))
            .collect::<Vec<_>>();
        HirExprKind::Switch { scrutinee, arms }
    }

    fn lower_switch_arm(&mut self, arm: &ast::SwitchArm) -> HirSwitchArm {
        let span = span_of(arm.syntax());
        let patterns = arm
            .patterns()
            .map(|pattern| self.lower_pattern(&pattern))
            .collect::<Vec<_>>();
        let body = self.expr_or_missing(
            arm.syntax().children().filter_map(ast::Expr::cast).last(),
            span,
        );
        HirSwitchArm {
            patterns,
            body,
            span,
        }
    }

    fn lower_struct_lit(&mut self, struct_lit: &ast::StructLitExpr, span: TextSpan) -> HirExprKind {
        let type_name = match struct_lit.path() {
            Some(path) => self
                .interner
                .intern(path.syntax().text().to_string().trim()),
            None => self.interner.intern("<missing>"),
        };
        let fields = self.struct_field_inits(struct_lit, span);
        let type_args = struct_lit
            .type_arg_list()
            .map(|list| self.generic_args(&list))
            .unwrap_or_default();
        HirExprKind::StructLit {
            type_name,
            type_args,
            fields,
        }
    }

    /// Lowers explicit `name: value` initializers; a bare `name` shorthand becomes
    /// a local reference to the same symbol.
    fn struct_field_inits(
        &mut self,
        struct_lit: &ast::StructLitExpr,
        span: TextSpan,
    ) -> Vec<(SymId, HirExprId)> {
        struct_lit
            .struct_field_inits()
            .filter_map(|field| {
                let name = self.interner.intern(field.name()?.text());
                let value = match field.value() {
                    Some(expression) => self.lower_expr(&expression),
                    None => self.module.exprs.alloc(HirExpr {
                        span,
                        kind: HirExprKind::LocalRef(name),
                    }),
                };
                Some((name, value))
            })
            .collect()
    }

    fn lower_array_lit(&mut self, array_lit: &ast::ArrayLitExpr, span: TextSpan) -> HirExprKind {
        if array_lit.semicolon().is_none() {
            return HirExprKind::ArrayLit(
                array_lit
                    .exprs()
                    .map(|expression| self.lower_expr(&expression))
                    .collect(),
            );
        }
        let count = self.expr_or_missing(array_lit.repeat_count(), span);
        let value = self.expr_or_missing(array_lit.repeat_value(), span);
        HirExprKind::ArrayRepeat { value, count }
    }

    fn lower_index(&mut self, index_expr: &ast::IndexExpr, span: TextSpan) -> HirExprKind {
        let base = self.expr_or_missing(index_expr.base(), span);
        let index = self.expr_or_missing(index_expr.index(), span);
        let Some(range) = index_expr
            .index()
            .and_then(|expression| expression.range_expr())
        else {
            return HirExprKind::Index { base, index };
        };
        let op_start = range.op().map(|token| token.text_range().start());
        let first_start = range
            .start()
            .map(|expression| expression.syntax().text_range().start());
        let open_start = matches!((op_start, first_start), (Some(op), Some(first)) if first > op);
        let start_expr = if open_start { None } else { range.start() };
        let end_expr = if open_start {
            range.start()
        } else {
            range.end()
        };
        HirExprKind::SubSlice {
            base,
            start: start_expr.map(|expression| self.lower_expr(&expression)),
            end: end_expr.map(|expression| self.lower_expr(&expression)),
            inclusive: range.op().map(|token| token.kind()) == Some(SyntaxKind::DotDotEq),
        }
    }

    fn lower_range(&mut self, range: &ast::RangeExpr, span: TextSpan) -> HirExprKind {
        let inclusive = range.op().map(|token| token.kind()) == Some(SyntaxKind::DotDotEq);
        let start = self.expr_or_missing(range.start(), span);
        let end = self.expr_or_missing(range.end(), span);
        HirExprKind::Range {
            start,
            end,
            inclusive,
        }
    }

    fn lower_if(&mut self, if_expr: &ast::IfExpr) -> HirExprId {
        let span = span_of(if_expr.syntax());
        let id = self.module.exprs.alloc(HirExpr {
            span,
            kind: HirExprKind::Missing,
        });
        let kind = self.lower_if_kind(if_expr);
        self.module.exprs[id].kind = kind;
        id
    }

    fn lower_if_kind(&mut self, if_expr: &ast::IfExpr) -> HirExprKind {
        let span = span_of(if_expr.syntax());
        let then_block = self.block_or_empty(if_expr.then_branch(), span);
        let else_branch = if_expr
            .else_branch()
            .map(|branch| self.lower_else(&branch, span));
        if let Some(binding) = if_expr.if_const_binding() {
            let name = self.name_of(binding.name());
            let value = self.expr_or_missing(binding.value(), span);
            return HirExprKind::IfConst {
                name,
                value,
                then_block,
                else_branch,
            };
        }
        let cond = self.expr_or_missing(if_expr.cond(), span);
        if if_expr.meta().is_some() {
            return HirExprKind::IfMeta {
                cond,
                then_block,
                else_branch,
            };
        }
        HirExprKind::If {
            cond,
            then_block,
            else_branch,
        }
    }

    fn lower_else(&mut self, branch: &ast::ElseBranch, span: TextSpan) -> HirElse {
        if let Some(nested) = branch.if_expr() {
            return HirElse::If(self.lower_if(&nested));
        }
        HirElse::Block(self.block_or_empty(branch.block(), span))
    }

    fn lower_pattern(&mut self, pattern: &ast::Pattern) -> HirPattern {
        let span = span_of(pattern.syntax());
        if pattern.wildcard_pattern().is_some() {
            return HirPattern::Wildcard(span);
        }
        if let Some(range) = pattern.range_pattern() {
            return self.lower_range_pattern(&range, span);
        }
        if let Some(variant) = pattern.variant_pattern() {
            if let Some(lowered) = self.lower_variant_pattern(&variant, span) {
                return lowered;
            }
            return HirPattern::Wildcard(span);
        }
        if let Some(variant) = pattern.variant_fields_pattern() {
            if let Some(lowered) = self.lower_variant_fields_pattern(&variant, span) {
                return lowered;
            }
            return HirPattern::Wildcard(span);
        }
        if let Some(literal_pattern) = pattern.literal_pattern() {
            if let Some(lowered) = self.lower_literal_pattern(&literal_pattern, span) {
                return lowered;
            }
            return HirPattern::Wildcard(span);
        }
        if let Some(qual) = pattern.ident_pattern().and_then(|ident| ident.qual_ident()) {
            return self.lower_ident_pattern(&qual, span);
        }
        HirPattern::Wildcard(span)
    }

    fn lower_range_pattern(&mut self, range: &ast::RangePattern, span: TextSpan) -> HirPattern {
        let (start, _) = range
            .start()
            .map(|bound| self.pattern_bound_value(&bound))
            .unwrap_or((0, false));
        let (end, end_byte) = range
            .end()
            .map(|bound| self.pattern_bound_value(&bound))
            .unwrap_or((0, false));
        HirPattern::Range {
            start,
            end,
            inclusive: range.op().map(|token| token.kind()) == Some(SyntaxKind::DotDotEq),
            is_byte: end_byte,
            span,
        }
    }

    fn lower_variant_pattern(
        &mut self,
        variant: &ast::VariantPattern,
        span: TextSpan,
    ) -> Option<HirPattern> {
        let bindings = variant
            .pattern_bindings()
            .map(|binding| {
                let text = binding.name().map(|token| token.text().to_string());
                match text.as_deref() {
                    Some("_") | None => None,
                    Some(name) => Some(self.interner.intern(name)),
                }
            })
            .collect::<Vec<_>>();
        let path = variant.path();
        if let Some(dot) = path
            .as_ref()
            .and_then(|path| ast::DotVariant::cast(path.clone()))
            && let Some(name) = dot.name()
        {
            return Some(HirPattern::Variant {
                enum_name: None,
                variant: self.interner.intern(name.text()),
                bindings,
                named_fields: Vec::new(),
                has_rest: false,
                span,
            });
        }
        if let Some(qual) = path
            .as_ref()
            .and_then(|path| ast::QualIdent::cast(path.clone()))
        {
            let text = qual.syntax().text().to_string();
            if let Some((enum_name, variant)) = text.split_once('.') {
                return Some(HirPattern::Variant {
                    enum_name: Some(self.interner.intern(enum_name.trim())),
                    variant: self.interner.intern(variant.trim()),
                    bindings,
                    named_fields: Vec::new(),
                    has_rest: false,
                    span,
                });
            }
            return Some(HirPattern::Variant {
                enum_name: None,
                variant: self.interner.intern(text.trim()),
                bindings,
                named_fields: Vec::new(),
                has_rest: false,
                span,
            });
        }
        None
    }

    fn lower_variant_fields_pattern(
        &mut self,
        variant: &ast::VariantFieldsPattern,
        span: TextSpan,
    ) -> Option<HirPattern> {
        let fields = variant.variant_pattern_fields();
        let mut named_fields = Vec::new();
        let mut has_rest = false;
        if let Some(fields) = fields {
            has_rest = fields.dot_dot().is_some();
            for field in fields.variant_pattern_fields() {
                let Some(field_token) = field.field() else {
                    continue;
                };
                let field_sym = self.interner.intern(field_token.text());
                let binding = match field.binding() {
                    Some(token) if token.text() == "_" => None,
                    Some(token) => Some(self.interner.intern(token.text())),
                    None => Some(field_sym),
                };
                named_fields.push((field_sym, binding));
            }
        }
        let path = variant.path();
        if let Some(dot) = path
            .as_ref()
            .and_then(|path| ast::DotVariant::cast(path.clone()))
            && let Some(name) = dot.name()
        {
            return Some(HirPattern::Variant {
                enum_name: None,
                variant: self.interner.intern(name.text()),
                bindings: Vec::new(),
                named_fields,
                has_rest,
                span,
            });
        }
        if let Some(qual) = path
            .as_ref()
            .and_then(|path| ast::QualIdent::cast(path.clone()))
        {
            let text = qual.syntax().text().to_string();
            if let Some((enum_name, variant)) = text.split_once('.') {
                return Some(HirPattern::Variant {
                    enum_name: Some(self.interner.intern(enum_name.trim())),
                    variant: self.interner.intern(variant.trim()),
                    bindings: Vec::new(),
                    named_fields,
                    has_rest,
                    span,
                });
            }
            return Some(HirPattern::Variant {
                enum_name: None,
                variant: self.interner.intern(text.trim()),
                bindings: Vec::new(),
                named_fields,
                has_rest,
                span,
            });
        }
        None
    }

    fn lower_literal_pattern(
        &mut self,
        literal_pattern: &ast::LiteralPattern,
        span: TextSpan,
    ) -> Option<HirPattern> {
        if let Some(bound) = literal_pattern
            .syntax()
            .children()
            .find_map(ast::PatternBound::cast)
        {
            let (value, is_byte) = self.pattern_bound_value(&bound);
            return Some(if is_byte {
                HirPattern::ByteLit(value as u8, span)
            } else {
                HirPattern::IntLit(value, span)
            });
        }
        let literal = literal_pattern.literal()?;
        if literal.true_().is_some() {
            return Some(HirPattern::BoolLit(true, span));
        }
        if literal.false_().is_some() {
            return Some(HirPattern::BoolLit(false, span));
        }
        if let Some(token) = literal.int_number() {
            return Some(HirPattern::IntLit(
                parse_int(token.text()).unwrap_or(0),
                span,
            ));
        }
        if let Some(token) = literal.byte_lit() {
            return Some(HirPattern::ByteLit(parse_byte_literal(token.text()), span));
        }
        if let Some(token) = literal.string() {
            let text = token.text();
            let inner = text
                .strip_prefix('"')
                .and_then(|text| text.strip_suffix('"'))
                .unwrap_or(text);
            return Some(HirPattern::StrLit(inner.to_string(), span));
        }
        None
    }

    fn lower_ident_pattern(&mut self, qual: &ast::QualIdent, span: TextSpan) -> HirPattern {
        let text = qual.syntax().text().to_string();
        let parts = text
            .split('.')
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>();
        match parts.as_slice() {
            [name] => HirPattern::Ident(self.interner.intern(name), span),
            [enum_name, variant] => HirPattern::Variant {
                enum_name: Some(self.interner.intern(enum_name)),
                variant: self.interner.intern(variant),
                bindings: Vec::new(),
                named_fields: Vec::new(),
                has_rest: false,
                span,
            },
            _ => HirPattern::Wildcard(span),
        }
    }

    fn pattern_bound_value(&mut self, bound: &ast::PatternBound) -> (i128, bool) {
        let negative = bound.minus().is_some();
        if let Some(token) = bound.int_number() {
            let magnitude = parse_int(token.text()).unwrap_or(0);
            return (if negative { -magnitude } else { magnitude }, false);
        }
        if let Some(token) = bound.byte_lit() {
            let value = i128::from(parse_byte_literal(token.text()));
            return (if negative { -value } else { value }, true);
        }
        (0, false)
    }

    fn lower_literal(&mut self, literal: &ast::Literal, span: TextSpan) -> HirExprKind {
        if let Some(token) = literal.int_number() {
            HirExprKind::IntLit(parse_int(token.text()).unwrap_or(0))
        } else if let Some(token) = literal.byte_lit() {
            HirExprKind::ByteLit(parse_byte_literal(token.text()))
        } else if let Some(token) = literal.float_number() {
            HirExprKind::FloatLit(super::parse_float(token.text()).unwrap_or(0.0))
        } else if literal.true_().is_some() {
            HirExprKind::BoolLit(true)
        } else if literal.false_().is_some() {
            HirExprKind::BoolLit(false)
        } else if let Some(token) = literal.string() {
            let text = token.text();
            let bytes = crate::hir::decode_string_literal(text)
                .unwrap_or_else(|_| text.trim_matches('"').as_bytes().to_vec());
            HirExprKind::StringLit {
                text: self.interner.intern(text),
                bytes,
            }
        } else if literal.null().is_some() || literal.undefined().is_some() {
            HirExprKind::Null
        } else {
            let _ = span;
            HirExprKind::Missing
        }
    }
}
