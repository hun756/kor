workspace "closure_iter_cross_module" {
    layer core {
        modules = ["core.*"]
        allow = []
    }
    layer app {
        modules = ["app.*"]
        allow = ["core"]
    }
}
