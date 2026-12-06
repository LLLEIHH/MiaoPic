#pragma once

#include <QByteArray>
#include <QQuickItem>
#include <QRectF>
#include <QSize>
#include <QString>
#include <QtQml/qqmlregistration.h>

#include <atomic>
#include <cstdint>
#include <memory>

namespace miaopic {

struct HdrPixelBuffer;
class HdrRhiTexture;
class HdrViewportWindow;

/// Lightbox 线性 scRGB `RGBA16F` GPU 渲染图元（零主线程阻塞 + SDR/HDR 双路径 0ms 无缝切换 + 离开即释放显存）。
///
/// - 当宿主机当前屏幕为 SDR（或用户点击「模拟 SDR 预览」）时，在本图元的 Qt Quick Scene Graph 节点内
///   通过 `SGHdrImageMaterial` 执行实时曝光与 AgX / BT.2390 / ACES 色调映射；
/// - 当当前屏幕开启 Windows HDR 且 `nativeHdrEnabled == true` 时，自动将同一份已解码的 `RGBA16F` 缓冲
///   零拷贝送入独立无边框子窗口 `HdrViewportWindow`（`QRhiSwapChain::HDRExtendedSrgbLinear`）实现真 HDR 显示，
///   同时保持主画廊窗口 100% SDR，杜绝中性灰 QML UI 发灰。
class HdrImageItem : public QQuickItem {
    Q_OBJECT
    QML_ELEMENT

    Q_PROPERTY(QString sourcePath READ sourcePath WRITE setSourcePath NOTIFY sourceChanged)
    Q_PROPERTY(bool active READ active WRITE setActive NOTIFY activeChanged)
    Q_PROPERTY(int maxEdge READ maxEdge WRITE setMaxEdge NOTIFY sourceChanged)
    Q_PROPERTY(float exposureEv READ exposureEv WRITE setExposureEv NOTIFY renderParamsChanged)
    Q_PROPERTY(int toneMapMode READ toneMapMode WRITE setToneMapMode NOTIFY renderParamsChanged)
    Q_PROPERTY(float hdrHeadroom READ hdrHeadroom WRITE setHdrHeadroom NOTIFY renderParamsChanged)
    Q_PROPERTY(float sdrScale READ sdrScale WRITE setSdrScale NOTIFY renderParamsChanged)
    Q_PROPERTY(bool rawLinearDevelop READ rawLinearDevelop WRITE setRawLinearDevelop NOTIFY sourceChanged)

    Q_PROPERTY(bool nativeHdrEnabled READ nativeHdrEnabled WRITE setNativeHdrEnabled NOTIFY viewportStateChanged)
    Q_PROPERTY(int bgMode READ bgMode WRITE setBgMode NOTIFY renderParamsChanged)
    Q_PROPERTY(bool mirrorX READ mirrorX WRITE setMirrorX NOTIFY renderParamsChanged)
    Q_PROPERTY(bool mirrorY READ mirrorY WRITE setMirrorY NOTIFY renderParamsChanged)
    Q_PROPERTY(QRectF viewportStageRect READ viewportStageRect WRITE setViewportStageRect NOTIFY viewportStateChanged)
    Q_PROPERTY(QRectF imageTargetRect READ imageTargetRect WRITE setImageTargetRect NOTIFY viewportStateChanged)
    Q_PROPERTY(bool nativeHdrWindowActive READ nativeHdrWindowActive NOTIFY viewportStateChanged)

    Q_PROPERTY(QString status READ status NOTIFY loadStateChanged)
    Q_PROPERTY(QString hdrKind READ hdrKind NOTIFY loadStateChanged)
    Q_PROPERTY(QString profileLabel READ profileLabel NOTIFY loadStateChanged)
    Q_PROPERTY(float maxNits READ maxNits NOTIFY loadStateChanged)
    Q_PROPERTY(int bitDepth READ bitDepth NOTIFY loadStateChanged)
    Q_PROPERTY(bool isHdr READ isHdr NOTIFY loadStateChanged)
    Q_PROPERTY(int imageWidth READ imageWidth NOTIFY loadStateChanged)
    Q_PROPERTY(int imageHeight READ imageHeight NOTIFY loadStateChanged)
    Q_PROPERTY(QString errorMessage READ errorMessage NOTIFY loadStateChanged)

public:
    explicit HdrImageItem(QQuickItem* parent = nullptr);
    ~HdrImageItem() override;

    [[nodiscard]] QString sourcePath() const { return m_sourcePath; }
    void setSourcePath(const QString& path);

    [[nodiscard]] bool active() const noexcept { return m_active; }
    void setActive(bool active);

    [[nodiscard]] int maxEdge() const noexcept { return m_maxEdge; }
    void setMaxEdge(int maxEdge);

