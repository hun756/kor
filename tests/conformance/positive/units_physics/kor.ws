workspace "units_physics" {
    layer physics {
        modules = ["phys.units"]
        allow = []
        ceilings = ["-Alloc"]
    }
    layer app {
        modules = ["app.main"]
        allow = ["physics"]
    }
}