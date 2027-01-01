#pragma once

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#if defined(_WIN32)
#if defined(MIAOPIC_VIDEO_EXPORTS)
#define MIAOPIC_VIDEO_API __declspec(dllexport)
#else
#define MIAOPIC_VIDEO_API __declspec(dllimport)
#endif
#else
#define MIAOPIC_VIDEO_API __attribute__((visibility("default")))
#endif

#define MIAOPIC_VIDEO_ABI_VERSION 1u

enum MiaoVideoColorMatrix {
    MIAOPIC_VIDEO_MATRIX_BT709 = 0,
    MIAOPIC_VIDEO_MATRIX_BT601 = 1,
    MIAOPIC_VIDEO_MATRIX_BT2020 = 2
};

typedef struct MiaoVideoProbeInfo {
    uint32_t width;              /* 展示宽度（已应用容器旋转角） */
    uint32_t height;             /* 展示高度（已应用容器旋转角） */
    int32_t  rotation_deg;       /* 0 / 90 / 180 / 270（顺时针校正角） */
    int64_t  duration_ms;        /* 总时长（毫秒，未知时为 0） */
    int32_t  fps_num;            /* 精确帧率分子，如 24000 / 30 / 60 */
    int32_t  fps_den;            /* 精确帧率分母，如 1001 / 1 */
    int64_t  frame_count;        /* 总帧数估算 */
    int64_t  bitrate_bps;        /* 码率（bps） */
    int32_t  audio_channels;     /* 音频声道数（无音轨为 0） */
    int32_t  audio_sample_rate;  /* 音频采样率（Hz） */
    uint8_t  has_audio;          /* 0 / 1 */
    uint8_t  has_alpha;          /* 0 / 1 */
    uint8_t  color_full_range;   /* 0 = limited(TV), 1 = full(PC) */
    uint8_t  color_matrix;       /* MiaoVideoColorMatrix */
    char     video_codec[32];    /* 如 "h264", "hevc", "av1", "vp9", "prores" */
    char     audio_codec[32];    /* 如 "aac", "opus", "mp3", "" */
    char     pix_fmt[32];        /* 如 "yuv420p", "yuv420p10le", "yuva420p" */
    char     color_primaries[32];
    char     color_trc[32];
} MiaoVideoProbeInfo;

MIAOPIC_VIDEO_API uint32_t miaopic_video_abi_version(void);

/* 仅探测容器与流元信息（零像素解码），返回 0 成功，非 0 失败。 */
MIAOPIC_VIDEO_API int32_t miaopic_video_probe(
    const char* path_utf8,
    MiaoVideoProbeInfo* out_info);

/* 提取指定时间点的代表帧为非预乘 RGBA8（已按容器旋转角旋正）。
 * target_ms < 0 表示自动选取 min(10% 时长, 2000ms)，失败自动回退第 0 帧。
 * max_edge == 0 表示保留原始分辨率；> 0 表示按长边等比缩放。
 * out_info 可为 NULL；成功时 *out_rgba 须由 miaopic_video_free_buffer 释放。
 */
MIAOPIC_VIDEO_API int32_t miaopic_video_extract_frame_rgba(
    const char* path_utf8,
    int64_t target_ms,
    uint32_t max_edge,
    MiaoVideoProbeInfo* out_info,
    uint8_t** out_rgba,
    uint32_t* out_width,
    uint32_t* out_height,
    size_t* out_len);

MIAOPIC_VIDEO_API void miaopic_video_free_buffer(uint8_t* ptr);

#ifdef __cplusplus
}
#endif
