workspace "tagged_unions" {
    layer core {
        modules = ["geo.shapes"]
        allow = []
    }
    layer app {
        modules = ["app.main"]
        allow = ["core"]
    }
}
