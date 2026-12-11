workspace "class_inherit_sealed_cross_pkg_forbidden" {
    layer core {
        modules = ["pkga.*", "pkgb.*"]
        allow = []
    }
    layer app {
        modules = ["app.*"]
        allow = ["core"]
    }
}
