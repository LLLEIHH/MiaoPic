/*
 * MiaoPic L3 Host-Allocated Dynamic Codec Plugin C ABI (v2)
 * License: GPL-3.0-or-later
 *
 * Host Memory Contract:
 *   1. Plugins MUST NEVER return heap pointers for the host to free (prevents
 *      Windows multi-CRT heap mismatch crashes).
 *   2. Decoding is two-step: host calls miaopic_codec_probe() to inspect
 *      dimensions, pixel format and required buffer sizes, enforces memory
 *      budgets, allocates buffers, and passes writable pointers into
 *      miaopic_codec_decode_into().
 *   3. Encoding and lossless transcoding are single-pass (ABI v2): host passes
 *      a MiaoCodecOutputSink containing write_fn(ctx, data, len) so plugins
 *      encode ONCE and stream bytes into the host-owned buffer without double
 *      encoding or cross-CRT frees.
 *   4. Libraries are loaded on demand and kept process-resident (never unloaded
 *      with FreeLibrary/dlclose) so codec thread pools / TLS remain safe.
 *   5. Plugins MUST declare a GPL-3.0 compatible SPDX license string (no AGPL,
 *      no GPL-2.0-only, no Proprietary).
 */

#ifndef MIAOPIC_CODEC_PLUGIN_V2_H
#define MIAOPIC_CODEC_PLUGIN_V2_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#if defined(_WIN32)
#define MIAOPIC_CODEC_EXPORT __declspec(dllexport)
#else
#define MIAOPIC_CODEC_EXPORT __attribute__((visibility("default")))
#endif

#define MIAOPIC_CODEC_ABI_V2 2u
#define MIAOPIC_CODEC_ABI_CURRENT MIAOPIC_CODEC_ABI_V2

/* Capability bitflags (MiaoCodecPluginInfo.caps_flags) */
#define MIAOPIC_CODEC_CAP_DECODE_RGBA8       (1ULL << 0)
#define MIAOPIC_CODEC_CAP_DECODE_HDR_LINEAR  (1ULL << 1)
#define MIAOPIC_CODEC_CAP_ENCODE_RGBA8       (1ULL << 2)
#define MIAOPIC_CODEC_CAP_ENCODE_AVIF_420    (1ULL << 3)
#define MIAOPIC_CODEC_CAP_ENCODE_AVIF_444    (1ULL << 4)
#define MIAOPIC_CODEC_CAP_TRANSCODE_JPEG_JXL (1ULL << 5)
#define MIAOPIC_CODEC_CAP_PDF_HIGH_PRECISION (1ULL << 6)
#define MIAOPIC_CODEC_CAP_RAW_LINEAR_16BIT   (1ULL << 7)
#define MIAOPIC_CODEC_CAP_HEIF_DECODE        (1ULL << 8)

typedef enum MiaoCodecStatus {
    MIAOPIC_CODEC_OK = 0,
    MIAOPIC_CODEC_UNSUPPORTED = 1,
    MIAOPIC_CODEC_INVALID_ARG = 2,
    MIAOPIC_CODEC_BUFFER_TOO_SMALL = 3,
    MIAOPIC_CODEC_DECODE_ERROR = 4,
    MIAOPIC_CODEC_ENCODE_ERROR = 5,
    MIAOPIC_CODEC_LICENSE_REJECTED = 6
} MiaoCodecStatus;

typedef enum MiaoCodecPixelFormat {
    MIAOPIC_CODEC_PIXEL_RGBA8 = 0,
    MIAOPIC_CODEC_PIXEL_RGBA16F = 1,
    MIAOPIC_CODEC_PIXEL_RGBA32F = 2
} MiaoCodecPixelFormat;

typedef enum MiaoCodecColorSpace {
    MIAOPIC_CODEC_CS_SRGB8 = 0,
    MIAOPIC_CODEC_CS_LINEAR_SCRGB = 1,
    MIAOPIC_CODEC_CS_LINEAR_DISPLAY_P3 = 2,
    MIAOPIC_CODEC_CS_CMYK8 = 3
} MiaoCodecColorSpace;

