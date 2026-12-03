#![allow(clippy::unwrap_used)]

use kor_base::FileId;
use kor_diag::DiagnosticBag;
use kor_fmt::{FormatError, FormatOptions, format_source};
use kor_syntax::SyntaxKind;

fn format(source: &str) -> String {
    format_source(source, &FormatOptions::default()).unwrap()
}

fn parse_errors(source: &str) -> usize {
    let mut diagnostics = DiagnosticBag::default();
    let _ = kor_parser::parse(source, FileId(0), &mut diagnostics);
    diagnostics.items().len()
}

#[test]
fn formats_a_messy_file_to_canonical_shape() {
    let source = "@profile(.native)\nmodule app.main\nimport phys.units {Meter,Speed}\nstruct Point{\nx:i32\ny:i32\n}\nexport func main():i32{\nconst p=Point{x:1,y:2}\nreturn p.x+p.y\n}\n";
    let expected = "@profile(.native)\nmodule app.main\n\nimport phys.units { Meter, Speed }\n\nstruct Point {\n    x: i32\n    y: i32\n}\n\nexport func main(): i32 {\n    const p = Point { x: 1, y: 2 }\n    return p.x + p.y\n}\n";
    assert_eq!(format(source), expected);
}

#[test]
fn keeps_inline_and_standalone_comments() {
    let source = "module app.main\n// top level\nfunc f(): i32 {\nconst x=1 // inline\n// standalone\nreturn x\n}\n";
    let output = format(source);
    assert!(output.contains("// top level"));
    assert!(output.contains("const x = 1 // inline"));
    assert!(output.contains("    // standalone"));
}

#[test]
fn formats_if_else_and_switch_arms() {
    let source = "export func f(n:i32):i32{\nif n>0{\nreturn 1\n}else{\nreturn switch n{\n0=>2\n1=>3\n}\n}\n}\n";
    let output = format(source);
    assert!(output.contains("if n > 0 {"));
    assert!(output.contains("} else {"));
    assert!(output.contains("switch n {"));
    assert!(output.contains("0 => 2"));
    assert_eq!(format(&output), output);
}

#[test]
fn rejects_sources_with_parse_errors() {
    let error = format_source("func broken( {", &FormatOptions::default()).unwrap_err();
    assert!(matches!(error, FormatError::SyntaxErrors { count } if count > 0));
}

#[test]
fn output_has_no_trailing_whitespace_and_one_final_newline() {
    let output = format("module app.main\n\n\n");
    assert!(output.ends_with('\n'));
    assert!(!output.ends_with("\n\n"));
    for line in output.lines() {
        assert_eq!(line.trim_end(), line);
    }
}

#[test]
fn comments_survive_in_order() {
    let source = "/* a */\nmodule app.main\n/// docs\nfunc f() {\n// body\n}\n";
    let output = format(source);
    let comments = |text: &str| {
        let mut diagnostics = DiagnosticBag::default();
        let root = kor_parser::parse(text, FileId(0), &mut diagnostics);
        root.descendants_with_tokens()
            .filter_map(|element| element.into_token())
            .filter(|token| {
                matches!(
                    token.kind(),
                    SyntaxKind::LineComment | SyntaxKind::DocComment | SyntaxKind::BlockComment
                )
            })
            .map(|token| token.text().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(comments(source), comments(&output));
    assert_eq!(parse_errors(&output), 0);
}
#[test]
fn formats_units_raw_extern_and_generics_canonically() {
    let source = "module app.main\nimport phys.units {Speed}\nexport unit Second:f64\nexport affine unit Position delta Second:f64\nmeta const CAP:usize=4\nexport raw extern \"C\" func put(p:u8 ro*):i32!Io\nexport func area<T>(x:T):T{\nreturn raw{x}\n}\n";
    let expected = "module app.main\n\nimport phys.units { Speed }\n\nexport unit Second: f64\n\nexport affine unit Position delta Second: f64\n\nmeta const CAP: usize = 4\n\nexport raw extern \"C\" func put(p: u8 ro*): i32 ! Io\n\nexport func area<T>(x: T): T {\n    return raw {\n        x\n    }\n}\n";
    assert_eq!(format(source), expected);
}

#[test]
fn unit_exponents_stay_tight() {
    let output = format("module app.main\nexport unit Accel = Meter / Second ^ 2\n");
    assert!(output.contains("Second^2"), "{output}");
}

#[test]
fn subslices_format_without_range_spacing() {
    let source = "export func f(s:u8[],arr:i32[4]){\nconst a=s[0..4]\nconst b=arr[1..=3]\nconst c=s[start..start+len]\n}\n";
    let output = format(source);
    assert!(output.contains("s[0..4]"), "{output}");
    assert!(output.contains("arr[1..=3]"), "{output}");
    assert!(output.contains("s[start..start + len]"), "{output}");
    assert_eq!(format(&output), output);
}
