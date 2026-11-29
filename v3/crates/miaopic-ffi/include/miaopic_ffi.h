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
 * 供 C++ 持有的不透明引擎句柄，内部管理 Tokio 运行时、取消令牌与多槽监听器。
 */
typedef struct MiaoEngineHandle MiaoEngineHandle;

/**
 * 供 C++ 持有的不透明布局句柄，内部持有 20B/项紧凑 `Vec<u32>` 内存。
 */
typedef struct MiaoLayoutHandle MiaoLayoutHandle;

/**
 * 线程安全的不透明文本引擎句柄（包裹 `Mutex<TextRenderEngine>`）。
 */
typedef struct MiaoTextEngineHandle MiaoTextEngineHandle;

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
 * 缩略图 / 预览图解析结果（含零拷贝 RGBA8 像素缓冲与缓存元信息）。
 *
 * 内存所有权约定：
 * - C++ 可将 `rgba_ptr` / `rgba_len` 移交给 `QImage` 自定义清理回调（调 `miaopic_ffi_rgba_free`），
 *   并将 `rgba_ptr` 置空、`rgba_len` 置 0；
 * - 随后调用 `miaopic_ffi_image_result_free` 释放其余元数据字符串（若 `rgba_ptr` 未置空也会一并释放）。
 */
typedef struct MiaoFfiImageResult {
    struct MiaoFfiResult status;
    uint32_t width;
    uint32_t height;
    uint32_t natural_width;
    uint32_t natural_height;
    uint8_t bit_depth;
    bool from_cache;
    char *color_mode;
    char *cache_path;
    char *source_hash;
    uint8_t *rgba_ptr;
    uintptr_t rgba_len;
} MiaoFfiImageResult;

/**
 * Lightbox 线性 scRGB `RGBA16F` 图像解码结果。
 */
typedef struct MiaoFfiHdrImageResult {
    struct MiaoFfiResult status;
    uint32_t width;
    uint32_t height;
    uint8_t bit_depth;
    bool is_hdr;
    float max_nits;
    char *hdr_kind;
    char *profile_label;
    uint16_t *rgba16f_ptr;
    /**
     * `u16` 元素数量（`width * height * 4`，字节数 = `rgba16f_len * 2`）
     */
    uintptr_t rgba16f_len;
} MiaoFfiHdrImageResult;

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
 * 跨 FFI 零拷贝传输的单个字形顶点（16B，严格对齐 `miaopic_text::GlyphVertex`）。
 */
typedef struct MiaoFfiGlyphVertex {
    float x;
    float y;
    float u;
    float v;
} MiaoFfiGlyphVertex;

/**
 * 文本排版与零拷贝顶点流结果（用完后须调用 `miaopic_text_layout_free`）。
 */
typedef struct MiaoFfiTextLayoutResult {
    enum MiaoFfiErrorCode code;
    float logical_width;
    float logical_height;
    float gamma_scale;
    uint64_t atlas_generation;
    struct MiaoFfiGlyphVertex *vertices_ptr;
    uintptr_t vertices_len;
} MiaoFfiTextLayoutResult;

/**
 * C 侧发起文本排版与光栅化的请求结构体。
 */
typedef struct MiaoFfiTextLayoutRequest {
    const char *text;
    float logical_font_size;
    uint16_t base_weight;
    /**
     * `<= 0` 表示不限宽。
     */
    float max_logical_width;
    bool enable_ligatures;
    bool is_dark_theme;
    /**
     * `0 = Auto`, `1 = Crisp`, `2 = Smooth`。
     */
    uint8_t preset;
    float dpr;
    float origin_x_logical;
    float origin_y_logical;
    /**
     * `0` 表示不限行，`1` 表示单行。
     */
    uint32_t max_lines;
    bool elide_right;
} MiaoFfiTextLayoutRequest;

/**
 * 需增量上传至 GPU `QRhiTexture::R8` 的脏矩形区域。
 */
typedef struct MiaoFfiAtlasDirtyRect {
    uint32_t x;
    uint32_t y;
    uint32_t w;
    uint32_t h;
} MiaoFfiAtlasDirtyRect;

/**
 * 持锁期间同步触发的 R8 图集脏矩形上传回调，实现零拷贝 4MB 图集直传 GPU。
 */
