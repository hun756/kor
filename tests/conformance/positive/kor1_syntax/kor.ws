workspace "kor1_syntax" {
    layer sys {
        modules = ["sys.rt", "sys.fs"]
        allow = []
    }
    layer std {
        modules = ["std.list", "std.str", "std.interner"]
        allow = ["sys"]
        ceilings = ["-Io", "-Fs"]
    }
    layer syntax {
        modules = ["syntax.kind", "syntax.lexer", "syntax.tree", "syntax.parser"]
        allow = ["std"]
        ceilings = ["-Io", "-Fs"]
    }
    layer app {
        modules = ["app.main"]
        allow = ["sys", "std", "syntax"]
    }
}