workspace "kor_lex_tool" {
    layer sys {
        modules = ["sys.rt", "sys.fs"]
        allow = []
    }
    layer col {
        modules = ["col.list", "col.bytes"]
        allow = ["sys"]
        ceilings = ["-Io", "-Fs"]
    }
    layer lex {
        modules = ["lex.scanner"]
        allow = ["col"]
        ceilings = ["-Io", "-Fs"]
    }
    layer app {
        modules = ["app.main"]
        allow = ["sys", "col", "lex"]
    }
}
