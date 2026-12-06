workspace "stage1_kir_systems_suite" {
    layer sys {
        modules = ["sys.rt"]
        allow = []
    }
    layer core {
        modules = ["core.buf"]
        allow = ["sys"]
        ceilings = ["-Io", "-Fs"]
    }
    layer app {
        modules = ["app.main"]
        allow = ["sys", "core"]
    }
}
