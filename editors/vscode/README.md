# KOR for VS Code

Language support for [KOR](https://github.com/korbolkoinc/kor) (`.kr` sources),
backed by the native `kor1 lsp` server over stdio.

## Features

- Live diagnostics with error squiggles (incremental, body-aware cutoff)
- Hover types and signatures
- Go-to-definition (including cross-module and enum variants)
- Document symbols (types, functions, fields)
- Full TextMate highlighting: attributes, interpolation strings
  (`$"..."`, `$$"..."`), field lenses (`::`), labels, primitive and
  builtin types

## Setup

Install a `kor1` binary (see the repository README) and point the
extension at it:

```json
{
  "kor.lsp.path": "/path/to/kor1"
}
```

Extra server arguments can be passed via `kor.lsp.args`.
Run **KOR: Restart Language Server** after changing settings or
upgrading the binary.