typedef enum MiaoCodecHdrKind {
    MIAOPIC_CODEC_HDR_NONE = 0,
    MIAOPIC_CODEC_HDR_SCENE_LINEAR = 1,
    MIAOPIC_CODEC_HDR_DISPLAY_PQ = 2,
    MIAOPIC_CODEC_HDR_DISPLAY_HLG = 3,
    MIAOPIC_CODEC_HDR_GAIN_MAP = 4
} MiaoCodecHdrKind;

typedef struct MiaoCodecPluginInfo {
    uint32_t abi_version;
    uint32_t struct_size;
    const char* name;
    const char* version;
    const char* spdx_license;
    const char* decode_exts_csv;
    const char* encode_exts_csv;
    uint64_t caps_flags;
} MiaoCodecPluginInfo;

typedef struct MiaoCodecProbeInfo {
    uint32_t width;
    uint32_t height;
    uint32_t natural_width;
    uint32_t natural_height;
    uint32_t pixel_format;
    uint32_t color_space;
    uint32_t hdr_kind;
    uint8_t bit_depth;
    uint8_t has_alpha;
    uint8_t _reserved[2];
    float max_nits;
    size_t required_pixel_bytes;
    size_t required_icc_bytes;
} MiaoCodecProbeInfo;

/* Host-owned single-pass output writer callback (ABI v2).
 * Return MIAOPIC_CODEC_OK (0) on success; non-zero aborts encoding immediately.
 */
typedef int32_t (*MiaoCodecHostWriteFn)(void* ctx, const uint8_t* data, size_t len);

typedef struct MiaoCodecOutputSink {
    void* ctx;
    MiaoCodecHostWriteFn write_fn;
} MiaoCodecOutputSink;

typedef struct MiaoCodecEncodeParams {
    uint32_t struct_size;
    uint32_t width;
    uint32_t height;
    uint8_t quality;
    uint8_t lossless;
    uint8_t chroma_444;
    uint8_t has_bg_rgb;
    uint8_t bg_rgb[3];
    uint8_t _reserved[5];
    const char* format_ext_utf8;
    const uint8_t* icc_ptr;
    size_t icc_len;
} MiaoCodecEncodeParams;

/* Required exports */
MIAOPIC_CODEC_EXPORT MiaoCodecPluginInfo miaopic_codec_plugin_info(void);

MIAOPIC_CODEC_EXPORT int32_t miaopic_codec_probe(
    const uint8_t* src_ptr,
    size_t src_len,
    const char* ext_utf8,
    uint32_t max_edge,
    MiaoCodecProbeInfo* out_probe);

MIAOPIC_CODEC_EXPORT int32_t miaopic_codec_decode_into(
    const uint8_t* src_ptr,
    size_t src_len,
    const char* ext_utf8,
    uint32_t max_edge,
    uint8_t* dst_pixels,
    size_t dst_pixels_cap,
    uint8_t* dst_icc,
    size_t dst_icc_cap,
    size_t* out_written_icc);

/* Optional exports (host resolves via dlsym/GetProcAddress) */
MIAOPIC_CODEC_EXPORT int32_t miaopic_codec_encode_into(
    const uint8_t* rgba_ptr,
    size_t rgba_len,
    const MiaoCodecEncodeParams* params,
    const MiaoCodecOutputSink* out_sink);

MIAOPIC_CODEC_EXPORT int32_t miaopic_codec_transcode_into(
    const uint8_t* src_ptr,
    size_t src_len,
    const char* src_ext_utf8,
    const char* dst_ext_utf8,
    const MiaoCodecOutputSink* out_sink);

#ifdef __cplusplus
}
#endif

#endif /* MIAOPIC_CODEC_PLUGIN_V2_H */
