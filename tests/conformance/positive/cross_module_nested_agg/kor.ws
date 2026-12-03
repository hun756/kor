workspace "cross_module_nested_agg" {
    layer sys {
        modules = ["sys.rt"]
        allow = []
    }
    layer col {
        modules = ["col.box_list"]
        allow = ["sys"]
        ceilings = ["-Io", "-Fs"]
    }
    layer model {
        modules = ["model.bundle"]
        allow = ["col"]
        ceilings = ["-Io", "-Fs"]
    }
    layer app {
        modules = ["app.main"]
        allow = ["sys", "col", "model"]
    }
}
