#include <stdint.h>
#include <stdio.h>

enum {
    BUF_LEN = 256,
    ROUNDS = 4096,
    TAPS = 8,
};

static inline int32_t poly3(int32_t x) {
    uint32_t xa = (uint32_t)x;
    uint32_t sq = xa * xa;
    uint32_t a = sq * 17u;
    uint32_t b = xa * 29u;
    uint32_t sum = a + b;
    return (int32_t)sum ^ (x >> 3);
}

static inline int32_t tap_mix(int32_t acc, int32_t x, int32_t tap) {
    uint32_t left = (uint32_t)acc * 33u;
    uint32_t right = (uint32_t)x * 13u + (uint32_t)tap;
    int32_t mid = (int32_t)left ^ (int32_t)right;
    return (int32_t)((uint32_t)mid + (uint32_t)(acc >> 5));
}

static int32_t dsp_slice(const int32_t *s, int32_t len, int32_t rounds) {
    int32_t acc = 0;
    const int32_t weights[TAPS] = {3, 5, 7, 11, 13, 17, 19, 23};
    for (int32_t round = 0; round < rounds; round++) {
        int32_t tap = 0;
        for (int32_t idx = 0; idx < len; idx++) {
            int32_t px = poly3(s[idx]);
            for (int32_t k = 0; k < TAPS; k++) {
                acc = tap_mix(acc, px ^ weights[k], tap);
            }
            tap = (int32_t)((uint32_t)tap + 1u);
        }
    }
    return acc;
}

int main(void) {
    int32_t buf[BUF_LEN];
    for (int32_t i = 0; i < BUF_LEN; i++) {
        uint32_t seed = (uint32_t)i * 7u + 3u;
        buf[i] = poly3((int32_t)(seed & 255u));
    }
    int32_t total = dsp_slice(buf, BUF_LEN, ROUNDS);
    for (int32_t i = 0; i < BUF_LEN; i++) {
        total = (int32_t)((uint32_t)total + (uint32_t)poly3(buf[i]));
    }
    printf("checksum = %d\n", total);
    return 0;
}
