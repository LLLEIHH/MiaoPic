#pragma once

#include <QByteArray>
#include <QImage>
#include <QMetaObject>
#include <QQuickItem>
#include <QRectF>
#include <QString>
#include <QUrl>
#include <QtQmlIntegration/qqmlintegration.h>

#include <atomic>
#include <cstdint>
#include <memory>
#include <mutex>

#include "video/VideoRuntimeLoader.h"

namespace miaopic {

class HdrViewportWindow;
struct Lut3DBuffer;
class ReusableVideoPlaneTexture;

/// 基于动态加载插件 `miaopic-video-ffmpeg`（`miaopic_video.dll` 纯 C ABI v2/v3 + FFmpeg 8.1 LGPL）的 Qt 6 RHI 视频渲染组件。
///
/// - 主程序零链接期依赖 FFmpeg；未安装视频引擎插件时自动进入 `status = "missing_engine"` 并由灯箱提示前往插件商店一键安装；
/// - SDR 采用 NV12（`R8` + `RG8`）、HDR/10-bit 采用 P010（`R16` + `RG16`）双平面原地 GPU 直渲，零 8-bit 截断；
/// - 在 HDR 显示器上可自动启用独立线性 scRGB `HdrViewportWindow` 子视口输出真 HDR 峰值亮度与广色域，弹出菜单或旋转时 0ms 无缝回落场景图；
/// - HDR 截帧默认编码 UltraHDR JPG（ISO 21496-1 Gain Map, quality=95）并直接入库记录血缘，同时支持 OpenEXR 16-bit 与 SDR PNG。
class VideoPlayerItem : public QQuickItem {
    Q_OBJECT
    QML_ELEMENT

