#include "items/VideoPlayerItem.h"

#include <QClipboard>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QGuiApplication>
#include <QMetaObject>
#include <QPoint>
#include <QPointer>
#include <QQuickWindow>
#include <QSaveFile>
#include <QSGSimpleTextureNode>
#include <QSGTexture>
#include <QStandardPaths>
#include <rhi/qrhi.h>

#ifdef Q_OS_WIN
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#include <objbase.h>
#include <shobjidl.h>
#endif

#include <algorithm>
#include <array>
#include <cmath>
#include <cstring>
#include <vector>

#include "controllers/AppShellController.h"
#include "controllers/ColorController.h"
#include "controllers/ControllerCommon.h"
#include "controllers/ImportController.h"
#include "controllers/TransferController.h"
#include "miaopic_ffi.h"
#include "platform/HdrDisplayMonitor.h"
#include "providers/MediaRegistry.h"
#include "rendering/HdrViewportWindow.h"
#include "rendering/SGGrayscaleTextureMaterial.h"
#include "rendering/SGVideoNv12Material.h"

namespace miaopic {

namespace {

qint64 nextVideoTexKey() noexcept {
    static std::atomic<qint64> s_key{1};
    return s_key.fetch_add(1, std::memory_order_relaxed);
}

constexpr std::array<double, 8> kSpeedPresets = {0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0};

QRectF fitAspectRect(const QRectF& box, const QSize& imgSize) {
    if (imgSize.width() <= 0 || imgSize.height() <= 0 || box.width() <= 0.0 || box.height() <= 0.0) {
        return box;
    }
    const double imgAspect =
        static_cast<double>(imgSize.width()) / static_cast<double>(imgSize.height());
    const double boxAspect = box.width() / box.height();
    const double drawW = (boxAspect > imgAspect) ? (box.height() * imgAspect) : box.width();
    const double drawH = (boxAspect > imgAspect) ? box.height() : (box.width() / imgAspect);
    return {box.x() + (box.width() - drawW) * 0.5, box.y() + (box.height() - drawH) * 0.5, drawW,
            drawH};
}

QString hdrTransferToKind(uint8_t transfer) {
    if (transfer == 1) return QStringLiteral("pq");
    if (transfer == 2) return QStringLiteral("hlg");
    return QStringLiteral("none");
}

int hdrKindToInt(const QString& kind) noexcept {
    if (kind == QStringLiteral("pq")) return 2;
    if (kind == QStringLiteral("hlg")) return 3;
    return 0;
}

QString primariesToLabel(uint8_t primaries) {
    if (primaries == 1) return QStringLiteral("BT.2020");
    if (primaries == 2) return QStringLiteral("Display P3");
    return QStringLiteral("BT.709");
}

QString captureFormatDisplayLabel(const QString& fmt) {
    if (fmt == QStringLiteral("ultrahdr")) return QStringLiteral("UltraHDR JPG");
    if (fmt == QStringLiteral("exr")) return QStringLiteral("OpenEXR HDR");
    return QStringLiteral("PNG");
}

QString captureFormatExtension(const QString& fmt) {
    if (fmt == QStringLiteral("ultrahdr")) return QStringLiteral("jpg");
    if (fmt == QStringLiteral("exr")) return QStringLiteral("exr");
    return QStringLiteral("png");
}

QString inferFormatFromPath(const QString& localPath, const QString& fallbackFmt) {
    const QString ext = QFileInfo(localPath).suffix().toLower();
    if (ext == QStringLiteral("exr")) return QStringLiteral("exr");
    if (ext == QStringLiteral("jpg") || ext == QStringLiteral("jpeg")) {
        return QStringLiteral("ultrahdr");
    }
    if (ext == QStringLiteral("png")) return QStringLiteral("png");
    return fallbackFmt;
}

QByteArray encodeFrameBytesOnWorker(const std::shared_ptr<LoadedVideoRuntime>& rt,
                                    const VideoFrameBuffer& frame, bool mirrorX, bool mirrorY,
                                    int userRotationDeg, const QString& resolvedFormat,
                                    float maxNits, float exposureEv, int toneMapMode) {
    if (!rt) return {};
    const bool useHdrPipeline =
        (resolvedFormat == QStringLiteral("ultrahdr") || resolvedFormat == QStringLiteral("exr") ||
         (resolvedFormat == QStringLiteral("png") && frame.hdrTransfer != 0)) &&
        rt->api.convert_frame_to_rgba16f != nullptr;

    if (useHdrPipeline) {
        std::vector<uint16_t> rgba16f;
        uint32_t outW = 0;
        uint32_t outH = 0;
        float peakNits = 0.0f;
        if (VideoRuntimeLoader::convertFrameToRgba16f(rt, frame, mirrorX, mirrorY, userRotationDeg,
                                                      rgba16f, outW, outH, peakNits) &&
            !rgba16f.empty() && outW > 0 && outH > 0) {
            const float effMaxNits = std::clamp(std::max(maxNits, peakNits), 250.0f, 10000.0f);
            const QByteArray fmtUtf8 = resolvedFormat.toUtf8();
            MiaoFfiBytesResult encoded = miaopic_media_encode_hdr_frame(
                rgba16f.data(), static_cast<uintptr_t>(rgba16f.size()), outW, outH, effMaxNits,
                fmtUtf8.constData(), /*quality=*/95u, exposureEv, toneMapMode);
            QByteArray out;
            if (encoded.status.code == MiaoFfiErrorCode_Ok && encoded.data_ptr != nullptr &&
                encoded.data_len > 0) {
                out = QByteArray(reinterpret_cast<const char*>(encoded.data_ptr),
                                 static_cast<qsizetype>(encoded.data_len));
            }
            miaopic_ffi_bytes_result_free(encoded);
            if (!out.isEmpty()) return out;
        }
        if (resolvedFormat == QStringLiteral("ultrahdr") ||
            resolvedFormat == QStringLiteral("exr")) {
            return {};
        }
    }

    QImage img;
    if (!VideoRuntimeLoader::convertFrameToRgba8(rt, frame, mirrorX, mirrorY, userRotationDeg,
                                                 img) ||
        img.isNull()) {
        return {};
    }
    return encodeQImageToPngBytes(img);
}

bool writeBytesToLocalFile(const QString& localPath, const QByteArray& bytes, QString& errOut) {
    if (localPath.isEmpty() || bytes.isEmpty()) {
        errOut = QStringLiteral("编码数据为空");
        return false;
    }
    QSaveFile sf(localPath);
    if (sf.open(QIODevice::WriteOnly)) {
        if (sf.write(bytes) == bytes.size() && sf.commit()) {
            return true;
        }
        errOut = sf.errorString();
        sf.cancelWriting();
    } else {
        errOut = sf.errorString();
    }
    // 兜底直接覆写目标文件，兼容禁止临时文件重命名的受控目录
    QFile f(localPath);
    if (f.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
        const qint64 written = f.write(bytes);
        f.close();
        if (written == bytes.size()) {
            errOut.clear();
            return true;
        }
        errOut = f.errorString();
    } else if (errOut.isEmpty()) {
        errOut = f.errorString();
    }
    return false;
}

QString formatMsFileStamp(qint64 ms) {
    const qint64 clamped = std::max<qint64>(0, ms);
    const qint64 totalSec = clamped / 1000;
    const qint64 hrs = totalSec / 3600;
    const qint64 mins = (totalSec % 3600) / 60;
    const qint64 secs = totalSec % 60;
    const qint64 remMs = clamped % 1000;
    return QStringLiteral("%1-%2-%3-%4")
        .arg(hrs, 2, 10, QLatin1Char('0'))
        .arg(mins, 2, 10, QLatin1Char('0'))
        .arg(secs, 2, 10, QLatin1Char('0'))
        .arg(remMs, 3, 10, QLatin1Char('0'));
}

}  // namespace

/// 单平面可复用 RHI 纹理（支持 `QRhiTexture::R8` / `RG8` / `R16` / `RG16` / `RGBA8` 按帧原地上传与动态格式切换）。
class ReusableVideoPlaneTexture final : public QSGTexture {
public:
    explicit ReusableVideoPlaneTexture(QRhiTexture::Format fmt)
        : m_format(fmt), m_pendingFormat(fmt), m_comparisonKey(nextVideoTexKey()) {
        setFiltering(QSGTexture::Linear);
        setMipmapFiltering(QSGTexture::None);
        setHorizontalWrapMode(QSGTexture::ClampToEdge);
        setVerticalWrapMode(QSGTexture::ClampToEdge);
    }

    ~ReusableVideoPlaneTexture() override { releaseRhiResources(); }

    void setPendingPlane(std::shared_ptr<const VideoFrameBuffer> holder, const uint8_t* ptr,
                         QSize size, uint32_t stride, uint64_t gen,
                         QRhiTexture::Format fmt = QRhiTexture::UnknownFormat) {
        if (!holder || ptr == nullptr || size.isEmpty()) return;
        const QRhiTexture::Format targetFmt =
            (fmt == QRhiTexture::UnknownFormat) ? m_format : fmt;
        if (m_rhiTexture && m_uploadedGen == gen && m_rhiTexture->pixelSize() == size &&
            m_rhiTexture->format() == targetFmt) {
            return;
        }
        m_pendingHolder = std::move(holder);
        m_pendingPtr = ptr;
        m_pendingSize = size;
        m_pendingStride = stride;
        m_pendingGen = gen;
        m_pendingFormat = targetFmt;
        m_size = size;
    }

    void clearRetired() { m_retired.clear(); }

