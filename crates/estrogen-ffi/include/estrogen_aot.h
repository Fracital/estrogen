/*
 * C11 ABI for estrogen-ffi (Phase 4 native offline Stomp & holyWisp in-process
 * OXC JS pre-lowering, canonical ESTG binary IR, and LightningCSS optimization).
 */
#ifndef ESTROGEN_AOT_H
#define ESTROGEN_AOT_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/**
 * Heap-allocated output buffer returned by estrogen FFI functions.
 *
 * - `status == 0`: success; `data[0..len]` holds the output bytes.
 * - `status != 0`: error; `data[0..len]` holds a UTF-8 error message.
 *
 * Always release with `estrogen_free_buffer(buf)`.
 */
typedef struct {
    uint8_t *data;
    size_t len;
    int32_t status;
} EstrogenBuffer;

/**
 * Pre-lower a JavaScript script or ES module for StompRealm/StompVM.
 *
 * - `is_module`: nonzero to parse and lower as an ES module.
 * - `lower_globals`: nonzero to rewrite free globals to `__stomp_env__.<name>`.
 *
 * On success, `data` contains UTF-8 JSON:
 * `{"code":...,"sha256":...,"imports":[...],"exports":[...],"free_globals":[...],"module_lowered":...}`.
 */
EstrogenBuffer estrogen_prelower_js(
    const uint8_t *src_ptr,
    size_t src_len,
    int32_t is_module,
    int32_t lower_globals
);

/**
 * Compile a JavaScript script or ES module into canonical unencrypted `ESTG`
 * binary IR (`magic="ESTG"`, version=1, flags, payload_len, payload).
 */
EstrogenBuffer estrogen_compile_ir(
    const uint8_t *src_ptr,
    size_t src_len,
    int32_t is_module
);

/**
 * Optimize a CSS stylesheet in-process with LightningCSS (minify, CSS nesting
 * lowering, modern Safari/iOS Safari/Chrome/Firefox/Edge prefixing, and
 * empty/duplicate rule stripping).
 */
EstrogenBuffer estrogen_optimize_css(
    const uint8_t *src_ptr,
    size_t src_len
);

/* Flags for estrogen_transform_tsx and estrogen_compile_tsx_ir */
#define ESTROGEN_TSX_FLAG_DEV         (1 << 0)
#define ESTROGEN_TSX_FLAG_REFRESH     (1 << 1)
#define ESTROGEN_TSX_FLAG_CLASSIC_JSX (1 << 2)

/**
 * Transform TypeScript / JSX / TSX / React 18/19 source into clean JavaScript.
 *
 * - `filename_ptr`/`filename_len`: optional virtual filename (defaults to `"index.tsx"`).
 * - `flags`: bitmask of `ESTROGEN_TSX_FLAG_*`.
 *
 * On success, `data` contains UTF-8 JSON `{"code":...,"sha256":...,"directives":[...],"is_jsx":...,"is_typescript":...}`.
 */
EstrogenBuffer estrogen_transform_tsx(
    const uint8_t *src_ptr,
    size_t src_len,
    const uint8_t *filename_ptr,
    size_t filename_len,
    uint32_t flags
);

/**
 * Transform TypeScript / JSX / TSX / React 18/19 source and compile directly
 * into an AOT-optimized canonical `ESTG` v1 binary IR blob.
 */
EstrogenBuffer estrogen_compile_tsx_ir(
    const uint8_t *src_ptr,
    size_t src_len,
    const uint8_t *filename_ptr,
    size_t filename_len,
    uint32_t flags
);

/**
 * Free a buffer returned by any `estrogen_*` FFI function. Safe to call on an
 * empty buffer (`data == NULL`).
 */
void estrogen_free_buffer(EstrogenBuffer buf);

#ifdef __cplusplus
}
#endif

#endif /* ESTROGEN_AOT_H */
