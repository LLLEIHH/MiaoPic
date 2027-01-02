#pragma once

#ifndef MIAOPIC_VIDEO_DYNAMIC_LOAD
#define MIAOPIC_VIDEO_DYNAMIC_LOAD 1
#endif

#include <QImage>
#include <QObject>
#include <QString>

#include <cstdint>
#include <memory>
#include <mutex>
#include <vector>

#include "video/MiaopicVideoAbi.h"

namespace miaopic {

inline constexpr const char* kVideoEnginePluginId = "miaopic-video-ffmpeg";

/// 宿主侧自持像素缓冲的视频帧快照（彻底隔离 DLL 堆边界，可供 GPU RHI 上传与异步截帧复用）。
struct VideoFrameBuffer {
    uint8_t format = MIAOPIC_VIDEO_FMT_NV12;
    uint32_t width = 0;
    uint32_t height = 0;
    int displayRotationDeg = 0;
    uint8_t colorMatrix = MIAOPIC_VIDEO_MATRIX_BT709;
    bool colorFullRange = false;
    uint8_t hdrTransfer = 0;
    uint8_t colorPrimaries = 0;
    int64_t ptsMs = 0;
    int64_t durationMs = 33;
    int64_t frameIndex = 0;
    std::vector<uint8_t> plane0;
    uint32_t stride0 = 0;
    std::vector<uint8_t> plane1;
    uint32_t stride1 = 0;

    [[nodiscard]] uint32_t displayWidth() const noexcept {
        return (displayRotationDeg == 90 || displayRotationDeg == 270) ? height : width;
    }
    [[nodiscard]] uint32_t displayHeight() const noexcept {
        return (displayRotationDeg == 90 || displayRotationDeg == 270) ? width : height;
    }
    [[nodiscard]] MiaoVideoFrameView toView() const noexcept {
        MiaoVideoFrameView v{};
        v.format = format;
        v.color_matrix = colorMatrix;
        v.color_full_range = colorFullRange ? 1u : 0u;
        v.hdr_transfer = hdrTransfer;
        v.color_primaries = colorPrimaries;
        v.width = width;
        v.height = height;
        v.display_rotation_deg = displayRotationDeg;
        v.pts_ms = ptsMs;
        v.duration_ms = durationMs;
        v.frame_index = frameIndex;
        v.plane0 = plane0.empty() ? nullptr : plane0.data();
        v.plane0_size = plane0.size();
        v.stride0 = stride0;
        v.plane1 = plane1.empty() ? nullptr : plane1.data();
        v.plane1_size = plane1.size();
        v.stride1 = stride1;
        return v;
    }
};

struct MiaoVideoRuntimeApi {
    uint32_t (*abi_version)(void) = nullptr;
    int32_t (*probe)(const char*, MiaoVideoProbeInfo*) = nullptr;
    int32_t (*extract_frame_rgba)(const char*, int64_t, uint32_t, MiaoVideoProbeInfo*, uint8_t**,
                                  uint32_t*, uint32_t*, size_t*) = nullptr;
    void (*free_buffer)(uint8_t*) = nullptr;

    MiaoVideoPlayer* (*player_create)(MiaoVideoFrameCallback, MiaoVideoStateCallback,
                                      MiaoVideoErrorCallback, void*) = nullptr;
    void (*player_destroy)(MiaoVideoPlayer*) = nullptr;
    void (*player_open)(MiaoVideoPlayer*, const char*, uint8_t) = nullptr;
    void (*player_close)(MiaoVideoPlayer*) = nullptr;
    void (*player_play)(MiaoVideoPlayer*) = nullptr;
    void (*player_pause)(MiaoVideoPlayer*) = nullptr;
    void (*player_toggle_play)(MiaoVideoPlayer*) = nullptr;
    void (*player_set_speed)(MiaoVideoPlayer*, double) = nullptr;
    void (*player_set_volume)(MiaoVideoPlayer*, double) = nullptr;
    void (*player_set_muted)(MiaoVideoPlayer*, uint8_t) = nullptr;
    void (*player_set_loop)(MiaoVideoPlayer*, uint8_t) = nullptr;
    void (*player_begin_scrub)(MiaoVideoPlayer*) = nullptr;
    void (*player_scrub_to_ms)(MiaoVideoPlayer*, int64_t) = nullptr;
    void (*player_end_scrub)(MiaoVideoPlayer*, int64_t) = nullptr;
    void (*player_seek_accurate_ms)(MiaoVideoPlayer*, int64_t) = nullptr;
    void (*player_step_forward)(MiaoVideoPlayer*) = nullptr;
    void (*player_step_backward)(MiaoVideoPlayer*) = nullptr;
    int32_t (*convert_frame_to_rgba8)(const MiaoVideoFrameView*, uint8_t, uint8_t, int32_t,
                                      uint8_t**, uint32_t*, uint32_t*, size_t*) = nullptr;