    Q_PROPERTY(bool engineAvailable READ engineAvailable NOTIFY engineAvailableChanged)
    Q_PROPERTY(bool hdrEngineSupported READ hdrEngineSupported NOTIFY engineAvailableChanged)
    Q_PROPERTY(QString sourcePath READ sourcePath WRITE setSourcePath NOTIFY sourceChanged)
    Q_PROPERTY(bool active READ active WRITE setActive NOTIFY activeChanged)
    Q_PROPERTY(bool autoPlay READ autoPlay WRITE setAutoPlay NOTIFY playbackConfigChanged)
    Q_PROPERTY(bool grayscale READ grayscale WRITE setGrayscale NOTIFY renderParamsChanged)
    Q_PROPERTY(float exposureEv READ exposureEv WRITE setExposureEv NOTIFY renderParamsChanged)
    Q_PROPERTY(int toneMapMode READ toneMapMode WRITE setToneMapMode NOTIFY renderParamsChanged)
    Q_PROPERTY(float hdrHeadroom READ hdrHeadroom WRITE setHdrHeadroom NOTIFY renderParamsChanged)
    Q_PROPERTY(float sdrScale READ sdrScale WRITE setSdrScale NOTIFY renderParamsChanged)
    Q_PROPERTY(int bgMode READ bgMode WRITE setBgMode NOTIFY renderParamsChanged)
    Q_PROPERTY(bool mirrorX READ mirrorX WRITE setMirrorX NOTIFY renderParamsChanged)
    Q_PROPERTY(bool mirrorY READ mirrorY WRITE setMirrorY NOTIFY renderParamsChanged)
    Q_PROPERTY(bool nativeHdrEnabled READ nativeHdrEnabled WRITE setNativeHdrEnabled NOTIFY viewportStateChanged)
    Q_PROPERTY(QRectF viewportStageRect READ viewportStageRect WRITE setViewportStageRect NOTIFY viewportStateChanged)
    Q_PROPERTY(QRectF imageTargetRect READ imageTargetRect WRITE setImageTargetRect NOTIFY viewportStateChanged)
    Q_PROPERTY(bool nativeHdrWindowActive READ nativeHdrWindowActive NOTIFY viewportStateChanged)
    Q_PROPERTY(bool isHdrVideo READ isHdrVideo NOTIFY hdrStateChanged)
    Q_PROPERTY(QString hdrKind READ hdrKind NOTIFY hdrStateChanged)
    Q_PROPERTY(float maxNits READ maxNits NOTIFY hdrStateChanged)
    Q_PROPERTY(int bitDepth READ bitDepth NOTIFY hdrStateChanged)
    Q_PROPERTY(QString colorPrimariesLabel READ colorPrimariesLabel NOTIFY hdrStateChanged)
    Q_PROPERTY(bool playing READ playing NOTIFY stateChanged)
    Q_PROPERTY(bool scrubbing READ scrubbing NOTIFY stateChanged)
    Q_PROPERTY(bool eof READ eof NOTIFY stateChanged)
    Q_PROPERTY(bool muted READ muted WRITE setMuted NOTIFY audioChanged)
    Q_PROPERTY(double volume READ volume WRITE setVolume NOTIFY audioChanged)
    Q_PROPERTY(double speed READ speed WRITE setSpeed NOTIFY playbackConfigChanged)
    Q_PROPERTY(bool loop READ loop WRITE setLoop NOTIFY playbackConfigChanged)
    Q_PROPERTY(QString status READ status NOTIFY stateChanged)
    Q_PROPERTY(QString errorMessage READ errorMessage NOTIFY stateChanged)
    Q_PROPERTY(bool hasFrame READ hasFrame NOTIFY frameReadyChanged)
    Q_PROPERTY(bool hasAudio READ hasAudio NOTIFY stateChanged)
    Q_PROPERTY(qint64 positionMs READ positionMs NOTIFY positionChanged)
    Q_PROPERTY(qint64 durationMs READ durationMs NOTIFY stateChanged)
    Q_PROPERTY(qint64 currentFrame READ currentFrame NOTIFY positionChanged)
    Q_PROPERTY(qint64 frameCount READ frameCount NOTIFY stateChanged)
    Q_PROPERTY(double fps READ fps NOTIFY stateChanged)
    Q_PROPERTY(int naturalWidth READ naturalWidth NOTIFY stateChanged)
    Q_PROPERTY(int naturalHeight READ naturalHeight NOTIFY stateChanged)
    Q_PROPERTY(QString videoCodec READ videoCodec NOTIFY stateChanged)
    Q_PROPERTY(QString audioCodec READ audioCodec NOTIFY stateChanged)

public:
    explicit VideoPlayerItem(QQuickItem* parent = nullptr);
    ~VideoPlayerItem() override;

    [[nodiscard]] bool engineAvailable() const noexcept { return m_engineAvailable; }
    [[nodiscard]] bool hdrEngineSupported() const noexcept { return m_hdrEngineSupported; }

    [[nodiscard]] QString sourcePath() const { return m_sourcePath; }
    void setSourcePath(const QString& path);

    [[nodiscard]] bool active() const noexcept { return m_active; }
    void setActive(bool active);

    [[nodiscard]] bool autoPlay() const noexcept { return m_autoPlay; }
    void setAutoPlay(bool autoPlay);

    [[nodiscard]] bool grayscale() const noexcept { return m_grayscale; }
    void setGrayscale(bool grayscale);

    [[nodiscard]] float exposureEv() const noexcept { return m_exposureEv; }
    void setExposureEv(float ev);

    [[nodiscard]] int toneMapMode() const noexcept { return m_toneMapMode; }
    void setToneMapMode(int mode);

    [[nodiscard]] float hdrHeadroom() const noexcept { return m_hdrHeadroom; }
    void setHdrHeadroom(float headroom);

    [[nodiscard]] float sdrScale() const noexcept { return m_sdrScale; }
    void setSdrScale(float scale);

    [[nodiscard]] int bgMode() const noexcept { return m_bgMode; }
    void setBgMode(int bgMode);

    [[nodiscard]] bool mirrorX() const noexcept { return m_mirrorX; }
    void setMirrorX(bool mirrorX);

