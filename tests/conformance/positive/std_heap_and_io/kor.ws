workspace "std_heap_and_io" {
    layer sys {
        modules = ["sys.rt"]
        allow = []
    }
    layer col {
        modules = ["col.list", "col.arena"]
        allow = ["sys"]
        ceilings = ["-Io"]
    }
    layer app {
        modules = ["app.main"]
        allow = ["sys", "col"]
    }
}
