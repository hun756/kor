#ifndef KOR_KIR_BUILDER_H
#define KOR_KIR_BUILDER_H

#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct KirBuilder KirBuilder;

KirBuilder *kir_builder_new(void);
void kir_builder_free(KirBuilder *builder);
size_t kir_builder_node_count(const KirBuilder *builder);

#ifdef __cplusplus
}
#endif

#endif