typedef void (*MiaoFfiAtlasUploadCallback)(uint32_t atlas_size,
                                           uint64_t atlas_generation,
                                           const uint8_t *pixels_ptr,
                                           uintptr_t pixels_len,
                                           const struct MiaoFfiAtlasDirtyRect *dirty_rects_ptr,
                                           uintptr_t dirty_rects_len,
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

#ifdef __cplusplus
extern "C" {
#endif // __cplusplus

/**
 * 返回 `miaopic-ffi` 版本字符串指针（静态生命周期，无需释放）。
 */
const char *miaopic_ffi_version(void);

/**
 * 释放 `MiaoFfiResult` 持有的堆分配字符串。
 *
 * # Safety
 * `result` 必须由本动态库返回，且每个实例仅能释放一次。
 */
void miaopic_ffi_result_free(struct MiaoFfiResult result);

/**
 * 初始化引擎句柄（包含内部 Tokio 多线程运行时）。
 *
 * # Safety
 * `out_handle` 必须为非空可写指针。
 */
struct MiaoFfiResult miaopic_engine_create(struct MiaoEngineHandle **out_handle);

/**
 * 优雅关闭并销毁引擎句柄。允许传入空指针（安全空操作）。
 *
 * # Safety
 * `handle` 必须为空指针或由 [`miaopic_engine_create`] 返回且尚未销毁的指针。
 */
struct MiaoFfiResult miaopic_engine_destroy(struct MiaoEngineHandle *handle);

/**
 * 触发异步引擎心跳，完成后在后台线程调用 `callback(request_id, result, user_data)`。
 *
 * # Safety
 * `handle` 须有效；`message` 可空或合法 UTF-8 C 字符串；`user_data` 须在引擎销毁前存活。
 */
struct MiaoFfiResult miaopic_engine_ping_async(const struct MiaoEngineHandle *handle,
                                               uint64_t request_id,
                                               const char *message,
                                               uint32_t wait_ms,
                                               MiaoFfiAsyncCallback callback,
                                               void *user_data);

/**
 * 初始化全局 ImageMagick Tier 2 Sidecar，并在 `payload_json` 中返回状态摘要。
 *
 * # Safety
 * `user_path` 与 `plugin_dir` 可为空，非空时须为有效 NUL 结尾 UTF-8 C 字符串。
 */
struct MiaoFfiResult miaopic_media_init_tier2(const char *user_path,
                                              const char *plugin_dir,
                                              uint32_t max_concurrency);

/**
 * 解析/生成缩略图并直接返回 RGBA8 像素缓冲（复用 `miaopic-core::media::Router`）。
 *
 * # Safety
 * `source_path` 与 `cache_root` 必须为非空有效 NUL 结尾 UTF-8 C 字符串。
 */
struct MiaoFfiImageResult miaopic_media_resolve_thumb(const char *source_path,
                                                      const char *cache_root,
                                                      uint32_t requested_max_edge);

/**
 * 解析/生成高清预览图并直接返回 RGBA8 像素缓冲（复用 `miaopic-core::media::Router`）。
 *
 * # Safety
 * `source_path` 与 `cache_root` 必须为非空有效 NUL 结尾 UTF-8 C 字符串。
 */
struct MiaoFfiImageResult miaopic_media_resolve_preview(const char *source_path,
                                                        const char *cache_root,
                                                        uint32_t requested_max_edge);

/**
 * 释放由 `MiaoFfiImageResult` 拆出的 RGBA8 像素缓冲（供 `QImage` 零拷贝清理回调使用）。
 *
 * # Safety
 * `ptr` 与 `len` 必须来自本动态库，且仅释放一次。
 */
void miaopic_ffi_rgba_free(uint8_t *ptr,
                           uintptr_t len);

/**
 * 释放 `MiaoFfiImageResult` 持有的元数据字符串及尚未移交的 RGBA8 像素缓冲。
 *
 * # Safety
 * `result` 必须来自本动态库，且仅释放一次。
 */
void miaopic_ffi_image_result_free(struct MiaoFfiImageResult result);

/**
 * 实时解码 HDR 图像为线性 scRGB `RGBA16F` 供 Qt 6 RHI GPU 纹理渲染。
 *
 * # Safety
 * `source_path` 必须为非空有效 NUL 结尾 UTF-8 C 字符串。
 */
struct MiaoFfiHdrImageResult miaopic_media_resolve_hdr_preview(const char *source_path,
                                                               uint32_t requested_max_edge,
                                                               bool raw_linear_develop);

/**
 * 释放由 `MiaoFfiHdrImageResult` 拆出的 `RGBA16F` 像素缓冲。
 *
 * # Safety
 * `ptr` 与 `len` 必须来自本动态库，且仅释放一次。
 */
void miaopic_ffi_rgba16f_free(uint16_t *ptr, uintptr_t len);

/**
 * 释放 `MiaoFfiHdrImageResult` 持有的元数据字符串及尚未移交的 `RGBA16F` 缓冲。
 *
 * # Safety
 * `result` 必须来自本动态库，且仅释放一次。
 */
void miaopic_ffi_hdr_image_result_free(struct MiaoFfiHdrImageResult result);

/**
 * 基于宽高比数组计算确定性瀑布流坐标，零拷贝返回 20B/项缓冲区视图。
 *
 * # Safety
 * 当 `count > 0` 时，`aspect_ratios` 必须指向至少 `count` 个 `f64` 的有效内存。
 */
struct MiaoFfiLayoutView miaopic_layout_compute(struct MiaoFfiLayoutConfig config,
                                                const double *aspect_ratios,
                                                uintptr_t count);

/**
 * 生成确定性 PoC 模拟数据并计算瀑布流坐标（Step 0.3 压测接口）。
 */
struct MiaoFfiLayoutView miaopic_layout_compute_mock(struct MiaoFfiLayoutConfig config,
                                                     uint32_t count,
                                                     uint64_t seed);

/**
 * 计算确定性等宽等高网格坐标（1:1 方形图区 + 固定底栏），零拷贝返回 20B/项缓冲区视图。
 */
struct MiaoFfiLayoutView miaopic_layout_compute_grid(struct MiaoFfiLayoutConfig config,
                                                     uint32_t count);

/**
 * 计算确定性自适应行排坐标（保原图比例铺满画布宽度），零拷贝返回 20B/项缓冲区视图。
 *
 * # Safety
 * 当 `count > 0` 时，`aspect_ratios` 必须指向至少包含 `count` 个 `f64` 的有效内存。
 */
struct MiaoFfiLayoutView miaopic_layout_compute_adaptive(struct MiaoFfiLayoutConfig config,
                                                         const double *aspect_ratios,
                                                         uintptr_t count);

/**
 * 销毁 [`MiaoLayoutHandle`] 并释放内部 20B/项紧凑坐标数组。允许传入空指针。
 *
 * # Safety
 * `handle` 必须为空指针或由 `miaopic_layout_compute*` 返回且尚未销毁的指针。
 */
void miaopic_layout_destroy(struct MiaoLayoutHandle *handle);

/**
 * 初始化双可变字体渲染引擎句柄（Step 1.1b）。
 *
 * # Safety
 * `fonts_dir` 可为空（自动回退系统字体）；`out_handle` 须为非空可写指针。
 */
struct MiaoFfiResult miaopic_text_engine_create(const char *fonts_dir,
                                                float initial_dpr,
                                                struct MiaoTextEngineHandle **out_handle);

/**
 * 销毁文本渲染引擎句柄并释放 R8 图集与字体映射。允许传入空指针。
 *
 * # Safety
 * `handle` 须为空指针或尚未销毁的有效句柄。
 */
struct MiaoFfiResult miaopic_text_engine_destroy(struct MiaoTextEngineHandle *handle);

/**
 * 查询当前已加载的双 VF 字体族名与图集状态摘要（JSON 载荷）。
 *
 * # Safety
 * `handle` 须为有效文本引擎句柄。
 */
struct MiaoFfiResult miaopic_text_engine_info(const struct MiaoTextEngineHandle *handle);

/**
 * 执行中英混排布局、光栅化进 R8 图集并返回零拷贝顶点流。
 *
 * # Safety
 * `handle` 须有效；`req.text` 可为空或合法 NUL 结尾 UTF-8 字符串。
 */
struct MiaoFfiTextLayoutResult miaopic_text_layout(const struct MiaoTextEngineHandle *handle,
                                                   struct MiaoFfiTextLayoutRequest req);

/**
 * 释放 `MiaoFfiTextLayoutResult` 持有的顶点数组。
 *
 * # Safety
 * `result` 须由 [`miaopic_text_layout`] 返回且仅释放一次。
 */
void miaopic_text_layout_free(struct MiaoFfiTextLayoutResult result);

/**
 * 在持锁状态下同步回调交付 R8 图集脏矩形数据供 GPU 增量上传，随后清空脏队列。
 *
 * # Safety
 * `handle` 与 `callback` 须非空；回调不得保存 `pixels_ptr` 或 `dirty_rects_ptr` 超出回调作用域。
 */
struct MiaoFfiResult miaopic_text_consume_atlas_updates(const struct MiaoTextEngineHandle *handle,
                                                        bool force_full_upload,
                                                        MiaoFfiAtlasUploadCallback callback,
                                                        void *user_data);

/**
 * 异步执行单图或批量重命名（同步磁盘文件、SQLite 记录与 FTS5 索引）。
 *
 * # Safety
 * `handle`、`db_path`、`request_json` 须有效。
 */
struct MiaoFfiResult miaopic_assets_rename_async(const struct MiaoEngineHandle *handle,
                                                 uint64_t request_id,
                                                 const char *db_path,
                                                 const char *request_json,
                                                 MiaoFfiAsyncCallback callback,
                                                 void *user_data);

/**
 * 异步强制刷新所选素材的缩略图、预览缓存、主色调与 pHash。
 *
 * # Safety
 * `handle`、`db_path`、`cache_root`、`request_json` 须有效。
 */
struct MiaoFfiResult miaopic_assets_refresh_thumbs_async(const struct MiaoEngineHandle *handle,
                                                         uint64_t request_id,
                                                         const char *db_path,
                                                         const char *cache_root,
                                                         const char *request_json,
                                                         MiaoFfiAsyncCallback callback,
                                                         void *user_data);

/**
 * 异步执行基于 64-bit 感知哈希（pHash）的相似图片反查。
 *
 * # Safety
 * `handle`、`db_path`、`cache_root`、`request_json` 须有效。
 */
struct MiaoFfiResult miaopic_assets_find_similar_async(const struct MiaoEngineHandle *handle,
                                                       uint64_t request_id,
                                                       const char *db_path,
                                                       const char *cache_root,
                                                       const char *request_json,
                                                       MiaoFfiAsyncCallback callback,
                                                       void *user_data);

/**
 * 异步将素材直接追加到任意自由白板（自动去重并排布到现有节点右侧）。
 *
 * # Safety
 * `handle`、`db_path`、`board_id`、`asset_ids_json` 须有效。
 */
struct MiaoFfiResult miaopic_board_append_assets_async(const struct MiaoEngineHandle *handle,
                                                       uint64_t request_id,
                                                       const char *db_path,
                                                       const char *board_id,
                                                       const char *asset_ids_json,
                                                       MiaoFfiAsyncCallback callback,
                                                       void *user_data);

/**
 * 异步列出全部白板摘要。
 *
 * # Safety
 * `handle`、`db_path` 须有效。
 */
struct MiaoFfiResult miaopic_board_list_async(const struct MiaoEngineHandle *handle,
                                              uint64_t request_id,
                                              const char *db_path,
                                              MiaoFfiAsyncCallback callback,
                                              void *user_data);

/**
 * 异步新建白板。
 *
 * # Safety
 * `handle`、`db_path`、`name` 须有效；`folder_id` 与 `bg_style` 可为空。
 */
struct MiaoFfiResult miaopic_board_create_async(const struct MiaoEngineHandle *handle,
                                                uint64_t request_id,
                                                const char *db_path,
                                                const char *name,
                                                const char *folder_id,
                                                const char *bg_style,
                                                MiaoFfiAsyncCallback callback,
                                                void *user_data);

/**
 * 异步重命名白板。
 *
 * # Safety
 * `handle`、`db_path`、`board_id`、`new_name` 须有效。
 */
struct MiaoFfiResult miaopic_board_rename_async(const struct MiaoEngineHandle *handle,
                                                uint64_t request_id,
                                                const char *db_path,
                                                const char *board_id,
                                                const char *new_name,
                                                MiaoFfiAsyncCallback callback,
                                                void *user_data);

/**
 * 异步删除白板。
 *
 * # Safety
 * `handle`、`db_path`、`board_id` 须有效。
 */
struct MiaoFfiResult miaopic_board_delete_async(const struct MiaoEngineHandle *handle,
                                                uint64_t request_id,
                                                const char *db_path,
                                                const char *board_id,
                                                MiaoFfiAsyncCallback callback,
                                                void *user_data);

/**
 * 异步加载单张白板元信息与全部节点。
 *
 * # Safety
 * `handle`、`db_path`、`board_id` 须有效。
 */
struct MiaoFfiResult miaopic_board_load_async(const struct MiaoEngineHandle *handle,
                                              uint64_t request_id,
                                              const char *db_path,
                                              const char *board_id,
                                              MiaoFfiAsyncCallback callback,
                                              void *user_data);

/**
 * 异步单事务提交白板脏节点增量补丁（含视口、背景、节点增改删与 FTS5 同步）。
 *
 * # Safety
 * `handle`、`db_path`、`board_id`、`patch_json` 须有效。
 */
struct MiaoFfiResult miaopic_board_commit_patch_async(const struct MiaoEngineHandle *handle,
                                                      uint64_t request_id,
                                                      const char *db_path,
                                                      const char *board_id,
                                                      const char *patch_json,
                                                      MiaoFfiAsyncCallback callback,
                                                      void *user_data);

/**
 * 异步导出 `.mboard` 标准 ZIP 分享包。
 *
 * # Safety
 * `handle`、`db_path`、`board_id`、`output_path` 须有效。
 */
struct MiaoFfiResult miaopic_board_export_mboard_async(const struct MiaoEngineHandle *handle,
                                                       uint64_t request_id,
                                                       const char *db_path,
                                                       const char *board_id,
                                                       const char *output_path,
                                                       bool include_originals,
                                                       MiaoFfiAsyncCallback callback,
                                                       void *user_data);

/**
 * 异步查询引用指定素材 ID 列表的白板摘要（用于画廊删除前反向引用告警）。
 *
 * # Safety
 * `handle`、`db_path`、`asset_ids_json` 须有效。
 */
struct MiaoFfiResult miaopic_board_referenced_for_assets_async(const struct MiaoEngineHandle *handle,
                                                               uint64_t request_id,
                                                               const char *db_path,
                                                               const char *asset_ids_json,
                                                               MiaoFfiAsyncCallback callback,
                                                               void *user_data);

/**
 * 纯内存同步执行白板几何与图层运算（对齐 / PureRef 四种规格化 / 跨 Frame 重挂 / 分数索引 Z-Order）。
 *
 * # Safety
 * `req_json` 须为有效 UTF-8 C 字符串。
 */
struct MiaoFfiResult miaopic_board_geometry_op(const char *req_json);

/**
 * 异步打开素材库（检查 `.miaopic-lock`，冲突返回 `DbLocked` 并在 `payload_json` 携带持有者信息）。
 *
 * # Safety
 * `handle` 与 `db_path` 须有效；`user_data` 须在引擎销毁前存活。
 */
struct MiaoFfiResult miaopic_library_open_async(const struct MiaoEngineHandle *handle,
                                                uint64_t request_id,
                                                const char *db_path,
                                                bool read_only,
                                                bool force_takeover,
                                                MiaoFfiAsyncCallback callback,
                                                void *user_data);

/**
 * 同步关闭素材库（用于应用退出收尾）：取消在途导入 → 停止全部目录监听 → `wal_checkpoint(TRUNCATE)` → 释放锁。
 *
 * # Safety
 * `handle` 与 `db_path` 均可为空；非空时须指向有效对象或 UTF-8 字符串。
 */
struct MiaoFfiResult miaopic_library_close(const struct MiaoEngineHandle *handle,
                                           const char *db_path);

/**
 * 异步执行 `PRAGMA wal_checkpoint(TRUNCATE)`（空闲 60s 定时调用，只读模式自动跳过）。
 *
 * # Safety
 * `handle` 与 `db_path` 须有效。
 */
struct MiaoFfiResult miaopic_library_checkpoint_async(const struct MiaoEngineHandle *handle,
                                                      uint64_t request_id,
                                                      const char *db_path,
                                                      MiaoFfiAsyncCallback callback,
                                                      void *user_data);

/**
 * 异步拉取素材库快照（库信息、根目录、文件夹树、全局计数、当前筛选卡片）。
 *
 * # Safety
 * `handle` 与 `db_path` 须有效；`query_json` 可为空或合法 JSON。
 */
struct MiaoFfiResult miaopic_library_snapshot_async(const struct MiaoEngineHandle *handle,
                                                    uint64_t request_id,
                                                    const char *db_path,
                                                    const char *query_json,
                                                    MiaoFfiAsyncCallback callback,
                                                    void *user_data);

/**
 * 异步探测所有根目录可达性并更新离线标记（绝不删除元数据）。
 *
 * # Safety
 * `handle` 与 `db_path` 须有效。
 */
struct MiaoFfiResult miaopic_roots_refresh_offline_async(const struct MiaoEngineHandle *handle,
                                                         uint64_t request_id,
                                                         const char *db_path,
                                                         MiaoFfiAsyncCallback callback,
                                                         void *user_data);

/**
 * 异步一键重定位根目录（Relocate Root）并立即复检可达性。
 *
 * # Safety
 * `handle`、`db_path`、`root_id`、`new_root_path` 须有效。
 */
struct MiaoFfiResult miaopic_roots_relocate_async(const struct MiaoEngineHandle *handle,
                                                  uint64_t request_id,
                                                  const char *db_path,
                                                  const char *root_id,
                                                  const char *new_root_path,
                                                  MiaoFfiAsyncCallback callback,
                                                  void *user_data);

/**
 * 异步导入 Eagle 库（索引模式），同步返回 `{ taskId }`，100ms 节流推送 `import:progress`。
 *
 * # Safety
 * `handle`、`db_path`、`eagle_dir` 须有效；`display_name` 可为空。
 */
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

/**
 * 异步通用文件/文件夹批量导入（托管/索引双模式），同步返回 `{ taskId }`，100ms 节流推送 `import:progress`。
 *
 * # Safety
 * `handle`、`db_path`、`request_json` 须有效。
 */
struct MiaoFfiResult miaopic_import_paths_async(const struct MiaoEngineHandle *handle,
                                                uint64_t request_id,
                                                const char *db_path,
                                                const char *request_json,
                                                MiaoFfiEventCallback event_cb,
                                                void *event_user_data,
                                                MiaoFfiAsyncCallback done_cb,
                                                void *done_user_data);

/**
 * 取消指定导入任务（`AtomicBool` 置位，已提交批次保留不回滚）。
 *
 * # Safety
 * `handle` 与 `task_id` 须有效。
 */
struct MiaoFfiResult miaopic_import_cancel(const struct MiaoEngineHandle *handle,
                                           const char *task_id);

/**
 * 异步导入剪贴板 PNG 位图到托管库。
 *
 * # Safety
 * `handle`、`db_path` 须有效；`png_ptr` 指向至少 `png_len` 字节有效内存。
 */
struct MiaoFfiResult miaopic_import_clipboard_async(const struct MiaoEngineHandle *handle,
                                                    uint64_t request_id,
                                                    const char *db_path,
                                                    const uint8_t *png_ptr,
                                                    uintptr_t png_len,
                                                    const char *file_name,
                                                    const char *target_folder_id,
                                                    MiaoFfiAsyncCallback callback,
                                                    void *user_data);

/**
 * 为指定索引根目录启动目录监听（多槽）。
 *
 * # Safety
 * `handle`、`db_path`、`root_id`、`root_path` 须有效。
 */
struct MiaoFfiResult miaopic_watcher_start(const struct MiaoEngineHandle *handle,
                                           const char *db_path,
                                           const char *root_id,
                                           const char *root_path,
                                           uint32_t debounce_ms,
                                           MiaoFfiEventCallback event_cb,
                                           void *event_user_data);

/**
 * 为库内全部在线 `indexed` 根目录启动多槽目录监听。
 *
 * # Safety
 * `handle` 与 `db_path` 须有效。
 */
struct MiaoFfiResult miaopic_watcher_start_all_indexed(const struct MiaoEngineHandle *handle,
                                                       const char *db_path,
                                                       uint32_t debounce_ms,
                                                       MiaoFfiEventCallback event_cb,
                                                       void *event_user_data);

/**
 * 停止指定 `root_id` 的目录监听（幂等）。
 *
 * # Safety
 * `handle` 与 `root_id` 须有效。
 */
struct MiaoFfiResult miaopic_watcher_stop(const struct MiaoEngineHandle *handle,
                                          const char *root_id);

/**
 * 停止全部活跃目录监听器并等待线程退出。
 *
 * # Safety
 * `handle` 须有效。
 */
struct MiaoFfiResult miaopic_watcher_stop_all(const struct MiaoEngineHandle *handle);

/**
 * 查询当前全部活跃监听器槽位。
 *
 * # Safety
 * `handle` 须有效。
 */
struct MiaoFfiResult miaopic_watcher_status(const struct MiaoEngineHandle *handle);

/**
 * 异步读取单条素材完整详情（主色调、所属文件夹、标签、文件大小与时间戳）。
 *
 * # Safety
 * `handle`、`db_path`、`asset_id` 须有效。
 */
struct MiaoFfiResult miaopic_asset_detail_async(const struct MiaoEngineHandle *handle,
                                                uint64_t request_id,
                                                const char *db_path,
                                                const char *asset_id,
                                                MiaoFfiAsyncCallback callback,
                                                void *user_data);

/**
 * 异步批量更新素材元信息（星标 / 备注 + FTS5 / 标签大小写不敏感复用与移除）。
 *
 * # Safety
 * `handle`、`db_path`、`request_json` 须有效。
 */
struct MiaoFfiResult miaopic_asset_update_meta_async(const struct MiaoEngineHandle *handle,
                                                     uint64_t request_id,
                                                     const char *db_path,
                                                     const char *request_json,
                                                     MiaoFfiAsyncCallback callback,
                                                     void *user_data);

/**
 * 异步批量修改素材文件夹归属（`add` 一图多分组 / `replace` / `remove`）。
 *
 * # Safety
 * `handle`、`db_path`、`request_json` 须有效。
 */
struct MiaoFfiResult miaopic_assets_assign_folders_async(const struct MiaoEngineHandle *handle,
                                                         uint64_t request_id,
                                                         const char *db_path,
                                                         const char *request_json,
                                                         MiaoFfiAsyncCallback callback,
                                                         void *user_data);

/**
 * 异步批量软删除 / 恢复 / 仅移出索引 / 永久删除素材。
 *
 * # Safety
 * `handle`、`db_path`、`request_json` 须有效。
 */
struct MiaoFfiResult miaopic_assets_remove_async(const struct MiaoEngineHandle *handle,
                                                 uint64_t request_id,
                                                 const char *db_path,
                                                 const char *request_json,
                                                 MiaoFfiAsyncCallback callback,
                                                 void *user_data);

/**
 * 异步新建文件夹（`parent_id` 可为空表示根层）。
 *
 * # Safety
 * `handle`、`db_path`、`name` 须有效；`parent_id` 可为空。
 */
struct MiaoFfiResult miaopic_folder_create_async(const struct MiaoEngineHandle *handle,
                                                 uint64_t request_id,
                                                 const char *db_path,
                                                 const char *parent_id,
                                                 const char *name,
                                                 MiaoFfiAsyncCallback callback,
                                                 void *user_data);

/**
 * 异步重命名文件夹。
 *
 * # Safety
 * `handle`、`db_path`、`folder_id`、`new_name` 须有效。
 */
struct MiaoFfiResult miaopic_folder_rename_async(const struct MiaoEngineHandle *handle,
                                                 uint64_t request_id,
                                                 const char *db_path,
                                                 const char *folder_id,
                                                 const char *new_name,
                                                 MiaoFfiAsyncCallback callback,
                                                 void *user_data);

/**
 * 异步移动文件夹到新父节点（`new_parent_id` 可为空表示移至根层）。
 *
 * # Safety
 * `handle`、`db_path`、`folder_id` 须有效；`new_parent_id` 可为空。
 */
struct MiaoFfiResult miaopic_folder_move_async(const struct MiaoEngineHandle *handle,
                                               uint64_t request_id,
                                               const char *db_path,
                                               const char *folder_id,
                                               const char *new_parent_id,
                                               MiaoFfiAsyncCallback callback,
                                               void *user_data);

/**
 * 异步删除文件夹（仅解绑素材关联，绝不删除素材本身）。
 *
 * # Safety
 * `handle`、`db_path`、`folder_id` 须有效。
 */
struct MiaoFfiResult miaopic_folder_delete_async(const struct MiaoEngineHandle *handle,
                                                 uint64_t request_id,
                                                 const char *db_path,
                                                 const char *folder_id,
                                                 MiaoFfiAsyncCallback callback,
                                                 void *user_data);

/**
 * 异步解散文件夹（子文件夹与素材上移至上一级文件夹，根目录解散时孤立素材进入未分类）。
 *
 * # Safety
 * `handle`、`db_path`、`folder_id` 须有效。
 */
struct MiaoFfiResult miaopic_folder_dissolve_async(const struct MiaoEngineHandle *handle,
                                                   uint64_t request_id,
                                                   const char *db_path,
                                                   const char *folder_id,
                                                   MiaoFfiAsyncCallback callback,
                                                   void *user_data);

/**
 * 异步预检「删除文件夹（删除素材）」的影响范围（区分独占素材与多文件夹共享素材）。
 *
 * # Safety
 * `handle`、`db_path`、`folder_id` 须有效。
 */
struct MiaoFfiResult miaopic_folder_delete_plan_async(const struct MiaoEngineHandle *handle,
                                                      uint64_t request_id,
                                                      const char *db_path,
                                                      const char *folder_id,
                                                      MiaoFfiAsyncCallback callback,
                                                      void *user_data);

/**
 * 异步执行「删除文件夹（删除素材）」：删除独占素材索引记录并删除文件夹，共享素材在其他文件夹保留不动。
 *
 * # Safety
 * `handle`、`db_path`、`folder_id` 须有效。
 */
struct MiaoFfiResult miaopic_folder_delete_with_assets_async(const struct MiaoEngineHandle *handle,
                                                             uint64_t request_id,
                                                             const char *db_path,
                                                             const char *folder_id,
                                                             MiaoFfiAsyncCallback callback,
                                                             void *user_data);

/**
 * 异步重命名标签（同名冲突返回 `InvalidArgs`，自动同步受影响素材 FTS5）。
 *
 * # Safety
 * `handle`、`db_path`、`tag_id`、`new_name` 须有效。
 */
struct MiaoFfiResult miaopic_tag_rename_async(const struct MiaoEngineHandle *handle,
                                              uint64_t request_id,
                                              const char *db_path,
                                              const char *tag_id,
                                              const char *new_name,
                                              MiaoFfiAsyncCallback callback,
                                              void *user_data);

/**
 * 异步删除标签（仅解绑关联、同步 FTS5，绝不删除素材本身）。
 *
 * # Safety
 * `handle`、`db_path`、`tag_id` 须有效。
 */
struct MiaoFfiResult miaopic_tag_delete_async(const struct MiaoEngineHandle *handle,
                                              uint64_t request_id,
                                              const char *db_path,
                                              const char *tag_id,
                                              MiaoFfiAsyncCallback callback,
                                              void *user_data);

/**
 * 异步扫描插件目录并返回已发现插件清单及 ImageMagick Tier 2 状态。
 *
 * # Safety
 * `handle` 须有效；`request_json` 须为非空 UTF-8 JSON；`db_path` 可空。
 */
struct MiaoFfiResult miaopic_plugin_list_async(const struct MiaoEngineHandle *handle,
                                               uint64_t request_id,
                                               const char *request_json,
                                               const char *db_path,
                                               MiaoFfiAsyncCallback callback,
                                               void *user_data);

/**
 * 在隔离 Sidecar 进程中异步执行指定插件动作（Job Object + 超时熔断 + 权限矩阵校验）。
 *
 * # Safety
 * `handle` 须有效；`request_json` 须为非空 UTF-8 JSON；`db_path` 可空。
 */
struct MiaoFfiResult miaopic_plugin_run_action_async(const struct MiaoEngineHandle *handle,
                                                     uint64_t request_id,
                                                     const char *db_path,
                                                     const char *request_json,
                                                     MiaoFfiAsyncCallback callback,
                                                     void *user_data);

/**
 * 异步读取指定素材的全部插件扩展元数据（`plugin_asset_meta`）。
 *
 * # Safety
 * `handle` 须有效；`db_path` 与 `asset_id` 须为非空 UTF-8 C 字符串。
 */
struct MiaoFfiResult miaopic_plugin_asset_meta_async(const struct MiaoEngineHandle *handle,
                                                     uint64_t request_id,
                                                     const char *db_path,
                                                     const char *asset_id,
                                                     MiaoFfiAsyncCallback callback,
                                                     void *user_data);

/**
 * 异步配置或重新探测全局 ImageMagick Tier 2 Sidecar 并持久化配置至 `plugin_kv`。
 *
 * # Safety
 * `handle` 须有效；`request_json` 须为非空 UTF-8 JSON；`db_path` 可空。
 */
struct MiaoFfiResult miaopic_plugin_configure_magick_async(const struct MiaoEngineHandle *handle,
                                                           uint64_t request_id,
                                                           const char *db_path,
                                                           const char *request_json,
                                                           MiaoFfiAsyncCallback callback,
                                                           void *user_data);

/**
 * 异步清理指定插件的隔离 KV 与扩展元数据记录。
 *
 * # Safety
 * `handle` 须有效；`db_path` 与 `plugin_id` 须为非空 UTF-8 C 字符串。
 */
struct MiaoFfiResult miaopic_plugin_cleanup_data_async(const struct MiaoEngineHandle *handle,
                                                       uint64_t request_id,
                                                       const char *db_path,
                                                       const char *plugin_id,
                                                       MiaoFfiAsyncCallback callback,
                                                       void *user_data);

/**
 * 纯内存同步解析 Omni-Bar 查询词元（供 UI 胶囊、语法警告与色点预览实时渲染）。
 *
 * # Safety
 * `query_text` 可为空或有效 UTF-8 C 字符串。
 */
struct MiaoFfiResult miaopic_search_parse(const char *query_text);

/**
 * 异步执行 Omni-Bar 检索（jieba FTS5 + 字段指令与作用域）。
 *
 * # Safety
 * `handle`、`db_path`、`req_json` 须有效；`user_data` 须在回调完成前存活。
 */
struct MiaoFfiResult miaopic_search_assets_async(const struct MiaoEngineHandle *handle,
                                                 uint64_t request_id,
                                                 const char *db_path,
                                                 const char *req_json,
                                                 MiaoFfiAsyncCallback callback,
                                                 void *user_data);

/**
 * 异步列出全部智能文件夹及实时命中计数。
 *
 * # Safety
 * `handle`、`db_path` 须有效。
 */
struct MiaoFfiResult miaopic_smart_folder_list_async(const struct MiaoEngineHandle *handle,
                                                     uint64_t request_id,
                                                     const char *db_path,
                                                     MiaoFfiAsyncCallback callback,
                                                     void *user_data);

/**
 * 异步保存查询为智能文件夹（校验 AST 可执行性，非法规则自动拒绝）。
 *
 * # Safety
 * `handle`、`db_path`、`name`、`query_text` 须有效。
 */
struct MiaoFfiResult miaopic_smart_folder_create_async(const struct MiaoEngineHandle *handle,
                                                       uint64_t request_id,
                                                       const char *db_path,
                                                       const char *name,
                                                       const char *query_text,
                                                       MiaoFfiAsyncCallback callback,
                                                       void *user_data);

/**
 * 异步重命名智能文件夹。
 *
 * # Safety
 * `handle`、`db_path`、`id`、`new_name` 须有效。
 */
struct MiaoFfiResult miaopic_smart_folder_rename_async(const struct MiaoEngineHandle *handle,
                                                       uint64_t request_id,
                                                       const char *db_path,
                                                       const char *id,
                                                       const char *new_name,
                                                       MiaoFfiAsyncCallback callback,
                                                       void *user_data);

/**
 * 异步更新智能文件夹查询条件。
 *
 * # Safety
 * `handle`、`db_path`、`id`、`query_text` 须有效。
 */
struct MiaoFfiResult miaopic_smart_folder_update_query_async(const struct MiaoEngineHandle *handle,
                                                             uint64_t request_id,
                                                             const char *db_path,
                                                             const char *id,
                                                             const char *query_text,
                                                             MiaoFfiAsyncCallback callback,
                                                             void *user_data);

/**
 * 异步删除智能文件夹。
 *
 * # Safety
 * `handle`、`db_path`、`id` 须有效。
 */
struct MiaoFfiResult miaopic_smart_folder_delete_async(const struct MiaoEngineHandle *handle,
                                                       uint64_t request_id,
                                                       const char *db_path,
                                                       const char *id,
                                                       MiaoFfiAsyncCallback callback,
                                                       void *user_data);

/**
 * 异步扫描全库精确重复（BLAKE3）或视觉相似组（pHash）。
 *
 * # Safety
 * `handle`、`db_path`、`cache_root` 须有效；`request_json` 可空。
 */
struct MiaoFfiResult miaopic_studio_scan_duplicates_async(const struct MiaoEngineHandle *handle,
                                                          uint64_t request_id,
                                                          const char *db_path,
                                                          const char *cache_root,
                                                          const char *request_json,
                                                          MiaoFfiAsyncCallback callback,
                                                          void *user_data);

/**
 * 异步统计素材库存储、格式分布、分辨率分层、健康度与高频标签洞察。
 *
 * # Safety
 * `handle`、`db_path` 须有效。
 */
struct MiaoFfiResult miaopic_studio_library_insights_async(const struct MiaoEngineHandle *handle,
                                                           uint64_t request_id,
                                                           const char *db_path,
                                                           MiaoFfiAsyncCallback callback,
                                                           void *user_data);

/**
 * 异步列出单张素材的全部空间图钉批注。
 *
 * # Safety
 * `handle`、`db_path`、`asset_id` 须有效。
 */
struct MiaoFfiResult miaopic_studio_annotations_list_async(const struct MiaoEngineHandle *handle,
                                                           uint64_t request_id,
                                                           const char *db_path,
                                                           const char *asset_id,
                                                           MiaoFfiAsyncCallback callback,
                                                           void *user_data);

/**
 * 异步新增一条图像空间图钉批注。
 *
 * # Safety
 * `handle`、`db_path`、`request_json` 须有效。
 */
struct MiaoFfiResult miaopic_studio_annotation_add_async(const struct MiaoEngineHandle *handle,
                                                         uint64_t request_id,
                                                         const char *db_path,
                                                         const char *request_json,
                                                         MiaoFfiAsyncCallback callback,
                                                         void *user_data);

/**
 * 异步更新一条图像空间图钉批注。
 *
 * # Safety
 * `handle`、`db_path`、`request_json` 须有效。
 */
struct MiaoFfiResult miaopic_studio_annotation_update_async(const struct MiaoEngineHandle *handle,
                                                            uint64_t request_id,
                                                            const char *db_path,
                                                            const char *request_json,
                                                            MiaoFfiAsyncCallback callback,
                                                            void *user_data);

/**
 * 异步删除一条图像空间图钉批注。
 *
 * # Safety
 * `handle`、`db_path`、`annotation_id` 须有效。
 */
struct MiaoFfiResult miaopic_studio_annotation_delete_async(const struct MiaoEngineHandle *handle,
                                                            uint64_t request_id,
                                                            const char *db_path,
                                                            const char *annotation_id,
                                                            MiaoFfiAsyncCallback callback,
                                                            void *user_data);

/**
 * 异步执行批量转码、缩放与模板重命名导出。
 *
 * # Safety
 * `handle`、`db_path`、`request_json` 须有效。
 */
struct MiaoFfiResult miaopic_studio_batch_export_async(const struct MiaoEngineHandle *handle,
                                                       uint64_t request_id,
                                                       const char *db_path,
                                                       const char *request_json,
                                                       MiaoFfiAsyncCallback callback,
                                                       void *user_data);

/**
 * 同步采样原图指定归一化坐标 `(norm_x, norm_y)` 的精确像素色值（HEX / RGB / HSL）。
 *
 * # Safety
 * `source_path` 须为有效 NUL 结尾 UTF-8 C 字符串。
 */
struct MiaoFfiResult miaopic_studio_sample_pixel_sync(const char *source_path,
                                                      double norm_x,
                                                      double norm_y);

/**
 * 异步查询当前库同步状态及持久化同步配置。
 *
 * # Safety
 * `handle` 与 `db_path` 须有效。
 */
struct MiaoFfiResult miaopic_sync_status_async(const struct MiaoEngineHandle *handle,
                                               uint64_t request_id,
                                               const char *db_path,
                                               MiaoFfiAsyncCallback callback,
                                               void *user_data);

/**
 * 异步保存增量同步配置（可顺带为新建库初始化托管根目录以启用同步）。
 *
 * # Safety
 * `handle`、`db_path` 与 `request_json` 须有效。
 */
struct MiaoFfiResult miaopic_sync_configure_async(const struct MiaoEngineHandle *handle,
                                                  uint64_t request_id,
                                                  const char *db_path,
                                                  const char *request_json,
                                                  MiaoFfiAsyncCallback callback,
                                                  void *user_data);

/**
 * 异步为当前素材库确保存在托管根目录（`<lib_dir>/assets`）。
 *
 * # Safety
 * `handle` 与 `db_path` 须有效；`name_hint` 可为空。
 */
struct MiaoFfiResult miaopic_library_ensure_managed_async(const struct MiaoEngineHandle *handle,
                                                          uint64_t request_id,
                                                          const char *db_path,
                                                          const char *name_hint,
                                                          MiaoFfiAsyncCallback callback,
                                                          void *user_data);

/**
 * 异步执行一次完整的双向增量同步（OpLog Pull -> 字段级 LWW 合并 -> Push -> CAS 缩略图与原图同步）。
 *
 * # Safety
 * `handle`、`db_path`、`cache_root` 须有效；`request_json` 可为空。
 */
struct MiaoFfiResult miaopic_sync_now_async(const struct MiaoEngineHandle *handle,
                                            uint64_t request_id,
                                            const char *db_path,
                                            const char *cache_root,
                                            const char *request_json,
                                            MiaoFfiAsyncCallback callback,
                                            void *user_data);

/**
 * 瘦客户端按需下载单张原图并校验 BLAKE3 完整性。
 *
 * # Safety
 * `handle`、`db_path`、`asset_id` 须有效；`request_json` 可为空。
 */
struct MiaoFfiResult miaopic_sync_fetch_original_async(const struct MiaoEngineHandle *handle,
                                                       uint64_t request_id,
                                                       const char *db_path,
                                                       const char *asset_id,
                                                       const char *request_json,
                                                       MiaoFfiAsyncCallback callback,
                                                       void *user_data);

#ifdef __cplusplus
}  // extern "C"
#endif  // __cplusplus

#endif  /* MIAOPIC_FFI_H */
