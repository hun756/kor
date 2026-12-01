workspace "multi_module_app" {
    layer core {
        modules = ["math.vec"]
        allow = []
        ceilings = ["-Alloc"]
    }
    layer app {
        modules = ["app.main"]
        allow = ["core"]
    }
}