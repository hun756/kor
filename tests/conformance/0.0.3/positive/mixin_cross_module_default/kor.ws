workspace "mixin_cross_module_default" {
    layer core {
        modules = ["mixdef.*"]
        allow = []
    }
    layer app {
        modules = ["app.*"]
        allow = ["core"]
    }
}
