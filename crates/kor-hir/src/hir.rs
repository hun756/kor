//! Arena-backed HIR node definitions produced from the CST.

use kor_base::{Arena, Idx, SymId, TextSpan};

use crate::item::{
    HirGenericArg, ParamSig, ProfileSet, ReceiverMode, TypeDeclKind, TypeRefSummary,
    VariantFieldSummary, Visibility,
};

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
    ByteLit(u8),
    BoolLit(bool),
    FloatLit(f64),
    StringLit {
        text: SymId,
        bytes: Vec<u8>,
    },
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
        type_args: Vec<HirGenericArg>,
        args: Vec<HirExprId>,
        arg_names: Vec<Option<SymId>>,
    },
    MethodCall {
        receiver: HirExprId,
        method: SymId,
        type_args: Vec<HirGenericArg>,
        args: Vec<HirExprId>,
        arg_names: Vec<Option<SymId>>,
    },
    This,
    Switch {
        scrutinee: HirExprId,
        arms: Vec<HirSwitchArm>,
    },
    RawBlock(HirBlock),
    IfConst {
        name: SymId,
        value: HirExprId,
        then_block: HirBlock,
        else_branch: Option<HirElse>,
    },
    Loop {
        body: HirBlock,
    },
    ArrayLit(Vec<HirExprId>),
    ArrayRepeat {
        value: HirExprId,
        count: HirExprId,
    },
    Index {
        base: HirExprId,
        index: HirExprId,
    },
    SubSlice {
        base: HirExprId,
        start: Option<HirExprId>,
        end: Option<HirExprId>,
        inclusive: bool,
    },
    Range {
        start: HirExprId,
        end: HirExprId,
        inclusive: bool,
    },
    For {
        binding: SymId,
        iterable: HirExprId,
        body: HirBlock,
        span: TextSpan,
    },
    /// `meta for x in Type<T>.fields|variants { ... }` (RFC-0008).
    MetaFor {
        binding: SymId,
        iterable: HirExprId,
        body: HirBlock,
        span: TextSpan,
    },
    Coalesce {
        lhs: HirExprId,
        rhs: HirExprId,
    },
    Deref(HirExprId),
    Move(HirExprId),
    Inout(HirExprId),
    DotVariant(SymId),
    Tuple(Vec<HirExprId>),
    TupleField {
        base: HirExprId,
        index: u32,
    },
    StructLit {
        type_name: SymId,
        type_args: Vec<HirGenericArg>,
        fields: Vec<(SymId, HirExprId)>,
    },
    TypeInst {
        base: HirExprId,
        type_args: Vec<HirGenericArg>,
    },
    FieldAccess {
        base: HirExprId,
        field: SymId,
    },
    /// First-class field lens expression `Type::field` or `Type::a::b` (RFC-0008).
    FieldLens {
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
    /// `if meta cond { ... } else { ... }`: a compile-time-only branch.
    IfMeta {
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
    BitNot,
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
    AddChecked,
    SubChecked,
    MulChecked,
    DivChecked,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    Assign,
    AddAssign,
    SubAssign,
    MulAssign,
    DivAssign,
    BitAndAssign,
    BitOrAssign,
    BitXorAssign,
    ShlAssign,
    ShrAssign,
    Other,
}

#[derive(Debug, Clone, PartialEq)]
pub enum HirElse {
    If(HirExprId),
    Block(HirBlock),
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirSwitchArm {
    pub patterns: Vec<HirPattern>,
    pub body: HirExprId,
    pub span: TextSpan,
}

#[derive(Debug, Clone, PartialEq)]
pub enum HirPattern {
    Wildcard(TextSpan),
    IntLit(i128, TextSpan),
    ByteLit(u8, TextSpan),
    BoolLit(bool, TextSpan),
    StrLit(String, TextSpan),
    Range {
        start: i128,
        end: i128,
        inclusive: bool,
        is_byte: bool,
        span: TextSpan,
    },
    Variant {
        enum_name: Option<SymId>,
        variant: SymId,
        bindings: Vec<Option<SymId>>,
        named_fields: Vec<(SymId, Option<SymId>)>,
        has_rest: bool,
        span: TextSpan,
    },
    Ident(SymId, TextSpan),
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
    MetaConst {
        name: SymId,
        ty: TypeRefSummary,
        value: HirExprId,
    },
    Return {
        value: Option<HirExprId>,
    },
    Guard {
        cond: HirExprId,
        else_block: HirBlock,
        span: TextSpan,
    },
    GuardConst {
        name: SymId,
        value: HirExprId,
        else_block: HirBlock,
        span: TextSpan,
    },
    Break {
        span: TextSpan,
    },
    Continue {
        span: TextSpan,
    },
    Defer {
        kind: DeferKind,
        body: HirExprId,
        span: TextSpan,
    },
    /// RFC-0017 Phase 3 `hold pat = expr` lease acquisition.
    Hold {
        bindings: Vec<HoldBinding>,
        value: HirExprId,
        span: TextSpan,
    },
    /// RFC-0017 Phase 3 `release ident` / `release (a, b)` lease release.
    Release {
        names: Vec<SymId>,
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
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum HoldBindingMode {
    In,
    Inout,
    Move,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoldBinding {
    pub name: SymId,
    pub mode: HoldBindingMode,
    pub span: TextSpan,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirExternFuncDecl {
    pub name: SymId,
    pub visibility: Visibility,
    pub abi: SymId,
    pub params: Vec<ParamSig>,
    pub ret_ty: Option<TypeRefSummary>,
    pub effects: crate::item::EffectRowSummary,
    pub span: TextSpan,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirTypeAliasDecl {
    pub name: SymId,
    pub visibility: Visibility,
    pub target: TypeRefSummary,
    pub span: TextSpan,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirFunc {
    pub name: SymId,
    pub is_operator: bool,
    pub operator: Option<BinaryOp>,
    pub is_symmetric: bool,
    pub is_commutative: bool,
    pub is_verify: bool,
    pub reject_reason: Option<String>,
    pub generic_params: Vec<HirGenericParam>,
    pub params: Vec<ParamSig>,
    pub ret_ty: Option<TypeRefSummary>,
    /// RFC-0016 Phase 1.5 DPS destination `-> (dst: Out)` on operator declarations.
    pub dps_dest: Option<(SymId, TypeRefSummary)>,
    pub effects: crate::item::EffectRowSummary,
    /// RFC-0017 Phase 1 fail-closed effect realm ceiling on this function.
    pub realm: Option<SymId>,
    /// RFC-0017 Phase 3 `held { realm R }` lease ceiling declared on this function.
    pub held_realm: Option<SymId>,
    pub is_raw: bool,
    pub is_destroy: bool,
    pub visibility: Visibility,
    pub profiles: ProfileSet,
    pub owner_type: Option<SymId>,
    pub receiver_mode: Option<ReceiverMode>,
    pub body: HirBlock,
    pub span: TextSpan,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirTypeDecl {
    pub name: SymId,
    pub kind: TypeDeclKind,
    pub visibility: Visibility,
    pub generic_params: Vec<HirGenericParam>,
    pub conforms_to: Vec<Vec<SymId>>,
    pub fields: Vec<HirFieldDecl>,
    pub methods: Vec<HirFuncId>,
    pub destroy: Option<HirFuncId>,
    pub span: TextSpan,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HirGenericParamKind {
    Type { bounds: Vec<Vec<SymId>> },
    MetaConst { ty: TypeRefSummary },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HirGenericParam {
    pub name: SymId,
    pub kind: HirGenericParamKind,
    pub span: TextSpan,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirInterfaceDecl {
    pub name: SymId,
    pub visibility: Visibility,
    /// `sealed interface` restricts conformance to the defining module.
    pub is_sealed: bool,
    pub methods: Vec<HirInterfaceMethod>,
    pub span: TextSpan,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirInterfaceMethod {
    pub name: SymId,
    pub receiver_mode: Option<ReceiverMode>,
    pub params: Vec<ParamSig>,
    pub ret_ty: Option<TypeRefSummary>,
    pub effects: crate::item::EffectRowSummary,
    pub span: TextSpan,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirFieldDecl {
    pub name: SymId,
    pub ty: TypeRefSummary,
    pub visibility: Visibility,
    pub forward: Option<Vec<TypeRefSummary>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirEnumVariant {
    pub name: SymId,
    pub fields: Vec<VariantFieldSummary>,
    pub span: TextSpan,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirEnumDecl {
    pub name: SymId,
    pub visibility: Visibility,
    pub backing_ty: Option<TypeRefSummary>,
    pub common_fields: Vec<HirFieldDecl>,
    pub variants: Vec<HirEnumVariant>,
    pub span: TextSpan,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirMetaConstDecl {
    pub name: SymId,
    pub visibility: Visibility,
    pub ty: TypeRefSummary,
    pub value: HirExprId,
    pub span: TextSpan,
}

/// A module-level `private static mut NAME: Type = expr` declaration.
///
/// `@thread_local` attributes are retained as counts/spans so sema can enforce
/// the scalar/zero-init/storage-class contract with `E0621`.
#[derive(Debug, Clone, PartialEq)]
pub struct HirStaticDecl {
    pub name: SymId,
    pub visibility: Visibility,
    pub ty: Option<TypeRefSummary>,
    pub ty_span: Option<TextSpan>,
    pub init: Option<HirExprId>,
    pub init_span: Option<TextSpan>,
    pub thread_local_count: u32,
    pub thread_local_args: bool,
    pub thread_local_span: Option<TextSpan>,
    pub span: TextSpan,
}

/// A `T in lo..=hi` refinement collected from a type reference.
///
/// The bounds are role-decoded by child order relative to the range operator,
/// because the generated `lo()`/`hi()` accessors are positional by node type
/// and mislabel a low-open range such as `u8 in ..=127`.
#[derive(Debug, Clone, PartialEq)]
pub struct HirRangeRefinement {
    /// Interned text of the refined base type.
    pub base: SymId,
    pub lo: Option<HirExprId>,
    pub hi: Option<HirExprId>,
    /// `true` for `..=`, `false` for `..`.
    pub inclusive: bool,
    pub span: TextSpan,
}

/// A `meta assert(cond)` declaration, in item or statement position.
#[derive(Debug, Clone, PartialEq)]
pub struct HirMetaAssert {
    pub cond: HirExprId,
    pub span: TextSpan,
}

/// An `@intrinsic` attribute observed on a declaration, or a bodyless
/// function that lacks one (`present == false`).
#[derive(Debug, Clone, PartialEq)]
pub struct HirIntrinsicAttr {
    /// Attribute span, or the function span for a missing attribute.
    pub span: TextSpan,
    /// Whether an `@intrinsic` attribute is actually present.
    pub present: bool,
    /// Interned name when the argument is exactly one non-empty string literal.
    pub name: Option<SymId>,
    /// Whether the annotated declaration is a function or method.
    pub target_is_func: bool,
    /// Whether a `func` declaration has neither a block nor an arrow body.
    pub target_bodyless: bool,
}

/// A `where` clause lowered from a declaration header.
#[derive(Debug, Clone, PartialEq)]
pub struct HirWhereClause {
    /// The declaration that owns the clause (function or interface method).
    pub owner: SymId,
    /// The enclosing type for a method, if any.
    pub owner_type: Option<SymId>,
    pub cond: HirExprId,
    pub span: TextSpan,
}

/// A `union` declaration. Unions are represented but not yet part of the
/// checked type table, so referencing one by name still reports E0203.
#[derive(Debug, Clone, PartialEq)]
pub struct HirUnionDecl {
    pub name: SymId,
    pub visibility: Visibility,
    pub generic_params: Vec<HirGenericParam>,
    pub conforms_to: Vec<Vec<SymId>>,
    pub fields: Vec<HirFieldDecl>,
    pub span: TextSpan,
}

#[derive(Debug, Clone)]
pub struct HirModule {
    pub exprs: Arena<HirExpr>,
    pub stmts: Arena<HirStmt>,
    pub functions: Arena<HirFunc>,
    pub types: Arena<HirTypeDecl>,
    pub interfaces: Arena<HirInterfaceDecl>,
    pub enums: Arena<HirEnumDecl>,
    pub meta_consts: Arena<HirMetaConstDecl>,
    pub statics: Arena<HirStaticDecl>,
    /// Spans of `@thread_local` attributes attached to non-static items.
    pub thread_local_invalid_targets: Vec<TextSpan>,
    pub extern_funcs: Arena<HirExternFuncDecl>,
    pub type_aliases: Arena<HirTypeAliasDecl>,
    /// Range refinements seen on type references.
    pub refinements: Vec<HirRangeRefinement>,
    /// `meta assert(...)` declarations from item and statement position.
    pub meta_asserts: Vec<HirMetaAssert>,
    /// `@intrinsic` attributes plus bodyless functions without one.
    pub intrinsic_attrs: Vec<HirIntrinsicAttr>,
    /// `where` clauses from function and interface-method headers.
    pub where_clauses: Vec<HirWhereClause>,
    /// Union declarations, lowered but not yet checked as types.
    pub unions: Arena<HirUnionDecl>,
}

impl Default for HirModule {
    fn default() -> Self {
        Self {
            exprs: Arena::new(),
            stmts: Arena::new(),
            functions: Arena::new(),
            types: Arena::new(),
            interfaces: Arena::new(),
            enums: Arena::new(),
            meta_consts: Arena::new(),
            statics: Arena::new(),
            thread_local_invalid_targets: Vec::new(),
            extern_funcs: Arena::new(),
            type_aliases: Arena::new(),
            refinements: Vec::new(),
            meta_asserts: Vec::new(),
            intrinsic_attrs: Vec::new(),
            where_clauses: Vec::new(),
            unions: Arena::new(),
        }
    }
}

/// Decodes a string literal token (including quotes) into deterministic UTF-8 bytes.
pub fn decode_string_literal(text: &str) -> Result<Vec<u8>, String> {
    let Some(inner) = text
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
    else {
        return Err("string literal is missing its quotes".into());
    };
    let mut bytes = Vec::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(character) = chars.next() {
        if character != '\\' {
            let mut buffer = [0u8; 4];
            bytes.extend_from_slice(character.encode_utf8(&mut buffer).as_bytes());
            continue;
        }
        let Some(escape) = chars.next() else {
            return Err("string literal ends with a dangling escape".into());
        };
        match escape {
            'n' => bytes.push(b'\n'),
            'r' => bytes.push(b'\r'),
            't' => bytes.push(b'\t'),
            '"' => bytes.push(b'"'),
            '\\' => bytes.push(b'\\'),
            '0' => bytes.push(0),
            'u' => {
                if chars.next() != Some('{') {
                    return Err("unicode escape must start with `\\u{`".into());
                }
                let mut hex = String::new();
                loop {
                    match chars.next() {
                        Some('}') => break,
                        Some(digit) => hex.push(digit),
                        None => return Err("unterminated unicode escape".into()),
                    }
                }
                let value = u32::from_str_radix(&hex, 16)
                    .map_err(|_| "invalid unicode escape digits".to_string())?;
                let character = char::from_u32(value)
                    .ok_or_else(|| "unicode escape is not a scalar value".to_string())?;
                let mut buffer = [0u8; 4];
                bytes.extend_from_slice(character.encode_utf8(&mut buffer).as_bytes());
            }
            other => return Err(format!("unsupported escape sequence `\\{other}`")),
        }
    }
    Ok(bytes)
}