    [[nodiscard]] bool mirrorY() const noexcept { return m_mirrorY; }
    void setMirrorY(bool mirrorY);

    [[nodiscard]] bool nativeHdrEnabled() const noexcept { return m_nativeHdrEnabled; }
    void setNativeHdrEnabled(bool enabled);

    [[nodiscard]] QRectF viewportStageRect() const noexcept { return m_viewportStageRect; }
    void setViewportStageRect(const QRectF& r);

    [[nodiscard]] QRectF imageTargetRect() const noexcept { return m_imageTargetRect; }
    void setImageTargetRect(const QRectF& r);

    [[nodiscard]] bool nativeHdrWindowActive() const noexcept { return m_nativeHdrWindowActive; }
    [[nodiscard]] bool isHdrVideo() const noexcept { return m_isHdrVideo; }
    [[nodiscard]] QString hdrKind() const { return m_hdrKind; }
    [[nodiscard]] float maxNits() const noexcept { return m_maxNits; }
    [[nodiscard]] int bitDepth() const noexcept { return m_bitDepth; }
    [[nodiscard]] QString colorPrimariesLabel() const { return m_colorPrimariesLabel; }

    [[nodiscard]] bool playing() const noexcept { return m_playing; }
    [[nodiscard]] bool scrubbing() const noexcept { return m_scrubbing; }
    [[nodiscard]] bool eof() const noexcept { return m_eof; }

    [[nodiscard]] bool muted() const noexcept { return m_muted; }
    void setMuted(bool muted);

    [[nodiscard]] double volume() const noexcept { return m_volume; }
    void setVolume(double volume);

    [[nodiscard]] double speed() const noexcept { return m_speed; }
    void setSpeed(double speed);

    [[nodiscard]] bool loop() const noexcept { return m_loop; }
    void setLoop(bool loop);

    [[nodiscard]] QString status() const { return m_status; }
    [[nodiscard]] QString errorMessage() const { return m_errorMessage; }
    [[nodiscard]] bool hasFrame() const noexcept { return m_hasFrame; }
    [[nodiscard]] bool hasAudio() const noexcept { return m_hasAudio; }
    [[nodiscard]] qint64 positionMs() const noexcept { return m_positionMs; }
    [[nodiscard]] qint64 durationMs() const noexcept { return m_durationMs; }
    [[nodiscard]] qint64 currentFrame() const noexcept { return m_currentFrame; }
    [[nodiscard]] qint64 frameCount() const noexcept { return m_frameCount; }
    [[nodiscard]] double fps() const noexcept { return m_fps; }
    [[nodiscard]] int naturalWidth() const noexcept { return m_naturalWidth; }
    [[nodiscard]] int naturalHeight() const noexcept { return m_naturalHeight; }
    [[nodiscard]] QString videoCodec() const { return m_videoCodec; }
    [[nodiscard]] QString audioCodec() const { return m_audioCodec; }

    Q_INVOKABLE void play();
    Q_INVOKABLE void pause();
    Q_INVOKABLE void togglePlay();
    Q_INVOKABLE void toggleMute();
    Q_INVOKABLE void stepSpeed(int delta);

    Q_INVOKABLE void beginScrub();
    Q_INVOKABLE void scrubToMs(qint64 ms);
    Q_INVOKABLE void endScrub(qint64 ms);
    Q_INVOKABLE void seekMs(qint64 ms);
    Q_INVOKABLE void seekRelativeMs(qint64 deltaMs);

    Q_INVOKABLE void stepForward();
    Q_INVOKABLE void stepBackward();
    Q_INVOKABLE void prepareForSwitch();

    /// 生成推荐的截帧文件名：`{视频名}_frame_{HH-MM-SS-mmm}.{jpg|exr|png}`（HDR 视频默认 UltraHDR JPG）
    Q_INVOKABLE QString suggestedFrameFileName(const QString& videoFileName,
                                               const QString& format = QStringLiteral("auto")) const;

