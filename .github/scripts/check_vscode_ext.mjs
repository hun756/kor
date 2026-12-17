#!/usr/bin/env node
// Validates the VS Code extension manifest, language configuration, and
// TextMate grammar; also checks the core KOR 1.0 token coverage.
import { readFileSync, existsSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, "../..");
const extDir = join(root, "editors/vscode-kor");
const required = [
  "package.json",
  "language-configuration.json",
  "syntaxes/kor.tmLanguage.json",
  "src/extension.ts",
  "tsconfig.json",
  "README.md",
];
for (const rel of required) {
  const path = join(extDir, rel);
  if (!existsSync(path)) {
    console.error(`KOR_VSCODE_EXT_FAIL missing ${rel}`);
    process.exit(1);
  }
}
const readJson = (rel) => JSON.parse(readFileSync(join(extDir, rel), "utf8"));
const pkg = readJson("package.json");
const lang = readJson("language-configuration.json");
readJson("tsconfig.json");
const grammar = readJson("syntaxes/kor.tmLanguage.json");
// Regex escapes like `Alloc\.Heap` normalize to the literal names checked below.
const grammarText = JSON.stringify(grammar).replace(/\\\\/g, "");
const keywords = [
  "module", "import", "export", "private", "internal", "func", "extern",
  "struct", "class", "enum", "interface", "type", "implements", "let", "const",
  "meta", "pure", "uses", "forbids", "with", "inout", "move", "in", "raw",
  "pinned", "linear", "sealed", "poly", "destroy", "defer", "try", "catch",
  "throw", "become", "return", "if", "else", "switch", "for", "while", "loop",
  "break", "continue", "as", "true", "false", "null", "none", "this",
];
const attrs = ["profile", "inline", "cold", "trust_effects", "kabi", "verify"];
const effects = [
  "Alloc.Heap", "Alloc.Frame", "Fs.Read", "Fs.Write", "Net.Connect", "Net.Listen",
  "Io.Console", "Clock", "Rand", "Env", "Spawn", "Suspend", "Foreign", "Diag",
  "Blocking", "Unbounded", "Nondeterministic", "Observability",
];
const types = [
  "Simd", "UninitArray", "List", "FixedList", "SmallList", "Arena", "str",
  "usize", "isize", "f32", "f64", "never", "bool", "void",
];
const intrinsics = [
  "needsDrop", "dropInPlace", "isPinned", "isLinear", "ptrDangling",
  "staticAssert", "sizeOf", "alignOf",
];
const missing = [];
for (const word of [...keywords, ...attrs, ...effects, ...types, ...intrinsics]) {
  if (!grammarText.includes(word)) missing.push(word);
}
if (missing.length > 0) {
  console.error(`KOR_VSCODE_EXT_FAIL grammar missing: ${missing.join(", ")}`);
  process.exit(1);
}
if (pkg.contributes?.languages?.[0]?.id !== "kor") {
  console.error("KOR_VSCODE_EXT_FAIL language id must be kor");
  process.exit(1);
}
if (pkg.contributes?.grammars?.[0]?.scopeName !== "source.kor") {
  console.error("KOR_VSCODE_EXT_FAIL scope must be source.kor");
  process.exit(1);
}
const props = pkg.contributes?.configuration?.properties ?? {};
for (const key of ["kor.server.path", "kor.server.args", "kor.trace.server"]) {
  if (!(key in props)) {
    console.error(`KOR_VSCODE_EXT_FAIL missing setting ${key}`);
    process.exit(1);
  }
}
if (JSON.stringify(props["kor.server.args"]?.default) !== JSON.stringify(["lsp"])) {
  console.error("KOR_VSCODE_EXT_FAIL kor.server.args default must be [\"lsp\"]");
  process.exit(1);
}
const commands = (pkg.contributes?.commands ?? []).map((c) => c.command);
if (!commands.includes("kor.restartServer")) {
  console.error("KOR_VSCODE_EXT_FAIL missing kor.restartServer command");
  process.exit(1);
}
const activation = pkg.activationEvents ?? [];
if (!activation.some((e) => e === "onLanguage:kor")) {
  console.error("KOR_VSCODE_EXT_FAIL missing onLanguage:kor activation");
  process.exit(1);
}
if (!lang.comments || !Array.isArray(lang.brackets)) {
  console.error("KOR_VSCODE_EXT_FAIL invalid language configuration");
  process.exit(1);
}
const regexes = [];
const walk = (value) => {
  if (Array.isArray(value)) {
    for (const item of value) walk(item);
  } else if (value && typeof value === "object") {
    for (const [key, item] of Object.entries(value)) {
      if ((key === "match" || key === "begin" || key === "end") && typeof item === "string") {
        regexes.push(item);
      } else if (key === "beginCaptures" || key === "endCaptures" || key === "captures" || key === "patterns" || key === "repository") {
        walk(item);
      }
    }
  }
};
walk(grammar);
for (const pattern of regexes) {
  try {
    new RegExp(pattern);
  } catch (error) {
    console.error(`KOR_VSCODE_EXT_FAIL invalid TextMate regex ${pattern}: ${error}`);
    process.exit(1);
  }
}
console.log(
  `KOR_VSCODE_EXT_OK grammar=${grammar.scopeName} keywords=${keywords.length} ` +
    `effects=${effects.length} types=${types.length}`,
);
