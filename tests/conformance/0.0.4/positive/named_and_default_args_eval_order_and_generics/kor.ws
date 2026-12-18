workspace "v017_named_args" {
    layer core {
        modules = ["helpmod.*"]
        allow = []
    }
    layer app {
        modules = ["app.*"]
        allow = ["core"]
    }
}
