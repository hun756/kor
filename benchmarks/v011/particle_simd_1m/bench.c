#include <stdint.h>
#include <stdio.h>

enum {
    PARTICLE_STEPS = 250000,
    BENCH_SWEEPS = 48,
    LANE_MASK = 65535,
};

static inline int64_t fold_lane(int64_t acc, int32_t lane) {
    uint64_t prod = (uint64_t)acc * 31u;
    uint64_t wrapped = prod + 1469598103u;
    int64_t linear = (int64_t)lane + 1515870810LL;
    return (int64_t)wrapped ^ linear;
}

int main(void) {
    int32_t lanes[4] = {1, 7, 11, 13};
    int64_t total = 0;
    const uint32_t gain = 1664525u;
    for (int32_t sweep = 0; sweep < BENCH_SWEEPS; sweep++) {
        for (int32_t step = 0; step < PARTICLE_STEPS; step++) {
            uint32_t lane_shift = (uint32_t)step * gain + 1013904223u;
            int32_t moved[4];
            for (int l = 0; l < 4; l++) {
                uint32_t v = (uint32_t)lanes[l] * gain + lane_shift;
                moved[l] = (int32_t)(v & (uint32_t)LANE_MASK);
            }
            for (int l = 0; l < 4; l++) {
                lanes[l] = moved[l];
            }
            uint32_t sum = 0;
            for (int l = 0; l < 4; l++) {
                sum += (uint32_t)lanes[l];
            }
            total = fold_lane(fold_lane(total, (int32_t)sum), sweep);
        }
    }
    printf("checksum = %lld\n", (long long)total);
    return 0;
}
