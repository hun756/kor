workspace "meta_const_and_generics" {
    layer core {
        modules = ["buf.core"]
        allow = []
    }
    layer app {
        modules = ["app.main"]
        allow = ["core"]
    }
}