    /// 生成完整的合法本地保存 URL（自动清理非法文件名字符并锚定桌面/上次目录，避免无盘符 URL 指向 C:\ 根目录）。
    Q_INVOKABLE QUrl suggestedFrameSaveUrl(const QString& videoFileName,
                                           const QUrl& preferredFolderUrl = QUrl(),
                                           const QString& format = QStringLiteral("auto")) const;

    /// Windows 下直接调用原生 IFileSaveDialog（严格分离 SetFolder + SetFileName 并启用 FOS_NOTESTFILECREATE）；
    /// HDR 视频默认提供 UltraHDR JPG (*.jpg) / OpenEXR 16-bit (*.exr) / SDR PNG (*.png) 三档格式；
    /// 返回 true 表示已由平台原生保存流程接管，false 表示由 QML FileDialog 兜底。
    Q_INVOKABLE bool promptAndSaveCurrentFrame(const QString& videoFileName,
                                               bool mirrorX = false, bool mirrorY = false,
                                               int userRotationDeg = 0,
                                               const QString& format = QStringLiteral("auto"));

    /// 截取当前帧并直接入库至指定文件夹（HDR 视频默认编码 UltraHDR JPG quality=95，并记录 `asset_lineage(relation_type = "video_frame")` 血缘）。
    Q_INVOKABLE void captureToLibrary(const QString& sourceAssetId, const QString& videoFileName,
                                      const QString& targetFolderId = QString(),
                                      bool mirrorX = false, bool mirrorY = false,
                                      int userRotationDeg = 0,
                                      const QString& format = QStringLiteral("auto"));

    /// 复制当前全分辨率帧（SDR 位图）到系统剪贴板。
    Q_INVOKABLE void copyCurrentFrameToClipboard(bool mirrorX = false, bool mirrorY = false,
                                                 int userRotationDeg = 0);

    /// 将当前全分辨率帧另存为文件（支持 UltraHDR JPG / OpenEXR / SDR PNG）。
    Q_INVOKABLE void saveCurrentFrameToFile(const QUrl& fileUrl, bool mirrorX = false,
                                            bool mirrorY = false, int userRotationDeg = 0,
                                            const QString& format = QStringLiteral("auto"));

    /// 同步获取当前全分辨率帧（供 C++ 单元测试或高级管线使用）。
    [[nodiscard]] QImage grabCurrentFrameImage(bool mirrorX = false, bool mirrorY = false,
                                               int userRotationDeg = 0) const;

    /// 同步获取当前帧编码后的字节流（`"auto"` / `"ultrahdr"` / `"exr"` / `"png"`，供 C++ 回归测试使用）。
    [[nodiscard]] QByteArray grabEncodedFrameBytes(const QString& format = QStringLiteral("auto"),
                                                   bool mirrorX = false, bool mirrorY = false,
                                                   int userRotationDeg = 0) const;

signals:
    void engineAvailableChanged();
    void sourceChanged();
    void activeChanged();
    void playbackConfigChanged();
    void renderParamsChanged();
    void hdrStateChanged();
    void viewportStateChanged();
    void audioChanged();
    void stateChanged();
    void positionChanged();
    void frameReadyChanged();
    void captureCompleted(bool ok, const QString& message);
    void viewportWheelZoom(double stageX, double stageY, double angleDeltaY);
    void viewportPanDelta(double dx, double dy);
    void viewportDoubleClicked();
    void viewportHovered();

protected:
    void itemChange(ItemChange change, const ItemChangeData& value) override;
    QSGNode* updatePaintNode(QSGNode* oldNode, UpdatePaintNodeData* data) override;
    void releaseResources() override;

private:
    struct CallbackContext {
        VideoPlayerItem* item = nullptr;
        std::atomic_bool alive{true};
    };

