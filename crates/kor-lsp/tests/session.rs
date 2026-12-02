#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};

use kor_lsp::features;
use kor_lsp::position::{LspPosition, byte_offset_to_lsp_pos};
use kor_lsp::state::WorkspaceEngine;

fn fixture(workspace: &str, file: &str) -> PathBuf {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/conformance/positive")
        .join(workspace)
        .join(file);
    std::fs::canonicalize(path)
        .map(|path| {
            let text = path.to_string_lossy();
            text.strip_prefix("\\\\?\\")
                .map(PathBuf::from)
                .unwrap_or(path)
        })
        .unwrap()
}

fn position(source: &str, needle: &str, within: usize) -> LspPosition {
    let offset = source.find(needle).unwrap() + within;
    byte_offset_to_lsp_pos(source, offset as u32)
}

fn open(workspace: &str, file: &str) -> (WorkspaceEngine, PathBuf, String) {
    let path = fixture(workspace, file);
    let source = std::fs::read_to_string(&path).unwrap();
    let mut engine = WorkspaceEngine::new();
    engine.open_document(path.clone(), source.clone());
    (engine, path, source)
}

#[test]
fn units_workspace_publishes_clean_diagnostics() {
    let (mut engine, path, _) = open("units_physics", "main.kr");
    let diagnostics = engine.diagnostics();
    let main = diagnostics
        .iter()
        .find(|(candidate, _)| candidate == &path)
        .map(|(_, diagnostics)| diagnostics)
        .unwrap();
    assert!(main.is_empty(), "{main:#?}");
}

#[test]
fn hover_shows_inferred_unit_type_and_signature() {
    let (mut engine, path, source) = open("units_physics", "main.kr");
    let v1 = features::hover(&mut engine, &path, position(&source, "v1", 1)).unwrap();
    assert!(v1["contents"]["value"].as_str().unwrap().contains("Speed"));

    let call = position(&source, "phys.travelPosition", "phys.".len() + 2);
    let function = features::hover(&mut engine, &path, call).unwrap();
    let value = function["contents"]["value"].as_str().unwrap();
    assert!(value.contains("func travelPosition"));
    assert!(value.contains("Position"));
}

#[test]
fn definition_crosses_modules_and_resolves_imported_functions() {
    let (mut engine, path, source) = open("units_physics", "main.kr");
    let call = position(&source, "phys.accelStep", "phys.".len() + 1);
    let definition = features::definition(&mut engine, &path, call).unwrap();
    assert!(
        definition["uri"]
            .as_str()
            .unwrap()
            .contains("phys/units.kr")
    );

    let (mut engine, path, source) = open("generics_and_interfaces", "main.kr");
    let call = position(&source, "doubleArea(r)", 1);
    let definition = features::definition(&mut engine, &path, call).unwrap();
    assert!(
        definition["uri"]
            .as_str()
            .unwrap()
            .contains("geo/traits.kr")
    );
}

