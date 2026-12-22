workspace "b2_cross_mod_intrinsic_ok" {
    layer core {
        modules = ["b2intr.def"]
        allow = []
        ceilings = ["-Alloc"]
    }
    layer app {
        modules = ["b2intr.use"]
        allow = ["core"]
    }
}