    [[nodiscard]] float exposureEv() const noexcept { return m_exposureEv; }
    void setExposureEv(float ev);

    [[nodiscard]] int toneMapMode() const noexcept { return m_toneMapMode; }
    void setToneMapMode(int mode);

    [[nodiscard]] float hdrHeadroom() const noexcept { return m_hdrHeadroom; }
    void setHdrHeadroom(float headroom);

    [[nodiscard]] float sdrScale() const noexcept { return m_sdrScale; }
    void setSdrScale(float scale);

    [[nodiscard]] bool rawLinearDevelop() const noexcept { return m_rawLinearDevelop; }
    void setRawLinearDevelop(bool linear);

    [[nodiscard]] bool nativeHdrEnabled() const noexcept { return m_nativeHdrEnabled; }
    void setNativeHdrEnabled(bool enabled);

    [[nodiscard]] int bgMode() const noexcept { return m_bgMode; }
    void setBgMode(int mode);

    [[nodiscard]] bool mirrorX() const noexcept { return m_mirrorX; }
    void setMirrorX(bool mirror);

    [[nodiscard]] bool mirrorY() const noexcept { return m_mirrorY; }
    void setMirrorY(bool mirror);

    [[nodiscard]] QRectF viewportStageRect() const noexcept { return m_viewportStageRect; }
    void setViewportStageRect(const QRectF& rect);

    [[nodiscard]] QRectF imageTargetRect() const noexcept { return m_imageTargetRect; }
    void setImageTargetRect(const QRectF& rect);

    [[nodiscard]] bool nativeHdrWindowActive() const noexcept { return m_nativeHdrWindowActive; }

    [[nodiscard]] QString status() const { return m_status; }
    [[nodiscard]] QString hdrKind() const { return m_hdrKind; }
    [[nodiscard]] QString profileLabel() const { return m_profileLabel; }
    [[nodiscard]] float maxNits() const noexcept { return m_maxNits; }
    [[nodiscard]] int bitDepth() const noexcept { return m_bitDepth; }
    [[nodiscard]] bool isHdr() const noexcept { return m_isHdr; }
    [[nodiscard]] int imageWidth() const noexcept { return m_imageSize.width(); }
    [[nodiscard]] int imageHeight() const noexcept { return m_imageSize.height(); }
    [[nodiscard]] QString errorMessage() const { return m_errorMessage; }

    /// 切换图片或重新打开 Lightbox 前立即清空旧缓冲并销毁原生 HDR 子视口，避免闪现旧图。
    Q_INVOKABLE void prepareForSwitch();

signals:
    void sourceChanged();
    void activeChanged();
    void renderParamsChanged();
    void viewportStateChanged();
    void loadStateChanged();

    void viewportWheelZoom(double stageX, double stageY, double angleDeltaY);
    void viewportPanDelta(double dx, double dy);
    void viewportDoubleClicked();
    void viewportHovered();

protected:
    QSGNode* updatePaintNode(QSGNode* oldNode, UpdatePaintNodeData* data) override;
    void releaseResources() override;
    void itemChange(ItemChange change, const ItemChangeData& value) override;

private:
    void scheduleDecode();
    void clearBuffers();
    void releaseSceneGraphTextureAsync();
    void syncNativeHdrViewport();
    void destroyNativeViewport(bool emitSignal = true);
    static int hdrKindToInt(const QString& kind);

    QString m_sourcePath;
    bool m_active = false;
    int m_maxEdge = 2560;
    float m_exposureEv = 0.0f;
    int m_toneMapMode = 0;
    float m_hdrHeadroom = 1.0f;
    float m_sdrScale = 2.5375f;
    bool m_rawLinearDevelop = false;

    bool m_nativeHdrEnabled = false;
    int m_bgMode = 0;
    bool m_mirrorX = false;
    bool m_mirrorY = false;
    QRectF m_viewportStageRect;
    QRectF m_imageTargetRect;
    bool m_nativeHdrWindowActive = false;
    std::unique_ptr<HdrViewportWindow> m_hdrViewport;
    std::weak_ptr<HdrRhiTexture> m_liveSgTexture;

    QString m_status = QStringLiteral("idle");
    QString m_hdrKind = QStringLiteral("none");
    QString m_profileLabel;
    float m_maxNits = 1000.0f;
    int m_bitDepth = 8;
    bool m_isHdr = false;
    QString m_errorMessage;

    uint64_t m_requestSeq = 0;
    uint64_t m_textureGeneration = 0;
    QString m_activeHdrFlightKey;
    std::shared_ptr<std::atomic_bool> m_activeHdrWaiterCancel;
    QSize m_imageSize;
    std::shared_ptr<const HdrPixelBuffer> m_rgba16fBytes;
};

}  // namespace miaopic