    static void onCFrameReady(const MiaoVideoFrameView* frame, void* userData) noexcept;
    static void onCStateChanged(const MiaoVideoStateSnapshot* state, void* userData) noexcept;
    static void onCError(const char* errorUtf8, void* userData) noexcept;

    bool ensureEngine();
    void detachPlayerHandle();
    void onRuntimeAboutToUnload();
    void onRuntimeAvailabilityChanged();
    void reopenIfReady();
    void bindWindowVisibility(QQuickWindow* win);
    [[nodiscard]] bool isWindowActivelyShown() const noexcept;
    void handleEngineFrame(std::shared_ptr<const VideoFrameBuffer> frame);
    void handleEngineState(const MiaoVideoStateSnapshot& snap);
    void updateHdrMetadataFromRuntime(const std::shared_ptr<const VideoFrameBuffer>& frame);
    void resetHdrMetadata();
    void refreshCanvasLut();
    void syncNativeHdrViewport();
    void destroyNativeViewport(bool emitSignal = true);
    void releaseSceneGraphTexturesAsync();
    [[nodiscard]] QString resolveEffectiveCaptureFormat(
        const std::shared_ptr<const VideoFrameBuffer>& frame,
        const QString& requestedFormat) const;

    bool m_engineAvailable = false;
    bool m_hdrEngineSupported = false;
    QString m_sourcePath;
    bool m_active = false;
    bool m_autoPlay = true;
    bool m_grayscale = false;
    float m_exposureEv = 0.0f;
    int m_toneMapMode = 0;
    float m_hdrHeadroom = 1.0f;
    float m_sdrScale = 2.5375f;
    int m_bgMode = 0;
    bool m_mirrorX = false;
    bool m_mirrorY = false;
    bool m_nativeHdrEnabled = false;
    QRectF m_viewportStageRect;
    QRectF m_imageTargetRect;
    bool m_nativeHdrWindowActive = false;

    bool m_isHdrVideo = false;
    QString m_hdrKind = QStringLiteral("none");
    float m_maxNits = 1000.0f;
    int m_bitDepth = 8;
    QString m_colorPrimariesLabel = QStringLiteral("BT.709");
    bool m_hdrMetaSyncedForOpen = false;

    bool m_playing = false;
    bool m_scrubbing = false;
    bool m_eof = false;
    bool m_muted = false;
    double m_volume = 1.0;
    double m_speed = 1.0;
    bool m_loop = true;

    QString m_status = QStringLiteral("idle");
    QString m_errorMessage;
    bool m_hasFrame = false;
    bool m_hasAudio = false;
    qint64 m_positionMs = 0;
    qint64 m_durationMs = 0;
    qint64 m_currentFrame = 0;
    qint64 m_frameCount = 0;
    double m_fps = 30.0;
    int m_naturalWidth = 0;
    int m_naturalHeight = 0;
    QString m_videoCodec;
    QString m_audioCodec;
    bool m_wasPlayingBeforeWindowHide = false;

    std::shared_ptr<LoadedVideoRuntime> m_runtime;
    MiaoVideoPlayer* m_player = nullptr;
    std::unique_ptr<CallbackContext> m_cbCtx;

    std::unique_ptr<HdrViewportWindow> m_hdrViewport;
    std::shared_ptr<const Lut3DBuffer> m_hdrLutBuffer;
    uint64_t m_lutGeneration = 0;
    bool m_hdrLutActive = false;
    bool m_lutDirty = true;

    mutable std::mutex m_frameMu;
    std::shared_ptr<const VideoFrameBuffer> m_latestFrame;
    uint64_t m_frameGen = 0;

    QMetaObject::Connection m_winVisibleConn;
    QMetaObject::Connection m_winVisibilityConn;
    std::weak_ptr<ReusableVideoPlaneTexture> m_liveTexY;
    std::weak_ptr<ReusableVideoPlaneTexture> m_liveTexUV;
    std::weak_ptr<ReusableVideoPlaneTexture> m_liveTexRgba;
};

}  // namespace miaopic
