# KOR for VS Code

Production KOR language support for Visual Studio Code, backed by the real
`kor lsp` stdio JSON-RPC server (`initialize`, `initialized`, `didOpen`,
`didChange`, `hover`, `definition`, `documentSymbol`, `publishDiagnostics`,
`shutdown`, `exit`).

## Features

- Live diagnostics from `kor lsp` (`E0274` effect violations, causal chains,
  parser/type errors) with LSP ranges.
- Hover for functions, types and struct layouts, including `///` documentation.
- Go to definition and document symbols.
- Full KOR TextMate grammar: keywords, attributes/profiles, effects and
  properties, primitive/builtin types, intrinsics, strings/interpolation,
  byte literals, numeric forms and nested block comments.
- Status bar indicator (`KOR LSP`) and `KOR: Restart Language Server`.
- Trace channel controlled by `kor.trace.server` (`off`, `messages`, `verbose`).

## Requirements

- A `kor` executable on `PATH` that supports `kor lsp` (build it with
  `cargo build -p kor-cli` and run through `cargo xtask bootstrap`, or put the
  built binary on your `PATH`). On Windows the executable is `kor.exe`.
- `node` is only needed to run the compile/check scripts during development.

## Settings

| Setting | Default | Description |
| --- | --- | --- |
| `kor.server.path` | `"kor"` | Path to the KOR executable providing `kor lsp`. |
| `kor.server.args` | `["lsp"]` | Arguments passed to the language server. |
| `kor.trace.server` | `"off"` | LSP trace level: `off`, `messages`, or `verbose`. |

## Develop with F5

1. Open `editors/vscode-kor` in VS Code.
2. Run `npm install` (or `npm ci` when `package-lock.json` is present).
3. Press `F5` (or run `npm run compile` and launch the Extension Development
   Host from the Run and Debug view).
4. Open a `.kr` file or a workspace containing `kor.pkg` / `kor.ws`.

`npm run check` type-checks the extension without emitting JavaScript.
`npm run compile` writes `out/extension.js`, the entry point named by
`package.json`.

## Package a VSIX

```sh
npm ci
npm run compile
npx @vscode/vsce package
```

Install the generated `kor-lang-0.1.6.vsix` with
`code --install-extension kor-lang-0.1.6.vsix`.

## Troubleshooting

- If the status bar shows `KOR LSP` with an error, verify `kor --version` and
  that `kor lsp` starts in a terminal. Set `kor.server.path` to an absolute
  path (for example `D:\path\to\kor.exe` or `/path/to/kor`) when `kor` is not
  on `PATH`.
- On Windows, `file:///C:/...` and `file:///c%3A/...` URIs are supported.
- Use **KOR: Restart Language Server** after changing `kor.server.path` or
  `kor.server.args`.
