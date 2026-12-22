workspace "fe_sealed_interface_rejected" {
    layer core {
        modules = ["sealeda.def"]
        allow = []
        ceilings = ["-Alloc"]
    }
    layer app {
        modules = ["sealedb.use"]
        allow = ["core"]
    }
}
