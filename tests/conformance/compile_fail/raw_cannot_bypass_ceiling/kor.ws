workspace "raw_cannot_bypass_ceiling" {
    layer sys {
        modules = ["sys.rt"]
        allow = []
    }
    layer col {
        modules = ["col.bad"]
        allow = ["sys"]
        ceilings = ["-Io"]
    }
    layer app {
        modules = ["app.main"]
        allow = ["sys", "col"]
    }
}
