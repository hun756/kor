#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used))]

//! Item-tree, `.kri` interface summaries, and arena-backed HIR.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use kor_base::{Arena, ContentHash, FileId, Idx, Interner, SymId, TextSpan};
use kor_syntax::{AstNode, NodeOrToken, SyntaxKind, ast};

pub const PROFILE_NATIVE: u32 = 1 << 0;
pub const PROFILE_GPU: u32 = 1 << 1;
pub const PROFILE_WASM: u32 = 1 << 2;
pub const PROFILE_FREESTANDING: u32 = 1 << 3;

#[derive(Debug, Copy, Clone, PartialEq, Eq, Default)]
pub struct ProfileSet(pub u32);

impl ProfileSet {
    pub const fn native() -> Self {
        Self(PROFILE_NATIVE)
    }

    pub const fn contains(self, flag: u32) -> bool {
        self.0 & flag != 0
    }

    pub fn insert(&mut self, flag: u32) {
        self.0 |= flag;
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Visibility {
    Export,
    Internal,
    Private,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum ParamMode {
    In,
    Inout,
    Move,
    Out,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeRefSummary {
    pub name: String,
    pub pointer: bool,
    pub optional: bool,
    pub array: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParamSig {
    pub name: SymId,
    pub mode: ParamMode,
    pub ty: TypeRefSummary,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EffectRowSummary {
    pub allowed: BTreeSet<SymId>,
    pub forbidden: BTreeSet<SymId>,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum TypeDeclKind {
    Struct,
    Class,
    LinearClass,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldDeclSummary {
    pub visibility: Visibility,
    pub name: SymId,
    pub ty: TypeRefSummary,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeDeclSummary {
    pub name: SymId,
    pub kind: TypeDeclKind,
    pub visibility: Visibility,
    pub fields: Vec<FieldDeclSummary>,
    pub span: TextSpan,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumDeclSummary {
    pub name: SymId,
    pub visibility: Visibility,
    pub backing_ty: Option<TypeRefSummary>,
    pub variants: Vec<SymId>,
    pub span: TextSpan,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportItemSummary {
    pub path: String,
    pub alias: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuncSigItem {
    pub name: SymId,
    pub visibility: Visibility,
    pub params: Vec<ParamSig>,
    pub ret_ty: Option<TypeRefSummary>,
    pub effects: EffectRowSummary,
    pub is_raw: bool,
    pub profiles: ProfileSet,
    pub span: TextSpan,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemTree {
    pub module_path: Option<Vec<SymId>>,
    pub profiles: ProfileSet,
    pub imports: Vec<ImportItemSummary>,
    pub types: Vec<TypeDeclSummary>,
    pub enums: Vec<EnumDeclSummary>,
    pub functions: Vec<FuncSigItem>,
    pub hash: ContentHash,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportFuncSummary {
    pub name: SymId,
    pub params: Vec<TypeRefSummary>,
    pub ret_ty: Option<TypeRefSummary>,
    pub effects: EffectRowSummary,
    pub span: TextSpan,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KriInterface {
    pub module_path: Option<Vec<SymId>>,
    pub profiles: ProfileSet,
    pub exported_functions: Vec<ExportFuncSummary>,
    pub exported_types: Vec<TypeDeclSummary>,
    pub exported_enums: Vec<EnumDeclSummary>,
    pub kri_hash: ContentHash,
}

pub type HirExprId = Idx<HirExpr>;
pub type HirStmtId = Idx<HirStmt>;
pub type HirFuncId = Idx<HirFunc>;

#[derive(Debug, Clone, PartialEq)]
pub struct HirExpr {
    pub span: TextSpan,
    pub kind: HirExprKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum HirExprKind {
    IntLit(i128),
    BoolLit(bool),
    FloatLit(f64),
    StringLit(SymId),
    Null,
    LocalRef(SymId),
    Unary {
        op: UnaryOp,
        operand: HirExprId,
    },
    Binary {
        op: BinaryOp,
        lhs: HirExprId,
        rhs: HirExprId,
    },
    Call {
        callee: SymId,
        args: Vec<HirExprId>,
    },
    Deref(HirExprId),
    Move(HirExprId),
    Inout(HirExprId),
    StructLit {
        type_name: SymId,
        fields: Vec<(SymId, HirExprId)>,
    },
    FieldAccess {
        base: HirExprId,
        field: SymId,
    },
    Try(HirExprId),
    Throw(HirExprId),
    Catch {
        expr: HirExprId,
        fallback: HirExprId,
    },
    If {
        cond: HirExprId,
        then_block: HirBlock,
        else_branch: Option<HirElse>,
    },
    While {
        cond: HirExprId,
        body: HirBlock,
    },
    Block(HirBlock),
    Missing,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,
    Not,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    AddWrap,
    SubWrap,
    MulWrap,
    AddSat,
    SubSat,
    MulSat,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    Assign,
    AddAssign,
    SubAssign,
    MulAssign,
    DivAssign,
    Other,
}

#[derive(Debug, Clone, PartialEq)]
pub enum HirElse {
    If(HirExprId),
    Block(HirBlock),
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirBlock {
    pub span: TextSpan,
    pub stmts: Vec<HirStmtId>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirStmt {
    pub span: TextSpan,
    pub kind: HirStmtKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum HirStmtKind {
    Binding {
        is_mut: bool,
        name: SymId,
        ty: Option<TypeRefSummary>,
        init: HirExprId,
    },
    Return {
        value: Option<HirExprId>,
    },
    Guard {
        cond: HirExprId,
        else_block: HirBlock,
        span: TextSpan,
    },
    Defer {
        kind: DeferKind,
        body: HirExprId,
        span: TextSpan,
    },
    Expr {
        expr: HirExprId,
    },
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum DeferKind {
    Defer,
    Errdefer,
    Okdefer,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirFunc {
    pub name: SymId,
    pub params: Vec<ParamSig>,
    pub ret_ty: Option<TypeRefSummary>,
    pub effects: EffectRowSummary,
    pub is_raw: bool,
    pub visibility: Visibility,
    pub profiles: ProfileSet,
    pub body: HirBlock,
    pub span: TextSpan,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirTypeDecl {
    pub name: SymId,
    pub kind: TypeDeclKind,
    pub visibility: Visibility,
    pub fields: Vec<HirFieldDecl>,
    pub span: TextSpan,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirFieldDecl {
    pub name: SymId,
    pub ty: TypeRefSummary,
    pub visibility: Visibility,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirEnumDecl {
    pub name: SymId,
    pub visibility: Visibility,
    pub backing_ty: Option<TypeRefSummary>,
    pub variants: Vec<SymId>,
    pub span: TextSpan,
}

#[derive(Debug, Clone)]
pub struct HirModule {
    pub exprs: Arena<HirExpr>,
    pub stmts: Arena<HirStmt>,
    pub functions: Arena<HirFunc>,
    pub types: Arena<HirTypeDecl>,
    pub enums: Arena<HirEnumDecl>,
}

impl Default for HirModule {
    fn default() -> Self {
        Self {
            exprs: Arena::new(),
            stmts: Arena::new(),
            functions: Arena::new(),
            types: Arena::new(),
            enums: Arena::new(),
        }
    }
}

pub fn lower_cst_to_hir(
    _file: FileId,
    root: &ast::SourceFile,
    interner: &Interner,
) -> (ItemTree, KriInterface, HirModule) {
    let mut lowerer = HirLowerer {
        interner,
        module: HirModule::default(),
    };

    let module_profiles = root
        .module_decl()
        .map(|module| profile_of(module.attrs(), ProfileSet::native()))
        .unwrap_or_else(ProfileSet::native);
    let module_path = root
        .module_decl()
        .and_then(|module| module.path())
        .map(|path| {
            path.syntax()
                .text()
                .to_string()
                .split('.')
                .map(|part| interner.intern(part.trim()))
                .collect::<Vec<_>>()
        });
    let imports = root
        .import_decls()
        .map(|import| ImportItemSummary {
            path: import
                .path()
                .map(|path| path.syntax().text().to_string())
                .unwrap_or_default(),
            alias: import
                .as_()
                .and_then(|_| import.alias())
                .map(|token| token.text().to_string()),
        })
        .collect::<Vec<_>>();

    let mut types = Vec::new();
    let mut enums = Vec::new();
    let mut functions = Vec::new();
    for item in root.items() {
        if let Some(struct_decl) = item.struct_decl() {
            let summary = lowerer.lower_struct_decl(&struct_decl);
            types.push(summary);
        } else if let Some(class_decl) = item.class_decl() {
            let kind = if class_decl.linears().next().is_some() {
                TypeDeclKind::LinearClass
            } else {
                TypeDeclKind::Class
            };
            let summary = lowerer.lower_class_decl(kind, &class_decl);
            types.push(summary);
        } else if let Some(enum_decl) = item.enum_decl() {
            let summary = lowerer.lower_enum_decl(&enum_decl);
            enums.push(summary);
        } else if let Some(func) = item.func_decl() {
            let (summary, hir_func) = lowerer.lower_func(&func, module_profiles);
            functions.push(summary);
            lowerer.module.functions.alloc(hir_func);
        }
    }

    let item_hash = item_tree_hash(
        interner,
        module_path.as_deref(),
        module_profiles,
        &imports,
        &types,
        &enums,
        &functions,
    );
    let item_tree = ItemTree {
        module_path,
        profiles: module_profiles,
        imports,
        types,
        enums,
        functions,
        hash: item_hash,
    };
    let interface = kri_from_item_tree(&item_tree, interner);
    (item_tree, interface, lowerer.module)
}

pub fn kri_from_item_tree(item_tree: &ItemTree, interner: &Interner) -> KriInterface {
    let mut exported = item_tree
        .functions
        .iter()
        .filter(|function| function.visibility == Visibility::Export)
        .map(|function| ExportFuncSummary {
            name: function.name,
            params: function
                .params
                .iter()
                .map(|param| param.ty.clone())
                .collect(),
            ret_ty: function.ret_ty.clone(),
            effects: function.effects.clone(),
            span: function.span,
        })
        .collect::<Vec<_>>();
    exported.sort_by_key(|function| interner.resolve(function.name, str::to_string));
    let mut exported_types = item_tree
        .types
        .iter()
        .filter(|item| item.visibility == Visibility::Export)
        .cloned()
        .collect::<Vec<_>>();
    exported_types.sort_by_key(|item| interner.resolve(item.name, str::to_string));
    let mut exported_enums = item_tree
        .enums
        .iter()
        .filter(|item| item.visibility == Visibility::Export)
        .cloned()
        .collect::<Vec<_>>();
    exported_enums.sort_by_key(|item| interner.resolve(item.name, str::to_string));
    let kri_hash = interface_hash(
        interner,
        item_tree.module_path.as_deref(),
        item_tree.profiles,
        &exported,
        &exported_types,
        &exported_enums,
    );
    KriInterface {
        module_path: item_tree.module_path.clone(),
        profiles: item_tree.profiles,
        exported_functions: exported,
        exported_types,
        exported_enums,
        kri_hash,
    }
}

struct HirLowerer<'a> {
    interner: &'a Interner,
    module: HirModule,
}

impl HirLowerer<'_> {
    fn lower_struct_decl(&mut self, decl: &ast::StructDecl) -> TypeDeclSummary {
        let span = span_of(decl.syntax());
        let name = decl
            .name()
            .map(|token| self.interner.intern(token.text()))
            .unwrap_or_else(|| self.interner.intern("<missing>"));
        let visibility = visibility_of(decl.visibility());
        let fields = decl
            .field_decls()
            .map(|field| self.lower_field_decl(&field))
            .collect::<Vec<_>>();
        let summary = TypeDeclSummary {
            name,
            kind: TypeDeclKind::Struct,
            visibility,
            fields: fields.iter().map(|(summary, _)| summary.clone()).collect(),
            span,
        };
        self.module.types.alloc(HirTypeDecl {
            name,
            kind: TypeDeclKind::Struct,
            visibility,
            fields: fields.into_iter().map(|(_, field)| field).collect(),
            span,
        });
        summary
    }

    fn lower_class_decl(&mut self, kind: TypeDeclKind, decl: &ast::ClassDecl) -> TypeDeclSummary {
        let span = span_of(decl.syntax());
        let name = decl
            .name()
            .map(|token| self.interner.intern(token.text()))
            .unwrap_or_else(|| self.interner.intern("<missing>"));
        let visibility = visibility_of(decl.visibility());
        let fields = decl
            .field_decls()
            .map(|field| self.lower_field_decl(&field))
            .collect::<Vec<_>>();
        let summary = TypeDeclSummary {
            name,
            kind,
            visibility,
            fields: fields.iter().map(|(summary, _)| summary.clone()).collect(),
            span,
        };
        self.module.types.alloc(HirTypeDecl {
            name,
            kind,
            visibility,
            fields: fields.into_iter().map(|(_, field)| field).collect(),
            span,
        });
        summary
    }

    fn lower_enum_decl(&mut self, decl: &ast::EnumDecl) -> EnumDeclSummary {
        let span = span_of(decl.syntax());
        let name = decl
            .name()
            .map(|token| self.interner.intern(token.text()))
            .unwrap_or_else(|| self.interner.intern("<missing>"));
        let visibility = visibility_of(decl.visibility());
        let backing_ty = decl.backing().as_ref().map(|ty| type_ref_summary(Some(ty)));
        let variants = decl
            .enum_variants()
            .filter_map(|variant| variant.name())
            .map(|token| self.interner.intern(token.text()))
            .collect::<Vec<_>>();
        self.module.enums.alloc(HirEnumDecl {
            name,
            visibility,
            backing_ty: backing_ty.clone(),
            variants: variants.clone(),
            span,
        });
        EnumDeclSummary {
            name,
            visibility,
            backing_ty,
            variants,
            span,
        }
    }

    fn lower_field_decl(&mut self, field: &ast::FieldDecl) -> (FieldDeclSummary, HirFieldDecl) {
        let visibility = visibility_of(field.visibility());
        let name = field
            .name()
            .map(|token| self.interner.intern(token.text()))
            .unwrap_or_else(|| self.interner.intern("<missing>"));
        let ty = type_ref_summary(field.ty().as_ref());
        (
            FieldDeclSummary {
                visibility,
                name,
                ty: ty.clone(),
            },
            HirFieldDecl {
                name,
                ty,
                visibility,
            },
        )
    }

    fn lower_func(
        &mut self,
        func: &ast::FuncDecl,
        module_profiles: ProfileSet,
    ) -> (FuncSigItem, HirFunc) {
        let span = span_of(func.syntax());
        let name = func
            .name()
            .map(|token| self.interner.intern(token.text()))
            .unwrap_or_else(|| self.interner.intern("<missing>"));
        let visibility = visibility_of(func.visibility());
        let is_raw = func.raws().next().is_some();
        let profiles = profile_of(func.attrs(), module_profiles);
        let params = func
            .param_list()
            .map(|list| {
                list.params()
                    .map(|param| ParamSig {
                        name: param
                            .name()
                            .map(|token| self.interner.intern(token.text()))
                            .unwrap_or_else(|| self.interner.intern("<missing>")),
                        mode: param_mode(&param),
                        ty: type_ref_summary(param.ty().as_ref()),
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let ret_ty = func
            .return_type()
            .and_then(|return_type| return_type.ty())
            .map(|ty| type_ref_summary(Some(&ty)));
        let effects = func
            .effect_clause()
            .map(|clause| effect_row(&clause, self.interner))
            .unwrap_or_default();
        let body = if let Some(body) = func.body() {
            self.lower_block(&body)
        } else if let Some(arrow) = func.arrow_body() {
            let expression = arrow
                .expr()
                .map(|expression| self.lower_expr(&expression))
                .unwrap_or_else(|| self.lower_missing(span));
            let statement = self.module.stmts.alloc(HirStmt {
                span,
                kind: HirStmtKind::Expr { expr: expression },
            });
            HirBlock {
                span,
                stmts: vec![statement],
            }
        } else {
            HirBlock {
                span,
                stmts: Vec::new(),
            }
        };

        let summary = FuncSigItem {
            name,
            visibility,
            params: params.clone(),
            ret_ty: ret_ty.clone(),
            effects: effects.clone(),
            is_raw,
            profiles,
            span,
        };
        let hir = HirFunc {
            name,
            params,
            ret_ty,
            effects,
            is_raw,
            visibility,
            profiles,
            body,
            span,
        };
        (summary, hir)
    }

    fn lower_block(&mut self, block: &ast::Block) -> HirBlock {
        let span = span_of(block.syntax());
        let stmts = block
            .stmts()
            .filter_map(|stmt| self.lower_stmt(&stmt))
            .collect();
        HirBlock { span, stmts }
    }

    fn lower_stmt(&mut self, stmt: &ast::Stmt) -> Option<HirStmtId> {
        let span = span_of(stmt.syntax());
        let kind = if let Some(binding) = stmt.let_stmt() {
            HirStmtKind::Binding {
                is_mut: true,
                name: binding
                    .name()
                    .map(|token| self.interner.intern(token.text()))
                    .unwrap_or_else(|| self.interner.intern("<missing>")),
                ty: binding.ty().as_ref().map(|ty| type_ref_summary(Some(ty))),
                init: binding
                    .value()
                    .map(|expression| self.lower_expr(&expression))
                    .unwrap_or_else(|| self.lower_missing(span)),
            }
        } else if let Some(binding) = stmt.const_stmt() {
            HirStmtKind::Binding {
                is_mut: false,
                name: binding
                    .name()
                    .map(|token| self.interner.intern(token.text()))
                    .unwrap_or_else(|| self.interner.intern("<missing>")),
                ty: binding.ty().as_ref().map(|ty| type_ref_summary(Some(ty))),
                init: binding
                    .value()
                    .map(|expression| self.lower_expr(&expression))
                    .unwrap_or_else(|| self.lower_missing(span)),
            }
        } else if let Some(return_stmt) = stmt.return_stmt() {
            HirStmtKind::Return {
                value: return_stmt
                    .value()
                    .map(|expression| self.lower_expr(&expression)),
            }
        } else if let Some(guard) = stmt.guard_stmt() {
            HirStmtKind::Guard {
                cond: guard
                    .cond()
                    .map(|expression| self.lower_expr(&expression))
                    .unwrap_or_else(|| self.lower_missing(span)),
                else_block: guard
                    .else_block()
                    .map(|block| self.lower_block(&block))
                    .unwrap_or(HirBlock {
                        span,
                        stmts: Vec::new(),
                    }),
                span,
            }
        } else if let Some(defer) = stmt.defer_stmt() {
            let kind = match defer.kind().map(|token| token.kind()) {
                Some(SyntaxKind::Errdefer) => DeferKind::Errdefer,
                Some(SyntaxKind::Okdefer) => DeferKind::Okdefer,
                _ => DeferKind::Defer,
            };
            HirStmtKind::Defer {
                kind,
                body: defer
                    .body()
                    .map(|expression| self.lower_expr(&expression))
                    .unwrap_or_else(|| self.lower_missing(span)),
                span,
            }
        } else {
            let expr_stmt = stmt.expr_stmt()?;
            HirStmtKind::Expr {
                expr: expr_stmt
                    .expr()
                    .map(|expression| self.lower_expr(&expression))
                    .unwrap_or_else(|| self.lower_missing(span)),
            }
        };
        Some(self.module.stmts.alloc(HirStmt { span, kind }))
    }

    fn lower_expr(&mut self, expression: &ast::Expr) -> HirExprId {
        let span = span_of(expression.syntax());
        let kind = if let Some(literal) = expression.literal() {
            self.lower_literal(&literal, span)
        } else if let Some(identifier) = expression.ident_ref() {
            HirExprKind::LocalRef(
                identifier
                    .ident()
                    .map(|token| self.interner.intern(token.text()))
                    .unwrap_or_else(|| self.interner.intern("<missing>")),
            )
        } else if let Some(binary) = expression.binary_expr() {
            let left = binary
                .left()
                .map(|expression| self.lower_expr(&expression))
                .unwrap_or_else(|| self.lower_missing(span));
            let right = binary
                .right()
                .map(|expression| self.lower_expr(&expression))
                .unwrap_or_else(|| self.lower_missing(span));
            HirExprKind::Binary {
                op: binary_op(binary.op().map(|token| token.kind())),
                lhs: left,
                rhs: right,
            }
        } else if let Some(call) = expression.call_expr() {
            let callee = call
                .callee()
                .and_then(|callee| callee.ident_ref())
                .and_then(|identifier| identifier.ident())
                .map(|token| self.interner.intern(token.text()));
            let args = call
                .arg_list()
                .map(|list| {
                    list.exprs()
                        .map(|expression| self.lower_expr(&expression))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            match callee {
                Some(callee) => HirExprKind::Call { callee, args },
                None => HirExprKind::Missing,
            }
        } else if let Some(struct_lit) = expression.struct_lit_expr() {
            let type_name = struct_lit
                .path()
                .map(|path| {
                    self.interner
                        .intern(path.syntax().text().to_string().trim())
                })
                .unwrap_or_else(|| self.interner.intern("<missing>"));
            let fields = struct_lit
                .field_inits()
                .filter_map(|field| {
                    let name = self.interner.intern(field.name()?.text());
                    let value = field
                        .value()
                        .map(|expression| self.lower_expr(&expression))
                        .unwrap_or_else(|| self.lower_missing(span));
                    Some((name, value))
                })
                .collect();
            HirExprKind::StructLit { type_name, fields }
        } else if let Some(paren) = expression.paren_expr() {
            return paren
                .expr()
                .map(|expression| self.lower_expr(&expression))
                .unwrap_or_else(|| self.lower_missing(span));
        } else if let Some(prefix) = expression.prefix_expr() {
            let op = prefix.op().map(|token| token.kind());
            let operand = prefix
                .operand()
                .map(|expression| self.lower_expr(&expression))
                .unwrap_or_else(|| self.lower_missing(span));
            match op {
                Some(SyntaxKind::Minus) => HirExprKind::Unary {
                    op: UnaryOp::Neg,
                    operand,
                },
                Some(SyntaxKind::Bang) => HirExprKind::Unary {
                    op: UnaryOp::Not,
                    operand,
                },
                Some(SyntaxKind::Move) => HirExprKind::Move(operand),
                Some(SyntaxKind::Inout) => HirExprKind::Inout(operand),
                Some(SyntaxKind::Try) => HirExprKind::Try(operand),
                _ => HirExprKind::Missing,
            }
        } else if let Some(throw) = expression.throw_expr() {
            HirExprKind::Throw(
                throw
                    .value()
                    .map(|expression| self.lower_expr(&expression))
                    .unwrap_or_else(|| self.lower_missing(span)),
            )
        } else if let Some(catch) = expression.catch_expr() {
            let expr = catch
                .expr()
                .map(|expression| self.lower_expr(&expression))
                .unwrap_or_else(|| self.lower_missing(span));
            let fallback = catch
                .fallback()
                .map(|expression| self.lower_expr(&expression))
                .unwrap_or_else(|| self.lower_missing(span));
            HirExprKind::Catch { expr, fallback }
        } else if let Some(field) = expression.field_expr() {
            let base = field
                .base()
                .map(|expression| self.lower_expr(&expression))
                .unwrap_or_else(|| self.lower_missing(span));
            let name = field
                .name()
                .map(|token| self.interner.intern(token.text()))
                .unwrap_or_else(|| self.interner.intern("<missing>"));
            HirExprKind::FieldAccess { base, field: name }
        } else if let Some(if_expr) = expression.if_expr() {
            let cond = if_expr
                .cond()
                .map(|expression| self.lower_expr(&expression))
                .unwrap_or_else(|| self.lower_missing(span));
            let then_block = if_expr
                .then_branch()
                .map(|block| self.lower_block(&block))
                .unwrap_or(HirBlock {
                    span,
                    stmts: Vec::new(),
                });
            let else_branch = if_expr.else_branch().map(|branch| {
                if let Some(nested) = branch.if_expr() {
                    let id = self.lower_if(&nested);
                    HirElse::If(id)
                } else {
                    HirElse::Block(
                        branch
                            .block()
                            .map(|block| self.lower_block(&block))
                            .unwrap_or(HirBlock {
                                span,
                                stmts: Vec::new(),
                            }),
                    )
                }
            });
            HirExprKind::If {
                cond,
                then_block,
                else_branch,
            }
        } else if let Some(while_expr) = expression.while_expr() {
            HirExprKind::While {
                cond: while_expr
                    .cond()
                    .map(|expression| self.lower_expr(&expression))
                    .unwrap_or_else(|| self.lower_missing(span)),
                body: while_expr
                    .body()
                    .map(|block| self.lower_block(&block))
                    .unwrap_or(HirBlock {
                        span,
                        stmts: Vec::new(),
                    }),
            }
        } else if let Some(block) = expression.block() {
            HirExprKind::Block(self.lower_block(&block))
        } else if let Some(deref) = expression.postfix_deref_expr() {
            HirExprKind::Deref(
                deref
                    .base()
                    .map(|expression| self.lower_expr(&expression))
                    .unwrap_or_else(|| self.lower_missing(span)),
            )
        } else {
            HirExprKind::Missing
        };
        self.module.exprs.alloc(HirExpr { span, kind })
    }

    fn lower_if(&mut self, if_expr: &ast::IfExpr) -> HirExprId {
        let span = span_of(if_expr.syntax());
        let id = self.module.exprs.alloc(HirExpr {
            span,
            kind: HirExprKind::Missing,
        });
        let kind = self.lower_expr_kind_from_if(if_expr);
        self.module.exprs[id].kind = kind;
        id
    }

    fn lower_expr_kind_from_if(&mut self, if_expr: &ast::IfExpr) -> HirExprKind {
        let span = span_of(if_expr.syntax());
        let cond = if_expr
            .cond()
            .map(|expression| self.lower_expr(&expression))
            .unwrap_or_else(|| self.lower_missing(span));
        let then_block = if_expr
            .then_branch()
            .map(|block| self.lower_block(&block))
            .unwrap_or(HirBlock {
                span,
                stmts: Vec::new(),
            });
        let else_branch = if_expr.else_branch().map(|branch| {
            if let Some(nested) = branch.if_expr() {
                HirElse::If(self.lower_if(&nested))
            } else {
                HirElse::Block(
                    branch
                        .block()
                        .map(|block| self.lower_block(&block))
                        .unwrap_or(HirBlock {
                            span,
                            stmts: Vec::new(),
                        }),
                )
            }
        });
        HirExprKind::If {
            cond,
            then_block,
            else_branch,
        }
    }

    fn lower_literal(&mut self, literal: &ast::Literal, span: TextSpan) -> HirExprKind {
        if let Some(token) = literal.int_number() {
            HirExprKind::IntLit(parse_int(token.text()).unwrap_or(0))
        } else if let Some(token) = literal.float_number() {
            HirExprKind::FloatLit(token.text().parse().unwrap_or(0.0))
        } else if literal.true_().is_some() {
            HirExprKind::BoolLit(true)
        } else if literal.false_().is_some() {
            HirExprKind::BoolLit(false)
        } else if let Some(token) = literal.string() {
            HirExprKind::StringLit(self.interner.intern(token.text()))
        } else if literal.null().is_some() || literal.undefined().is_some() {
            HirExprKind::Null
        } else {
            let _ = span;
            HirExprKind::Missing
        }
    }

    fn lower_missing(&mut self, span: TextSpan) -> HirExprId {
        self.module.exprs.alloc(HirExpr {
            span,
            kind: HirExprKind::Missing,
        })
    }
}

fn visibility_of(visibility: Option<ast::Visibility>) -> Visibility {
    let Some(visibility) = visibility else {
        return Visibility::Internal;
    };
    if visibility.export().is_some() {
        Visibility::Export
    } else if visibility.private().is_some() {
        Visibility::Private
    } else {
        Visibility::Internal
    }
}

fn param_mode(param: &ast::Param) -> ParamMode {
    if param.inout().is_some() {
        ParamMode::Inout
    } else if param.move_().is_some() {
        ParamMode::Move
    } else if param.out().is_some() {
        ParamMode::Out
    } else {
        ParamMode::In
    }
}

fn type_ref_summary(ty: Option<&ast::TypeRef>) -> TypeRefSummary {
    let Some(ty) = ty else {
        return TypeRefSummary {
            name: "i32".into(),
            pointer: false,
            optional: false,
            array: false,
        };
    };
    TypeRefSummary {
        name: ty
            .qual_ident()
            .map(|path| path.syntax().text().to_string())
            .unwrap_or_else(|| "i32".into()),
        pointer: ty.stars().next().is_some(),
        optional: ty.questions().next().is_some(),
        array: ty.l_brackets().next().is_some(),
    }
}

fn profile_of(attrs: impl Iterator<Item = ast::Attr>, base: ProfileSet) -> ProfileSet {
    let mut profiles = base;
    let mut found = false;
    for attr in attrs {
        if !attr.name().is_some_and(|token| token.text() == "profile") {
            continue;
        }
        found = true;
        if let Some(args) = attr.attr_args() {
            for expression in args.exprs() {
                collect_profile_expr(&expression, &mut profiles);
            }
        }
    }
    if found { profiles } else { base }
}

fn collect_profile_expr(expression: &ast::Expr, profiles: &mut ProfileSet) {
    if let Some(variant) = expression.dot_variant() {
        let Some(name) = variant.name() else {
            return;
        };
        match name.text() {
            "native" => profiles.insert(PROFILE_NATIVE),
            "gpu" => profiles.insert(PROFILE_GPU),
            "wasm" => profiles.insert(PROFILE_WASM),
            "freestanding" => profiles.insert(PROFILE_FREESTANDING),
            _ => {}
        }
    } else if let Some(binary) = expression.binary_expr() {
        if binary.op().map(|token| token.kind()) == Some(SyntaxKind::Pipe) {
            if let Some(left) = binary.left() {
                collect_profile_expr(&left, profiles);
            }
            if let Some(right) = binary.right() {
                collect_profile_expr(&right, profiles);
            }
        }
    } else if let Some(paren) = expression.paren_expr()
        && let Some(inner) = paren.expr()
    {
        collect_profile_expr(&inner, profiles);
    }
}

fn effect_row(clause: &ast::EffectClause, interner: &Interner) -> EffectRowSummary {
    let mut row = EffectRowSummary::default();
    let mut positive = true;
    for element in clause.syntax().children_with_tokens() {
        match element {
            NodeOrToken::Token(token) if token.kind() == SyntaxKind::Plus => positive = true,
            NodeOrToken::Token(token) if token.kind() == SyntaxKind::Minus => positive = false,
            NodeOrToken::Node(node) if node.kind() == SyntaxKind::EffectAtom => {
                let Some(atom) = ast::EffectAtom::cast(node) else {
                    continue;
                };
                let Some(name) = atom.qual_ident() else {
                    continue;
                };
                let symbol = interner.intern(name.syntax().text().to_string().trim());
                if positive {
                    row.allowed.insert(symbol);
                } else {
                    row.forbidden.insert(symbol);
                }
            }
            _ => {}
        }
    }
    row
}

fn binary_op(kind: Option<SyntaxKind>) -> BinaryOp {
    match kind {
        Some(SyntaxKind::Plus) => BinaryOp::Add,
        Some(SyntaxKind::Minus) => BinaryOp::Sub,
        Some(SyntaxKind::Star) => BinaryOp::Mul,
        Some(SyntaxKind::Slash) => BinaryOp::Div,
        Some(SyntaxKind::Percent) => BinaryOp::Rem,
        Some(SyntaxKind::PlusPercent) => BinaryOp::AddWrap,
        Some(SyntaxKind::MinusPercent) => BinaryOp::SubWrap,
        Some(SyntaxKind::StarPercent) => BinaryOp::MulWrap,
        Some(SyntaxKind::PlusPipe) => BinaryOp::AddSat,
        Some(SyntaxKind::MinusPipe) => BinaryOp::SubSat,
        Some(SyntaxKind::StarPipe) => BinaryOp::MulSat,
        Some(SyntaxKind::EqEq) => BinaryOp::Eq,
        Some(SyntaxKind::BangEq) => BinaryOp::Ne,
        Some(SyntaxKind::Lt) => BinaryOp::Lt,
        Some(SyntaxKind::LtEq) => BinaryOp::Le,
        Some(SyntaxKind::Gt) => BinaryOp::Gt,
        Some(SyntaxKind::GtEq) => BinaryOp::Ge,
        Some(SyntaxKind::AmpAmp) => BinaryOp::And,
        Some(SyntaxKind::PipePipe) => BinaryOp::Or,
        Some(SyntaxKind::Eq) => BinaryOp::Assign,
        Some(SyntaxKind::PlusEq) => BinaryOp::AddAssign,
        Some(SyntaxKind::MinusEq) => BinaryOp::SubAssign,
        Some(SyntaxKind::StarEq) => BinaryOp::MulAssign,
        Some(SyntaxKind::SlashEq) => BinaryOp::DivAssign,
        _ => BinaryOp::Other,
    }
}

fn parse_int(text: &str) -> Option<i128> {
    let text = text.replace('_', "");
    if let Some(rest) = text.strip_prefix("0x") {
        i128::from_str_radix(rest, 16).ok()
    } else if let Some(rest) = text.strip_prefix("0b") {
        i128::from_str_radix(rest, 2).ok()
    } else if let Some(rest) = text.strip_prefix("0o") {
        i128::from_str_radix(rest, 8).ok()
    } else {
        text.parse().ok()
    }
}

fn span_of(node: &kor_syntax::SyntaxNode<kor_syntax::KorLanguage>) -> TextSpan {
    let range = node.text_range();
    TextSpan::new(u32::from(range.start()), u32::from(range.end()))
}

fn item_tree_hash(
    interner: &Interner,
    module_path: Option<&[SymId]>,
    profiles: ProfileSet,
    imports: &[ImportItemSummary],
    types: &[TypeDeclSummary],
    enums: &[EnumDeclSummary],
    functions: &[FuncSigItem],
) -> ContentHash {
    let mut canonical = String::new();
    write_path(&mut canonical, module_path, interner);
    let _ = writeln!(canonical, "profiles={:x}", profiles.0);
    for import in imports {
        let _ = writeln!(canonical, "import={} as {:?}", import.path, import.alias);
    }
    for item in types {
        write_type_sig(&mut canonical, item, interner);
    }
    for item in enums {
        write_enum_sig(&mut canonical, item, interner);
    }
    for function in functions {
        write_func_sig(&mut canonical, function, interner);
    }
    ContentHash::of_bytes(canonical.as_bytes())
}

fn interface_hash(
    interner: &Interner,
    module_path: Option<&[SymId]>,
    profiles: ProfileSet,
    functions: &[ExportFuncSummary],
    types: &[TypeDeclSummary],
    enums: &[EnumDeclSummary],
) -> ContentHash {
    let mut canonical = String::new();
    write_path(&mut canonical, module_path, interner);
    let _ = writeln!(canonical, "profiles={:x}", profiles.0);
    let mut sorted = BTreeMap::new();
    for function in functions {
        sorted.insert(interner.resolve(function.name, str::to_string), function);
    }
    for (name, function) in sorted {
        let _ = write!(canonical, "export {name}(");
        for param in &function.params {
            let _ = write!(canonical, "{},", type_summary_text(param));
        }
        let _ = writeln!(
            canonical,
            ") -> {} effects={} - {}",
            function
                .ret_ty
                .as_ref()
                .map(type_summary_text)
                .unwrap_or_else(|| "void".into()),
            sym_set_text(interner, &function.effects.allowed),
            sym_set_text(interner, &function.effects.forbidden)
        );
    }
    let mut sorted_types = BTreeMap::new();
    for item in types {
        sorted_types.insert(interner.resolve(item.name, str::to_string), item);
    }
    for (name, item) in sorted_types {
        write_type_sig(&mut canonical, item, interner);
        let _ = writeln!(canonical, "export-type {name}");
    }
    let mut sorted_enums = BTreeMap::new();
    for item in enums {
        sorted_enums.insert(interner.resolve(item.name, str::to_string), item);
    }
    for (name, item) in sorted_enums {
        write_enum_sig(&mut canonical, item, interner);
        let _ = writeln!(canonical, "export-enum {name}");
    }
    ContentHash::of_bytes(canonical.as_bytes())
}

fn write_path(output: &mut String, path: Option<&[SymId]>, interner: &Interner) {
    if let Some(path) = path {
        let _ = write!(output, "module ");
        for (index, symbol) in path.iter().enumerate() {
            if index != 0 {
                output.push('.');
            }
            output.push_str(&interner.resolve(*symbol, str::to_string));
        }
        output.push('\n');
    }
}

fn write_type_sig(output: &mut String, item: &TypeDeclSummary, interner: &Interner) {
    let _ = write!(
        output,
        "type {:?} {:?} {} {{",
        item.kind,
        item.visibility,
        interner.resolve(item.name, str::to_string)
    );
    for field in &item.fields {
        let _ = write!(
            output,
            " {:?} {}:{},",
            field.visibility,
            interner.resolve(field.name, str::to_string),
            type_summary_text(&field.ty)
        );
    }
    let _ = writeln!(output, " }}");
}

fn write_enum_sig(output: &mut String, item: &EnumDeclSummary, interner: &Interner) {
    let _ = write!(
        output,
        "enum {:?} {}",
        item.visibility,
        interner.resolve(item.name, str::to_string)
    );
    if let Some(backing) = &item.backing_ty {
        let _ = write!(output, ":{}", type_summary_text(backing));
    }
    output.push_str(" {");
    for variant in &item.variants {
        let _ = write!(output, " {},", interner.resolve(*variant, str::to_string));
    }
    let _ = writeln!(output, " }}");
}

fn write_func_sig(output: &mut String, function: &FuncSigItem, interner: &Interner) {
    let _ = write!(
        output,
        "{:?} {}(",
        function.visibility,
        interner.resolve(function.name, str::to_string)
    );
    for param in &function.params {
        let _ = write!(
            output,
            "{:?} {}:{},",
            param.mode,
            interner.resolve(param.name, str::to_string),
            type_summary_text(&param.ty)
        );
    }
    let _ = writeln!(
        output,
        ") -> {} raw={} profiles={:x} effects={} - {}",
        function
            .ret_ty
            .as_ref()
            .map(type_summary_text)
            .unwrap_or_else(|| "void".into()),
        function.is_raw,
        function.profiles.0,
        sym_set_text(interner, &function.effects.allowed),
        sym_set_text(interner, &function.effects.forbidden)
    );
}

fn type_summary_text(ty: &TypeRefSummary) -> String {
    let mut text = ty.name.clone();
    if ty.pointer {
        text.push('*');
    }
    if ty.optional {
        text.push('?');
    }
    if ty.array {
        text.push_str("[]");
    }
    text
}

fn sym_set_text(interner: &Interner, symbols: &BTreeSet<SymId>) -> String {
    let mut names = symbols
        .iter()
        .map(|symbol| interner.resolve(*symbol, str::to_string))
        .collect::<Vec<_>>();
    names.sort();
    names.join(",")
}

#[cfg(test)]
mod tests {
    use super::*;
    use kor_base::Interner;
    use kor_diag::DiagnosticBag;
    use kor_parser::parse;

    fn lower(source: &str) -> (ItemTree, KriInterface, HirModule) {
        let mut diagnostics = DiagnosticBag::default();
        let root = parse(source, FileId(0), &mut diagnostics);
        assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
        let ast = ast::SourceFile::cast(root).unwrap();
        let interner = Interner::default();
        lower_cst_to_hir(FileId(0), &ast, &interner)
    }

    #[test]
    fn item_hash_ignores_function_bodies() {
        let first = lower("export func f(): i32 { return 1 }\n");
        let second = lower("export func f(): i32 { return 2 }\n");
        assert_eq!(first.0.hash, second.0.hash);
        assert_eq!(first.1.kri_hash, second.1.kri_hash);
    }

    #[test]
    fn private_signature_changes_item_tree_but_not_kri() {
        let first = lower("export func f(): i32 { return 1 }\nprivate func g(x: i32) {}\n");
        let second = lower("export func f(): i32 { return 1 }\nprivate func g(x: i64) {}\n");
        assert_ne!(first.0.hash, second.0.hash);
        assert_eq!(first.1.kri_hash, second.1.kri_hash);
    }

    #[test]
    fn export_signature_changes_kri() {
        let first = lower("export func f(): i32 { return 1 }\n");
        let second = lower("export func f(): i64 { return 1 }\n");
        assert_ne!(first.1.kri_hash, second.1.kri_hash);
    }

    #[test]
    fn private_enum_changes_item_tree_but_not_kri() {
        let first = lower("export enum E: u8 { A }\nprivate enum P: u8 { X }\n");
        let second = lower("export enum E: u8 { A }\nprivate enum P: u8 { Y }\n");
        assert_ne!(first.0.hash, second.0.hash);
        assert_eq!(first.1.kri_hash, second.1.kri_hash);
        assert_eq!(first.1.exported_enums.len(), 1);
    }

    #[test]
    fn export_enum_changes_kri() {
        let first = lower("export enum E: u8 { A }\n");
        let second = lower("export enum E: u8 { A, B }\n");
        assert_ne!(first.1.kri_hash, second.1.kri_hash);
        assert_eq!(second.1.exported_enums[0].variants.len(), 2);
    }

    #[test]
    fn guard_defer_throw_catch_lower_to_hir() {
        let (_, _, module) = lower(
            "func f(): i32 ! E {\n  defer { let a = 1 }\n  guard true else { throw E.Bad }\n  return try g() catch 0\n}\n",
        );
        let function = module.functions.iter().next().unwrap().1;
        assert_eq!(function.body.stmts.len(), 3);
        let kinds = function
            .body
            .stmts
            .iter()
            .map(|id| module.stmts[*id].kind.clone())
            .collect::<Vec<_>>();
        assert!(matches!(kinds[0], HirStmtKind::Defer { .. }));
        assert!(matches!(kinds[1], HirStmtKind::Guard { .. }));
        assert!(matches!(kinds[2], HirStmtKind::Return { .. }));
    }
}
