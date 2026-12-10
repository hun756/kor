workspace "extend_orphan_violation" {
    layer core {
        modules = ["pkga.*", "pkgb.*"]
        allow = []
    }
    layer app {
        modules = ["app.*"]
        allow = ["core"]
    }
}
