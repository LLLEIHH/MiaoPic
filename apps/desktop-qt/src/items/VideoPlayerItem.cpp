#include "items/VideoPlayerItem.h"

#include <QClipboard>
#include <QDir>
#include <QFileInfo>
#include <QGuiApplication>
#include <QMetaObject>
#include <QPoint>
#include <QPointer>
#include <QQuickWindow>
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
#include <vector>

#include "controllers/AppShellController.h"
#include "controllers/ControllerCommon.h"
#include "controllers/ImportController.h"
#include "controllers/TransferController.h"
#include "rendering/SGGrayscaleTextureMaterial.h"
#include "rendering/SGVideoNv12Material.h"

namespace miaopic {

namespace {

qint64 nextVideoTexKey() noexcept {
    static std::atomic<qint64> s_key{1};
    return s_key.fetch_add(1, std::memory_order_relaxed);
}

constexpr std::array<double, 8> kSpeedPresets = {0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0};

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

/// 单平面可复用 RHI 纹理（支持 `QRhiTexture::R8` / `RG8` / `RGBA8` 按帧原地上传，零纹理重建抖动）。
class ReusableVideoPlaneTexture final : public QSGTexture {
public:
    explicit ReusableVideoPlaneTexture(QRhiTexture::Format fmt)
        : m_format(fmt), m_comparisonKey(nextVideoTexKey()) {
        setFiltering(QSGTexture::Linear);
        setMipmapFiltering(QSGTexture::None);
        setHorizontalWrapMode(QSGTexture::ClampToEdge);
        setVerticalWrapMode(QSGTexture::ClampToEdge);
    }

    ~ReusableVideoPlaneTexture() override { releaseRhiResources(); }

