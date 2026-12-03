workspace "kor1" {
    layer sys {
        modules = ["sys.rt", "sys.fs"]
        allow = []
    }
    layer std {
        modules = ["std.list", "std.str", "std.interner", "std.map"]
        allow = ["sys"]
        ceilings = ["-Io", "-Fs"]
    }
    layer syntax {
        modules = ["syntax.kind", "syntax.lexer", "syntax.tree", "syntax.parser"]
        allow = ["std"]
        ceilings = ["-Io", "-Fs"]
    }
    layer hir {
        modules = ["hir.types", "hir.lower"]
        allow = ["std", "syntax"]
        ceilings = ["-Io", "-Fs"]
    }
    layer ws {
        modules = ["ws.manifest"]
        allow = ["std", "syntax"]
        ceilings = ["-Io", "-Fs"]
    }
    layer app {
        allow = ["sys", "std", "syntax", "hir", "ws"]
    }
}