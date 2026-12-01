workspace "layer_violation" {
    layer core {
        modules = ["core.*"]
        allow = []
    }
    layer app {
        modules = ["app.*"]
        allow = ["core"]
    }
}