    void setPendingPlane(std::shared_ptr<const DecodedVideoFrame> holder, const uint8_t* ptr,
                         QSize size, uint32_t stride, uint64_t gen) {
        if (!holder || ptr == nullptr || size.isEmpty()) return;
        if (m_rhiTexture && m_uploadedGen == gen && m_rhiTexture->pixelSize() == size) {
            return;
        }
        m_pendingHolder = std::move(holder);
        m_pendingPtr = ptr;
        m_pendingSize = size;
        m_pendingStride = stride;
        m_pendingGen = gen;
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
                    const uint32_t bpp =
                        (m_format == QRhiTexture::R8) ? 1u
                                                      : (m_format == QRhiTexture::RG8 ? 2u : 4u);
                    QByteArray zero(static_cast<qsizetype>(bpp), '\0');
                    if (m_format == QRhiTexture::RG8) {
                        zero[0] = static_cast<char>(128);
                        zero[1] = static_cast<char>(128);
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
            m_rhiTexture->pixelSize() == m_pendingSize) {
            m_pendingHolder.reset();
            m_pendingPtr = nullptr;
            return;
        }

        if (!m_rhiTexture || m_rhiTexture->pixelSize() != m_pendingSize) {
            std::unique_ptr<QRhiTexture> nextTex(
                rhi->newTexture(m_format, m_pendingSize, 1, QRhiTexture::Flags{}));
            if (!nextTex || !nextTex->create()) {
                m_pendingHolder.reset();
                m_pendingPtr = nullptr;
                return;
            }
            if (m_rhiTexture) {
                m_retired.push_back(std::move(m_rhiTexture));
            }
            m_rhiTexture = std::move(nextTex);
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
    std::shared_ptr<const DecodedVideoFrame> m_pendingHolder;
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
}

VideoPlayerItem::~VideoPlayerItem() {
    m_engine.reset();
    releaseSceneGraphTexturesAsync();
}

void VideoPlayerItem::ensureEngine() {
    if (m_engine) return;
    QPointer<VideoPlayerItem> self(this);
    VideoEngineCallbacks cbs;
    cbs.onFrameReady = [self](std::shared_ptr<const DecodedVideoFrame> frame) {
        if (!self) return;
        QMetaObject::invokeMethod(
            self.data(),
            [self, f = std::move(frame)]() mutable {
                if (self) self->handleEngineFrame(std::move(f));
            },
            Qt::QueuedConnection);
    };
    cbs.onStateChanged = [self](const VideoPlaybackSnapshot& snap) {
        if (!self) return;
        QMetaObject::invokeMethod(
            self.data(),
            [self, snap]() {
                if (self) self->handleEngineState(snap);
            },
            Qt::QueuedConnection);
    };
    cbs.onError = [self](const std::string& err) {
        if (!self) return;
        const QString msg = QString::fromUtf8(err.data(), static_cast<qsizetype>(err.size()));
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
    };
    m_engine = std::make_unique<VideoDecoderEngine>(std::move(cbs));
    m_engine->setSpeed(m_speed);
    m_engine->setVolume(m_volume);
    m_engine->setMuted(m_muted);
    m_engine->setLoop(m_loop);
}

void VideoPlayerItem::itemChange(ItemChange change, const ItemChangeData& value) {
    QQuickItem::itemChange(change, value);
    if (change == ItemSceneChange) {
        bindWindowVisibility(value.window);
    }
}

void VideoPlayerItem::bindWindowVisibility(QQuickWindow* win) {
    if (m_winVisibleConn) disconnect(m_winVisibleConn);
    if (m_winVisibilityConn) disconnect(m_winVisibilityConn);
    if (win == nullptr) return;

    auto onVisChanged = [this]() {
        if (!m_active || !m_engine) return;
        if (!isWindowActivelyShown()) {
            if (m_playing) {
                m_wasPlayingBeforeWindowHide = true;
                m_engine->pause();
            }
        } else if (m_wasPlayingBeforeWindowHide) {
            m_wasPlayingBeforeWindowHide = false;
            m_engine->play();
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
    update();
}

void VideoPlayerItem::setMuted(bool muted) {
    if (m_muted == muted) return;
    m_muted = muted;
    if (m_engine) m_engine->setMuted(m_muted);
    emit audioChanged();
}

void VideoPlayerItem::setVolume(double volume) {
    const double clamped = std::clamp(volume, 0.0, 1.0);
    if (std::abs(m_volume - clamped) < 0.001) return;
    m_volume = clamped;
    if (m_engine) m_engine->setVolume(m_volume);
    emit audioChanged();
}

void VideoPlayerItem::setSpeed(double speed) {
    const double clamped = std::clamp(speed, 0.25, 3.0);
    if (std::abs(m_speed - clamped) < 0.001) return;
    m_speed = clamped;
    if (m_engine) m_engine->setSpeed(m_speed);
    emit playbackConfigChanged();
}

void VideoPlayerItem::setLoop(bool loop) {
    if (m_loop == loop) return;
    m_loop = loop;
    if (m_engine) m_engine->setLoop(m_loop);
    emit playbackConfigChanged();
}

void VideoPlayerItem::reopenIfReady() {
    m_wasPlayingBeforeWindowHide = false;
    if (!m_active || m_sourcePath.isEmpty()) {
        prepareForSwitch();
        return;
    }

    ensureEngine();
    {
        std::lock_guard<std::mutex> lk(m_frameMu);
        m_latestFrame.reset();
        ++m_frameGen;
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
    m_engine->open(std::string(utf8.constData(), static_cast<size_t>(utf8.size())),
                   m_autoPlay && isWindowActivelyShown());
}

void VideoPlayerItem::prepareForSwitch() {
    m_wasPlayingBeforeWindowHide = false;
    if (m_engine) {
        m_engine->close();
    }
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
    ensureEngine();
    m_engine->play();
}

void VideoPlayerItem::pause() {
    m_wasPlayingBeforeWindowHide = false;
    if (m_engine) m_engine->pause();
}

void VideoPlayerItem::togglePlay() {
    if (!m_active || m_sourcePath.isEmpty()) return;
    ensureEngine();
    m_engine->togglePlay();
}

void VideoPlayerItem::toggleMute() {
    setMuted(!m_muted);
}

void VideoPlayerItem::stepSpeed(int delta) {
    if (delta == 0) return;
    int nearest = 3;  // 1.0x
    double bestDist = 1e9;
    for (int i = 0; i < static_cast<int>(kSpeedPresets.size()); ++i) {
        const double d = std::abs(kSpeedPresets[static_cast<size_t>(i)] - m_speed);
        if (d < bestDist) {
            bestDist = d;
            nearest = i;
        }
    }
    const int nextIdx =
        std::clamp(nearest + (delta > 0 ? 1 : -1), 0, static_cast<int>(kSpeedPresets.size()) - 1);
    setSpeed(kSpeedPresets[static_cast<size_t>(nextIdx)]);
}

void VideoPlayerItem::beginScrub() {
    if (!m_scrubbing) {
        m_scrubbing = true;
        emit stateChanged();
    }
    if (m_engine) m_engine->beginScrub();
}

void VideoPlayerItem::scrubToMs(qint64 ms) {
    if (!m_engine) return;
    const qint64 clamped =
        (m_durationMs > 0) ? std::clamp<qint64>(ms, 0, m_durationMs) : std::max<qint64>(0, ms);
    m_positionMs = clamped;
    emit positionChanged();
    m_engine->scrubToMs(clamped);
}

void VideoPlayerItem::endScrub(qint64 ms) {
    if (!m_engine) return;
    const qint64 clamped =
        (m_durationMs > 0) ? std::clamp<qint64>(ms, 0, m_durationMs) : std::max<qint64>(0, ms);
    m_engine->endScrub(clamped);
}

void VideoPlayerItem::seekMs(qint64 ms) {
    if (!m_engine) return;
    const qint64 clamped =
        (m_durationMs > 0) ? std::clamp<qint64>(ms, 0, m_durationMs) : std::max<qint64>(0, ms);
    m_engine->seekAccurateMs(clamped);
}

void VideoPlayerItem::seekRelativeMs(qint64 deltaMs) {
    seekMs(m_positionMs + deltaMs);
}

void VideoPlayerItem::stepForward() {
    if (m_engine) m_engine->stepForward();
}

void VideoPlayerItem::stepBackward() {
    if (m_engine) m_engine->stepBackward();
}

void VideoPlayerItem::handleEngineFrame(std::shared_ptr<const DecodedVideoFrame> frame) {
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
    update();
}

void VideoPlayerItem::handleEngineState(const VideoPlaybackSnapshot& snap) {
    if (!m_active && snap.open) return;

    const bool posChanged =
        (m_positionMs != snap.positionMs) || (m_currentFrame != snap.currentFrame);
    m_playing = snap.playing;
    m_scrubbing = snap.scrubbing;
    m_eof = snap.eof;
    m_hasAudio = snap.info.has_audio != 0;
    m_durationMs = snap.durationMs;
    m_frameCount = snap.frameCount;
    m_fps = snap.fps;
    if (snap.info.width > 0 && snap.info.height > 0) {
        m_naturalWidth = static_cast<int>(snap.info.width);
        m_naturalHeight = static_cast<int>(snap.info.height);
    }
    m_videoCodec = QString::fromUtf8(snap.info.video_codec);
    m_audioCodec = QString::fromUtf8(snap.info.audio_codec);
    if (!snap.scrubbing) {
        m_positionMs = snap.positionMs;
        m_currentFrame = snap.currentFrame;
    }
    if (!snap.errorMessage.empty()) {
        m_status = QStringLiteral("error");
        m_errorMessage = QString::fromUtf8(snap.errorMessage.data(),
                                           static_cast<qsizetype>(snap.errorMessage.size()));
    } else if (snap.open) {
        m_status = QStringLiteral("ready");
        m_errorMessage.clear();
    } else if (m_status != QStringLiteral("loading")) {
        m_status = QStringLiteral("idle");
    }

    emit stateChanged();
    if (posChanged) emit positionChanged();
}

QString VideoPlayerItem::suggestedFrameFileName(const QString& videoFileName) const {
    const QString rawStem =
        QFileInfo(videoFileName.isEmpty() ? m_sourcePath : videoFileName).completeBaseName();
    QString stem = AppPaths::sanitizeFileComponent(rawStem.trimmed());
    if (stem.isEmpty()) stem = QStringLiteral("video");
    return QStringLiteral("%1_frame_%2.png").arg(stem, formatMsFileStamp(m_positionMs));
}

QUrl VideoPlayerItem::suggestedFrameSaveUrl(const QString& videoFileName,
                                            const QUrl& preferredFolderUrl) const {
    const QString fileName = suggestedFrameFileName(videoFileName);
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
                                                bool mirrorY, int userRotationDeg) {
#ifdef Q_OS_WIN
    std::shared_ptr<const DecodedVideoFrame> frame = m_engine ? m_engine->currentFrame() : nullptr;
    if (!frame) {
        std::lock_guard<std::mutex> lk(m_frameMu);
        frame = m_latestFrame;
    }
    if (!frame) {
        if (auto* shell = AppShellController::singletonSlot()) {
            shell->showToast(QStringLiteral("视频尚未解码首帧，无法保存"), QStringLiteral("info"));
        }
        return true;
    }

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

    const QString bareFileName = suggestedFrameFileName(videoFileName);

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
        // 严格分离 SetFolder + SetFileName，并启用 FOS_NOTESTFILECREATE / 关闭 FOS_NOREADONLYRETURN，
        // 避免 comdlg32 合成探针文件被安全软件或路径解析误拦截为“没有权限在此位置中保存文件”；
        // 真实写盘由后续 TransferController::saveRawImageToFile 执行并精准上报系统错误。
        opts |= FOS_OVERWRITEPROMPT | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_NOCHANGEDIR |
                FOS_NOTESTFILECREATE;
        opts &= ~FOS_NOREADONLYRETURN;
        dlg->SetOptions(opts);
    }

    static const COMDLG_FILTERSPEC kPngFilters[] = {
        {L"PNG \u56fe\u50cf (*.png)", L"*.png"},
    };
    dlg->SetFileTypes(1, kPngFilters);
    dlg->SetFileTypeIndex(1);
    dlg->SetDefaultExtension(L"png");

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

    // Microsoft IFileDialog::SetFileName 规范：仅传纯文件名，严禁带盘符或目录分隔符
    const std::wstring bareNameW = bareFileName.toStdWString();
    dlg->SetFileName(bareNameW.c_str());

    HWND ownerHwnd = nullptr;
    if (QQuickWindow* win = window(); win != nullptr) {
        ownerHwnd = reinterpret_cast<HWND>(win->winId());
    }

    QString chosenPath;
    const HRESULT showHr = dlg->Show(ownerHwnd);
    if (SUCCEEDED(showHr)) {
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

    // 直接使用弹窗前锁定的 frame 快照执行异步编码与写盘
    UiAsync::runOnPool(
        nullptr, this,
        [frame, mirrorX, mirrorY, userRotationDeg]() -> QImage {
            std::vector<uint8_t> rgba;
            uint32_t w = 0, h = 0;
            if (!VideoDecoderEngine::convertFrameToRgba8(*frame, mirrorX, mirrorY, userRotationDeg,
                                                         rgba, w, h) ||
                rgba.empty() || w == 0 || h == 0) {
                return {};
            }
            QImage img(static_cast<int>(w), static_cast<int>(h), QImage::Format_RGBA8888);
            const size_t rowBytes = static_cast<size_t>(w) * 4u;
            for (uint32_t y = 0; y < h; ++y) {
                std::memcpy(img.scanLine(static_cast<int>(y)),
                            rgba.data() + static_cast<size_t>(y) * rowBytes, rowBytes);
            }
            return img;
        },
        [this, cleanPath](QImage img) {
            if (img.isNull()) {
                if (auto* shell = AppShellController::singletonSlot()) {
                    shell->showToast(QStringLiteral("保存当前帧失败"), QStringLiteral("error"));
                }
                emit captureCompleted(false, QStringLiteral("保存当前帧失败"));
                return;
            }
            if (auto* tc = TransferController::singletonSlot()) {
                tc->saveRawImageToFile(img, cleanPath);
            } else {
                img.save(cleanPath, "PNG");
            }
            emit captureCompleted(true, cleanPath);
        });
    return true;
#else
    Q_UNUSED(videoFileName);
    Q_UNUSED(mirrorX);
    Q_UNUSED(mirrorY);
    Q_UNUSED(userRotationDeg);
    return false;
#endif
}

QImage VideoPlayerItem::grabCurrentFrameImage(bool mirrorX, bool mirrorY,
                                              int userRotationDeg) const {
    std::shared_ptr<const DecodedVideoFrame> frame;
    if (m_engine) {
        frame = m_engine->currentFrame();
    }
    if (!frame) {
        std::lock_guard<std::mutex> lk(m_frameMu);
        frame = m_latestFrame;
    }
    if (!frame) return {};

    std::vector<uint8_t> rgba;
    uint32_t outW = 0;
    uint32_t outH = 0;
    if (!VideoDecoderEngine::convertFrameToRgba8(*frame, mirrorX, mirrorY, userRotationDeg, rgba,
                                                 outW, outH) ||
        rgba.empty() || outW == 0 || outH == 0) {
        return {};
    }
    QImage img(static_cast<int>(outW), static_cast<int>(outH), QImage::Format_RGBA8888);
    if (img.isNull()) return {};
    const size_t rowBytes = static_cast<size_t>(outW) * 4u;
    for (uint32_t y = 0; y < outH; ++y) {
        std::memcpy(img.scanLine(static_cast<int>(y)), rgba.data() + static_cast<size_t>(y) * rowBytes,
                    rowBytes);
    }
    return img;
}

void VideoPlayerItem::captureToLibrary(const QString& sourceAssetId, const QString& videoFileName,
                                       const QString& targetFolderId, bool mirrorX, bool mirrorY,
                                       int userRotationDeg) {
    std::shared_ptr<const DecodedVideoFrame> frame = m_engine ? m_engine->currentFrame() : nullptr;
    if (!frame) {
        std::lock_guard<std::mutex> lk(m_frameMu);
        frame = m_latestFrame;
    }
    if (!frame) {
        if (auto* shell = AppShellController::singletonSlot()) {
            shell->showToast(QStringLiteral("视频尚未解码首帧，无法截取"), QStringLiteral("info"));
        }
        emit captureCompleted(false, QStringLiteral("无可用视频帧"));
        return;
    }

    const qint64 ptsMs = frame->ptsMs;
    const qint64 frameIdx = frame->frameIndex;
    const QString fileName = suggestedFrameFileName(videoFileName);

    UiAsync::runOnPool(
        nullptr, this,
        [frame, mirrorX, mirrorY, userRotationDeg]() -> QImage {
            std::vector<uint8_t> rgba;
            uint32_t w = 0, h = 0;
            if (!VideoDecoderEngine::convertFrameToRgba8(*frame, mirrorX, mirrorY, userRotationDeg,
                                                         rgba, w, h) ||
                rgba.empty() || w == 0 || h == 0) {
                return {};
            }
            QImage img(static_cast<int>(w), static_cast<int>(h), QImage::Format_RGBA8888);
            const size_t rowBytes = static_cast<size_t>(w) * 4u;
            for (uint32_t y = 0; y < h; ++y) {
                std::memcpy(img.scanLine(static_cast<int>(y)),
                            rgba.data() + static_cast<size_t>(y) * rowBytes, rowBytes);
            }
            return img;
        },
        [this, sourceAssetId, fileName, targetFolderId, ptsMs, frameIdx](QImage img) {
            if (img.isNull()) {
                if (auto* shell = AppShellController::singletonSlot()) {
                    shell->showToast(QStringLiteral("截取当前帧失败"), QStringLiteral("error"));
                }
                emit captureCompleted(false, QStringLiteral("截取当前帧失败"));
                return;
            }
            if (auto* imp = ImportController::singletonSlot()) {
                imp->importVideoFrameImage(img, fileName, sourceAssetId, ptsMs, frameIdx,
                                           targetFolderId);
                emit captureCompleted(true, fileName);
            } else {
                emit captureCompleted(false, QStringLiteral("导入控制器不可用"));
            }
        });
}

void VideoPlayerItem::copyCurrentFrameToClipboard(bool mirrorX, bool mirrorY, int userRotationDeg) {
    std::shared_ptr<const DecodedVideoFrame> frame = m_engine ? m_engine->currentFrame() : nullptr;
    if (!frame) {
        std::lock_guard<std::mutex> lk(m_frameMu);
        frame = m_latestFrame;
    }
    if (!frame) {
        if (auto* shell = AppShellController::singletonSlot()) {
            shell->showToast(QStringLiteral("视频尚未解码首帧，无法复制"), QStringLiteral("info"));
        }
        return;
    }

    UiAsync::runOnPool(
        nullptr, this,
        [frame, mirrorX, mirrorY, userRotationDeg]() -> QImage {
            std::vector<uint8_t> rgba;
            uint32_t w = 0, h = 0;
            if (!VideoDecoderEngine::convertFrameToRgba8(*frame, mirrorX, mirrorY, userRotationDeg,
                                                         rgba, w, h) ||
                rgba.empty() || w == 0 || h == 0) {
                return {};
            }
            QImage img(static_cast<int>(w), static_cast<int>(h), QImage::Format_RGBA8888);
            const size_t rowBytes = static_cast<size_t>(w) * 4u;
            for (uint32_t y = 0; y < h; ++y) {
                std::memcpy(img.scanLine(static_cast<int>(y)),
                            rgba.data() + static_cast<size_t>(y) * rowBytes, rowBytes);
            }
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
                                             int userRotationDeg) {
    const QString localPath = AppPaths::toCleanLocalPath(fileUrl.toString());
    if (localPath.isEmpty()) return;

    std::shared_ptr<const DecodedVideoFrame> frame = m_engine ? m_engine->currentFrame() : nullptr;
    if (!frame) {
        std::lock_guard<std::mutex> lk(m_frameMu);
        frame = m_latestFrame;
    }
    if (!frame) return;

    UiAsync::runOnPool(
        nullptr, this,
        [frame, mirrorX, mirrorY, userRotationDeg]() -> QImage {
            std::vector<uint8_t> rgba;
            uint32_t w = 0, h = 0;
            if (!VideoDecoderEngine::convertFrameToRgba8(*frame, mirrorX, mirrorY, userRotationDeg,
                                                         rgba, w, h) ||
                rgba.empty() || w == 0 || h == 0) {
                return {};
            }
            QImage img(static_cast<int>(w), static_cast<int>(h), QImage::Format_RGBA8888);
            const size_t rowBytes = static_cast<size_t>(w) * 4u;
            for (uint32_t y = 0; y < h; ++y) {
                std::memcpy(img.scanLine(static_cast<int>(y)),
                            rgba.data() + static_cast<size_t>(y) * rowBytes, rowBytes);
            }
            return img;
        },
        [this, localPath](QImage img) {
            if (img.isNull()) {
                if (auto* shell = AppShellController::singletonSlot()) {
                    shell->showToast(QStringLiteral("保存当前帧失败"), QStringLiteral("error"));
                }
                emit captureCompleted(false, QStringLiteral("保存当前帧失败"));
                return;
            }
            if (auto* tc = TransferController::singletonSlot()) {
                tc->saveRawImageToFile(img, localPath);
            } else {
                img.save(localPath, "PNG");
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
    releaseSceneGraphTexturesAsync();
}

QSGNode* VideoPlayerItem::updatePaintNode(QSGNode* oldNode, UpdatePaintNodeData* /*data*/) {
    std::shared_ptr<const DecodedVideoFrame> frame;
    uint64_t gen = 0;
    {
        std::lock_guard<std::mutex> lk(m_frameMu);
        frame = m_latestFrame;
        gen = m_frameGen;
    }

    auto* root = static_cast<VideoRootNode*>(oldNode);
    if (!frame || width() <= 0.0 || height() <= 0.0) {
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
    const bool canUseNv12Rhi =
        useRhi && win->rhi()->isTextureFormatSupported(QRhiTexture::R8) &&
        win->rhi()->isTextureFormatSupported(QRhiTexture::RG8);

    if (canUseNv12Rhi && frame->format == VideoFrameFormat::Nv12 && !frame->plane0.empty() &&
        !frame->plane1.empty()) {
        if (root->nv12Node == nullptr) {
            root->nv12Node = new VideoNv12RhiNode();
            root->nv12Node->texY = std::make_shared<ReusableVideoPlaneTexture>(QRhiTexture::R8);
            root->nv12Node->texUV = std::make_shared<ReusableVideoPlaneTexture>(QRhiTexture::RG8);
            m_liveTexY = root->nv12Node->texY;
            m_liveTexUV = root->nv12Node->texUV;
        }
        root->nv12Node->texY->clearRetired();
        root->nv12Node->texUV->clearRetired();
        root->nv12Node->texY->setPendingPlane(
            frame, frame->plane0.data(),
            QSize(static_cast<int>(frame->width), static_cast<int>(frame->height)), frame->stride0,
            gen);
        root->nv12Node->texUV->setPendingPlane(
            frame, frame->plane1.data(),
            QSize(static_cast<int>(frame->width / 2), static_cast<int>(frame->height / 2)),
            frame->stride1, gen);
        root->nv12Node->setQuadRect(targetRect, frame->displayRotationDeg);
        root->nv12Node->syncMaterial(root->nv12Node->texY.get(), root->nv12Node->texUV.get(),
                                     m_grayscale, frame->colorMatrix, frame->colorFullRange,
                                     frame->hdrTransfer, frame->colorPrimaries,
                                     /*forceDirty=*/true);
        root->setActiveChild(root->nv12Node);
        return root;
    }

    if (useRhi && frame->format == VideoFrameFormat::Rgba8Premul && !frame->plane0.empty() &&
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
            std::vector<uint8_t> rgba;
            uint32_t outW = 0, outH = 0;
            if (VideoDecoderEngine::convertFrameToRgba8(*frame, false, false, 0, rgba, outW,
                                                        outH) &&
                !rgba.empty()) {
                QImage img(static_cast<int>(outW), static_cast<int>(outH), QImage::Format_RGBA8888);
                const size_t rowBytes = static_cast<size_t>(outW) * 4u;
                for (uint32_t y = 0; y < outH; ++y) {
                    std::memcpy(img.scanLine(static_cast<int>(y)),
                                rgba.data() + static_cast<size_t>(y) * rowBytes, rowBytes);
                }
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