#[test]
fn document_symbols_include_type_children() {
    let (mut engine, path, _) = open("generics_and_interfaces", "main.kr");
    let symbols = features::document_symbols(&mut engine, &path);
    let rect = symbols
        .as_array()
        .unwrap()
        .iter()
        .find(|symbol| symbol["name"] == "Rect")
        .unwrap();
    let names = rect["children"]
        .as_array()
        .unwrap()
        .iter()
        .map(|child| child["name"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert!(names.contains(&"w"));
    assert!(names.contains(&"h"));
    assert!(names.contains(&"area"));
}

#[test]
fn module_completion_only_offers_exported_members() {
    let (mut engine, path, source) = open("units_physics", "main.kr");
    let offset = source.find("phys.accelStep").unwrap() + "phys.".len();
    let completion = features::completion(
        &mut engine,
        &path,
        byte_offset_to_lsp_pos(&source, offset as u32),
    );
    let labels = completion["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["label"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert!(labels.contains(&"accelStep"));
    assert!(labels.contains(&"travelPosition"));
}

#[test]
fn diagnostics_update_after_change_and_clear_after_fix() {
    let (mut engine, path, source) = open("units_physics", "main.kr");
    let broken = source.replace(
        "return (p1.value + ratio).truncToI32()",
        "const bad = Meter(1.0) + Second(2.0)\n    return (p1.value + ratio).truncToI32()",
    );
    engine.change_document(&path, broken);
    let diagnostics = engine.diagnostics();
    let main = diagnostics
        .iter()
        .find(|(candidate, _)| candidate == &path)
        .map(|(_, diagnostics)| diagnostics)
        .unwrap();
    assert!(
        main.iter()
            .any(|diagnostic| diagnostic.code.as_str() == "E0220"),
        "{main:#?}"
    );
    engine.change_document(&path, source);
    let diagnostics = engine.diagnostics();
    let main = diagnostics
        .iter()
        .find(|(candidate, _)| candidate == &path)
        .map(|(_, diagnostics)| diagnostics)
        .unwrap();
    assert!(main.is_empty(), "{main:#?}");
}

#[test]
fn formatting_returns_one_full_document_edit_for_messy_text() {
    let (mut engine, path, source) = open("units_physics", "main.kr");
    let messy = source.replace("export func main(): i32 {", "export func main():i32{");
    engine.change_document(&path, messy);
    let edits = features::formatting(&mut engine, &path);
    assert_eq!(edits.as_array().unwrap().len(), 1);
}

#[test]
fn barrier_two_private_body_edit_does_not_recheck_dependent_module() {
    let (mut engine, main_path, _) = open("units_physics", "main.kr");
    let units_path = fixture("units_physics", "phys/units.kr");
    let units = std::fs::read_to_string(&units_path).unwrap();
    let _ = engine.diagnostics();
    let before = engine.q4_runs(&main_path);

    let private_edit = units.replace("return v0 + a * dt", "return v0 + a * dt + Speed(0.0)");
    engine.change_document(&units_path, private_edit);
    let _ = engine.diagnostics();
    assert_eq!(engine.q4_runs(&main_path), before);

    let export_edit = units.replace(
        "export func accelStep(v0: Speed, a: Accel, dt: Second): Speed",
        "export func accelStep(v0: Speed, a: Accel, dt: Second, extra: Speed): Speed",
    );
    engine.change_document(&units_path, export_edit);
    let _ = engine.diagnostics();
    assert!(engine.q4_runs(&main_path) > before);
}

#[test]
fn definitions_use_real_file_uris_for_both_platforms() {
    let (mut engine, path, source) = open("units_physics", "main.kr");
    let call = position(&source, "phys.accelStep", "phys.".len() + 1);
    let definition = features::definition(&mut engine, &path, call).unwrap();
    let uri = definition["uri"].as_str().unwrap();
    assert!(uri.starts_with("file://"));
    assert!(!uri.contains('\\'));
    let _ = Path::new(uri);
}
#[test]
fn enum_variant_field_and_import_selector_definitions_work() {
    let (mut engine, path, source) = open("tagged_unions", "main.kr");
    let offset = source.find("Shape.Circle").unwrap() + "Shape.".len() + 1;
    let definition = features::definition(
        &mut engine,
        &path,
        byte_offset_to_lsp_pos(&source, offset as u32),
    )
    .unwrap();
    assert!(
        definition["uri"]
            .as_str()
            .unwrap()
            .contains("geo/shapes.kr")
    );

    let (mut engine, path, source) = open("generics_and_interfaces", "main.kr");
    let offset = source.find("c.first").unwrap() + "c.".len() + 1;
    let definition = features::definition(
        &mut engine,
        &path,
        byte_offset_to_lsp_pos(&source, offset as u32),
    )
    .unwrap();
    assert!(
        definition["uri"]
            .as_str()
            .unwrap()
            .contains("geo/traits.kr")
    );

    let (mut engine, path, source) = open("units_physics", "main.kr");
    let offset = source.find("Meter, Second").unwrap() + 1;
    let definition = features::definition(
        &mut engine,
        &path,
        byte_offset_to_lsp_pos(&source, offset as u32),
    )
    .unwrap();
    assert!(
        definition["uri"]
            .as_str()
            .unwrap()
            .contains("phys/units.kr")
    );
}

#[test]
fn this_completion_offers_type_members() {
    let (mut engine, path, source) = open("generics_and_interfaces", "main.kr");
    let offset = source.find("this.w * this.h").unwrap() + "this.".len();
    let completion = features::completion(
        &mut engine,
        &path,
        byte_offset_to_lsp_pos(&source, offset as u32),
    );
    let labels = completion["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["label"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert!(labels.contains(&"w"));
    assert!(labels.contains(&"h"));
}
