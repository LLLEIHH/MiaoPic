#ifndef MIAOPIC_FFI_H
#define MIAOPIC_FFI_H

#pragma once

/* Generated with cbindgen:0.28.0 */

/* 自动生成文件，请勿手动修改（由 crates/miaopic-ffi/build.rs + cbindgen 生成） */

#include <stdarg.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>

/**
 * 稳定 FFI 错误码枚举，与 `miaopic-core::error` 的 13 个错误码一一对应。
 */
typedef enum MiaoFfiErrorCode {
    MiaoFfiErrorCode_Ok = 0,
    MiaoFfiErrorCode_Unknown = 1,
    MiaoFfiErrorCode_InvalidArgs = 2,
    MiaoFfiErrorCode_DbLocked = 3,
    MiaoFfiErrorCode_DbMigration = 4,
    MiaoFfiErrorCode_VolumeOffline = 5,
    MiaoFfiErrorCode_AssetNotFound = 6,
    MiaoFfiErrorCode_UnsupportedFormat = 7,
    MiaoFfiErrorCode_DecodeFailed = 8,
    MiaoFfiErrorCode_QuerySyntax = 9,
    MiaoFfiErrorCode_IoPermission = 10,
    MiaoFfiErrorCode_Cancelled = 11,
    MiaoFfiErrorCode_PluginTimeout = 12,
    MiaoFfiErrorCode_PluginDenied = 13,
} MiaoFfiErrorCode;

/**
 * 不透明动图流句柄（内部由 `Mutex` 保护，允许后台线程推进帧、主线程随时关闭）。
 */
typedef struct MiaoAnimHandle MiaoAnimHandle;

/**
 * 供 C++ 持有的不透明引擎句柄，内部管理 Tokio 运行时、取消令牌与多槽监听器。
 */
typedef struct MiaoEngineHandle MiaoEngineHandle;

/**
 * 供 C++ 持有的不透明布局句柄，内部持有 20B/项紧凑 `Vec<u32>` 内存。
 */
typedef struct MiaoLayoutHandle MiaoLayoutHandle;

/**
 * 跨 FFI 边界的统一结果结构。
 *
 * 调用方（C++）使用完毕后必须调用 `miaopic_ffi_result_free` 释放堆分配字符串。
 */
typedef struct MiaoFfiResult {
    enum MiaoFfiErrorCode code;
    char *code_str;
    char *message;
    char *payload_json;
} MiaoFfiResult;

/**
 * 异步任务完成回调类型（将在 Tokio 工作线程上触发）。
 *
 * 回调接收 `result` 的所有权，必须在处理完毕后调用 `miaopic_ffi_result_free(result)`。
 * 内嵌 `Option` 使 `cbindgen` 直接输出标准可空 C 函数指针。
 */
typedef void (*MiaoFfiAsyncCallback)(uint64_t request_id,
                                     struct MiaoFfiResult result,
                                     void *user_data);

/**
 * 后台异步事件推送回调（导入 100ms 节流进度、目录监听变更推送等）。
 *
 * 回调在工作线程触发，Rust 在回调返回前保有 `event_type` 与 `payload_json` 内存，
 * C++ 侧必须当场拷贝字符串再通过 `Qt::QueuedConnection` 投递到 GUI 线程。
 */
typedef void (*MiaoFfiEventCallback)(const char *event_type,
                                     const char *payload_json,
                                     void *user_data);

/**
 * 单帧动图零拷贝解码结果。
 */
typedef struct MiaoFfiAnimFrameResult {
    struct MiaoFfiResult status;
    uint32_t width;
    uint32_t height;
    uint32_t delay_ms;
    uint32_t frame_index;
    uint32_t frame_count;
    bool is_eof;
    bool premultiplied;
    uint8_t *rgba_ptr;
    uintptr_t rgba_len;
    uintptr_t rgba_cap;
} MiaoFfiAnimFrameResult;

/**
 * 缩略图 / 预览图解析结果（含零拷贝 RGBA8 像素缓冲与缓存元信息）。
 */
typedef struct MiaoFfiImageResult {
    struct MiaoFfiResult status;
    uint32_t width;
    uint32_t height;
    uint32_t natural_width;
    uint32_t natural_height;
    uint8_t bit_depth;
    bool from_cache;
    bool premultiplied;
    bool is_cropped;
    uint32_t thumb_bucket;
    uint8_t thumb_tier;
    bool upgrade_pending;
    char *color_mode;
    char *cache_path;
    char *source_hash;
    uint8_t *rgba_ptr;
    uintptr_t rgba_len;
    uintptr_t rgba_cap;
    void *rgba_arc_ctx;
} MiaoFfiImageResult;

/**
 * 精看画布 `33×33×33` RGBA16F GPU 3D LUT 零拷贝返回结构（支持屏幕校准与印刷 CMYK 软打样）。
 */
typedef struct MiaoFfiLut3DResult {
    struct MiaoFfiResult status;
    uint32_t grid_size;
    const uint16_t *data_ptr;
    uintptr_t data_len;
    void *arc_ctx;
} MiaoFfiLut3DResult;

/**
 * 零拷贝瀑布流布局视图。
 *
 * 内存约定：
 * - `status` 须由调用方用 `miaopic_ffi_result_free(view.status)` 释放；
 * - `handle` 若非空，须在不再读取 `data_ptr` 后调用 `miaopic_layout_destroy(view.handle)` 释放；
 * - `data_ptr` 指向 `handle` 内部只读缓冲区，长度恒为 `total_count * 20` 字节，按 4 字节对齐。
 */
typedef struct MiaoFfiLayoutView {
    struct MiaoFfiResult status;
    struct MiaoLayoutHandle *handle;
    const uint8_t *data_ptr;
    uintptr_t byte_len;
    uint32_t total_count;
    uint32_t column_count;
    double logical_height;
    double column_width;
    double footer_height;
    double sub_folders_offset_y;
} MiaoFfiLayoutView;

/**
 * 瀑布流排版参数（与 `miaopic_core::LayoutConfig` 一一对应）。
 */
typedef struct MiaoFfiLayoutConfig {
    double container_width;
    uint32_t column_count;
    double gap;
    double footer_height;
    double sub_folders_offset_y;
} MiaoFfiLayoutConfig;

/**
 * 通用零拷贝字节缓冲返回结构（用于 HDR 视频帧离线编码等二进制载荷回传）。
 */
typedef struct MiaoFfiBytesResult {
    struct MiaoFfiResult status;
    uint8_t *data_ptr;
    uintptr_t data_len;
    uintptr_t data_cap;
} MiaoFfiBytesResult;

/**
 * Lightbox GPU 预览解码结果：
 * - `has_gain_map_dual == false`：`rgba16f_*` 承载线性 `RGBA16F`（`color_space`: `0 = scRGB`, `1 = Linear Display P3`）
 * - `has_gain_map_dual == true`：`base_rgba8_*` + `gainmap_rgba8_*` 承载 UltraHDR 零 CPU 合成双纹理
 */
typedef struct MiaoFfiHdrImageResult {
    struct MiaoFfiResult status;
    uint32_t width;
    uint32_t height;
    uint8_t bit_depth;
    bool is_hdr;
    uint8_t color_space;
    float max_nits;
    char *hdr_kind;
    char *profile_label;
    uint16_t *rgba16f_ptr;
    uintptr_t rgba16f_len;
    uintptr_t rgba16f_cap;
    bool has_gain_map_dual;
    uint8_t base_primaries;
    uint8_t *base_rgba8_ptr;
    uintptr_t base_rgba8_len;
    uintptr_t base_rgba8_cap;
    uint32_t gainmap_width;
    uint32_t gainmap_height;
    uint8_t *gainmap_rgba8_ptr;
    uintptr_t gainmap_rgba8_len;
    uintptr_t gainmap_rgba8_cap;
    float gain_map_min[3];
    float gain_map_max[3];
    float gain_map_gamma[3];
    float gain_map_offset_sdr[3];
    float gain_map_offset_hdr[3];
    float hdr_capacity_min;
    float hdr_capacity_max;
} MiaoFfiHdrImageResult;

typedef struct MiaoFfiThumbRequest {
    const char *asset_id;
    const char *source_path;
    const char *cache_root;
    const char *known_file_hash;
    uint32_t bucket;
    uint8_t tier;
    uint8_t display_tier;
    uint8_t priority;
    uint32_t lod_max_edge;
    uint32_t requested_edge;
    bool cache_only;
} MiaoFfiThumbRequest;

typedef void (*MiaoFfiThumbCallback)(uint64_t task_id,
                                     struct MiaoFfiImageResult result,
                                     void *user_data);

