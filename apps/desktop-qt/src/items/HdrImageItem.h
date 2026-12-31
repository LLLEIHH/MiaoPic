#pragma once

#include <QQuickItem>
#include <QRectF>
#include <QSize>
#include <QString>
#include <QtQml/qqmlregistration.h>

#include <algorithm>
#include <atomic>
#include <cstdint>
#include <memory>

#include "rendering/HdrUniformMath.h"

namespace miaopic {

struct HdrPixelBuffer;
struct HdrPreviewEntry;
struct Lut3DBuffer;
struct Rgba8Buffer;
class HdrRhiTexture;
class Lut3DRhiTexture;
class HdrViewportWindow;

/// Lightbox 线性 scRGB `RGBA16F` GPU 渲染图元（SDR Scene Graph 与原生 scRGB HDR 子视口 0ms 瞬切）。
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
    Q_PROPERTY(bool grayscale READ grayscale WRITE setGrayscale NOTIFY renderParamsChanged)
    Q_PROPERTY(QRectF viewportStageRect READ viewportStageRect WRITE setViewportStageRect NOTIFY viewportStateChanged)
    Q_PROPERTY(QRectF imageTargetRect READ imageTargetRect WRITE setImageTargetRect NOTIFY viewportStateChanged)
    Q_PROPERTY(bool nativeHdrWindowActive READ nativeHdrWindowActive NOTIFY viewportStateChanged)

    Q_PROPERTY(QString status READ status NOTIFY loadStateChanged)
    Q_PROPERTY(QString hdrKind READ hdrKind NOTIFY loadStateChanged)
    Q_PROPERTY(QString profileLabel READ profileLabel NOTIFY loadStateChanged)
    Q_PROPERTY(float maxNits READ maxNits NOTIFY loadStateChanged)
    Q_PROPERTY(int bitDepth READ bitDepth NOTIFY loadStateChanged)
    Q_PROPERTY(bool isHdr READ isHdr NOTIFY loadStateChanged)
    Q_PROPERTY(QSize decodedSize READ decodedSize NOTIFY loadStateChanged)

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
    void setExposureEv(float ev) { setFloatRenderParam(m_exposureEv, ev, -4.0f, 4.0f); }
    [[nodiscard]] int toneMapMode() const noexcept { return m_toneMapMode; }
    void setToneMapMode(int mode) { setRenderParam(m_toneMapMode, std::clamp(mode, 0, 4)); }
    [[nodiscard]] float hdrHeadroom() const noexcept { return m_hdrHeadroom; }
    void setHdrHeadroom(float h) { setFloatRenderParam(m_hdrHeadroom, h, 1.0f, 16.0f); }
    [[nodiscard]] float sdrScale() const noexcept { return m_sdrScale; }
    void setSdrScale(float s) { setFloatRenderParam(m_sdrScale, s, 1.0f, 8.0f); }
    [[nodiscard]] bool rawLinearDevelop() const noexcept { return m_rawLinearDevelop; }
    void setRawLinearDevelop(bool linear) { setSourceParam(m_rawLinearDevelop, linear); }

    [[nodiscard]] bool nativeHdrEnabled() const noexcept { return m_nativeHdrEnabled; }
    void setNativeHdrEnabled(bool on) { setViewportParam(m_nativeHdrEnabled, on, true); }
    [[nodiscard]] int bgMode() const noexcept { return m_bgMode; }
    void setBgMode(int mode) { setRenderParam(m_bgMode, std::clamp(mode, 0, 3)); }
    [[nodiscard]] bool mirrorX() const noexcept { return m_mirrorX; }
    void setMirrorX(bool m) { setRenderParam(m_mirrorX, m); }
    [[nodiscard]] bool mirrorY() const noexcept { return m_mirrorY; }
    void setMirrorY(bool m) { setRenderParam(m_mirrorY, m); }
    [[nodiscard]] bool grayscale() const noexcept { return m_grayscale; }
    void setGrayscale(bool g) { setRenderParam(m_grayscale, g); }
    [[nodiscard]] QRectF viewportStageRect() const noexcept { return m_viewportStageRect; }
    void setViewportStageRect(const QRectF& r) { setViewportParam(m_viewportStageRect, r, false); }
    [[nodiscard]] QRectF imageTargetRect() const noexcept { return m_imageTargetRect; }
    void setImageTargetRect(const QRectF& r) { setViewportParam(m_imageTargetRect, r, false); }
    [[nodiscard]] bool nativeHdrWindowActive() const noexcept { return m_nativeHdrWindowActive; }