    void releaseRhiResources() {
        m_rhiTexture.reset();
        m_retired.clear();
        m_pendingHolder.reset();
        m_pendingPtr = nullptr;
        m_pendingSize = {};
        m_pendingStride = 0;
        m_pendingGen = 0;
        m_uploadedGen = 0;
        m_size = {};
        m_comparisonKey = nextVideoTexKey();
    }

    [[nodiscard]] qint64 comparisonKey() const override { return m_comparisonKey; }
    [[nodiscard]] QRhiTexture* rhiTexture() const override { return m_rhiTexture.get(); }
    [[nodiscard]] QSize textureSize() const override { return m_size; }
    [[nodiscard]] bool hasAlphaChannel() const override {
        return m_format == QRhiTexture::RGBA8;
    }
    [[nodiscard]] bool hasMipmaps() const override { return false; }

    void commitTextureOperations(QRhi* rhi, QRhiResourceUpdateBatch* resourceUpdates) override {
        if (rhi == nullptr || resourceUpdates == nullptr) return;
        if (!m_pendingHolder || m_pendingPtr == nullptr || m_pendingSize.isEmpty()) {
            if (!m_rhiTexture) {
                m_rhiTexture.reset(
                    rhi->newTexture(m_format, QSize(1, 1), 1, QRhiTexture::Flags{}));
                if (m_rhiTexture && m_rhiTexture->create()) {
                    uint32_t bpp = 4u;
                    if (m_format == QRhiTexture::R8) {
                        bpp = 1u;
                    } else if (m_format == QRhiTexture::RG8 || m_format == QRhiTexture::R16) {
                        bpp = 2u;
                    } else if (m_format == QRhiTexture::RG16 || m_format == QRhiTexture::RGBA8) {
                        bpp = 4u;
                    }
                    QByteArray zero(static_cast<qsizetype>(bpp), '\0');
                    if (m_format == QRhiTexture::RG8) {
                        zero[0] = static_cast<char>(128);
                        zero[1] = static_cast<char>(128);
                    } else if (m_format == QRhiTexture::RG16) {
                        // 16-bit LE 中性色度 32768 (0x8000)
                        zero[0] = static_cast<char>(0x00);
                        zero[1] = static_cast<char>(0x80);
                        zero[2] = static_cast<char>(0x00);
                        zero[3] = static_cast<char>(0x80);
                    }
                    QRhiTextureSubresourceUploadDescription desc(zero);
                    desc.setSourceSize(QSize(1, 1));
                    desc.setDestinationTopLeft(QPoint(0, 0));
                    desc.setDataStride(bpp);
                    resourceUpdates->uploadTexture(m_rhiTexture.get(),
                                                   QRhiTextureUploadEntry(0, 0, desc));
                    m_size = QSize(1, 1);
                    m_comparisonKey = nextVideoTexKey();
                } else {
                    m_rhiTexture.reset();
                }
            }
            return;
        }

        if (m_rhiTexture && m_uploadedGen == m_pendingGen &&
            m_rhiTexture->pixelSize() == m_pendingSize &&
            m_rhiTexture->format() == m_pendingFormat) {
            m_pendingHolder.reset();
            m_pendingPtr = nullptr;
            return;
        }

        if (!m_rhiTexture || m_rhiTexture->pixelSize() != m_pendingSize ||
            m_rhiTexture->format() != m_pendingFormat) {
            std::unique_ptr<QRhiTexture> nextTex(
                rhi->newTexture(m_pendingFormat, m_pendingSize, 1, QRhiTexture::Flags{}));
            if (!nextTex || !nextTex->create()) {
                m_pendingHolder.reset();
                m_pendingPtr = nullptr;
                return;
            }
            if (m_rhiTexture) {
                m_retired.push_back(std::move(m_rhiTexture));
            }
            m_rhiTexture = std::move(nextTex);
            m_format = m_pendingFormat;
            m_size = m_pendingSize;
            m_comparisonKey = nextVideoTexKey();
        }

        const size_t byteLen =
            static_cast<size_t>(m_pendingStride) * static_cast<size_t>(m_pendingSize.height());
        QRhiTextureSubresourceUploadDescription desc(m_pendingPtr, static_cast<int>(byteLen));
        desc.setSourceSize(m_pendingSize);
        desc.setDestinationTopLeft(QPoint(0, 0));
        desc.setDataStride(m_pendingStride);
        resourceUpdates->uploadTexture(m_rhiTexture.get(), QRhiTextureUploadEntry(0, 0, desc));

        m_uploadedGen = m_pendingGen;
        m_pendingHolder.reset();
        m_pendingPtr = nullptr;
    }

private:
    QRhiTexture::Format m_format;
    QRhiTexture::Format m_pendingFormat;
    std::shared_ptr<const VideoFrameBuffer> m_pendingHolder;
    const uint8_t* m_pendingPtr = nullptr;
    QSize m_pendingSize;
    uint32_t m_pendingStride = 0;
    uint64_t m_pendingGen = 0;
    uint64_t m_uploadedGen = 0;
    QSize m_size;
    std::unique_ptr<QRhiTexture> m_rhiTexture;
    std::vector<std::unique_ptr<QRhiTexture>> m_retired;
    qint64 m_comparisonKey = 0;
};

namespace {

class VideoNv12RhiNode final : public SGVideoNv12QuadNode {
public:
    VideoNv12RhiNode() { setFlag(QSGNode::OwnedByParent, false); }
    ~VideoNv12RhiNode() override {
        if (texY) texY->releaseRhiResources();
        if (texUV) texUV->releaseRhiResources();
    }
    std::shared_ptr<ReusableVideoPlaneTexture> texY;
    std::shared_ptr<ReusableVideoPlaneTexture> texUV;
};

class VideoRgbaRhiNode final : public SGGrayscaleQuadNode {
public:
    VideoRgbaRhiNode() { setFlag(QSGNode::OwnedByParent, false); }
    ~VideoRgbaRhiNode() override {
        if (texRgba) texRgba->releaseRhiResources();
    }
    std::shared_ptr<ReusableVideoPlaneTexture> texRgba;
};

class VideoFallbackNode final : public QSGSimpleTextureNode {
public:
    VideoFallbackNode() {
        setFlag(QSGNode::OwnedByParent, false);
        setOwnsTexture(true);
        setFiltering(QSGTexture::Linear);
    }
    uint64_t uploadedGen = 0;
};

class VideoRootNode final : public QSGNode {
public:
    ~VideoRootNode() override {
        removeAllChildNodes();
        delete nv12Node;
        delete rgbaNode;
        delete fallbackNode;
    }

    VideoNv12RhiNode* nv12Node = nullptr;
    VideoRgbaRhiNode* rgbaNode = nullptr;
    VideoFallbackNode* fallbackNode = nullptr;
    QSGNode* activeChild = nullptr;