#ifdef __cplusplus
extern "C" {
#endif // __cplusplus

const char *miaopic_ffi_version(void);

void miaopic_ffi_result_free(struct MiaoFfiResult result);

struct MiaoFfiResult miaopic_engine_create(struct MiaoEngineHandle **out_handle);

struct MiaoFfiResult miaopic_engine_destroy(struct MiaoEngineHandle *handle);

struct MiaoFfiResult miaopic_engine_ping_async(const struct MiaoEngineHandle *handle,
                                               uint64_t request_id,
                                               const char *message,
                                               uint32_t wait_ms,
                                               MiaoFfiAsyncCallback callback,
                                               void *user_data);

void miaopic_ai_register_event_listener(MiaoFfiEventCallback event_cb, void *event_user_data);

bool miaopic_ai_cancel_bg_task(void);

struct MiaoFfiResult miaopic_ai_chat_list_sessions_async(const struct MiaoEngineHandle *handle,
                                                         uint64_t request_id,
                                                         const char *db_path,
                                                         MiaoFfiAsyncCallback callback,
                                                         void *user_data);

struct MiaoFfiResult miaopic_ai_chat_create_session_async(const struct MiaoEngineHandle *handle,
                                                          uint64_t request_id,
                                                          const char *db_path,
                                                          const char *title,
                                                          MiaoFfiAsyncCallback callback,
                                                          void *user_data);

struct MiaoFfiResult miaopic_ai_chat_delete_session_async(const struct MiaoEngineHandle *handle,
                                                          uint64_t request_id,
                                                          const char *db_path,
                                                          const char *session_id,
                                                          MiaoFfiAsyncCallback callback,
                                                          void *user_data);

struct MiaoFfiResult miaopic_ai_chat_list_messages_async(const struct MiaoEngineHandle *handle,
                                                         uint64_t request_id,
                                                         const char *db_path,
                                                         const char *session_id,
                                                         MiaoFfiAsyncCallback callback,
                                                         void *user_data);

struct MiaoFfiResult miaopic_ai_chat_send_async(const struct MiaoEngineHandle *handle,
                                                uint64_t request_id,
                                                const char *config_dir,
                                                const char *db_path,
                                                bool read_only,
                                                const char *session_id,
                                                const char *user_text,
                                                bool attach_images,
                                                MiaoFfiAsyncCallback callback,
                                                void *user_data);

struct MiaoFfiResult miaopic_ai_vision_batch_async(const struct MiaoEngineHandle *handle,
                                                   uint64_t request_id,
                                                   const char *config_dir,
                                                   const char *db_path,
                                                   bool read_only,
                                                   const char *mode,
                                                   const char *asset_ids_json,
                                                   MiaoFfiAsyncCallback callback,
                                                   void *user_data);

struct MiaoFfiResult miaopic_ai_build_semantic_index_async(const struct MiaoEngineHandle *handle,
                                                           uint64_t request_id,
                                                           const char *config_dir,
                                                           const char *db_path,
                                                           bool read_only,
                                                           const char *asset_ids_json,
                                                           MiaoFfiAsyncCallback callback,
                                                           void *user_data);

struct MiaoFfiResult miaopic_ai_semantic_stats_async(const struct MiaoEngineHandle *handle,
                                                     uint64_t request_id,
                                                     const char *config_dir,
                                                     const char *db_path,
                                                     MiaoFfiAsyncCallback callback,
                                                     void *user_data);

struct MiaoFfiResult miaopic_ai_nl_search_async(const struct MiaoEngineHandle *handle,
                                                uint64_t request_id,
                                                const char *config_dir,
                                                const char *db_path,
                                                const char *natural_query,
                                                const char *folder_id,
                                                uint32_t limit,
                                                MiaoFfiAsyncCallback callback,
                                                void *user_data);

struct MiaoFfiResult miaopic_comfy_list_templates_async(const struct MiaoEngineHandle *handle,
                                                        uint64_t request_id,
                                                        const char *db_path,
                                                        MiaoFfiAsyncCallback callback,
                                                        void *user_data);

struct MiaoFfiResult miaopic_comfy_upsert_template_async(const struct MiaoEngineHandle *handle,
                                                         uint64_t request_id,
                                                         const char *db_path,
                                                         bool read_only,
                                                         const char *payload_json,
                                                         MiaoFfiAsyncCallback callback,
                                                         void *user_data);

struct MiaoFfiResult miaopic_comfy_delete_template_async(const struct MiaoEngineHandle *handle,
                                                         uint64_t request_id,
                                                         const char *db_path,
                                                         bool read_only,
                                                         const char *template_id,
                                                         MiaoFfiAsyncCallback callback,
                                                         void *user_data);

struct MiaoFfiResult miaopic_ai_generate_image_async(const struct MiaoEngineHandle *handle,
                                                     uint64_t request_id,
                                                     const char *config_dir,
                                                     const char *db_path,
                                                     bool read_only,
                                                     const char *request_json,
                                                     MiaoFfiAsyncCallback callback,
                                                     void *user_data);

struct MiaoFfiResult miaopic_ext_mcp_save_server_async(const struct MiaoEngineHandle *handle,
                                                       uint64_t request_id,
                                                       const char *config_dir,
                                                       const char *payload_json,
                                                       MiaoFfiAsyncCallback callback,
                                                       void *user_data);

struct MiaoFfiResult miaopic_ext_mcp_delete_server_async(const struct MiaoEngineHandle *handle,
                                                         uint64_t request_id,
                                                         const char *config_dir,
                                                         const char *server_id,
                                                         MiaoFfiAsyncCallback callback,
                                                         void *user_data);

struct MiaoFfiResult miaopic_ext_mcp_test_server_async(const struct MiaoEngineHandle *handle,
                                                       uint64_t request_id,
                                                       const char *config_dir,
                                                       const char *server_id,
                                                       MiaoFfiAsyncCallback callback,
                                                       void *user_data);

struct MiaoFfiResult miaopic_ai_load_config_async(const struct MiaoEngineHandle *handle,
                                                  uint64_t request_id,
                                                  const char *config_dir,
                                                  MiaoFfiAsyncCallback callback,
                                                  void *user_data);

struct MiaoFfiResult miaopic_ai_save_config_async(const struct MiaoEngineHandle *handle,
                                                  uint64_t request_id,
                                                  const char *config_dir,
                                                  const char *config_json,
                                                  MiaoFfiAsyncCallback callback,
                                                  void *user_data);

struct MiaoFfiResult miaopic_ai_set_provider_key_async(const struct MiaoEngineHandle *handle,
                                                       uint64_t request_id,
                                                       const char *config_dir,
                                                       const char *provider_id,
                                                       const char *api_key,
                                                       MiaoFfiAsyncCallback callback,
                                                       void *user_data);

struct MiaoFfiResult miaopic_ai_test_provider_async(const struct MiaoEngineHandle *handle,
                                                    uint64_t request_id,
                                                    const char *config_dir,
                                                    const char *provider_id,
                                                    MiaoFfiAsyncCallback callback,
                                                    void *user_data);

struct MiaoFfiResult miaopic_mcp_start_async(const struct MiaoEngineHandle *handle,
                                             uint64_t request_id,
                                             const char *config_dir,
                                             const char *db_path,
                                             bool read_only,
                                             MiaoFfiEventCallback event_cb,
                                             void *event_user_data,
                                             MiaoFfiAsyncCallback callback,
                                             void *user_data);

struct MiaoFfiResult miaopic_mcp_stop_async(const struct MiaoEngineHandle *handle,
                                            uint64_t request_id,
                                            MiaoFfiAsyncCallback callback,
                                            void *user_data);

struct MiaoFfiResult miaopic_mcp_rotate_token_async(const struct MiaoEngineHandle *handle,
                                                    uint64_t request_id,
                                                    const char *config_dir,
                                                    MiaoFfiAsyncCallback callback,
                                                    void *user_data);

struct MiaoFfiResult miaopic_mcp_sync_ui_context(const char *context_json);

bool miaopic_agent_resolve_confirm(const char *request_id, bool approved);

struct MiaoFfiResult miaopic_ai_list_batches_async(const struct MiaoEngineHandle *handle,
                                                   uint64_t request_id,
                                                   const char *db_path,
                                                   uint32_t limit,
                                                   MiaoFfiAsyncCallback callback,
                                                   void *user_data);

struct MiaoFfiResult miaopic_ai_undo_batch_async(const struct MiaoEngineHandle *handle,
                                                 uint64_t request_id,
                                                 const char *db_path,
                                                 bool read_only,
                                                 const char *batch_id,
                                                 MiaoFfiAsyncCallback callback,
                                                 void *user_data);

/**
 * 零全帧解码探测文件是否为多帧动图（返回 JSON：`{ animated, format, width, height, frameCount, loopCount }`）。
 *
 * # Safety
 * `source_path` 必须为有效 NUL 结尾 UTF-8 C 字符串指针。
 */
struct MiaoFfiResult miaopic_anim_probe(const char *source_path);

/**
 * 打开流式双缓冲动图句柄（`max_edge = 0` 表示保留原始分辨率；输出句柄须经 `miaopic_anim_close` 释放）。
 *
 * # Safety
 * `source_path` 须为有效 UTF-8 C 字符串，`out_handle` 须为有效可写非空指针。
 */
struct MiaoFfiResult miaopic_anim_open(const char *source_path,
                                       uint32_t max_edge,
                                       struct MiaoAnimHandle **out_handle);

/**
 * 读取流式动图下一帧（预乘 `RGBA8888` 零拷贝移交；到达流尾时返回 `is_eof = true`）。
 *
 * # Safety
 * `handle` 须由 `miaopic_anim_open` 创建且尚未经 `miaopic_anim_close` 释放。
 */
struct MiaoFfiAnimFrameResult miaopic_anim_next_frame(struct MiaoAnimHandle *handle);

/**
 * 重置流式动图句柄回到第 0 帧（无缝循环播放）。
 *
 * # Safety
 * `handle` 须为有效且尚未释放的 `MiaoAnimHandle` 指针。
 */
struct MiaoFfiResult miaopic_anim_reset(struct MiaoAnimHandle *handle);

/**
 * 释放流式动图句柄及内部双缓冲内存（允许传入空指针或重复调用，幂等且线程安全）。
 *
 * # Safety
 * `handle` 可为空或由 `miaopic_anim_open` 分配的不透明句柄令牌。
 */
void miaopic_anim_close(struct MiaoAnimHandle *handle);

/**
 * 释放 `MiaoFfiAnimFrameResult` 中未被零拷贝接管的缓冲与状态字符串。
 *
 * # Safety
 * 只能释放由 `miaopic_anim_next_frame` 返回的结果，且不可重复释放。
 */
void miaopic_ffi_anim_frame_free(struct MiaoFfiAnimFrameResult res);

struct MiaoFfiResult miaopic_assets_rename_async(const struct MiaoEngineHandle *handle,
                                                 uint64_t request_id,
                                                 const char *db_path,
                                                 const char *request_json,
                                                 MiaoFfiAsyncCallback callback,
                                                 void *user_data);

struct MiaoFfiResult miaopic_assets_refresh_thumbs_async(const struct MiaoEngineHandle *handle,
                                                         uint64_t request_id,
                                                         const char *db_path,
                                                         const char *cache_root,
                                                         const char *request_json,
                                                         MiaoFfiAsyncCallback callback,
                                                         void *user_data);

struct MiaoFfiResult miaopic_assets_find_similar_async(const struct MiaoEngineHandle *handle,
                                                       uint64_t request_id,
                                                       const char *db_path,
                                                       const char *cache_root,
                                                       const char *request_json,
                                                       MiaoFfiAsyncCallback callback,
                                                       void *user_data);

struct MiaoFfiResult miaopic_board_append_assets_async(const struct MiaoEngineHandle *handle,
                                                       uint64_t request_id,
                                                       const char *db_path,
                                                       const char *board_id,
                                                       const char *asset_ids_json,
                                                       MiaoFfiAsyncCallback callback,
                                                       void *user_data);

struct MiaoFfiResult miaopic_assets_convert_format_async(const struct MiaoEngineHandle *handle,
                                                         uint64_t request_id,
                                                         const char *db_path,
                                                         const char *cache_root,
                                                         const char *request_json,
                                                         MiaoFfiAsyncCallback callback,
                                                         void *user_data);

struct MiaoFfiResult miaopic_assets_pinterest_search_async(const struct MiaoEngineHandle *handle,
                                                           uint64_t request_id,
                                                           const char *db_path,
                                                           const char *cache_root,
                                                           const char *request_json,
                                                           MiaoFfiAsyncCallback callback,
                                                           void *user_data);

struct MiaoFfiResult miaopic_board_create_async(const struct MiaoEngineHandle *handle,
                                                uint64_t request_id,
                                                const char *db_path,
                                                const char *name,
                                                const char *folder_id,
                                                const char *bg_style,
                                                MiaoFfiAsyncCallback callback,
                                                void *user_data);

struct MiaoFfiResult miaopic_board_rename_async(const struct MiaoEngineHandle *handle,
                                                uint64_t request_id,
                                                const char *db_path,
                                                const char *board_id,
                                                const char *new_name,
                                                MiaoFfiAsyncCallback callback,
                                                void *user_data);

struct MiaoFfiResult miaopic_board_delete_async(const struct MiaoEngineHandle *handle,
                                                uint64_t request_id,
                                                const char *db_path,
                                                const char *board_id,
                                                MiaoFfiAsyncCallback callback,
                                                void *user_data);

struct MiaoFfiResult miaopic_board_load_async(const struct MiaoEngineHandle *handle,
                                              uint64_t request_id,
                                              const char *db_path,
                                              const char *board_id,
                                              MiaoFfiAsyncCallback callback,
                                              void *user_data);

struct MiaoFfiResult miaopic_board_commit_patch_async(const struct MiaoEngineHandle *handle,
                                                      uint64_t request_id,
                                                      const char *db_path,
                                                      const char *board_id,
                                                      const char *patch_json,
                                                      MiaoFfiAsyncCallback callback,
                                                      void *user_data);

struct MiaoFfiResult miaopic_board_commit_patch_sync(const char *db_path,
                                                     const char *board_id,
                                                     const char *patch_json);

struct MiaoFfiResult miaopic_board_export_mboard_async(const struct MiaoEngineHandle *handle,
                                                       uint64_t request_id,
                                                       const char *db_path,
                                                       const char *board_id,
                                                       const char *output_path,
                                                       bool include_originals,
                                                       MiaoFfiAsyncCallback callback,
                                                       void *user_data);

struct MiaoFfiResult miaopic_board_referenced_for_assets_async(const struct MiaoEngineHandle *handle,
                                                               uint64_t request_id,
                                                               const char *db_path,
                                                               const char *asset_ids_json,
                                                               MiaoFfiAsyncCallback callback,
                                                               void *user_data);

struct MiaoFfiResult miaopic_board_geometry_op(const char *req_json);

/**
 * 初始化或刷新用户个人 CMYK ICC 目录，并返回当前全部可用 CMYK 配置清单。
 */
struct MiaoFfiResult miaopic_color_init_user_dir(const char *user_icc_dir);

/**
 * 切换未嵌 ICC 的 CMYK 素材默认兜底 Profile（传空或 `builtin:cgats001-micro` 切回内置 CC0）。
 */
struct MiaoFfiResult miaopic_color_set_cmyk_profile(const char *profile_id_or_path,
                                                    bool is_user);

/**
 * 校验并导入用户本地 `.icc/.icm` 到用户配置目录，自动激活为默认 CMYK 兜底。
 */
struct MiaoFfiResult miaopic_color_import_cmyk_icc(const char *src_path,
                                                   const char *user_icc_dir);

/**
 * 探测本机显示器 RGB ICC 文件的有效性、描述名、是否标准 sRGB 及是否广色域。
 */
struct MiaoFfiResult miaopic_color_probe_icc_info(const char *icc_path);

/**
 * 烘培并零拷贝返回供缩略图网格 `rounded_clip.frag` 使用的 `1089×33` RGBA8 2D Strip LUT。
 *
 * 当 `screen_icc_path` 为空、无效或读取失败时，安全返回恒等 LUT（绝不返回空缓冲导致着色器采样异常）。
 */
struct MiaoFfiImageResult miaopic_color_build_grid_lut_strip(const char *screen_icc_path);

void miaopic_ffi_u16_arc_free(void *ctx);

void miaopic_ffi_lut3d_result_free(struct MiaoFfiLut3DResult result);

/**
 * 烘培并零拷贝返回供 Lightbox `QRhiTexture::ThreeDimensional` 采样的 `33×33×33` RGBA16F 3D LUT。
 *
 * - `screen_icc_path`：当前屏幕 RGB ICC 路径（空表示标准 sRGB 或系统托管）；
 * - `soft_proof_icc_path`：可选印刷软打样 CMYK ICC 路径（空表示关闭软打样）；
 * - `proof_intent`：`0 = Perceptual`, `1 = RelativeColorimetric`；
 * - `output_linear_scrgb`：`true` 输出线性 scRGB（HDR 交换链），`false` 输出显示器校准 RGB（SDR 交换链）。
 */
struct MiaoFfiLut3DResult miaopic_color_build_canvas_lut_3d(const char *screen_icc_path,
                                                            const char *soft_proof_icc_path,
                                                            uint8_t proof_intent,
                                                            bool output_linear_scrgb);

struct MiaoFfiResult miaopic_ai_meta_rescan_async(const struct MiaoEngineHandle *handle,
                                                  uint64_t request_id,
                                                  const char *db_path,
                                                  bool read_only,
                                                  const char *asset_ids_json,
                                                  uint32_t limit,
                                                  MiaoFfiAsyncCallback callback,
                                                  void *user_data);

struct MiaoFfiResult miaopic_ai_set_provenance_async(const struct MiaoEngineHandle *handle,
                                                     uint64_t request_id,
                                                     const char *db_path,
                                                     bool read_only,
                                                     const char *asset_id,
                                                     const char *provenance_type,
                                                     MiaoFfiAsyncCallback callback,
                                                     void *user_data);

struct MiaoFfiResult miaopic_stack_get_detail_async(const struct MiaoEngineHandle *handle,
                                                    uint64_t request_id,
                                                    const char *db_path,
                                                    const char *stack_id,
                                                    const char *asset_id,
                                                    MiaoFfiAsyncCallback callback,
                                                    void *user_data);

struct MiaoFfiResult miaopic_stack_mutate_async(const struct MiaoEngineHandle *handle,
                                                uint64_t request_id,
                                                const char *db_path,
                                                bool read_only,
                                                const char *payload_json,
                                                MiaoFfiAsyncCallback callback,
                                                void *user_data);

struct MiaoFfiResult miaopic_e2_status_async(const struct MiaoEngineHandle *handle,
                                             uint64_t request_id,
                                             const char *config_dir,
                                             const char *db_path,
                                             MiaoFfiAsyncCallback callback,
                                             void *user_data);

struct MiaoFfiResult miaopic_e2_save_local_config_async(const struct MiaoEngineHandle *handle,
                                                        uint64_t request_id,
                                                        const char *config_dir,
                                                        const char *local_ai_json,
                                                        MiaoFfiAsyncCallback callback,
                                                        void *user_data);

struct MiaoFfiResult miaopic_e2_manage_model_pack_async(const struct MiaoEngineHandle *handle,
                                                        uint64_t request_id,
                                                        const char *config_dir,
                                                        const char *payload_json,
                                                        MiaoFfiAsyncCallback callback,
                                                        void *user_data);

struct MiaoFfiResult miaopic_e2_stop_worker_async(const struct MiaoEngineHandle *handle,
                                                  uint64_t request_id,
                                                  MiaoFfiAsyncCallback callback,
                                                  void *user_data);

struct MiaoFfiResult miaopic_e2_build_visual_index_async(const struct MiaoEngineHandle *handle,
                                                         uint64_t request_id,
                                                         const char *config_dir,
                                                         const char *db_path,
                                                         bool read_only,
                                                         const char *asset_ids_json,
                                                         MiaoFfiAsyncCallback callback,
                                                         void *user_data);

struct MiaoFfiResult miaopic_e2_run_local_ocr_async(const struct MiaoEngineHandle *handle,
                                                    uint64_t request_id,
                                                    const char *config_dir,
                                                    const char *db_path,
                                                    bool read_only,
                                                    const char *asset_ids_json,
                                                    MiaoFfiAsyncCallback callback,
                                                    void *user_data);

struct MiaoFfiResult miaopic_e2_crop_visual_search_async(const struct MiaoEngineHandle *handle,
                                                         uint64_t request_id,
                                                         const char *config_dir,
                                                         const char *db_path,
                                                         const char *asset_id,
                                                         float x_norm,
                                                         float y_norm,
                                                         float w_norm,
                                                         float h_norm,
                                                         const char *omni_query,
                                                         const char *folder_id,
                                                         uint32_t limit,
                                                         MiaoFfiAsyncCallback callback,
                                                         void *user_data);

struct MiaoFfiResult miaopic_e2_image_path_search_async(const struct MiaoEngineHandle *handle,
                                                        uint64_t request_id,
                                                        const char *config_dir,
                                                        const char *db_path,
                                                        const char *image_path,
                                                        const char *omni_query,
                                                        const char *folder_id,
                                                        uint32_t limit,
                                                        MiaoFfiAsyncCallback callback,
                                                        void *user_data);

struct MiaoFfiResult miaopic_e2_image_bytes_search_async(const struct MiaoEngineHandle *handle,
                                                         uint64_t request_id,
                                                         const char *config_dir,
                                                         const char *db_path,
                                                         const uint8_t *image_ptr,
                                                         uintptr_t image_len,
                                                         const char *source_label,
                                                         const char *omni_query,
                                                         const char *folder_id,
                                                         uint32_t limit,
                                                         MiaoFfiAsyncCallback callback,
                                                         void *user_data);

struct MiaoFfiResult miaopic_e3_list_proposals_async(const struct MiaoEngineHandle *handle,
                                                     uint64_t request_id,
                                                     const char *db_path,
                                                     const char *status_filter,
                                                     uint32_t limit,
                                                     MiaoFfiAsyncCallback callback,
                                                     void *user_data);

struct MiaoFfiResult miaopic_e3_approve_proposal_async(const struct MiaoEngineHandle *handle,
                                                       uint64_t request_id,
                                                       const char *db_path,
                                                       bool read_only,
                                                       const char *payload_json,
                                                       MiaoFfiAsyncCallback callback,
                                                       void *user_data);

struct MiaoFfiResult miaopic_e3_reject_proposal_async(const struct MiaoEngineHandle *handle,
                                                      uint64_t request_id,
                                                      const char *db_path,
                                                      const char *proposal_id,
                                                      MiaoFfiAsyncCallback callback,
                                                      void *user_data);

struct MiaoFfiResult miaopic_e3_list_suggested_tags_async(const struct MiaoEngineHandle *handle,
                                                          uint64_t request_id,
                                                          const char *db_path,
                                                          const char *status_filter,
                                                          uint32_t limit,
                                                          MiaoFfiAsyncCallback callback,
                                                          void *user_data);

struct MiaoFfiResult miaopic_e3_resolve_suggested_tag_async(const struct MiaoEngineHandle *handle,
                                                            uint64_t request_id,
                                                            const char *db_path,
                                                            bool read_only,
                                                            const char *payload_json,
                                                            MiaoFfiAsyncCallback callback,
                                                            void *user_data);

struct MiaoFfiResult miaopic_e3_set_taxonomy_policy_async(const struct MiaoEngineHandle *handle,
                                                          uint64_t request_id,
                                                          const char *db_path,
                                                          bool read_only,
                                                          const char *payload_json,
                                                          MiaoFfiAsyncCallback callback,
                                                          void *user_data);

struct MiaoFfiResult miaopic_e3_scan_culling_async(const struct MiaoEngineHandle *handle,
                                                   uint64_t request_id,
                                                   const char *db_path,
                                                   const char *options_json,
                                                   MiaoFfiAsyncCallback callback,
                                                   void *user_data);

struct MiaoFfiResult miaopic_e3_apply_culling_action_async(const struct MiaoEngineHandle *handle,
                                                           uint64_t request_id,
                                                           const char *db_path,
                                                           bool read_only,
                                                           const char *payload_json,
                                                           MiaoFfiAsyncCallback callback,
                                                           void *user_data);

struct MiaoFfiResult miaopic_e4_list_reference_packs_async(const struct MiaoEngineHandle *handle,
                                                           uint64_t request_id,
                                                           const char *db_path,
                                                           uint32_t limit,
                                                           MiaoFfiAsyncCallback callback,
                                                           void *user_data);

struct MiaoFfiResult miaopic_e4_get_reference_pack_async(const struct MiaoEngineHandle *handle,
                                                         uint64_t request_id,
                                                         const char *db_path,
                                                         const char *pack_id,
                                                         MiaoFfiAsyncCallback callback,
                                                         void *user_data);

struct MiaoFfiResult miaopic_e4_save_reference_pack_async(const struct MiaoEngineHandle *handle,
                                                          uint64_t request_id,
                                                          const char *db_path,
                                                          bool read_only,
                                                          const char *payload_json,
                                                          MiaoFfiAsyncCallback callback,
                                                          void *user_data);

struct MiaoFfiResult miaopic_e4_delete_reference_pack_async(const struct MiaoEngineHandle *handle,
                                                            uint64_t request_id,
                                                            const char *db_path,
                                                            bool read_only,
                                                            const char *pack_id,
                                                            MiaoFfiAsyncCallback callback,
                                                            void *user_data);

struct MiaoFfiResult miaopic_e4_sync_pack_from_board_async(const struct MiaoEngineHandle *handle,
                                                           uint64_t request_id,
                                                           const char *db_path,
                                                           bool read_only,
                                                           const char *payload_json,
                                                           MiaoFfiAsyncCallback callback,
                                                           void *user_data);

struct MiaoFfiResult miaopic_e4_export_reference_pack_async(const struct MiaoEngineHandle *handle,
                                                            uint64_t request_id,
                                                            const char *db_path,
                                                            const char *payload_json,
                                                            MiaoFfiAsyncCallback callback,
                                                            void *user_data);

struct MiaoFfiResult miaopic_e4_feed_pack_to_comfyui_async(const struct MiaoEngineHandle *handle,
                                                           uint64_t request_id,
                                                           const char *config_dir,
                                                           const char *db_path,
                                                           bool read_only,
                                                           const char *payload_json,
                                                           MiaoFfiAsyncCallback callback,
                                                           void *user_data);

struct MiaoFfiResult miaopic_e4_list_watch_inboxes_async(const struct MiaoEngineHandle *handle,
                                                         uint64_t request_id,
                                                         const char *db_path,
                                                         MiaoFfiAsyncCallback callback,
                                                         void *user_data);

struct MiaoFfiResult miaopic_e4_save_watch_inbox_async(const struct MiaoEngineHandle *handle,
                                                       uint64_t request_id,
                                                       const char *db_path,
                                                       bool read_only,
                                                       const char *payload_json,
                                                       MiaoFfiAsyncCallback callback,
                                                       void *user_data);

struct MiaoFfiResult miaopic_e4_delete_watch_inbox_async(const struct MiaoEngineHandle *handle,
                                                         uint64_t request_id,
                                                         const char *db_path,
                                                         bool read_only,
                                                         const char *rule_id,
                                                         MiaoFfiAsyncCallback callback,
                                                         void *user_data);

struct MiaoFfiResult miaopic_e4_reload_watch_inboxes_async(const struct MiaoEngineHandle *handle,
                                                           uint64_t request_id,
                                                           const char *db_path,
                                                           bool read_only,
                                                           MiaoFfiAsyncCallback callback,
                                                           void *user_data);

struct MiaoFfiResult miaopic_e4_scan_watch_inbox_async(const struct MiaoEngineHandle *handle,
                                                       uint64_t request_id,
                                                       const char *db_path,
                                                       bool read_only,
                                                       const char *rule_id,
                                                       MiaoFfiAsyncCallback callback,
                                                       void *user_data);

struct MiaoFfiResult miaopic_e4_rotate_ingest_token_async(const struct MiaoEngineHandle *handle,
                                                          uint64_t request_id,
                                                          const char *config_dir,
                                                          MiaoFfiAsyncCallback callback,
                                                          void *user_data);

struct MiaoFfiResult miaopic_indexed_assign_plan_async(const struct MiaoEngineHandle *handle,
                                                       uint64_t request_id,
                                                       const char *db_path,
                                                       const char *request_json,
                                                       MiaoFfiAsyncCallback callback,
                                                       void *user_data);

struct MiaoFfiResult miaopic_indexed_copy_to_folders_async(const struct MiaoEngineHandle *handle,
                                                           uint64_t request_id,
                                                           const char *db_path,
                                                           const char *request_json,
                                                           MiaoFfiAsyncCallback callback,
                                                           void *user_data);

struct MiaoFfiResult miaopic_indexed_delete_plan_async(const struct MiaoEngineHandle *handle,
                                                       uint64_t request_id,
                                                       const char *db_path,
                                                       const char *request_json,
                                                       MiaoFfiAsyncCallback callback,
                                                       void *user_data);

struct MiaoFfiResult miaopic_indexed_relocate_and_detach_async(const struct MiaoEngineHandle *handle,
                                                               uint64_t request_id,
                                                               const char *db_path,
                                                               const char *request_json,
                                                               MiaoFfiAsyncCallback callback,
                                                               void *user_data);

/**
 * 异步全量/增量扫描索引库或 NAS 共享库磁盘目录（支持 100ms 进度流与 `miaopic_import_cancel` 取消）。
 */
struct MiaoFfiResult miaopic_indexed_rescan_async(const struct MiaoEngineHandle *handle,
                                                  uint64_t request_id,
                                                  const char *db_path,
                                                  MiaoFfiEventCallback event_cb,
                                                  void *event_user_data,
                                                  MiaoFfiAsyncCallback done_cb,
                                                  void *done_user_data);

struct MiaoFfiResult miaopic_indexed_ignored_list_async(const struct MiaoEngineHandle *handle,
                                                        uint64_t request_id,
                                                        const char *db_path,
                                                        MiaoFfiAsyncCallback callback,
                                                        void *user_data);

struct MiaoFfiResult miaopic_indexed_ignored_restore_async(const struct MiaoEngineHandle *handle,
                                                           uint64_t request_id,
                                                           const char *db_path,
                                                           const char *request_json,
                                                           MiaoFfiAsyncCallback callback,
                                                           void *user_data);

struct MiaoFfiResult miaopic_import_check_indexed_dups_async(const struct MiaoEngineHandle *handle,
                                                             uint64_t request_id,
                                                             const char *db_path,
                                                             const char *request_json,
                                                             MiaoFfiAsyncCallback callback,
                                                             void *user_data);

struct MiaoFfiLayoutView miaopic_layout_compute(struct MiaoFfiLayoutConfig config,
                                                const double *aspect_ratios,
                                                uintptr_t count);

struct MiaoFfiLayoutView miaopic_layout_compute_mock(struct MiaoFfiLayoutConfig config,
                                                     uint32_t count,
                                                     uint64_t seed);

struct MiaoFfiLayoutView miaopic_layout_compute_grid(struct MiaoFfiLayoutConfig config,
                                                     uint32_t count);

struct MiaoFfiLayoutView miaopic_layout_compute_adaptive(struct MiaoFfiLayoutConfig config,
                                                         const double *aspect_ratios,
                                                         uintptr_t count);

void miaopic_layout_destroy(struct MiaoLayoutHandle *handle);

struct MiaoFfiResult miaopic_library_open_async(const struct MiaoEngineHandle *handle,
                                                uint64_t request_id,
                                                const char *db_path,
                                                bool read_only,
                                                bool force_takeover,
                                                MiaoFfiAsyncCallback callback,
                                                void *user_data);

struct MiaoFfiResult miaopic_library_close(const struct MiaoEngineHandle *handle,
                                           const char *db_path);

struct MiaoFfiResult miaopic_library_checkpoint_async(const struct MiaoEngineHandle *handle,
                                                      uint64_t request_id,
                                                      const char *db_path,
                                                      MiaoFfiAsyncCallback callback,
                                                      void *user_data);

struct MiaoFfiResult miaopic_library_snapshot_async(const struct MiaoEngineHandle *handle,
                                                    uint64_t request_id,
                                                    const char *db_path,
                                                    const char *query_json,
                                                    MiaoFfiAsyncCallback callback,
                                                    void *user_data);

struct MiaoFfiResult miaopic_roots_refresh_offline_async(const struct MiaoEngineHandle *handle,
                                                         uint64_t request_id,
                                                         const char *db_path,
                                                         MiaoFfiAsyncCallback callback,
                                                         void *user_data);

struct MiaoFfiResult miaopic_roots_relocate_async(const struct MiaoEngineHandle *handle,
                                                  uint64_t request_id,
                                                  const char *db_path,
                                                  const char *root_id,
                                                  const char *new_root_path,
                                                  MiaoFfiAsyncCallback callback,
                                                  void *user_data);

struct MiaoFfiResult miaopic_import_eagle_async(const struct MiaoEngineHandle *handle,
                                                uint64_t request_id,
                                                const char *db_path,
                                                const char *eagle_dir,
                                                const char *display_name,
                                                bool include_deleted,
                                                MiaoFfiEventCallback event_cb,
                                                void *event_user_data,
                                                MiaoFfiAsyncCallback done_cb,
                                                void *done_user_data);

struct MiaoFfiResult miaopic_import_paths_async(const struct MiaoEngineHandle *handle,
                                                uint64_t request_id,
                                                const char *db_path,
                                                const char *request_json,
                                                MiaoFfiEventCallback event_cb,
                                                void *event_user_data,
                                                MiaoFfiAsyncCallback done_cb,
                                                void *done_user_data);

struct MiaoFfiResult miaopic_import_cancel(const struct MiaoEngineHandle *handle,
                                           const char *task_id);

struct MiaoFfiResult miaopic_import_clipboard_async(const struct MiaoEngineHandle *handle,
                                                    uint64_t request_id,
                                                    const char *db_path,
                                                    const uint8_t *png_ptr,
                                                    uintptr_t png_len,
                                                    const char *file_name,
                                                    const char *target_folder_id,
                                                    MiaoFfiAsyncCallback callback,
                                                    void *user_data);

struct MiaoFfiResult miaopic_import_video_frame_async(const struct MiaoEngineHandle *handle,
                                                      uint64_t request_id,
                                                      const char *db_path,
                                                      const uint8_t *png_ptr,
                                                      uintptr_t png_len,
                                                      const char *file_name,
                                                      const char *target_folder_id,
                                                      const char *source_asset_id,
                                                      int64_t pts_ms,
                                                      int64_t frame_index,
                                                      MiaoFfiAsyncCallback callback,
                                                      void *user_data);

struct MiaoFfiResult miaopic_watcher_start_all_indexed(const struct MiaoEngineHandle *handle,
                                                       const char *db_path,
                                                       uint32_t debounce_ms,
                                                       MiaoFfiEventCallback event_cb,
                                                       void *event_user_data);

struct MiaoFfiResult miaopic_watcher_stop_all(const struct MiaoEngineHandle *handle);

void miaopic_ffi_rgba_vec_free(uint8_t *ptr, uintptr_t len, uintptr_t cap);

void miaopic_ffi_rgba_arc_free(void *ctx);

void miaopic_ffi_image_result_free(struct MiaoFfiImageResult result);

void miaopic_preview_cancel(uint64_t task_id);

struct MiaoFfiImageResult miaopic_media_resolve_preview_fast(uint64_t task_id,
                                                             const char *source_path,
                                                             const char *cache_root,
                                                             const char *known_file_hash,
                                                             uint32_t requested_max_edge);

/**
 * 按归一化坐标 `(norm_x, norm_y)` 单点回查源文件原始色值（CMYK PSD/TIFF/JPEG 返回真实 `C/M/Y/K %`）。
 */
struct MiaoFfiResult miaopic_media_sample_source_pixel(const char *source_path,
                                                       double norm_x,
                                                       double norm_y);

/**
 * 释放吸管源文件像素缓存（关闭 Lightbox 或切库时调用）。
 */
void miaopic_media_clear_sample_cache(void);

/**
 * 注册并扫描一个 L3 动态编解码插件目录（`miaopic_codec_*.dll/.so/.dylib`），返回当前宿主状态 JSON。
 */
struct MiaoFfiResult miaopic_media_register_l3_dir(const char *dir_path);

/**
 * 查询当前已常驻内存的 L3 动态编解码插件与 GPL-3.0 运行期门禁拦截清单（JSON）。
 */
struct MiaoFfiResult miaopic_media_list_l3_codecs(void);

/**
 * 配置并热重载/卸载视频播放引擎插件目录（`miaopic-video-ffmpeg`），返回 `{"available": bool, "libraryPath": string}`。
 */
struct MiaoFfiResult miaopic_media_configure_video_runtime(const char *plugin_dir,
                                                           bool enabled);

/**
 * 释放 Rust 核心视频桥接 DLL 句柄（卸载/更新插件前调用，不标记为停用）。
 */
void miaopic_media_unload_video_runtime(void);

/**
 * 查询当前 Rust 核心视频桥接是否就绪及已加载的动态库路径。
 */
struct MiaoFfiResult miaopic_media_video_runtime_status(void);

/**
 * 将线性 scRGB `RGBA16F` 视频帧编码为 UltraHDR JPEG / OpenEXR / SDR PNG 字节流。
 */
struct MiaoFfiBytesResult miaopic_media_encode_hdr_frame(const uint16_t *rgba16f_ptr,
                                                         uintptr_t rgba16f_len,
                                                         uint32_t width,
                                                         uint32_t height,
                                                         float max_nits,
                                                         const char *format_utf8,
                                                         uint8_t quality,
                                                         float exposure_ev,
                                                         int32_t tone_map_mode);

/**
 * 释放 `miaopic_media_encode_hdr_frame` 返回的 `MiaoFfiBytesResult` 及其底层字节缓冲区。
 */
void miaopic_ffi_bytes_result_free(struct MiaoFfiBytesResult result);

void miaopic_ffi_rgba16f_vec_free(uint16_t *ptr, uintptr_t len, uintptr_t cap);

void miaopic_ffi_hdr_image_result_free(struct MiaoFfiHdrImageResult result);

struct MiaoFfiHdrImageResult miaopic_media_resolve_hdr_preview(const char *source_path,
                                                               uint32_t requested_max_edge,
                                                               bool raw_linear_develop);

struct MiaoFfiHdrImageResult miaopic_media_resolve_hdr_preview_cancellable(uint64_t task_id,
                                                                           const char *source_path,
                                                                           uint32_t requested_max_edge,
                                                                           bool raw_linear_develop);

struct MiaoFfiResult miaopic_asset_detail_async(const struct MiaoEngineHandle *handle,
                                                uint64_t request_id,
                                                const char *db_path,
                                                const char *asset_id,
                                                MiaoFfiAsyncCallback callback,
                                                void *user_data);

struct MiaoFfiResult miaopic_asset_update_meta_async(const struct MiaoEngineHandle *handle,
                                                     uint64_t request_id,
                                                     const char *db_path,
                                                     const char *request_json,
                                                     MiaoFfiAsyncCallback callback,
                                                     void *user_data);

/**
 * 同步更新素材元信息（专供窗口关闭/退出阶段对尚未落盘的检查器备注做零丢失刷盘）。
 */
struct MiaoFfiResult miaopic_asset_update_meta_sync(const char *db_path,
                                                    const char *request_json);

struct MiaoFfiResult miaopic_assets_assign_folders_async(const struct MiaoEngineHandle *handle,
                                                         uint64_t request_id,
                                                         const char *db_path,
                                                         const char *request_json,
                                                         MiaoFfiAsyncCallback callback,
                                                         void *user_data);

struct MiaoFfiResult miaopic_assets_remove_async(const struct MiaoEngineHandle *handle,
                                                 uint64_t request_id,
                                                 const char *db_path,
                                                 const char *request_json,
                                                 MiaoFfiAsyncCallback callback,
                                                 void *user_data);

struct MiaoFfiResult miaopic_folder_create_async(const struct MiaoEngineHandle *handle,
                                                 uint64_t request_id,
                                                 const char *db_path,
                                                 const char *parent_id,
                                                 const char *name,
                                                 MiaoFfiAsyncCallback callback,
                                                 void *user_data);

struct MiaoFfiResult miaopic_folder_create_at_async(const struct MiaoEngineHandle *handle,
                                                    uint64_t request_id,
                                                    const char *db_path,
                                                    const char *parent_id,
                                                    const char *name,
                                                    const char *after_folder_id,
                                                    int32_t prepend,
                                                    MiaoFfiAsyncCallback callback,
                                                    void *user_data);

struct MiaoFfiResult miaopic_folder_rename_async(const struct MiaoEngineHandle *handle,
                                                 uint64_t request_id,
                                                 const char *db_path,
                                                 const char *folder_id,
                                                 const char *new_name,
                                                 MiaoFfiAsyncCallback callback,
                                                 void *user_data);

struct MiaoFfiResult miaopic_folder_move_async(const struct MiaoEngineHandle *handle,
                                               uint64_t request_id,
                                               const char *db_path,
                                               const char *folder_id,
                                               const char *new_parent_id,
                                               MiaoFfiAsyncCallback callback,
                                               void *user_data);

struct MiaoFfiResult miaopic_folder_reorder_async(const struct MiaoEngineHandle *handle,
                                                  uint64_t request_id,
                                                  const char *db_path,
                                                  const char *folder_id,
                                                  const char *before_folder_id,
                                                  MiaoFfiAsyncCallback callback,
                                                  void *user_data);

struct MiaoFfiResult miaopic_folder_set_color_async(const struct MiaoEngineHandle *handle,
                                                    uint64_t request_id,
                                                    const char *db_path,
                                                    const char *folder_id,
                                                    const char *color,
                                                    MiaoFfiAsyncCallback callback,
                                                    void *user_data);

struct MiaoFfiResult miaopic_folder_delete_async(const struct MiaoEngineHandle *handle,
                                                 uint64_t request_id,
                                                 const char *db_path,
                                                 const char *folder_id,
                                                 MiaoFfiAsyncCallback callback,
                                                 void *user_data);

struct MiaoFfiResult miaopic_folder_dissolve_plan_async(const struct MiaoEngineHandle *handle,
                                                        uint64_t request_id,
                                                        const char *db_path,
                                                        const char *folder_id,
                                                        MiaoFfiAsyncCallback callback,
                                                        void *user_data);

struct MiaoFfiResult miaopic_folder_export_async(const struct MiaoEngineHandle *handle,
                                                 uint64_t request_id,
                                                 const char *db_path,
                                                 const char *folder_id,
                                                 const char *target_dir,
                                                 MiaoFfiAsyncCallback callback,
                                                 void *user_data);

struct MiaoFfiResult miaopic_folder_dissolve_async(const struct MiaoEngineHandle *handle,
                                                   uint64_t request_id,
                                                   const char *db_path,
                                                   const char *folder_id,
                                                   MiaoFfiAsyncCallback callback,
                                                   void *user_data);

struct MiaoFfiResult miaopic_folder_delete_plan_async(const struct MiaoEngineHandle *handle,
                                                      uint64_t request_id,
                                                      const char *db_path,
                                                      const char *folder_id,
                                                      MiaoFfiAsyncCallback callback,
                                                      void *user_data);

struct MiaoFfiResult miaopic_folder_delete_with_assets_async(const struct MiaoEngineHandle *handle,
                                                             uint64_t request_id,
                                                             const char *db_path,
                                                             const char *folder_id,
                                                             MiaoFfiAsyncCallback callback,
                                                             void *user_data);

struct MiaoFfiResult miaopic_tag_rename_async(const struct MiaoEngineHandle *handle,
                                              uint64_t request_id,
                                              const char *db_path,
                                              const char *tag_id,
                                              const char *new_name,
                                              MiaoFfiAsyncCallback callback,
                                              void *user_data);

struct MiaoFfiResult miaopic_tag_delete_async(const struct MiaoEngineHandle *handle,
                                              uint64_t request_id,
                                              const char *db_path,
                                              const char *tag_id,
                                              MiaoFfiAsyncCallback callback,
                                              void *user_data);

/**
 * 将整个素材库按文件夹树层级导出到 `target_dir/<库名>` 下。
 */
struct MiaoFfiResult miaopic_library_export_folder_async(const struct MiaoEngineHandle *handle,
                                                         uint64_t request_id,
                                                         const char *db_path,
                                                         const char *library_name,
                                                         const char *target_dir,
                                                         MiaoFfiAsyncCallback callback,
                                                         void *user_data);

/**
 * 导出 `.miaopack` 素材包：`folder_id` 为空/NULL 时导出整个素材库；非空时导出该文件夹及全部子文件夹。
 */
struct MiaoFfiResult miaopic_pack_export_async(const struct MiaoEngineHandle *handle,
                                               uint64_t request_id,
                                               const char *db_path,
                                               const char *folder_id,
                                               const char *pack_name,
                                               const char *target_pack_path,
                                               MiaoFfiAsyncCallback callback,
                                               void *user_data);

/**
 * 异步导入 `.miaopack` 素材包（支持 100ms 节流进度与取消）：
 * `parent_folder_id` 为空/NULL 时在根目录创建素材包同名文件夹，非空时作为子文件夹创建。
 */
struct MiaoFfiResult miaopic_pack_import_async(const struct MiaoEngineHandle *handle,
                                               uint64_t request_id,
                                               const char *db_path,
                                               const char *pack_path,
                                               const char *parent_folder_id,
                                               MiaoFfiEventCallback event_cb,
                                               void *event_user_data,
                                               MiaoFfiAsyncCallback done_cb,
                                               void *done_user_data);

struct MiaoFfiResult miaopic_plugin_list_async(const struct MiaoEngineHandle *handle,
                                               uint64_t request_id,
                                               const char *request_json,
                                               const char *db_path,
                                               MiaoFfiAsyncCallback callback,
                                               void *user_data);

struct MiaoFfiResult miaopic_plugin_run_action_async(const struct MiaoEngineHandle *handle,
                                                     uint64_t request_id,
                                                     const char *db_path,
                                                     const char *request_json,
                                                     MiaoFfiAsyncCallback callback,
                                                     void *user_data);

struct MiaoFfiResult miaopic_plugin_run_action_with_events_async(const struct MiaoEngineHandle *handle,
                                                                 uint64_t request_id,
                                                                 const char *db_path,
                                                                 const char *request_json,
                                                                 MiaoFfiEventCallback event_cb,
                                                                 void *event_user_data,
                                                                 MiaoFfiAsyncCallback callback,
                                                                 void *user_data);

bool miaopic_plugin_cancel_action(uint64_t request_id);

struct MiaoFfiResult miaopic_plugin_inspect_source_async(const struct MiaoEngineHandle *handle,
                                                         uint64_t request_id,
                                                         const char *request_json,
                                                         MiaoFfiAsyncCallback callback,
                                                         void *user_data);

struct MiaoFfiResult miaopic_plugin_import_async(const struct MiaoEngineHandle *handle,
                                                 uint64_t request_id,
                                                 const char *request_json,
                                                 MiaoFfiAsyncCallback callback,
                                                 void *user_data);

struct MiaoFfiResult miaopic_plugin_uninstall_async(const struct MiaoEngineHandle *handle,
                                                    uint64_t request_id,
                                                    const char *db_path,
                                                    const char *request_json,
                                                    MiaoFfiAsyncCallback callback,
                                                    void *user_data);

struct MiaoFfiResult miaopic_plugin_save_settings_async(const struct MiaoEngineHandle *handle,
                                                        uint64_t request_id,
                                                        const char *db_path,
                                                        const char *request_json,
                                                        MiaoFfiAsyncCallback callback,
                                                        void *user_data);

struct MiaoFfiResult miaopic_plugin_asset_meta_async(const struct MiaoEngineHandle *handle,
                                                     uint64_t request_id,
                                                     const char *db_path,
                                                     const char *asset_id,
                                                     MiaoFfiAsyncCallback callback,
                                                     void *user_data);

struct MiaoFfiResult miaopic_plugin_cleanup_data_async(const struct MiaoEngineHandle *handle,
                                                       uint64_t request_id,
                                                       const char *db_path,
                                                       const char *plugin_id,
                                                       MiaoFfiAsyncCallback callback,
                                                       void *user_data);

void miaopic_plugin_store_register_progress_listener(MiaoFfiEventCallback event_cb,
                                                     void *event_user_data);

bool miaopic_plugin_store_cancel_download(void);

struct MiaoFfiResult miaopic_plugin_store_fetch_catalog_async(const struct MiaoEngineHandle *handle,
                                                              uint64_t request_id,
                                                              const char *request_json,
                                                              MiaoFfiAsyncCallback callback,
                                                              void *user_data);

struct MiaoFfiResult miaopic_plugin_store_install_async(const struct MiaoEngineHandle *handle,
                                                        uint64_t request_id,
                                                        const char *request_json,
                                                        MiaoFfiAsyncCallback callback,
                                                        void *user_data);

struct MiaoFfiResult miaopic_search_parse(const char *query_text);

struct MiaoFfiResult miaopic_smart_folder_create_async(const struct MiaoEngineHandle *handle,
                                                       uint64_t request_id,
                                                       const char *db_path,
                                                       const char *name,
                                                       const char *query_text,
                                                       MiaoFfiAsyncCallback callback,
                                                       void *user_data);

struct MiaoFfiResult miaopic_smart_folder_rename_async(const struct MiaoEngineHandle *handle,
                                                       uint64_t request_id,
                                                       const char *db_path,
                                                       const char *id,
                                                       const char *new_name,
                                                       MiaoFfiAsyncCallback callback,
                                                       void *user_data);

struct MiaoFfiResult miaopic_smart_folder_delete_async(const struct MiaoEngineHandle *handle,
                                                       uint64_t request_id,
                                                       const char *db_path,
                                                       const char *id,
                                                       MiaoFfiAsyncCallback callback,
                                                       void *user_data);

struct MiaoFfiResult miaopic_studio_scan_duplicates_async(const struct MiaoEngineHandle *handle,
                                                          uint64_t request_id,
                                                          const char *db_path,
                                                          const char *cache_root,
                                                          const char *request_json,
                                                          MiaoFfiAsyncCallback callback,
                                                          void *user_data);

struct MiaoFfiResult miaopic_studio_library_insights_async(const struct MiaoEngineHandle *handle,
                                                           uint64_t request_id,
                                                           const char *db_path,
                                                           MiaoFfiAsyncCallback callback,
                                                           void *user_data);

struct MiaoFfiResult miaopic_studio_annotations_list_async(const struct MiaoEngineHandle *handle,
                                                           uint64_t request_id,
                                                           const char *db_path,
                                                           const char *asset_id,
                                                           MiaoFfiAsyncCallback callback,
                                                           void *user_data);

struct MiaoFfiResult miaopic_studio_annotation_add_async(const struct MiaoEngineHandle *handle,
                                                         uint64_t request_id,
                                                         const char *db_path,
                                                         const char *request_json,
                                                         MiaoFfiAsyncCallback callback,
                                                         void *user_data);

struct MiaoFfiResult miaopic_studio_annotation_delete_async(const struct MiaoEngineHandle *handle,
                                                            uint64_t request_id,
                                                            const char *db_path,
                                                            const char *annotation_id,
                                                            MiaoFfiAsyncCallback callback,
                                                            void *user_data);

struct MiaoFfiResult miaopic_studio_batch_export_async(const struct MiaoEngineHandle *handle,
                                                       uint64_t request_id,
                                                       const char *db_path,
                                                       const char *request_json,
                                                       MiaoFfiAsyncCallback callback,
                                                       void *user_data);

struct MiaoFfiResult miaopic_sync_status_async(const struct MiaoEngineHandle *handle,
                                               uint64_t request_id,
                                               const char *db_path,
                                               MiaoFfiAsyncCallback callback,
                                               void *user_data);

struct MiaoFfiResult miaopic_sync_configure_async(const struct MiaoEngineHandle *handle,
                                                  uint64_t request_id,
                                                  const char *db_path,
                                                  const char *request_json,
                                                  MiaoFfiAsyncCallback callback,
                                                  void *user_data);

struct MiaoFfiResult miaopic_library_ensure_managed_async(const struct MiaoEngineHandle *handle,
                                                          uint64_t request_id,
                                                          const char *db_path,
                                                          const char *name_hint,
                                                          MiaoFfiAsyncCallback callback,
                                                          void *user_data);

struct MiaoFfiResult miaopic_library_ensure_indexed_async(const struct MiaoEngineHandle *handle,
                                                          uint64_t request_id,
                                                          const char *db_path,
                                                          const char *name_hint,
                                                          MiaoFfiAsyncCallback callback,
                                                          void *user_data);

struct MiaoFfiResult miaopic_library_init_nas_shared_async(const struct MiaoEngineHandle *handle,
                                                           uint64_t request_id,
                                                           const char *db_path,
                                                           const char *nas_dir,
                                                           const char *name_hint,
                                                           MiaoFfiAsyncCallback callback,
                                                           void *user_data);

struct MiaoFfiResult miaopic_sync_now_async(const struct MiaoEngineHandle *handle,
                                            uint64_t request_id,
                                            const char *db_path,
                                            const char *cache_root,
                                            const char *request_json,
                                            MiaoFfiAsyncCallback callback,
                                            void *user_data);

struct MiaoFfiResult miaopic_sync_fetch_original_async(const struct MiaoEngineHandle *handle,
                                                       uint64_t request_id,
                                                       const char *db_path,
                                                       const char *asset_id,
                                                       const char *request_json,
                                                       MiaoFfiAsyncCallback callback,
                                                       void *user_data);

struct MiaoFfiResult miaopic_nas_trash_status_async(const struct MiaoEngineHandle *handle,
                                                    uint64_t request_id,
                                                    const char *db_path,
                                                    MiaoFfiAsyncCallback callback,
                                                    void *user_data);

struct MiaoFfiResult miaopic_nas_trash_empty_async(const struct MiaoEngineHandle *handle,
                                                   uint64_t request_id,
                                                   const char *db_path,
                                                   MiaoFfiAsyncCallback callback,
                                                   void *user_data);

struct MiaoFfiResult miaopic_thumb_configure(const char *cache_root,
                                             uint8_t tier,
                                             uint8_t display_tier,
                                             uint32_t preferred_bucket,
                                             uint64_t disk_quota_mb,
                                             const char *sync_thumbs_dir);

struct MiaoFfiResult miaopic_thumb_set_upgrade_callback(MiaoFfiEventCallback callback,
                                                        void *user_data);

struct MiaoFfiImageResult miaopic_thumb_try_mem_hit(struct MiaoFfiThumbRequest req);

uint64_t miaopic_thumb_submit_async(struct MiaoFfiThumbRequest req,
                                    MiaoFfiThumbCallback callback,
                                    void *user_data);

bool miaopic_thumb_cancel(const char *cache_root, uint64_t task_id);

struct MiaoFfiResult miaopic_thumb_stats(const char *cache_root);

struct MiaoFfiResult miaopic_thumb_clear_all(const char *cache_root);

struct MiaoFfiResult miaopic_thumb_start_nas_prewarm(const char *cache_root,
                                                     const char *db_path,
                                                     const char *nas_sync_dir);

struct MiaoFfiResult miaopic_thumb_cancel_nas_prewarm(const char *cache_root);

struct MiaoFfiResult miaopic_thumb_start_bg_pregen(const char *cache_root,
                                                   const char *db_path,
                                                   uint32_t bucket);

struct MiaoFfiResult miaopic_thumb_cancel_bg_pregen(const char *cache_root);

struct MiaoFfiResult miaopic_thumb_set_fast_scrolling(const char *cache_root, bool fast_scrolling);

struct MiaoFfiResult miaopic_thumb_prewarm_cached_batch(const char *cache_root,
                                                        const char *request_json);

struct MiaoFfiResult miaopic_thumb_trim_memory(const char *cache_root, uintptr_t target_bytes);

struct MiaoFfiResult miaopic_thumb_invalidate_color_pipeline(const char *cache_root);

struct MiaoFfiResult miaopic_thumb_set_library_context(const char *cache_root,
                                                       const char *db_path,
                                                       const char *priority_folder_id);

struct MiaoFfiResult miaopic_thumb_refresh_unenriched(const char *cache_root);

struct MiaoFfiResult miaopic_thumb_shutdown_all(void);

/**
 * 零解码探测超大图自然尺寸与虚拟瓦片网格（`needsTiling` / `tileSize` / `cols` / `rows`）。
 */
struct MiaoFfiResult miaopic_media_probe_tile_info(const char *source_path);

/**
 * 解码超大图鸟瞰底图（默认 `<= 2048 px`，预乘 `RGBA8888` 零拷贝移交）。
 */
struct MiaoFfiImageResult miaopic_media_decode_overview(uint64_t task_id,
                                                        const char *source_path,
                                                        uint32_t max_edge);

/**
 * 解码指定网格 `(tile_x, tile_y)` 的 `tile_size × tile_size` 虚拟瓦片（预乘 `RGBA8888` 零拷贝移交）。
 */
struct MiaoFfiImageResult miaopic_media_decode_tile(uint64_t task_id,
                                                    const char *source_path,
                                                    uint32_t tile_x,
                                                    uint32_t tile_y,
                                                    uint32_t tile_size);

/**
 * 立即释放 Rust 虚拟瓦片单槽源图会话缓存（关闭 Lightbox 或切图时调用）。
 */
void miaopic_media_clear_tile_cache(void);

void miaopic_update_register_progress_listener(MiaoFfiEventCallback event_cb,
                                               void *event_user_data);

bool miaopic_update_cancel_download(void);

struct MiaoFfiResult miaopic_update_check_async(const struct MiaoEngineHandle *handle,
                                                uint64_t request_id,
                                                const char *current_version,
                                                const char *repo,
                                                const char *source_mode,
                                                MiaoFfiAsyncCallback callback,
                                                void *user_data);

struct MiaoFfiResult miaopic_update_download_async(const struct MiaoEngineHandle *handle,
                                                   uint64_t request_id,
                                                   const char *download_url,
                                                   const char *source_mode,
                                                   const char *dest_path,
                                                   MiaoFfiAsyncCallback callback,
                                                   void *user_data);

struct MiaoFfiResult miaopic_update_download_verified_async(const struct MiaoEngineHandle *handle,
                                                            uint64_t request_id,
                                                            const char *download_url,
                                                            const char *source_mode,
                                                            const char *dest_path,
                                                            uint64_t expected_size,
                                                            const char *expected_sha256,
                                                            MiaoFfiAsyncCallback callback,
                                                            void *user_data);

/**
 * 异步在引擎 Tokio 阻塞池中为全部在线 `indexed` 根目录启动多槽目录监听（引擎拥有生命周期，彻底消除退出竞态 UAF）。
 */
struct MiaoFfiResult miaopic_watcher_start_all_indexed_async(const struct MiaoEngineHandle *handle,
                                                             uint64_t request_id,
                                                             const char *db_path,
                                                             uint32_t debounce_ms,
                                                             MiaoFfiEventCallback event_cb,
                                                             void *event_user_data,
                                                             MiaoFfiAsyncCallback callback,
                                                             void *user_data);

#ifdef __cplusplus
}  // extern "C"
#endif  // __cplusplus

#endif  /* MIAOPIC_FFI_H */
