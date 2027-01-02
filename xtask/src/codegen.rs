use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;

use serde::Deserialize;
use ungrammar::{Grammar, Rule};

pub(crate) fn run(arguments: &[String]) -> Result<(), String> {
    let check = arguments.iter().any(|argument| argument == "--check");
    if arguments.iter().any(|argument| argument != "--check") {
        return Err("usage: cargo xtask codegen [--check]".into());
    }

    let root = crate::workspace_root();
    let grammar_path = root.join("spec/grammar/kor.ungrammar");
    let registry_path = root.join("spec/diagnostics/error-registry.toml");
    let grammar_source = fs::read_to_string(&grammar_path)
        .map_err(|error| format!("failed to read {}: {error}", grammar_path.display()))?
        .replace("\r\n", "\n");
    let grammar = grammar_source
        .parse::<Grammar>()
        .map_err(|error| format!("failed to parse {}: {error}", grammar_path.display()))?;
    let kor1_grammar_path = root.join("spec/grammar/kor1.ungrammar");
    let kor1_grammar_source = fs::read_to_string(&kor1_grammar_path)
        .map_err(|error| format!("failed to read {}: {error}", kor1_grammar_path.display()))?
        .replace("\r\n", "\n");
    let kor1_grammar = kor1_grammar_source
        .parse::<Grammar>()
        .map_err(|error| format!("failed to parse {}: {error}", kor1_grammar_path.display()))?;
    let registry_source = fs::read_to_string(&registry_path)
        .map_err(|error| format!("failed to read {}: {error}", registry_path.display()))?;

    let outputs = [
        (
            root.join("crates/kor-syntax/src/ast/generated.rs"),
            generate_ast(&grammar)?,
        ),
        (
            root.join("kor1/syntax/ast_gen.kr"),
            generate_ast_kor1(&kor1_grammar)?,
        ),
        (
            root.join("crates/kor-diag/src/codes_generated.rs"),
            generate_diagnostics(&registry_source)?,
        ),
    ];

    for (path, generated) in outputs {
        if check {
            let current = fs::read_to_string(&path).map_err(|error| {
                format!(
                    "cannot check generated file {}: {error}; run `cargo xtask codegen`",
                    path.display()
                )
            })?;
            if current.replace("\r\n", "\n") != generated {
                return Err(format!(
                    "{} is stale; run `cargo xtask codegen`",
                    path.display()
                ));
            }
        } else {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)
                    .map_err(|error| format!("failed to create {}: {error}", parent.display()))?;
            }
            fs::write(&path, generated)
                .map_err(|error| format!("failed to write {}: {error}", path.display()))?;
        }
    }

    println!(
        "{} generated syntax and diagnostic code",
        if check { "checked" } else { "wrote" }
    );
    Ok(())
}

#[derive(Debug, Deserialize)]
struct RegistryFile {
    diag: Vec<DiagEntry>,
}

#[derive(Debug, Deserialize)]
struct DiagEntry {
    code: String,
    name: String,
    rfc: String,
    severity: String,
    summary: String,
}

fn valid_code_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    bytes.len() == 5
        && matches!(bytes[0], b'E' | b'G' | b'V' | b'D' | b'K')
        && bytes[1..].iter().all(u8::is_ascii_digit)
}

fn valid_variant_name(name: &str) -> bool {
    let mut characters = name.chars();
    characters
        .next()
        .is_some_and(|character| character.is_alphabetic() || character == '_')
        && characters.all(|character| character.is_alphanumeric() || character == '_')
}

fn normalize_trailing_newline(mut output: String) -> String {
    while output.ends_with("\n\n") {
        output.pop();
    }
    if !output.ends_with('\n') {
        output.push('\n');
    }
    output
}

