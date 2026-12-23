workspace "b2_interior_mut_cross_mod_ok" {
    layer core {
        modules = ["b2im.def"]
        allow = []
        ceilings = ["-Alloc"]
    }
    layer app {
        modules = ["b2im.use"]
        allow = ["core"]
    }
}
