workspace "lex_layer_fs_ceiling" {
    layer sys {
        modules = ["sys.fs"]
        allow = []
    }
    layer lex {
        modules = ["lex.bad"]
        allow = ["sys"]
        ceilings = ["-Fs", "-Io"]
    }
    layer app {
        modules = ["app.main"]
        allow = ["sys", "lex"]
    }
}