    void setActiveChild(QSGNode* child) {
        if (activeChild == child) return;
        if (activeChild != nullptr) removeChildNode(activeChild);
        activeChild = child;
        if (activeChild != nullptr) appendChildNode(activeChild);
    }
};

}  // namespace

VideoPlayerItem::VideoPlayerItem(QQuickItem* parent) : QQuickItem(parent) {
    setFlag(ItemHasContents, true);
    auto& loader = VideoRuntimeLoader::instance();
    m_engineAvailable = loader.isAvailable();
    m_hdrEngineSupported = loader.hdrVideoSupported();
    connect(&loader, &VideoRuntimeLoader::aboutToUnload, this,
            &VideoPlayerItem::onRuntimeAboutToUnload, Qt::DirectConnection);
    connect(&loader, &VideoRuntimeLoader::availabilityChanged, this,
            &VideoPlayerItem::onRuntimeAvailabilityChanged);
    if (auto* colorCtrl = ColorController::singletonSlot()) {
        connect(colorCtrl, &ColorController::canvasLutChanged, this,
                &VideoPlayerItem::refreshCanvasLut, Qt::UniqueConnection);
    }
}

VideoPlayerItem::~VideoPlayerItem() {
    destroyNativeViewport(false);
    detachPlayerHandle();
    releaseSceneGraphTexturesAsync();
}

void VideoPlayerItem::onCFrameReady(const MiaoVideoFrameView* frame, void* userData) noexcept {
    auto* ctx = static_cast<CallbackContext*>(userData);
    if (ctx == nullptr || !ctx->alive.load(std::memory_order_acquire) || frame == nullptr ||
        frame->plane0 == nullptr || frame->plane0_size == 0) {
        return;
    }
    try {
        auto copy = std::make_shared<VideoFrameBuffer>();
        copy->format = frame->format;
        copy->width = frame->width;
        copy->height = frame->height;
        copy->displayRotationDeg = frame->display_rotation_deg;
        copy->colorMatrix = frame->color_matrix;
        copy->colorFullRange = frame->color_full_range != 0;
        copy->hdrTransfer = frame->hdr_transfer;
        copy->colorPrimaries = frame->color_primaries;
        copy->ptsMs = frame->pts_ms;
        copy->durationMs = frame->duration_ms;
        copy->frameIndex = frame->frame_index;
        copy->stride0 = frame->stride0;
        copy->stride1 = frame->stride1;
        copy->plane0.assign(frame->plane0, frame->plane0 + frame->plane0_size);
        if (frame->plane1 != nullptr && frame->plane1_size > 0) {
            copy->plane1.assign(frame->plane1, frame->plane1 + frame->plane1_size);
        }

        QPointer<VideoPlayerItem> self(ctx->item);
        if (!self) return;
        QMetaObject::invokeMethod(
            self.data(),
            [self, f = std::move(copy)]() mutable {
                if (self) self->handleEngineFrame(std::move(f));
            },
            Qt::QueuedConnection);
    } catch (...) {
    }
}

void VideoPlayerItem::onCStateChanged(const MiaoVideoStateSnapshot* state,
                                      void* userData) noexcept {
    auto* ctx = static_cast<CallbackContext*>(userData);
    if (ctx == nullptr || !ctx->alive.load(std::memory_order_acquire) || state == nullptr) return;
    try {
        MiaoVideoStateSnapshot snap = *state;
        QPointer<VideoPlayerItem> self(ctx->item);
        if (!self) return;
        QMetaObject::invokeMethod(
            self.data(),
            [self, snap]() {
                if (self) self->handleEngineState(snap);
            },
            Qt::QueuedConnection);
    } catch (...) {
    }
}

void VideoPlayerItem::onCError(const char* errorUtf8, void* userData) noexcept {
    auto* ctx = static_cast<CallbackContext*>(userData);
    if (ctx == nullptr || !ctx->alive.load(std::memory_order_acquire)) return;
    try {
        const QString msg = errorUtf8 != nullptr ? QString::fromUtf8(errorUtf8) : QString();
        QPointer<VideoPlayerItem> self(ctx->item);
        if (!self) return;
        QMetaObject::invokeMethod(
            self.data(),
            [self, msg]() {
                if (!self) return;
                self->m_status = QStringLiteral("error");
                self->m_errorMessage = msg;
                self->m_playing = false;
                emit self->stateChanged();
            },
            Qt::QueuedConnection);
    } catch (...) {
    }
}

void VideoPlayerItem::detachPlayerHandle() {
    if (m_cbCtx) {
        m_cbCtx->alive.store(false, std::memory_order_release);
    }
    if (m_player != nullptr && m_runtime && m_runtime->api.player_destroy != nullptr) {
        m_runtime->api.player_destroy(m_player);
    }
    m_player = nullptr;
    m_runtime.reset();
    m_cbCtx.reset();
}

void VideoPlayerItem::onRuntimeAboutToUnload() {
    m_wasPlayingBeforeWindowHide = false;
    if (m_hdrViewport) {
        m_hdrViewport->setViewportActive(false, QRect());
    }
    if (m_nativeHdrWindowActive) {
        m_nativeHdrWindowActive = false;
        emit viewportStateChanged();
    }
    detachPlayerHandle();
    resetHdrMetadata();
    {
        std::lock_guard<std::mutex> lk(m_frameMu);
        m_latestFrame.reset();
        ++m_frameGen;
    }
    const bool hadFrame = m_hasFrame;
    m_hasFrame = false;
    m_playing = false;
    m_scrubbing = false;
    m_eof = false;
    if (m_active && !m_sourcePath.isEmpty()) {
        m_status = QStringLiteral("missing_engine");
        m_errorMessage = QStringLiteral("视频播放引擎插件尚未安装或已停用");
    } else {
        m_status = QStringLiteral("idle");
        m_errorMessage.clear();
    }
    if (hadFrame) emit frameReadyChanged();
    emit stateChanged();
    releaseSceneGraphTexturesAsync();
    update();
}

void VideoPlayerItem::onRuntimeAvailabilityChanged() {
    auto& loader = VideoRuntimeLoader::instance();
    const bool nowAvail = loader.isAvailable();
    const bool nowHdr = loader.hdrVideoSupported();
    if (m_engineAvailable != nowAvail || m_hdrEngineSupported != nowHdr) {
        m_engineAvailable = nowAvail;
        m_hdrEngineSupported = nowHdr;
        emit engineAvailableChanged();
    }
    if (m_active && !m_sourcePath.isEmpty()) {
        if (nowAvail && m_player == nullptr) {
            reopenIfReady();
        } else if (!nowAvail && m_status != QStringLiteral("missing_engine")) {
            m_status = QStringLiteral("missing_engine");
            m_errorMessage = QStringLiteral("视频播放引擎插件尚未安装或已停用");
            emit stateChanged();
        }
    }
}

bool VideoPlayerItem::ensureEngine() {
    if (m_player != nullptr && m_runtime) return true;

    auto& loader = VideoRuntimeLoader::instance();
    auto rt = loader.acquireRuntime();
    const bool nowAvail = (rt != nullptr);
    const bool nowHdr = loader.hdrVideoSupported();
    if (m_engineAvailable != nowAvail || m_hdrEngineSupported != nowHdr) {
        m_engineAvailable = nowAvail;
        m_hdrEngineSupported = nowHdr;
        emit engineAvailableChanged();
    }
    if (!rt) return false;

    auto ctx = std::make_unique<CallbackContext>();
    ctx->item = this;
    MiaoVideoPlayer* handle = rt->api.player_create(
        &VideoPlayerItem::onCFrameReady, &VideoPlayerItem::onCStateChanged,
        &VideoPlayerItem::onCError, ctx.get());
    if (handle == nullptr) return false;

    m_runtime = std::move(rt);
    m_cbCtx = std::move(ctx);
    m_player = handle;
    m_runtime->api.player_set_speed(m_player, m_speed);
    m_runtime->api.player_set_volume(m_player, m_volume);
    m_runtime->api.player_set_muted(m_player, m_muted ? 1u : 0u);
    m_runtime->api.player_set_loop(m_player, m_loop ? 1u : 0u);
    return true;
}

void VideoPlayerItem::itemChange(ItemChange change, const ItemChangeData& value) {
    QQuickItem::itemChange(change, value);
    if (change == ItemSceneChange) {
        bindWindowVisibility(value.window);
        if (!value.window) {
            destroyNativeViewport();
        } else {
            syncNativeHdrViewport();
        }
    }
}

void VideoPlayerItem::bindWindowVisibility(QQuickWindow* win) {
    if (m_winVisibleConn) disconnect(m_winVisibleConn);
    if (m_winVisibilityConn) disconnect(m_winVisibilityConn);
    if (win == nullptr) return;

    auto onVisChanged = [this]() {
        if (!m_active || m_player == nullptr || !m_runtime) return;
        if (!isWindowActivelyShown()) {
            if (m_playing) {
                m_wasPlayingBeforeWindowHide = true;
                m_runtime->api.player_pause(m_player);
            }
        } else if (m_wasPlayingBeforeWindowHide) {
            m_wasPlayingBeforeWindowHide = false;
            m_runtime->api.player_play(m_player);
        }
    };
    m_winVisibleConn = connect(win, &QQuickWindow::visibleChanged, this, onVisChanged);
    m_winVisibilityConn = connect(win, &QQuickWindow::visibilityChanged, this, onVisChanged);
}

bool VideoPlayerItem::isWindowActivelyShown() const noexcept {
    QQuickWindow* win = window();
    if (win == nullptr) return true;
    return win->isVisible() && win->visibility() != QWindow::Minimized;
}

void VideoPlayerItem::setSourcePath(const QString& path) {
    if (m_sourcePath == path) return;
    m_sourcePath = path;
    emit sourceChanged();
    reopenIfReady();
}

void VideoPlayerItem::setActive(bool active) {
    if (m_active == active) return;
    m_active = active;
    emit activeChanged();
    if (!m_active) {
        if (m_hdrViewport) {
            m_hdrViewport->setLutBuffer(nullptr, 0, false);
            if (m_hdrViewport->isRhiFailed()) {
                destroyNativeViewport();
            } else {
                m_hdrViewport->setViewportActive(false, QRect());
            }
        }
        if (m_nativeHdrWindowActive) {
            m_nativeHdrWindowActive = false;
            emit viewportStateChanged();
        }
        m_hdrLutBuffer.reset();
        m_hdrLutActive = false;
        m_lutDirty = true;
    } else if (m_lutDirty) {
        refreshCanvasLut();
    }
    reopenIfReady();
}

void VideoPlayerItem::setAutoPlay(bool autoPlay) {
    if (m_autoPlay == autoPlay) return;
    m_autoPlay = autoPlay;
    emit playbackConfigChanged();
}

void VideoPlayerItem::setGrayscale(bool grayscale) {
    if (m_grayscale == grayscale) return;
    m_grayscale = grayscale;
    emit renderParamsChanged();
    syncNativeHdrViewport();
    update();
}

void VideoPlayerItem::setExposureEv(float ev) {
    const float clamped = std::clamp(ev, -3.0f, 3.0f);
    if (std::abs(m_exposureEv - clamped) < 1e-4f) return;
    m_exposureEv = clamped;
    emit renderParamsChanged();
    syncNativeHdrViewport();
    update();
}

void VideoPlayerItem::setToneMapMode(int mode) {
    const int clamped = std::clamp(mode, 0, 4);
    if (m_toneMapMode == clamped) return;
    m_toneMapMode = clamped;
    emit renderParamsChanged();
    syncNativeHdrViewport();
    update();
}

void VideoPlayerItem::setHdrHeadroom(float headroom) {
    const float clamped = std::clamp(headroom, 1.0f, 16.0f);
    if (std::abs(m_hdrHeadroom - clamped) < 1e-4f) return;
    m_hdrHeadroom = clamped;
    emit renderParamsChanged();
    syncNativeHdrViewport();
    update();
}

void VideoPlayerItem::setSdrScale(float scale) {
    const float clamped = std::clamp(scale, 1.0f, 12.0f);
    if (std::abs(m_sdrScale - clamped) < 1e-4f) return;
    m_sdrScale = clamped;
    emit renderParamsChanged();
    syncNativeHdrViewport();
    update();
}

void VideoPlayerItem::setBgMode(int bgMode) {
    if (m_bgMode == bgMode) return;
    m_bgMode = bgMode;
    emit renderParamsChanged();
    syncNativeHdrViewport();
    update();
}

void VideoPlayerItem::setMirrorX(bool mirrorX) {
    if (m_mirrorX == mirrorX) return;
    m_mirrorX = mirrorX;
    emit renderParamsChanged();
    syncNativeHdrViewport();
    update();
}

void VideoPlayerItem::setMirrorY(bool mirrorY) {
    if (m_mirrorY == mirrorY) return;
    m_mirrorY = mirrorY;
    emit renderParamsChanged();
    syncNativeHdrViewport();
    update();
}

void VideoPlayerItem::setNativeHdrEnabled(bool enabled) {
    if (m_nativeHdrEnabled == enabled) return;
    m_nativeHdrEnabled = enabled;
    emit viewportStateChanged();
    syncNativeHdrViewport();
    update();
}

void VideoPlayerItem::setViewportStageRect(const QRectF& r) {
    if (m_viewportStageRect == r) return;
    m_viewportStageRect = r;
    emit viewportStateChanged();
    syncNativeHdrViewport();
}

void VideoPlayerItem::setImageTargetRect(const QRectF& r) {
    if (m_imageTargetRect == r) return;
    m_imageTargetRect = r;
    emit viewportStateChanged();
    syncNativeHdrViewport();
}

void VideoPlayerItem::setMuted(bool muted) {
    if (m_muted == muted) return;
    m_muted = muted;
    if (m_player != nullptr && m_runtime) m_runtime->api.player_set_muted(m_player, m_muted ? 1u : 0u);
    emit audioChanged();
}

void VideoPlayerItem::setVolume(double volume) {
    const double clamped = std::clamp(volume, 0.0, 1.0);
    if (std::abs(m_volume - clamped) < 0.001) return;
    m_volume = clamped;
    if (m_player != nullptr && m_runtime) m_runtime->api.player_set_volume(m_player, m_volume);
    emit audioChanged();
}

void VideoPlayerItem::setSpeed(double speed) {
    const double clamped = std::clamp(speed, 0.25, 3.0);
    if (std::abs(m_speed - clamped) < 0.001) return;
    m_speed = clamped;
    if (m_player != nullptr && m_runtime) m_runtime->api.player_set_speed(m_player, m_speed);
    emit playbackConfigChanged();
}

void VideoPlayerItem::setLoop(bool loop) {
    if (m_loop == loop) return;
    m_loop = loop;
    if (m_player != nullptr && m_runtime) m_runtime->api.player_set_loop(m_player, m_loop ? 1u : 0u);
    emit playbackConfigChanged();
}

void VideoPlayerItem::reopenIfReady() {
    m_wasPlayingBeforeWindowHide = false;
    if (!m_active || m_sourcePath.isEmpty()) {
        prepareForSwitch();
        return;
    }

    if (!ensureEngine()) {
        {
            std::lock_guard<std::mutex> lk(m_frameMu);
            m_latestFrame.reset();
            ++m_frameGen;
        }
        const bool hadFrame = m_hasFrame;
        m_hasFrame = false;
        m_playing = false;
        m_scrubbing = false;
        m_eof = false;
        m_positionMs = 0;
        m_currentFrame = 0;
        m_status = QStringLiteral("missing_engine");
        m_errorMessage = QStringLiteral("尚未安装视频播放引擎插件（FFmpeg）");
        if (hadFrame) emit frameReadyChanged();
        emit positionChanged();
        emit stateChanged();
        update();
        return;
    }

    {
        std::lock_guard<std::mutex> lk(m_frameMu);
        m_latestFrame.reset();
        ++m_frameGen;
    }
    resetHdrMetadata();
    if (m_hdrViewport) {
        m_hdrViewport->hideForSwitch();
    }
    if (m_nativeHdrWindowActive) {
        m_nativeHdrWindowActive = false;
        emit viewportStateChanged();
    }
    m_hasFrame = false;
    m_playing = false;
    m_eof = false;
    m_positionMs = 0;
    m_currentFrame = 0;
    m_errorMessage.clear();
    m_status = QStringLiteral("loading");
    emit frameReadyChanged();
    emit positionChanged();
    emit stateChanged();
    update();

    const QString nativePath = QDir::toNativeSeparators(m_sourcePath);
    const QByteArray utf8 = nativePath.toUtf8();
    m_runtime->api.player_open(m_player, utf8.constData(),
                               (m_autoPlay && isWindowActivelyShown()) ? 1u : 0u);
}

void VideoPlayerItem::prepareForSwitch() {
    m_wasPlayingBeforeWindowHide = false;
    if (m_hdrViewport) {
        if (!m_active) {
            m_hdrViewport->setViewportActive(false, QRect());
        } else {
            m_hdrViewport->hideForSwitch();
        }
    }
    if (m_nativeHdrWindowActive) {
        m_nativeHdrWindowActive = false;
        emit viewportStateChanged();
    }
    if (m_player != nullptr && m_runtime) {
        m_runtime->api.player_close(m_player);
    }
    {
        std::lock_guard<std::mutex> lk(m_frameMu);
        m_latestFrame.reset();
        ++m_frameGen;
    }
    resetHdrMetadata();
    const bool hadFrame = m_hasFrame;
    m_hasFrame = false;
    m_playing = false;
    m_scrubbing = false;
    m_eof = false;
    m_positionMs = 0;
    m_durationMs = 0;
    m_currentFrame = 0;
    m_frameCount = 0;
    m_naturalWidth = 0;
    m_naturalHeight = 0;
    m_videoCodec.clear();
    m_audioCodec.clear();
    m_errorMessage.clear();
    m_status = QStringLiteral("idle");
    if (hadFrame) emit frameReadyChanged();
    emit positionChanged();
    emit stateChanged();
    releaseSceneGraphTexturesAsync();
    update();
}

void VideoPlayerItem::play() {
    if (!m_active || m_sourcePath.isEmpty()) return;
    if (!ensureEngine()) return;
    m_runtime->api.player_play(m_player);
}

void VideoPlayerItem::pause() {
    m_wasPlayingBeforeWindowHide = false;
    if (m_player != nullptr && m_runtime) m_runtime->api.player_pause(m_player);
}

void VideoPlayerItem::togglePlay() {
    if (!m_active || m_sourcePath.isEmpty()) return;
    if (!ensureEngine()) return;
    m_runtime->api.player_toggle_play(m_player);
}

void VideoPlayerItem::toggleMute() {
    setMuted(!m_muted);
}

void VideoPlayerItem::stepSpeed(int delta) {
    if (delta == 0) return;
    int nearest = 3;  // 1.0x
    double bestDist = 1e9;
    for (int i = 0; i < static_cast<int>(kSpeedPresets.size()); ++i) {
        const double dist = std::abs(kSpeedPresets[static_cast<size_t>(i)] - m_speed);
        if (dist < bestDist) {
            bestDist = dist;
            nearest = i;
        }
    }
    const int nextIdx =
        std::clamp(nearest + (delta > 0 ? 1 : -1), 0, static_cast<int>(kSpeedPresets.size()) - 1);
    setSpeed(kSpeedPresets[static_cast<size_t>(nextIdx)]);
}

void VideoPlayerItem::beginScrub() {
    if (m_player == nullptr || !m_runtime) return;
    if (!m_scrubbing) {
        m_scrubbing = true;
        emit stateChanged();
    }
    m_runtime->api.player_begin_scrub(m_player);
}

void VideoPlayerItem::scrubToMs(qint64 ms) {
    if (m_player == nullptr || !m_runtime) return;
    const qint64 clamped =
        (m_durationMs > 0) ? std::clamp<qint64>(ms, 0, m_durationMs) : std::max<qint64>(0, ms);
    m_positionMs = clamped;
    emit positionChanged();
    m_runtime->api.player_scrub_to_ms(m_player, clamped);
}

void VideoPlayerItem::endScrub(qint64 ms) {
    if (m_player == nullptr || !m_runtime) return;
    const qint64 clamped =
        (m_durationMs > 0) ? std::clamp<qint64>(ms, 0, m_durationMs) : std::max<qint64>(0, ms);
    m_runtime->api.player_end_scrub(m_player, clamped);
}

void VideoPlayerItem::seekMs(qint64 ms) {
    if (m_player == nullptr || !m_runtime) return;
    const qint64 clamped =
        (m_durationMs > 0) ? std::clamp<qint64>(ms, 0, m_durationMs) : std::max<qint64>(0, ms);
    m_runtime->api.player_seek_accurate_ms(m_player, clamped);
}

void VideoPlayerItem::seekRelativeMs(qint64 deltaMs) {
    seekMs(m_positionMs + deltaMs);
}

void VideoPlayerItem::stepForward() {
    if (m_player != nullptr && m_runtime) m_runtime->api.player_step_forward(m_player);
}

void VideoPlayerItem::stepBackward() {
    if (m_player != nullptr && m_runtime) m_runtime->api.player_step_backward(m_player);
}

void VideoPlayerItem::resetHdrMetadata() {
    m_hdrMetaSyncedForOpen = false;
    const bool changed = m_isHdrVideo || m_hdrKind != QStringLiteral("none") ||
                         std::abs(m_maxNits - 1000.0f) > 1e-2f || m_bitDepth != 8 ||
                         m_colorPrimariesLabel != QStringLiteral("BT.709");
    m_isHdrVideo = false;
    m_hdrKind = QStringLiteral("none");
    m_maxNits = 1000.0f;
    m_bitDepth = 8;
    m_colorPrimariesLabel = QStringLiteral("BT.709");
    if (changed) emit hdrStateChanged();
}

void VideoPlayerItem::updateHdrMetadataFromRuntime(
    const std::shared_ptr<const VideoFrameBuffer>& frame) {
    bool nextIsHdr = frame ? (frame->hdrTransfer != 0) : false;
    QString nextKind = frame ? hdrTransferToKind(frame->hdrTransfer) : QStringLiteral("none");
    float nextMaxNits = nextIsHdr ? 1000.0f : 203.0f;
    int nextBitDepth =
        (frame && frame->format == MIAOPIC_VIDEO_FMT_P010) ? 10 : (nextIsHdr ? 10 : 8);
    QString nextPri =
        frame ? primariesToLabel(frame->colorPrimaries) : QStringLiteral("BT.709");

    if (m_runtime && m_player != nullptr) {
        MiaoVideoHdrMetadata meta{};
        if (VideoRuntimeLoader::getPlayerHdrMetadata(m_runtime, m_player, &meta)) {
            if (meta.is_hdr != 0 || meta.hdr_transfer != 0) {
                nextIsHdr = true;
                nextKind = hdrTransferToKind(meta.hdr_transfer);
            }
            if (meta.bit_depth >= 8) {
                nextBitDepth = static_cast<int>(meta.bit_depth);
            }
            if (meta.effective_max_nits >= 200.0f && meta.effective_max_nits <= 10000.0f) {
                nextMaxNits = meta.effective_max_nits;
            }
            nextPri = primariesToLabel(meta.color_primaries);
            m_hdrMetaSyncedForOpen = true;
        }
    }

    const bool changed = (m_isHdrVideo != nextIsHdr) || (m_hdrKind != nextKind) ||
                         (std::abs(m_maxNits - nextMaxNits) > 0.5f) ||
                         (m_bitDepth != nextBitDepth) || (m_colorPrimariesLabel != nextPri);
    m_isHdrVideo = nextIsHdr;
    m_hdrKind = nextKind;
    m_maxNits = nextMaxNits;
    m_bitDepth = nextBitDepth;
    m_colorPrimariesLabel = nextPri;
    if (changed) emit hdrStateChanged();
}

void VideoPlayerItem::refreshCanvasLut() {
    if (!m_active) {
        m_lutDirty = true;
        m_hdrLutActive = false;
        m_hdrLutBuffer.reset();
        return;
    }
    m_lutDirty = false;
    auto* colorCtrl = ColorController::singletonSlot();
    if (colorCtrl == nullptr) {
        m_hdrLutActive = false;
        m_hdrLutBuffer.reset();
        return;
    }
    bool nextHdrActive = false;
    m_hdrLutBuffer = colorCtrl->buildCanvasLut3D(true, &nextHdrActive);
    m_hdrLutActive = nextHdrActive && static_cast<bool>(m_hdrLutBuffer);
    ++m_lutGeneration;
    syncNativeHdrViewport();
}

void VideoPlayerItem::destroyNativeViewport(bool emitSignal) {
    if (m_hdrViewport) {
        HdrViewportWindow* oldViewport = m_hdrViewport.release();
        oldViewport->disconnect(this);
        oldViewport->setViewportActive(false, QRect());
        if (emitSignal) {
            oldViewport->deleteLater();
        } else {
            delete oldViewport;
        }
    }
    if (m_nativeHdrWindowActive) {
        m_nativeHdrWindowActive = false;
        if (emitSignal) emit viewportStateChanged();
    }
}

void VideoPlayerItem::syncNativeHdrViewport() {
    std::shared_ptr<const VideoFrameBuffer> frame;
    uint64_t gen = 0;
    {
        std::lock_guard<std::mutex> lk(m_frameMu);
        frame = m_latestFrame;
        gen = m_frameGen;
    }

    QQuickWindow* win = window();
    const bool frameSupportsYuv =
        frame &&
        (frame->format == MIAOPIC_VIDEO_FMT_P010 || frame->format == MIAOPIC_VIDEO_FMT_NV12) &&
        !frame->plane0.empty() && !frame->plane1.empty();
    const bool wantNative = m_active && m_nativeHdrEnabled && m_isHdrVideo && m_hasFrame &&
                            frameSupportsYuv && win != nullptr &&
                            m_viewportStageRect.width() >= 32.0 &&
                            m_viewportStageRect.height() >= 32.0 && m_bgMode != 3;

    if (!wantNative) {
        if (m_hdrViewport) {
            if (m_hdrViewport->isRhiFailed()) {
                destroyNativeViewport();
            } else if (!m_active) {
                m_hdrViewport->setViewportActive(false, QRect());
            } else {
                m_hdrViewport->hideForSwitch();
            }
        }
        if (m_nativeHdrWindowActive) {
            m_nativeHdrWindowActive = false;
            emit viewportStateChanged();
        }
        update();
        return;
    }

    if (!m_hdrViewport) {
        m_hdrViewport = std::make_unique<HdrViewportWindow>(win);
        connect(m_hdrViewport.get(), &HdrViewportWindow::wheelZoomRequested, this,
                [this](double x, double y, double dy) {
                    emit viewportWheelZoom(m_viewportStageRect.x() + x, m_viewportStageRect.y() + y,
                                           dy);
                });
        connect(m_hdrViewport.get(), &HdrViewportWindow::dragPanDelta, this,
                &VideoPlayerItem::viewportPanDelta);
        connect(m_hdrViewport.get(), &HdrViewportWindow::doubleClicked, this,
                &VideoPlayerItem::viewportDoubleClicked);
        connect(m_hdrViewport.get(), &HdrViewportWindow::pointerActivity, this,
                &VideoPlayerItem::viewportHovered);
        connect(m_hdrViewport.get(), &HdrViewportWindow::rhiHdrInfoDetected, this,
                [](bool scrgbOk, float maxNits, float sdrWhiteNits) {
                    if (auto* mon = HdrDisplayMonitor::instance()) {
                        mon->applyRhiSwapChainHint(scrgbOk, maxNits, sdrWhiteNits);
                    }
                },
                Qt::QueuedConnection);
        connect(
            m_hdrViewport.get(), &HdrViewportWindow::viewportFallbackRequired, this,
            [this]() {
                if (m_nativeHdrWindowActive) {
                    m_nativeHdrWindowActive = false;
                    emit viewportStateChanged();
                }
                update();
            },
            Qt::QueuedConnection);
        connect(
            m_hdrViewport.get(), &HdrViewportWindow::exposedFramePresented, this,
            [this]() {
                if (!m_hdrViewport || !m_active || !m_nativeHdrEnabled || !m_isHdrVideo ||
                    !m_hasFrame) {
                    return;
                }
                const bool nowActive = m_hdrViewport->isVisible() && !m_hdrViewport->isRhiFailed() &&
                                       (m_hdrViewport->hasExposedFrameForCurrent() ||
                                        m_hdrViewport->hasAnyExposedFrame());
                if (nowActive && !m_nativeHdrWindowActive) {
                    m_nativeHdrWindowActive = true;
                    releaseSceneGraphTexturesAsync();
                    emit viewportStateChanged();
                    update();
                }
            },
            Qt::QueuedConnection);
    } else if (m_hdrViewport->parent() != win) {
        m_hdrViewport->setParent(win);
    }

    m_hdrViewport->setVideoFrame(frame, gen);
    m_hdrViewport->setLutBuffer(m_hdrLutBuffer, m_lutGeneration, m_hdrLutActive);
    m_hdrViewport->setRenderParams(m_exposureEv, m_maxNits, m_hdrHeadroom, m_toneMapMode,
                                   hdrKindToInt(m_hdrKind), m_sdrScale, true, m_bgMode, 0,
                                   m_grayscale);

    const QSize dispSize(static_cast<int>(std::max<uint32_t>(1u, frame->displayWidth())),
                         static_cast<int>(std::max<uint32_t>(1u, frame->displayHeight())));
    const QRectF localBox =
        m_imageTargetRect.isEmpty()
            ? QRectF(0.0, 0.0, m_viewportStageRect.width(), m_viewportStageRect.height())
            : m_imageTargetRect.translated(-m_viewportStageRect.topLeft());
    m_hdrViewport->setImageRect(fitAspectRect(localBox, dispSize), m_mirrorX, m_mirrorY, 0);
    m_hdrViewport->setViewportActive(true, m_viewportStageRect.toAlignedRect());
    if (!m_hdrViewport) return;

    const bool nowActive = m_hdrViewport->isVisible() && !m_hdrViewport->isRhiFailed() &&
                           (m_hdrViewport->hasExposedFrameForCurrent() ||
                            (m_nativeHdrWindowActive && m_hdrViewport->hasAnyExposedFrame()));
    if (m_nativeHdrWindowActive != nowActive) {
        m_nativeHdrWindowActive = nowActive;
        if (nowActive) releaseSceneGraphTexturesAsync();
        emit viewportStateChanged();
        update();
    }
}

void VideoPlayerItem::handleEngineFrame(std::shared_ptr<const VideoFrameBuffer> frame) {
    if (!m_active || !frame) return;
    {
        std::lock_guard<std::mutex> lk(m_frameMu);
        m_latestFrame = frame;
        ++m_frameGen;
    }
    const bool first = !m_hasFrame;
    m_hasFrame = true;
    const bool posChanged = (m_positionMs != frame->ptsMs) || (m_currentFrame != frame->frameIndex);
    m_positionMs = frame->ptsMs;
    m_currentFrame = frame->frameIndex;

    if (first || !m_hdrMetaSyncedForOpen || (frame->hdrTransfer != 0) != m_isHdrVideo) {
        updateHdrMetadataFromRuntime(frame);
    }

    const int dw = static_cast<int>(frame->displayWidth());
    const int dh = static_cast<int>(frame->displayHeight());
    const bool dimsChanged = (m_naturalWidth != dw) || (m_naturalHeight != dh);
    if (dimsChanged && dw > 0 && dh > 0) {
        m_naturalWidth = dw;
        m_naturalHeight = dh;
    }

    if (m_status != QStringLiteral("ready")) {
        m_status = QStringLiteral("ready");
        emit stateChanged();
    } else if (dimsChanged) {
        emit stateChanged();
    }
    if (first) emit frameReadyChanged();
    if (posChanged) emit positionChanged();
    if (m_isHdrVideo && m_nativeHdrEnabled) {
        syncNativeHdrViewport();
    }
    if (!m_nativeHdrWindowActive) {
        update();
    }
}

void VideoPlayerItem::handleEngineState(const MiaoVideoStateSnapshot& snap) {
    if (!m_active && snap.open != 0) return;

    const bool posChanged =
        (m_positionMs != snap.position_ms) || (m_currentFrame != snap.current_frame);
    m_playing = snap.playing != 0;
    m_scrubbing = snap.scrubbing != 0;
    m_eof = snap.eof != 0;
    m_hasAudio = snap.info.has_audio != 0;
    m_durationMs = snap.duration_ms;
    m_frameCount = snap.frame_count;
    m_fps = snap.fps;
    if (snap.info.width > 0 && snap.info.height > 0) {
        m_naturalWidth = static_cast<int>(snap.info.width);
        m_naturalHeight = static_cast<int>(snap.info.height);
    }
    m_videoCodec = QString::fromUtf8(snap.info.video_codec);
    m_audioCodec = QString::fromUtf8(snap.info.audio_codec);
    if (!m_scrubbing) {
        m_positionMs = snap.position_ms;
        m_currentFrame = snap.current_frame;
    }
    if (snap.error_message[0] != '\0') {
        m_status = QStringLiteral("error");
        m_errorMessage = QString::fromUtf8(snap.error_message);
    } else if (snap.open != 0) {
        m_status = QStringLiteral("ready");
        m_errorMessage.clear();
    } else if (m_status != QStringLiteral("loading") &&
               m_status != QStringLiteral("missing_engine")) {
        m_status = QStringLiteral("idle");
    }
    emit stateChanged();
    if (posChanged) emit positionChanged();
}

QString VideoPlayerItem::resolveEffectiveCaptureFormat(
    const std::shared_ptr<const VideoFrameBuffer>& frame, const QString& requestedFormat) const {
    const auto rt = m_runtime ? m_runtime : VideoRuntimeLoader::instance().acquireRuntime();
    const bool hdrCapable = (rt && rt->api.convert_frame_to_rgba16f != nullptr);
    const QString req = requestedFormat.trimmed().toLower();
    if (req == QStringLiteral("exr") || req == QStringLiteral("openexr")) {
        return hdrCapable ? QStringLiteral("exr") : QStringLiteral("png");
    }
    if (req == QStringLiteral("ultrahdr") || req == QStringLiteral("jpg") ||
        req == QStringLiteral("jpeg")) {
        return hdrCapable ? QStringLiteral("ultrahdr") : QStringLiteral("png");
    }
    if (req == QStringLiteral("png") || req == QStringLiteral("sdr")) {
        return QStringLiteral("png");
    }
    const bool isHdr = frame ? (frame->hdrTransfer != 0) : m_isHdrVideo;
    return (isHdr && hdrCapable) ? QStringLiteral("ultrahdr") : QStringLiteral("png");
}

QString VideoPlayerItem::suggestedFrameFileName(const QString& videoFileName,
                                                const QString& format) const {
    const QString rawStem =
        QFileInfo(videoFileName.isEmpty() ? m_sourcePath : videoFileName).completeBaseName();
    QString stem = AppPaths::sanitizeFileComponent(rawStem.trimmed());
    if (stem.isEmpty()) stem = QStringLiteral("video");
    std::shared_ptr<const VideoFrameBuffer> frame;
    {
        std::lock_guard<std::mutex> lk(m_frameMu);
        frame = m_latestFrame;
    }
    const QString effFmt = resolveEffectiveCaptureFormat(frame, format);
    return QStringLiteral("%1_frame_%2.%3")
        .arg(stem, formatMsFileStamp(m_positionMs), captureFormatExtension(effFmt));
}

QUrl VideoPlayerItem::suggestedFrameSaveUrl(const QString& videoFileName,
                                            const QUrl& preferredFolderUrl,
                                            const QString& format) const {
    const QString fileName = suggestedFrameFileName(videoFileName, format);
    QString baseDir;
    if (preferredFolderUrl.isValid() && preferredFolderUrl.isLocalFile()) {
        const QString cand = AppPaths::toCleanLocalPath(preferredFolderUrl.toString());
        const QFileInfo fi(cand);
        if (fi.exists() && fi.isDir() && !QDir(cand).isRoot()) {
            baseDir = cand;
        }
    }
    if (baseDir.isEmpty()) {
        baseDir = QStandardPaths::writableLocation(QStandardPaths::DesktopLocation);
    }
    if (baseDir.isEmpty()) {
        baseDir = QStandardPaths::writableLocation(QStandardPaths::PicturesLocation);
    }
    if (baseDir.isEmpty()) {
        baseDir = QStandardPaths::writableLocation(QStandardPaths::DocumentsLocation);
    }
    if (baseDir.isEmpty()) {
        baseDir = QDir::homePath();
    }
    return QUrl::fromLocalFile(QDir(baseDir).filePath(fileName));
}

bool VideoPlayerItem::promptAndSaveCurrentFrame(const QString& videoFileName, bool mirrorX,
                                                bool mirrorY, int userRotationDeg,
                                                const QString& format) {
#ifdef Q_OS_WIN
    std::shared_ptr<const VideoFrameBuffer> frame;
    {
        std::lock_guard<std::mutex> lk(m_frameMu);
        frame = m_latestFrame;
    }
    auto rt = m_runtime ? m_runtime : VideoRuntimeLoader::instance().acquireRuntime();
    if (!frame || !rt) {
        if (auto* shell = AppShellController::singletonSlot()) {
            shell->showToast(QStringLiteral("视频尚未解码首帧，无法保存"), QStringLiteral("info"));
        }
        return true;
    }

    const QString effFmt = resolveEffectiveCaptureFormat(frame, format);
    const bool offerHdrFilters =
        (rt->api.convert_frame_to_rgba16f != nullptr) &&
        (frame->hdrTransfer != 0 || effFmt != QStringLiteral("png"));

    static QString s_lastSavedDir;
    QString initialDir = s_lastSavedDir;
    if (initialDir.isEmpty() || !QFileInfo(initialDir).isDir()) {
        initialDir = QStandardPaths::writableLocation(QStandardPaths::DesktopLocation);
    }
    if (initialDir.isEmpty() || !QFileInfo(initialDir).isDir()) {
        initialDir = QStandardPaths::writableLocation(QStandardPaths::PicturesLocation);
    }
    if (initialDir.isEmpty() || !QFileInfo(initialDir).isDir()) {
        initialDir = QStandardPaths::writableLocation(QStandardPaths::DocumentsLocation);
    }
    if (initialDir.isEmpty() || !QFileInfo(initialDir).isDir()) {
        initialDir = QDir::homePath();
    }

    const QString bareFileName = suggestedFrameFileName(videoFileName, effFmt);

    const HRESULT coHr = CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
    const bool needCoUninit = SUCCEEDED(coHr);

    IFileSaveDialog* dlg = nullptr;
    const HRESULT createHr =
        CoCreateInstance(CLSID_FileSaveDialog, nullptr, CLSCTX_INPROC_SERVER, IID_PPV_ARGS(&dlg));
    if (FAILED(createHr) || dlg == nullptr) {
        if (needCoUninit) CoUninitialize();
        return false;
    }

    dlg->SetTitle(L"\u4fdd\u5b58\u5f53\u524d\u89c6\u9891\u5e27");  // 保存当前视频帧

    DWORD opts = 0;
    if (SUCCEEDED(dlg->GetOptions(&opts))) {
        opts |= FOS_OVERWRITEPROMPT | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_NOCHANGEDIR |
                FOS_NOTESTFILECREATE;
        opts &= ~FOS_NOREADONLYRETURN;
        dlg->SetOptions(opts);
    }

    if (offerHdrFilters) {
        static const COMDLG_FILTERSPEC kHdrFilters[] = {
            {L"UltraHDR JPEG (*.jpg)", L"*.jpg"},
            {L"OpenEXR 16-bit HDR (*.exr)", L"*.exr"},
            {L"PNG \u56fe\u50cf (SDR) (*.png)", L"*.png"},
        };
        dlg->SetFileTypes(3, kHdrFilters);
        UINT initIdx = 1;
        const wchar_t* defExt = L"jpg";
        if (effFmt == QStringLiteral("exr")) {
            initIdx = 2;
            defExt = L"exr";
        } else if (effFmt == QStringLiteral("png")) {
            initIdx = 3;
            defExt = L"png";
        }
        dlg->SetFileTypeIndex(initIdx);
        dlg->SetDefaultExtension(defExt);
    } else {
        static const COMDLG_FILTERSPEC kPngFilters[] = {
            {L"PNG \u56fe\u50cf (*.png)", L"*.png"},
        };
        dlg->SetFileTypes(1, kPngFilters);
        dlg->SetFileTypeIndex(1);
        dlg->SetDefaultExtension(L"png");
    }

    if (!initialDir.isEmpty()) {
        const std::wstring nativeDir = QDir::toNativeSeparators(initialDir).toStdWString();
        IShellItem* folderItem = nullptr;
        if (SUCCEEDED(SHCreateItemFromParsingName(nativeDir.c_str(), nullptr,
                                                  IID_PPV_ARGS(&folderItem))) &&
            folderItem != nullptr) {
            dlg->SetFolder(folderItem);
            folderItem->Release();
        }
    }

    const std::wstring bareNameW = bareFileName.toStdWString();
    dlg->SetFileName(bareNameW.c_str());

    HWND ownerHwnd = nullptr;
    if (QQuickWindow* win = window(); win != nullptr) {
        ownerHwnd = reinterpret_cast<HWND>(win->winId());
    }

    QString chosenPath;
    UINT chosenFilterIdx = 1;
    const HRESULT showHr = dlg->Show(ownerHwnd);
    if (SUCCEEDED(showHr)) {
        dlg->GetFileTypeIndex(&chosenFilterIdx);
        IShellItem* resultItem = nullptr;
        if (SUCCEEDED(dlg->GetResult(&resultItem)) && resultItem != nullptr) {
            PWSTR pszPath = nullptr;
            if (SUCCEEDED(resultItem->GetDisplayName(SIGDN_FILESYSPATH, &pszPath)) &&
                pszPath != nullptr) {
                chosenPath = QString::fromWCharArray(pszPath);
                CoTaskMemFree(pszPath);
            }
            resultItem->Release();
        }
    }

    dlg->Release();
    if (needCoUninit) CoUninitialize();

    if (chosenPath.trimmed().isEmpty()) {
        return true;  // 用户取消
    }

    const QString cleanPath = AppPaths::toCleanLocalPath(chosenPath);
    const QString savedDir = QFileInfo(cleanPath).absolutePath();
    if (!savedDir.isEmpty() && QFileInfo(savedDir).isDir()) {
        s_lastSavedDir = savedDir;
    }

    QString filterFmt = effFmt;
    if (offerHdrFilters) {
        if (chosenFilterIdx == 2) {
            filterFmt = QStringLiteral("exr");
        } else if (chosenFilterIdx == 3) {
            filterFmt = QStringLiteral("png");
        } else {
            filterFmt = QStringLiteral("ultrahdr");
        }
    }
    const QString finalFmt = inferFormatFromPath(cleanPath, filterFmt);
    const float maxNitsSnap = m_maxNits;
    const float exposureSnap = m_exposureEv;
    const int toneMapSnap = m_toneMapMode;

    UiAsync::runOnPool(
        nullptr, this,
        [rt = std::move(rt), frame, mirrorX, mirrorY, userRotationDeg, finalFmt, maxNitsSnap,
         exposureSnap, toneMapSnap]() -> QByteArray {
            return encodeFrameBytesOnWorker(rt, *frame, mirrorX, mirrorY, userRotationDeg, finalFmt,
                                            maxNitsSnap, exposureSnap, toneMapSnap);
        },
        [this, cleanPath, finalFmt](QByteArray bytes) {
            QString errMsg;
            if (bytes.isEmpty() || !writeBytesToLocalFile(cleanPath, bytes, errMsg)) {
                const QString msg = errMsg.isEmpty()
                                        ? QStringLiteral("保存当前帧失败")
                                        : QStringLiteral("保存当前帧失败（%1）").arg(errMsg);
                if (auto* shell = AppShellController::singletonSlot()) {
                    shell->showToast(msg, QStringLiteral("error"));
                }
                emit captureCompleted(false, msg);
                return;
            }
            if (auto* shell = AppShellController::singletonSlot()) {
                shell->showToast(QStringLiteral("已保存当前帧（%1）：%2")
                                     .arg(captureFormatDisplayLabel(finalFmt),
                                          QFileInfo(cleanPath).fileName()),
                                 QStringLiteral("ok"));
            }
            emit captureCompleted(true, cleanPath);
        });
    return true;
#else
    Q_UNUSED(videoFileName);
    Q_UNUSED(mirrorX);
    Q_UNUSED(mirrorY);
    Q_UNUSED(userRotationDeg);
    Q_UNUSED(format);
    return false;
#endif
}

QImage VideoPlayerItem::grabCurrentFrameImage(bool mirrorX, bool mirrorY,
                                              int userRotationDeg) const {
    std::shared_ptr<const VideoFrameBuffer> frame;
    {
        std::lock_guard<std::mutex> lk(m_frameMu);
        frame = m_latestFrame;
    }
    auto rt = m_runtime ? m_runtime : VideoRuntimeLoader::instance().acquireRuntime();
    if (!frame || !rt) return {};

    QImage img;
    VideoRuntimeLoader::convertFrameToRgba8(rt, *frame, mirrorX, mirrorY, userRotationDeg, img);
    return img;
}

QByteArray VideoPlayerItem::grabEncodedFrameBytes(const QString& format, bool mirrorX, bool mirrorY,
                                                  int userRotationDeg) const {
    std::shared_ptr<const VideoFrameBuffer> frame;
    {
        std::lock_guard<std::mutex> lk(m_frameMu);
        frame = m_latestFrame;
    }
    auto rt = m_runtime ? m_runtime : VideoRuntimeLoader::instance().acquireRuntime();
    if (!frame || !rt) return {};

    const QString effFmt = resolveEffectiveCaptureFormat(frame, format);
    return encodeFrameBytesOnWorker(rt, *frame, mirrorX, mirrorY, userRotationDeg, effFmt,
                                    m_maxNits, m_exposureEv, m_toneMapMode);
}

void VideoPlayerItem::captureToLibrary(const QString& sourceAssetId, const QString& videoFileName,
                                       const QString& targetFolderId, bool mirrorX, bool mirrorY,
                                       int userRotationDeg, const QString& format) {
    std::shared_ptr<const VideoFrameBuffer> frame;
    {
        std::lock_guard<std::mutex> lk(m_frameMu);
        frame = m_latestFrame;
    }
    auto rt = m_runtime ? m_runtime : VideoRuntimeLoader::instance().acquireRuntime();
    if (!frame || !rt) {
        if (auto* shell = AppShellController::singletonSlot()) {
            shell->showToast(QStringLiteral("视频尚未解码首帧，无法截取"), QStringLiteral("info"));
        }
        emit captureCompleted(false, QStringLiteral("无可用视频帧"));
        return;
    }

    const QString effFmt = resolveEffectiveCaptureFormat(frame, format);
    const QString fmtLabel = captureFormatDisplayLabel(effFmt);
    const qint64 ptsMs = frame->ptsMs;
    const qint64 frameIdx = frame->frameIndex;
    const QString fileName = suggestedFrameFileName(videoFileName, effFmt);
    const float maxNitsSnap = m_maxNits;
    const float exposureSnap = m_exposureEv;
    const int toneMapSnap = m_toneMapMode;

    UiAsync::runOnPool(
        nullptr, this,
        [rt = std::move(rt), frame, mirrorX, mirrorY, userRotationDeg, effFmt, maxNitsSnap,
         exposureSnap, toneMapSnap]() -> QByteArray {
            return encodeFrameBytesOnWorker(rt, *frame, mirrorX, mirrorY, userRotationDeg, effFmt,
                                            maxNitsSnap, exposureSnap, toneMapSnap);
        },
        [this, sourceAssetId, fileName, fmtLabel, targetFolderId, ptsMs,
         frameIdx](QByteArray encodedBytes) {
            if (encodedBytes.isEmpty()) {
                if (auto* shell = AppShellController::singletonSlot()) {
                    shell->showToast(QStringLiteral("截取当前帧失败"), QStringLiteral("error"));
                }
                emit captureCompleted(false, QStringLiteral("截取当前帧失败"));
                return;
            }
            if (auto* imp = ImportController::singletonSlot()) {
                imp->importVideoFrameBytes(std::move(encodedBytes), fileName, fmtLabel,
                                           sourceAssetId, ptsMs, frameIdx, targetFolderId);
                emit captureCompleted(true, fileName);
            } else {
                emit captureCompleted(false, QStringLiteral("导入控制器不可用"));
            }
        });
}

void VideoPlayerItem::copyCurrentFrameToClipboard(bool mirrorX, bool mirrorY, int userRotationDeg) {
    std::shared_ptr<const VideoFrameBuffer> frame;
    {
        std::lock_guard<std::mutex> lk(m_frameMu);
        frame = m_latestFrame;
    }
    auto rt = m_runtime ? m_runtime : VideoRuntimeLoader::instance().acquireRuntime();
    if (!frame || !rt) {
        if (auto* shell = AppShellController::singletonSlot()) {
            shell->showToast(QStringLiteral("视频尚未解码首帧，无法复制"), QStringLiteral("info"));
        }
        return;
    }

    UiAsync::runOnPool(
        nullptr, this,
        [rt = std::move(rt), frame, mirrorX, mirrorY, userRotationDeg]() -> QImage {
            QImage img;
            VideoRuntimeLoader::convertFrameToRgba8(rt, *frame, mirrorX, mirrorY, userRotationDeg,
                                                    img);
            return img;
        },
        [this](QImage img) {
            if (img.isNull()) {
                if (auto* shell = AppShellController::singletonSlot()) {
                    shell->showToast(QStringLiteral("复制当前帧失败"), QStringLiteral("error"));
                }
                emit captureCompleted(false, QStringLiteral("复制当前帧失败"));
                return;
            }
            if (auto* tc = TransferController::singletonSlot()) {
                tc->copyRawImageToClipboard(img, QStringLiteral("当前视频帧"));
            } else if (QClipboard* cb = QGuiApplication::clipboard(); cb != nullptr) {
                cb->setImage(img);
            }
            emit captureCompleted(true, QStringLiteral("已复制当前帧"));
        });
}

void VideoPlayerItem::saveCurrentFrameToFile(const QUrl& fileUrl, bool mirrorX, bool mirrorY,
                                             int userRotationDeg, const QString& format) {
    const QString localPath = AppPaths::toCleanLocalPath(fileUrl.toString());
    if (localPath.isEmpty()) return;

    std::shared_ptr<const VideoFrameBuffer> frame;
    {
        std::lock_guard<std::mutex> lk(m_frameMu);
        frame = m_latestFrame;
    }
    auto rt = m_runtime ? m_runtime : VideoRuntimeLoader::instance().acquireRuntime();
    if (!frame || !rt) return;

    const QString effFmt = inferFormatFromPath(localPath, resolveEffectiveCaptureFormat(frame, format));
    const float maxNitsSnap = m_maxNits;
    const float exposureSnap = m_exposureEv;
    const int toneMapSnap = m_toneMapMode;

    UiAsync::runOnPool(
        nullptr, this,
        [rt = std::move(rt), frame, mirrorX, mirrorY, userRotationDeg, effFmt, maxNitsSnap,
         exposureSnap, toneMapSnap]() -> QByteArray {
            return encodeFrameBytesOnWorker(rt, *frame, mirrorX, mirrorY, userRotationDeg, effFmt,
                                            maxNitsSnap, exposureSnap, toneMapSnap);
        },
        [this, localPath, effFmt](QByteArray bytes) {
            QString errMsg;
            if (bytes.isEmpty() || !writeBytesToLocalFile(localPath, bytes, errMsg)) {
                const QString msg = errMsg.isEmpty()
                                        ? QStringLiteral("保存当前帧失败")
                                        : QStringLiteral("保存当前帧失败（%1）").arg(errMsg);
                if (auto* shell = AppShellController::singletonSlot()) {
                    shell->showToast(msg, QStringLiteral("error"));
                }
                emit captureCompleted(false, msg);
                return;
            }
            if (auto* shell = AppShellController::singletonSlot()) {
                shell->showToast(QStringLiteral("已保存当前帧（%1）：%2")
                                     .arg(captureFormatDisplayLabel(effFmt),
                                          QFileInfo(localPath).fileName()),
                                 QStringLiteral("ok"));
            }
            emit captureCompleted(true, localPath);
        });
}

void VideoPlayerItem::releaseSceneGraphTexturesAsync() {
    auto texY = m_liveTexY.lock();
    auto texUV = m_liveTexUV.lock();
    auto texRgba = m_liveTexRgba.lock();
    if (!texY && !texUV && !texRgba) return;
    QQuickWindow* win = window();
    if (win == nullptr) return;
    win->scheduleRenderJob(
        QRunnable::create([texY = std::move(texY), texUV = std::move(texUV),
                           texRgba = std::move(texRgba)]() {
            if (texY) texY->releaseRhiResources();
            if (texUV) texUV->releaseRhiResources();
            if (texRgba) texRgba->releaseRhiResources();
        }),
        QQuickWindow::BeforeSynchronizingStage);
}

void VideoPlayerItem::releaseResources() {
    destroyNativeViewport();
    releaseSceneGraphTexturesAsync();
}

QSGNode* VideoPlayerItem::updatePaintNode(QSGNode* oldNode, UpdatePaintNodeData* /*data*/) {
    std::shared_ptr<const VideoFrameBuffer> frame;
    uint64_t gen = 0;
    {
        std::lock_guard<std::mutex> lk(m_frameMu);
        frame = m_latestFrame;
        gen = m_frameGen;
    }

    auto* root = static_cast<VideoRootNode*>(oldNode);
    if (!frame || m_nativeHdrWindowActive || width() <= 0.0 || height() <= 0.0) {
        if (root != nullptr) {
            root->setActiveChild(nullptr);
        }
        return root;
    }

    if (root == nullptr) {
        root = new VideoRootNode();
    }

    // 计算保持展示纵横比的居中适配矩形
    const double dispW = static_cast<double>(std::max<uint32_t>(1, frame->displayWidth()));
    const double dispH = static_cast<double>(std::max<uint32_t>(1, frame->displayHeight()));
    const double itemW = width();
    const double itemH = height();
    const double scale = std::min(itemW / dispW, itemH / dispH);
    const double drawW = dispW * scale;
    const double drawH = dispH * scale;
    const QRectF targetRect((itemW - drawW) * 0.5, (itemH - drawH) * 0.5, drawW, drawH);

    QQuickWindow* win = window();
    const bool useRhi = (win != nullptr && win->rhi() != nullptr);
    const bool isP010 = (frame->format == MIAOPIC_VIDEO_FMT_P010);
    const bool isNv12 = (frame->format == MIAOPIC_VIDEO_FMT_NV12);
    const QRhiTexture::Format yFmt = isP010 ? QRhiTexture::R16 : QRhiTexture::R8;
    const QRhiTexture::Format uvFmt = isP010 ? QRhiTexture::RG16 : QRhiTexture::RG8;
    const bool canUseDualYuvRhi = useRhi && (isNv12 || isP010) &&
                                  win->rhi()->isTextureFormatSupported(yFmt) &&
                                  win->rhi()->isTextureFormatSupported(uvFmt);

    if (canUseDualYuvRhi && !frame->plane0.empty() && !frame->plane1.empty()) {
        if (root->nv12Node == nullptr) {
            root->nv12Node = new VideoNv12RhiNode();
            root->nv12Node->texY = std::make_shared<ReusableVideoPlaneTexture>(yFmt);
            root->nv12Node->texUV = std::make_shared<ReusableVideoPlaneTexture>(uvFmt);
            m_liveTexY = root->nv12Node->texY;
            m_liveTexUV = root->nv12Node->texUV;
        }
        root->nv12Node->texY->clearRetired();
        root->nv12Node->texUV->clearRetired();
        root->nv12Node->texY->setPendingPlane(
            frame, frame->plane0.data(),
            QSize(static_cast<int>(frame->width), static_cast<int>(frame->height)), frame->stride0,
            gen, yFmt);
        root->nv12Node->texUV->setPendingPlane(
            frame, frame->plane1.data(),
            QSize(static_cast<int>(frame->width / 2), static_cast<int>(frame->height / 2)),
            frame->stride1, gen, uvFmt);
        root->nv12Node->setQuadRect(targetRect, frame->displayRotationDeg);
        root->nv12Node->syncMaterial(root->nv12Node->texY.get(), root->nv12Node->texUV.get(),
                                     m_grayscale, frame->colorMatrix, frame->colorFullRange,
                                     frame->hdrTransfer, frame->colorPrimaries,
                                     /*forceDirty=*/true, isP010, m_exposureEv, m_toneMapMode,
                                     m_maxNits);
        root->setActiveChild(root->nv12Node);
        return root;
    }

    if (useRhi && frame->format == MIAOPIC_VIDEO_FMT_RGBA8_PREMUL && !frame->plane0.empty() &&
        frame->displayRotationDeg == 0) {
        if (root->rgbaNode == nullptr) {
            root->rgbaNode = new VideoRgbaRhiNode();
            root->rgbaNode->texRgba =
                std::make_shared<ReusableVideoPlaneTexture>(QRhiTexture::RGBA8);
            m_liveTexRgba = root->rgbaNode->texRgba;
        }
        root->rgbaNode->texRgba->clearRetired();
        root->rgbaNode->texRgba->setPendingPlane(
            frame, frame->plane0.data(),
            QSize(static_cast<int>(frame->width), static_cast<int>(frame->height)), frame->stride0,
            gen);
        root->rgbaNode->setQuadRect(targetRect);
        root->rgbaNode->syncMaterial(root->rgbaNode->texRgba.get(), m_grayscale,
                                     /*forceDirty=*/true);
        root->setActiveChild(root->rgbaNode);
        return root;
    }

    // 软件渲染器或旋转带透明通道帧兜底：安全转为 QImage 创建普通 QSGTexture
    if (win != nullptr) {
        if (root->fallbackNode == nullptr) {
            root->fallbackNode = new VideoFallbackNode();
        }
        if (root->fallbackNode->uploadedGen != gen) {
            auto rt = m_runtime ? m_runtime : VideoRuntimeLoader::instance().acquireRuntime();
            QImage img;
            if (rt &&
                VideoRuntimeLoader::convertFrameToRgba8(rt, *frame, false, false, 0, img) &&
                !img.isNull()) {
                if (m_grayscale) {
                    img = img.convertToFormat(QImage::Format_Grayscale8)
                              .convertToFormat(QImage::Format_RGBA8888_Premultiplied);
                } else {
                    img = img.convertToFormat(QImage::Format_RGBA8888_Premultiplied);
                }
                QSGTexture* tex = win->createTextureFromImage(img);
                if (tex != nullptr) {
                    root->fallbackNode->setTexture(tex);
                    root->fallbackNode->uploadedGen = gen;
                }
            }
        }
        root->fallbackNode->setRect(targetRect);
        root->setActiveChild(root->fallbackNode);
        return root;
    }

    root->setActiveChild(nullptr);
    return root;
}

}  // namespace miaopic
