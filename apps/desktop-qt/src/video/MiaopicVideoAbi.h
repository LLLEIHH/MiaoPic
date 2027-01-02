#pragma once

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#if defined(MIAOPIC_VIDEO_DYNAMIC_LOAD)
#define MIAOPIC_VIDEO_API
#elif defined(_WIN32)
#if defined(MIAOPIC_VIDEO_EXPORTS)
#define MIAOPIC_VIDEO_API __declspec(dllexport)
#else
#define MIAOPIC_VIDEO_API __declspec(dllimport)
#endif
#else
#define MIAOPIC_VIDEO_API __attribute__((visibility("default")))
#endif

/* ABI v3：向后完全兼容 v1（probe / extract_frame_rgba / free_buffer）与 v2（纯 C 不透明句柄播控接口），
 * 新增 10-bit P010 零降级帧格式、HDR 静态元数据查询与线性 scRGB RGBA16F 帧导出能力。
 */
#define MIAOPIC_VIDEO_ABI_VERSION 3u

enum MiaoVideoColorMatrix {
    MIAOPIC_VIDEO_MATRIX_BT709 = 0,
    MIAOPIC_VIDEO_MATRIX_BT601 = 1,
    MIAOPIC_VIDEO_MATRIX_BT2020 = 2
};

enum MiaoVideoFrameFormat {
    MIAOPIC_VIDEO_FMT_NV12 = 0,
    MIAOPIC_VIDEO_FMT_RGBA8_PREMUL = 1,
    MIAOPIC_VIDEO_FMT_P010 = 2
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

typedef struct MiaoVideoPlayer MiaoVideoPlayer;

typedef struct MiaoVideoFrameView {
    uint8_t        format;               /* MiaoVideoFrameFormat */
    uint8_t        color_matrix;         /* MiaoVideoColorMatrix */
    uint8_t        color_full_range;     /* 0 / 1 */
    uint8_t        hdr_transfer;         /* 0 = SDR, 1 = PQ (ST.2084), 2 = HLG */
    uint8_t        color_primaries;      /* 0 = BT.709, 1 = BT.2020, 2 = Display-P3 */
    uint8_t        _pad[3];
    uint32_t       width;                /* 原始编码像素宽（展示旋转前） */
    uint32_t       height;               /* 原始编码像素高（展示旋转前） */
    int32_t        display_rotation_deg; /* 0 / 90 / 180 / 270 */
    int64_t        pts_ms;
    int64_t        duration_ms;
    int64_t        frame_index;
    const uint8_t* plane0;
    size_t         plane0_size;
    uint32_t       stride0;
    const uint8_t* plane1;
    size_t         plane1_size;
    uint32_t       stride1;
} MiaoVideoFrameView;

typedef struct MiaoVideoStateSnapshot {
    uint8_t            open;
    uint8_t            playing;
    uint8_t            eof;
    uint8_t            scrubbing;
    uint8_t            muted;
    uint8_t            loop;
    uint8_t            _pad[2];
    double             volume;
    double             speed;
    int64_t            position_ms;
    int64_t            duration_ms;
    int64_t            current_frame;
    int64_t            frame_count;
    double             fps;
    MiaoVideoProbeInfo info;
    char               error_message[256];
} MiaoVideoStateSnapshot;

typedef struct MiaoVideoHdrMetadata {
    uint8_t  is_hdr;             /* 0 = SDR, 1 = HDR (PQ or HLG) */
    uint8_t  hdr_transfer;       /* 0 = SDR, 1 = PQ (ST.2084), 2 = HLG */
    uint8_t  color_primaries;    /* 0 = BT.709, 1 = BT.2020, 2 = Display-P3 */
    uint8_t  bit_depth;          /* 8 / 10 / 12 */
    float    max_cll_nits;       /* Content Light Level MaxCLL (0 if absent) */
    float    max_fall_nits;      /* Content Light Level MaxFALL (0 if absent) */
    float    mastering_max_nits; /* Mastering Display max luminance (0 if absent) */
    float    mastering_min_nits; /* Mastering Display min luminance (0 if absent) */
    float    effective_max_nits; /* Recommended peak luminance (clamped 250..10000, default 1000) */
} MiaoVideoHdrMetadata;

typedef void (*MiaoVideoFrameCallback)(const MiaoVideoFrameView* frame, void* user_data);
typedef void (*MiaoVideoStateCallback)(const MiaoVideoStateSnapshot* state, void* user_data);
typedef void (*MiaoVideoErrorCallback)(const char* error_utf8, void* user_data);

/* ---- ABI v1（元信息探测与代表帧抽取，Rust 与 C++ 共用） ---- */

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

/* ---- ABI v2（纯 C 不透明句柄播控引擎，零 C++ ABI 耦合） ---- */

MIAOPIC_VIDEO_API MiaoVideoPlayer* miaopic_video_player_create(
    MiaoVideoFrameCallback on_frame,
    MiaoVideoStateCallback on_state,
    MiaoVideoErrorCallback on_error,
    void* user_data);

MIAOPIC_VIDEO_API void miaopic_video_player_destroy(MiaoVideoPlayer* player);

MIAOPIC_VIDEO_API void miaopic_video_player_open(
    MiaoVideoPlayer* player,
    const char* path_utf8,
    uint8_t auto_play);

MIAOPIC_VIDEO_API void miaopic_video_player_close(MiaoVideoPlayer* player);
MIAOPIC_VIDEO_API void miaopic_video_player_play(MiaoVideoPlayer* player);
MIAOPIC_VIDEO_API void miaopic_video_player_pause(MiaoVideoPlayer* player);
MIAOPIC_VIDEO_API void miaopic_video_player_toggle_play(MiaoVideoPlayer* player);

MIAOPIC_VIDEO_API void miaopic_video_player_set_speed(MiaoVideoPlayer* player, double speed);
MIAOPIC_VIDEO_API void miaopic_video_player_set_volume(MiaoVideoPlayer* player, double volume);
MIAOPIC_VIDEO_API void miaopic_video_player_set_muted(MiaoVideoPlayer* player, uint8_t muted);
MIAOPIC_VIDEO_API void miaopic_video_player_set_loop(MiaoVideoPlayer* player, uint8_t loop);

MIAOPIC_VIDEO_API void miaopic_video_player_begin_scrub(MiaoVideoPlayer* player);
MIAOPIC_VIDEO_API void miaopic_video_player_scrub_to_ms(MiaoVideoPlayer* player, int64_t target_ms);
MIAOPIC_VIDEO_API void miaopic_video_player_end_scrub(MiaoVideoPlayer* player, int64_t target_ms);
MIAOPIC_VIDEO_API void miaopic_video_player_seek_accurate_ms(MiaoVideoPlayer* player, int64_t target_ms);

MIAOPIC_VIDEO_API void miaopic_video_player_step_forward(MiaoVideoPlayer* player);
MIAOPIC_VIDEO_API void miaopic_video_player_step_backward(MiaoVideoPlayer* player);

/* 将一帧 MiaoVideoFrameView 按原始全分辨率转换为非预乘 RGBA8（已应用容器旋正 + 用户镜像/旋转）。
 * 成功返回 0，*out_rgba 须调用 miaopic_video_free_buffer 释放。
 */
MIAOPIC_VIDEO_API int32_t miaopic_video_convert_frame_to_rgba8(
    const MiaoVideoFrameView* frame,
    uint8_t mirror_x,
    uint8_t mirror_y,
    int32_t user_rotation_deg,
    uint8_t** out_rgba,
    uint32_t* out_width,
    uint32_t* out_height,
    size_t* out_len);

/* ---- ABI v3（10-bit P010 零降级管线、HDR 静态元数据与线性 scRGB RGBA16F 帧导出） ---- */

MIAOPIC_VIDEO_API int32_t miaopic_video_player_get_hdr_metadata(
    MiaoVideoPlayer* player,
    MiaoVideoHdrMetadata* out_hdr);

MIAOPIC_VIDEO_API int32_t miaopic_video_convert_frame_to_rgba16f(
    const MiaoVideoFrameView* frame,
    uint8_t mirror_x,
    uint8_t mirror_y,
    int32_t user_rotation_deg,
    uint16_t** out_rgba16f,
    uint32_t* out_width,
    uint32_t* out_height,
    size_t* out_byte_len,
    float* out_peak_nits);

#ifdef __cplusplus
}
#endif