#[allow(clippy::unwrap_used)] // Formatting into a String is infallible.
fn generate_diagnostics(source: &str) -> Result<String, String> {
    let registry: RegistryFile =
        toml::from_str(source).map_err(|error| format!("invalid registry: {error}"))?;
    if registry.diag.is_empty() {
        return Err("diagnostic registry is empty".into());
    }

    let mut seen_codes = BTreeSet::new();
    let mut seen_names = BTreeSet::new();
    for entry in &registry.diag {
        if !valid_code_id(&entry.code) {
            return Err(format!("invalid diagnostic code `{}`", entry.code));
        }
        if !seen_codes.insert(entry.code.clone()) {
            return Err(format!("duplicate diagnostic code `{}`", entry.code));
        }
        if !valid_variant_name(&entry.name) {
            return Err(format!("invalid diagnostic variant name `{}`", entry.name));
        }
        if !seen_names.insert(entry.name.clone()) {
            return Err(format!("duplicate diagnostic name `{}`", entry.name));
        }
        if !matches!(entry.severity.as_str(), "error" | "warning" | "info") {
            return Err(format!("invalid severity for `{}`", entry.code));
        }
        if entry.summary.trim().is_empty() {
            return Err(format!("empty summary for `{}`", entry.code));
        }
        if entry.rfc.trim().is_empty() {
            return Err(format!("missing RFC reference for `{}`", entry.code));
        }
    }

    let mut output = String::new();
    writeln!(
        output,
        "//@ generated by `cargo xtask codegen` from spec/diagnostics/error-registry.toml"
    )
    .unwrap();
    writeln!(output, "//@ do not edit by hand").unwrap();
    writeln!(output).unwrap();
    writeln!(output, "#[rustfmt::skip]").unwrap();
    writeln!(output, "use crate::Severity;").unwrap();
    writeln!(output).unwrap();
    writeln!(output, "#[rustfmt::skip]").unwrap();
    writeln!(
        output,
        "#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]"
    )
    .unwrap();
    writeln!(output, "pub enum DiagCode {{").unwrap();
    for entry in &registry.diag {
        writeln!(
            output,
            "    /// {} ({}): {}",
            entry.code, entry.rfc, entry.summary
        )
        .unwrap();
        writeln!(output, "    {},", entry.name).unwrap();
    }
    writeln!(output, "}}").unwrap();
    writeln!(output).unwrap();

    writeln!(output, "#[rustfmt::skip]").unwrap();
    writeln!(output, "impl DiagCode {{").unwrap();
    for (method, field) in [("as_str", "code"), ("rfc", "rfc"), ("summary", "summary")] {
        writeln!(output, "    pub const fn {method}(self) -> &'static str {{").unwrap();
        writeln!(output, "        match self {{").unwrap();
        for entry in &registry.diag {
            let value = match field {
                "code" => &entry.code,
                "rfc" => &entry.rfc,
                "summary" => &entry.summary,
                _ => unreachable!(),
            };
            writeln!(output, "            Self::{} => {:?},", entry.name, value).unwrap();
        }
        writeln!(output, "        }}").unwrap();
        writeln!(output, "    }}").unwrap();
        writeln!(output).unwrap();
    }

    writeln!(output, "    pub const fn severity(self) -> Severity {{").unwrap();
    writeln!(output, "        match self {{").unwrap();
    for entry in &registry.diag {
        let severity = match entry.severity.as_str() {
            "error" => "Error",
            "warning" => "Warning",
            "info" => "Info",
            _ => unreachable!(),
        };
        writeln!(
            output,
            "            Self::{} => Severity::{},",
            entry.name, severity
        )
        .unwrap();
    }
    writeln!(output, "        }}").unwrap();
    writeln!(output, "    }}").unwrap();
    writeln!(output).unwrap();

    writeln!(output, "    pub const fn all() -> &'static [Self] {{").unwrap();
    write!(output, "        &[").unwrap();
    for entry in &registry.diag {
        write!(output, "Self::{}, ", entry.name).unwrap();
    }
    writeln!(output, "]").unwrap();
    writeln!(output, "    }}").unwrap();
    writeln!(output).unwrap();

    writeln!(
        output,
        "    pub fn try_from_code(code: &str) -> Option<Self> {{"
    )
    .unwrap();
    writeln!(output, "        match code {{").unwrap();
    for entry in &registry.diag {
        writeln!(
            output,
            "            {:?} => Some(Self::{}),",
            entry.code, entry.name
        )
        .unwrap();
    }
    writeln!(output, "            _ => None,").unwrap();
    writeln!(output, "        }}").unwrap();
    writeln!(output, "    }}").unwrap();
    writeln!(output, "}}").unwrap();
    writeln!(output).unwrap();

    writeln!(output, "#[rustfmt::skip]").unwrap();
    writeln!(output, "impl serde::Serialize for DiagCode {{").unwrap();
    writeln!(
        output,
        "    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>"
    )
    .unwrap();
    writeln!(output, "    where").unwrap();
    writeln!(output, "        S: serde::Serializer,").unwrap();
    writeln!(output, "    {{").unwrap();
    writeln!(output, "        serializer.serialize_str(self.as_str())").unwrap();
    writeln!(output, "    }}").unwrap();
    writeln!(output, "}}").unwrap();

    Ok(normalize_trailing_newline(output))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostic_codegen_uses_semantic_names_and_registry_metadata() {
        let source = r#"
[[diag]]
code = "E0003"
name = "ForbiddenBidiControlChar"
rfc = "RFC-0001"
severity = "error"
summary = "BiDi controls are forbidden."
"#;
        let generated = generate_diagnostics(source).unwrap();
        assert!(generated.contains("pub enum DiagCode"));
        assert!(generated.contains("ForbiddenBidiControlChar"));
        assert!(generated.contains("\"E0003\""));
        assert!(generated.contains("pub const fn severity"));
    }

    #[test]
    fn diagnostic_registry_is_exact() {
        let source = include_str!("../../spec/diagnostics/error-registry.toml");
        let registry: RegistryFile = toml::from_str(source).unwrap();
        assert_eq!(registry.diag.len(), 102);
        assert!(
            registry
                .diag
                .iter()
                .any(|entry| entry.name == "InvalidToken")
        );
        assert!(registry.diag.iter().all(|entry| entry.code != "E0005"));
        assert!(
            registry.diag.iter().all(|entry| entry.code != "E0602"),
            "E0602 is retired and must not be registered"
        );
        for code in [
            "E0274", "E0201", "E0320", "E0250", "E0101", "E0410", "E0302", "E0289",
        ] {
            assert!(
                registry.diag.iter().any(|entry| entry.code == code),
                "missing sprint 78 diagnostic code {code}"
            );
        }
        for (code, name) in [
            ("E0601", "LockRankOrderViolation"),
            ("E0604", "IsolatedStateEscape"),
            ("E0606", "CancelErrWildcardForbidden"),
            ("E0610", "MainThreadAffinityBreach"),
            ("E0615", "NonSendAcrossFiber"),
            ("E0616", "NonShareAcrossThread"),
            ("E0618", "MissingAtomicOrdering"),
            ("E0619", "UnsupportedAtomicType"),
            ("E0620", "InvalidAtomicOrdering"),
            ("E0621", "InvalidThreadLocal"),
        ] {
            assert!(
                registry
                    .diag
                    .iter()
                    .any(|entry| entry.code == code && entry.name == name),
                "missing sprint 79 diagnostic {code} {name}"
            );
        }
        for (code, name) in [
            ("E0265", "RefinementRangeViolation"),
            ("E0281", "SealedInterfaceViolation"),
            ("E0622", "InvalidIntrinsic"),
            ("E0623", "UnsatisfiedWhereConstraint"),
        ] {
            assert!(
                registry
                    .diag
                    .iter()
                    .any(|entry| entry.code == code && entry.name == name),
                "missing v0.2.4 target-stdlib diagnostic {code} {name}"
            );
        }
        for (code, name) in [
            ("E0315", "HoldEscapeViolation"),
            ("E0316", "HoldAsymmetricRelease"),
            ("E0317", "HoldConditionalOrigin"),
        ] {
            assert!(
                registry
                    .diag
                    .iter()
                    .any(|entry| entry.code == code && entry.name == name),
                "missing RFC-0017 hold diagnostic {code} {name}"
            );
        }
        for (code, name) in [
            ("E0530", "BecomeNotInTailPosition"),
            ("E0531", "BecomeSignatureMismatch"),
            ("E0532", "BecomeEscapesStackFrame"),
            ("E0533", "BecomeCleanupViolation"),
            ("E0534", "BecomeTargetNotCall"),
            ("E0535", "TailAbiRegisterBudgetExceeded"),
        ] {
            assert!(
                registry
                    .diag
                    .iter()
                    .any(|entry| entry.code == code && entry.name == name),
                "missing become/tail ABI diagnostic {code} {name}"
            );
        }
        assert!(
            registry
                .diag
                .iter()
                .any(|entry| entry.code == "E0290" && entry.name == "CapabilitySliceViolation"),
            "missing RFC-0017 capability slice diagnostic E0290 CapabilitySliceViolation"
        );
    }

    #[test]
    fn syntax_codegen_contains_the_complete_sprint15_token_set() {
        let source = include_str!("../../spec/grammar/kor.ungrammar").replace("\r\n", "\n");
        let grammar = source.parse::<Grammar>().unwrap();
        let generated = generate_ast(&grammar).unwrap();
        for token in [
            "Module",
            "Import",
            "Func",
            "At",
            "DocComment",
            "FloatNumber",
            "ErrorToken",
            "QuestionDot",
            "FatArrow",
            "PlusPercent",
            "QuestionQuestion",
        ] {
            assert!(
                generated.contains(&format!("    {token} =")),
                "missing SyntaxKind::{token}"
            );
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum KindRef {
    Node(String),
    Token(String),
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Cardinality {
    One,
    Optional,
    Many,
}

impl Cardinality {
    fn merge(self, other: Self) -> Self {
        match (self, other) {
            (Self::Many, _) | (_, Self::Many) => Self::Many,
            (Self::Optional, _) | (_, Self::Optional) => Self::Optional,
            _ => Self::One,
        }
    }
}

#[derive(Clone, Debug)]
struct Field {
    name: String,
    kinds: Vec<KindRef>,
    cardinality: Cardinality,
}

struct TokenInfo {
    text: String,
    variant: String,
}

const KOR_TOKENS: &[(&str, &str)] = &[
    ("whitespace", "Whitespace"),
    ("line_comment", "LineComment"),
    ("doc_comment", "DocComment"),
    ("block_comment", "BlockComment"),
    ("ident", "Ident"),
    ("int_number", "IntNumber"),
    ("float_number", "FloatNumber"),
    ("string", "String"),
    ("byte_lit", "ByteLit"),
    ("module", "Module"),
    ("import", "Import"),
    ("as", "As"),
    ("export", "Export"),
    ("internal", "Internal"),
    ("private", "Private"),
    ("func", "Func"),
    ("static", "Static"),
    ("let", "Let"),
    ("const", "Const"),
    ("meta", "Meta"),
    ("extern", "Extern"),
    ("type", "Type"),
    ("return", "Return"),
    ("if", "If"),
    ("else", "Else"),
    ("guard", "Guard"),
    ("while", "While"),
    ("loop", "Loop"),
    ("for", "For"),
    ("in", "In"),
    ("break", "Break"),
    ("continue", "Continue"),
    ("struct", "Struct"),
    ("class", "Class"),
    ("interface", "Interface"),
    ("linear", "Linear"),
    ("pinned", "Pinned"),
    ("sealed", "Sealed"),
    ("enum", "Enum"),
    ("inout", "Inout"),
    ("move", "Move"),
    ("raw", "Raw"),
    ("try", "Try"),
    ("catch", "Catch"),
    ("throw", "Throw"),
    ("defer", "Defer"),
    ("errdefer", "Errdefer"),
    ("okdefer", "Okdefer"),
    ("true", "True"),
    ("false", "False"),
    ("null", "Null"),
    ("undefined", "Undefined"),
    ("become", "Become"),
    ("..=", "DotDotEq"),
    ("<<=", "ShlEq"),
    (">>=", "ShrEq"),
    ("+%", "PlusPercent"),
    ("-%", "MinusPercent"),
    ("*%", "StarPercent"),
    ("+|", "PlusPipe"),
    ("-|", "MinusPipe"),
    ("*|", "StarPipe"),
    ("+?", "PlusQuestion"),
    ("-?", "MinusQuestion"),
    ("*?", "StarQuestion"),
    ("/?", "SlashQuestion"),
    ("==", "EqEq"),
    ("!=", "BangEq"),
    ("<=", "LtEq"),
    (">=", "GtEq"),
    ("&&", "AmpAmp"),
    ("||", "PipePipe"),
    ("&=", "AmpEq"),
    ("|=", "PipeEq"),
    ("^=", "CaretEq"),
    ("+=", "PlusEq"),
    ("-=", "MinusEq"),
    ("*=", "StarEq"),
    ("/=", "SlashEq"),
    (".*", "DotStar"),
    ("?.", "QuestionDot"),
    ("??", "QuestionQuestion"),
    ("=>", "FatArrow"),
    ("::", "ColonColon"),
    ("..", "DotDot"),
    ("<<", "Shl"),
    (">>", "Shr"),
    ("^", "Caret"),
    ("~", "Tilde"),
    ("+", "Plus"),
    ("-", "Minus"),
    ("*", "Star"),
    ("/", "Slash"),
    ("%", "Percent"),
    ("=", "Eq"),
    ("!", "Bang"),
    ("<", "Lt"),
    (">", "Gt"),
    ("|", "Pipe"),
    ("&", "Amp"),
    ("?", "Question"),
    ("@", "At"),
    (".", "Dot"),
    (",", "Comma"),
    (":", "Colon"),
    (";", "Semicolon"),
    ("(", "LParen"),
    (")", "RParen"),
    ("{", "LBrace"),
    ("}", "RBrace"),
    ("[", "LBracket"),
    ("]", "RBracket"),
    ("common", "Common"),
    ("forward", "Forward"),
    ("distinct", "Distinct"),
    ("poly", "Poly"),
    ("thin", "Thin"),
];

// Grammar-declared words that must stay ordinary identifiers at lex time.
// They still get a SyntaxKind variant so the parser can re-tag a matched
// `Ident` with `bump_as`, but they are withheld from `from_token_text`, so
// `kor1` code such as `mask.union(other)` or a call to `assert(..)` keeps
// parsing exactly as before.
const CONTEXTUAL_TOKENS: &[&str] = &["union", "where", "requires", "ensures", "assert"];

fn is_contextual_token(text: &str) -> bool {
    CONTEXTUAL_TOKENS.contains(&text)
}

fn token_variant(text: &str) -> String {
    if let Some((_, variant)) = KOR_TOKENS.iter().find(|(token, _)| *token == text) {
        return (*variant).to_string();
    }
    pascal_case(text)
}

fn token_method(text: &str) -> String {
    let variant = token_variant(text);
    snake_case(&variant)
}

fn pascal_case(text: &str) -> String {
    let mut output = String::new();
    let mut capitalize = true;
    for character in text.chars() {
        if character == '_' || character.is_whitespace() {
            capitalize = true;
        } else if capitalize {
            output.extend(character.to_uppercase());
            capitalize = false;
        } else {
            output.push(character);
        }
    }
    output
}

fn snake_case(text: &str) -> String {
    let mut output = String::new();
    for (index, character) in text.chars().enumerate() {
        if character.is_uppercase() {
            if index > 0 {
                output.push('_');
            }
            output.extend(character.to_lowercase());
        } else {
            output.push(character);
        }
    }
    output
}

fn rust_method_name(name: &str) -> String {
    if matches!(
        name,
        "as" | "break"
            | "const"
            | "continue"
            | "crate"
            | "else"
            | "enum"
            | "extern"
            | "false"
            | "fn"
            | "for"
            | "if"
            | "impl"
            | "in"
            | "let"
            | "loop"
            | "match"
            | "mod"
            | "move"
            | "mut"
            | "pub"
            | "ref"
            | "return"
            | "self"
            | "Self"
            | "static"
            | "struct"
            | "super"
            | "trait"
            | "true"
            | "type"
            | "unsafe"
            | "use"
            | "where"
            | "while"
            | "async"
            | "await"
            | "dyn"
    ) {
        format!("{name}_")
    } else {
        name.to_string()
    }
}

fn pluralize(name: &str) -> String {
    if name.ends_with('s') {
        name.to_string()
    } else if let Some(stem) = name.strip_suffix('y') {
        format!("{stem}ies")
    } else {
        format!("{name}s")
    }
}

fn cardinality_of(rule: &Rule) -> Cardinality {
    match rule {
        Rule::Rep(_) => Cardinality::Many,
        Rule::Opt(_) => Cardinality::Optional,
        Rule::Labeled { rule, .. } => cardinality_of(rule),
        _ => Cardinality::One,
    }
}

fn collect_kinds(rule: &Rule, grammar: &Grammar, output: &mut Vec<KindRef>) {
    match rule {
        Rule::Node(node) => output.push(KindRef::Node(grammar[*node].name.clone())),
        Rule::Token(token) => output.push(KindRef::Token(grammar[*token].name.clone())),
        Rule::Seq(rules) | Rule::Alt(rules) => {
            for rule in rules {
                collect_kinds(rule, grammar, output);
            }
        }
        Rule::Opt(inner) | Rule::Rep(inner) | Rule::Labeled { rule: inner, .. } => {
            collect_kinds(inner, grammar, output);
        }
    }
}

fn add_field(fields: &mut Vec<Field>, field: Field) {
    if let Some(existing) = fields
        .iter_mut()
        .find(|existing| existing.name == field.name)
    {
        existing.cardinality = existing.cardinality.merge(field.cardinality);
        for kind in field.kinds {
            if !existing.kinds.contains(&kind) {
                existing.kinds.push(kind);
            }
        }
    } else {
        fields.push(field);
    }
}

fn collect_fields(
    rule: &Rule,
    grammar: &Grammar,
    cardinality: Cardinality,
    fields: &mut Vec<Field>,
) {
    match rule {
        Rule::Labeled { label, rule } => {
            let mut kinds = Vec::new();
            collect_kinds(rule, grammar, &mut kinds);
            add_field(
                fields,
                Field {
                    name: rust_method_name(label),
                    kinds,
                    cardinality: cardinality.merge(cardinality_of(rule)),
                },
            );
        }
        Rule::Node(node) => add_field(
            fields,
            Field {
                name: snake_case(&grammar[*node].name),
                kinds: vec![KindRef::Node(grammar[*node].name.clone())],
                cardinality,
            },
        ),
        Rule::Token(token) => {
            let text = grammar[*token].name.clone();
            add_field(
                fields,
                Field {
                    name: rust_method_name(&token_method(&text)),
                    kinds: vec![KindRef::Token(text)],
                    cardinality,
                },
            );
        }
        Rule::Seq(rules) | Rule::Alt(rules) => {
            for rule in rules {
                collect_fields(rule, grammar, cardinality, fields);
            }
        }
        Rule::Opt(inner) => collect_fields(
            inner,
            grammar,
            cardinality.merge(Cardinality::Optional),
            fields,
        ),
        Rule::Rep(inner) => {
            collect_fields(inner, grammar, cardinality.merge(Cardinality::Many), fields)
        }
    }
}

fn abstract_node_kinds(rule: &Rule, grammar: &Grammar) -> Vec<String> {
    if !matches!(rule, Rule::Alt(_)) {
        return Vec::new();
    }
    let mut names = Vec::new();
    if collect_abstract_nodes(rule, grammar, &mut names) && !names.is_empty() {
        names
    } else {
        Vec::new()
    }
}

fn collect_abstract_nodes(rule: &Rule, grammar: &Grammar, names: &mut Vec<String>) -> bool {
    match rule {
        Rule::Node(node) => {
            names.push(grammar[*node].name.clone());
            true
        }
        Rule::Alt(rules) => rules
            .iter()
            .all(|rule| collect_abstract_nodes(rule, grammar, names)),
        _ => false,
    }
}

// NodeKind variants declared in kor1/syntax/kind.kr. The kor1 AST generator
// below only emits handles for grammar rules whose names appear here.
const KOR1_NODE_KINDS: &[&str] = &[
    "SourceFile",
    "Attr",
    "ModuleDecl",
    "ImportDecl",
    "FuncDecl",
    "ExternFuncDecl",
    "StructDecl",
    "ClassDecl",
    "LinearClassDecl",
    "ViewStructDecl",
    "EnumDecl",
    "InterfaceDecl",
    "TypeAliasDecl",
    "UnitDecl",
    "MetaConstDecl",
    "FieldDecl",
    "EnumVariant",
    "Param",
    "TypeRef",
    "Block",
    "VarStmt",
    "ReturnStmt",
    "ThrowStmt",
    "BreakStmt",
    "ContinueStmt",
    "GuardStmt",
    "IfExpr",
    "WhileStmt",
    "ForStmt",
    "DeferStmt",
    "SwitchExpr",
    "SwitchArm",
    "RawBlockExpr",
    "TryExpr",
    "CatchExpr",
    "ExprStmt",
    "BinaryExpr",
    "UnaryExpr",
    "CallExpr",
    "FieldExpr",
    "IndexOrSliceExpr",
    "StructLitExpr",
    "ArrayLitExpr",
    "FmtStringExpr",
    "LiteralExpr",
    "IdentExpr",
    "DotVariantExpr",
    "ErrorNode",
    "QualIdent",
    "ImportList",
    "ImportItem",
    "AttrArgs",
    "AffineUnitDecl",
    "UnitExpr",
    "UnitFactor",
    "GenericParamList",
    "TypeGenericParam",
    "ConstGenericParam",
    "TypeBoundList",
    "TypeArgList",
    "ConformanceList",
    "FieldProj",
    "VariantPayload",
    "ParamList",
    "ReturnType",
    "EffectClause",
    "ArrowBody",
    "IfConstBinding",
    "LoopExpr",
    "PostfixDerefExpr",
    "RangeExpr",
    "ParenExpr",
    "TypeInstExpr",
    "ThisExpr",
    "ArgList",
    "StructFieldInit",
    "ElseBranch",
    "WildcardPattern",
    "RangePattern",
    "VariantPattern",
    "LiteralPattern",
    "IdentPattern",
    "DestroyDecl",
    "InitDecl",
    "SealedStructDecl",
    "CaseDecl",
    "CasePayload",
    "CaseField",
    "BindingPattern",
    "MixinDecl",
    "ExtendDecl",
    "UsesClause",
    "RequiresClause",
    "ImplementsClause",
    "AttrArg",
    "QualCallExpr",
    "Arg",
    "ViewDecl",
    "ClosureExpr",
    "ClosureParamList",
    "ClosureParam",
    "FnTypeRef",
    "FnParam",
    "YieldStmt",
    "BecomeStmt",
    "PropDecl",
    "OptFieldExpr",
    "OptCallExpr",
    "OptIndexExpr",
    "TrapExpr",
    "StructPattern",
    "StructPatField",
    "Missing",
    "TypeBound",
    "AssocBoundArg",
    "AssocEqArg",
    "AssociatedDecl",
    "ConstraintAtom",
    "ConstraintExpr",
    "FnType",
    "ErrorUnion",
    "PolyTypeRef",
    "ThinTypeRef",
    "LockStmt",
    "LensExpr",
    "LensAccessExpr",
    "ScopeStmt",
    "WithStmt",
    "WithBinding",
    "StaticDecl",
    "EnumCommon",
    "EnumVariantFields",
    "ForwardClause",
    "TupleTypeRef",
    "TupleExpr",
    "TupleFieldExpr",
    "UnionDecl",
    "MetaAssertDecl",
    "WhereClause",
    "ContractClause",
    "RangeRefinement",
];

const KOR1_KEYWORDS: &[&str] = &[
    "affine",
    "break",
    "catch",
    "class",
    "common",
    "const",
    "continue",
    "defer",
    "delta",
    "else",
    "enum",
    "errdefer",
    "export",
    "extern",
    "false",
    "for",
    "forward",
    "func",
    "guard",
    "if",
    "import",
    "in",
    "inout",
    "interface",
    "let",
    "linear",
    "meta",
    "module",
    "move",
    "null",
    "okdefer",
    "private",
    "raw",
    "return",
    "static",
    "struct",
    "switch",
    "throw",
    "true",
    "try",
    "type",
    "unit",
    "while",
];

// Ungrammar rule names whose kor1 NodeKind spelling differs (kor1 keeps its
// pre-ungrammar kind names for these expression/statement forms).
fn kor1_kind_alias(name: &str) -> &str {
    match name {
        "Literal" => "LiteralExpr",
        "IdentRef" => "IdentExpr",
        "DotVariant" => "DotVariantExpr",
        "PrefixExpr" => "UnaryExpr",
        "IndexExpr" => "IndexOrSliceExpr",
        "WhileExpr" => "WhileStmt",
        "ForExpr" => "ForStmt",
        "ThrowExpr" => "ThrowStmt",
        other => other,
    }
}

fn kor1_camel_case(snake: &str) -> String {
    let mut output = String::new();
    let mut capitalize = false;
    for character in snake.chars() {
        if character == '_' {
            capitalize = true;
        } else if capitalize {
            output.extend(character.to_uppercase());
            capitalize = false;
        } else {
            output.push(character);
        }
    }
    output
}

#[allow(clippy::unwrap_used)] // Formatting into a String is infallible.
fn generate_ast_kor1(grammar: &Grammar) -> Result<String, String> {
    let mut output = String::new();
    writeln!(
        output,
        "// @generated by cargo xtask codegen from spec/grammar/kor1.ungrammar \u{2014} DO NOT EDIT"
    )
    .unwrap();
    writeln!(output, "module syntax.ast_gen").unwrap();
    writeln!(output).unwrap();
    writeln!(output, "import std.str {{ Str }}").unwrap();
    writeln!(
        output,
        "import syntax.kind {{ NO_NODE, NodeKind, SyntaxNode, Token }}"
    )
    .unwrap();
    writeln!(
        output,
        "import syntax.tree {{ findChildKind, firstChildOf, nextSiblingOf, nthChildKind }}"
    )
    .unwrap();
    writeln!(output).unwrap();
    writeln!(output, "export view struct AstView {{").unwrap();
    writeln!(output, "    export src: Str").unwrap();
    writeln!(output, "    export toks: Token[]").unwrap();
    writeln!(output, "    export nodes: SyntaxNode[]").unwrap();
    writeln!(output, "}}").unwrap();
    writeln!(output).unwrap();
    writeln!(
        output,
        "export func tokText(ast: AstView, tokIdx: usize): Str {{"
    )
    .unwrap();
    writeln!(output, "    if tokIdx >= ast.toks.len {{").unwrap();
    writeln!(output, "        return \"\"").unwrap();
    writeln!(output, "    }}").unwrap();
    writeln!(output, "    const t = ast.toks[tokIdx]").unwrap();
    writeln!(output, "    return ast.src[t.start..t.start + t.len]").unwrap();
    writeln!(output, "}}").unwrap();
    writeln!(output).unwrap();
    writeln!(
        output,
        "export func nodeText(ast: AstView, id: u32): Str {{"
    )
    .unwrap();
    writeln!(
        output,
        "    if id == NO_NODE || id.toUsize() >= ast.nodes.len {{"
    )
    .unwrap();
    writeln!(output, "        return \"\"").unwrap();
    writeln!(output, "    }}").unwrap();
    writeln!(output, "    const n = ast.nodes[id.toUsize()]").unwrap();
    writeln!(
        output,
        "    if n.tokCount == 0 || n.firstTok >= ast.toks.len {{"
    )
    .unwrap();
    writeln!(output, "        return \"\"").unwrap();
    writeln!(output, "    }}").unwrap();
    writeln!(output, "    let lastTok = n.firstTok + n.tokCount - 1").unwrap();
    writeln!(output, "    if lastTok >= ast.toks.len {{").unwrap();
    writeln!(output, "        return \"\"").unwrap();
    writeln!(output, "    }}").unwrap();
    writeln!(output, "    const startByte = ast.toks[n.firstTok].start").unwrap();
    writeln!(
        output,
        "    const endByte = ast.toks[lastTok].start + ast.toks[lastTok].len"
    )
    .unwrap();
    writeln!(output, "    return ast.src[startByte..endByte]").unwrap();
    writeln!(output, "}}").unwrap();

    for node in grammar.iter() {
        let data = &grammar[node];
        let name = data.name.clone();
        if !KOR1_NODE_KINDS.contains(&name.as_str()) {
            continue;
        }
        if !abstract_node_kinds(&data.rule, grammar).is_empty() {
            continue;
        }
        writeln!(output).unwrap();
        writeln!(output, "export struct {name}Ast {{").unwrap();
        writeln!(output, "    export id: u32").unwrap();
        writeln!(
            output,
            "    export static func cast(ast: AstView, id: u32): {name}Ast? {{"
        )
        .unwrap();
        writeln!(
            output,
            "        if id == NO_NODE || id.toUsize() >= ast.nodes.len {{"
        )
        .unwrap();
        writeln!(output, "            return null").unwrap();
        writeln!(output, "        }}").unwrap();
        writeln!(
            output,
            "        if ast.nodes[id.toUsize()].kind != NodeKind.{name} {{"
        )
        .unwrap();
        writeln!(output, "            return null").unwrap();
        writeln!(output, "        }}").unwrap();
        writeln!(output, "        return {name}Ast {{ id: id }}").unwrap();
        writeln!(output, "    }}").unwrap();
        writeln!(output).unwrap();
        writeln!(
            output,
            "    export func syntax(ast: AstView): SyntaxNode {{"
        )
        .unwrap();
        writeln!(output, "        if this.id.toUsize() >= ast.nodes.len {{").unwrap();
        writeln!(output, "            return ast.nodes[0]").unwrap();
        writeln!(output, "        }}").unwrap();
        writeln!(output, "        return ast.nodes[this.id.toUsize()]").unwrap();
        writeln!(output, "    }}").unwrap();

        let mut fields = Vec::new();
        collect_fields(&data.rule, grammar, Cardinality::One, &mut fields);
        let mut used_names: BTreeSet<String> = BTreeSet::new();
        used_names.insert("cast".to_string());
        used_names.insert("syntax".to_string());
        let mut abstract_occurrences: Vec<String> = Vec::new();
        for field in &fields {
            if field.kinds.len() != 1 {
                continue;
            }
            let child_kind = match &field.kinds[0] {
                KindRef::Node(kind) => kind.clone(),
                KindRef::Token(_) => continue,
            };
            if !KOR1_NODE_KINDS.contains(&child_kind.as_str()) {
                // Abstract child (e.g. `left: Expr`): emit a SyntaxNode
                // accessor that finds the nth child whose kind is one of the
                // abstract rule's concrete kor1 kinds.
                let mut concretes: Vec<String> = Vec::new();
                for candidate in grammar.iter() {
                    if grammar[candidate].name == child_kind {
                        concretes = abstract_node_kinds(&grammar[candidate].rule, grammar)
                            .into_iter()
                            .map(|kind| kor1_kind_alias(&kind).to_string())
                            .filter(|kind| KOR1_NODE_KINDS.contains(&kind.as_str()))
                            .collect();
                        break;
                    }
                }
                if concretes.is_empty() {
                    continue;
                }
                let mut base = kor1_camel_case(&field.name);
                if base == "left" {
                    base = "lhs".to_string();
                } else if base == "right" {
                    base = "rhs".to_string();
                }
                if KOR1_KEYWORDS.contains(&base.as_str()) {
                    base = format!("{base}Node");
                }
                // Occurrence index among abstract fields of this struct with
                // the same concrete set: singular accessors pick that slot.
                let occ_key = concretes.join("|");
                let occ = abstract_occurrences
                    .iter()
                    .filter(|previous| *previous == &occ_key)
                    .count();
                abstract_occurrences.push(occ_key);
                let many = field.cardinality == Cardinality::Many;
                let cond = concretes
                    .iter()
                    .map(|kind| format!("k == NodeKind.{kind}"))
                    .collect::<Vec<_>>()
                    .join(" || ");
                if many {
                    let method = format!("{base}At");
                    writeln!(output).unwrap();
                    writeln!(
                        output,
                        "    export func {method}(ast: AstView, idx: usize): SyntaxNode {{"
                    )
                    .unwrap();
                    writeln!(output, "        let cur = firstChildOf(ast.nodes, this.id)").unwrap();
                    writeln!(output, "        let seen: usize = 0").unwrap();
                    writeln!(output, "        while cur != NO_NODE {{").unwrap();
                    writeln!(
                        output,
                        "            const k = ast.nodes[cur.toUsize()].kind"
                    )
                    .unwrap();
                    writeln!(output, "            if {cond} {{").unwrap();
                    writeln!(output, "                if seen == idx {{").unwrap();
                    writeln!(
                        output,
                        "                    return ast.nodes[cur.toUsize()]"
                    )
                    .unwrap();
                    writeln!(output, "                }}").unwrap();
                    writeln!(output, "                seen += 1").unwrap();
                    writeln!(output, "            }}").unwrap();
                    writeln!(output, "            cur = nextSiblingOf(ast.nodes, cur)").unwrap();
                    writeln!(output, "        }}").unwrap();
                    writeln!(output, "        return ast.nodes[this.id.toUsize()]").unwrap();
                    writeln!(output, "    }}").unwrap();
                } else {
                    let method = base.clone();
                    writeln!(output).unwrap();
                    writeln!(
                        output,
                        "    export func {method}(ast: AstView): SyntaxNode {{"
                    )
                    .unwrap();
                    writeln!(output, "        let cur = firstChildOf(ast.nodes, this.id)").unwrap();
                    writeln!(output, "        let seen: usize = 0").unwrap();
                    writeln!(output, "        while cur != NO_NODE {{").unwrap();
                    writeln!(
                        output,
                        "            const k = ast.nodes[cur.toUsize()].kind"
                    )
                    .unwrap();
                    writeln!(output, "            if {cond} {{").unwrap();
                    writeln!(output, "                if seen == {occ} {{").unwrap();
                    writeln!(
                        output,
                        "                    return ast.nodes[cur.toUsize()]"
                    )
                    .unwrap();
                    writeln!(output, "                }}").unwrap();
                    writeln!(output, "                seen += 1").unwrap();
                    writeln!(output, "            }}").unwrap();
                    writeln!(output, "            cur = nextSiblingOf(ast.nodes, cur)").unwrap();
                    writeln!(output, "        }}").unwrap();
                    writeln!(output, "        return ast.nodes[this.id.toUsize()]").unwrap();
                    writeln!(output, "    }}").unwrap();
                }
                continue;
            }
            let mut base = kor1_camel_case(&field.name);
            if base == "left" {
                base = "lhs".to_string();
            } else if base == "right" {
                base = "rhs".to_string();
            }
            if KOR1_KEYWORDS.contains(&base.as_str()) {
                base = format!("{base}Node");
            }
            let many = field.cardinality == Cardinality::Many;
            let mut method = if many {
                format!("{base}At")
            } else {
                base.clone()
            };
            let mut suffix = 2usize;
            while used_names.contains(&method) {
                method = if many {
                    format!("{base}At{suffix}")
                } else {
                    format!("{base}{suffix}")
                };
                suffix += 1;
            }
            used_names.insert(method.clone());
            if many {
                writeln!(output).unwrap();
                writeln!(
                    output,
                    "    export func {method}(ast: AstView, idx: usize): {child_kind}Ast? {{"
                )
                .unwrap();
                writeln!(output, "        const hit = nthChildKind(ast.nodes, this.id, NodeKind.{child_kind}, idx)").unwrap();
            } else {
                writeln!(output).unwrap();
                writeln!(
                    output,
                    "    export func {method}(ast: AstView): {child_kind}Ast? {{"
                )
                .unwrap();
                writeln!(
                    output,
                    "        const hit = findChildKind(ast.nodes, this.id, NodeKind.{child_kind})"
                )
                .unwrap();
            }
            writeln!(output, "        if hit == NO_NODE {{").unwrap();
            writeln!(output, "            return null").unwrap();
            writeln!(output, "        }}").unwrap();
            writeln!(output, "        return {child_kind}Ast.cast(ast, hit)").unwrap();
            writeln!(output, "    }}").unwrap();
        }
        writeln!(output, "}}").unwrap();
    }
    Ok(output)
}

#[allow(clippy::unwrap_used)] // Formatting into a String is infallible.
fn generate_ast(grammar: &Grammar) -> Result<String, String> {
    let mut tokens = Vec::new();
    let mut variants = BTreeSet::new();
    variants.insert("ErrorToken".to_string());
    variants.insert("Missing".to_string());
    variants.insert("Eof".to_string());

    let mut seen_token_texts = BTreeSet::<String>::new();
    for (text, variant) in KOR_TOKENS {
        if !seen_token_texts.insert((*text).to_string()) {
            continue;
        }
        if !variants.insert((*variant).to_string()) {
            return Err(format!("duplicate SyntaxKind::{variant}"));
        }
        tokens.push(TokenInfo {
            text: (*text).to_string(),
            variant: (*variant).to_string(),
        });
    }
    for token in grammar.tokens() {
        let text = grammar[token].name.clone();
        if !seen_token_texts.insert(text.clone()) {
            continue;
        }
        let variant = token_variant(&text);
        if !variants.insert(variant.clone()) {
            return Err(format!(
                "token `{text}` maps to duplicate SyntaxKind::{variant}"
            ));
        }
        tokens.push(TokenInfo { text, variant });
    }

    let mut nodes = vec!["Error".to_string()];
    nodes.extend(
        grammar
            .iter()
            .map(|node| grammar[node].name.clone())
            .collect::<Vec<_>>(),
    );
    for node in &nodes {
        if !variants.insert(node.clone()) {
            return Err(format!("duplicate SyntaxKind::{node}"));
        }
    }

    let mut output = String::new();
    writeln!(
        output,
        "//@ generated by `cargo xtask codegen` from spec/grammar/kor.ungrammar"
    )
    .unwrap();
    writeln!(output, "//@ do not edit by hand").unwrap();
    writeln!(output).unwrap();
    writeln!(output, "#[rustfmt::skip]").unwrap();
    writeln!(output, "use rowan::ast::AstNode;").unwrap();
    writeln!(output, "#[rustfmt::skip]").unwrap();
    writeln!(output, "use rowan::{{SyntaxNode, SyntaxToken}};").unwrap();
    writeln!(output).unwrap();
    writeln!(output, "#[rustfmt::skip]").unwrap();
    writeln!(
        output,
        "#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]"
    )
    .unwrap();
    writeln!(output, "#[repr(u16)]").unwrap();
    writeln!(output, "#[allow(clippy::upper_case_acronyms)]").unwrap();
    writeln!(output, "pub enum SyntaxKind {{").unwrap();

    let mut kind_names = vec!["ErrorToken".to_string(), "Missing".to_string()];
    kind_names.extend(tokens.iter().map(|token| token.variant.clone()));
    kind_names.extend(nodes.iter().cloned());
    kind_names.push("Eof".to_string());
    if kind_names.len() > u16::MAX as usize {
        return Err("grammar exceeds the u16 SyntaxKind range".into());
    }
    for (discriminant, name) in kind_names.iter().enumerate() {
        writeln!(output, "    {name} = {discriminant},").unwrap();
    }
    writeln!(output, "}}").unwrap();
    writeln!(output).unwrap();

    writeln!(output, "#[rustfmt::skip]").unwrap();
    writeln!(output, "impl From<SyntaxKind> for rowan::SyntaxKind {{").unwrap();
    writeln!(output, "    fn from(kind: SyntaxKind) -> Self {{").unwrap();
    writeln!(output, "        Self(kind as u16)").unwrap();
    writeln!(output, "    }}").unwrap();
    writeln!(output, "}}").unwrap();
    writeln!(output).unwrap();

    writeln!(output, "#[rustfmt::skip]").unwrap();
    writeln!(
        output,
        "#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]"
    )
    .unwrap();
    writeln!(output, "pub struct KorLanguage;").unwrap();
    writeln!(output).unwrap();
    writeln!(output, "#[rustfmt::skip]").unwrap();
    writeln!(output, "impl rowan::Language for KorLanguage {{").unwrap();
    writeln!(output, "    type Kind = SyntaxKind;").unwrap();
    writeln!(output).unwrap();
    writeln!(
        output,
        "    fn kind_from_raw(raw: rowan::SyntaxKind) -> Self::Kind {{"
    )
    .unwrap();
    writeln!(output, "        match raw.0 {{").unwrap();
    for (discriminant, name) in kind_names.iter().enumerate() {
        writeln!(output, "            {discriminant} => SyntaxKind::{name},").unwrap();
    }
    writeln!(output, "            _ => SyntaxKind::Error,").unwrap();
    writeln!(output, "        }}").unwrap();
    writeln!(output, "    }}").unwrap();
    writeln!(output).unwrap();
    writeln!(
        output,
        "    fn kind_to_raw(kind: Self::Kind) -> rowan::SyntaxKind {{"
    )
    .unwrap();
    writeln!(output, "        kind.into()").unwrap();
    writeln!(output, "    }}").unwrap();
    writeln!(output, "}}").unwrap();
    writeln!(output).unwrap();

    writeln!(output, "#[rustfmt::skip]").unwrap();
    writeln!(output, "impl SyntaxKind {{").unwrap();
    writeln!(
        output,
        "    pub fn from_token_text(text: &str) -> Option<Self> {{"
    )
    .unwrap();
    writeln!(output, "        match text {{").unwrap();
    for token in &tokens {
        if is_contextual_token(&token.text) {
            continue;
        }
        writeln!(
            output,
            "            {:?} => Some(Self::{}),",
            token.text, token.variant
        )
        .unwrap();
    }
    writeln!(output, "            _ => None,").unwrap();
    writeln!(output, "        }}").unwrap();
    writeln!(output, "    }}").unwrap();
    writeln!(output).unwrap();
    writeln!(output, "    pub const fn is_trivia(self) -> bool {{").unwrap();
    let trivia = tokens
        .iter()
        .filter(|token| {
            matches!(
                token.text.as_str(),
                "whitespace" | "line_comment" | "doc_comment" | "block_comment"
            )
        })
        .map(|token| format!("Self::{}", token.variant))
        .collect::<Vec<_>>();
    if trivia.is_empty() {
        writeln!(output, "        false").unwrap();
    } else {
        writeln!(output, "        matches!(self, {})", trivia.join(" | ")).unwrap();
    }
    writeln!(output, "    }}").unwrap();
    writeln!(output, "}}").unwrap();
    writeln!(output).unwrap();

    for node in grammar.iter() {
        let data = &grammar[node];
        let abstract_kinds = abstract_node_kinds(&data.rule, grammar);
        let is_abstract = !abstract_kinds.is_empty();
        let cast_kinds = if is_abstract {
            abstract_kinds.clone()
        } else {
            vec![data.name.clone()]
        };

        writeln!(output, "#[rustfmt::skip]").unwrap();
        writeln!(output, "#[derive(Debug, Clone, PartialEq, Eq, Hash)]").unwrap();
        writeln!(output, "pub struct {} {{", data.name).unwrap();
        writeln!(output, "    syntax: SyntaxNode<KorLanguage>,").unwrap();
        writeln!(output, "}}").unwrap();
        writeln!(output).unwrap();
        writeln!(output, "#[rustfmt::skip]").unwrap();
        writeln!(output, "impl std::ops::Deref for {} {{", data.name).unwrap();
        writeln!(output, "    type Target = SyntaxNode<KorLanguage>;").unwrap();
        writeln!(
            output,
            "    fn deref(&self) -> &Self::Target {{ &self.syntax }}"
        )
        .unwrap();
        writeln!(output, "}}").unwrap();
        writeln!(output).unwrap();
        writeln!(output, "#[rustfmt::skip]").unwrap();
        writeln!(output, "impl rowan::ast::AstNode for {} {{", data.name).unwrap();
        writeln!(output, "    type Language = KorLanguage;").unwrap();
        writeln!(output).unwrap();
        writeln!(output, "    fn can_cast(kind: SyntaxKind) -> bool {{").unwrap();
        let cast_patterns = cast_kinds
            .iter()
            .map(|kind| format!("SyntaxKind::{kind}"))
            .collect::<Vec<_>>()
            .join(" | ");
        writeln!(output, "        matches!(kind, {cast_patterns})").unwrap();
        writeln!(output, "    }}").unwrap();
        writeln!(output).unwrap();
        writeln!(
            output,
            "    fn cast(node: SyntaxNode<KorLanguage>) -> Option<Self> {{"
        )
        .unwrap();
        writeln!(output, "        if Self::can_cast(node.kind()) {{").unwrap();
        writeln!(output, "            Some(Self {{ syntax: node }})").unwrap();
        writeln!(output, "        }} else {{").unwrap();
        writeln!(output, "            None").unwrap();
        writeln!(output, "        }}").unwrap();
        writeln!(output, "    }}").unwrap();
        writeln!(output).unwrap();
        writeln!(
            output,
            "    fn syntax(&self) -> &SyntaxNode<KorLanguage> {{ &self.syntax }}"
        )
        .unwrap();
        writeln!(output, "}}").unwrap();
        writeln!(output).unwrap();

        writeln!(output, "#[rustfmt::skip]").unwrap();
        writeln!(output, "impl {} {{", data.name).unwrap();
        if is_abstract {
            for kind in &abstract_kinds {
                let method = snake_case(kind);
                writeln!(
                    output,
                    "    pub fn {method}(&self) -> Option<{kind}> {{ {kind}::cast(self.syntax.clone()) }}"
                )
                .unwrap();
                writeln!(output).unwrap();
            }
        } else {
            let mut fields = Vec::new();
            collect_fields(&data.rule, grammar, Cardinality::One, &mut fields);
            for (field_index, field) in fields.iter().enumerate() {
                let occurrence = fields[..field_index]
                    .iter()
                    .filter(|previous| previous.kinds == field.kinds)
                    .count();
                if field.kinds.is_empty() {
                    continue;
                }
                let method = if field.cardinality == Cardinality::Many {
                    rust_method_name(&pluralize(&field.name))
                } else {
                    field.name.clone()
                };
                let all_tokens = field
                    .kinds
                    .iter()
                    .all(|kind| matches!(kind, KindRef::Token(_)));
                let all_nodes = field
                    .kinds
                    .iter()
                    .all(|kind| matches!(kind, KindRef::Node(_)));
                if all_tokens {
                    let token_patterns = field
                        .kinds
                        .iter()
                        .map(|kind| match kind {
                            KindRef::Token(text) => format!("SyntaxKind::{}", token_variant(text)),
                            KindRef::Node(_) => unreachable!(),
                        })
                        .collect::<Vec<_>>()
                        .join(" | ");
                    if field.cardinality == Cardinality::Many {
                        writeln!(
                        output,
                        "    pub fn {method}(&self) -> impl Iterator<Item = SyntaxToken<KorLanguage>> + '_ {{"
                    )
                    .unwrap();
                        writeln!(
                        output,
                        "        self.syntax.children_with_tokens().filter_map(|element| element.into_token()).filter(|token| matches!(token.kind(), {token_patterns}))"
                    )
                    .unwrap();
                    } else {
                        writeln!(
                            output,
                            "    pub fn {method}(&self) -> Option<SyntaxToken<KorLanguage>> {{"
                        )
                        .unwrap();
                        if occurrence == 0 {
                            writeln!(
                                output,
                                "        self.syntax.children_with_tokens().filter_map(|element| element.into_token()).find(|token| matches!(token.kind(), {token_patterns}))"
                            )
                            .unwrap();
                        } else {
                            writeln!(
                                output,
                                "        self.syntax.children_with_tokens().filter_map(|element| element.into_token()).filter(|token| matches!(token.kind(), {token_patterns})).nth({occurrence})"
                            )
                            .unwrap();
                        }
                    }
                } else if all_nodes {
                    let node_kinds = field
                        .kinds
                        .iter()
                        .map(|kind| match kind {
                            KindRef::Node(name) => name.clone(),
                            KindRef::Token(_) => unreachable!(),
                        })
                        .collect::<Vec<_>>();
                    if node_kinds.len() == 1 {
                        let node_type = &node_kinds[0];
                        if field.cardinality == Cardinality::Many {
                            writeln!(
                            output,
                            "    pub fn {method}(&self) -> impl Iterator<Item = {node_type}> + '_ {{"
                        )
                        .unwrap();
                            writeln!(
                                output,
                                "        self.syntax.children().filter_map({node_type}::cast)"
                            )
                            .unwrap();
                        } else {
                            writeln!(
                                output,
                                "    pub fn {method}(&self) -> Option<{node_type}> {{"
                            )
                            .unwrap();
                            if occurrence == 0 {
                                writeln!(
                                    output,
                                    "        self.syntax.children().find_map({node_type}::cast)"
                                )
                                .unwrap();
                            } else {
                                writeln!(
                                    output,
                                    "        self.syntax.children().filter_map({node_type}::cast).nth({occurrence})"
                                )
                                .unwrap();
                            }
                        }
                    } else {
                        let node_patterns = node_kinds
                            .iter()
                            .map(|kind| format!("SyntaxKind::{kind}"))
                            .collect::<Vec<_>>()
                            .join(" | ");
                        if field.cardinality == Cardinality::Many {
                            writeln!(
                                output,
                                "    pub fn {method}(&self) -> impl Iterator<Item = SyntaxNode<KorLanguage>> + '_ {{"
                            )
                            .unwrap();
                            writeln!(
                                output,
                                "        self.syntax.children().filter(|node| matches!(node.kind(), {node_patterns}))"
                            )
                            .unwrap();
                        } else if occurrence == 0 {
                            writeln!(
                                output,
                                "    pub fn {method}(&self) -> Option<SyntaxNode<KorLanguage>> {{"
                            )
                            .unwrap();
                            writeln!(
                                output,
                                "        self.syntax.children().find(|node| matches!(node.kind(), {node_patterns}))"
                            )
                            .unwrap();
                        } else {
                            writeln!(
                                output,
                                "    pub fn {method}(&self) -> Option<SyntaxNode<KorLanguage>> {{"
                            )
                            .unwrap();
                            writeln!(
                                output,
                                "        self.syntax.children().filter(|node| matches!(node.kind(), {node_patterns})).nth({occurrence})"
                            )
                            .unwrap();
                        }
                    }
                } else {
                    return Err(format!(
                        "field `{}` on `{}` mixes node and token kinds, which KOR-0 codegen does not support",
                        field.name, data.name
                    ));
                }
                writeln!(output, "    }}").unwrap();
                writeln!(output).unwrap();
            }
        }
        writeln!(output, "}}").unwrap();
        writeln!(output).unwrap();
    }

    Ok(normalize_trailing_newline(output))
}
