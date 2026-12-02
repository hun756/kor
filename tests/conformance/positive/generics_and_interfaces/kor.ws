workspace "generics_and_interfaces" {
    layer core {
        modules = ["geo.traits"]
        allow = []
        ceilings = ["-Alloc"]
    }
    layer app {
        modules = ["app.main"]
        allow = ["core"]
    }
}
