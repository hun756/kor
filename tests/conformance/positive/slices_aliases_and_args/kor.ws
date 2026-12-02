workspace "slices_aliases_and_args" {
    layer core {
        modules = ["core.text"]
        allow = []
        ceilings = ["-Io", "-Fs"]
    }
    layer app {
        modules = ["app.main"]
        allow = ["core"]
    }
}
