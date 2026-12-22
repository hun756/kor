workspace "fe_sealed_interface_ok" {
    layer core {
        modules = ["sealediface.def"]
        allow = []
        ceilings = ["-Alloc"]
    }
    layer app {
        modules = ["sealediface.use"]
        allow = ["core"]
    }
}