    [[nodiscard]] QString status() const { return m_status; }
    [[nodiscard]] QString hdrKind() const { return m_hdrKind; }
    [[nodiscard]] QString profileLabel() const { return m_profileLabel; }
    [[nodiscard]] float maxNits() const noexcept { return m_maxNits; }
    [[nodiscard]] int bitDepth() const noexcept { return m_bitDepth; }
    [[nodiscard]] bool isHdr() const noexcept { return m_isHdr; }
    [[nodiscard]] QSize decodedSize() const noexcept { return m_imageSize; }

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
    template <typename T>
    void setRenderParam(T& field, T value) {
        if (field == value) return;
        field = value;
        emit renderParamsChanged();
        syncNativeHdrViewport();
        update();
    }
    void setFloatRenderParam(float& field, float value, float lo, float hi);

    template <typename T>
    void setViewportParam(T& field, const T& value, bool triggerUpdate) {
        if (field == value) return;
        field = value;
        emit viewportStateChanged();
        syncNativeHdrViewport();
        if (triggerUpdate) update();
    }

    template <typename T>
    void setSourceParam(T& field, T value) {
        if (field == value) return;
        field = value;
        emit sourceChanged();
        if (m_active) scheduleDecode();
    }

    [[nodiscard]] bool hasValidCurrentPixels() const noexcept;
    void cancelActiveHdrWaiter();
    void applyReadyEntry(HdrPreviewEntry entry);
    void scheduleDecode(bool keepExistingWhileLoading = false);
    void refreshCanvasLut();
    void clearBuffers(bool releaseViewportGpu = true);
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
    bool m_grayscale = false;
    QRectF m_viewportStageRect;
    QRectF m_imageTargetRect;
    bool m_nativeHdrWindowActive = false;
    std::unique_ptr<HdrViewportWindow> m_hdrViewport;
    std::weak_ptr<HdrRhiTexture> m_liveSgTexture;
    std::weak_ptr<HdrRhiTexture> m_liveSgGainMapTexture;
    std::weak_ptr<Lut3DRhiTexture> m_liveSgLutTexture;

    QString m_status = QStringLiteral("idle");
    QString m_hdrKind = QStringLiteral("none");
    QString m_profileLabel;
    float m_maxNits = 1000.0f;
    int m_bitDepth = 8;
    bool m_isHdr = false;
    int m_colorSpace = 0;  // 0 = ScRgb, 1 = LinearDisplayP3

    uint64_t m_requestSeq = 0;
    uint64_t m_textureGeneration = 0;
    uint64_t m_lutGeneration = 0;
    bool m_lutDirty = true;
    bool m_sdrLutActive = false;
    bool m_hdrLutActive = false;
    std::shared_ptr<const Lut3DBuffer> m_sdrLutBuffer;
    std::shared_ptr<const Lut3DBuffer> m_hdrLutBuffer;
    QString m_activeHdrFlightKey;
    std::shared_ptr<std::atomic_bool> m_activeHdrWaiterCancel;
    QSize m_imageSize;
    std::shared_ptr<const HdrPixelBuffer> m_rgba16fBytes;
    bool m_isGainMapDual = false;
    std::shared_ptr<const Rgba8Buffer> m_baseRgba8Bytes;
    QSize m_gainMapSize;
    std::shared_ptr<const Rgba8Buffer> m_gainMapRgba8Bytes;
    GainMapShaderParams m_gainMapParams;
};

}  // namespace miaopic
