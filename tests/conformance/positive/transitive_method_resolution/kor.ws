workspace "transitive_method_resolution" {
    layer data {
        modules = ["data.box"]
        allow = []
    }
    layer api {
        modules = ["api.make"]
        allow = ["data"]
    }
    layer app {
        modules = ["app.main"]
        allow = ["api"]
    }
}