    /* ABI v3 可选符号（兼容 ABI v2 插件时保持 nullptr） */
    int32_t (*player_get_hdr_metadata)(MiaoVideoPlayer*, MiaoVideoHdrMetadata*) = nullptr;
    int32_t (*convert_frame_to_rgba16f)(const MiaoVideoFrameView*, uint8_t, uint8_t, int32_t,
                                        uint16_t**, uint32_t*, uint32_t*, size_t*,
                                        float*) = nullptr;
};

struct LoadedVideoRuntime {
    void* nativeHandle = nullptr;
    QString libraryPath;
    uint32_t abiVersion = 0;
    MiaoVideoRuntimeApi api{};

    LoadedVideoRuntime() = default;
    ~LoadedVideoRuntime();
    LoadedVideoRuntime(const LoadedVideoRuntime&) = delete;
    LoadedVideoRuntime& operator=(const LoadedVideoRuntime&) = delete;
};

/// `miaopic_video.dll`（纯 C ABI v2）按需动态加载与热插拔协调器。
///
/// - 主程序零链接期依赖 `miaopic_video.dll` 与 FFmpeg，未安装视频引擎插件时仍可正常启动；
/// - 优先从已启用插件目录 `<userPluginsDir>/miaopic-video-ffmpeg/` 加载（Windows 启用 DLL 同目录依赖搜索）；
/// - 支持运行期安装后即时热加载，以及卸载/更新前同步释放所有播放器与 Rust 侧句柄避免文件锁冲突。
class VideoRuntimeLoader final : public QObject {
    Q_OBJECT

public:
    static VideoRuntimeLoader& instance();

    [[nodiscard]] bool isAvailable();
    [[nodiscard]] QString loadedLibraryPath() const;
    [[nodiscard]] uint32_t runtimeAbiVersion() const;
    [[nodiscard]] bool hdrVideoSupported() const;
    [[nodiscard]] std::shared_ptr<LoadedVideoRuntime> acquireRuntime();

    /// 根据插件发现结果同步 C++ 与 Rust 两侧视频运行时的目录与启用态。
    bool configureFromPluginDir(const QString& pluginDir, bool enabled);

    /// 立即通知所有活跃播放器释放句柄并同步卸载 C++ 与 Rust 两侧动态库（供卸载/升级插件前调用）。
    void unload();

    /// 是否允许回退搜索可执行目录/开发目录（默认 true；单测可关闭以模拟洁净无插件环境）。
    void setAllowFallbackSearch(bool allow);

    /// 便捷静态能力（供单测与工具直接复用动态加载后的 ABI）。
    bool probeVideo(const QString& filePath, MiaoVideoProbeInfo* outInfo);
    bool extractFrameRgba(const QString& filePath, int64_t targetMs, uint32_t maxEdge,
                          MiaoVideoProbeInfo* outInfo, QImage& outImage);
    static bool convertFrameToRgba8(const std::shared_ptr<LoadedVideoRuntime>& runtime,
                                    const VideoFrameBuffer& frame, bool mirrorX, bool mirrorY,
                                    int userRotationDeg, QImage& outImage);
    static bool getPlayerHdrMetadata(const std::shared_ptr<LoadedVideoRuntime>& runtime,
                                     MiaoVideoPlayer* player, MiaoVideoHdrMetadata* outHdr);
    static bool convertFrameToRgba16f(const std::shared_ptr<LoadedVideoRuntime>& runtime,
                                      const VideoFrameBuffer& frame, bool mirrorX, bool mirrorY,
                                      int userRotationDeg, std::vector<uint16_t>& outRgba16f,
                                      uint32_t& outW, uint32_t& outH, float& outPeakNits);

signals:
    void aboutToUnload();
    void availabilityChanged();

private:
    explicit VideoRuntimeLoader(QObject* parent = nullptr);
    ~VideoRuntimeLoader() override;

    [[nodiscard]] QStringList candidateLibraryPathsLocked() const;
    [[nodiscard]] std::shared_ptr<LoadedVideoRuntime> tryLoadLocked() const;
    void syncRustRuntime(const QString& pluginDir, bool enabled) const;

    mutable std::recursive_mutex m_mu;
    std::shared_ptr<LoadedVideoRuntime> m_runtime;
    QString m_configuredPluginDir;
    bool m_explicitlyDisabled = false;
    bool m_allowFallbackSearch = true;
    bool m_attemptedLazy = false;
};

}  // namespace miaopic
