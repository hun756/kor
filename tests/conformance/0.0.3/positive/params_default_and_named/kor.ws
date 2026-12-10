workspace "params_default_and_named" {
    layer core {
        modules = ["helpmod.*"]
        allow = []
    }
    layer app {
        modules = ["app.*"]
        allow = ["core"]
    }
}
