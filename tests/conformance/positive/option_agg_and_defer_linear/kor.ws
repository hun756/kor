workspace "option_agg_and_defer_linear" {
    layer core {
        modules = ["core.items"]
        allow = []
        ceilings = ["-Io", "-Fs"]
    }
    layer app {
        modules = ["app.main"]
        allow = ["core"]
    }
}