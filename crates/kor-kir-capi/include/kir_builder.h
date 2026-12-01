#ifndef KOR_KIR_BUILDER_H
#define KOR_KIR_BUILDER_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define KOR_KIR_ABI_VERSION 2u

typedef struct KirContext KirContext;
typedef struct KirModule KirModule;

typedef struct KirBuffer {
    uint8_t *data;
    size_t len;
} KirBuffer;

typedef enum KirStatus {
    KIR_OK = 0,
    KIR_ERR_INVALID_ARG = 1,
    KIR_ERR_ABI_MISMATCH = 2,
    KIR_ERR_INTERNAL_PANIC = 3,
    KIR_ERR_VERIFY_CAP_MISMATCH = 101,
    KIR_ERR_VERIFY_PORT_MISMATCH = 110,
    KIR_ERR_VERIFY_LINEAR_LEAK = 120,
    KIR_ERR_VERIFY_GPU_VIOLATION = 135,
    KIR_ERR_ENCODE_FAILED = 150
} KirStatus;

KirContext *kir_ctx_create(uint32_t abi_version);
void kir_ctx_destroy(KirContext *ctx);
KirModule *kir_module_create(KirContext *ctx, const char *name,
                             uint32_t profile_mask, uint32_t dialect_mask);
KirModule *kir_module_decode_kbc(KirContext *ctx, const uint8_t *bytes,
                                 size_t len, KirStatus *out_status);
void kir_module_destroy(KirModule *mod);
KirStatus kir_module_verify(const KirModule *mod, uint64_t allowed_cap_mask,
                            char *err_buf, size_t err_cap);
KirStatus kir_module_emit_text(const KirModule *mod, KirBuffer *out_text);
KirStatus kir_module_emit_kbc(const KirModule *mod, KirBuffer *out_kbc);
void kir_buffer_free(KirBuffer buf);

#ifdef __cplusplus
}
#endif

#endif