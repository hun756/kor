workspace "capability_ceiling" {
    layer core {
        modules = ["sys.*"]
        allow = []
        ceilings = ["-Alloc"]
    }
    layer app {
        modules = ["app.*"]
        allow = ["core"]
    }
}