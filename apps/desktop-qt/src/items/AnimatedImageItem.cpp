#include "items/AnimatedImageItem.h"

#include <QColorSpace>
#include <QCoreApplication>
#include <QJsonDocument>
#include <QJsonObject>
#include <QMetaObject>
#include <QPointer>
#include <QQuickWindow>
#include <QRunnable>
#include <QSGSimpleTextureNode>
#include <QSGTexture>
#include <QThreadPool>

#include <algorithm>
#include <limits>

#include "miaopic_ffi.h"
#include "providers/MediaRegistry.h"

namespace miaopic {
namespace {

struct AnimVecCleanup {
    uint8_t* ptr = nullptr;
    uintptr_t len = 0;
    uintptr_t cap = 0;
};

void freeAnimVec(void* info) {
    auto* c = static_cast<AnimVecCleanup*>(info);
    if (!c) return;
    miaopic_ffi_rgba_vec_free(c->ptr, c->len, (c->cap > 0) ? c->cap : c->len);
    delete c;
}

QThreadPool* resolveAnimPool() {
    auto* reg = MediaRegistry::globalInstance();
    return (reg && reg->decodePool()) ? reg->decodePool() : QThreadPool::globalInstance();
}

QImage takeAnimFrameZeroCopy(MiaoFfiAnimFrameResult& res) {
    const uint64_t expected =
        static_cast<uint64_t>(res.width) * static_cast<uint64_t>(res.height) * 4ULL;
    if (res.status.code != MiaoFfiErrorCode_Ok || res.is_eof || !res.rgba_ptr || res.width == 0 ||
        res.height == 0 || res.width > static_cast<uint32_t>(std::numeric_limits<int>::max() / 4) ||
        res.height > static_cast<uint32_t>(std::numeric_limits<int>::max()) ||
        static_cast<uint64_t>(res.rgba_len) < expected) {
        return {};
    }
    auto* cleanup = new AnimVecCleanup{res.rgba_ptr, res.rgba_len, res.rgba_cap};
    const QImage::Format fmt =
        res.premultiplied ? QImage::Format_RGBA8888_Premultiplied : QImage::Format_RGBA8888;
    QImage img(res.rgba_ptr, static_cast<int>(res.width), static_cast<int>(res.height),
               static_cast<qsizetype>(res.width) * 4, fmt, &freeAnimVec, cleanup);
    res.rgba_ptr = nullptr;
    res.rgba_len = 0;
    res.rgba_cap = 0;
    if (img.isNull()) {
        freeAnimVec(cleanup);
        return {};
    }
    img.setColorSpace(QColorSpace::SRgb);
    return img;
}

class AnimTextureNode final : public QSGSimpleTextureNode {
public:
    AnimTextureNode() {
        setOwnsTexture(false);
        setFiltering(QSGTexture::Linear);
    }
    std::unique_ptr<QSGTexture> tex;
    uint64_t gen = 0;
};

}  // namespace

AnimatedImageItem::SharedStream::~SharedStream() {
    std::lock_guard<std::mutex> lock(mu);
    if (handle) {
        miaopic_anim_close(handle);
        handle = nullptr;
    }
}

AnimatedImageItem::AnimatedImageItem(QQuickItem* parent) : QQuickItem(parent) {
    setFlag(ItemHasContents, true);
    m_frameTimer.setSingleShot(true);
    connect(&m_frameTimer, &QTimer::timeout, this, &AnimatedImageItem::onFrameTimer);
}

AnimatedImageItem::~AnimatedImageItem() { resetSession(); }

void AnimatedImageItem::setSourcePath(const QString& path) {
    if (m_sourcePath == path) return;
    m_sourcePath = path;
    emit sourceChanged();
    if (m_active) {
        startProbeAndOpen();
    } else {
        prepareForSwitch();
    }
}

void AnimatedImageItem::setActive(bool active) {
    if (m_active == active) return;
    m_active = active;
    emit activeChanged();
    if (!m_active) {
        prepareForSwitch();
    } else {
        startProbeAndOpen();
    }
}

void AnimatedImageItem::setPlaying(bool playing) {
    if (m_playing == playing) return;
    m_playing = playing;
    emit playbackChanged();
    if (!m_animated || !m_stream) return;
    if (m_playing) {
        m_status = QStringLiteral("playing");
        emit stateChanged();
        if (!m_frameTimer.isActive()) onFrameTimer();
    } else {
        m_frameTimer.stop();
        m_status = QStringLiteral("paused");
        emit stateChanged();
    }
}

void AnimatedImageItem::setMaxEdge(int edge) {
    const int clamped = std::clamp(edge, 0, 4096);
    if (m_maxEdge == clamped) return;
    m_maxEdge = clamped;
    emit sourceChanged();
}

void AnimatedImageItem::togglePlay() { setPlaying(!m_playing); }

void AnimatedImageItem::stepNext() {
    if (!m_animated || !m_stream) return;
    if (m_playing) setPlaying(false);
    if (!m_prefetchedImage.isNull()) {
        QImage next = std::move(m_prefetchedImage);
        commitDisplayFrame(std::move(next), m_prefetchedFrame, m_prefetchedCount, m_prefetchedDelayMs);
        requestNextFrame(false);
    } else if (!m_decodeInFlight) {
        requestNextFrame(true);
    }
}

void AnimatedImageItem::prepareForSwitch() {
    resetSession();
    m_status = QStringLiteral("idle");
    m_animated = false;
    m_currentFrame = 0;
    m_frameCount = 0;
    emit stateChanged();
    emit frameChanged();
    update();
}

void AnimatedImageItem::resetSession() {
    ++m_sessionSeq;
    m_frameTimer.stop();
    if (m_cancelToken) {
        m_cancelToken->store(true, std::memory_order_relaxed);
        m_cancelToken.reset();
    }
    m_stream.reset();
    m_currentImage = QImage();
    m_prefetchedImage = QImage();
    m_decodeInFlight = false;
    // 单调递增纹理代数，杜绝隐藏态旧 AnimTextureNode 存活时新图首帧复用旧纹理闪帧
    ++m_textureGen;
}

void AnimatedImageItem::startProbeAndOpen() {
    resetSession();
    m_animated = false;
    m_currentFrame = 0;
    m_frameCount = 0;

    if (!m_active || m_sourcePath.trimmed().isEmpty()) {
        m_status = QStringLiteral("idle");
        emit stateChanged();
        update();
        return;
    }

    m_status = QStringLiteral("probing");
    emit stateChanged();

    const uint64_t seq = m_sessionSeq;
    const QString path = m_sourcePath;
    const uint32_t maxEdge = static_cast<uint32_t>(std::max(0, m_maxEdge));
    m_cancelToken = std::make_shared<std::atomic_bool>(false);
    QPointer<AnimatedImageItem> self(this);

    resolveAnimPool()->start(
        QRunnable::create([self, seq, path, maxEdge, cancel = m_cancelToken]() {
            if (cancel->load(std::memory_order_relaxed)) return;
            const QByteArray pathUtf8 = path.toUtf8();
            MiaoFfiResult probe = miaopic_anim_probe(pathUtf8.constData());
            bool isAnim = false;
            int probedFrames = 0;
            if (probe.code == MiaoFfiErrorCode_Ok && probe.payload_json) {
                const QJsonObject obj = QJsonDocument::fromJson(QByteArray(probe.payload_json)).object();
                isAnim = obj.value(QStringLiteral("animated")).toBool(false);
                probedFrames = obj.value(QStringLiteral("frameCount")).toInt(0);
            }
            miaopic_ffi_result_free(probe);

            std::shared_ptr<SharedStream> stream;
            QImage firstImg;
            int firstIdx = 0;
            int firstCount = probedFrames;
            int firstDelay = 100;

            if (isAnim && !cancel->load(std::memory_order_relaxed)) {
                MiaoAnimHandle* rawHandle = nullptr;
                MiaoFfiResult openRes = miaopic_anim_open(pathUtf8.constData(), maxEdge, &rawHandle);
                const bool opened = (openRes.code == MiaoFfiErrorCode_Ok && rawHandle != nullptr);
                miaopic_ffi_result_free(openRes);
                if (opened) {
                    stream = std::make_shared<SharedStream>();
                    stream->handle = rawHandle;
                    MiaoFfiAnimFrameResult f0 = miaopic_anim_next_frame(rawHandle);
                    firstImg = takeAnimFrameZeroCopy(f0);
                    firstIdx = static_cast<int>(f0.frame_index);
                    if (f0.frame_count > 0) firstCount = static_cast<int>(f0.frame_count);
                    firstDelay = std::max(16, static_cast<int>(f0.delay_ms));
                    miaopic_ffi_anim_frame_free(f0);
                }
            }

            if (QObject* app = QCoreApplication::instance()) {
                QMetaObject::invokeMethod(
                    app,
                    [self, seq, isAnim, stream, firstImg = std::move(firstImg), firstIdx, firstCount, firstDelay]() mutable {
                        if (!self || seq != self->m_sessionSeq || !self->m_active) return;
                        if (!isAnim || !stream || firstImg.isNull()) {
                            self->m_animated = false;
                            self->m_status = QStringLiteral("static");
                            emit self->stateChanged();
                            return;
                        }
                        self->m_stream = std::move(stream);
                        self->m_animated = true;
                        self->m_status = self->m_playing ? QStringLiteral("playing") : QStringLiteral("paused");
                        self->commitDisplayFrame(std::move(firstImg), firstIdx, firstCount, firstDelay);
                        if (self->m_playing) {
                            self->m_frameTimer.start(firstDelay);
                        }
                        self->requestNextFrame(false);
                    },
                    Qt::QueuedConnection);
            }
        }),
        2);
}

void AnimatedImageItem::requestNextFrame(bool immediateDisplay) {
    if (!m_active || !m_stream || m_decodeInFlight) return;
    m_decodeInFlight = true;
    const uint64_t seq = m_sessionSeq;
    auto stream = m_stream;
    auto cancel = m_cancelToken;
    QPointer<AnimatedImageItem> self(this);

    resolveAnimPool()->start(
        QRunnable::create([self, seq, stream, cancel, immediateDisplay]() {
            if (cancel && cancel->load(std::memory_order_relaxed)) return;
            QImage nextImg;
            int frameIdx = 0;
            int frameCount = 0;
            int delayMs = 100;

            {
                std::lock_guard<std::mutex> lock(stream->mu);
                if (!stream->handle) return;
                MiaoFfiAnimFrameResult res = miaopic_anim_next_frame(stream->handle);
                if (res.status.code == MiaoFfiErrorCode_Ok && res.is_eof) {
                    miaopic_ffi_anim_frame_free(res);
                    MiaoFfiResult r = miaopic_anim_reset(stream->handle);
                    const bool ok = (r.code == MiaoFfiErrorCode_Ok);
                    miaopic_ffi_result_free(r);
                    if (ok) {
                        res = miaopic_anim_next_frame(stream->handle);
                    } else {
                        return;
                    }
                }
                nextImg = takeAnimFrameZeroCopy(res);
                frameIdx = static_cast<int>(res.frame_index);
                frameCount = static_cast<int>(res.frame_count);
                delayMs = std::max(16, static_cast<int>(res.delay_ms));
                miaopic_ffi_anim_frame_free(res);
            }

            if (QObject* app = QCoreApplication::instance()) {
                QMetaObject::invokeMethod(
                    app,
                    [self, seq, immediateDisplay, nextImg = std::move(nextImg), frameIdx, frameCount, delayMs]() mutable {
                        if (!self || seq != self->m_sessionSeq || !self->m_active) return;
                        self->m_decodeInFlight = false;
                        if (nextImg.isNull()) return;
                        if (immediateDisplay) {
                            self->commitDisplayFrame(std::move(nextImg), frameIdx, frameCount, delayMs);
                            if (self->m_playing) {
                                self->m_frameTimer.start(delayMs);
                                self->requestNextFrame(false);
                            }
                        } else {
                            self->m_prefetchedImage = std::move(nextImg);
                            self->m_prefetchedFrame = frameIdx;
                            self->m_prefetchedCount = frameCount;
                            self->m_prefetchedDelayMs = delayMs;
                            if (self->m_playing && !self->m_frameTimer.isActive()) {
                                self->onFrameTimer();
                            }
                        }
                    },
                    Qt::QueuedConnection);
            }
        }),
        1);
}

void AnimatedImageItem::onFrameTimer() {
    if (!m_active || !m_playing || !m_animated || !m_stream) return;
    if (!m_prefetchedImage.isNull()) {
        QImage next = std::move(m_prefetchedImage);
        const int delay = m_prefetchedDelayMs;
        commitDisplayFrame(std::move(next), m_prefetchedFrame, m_prefetchedCount, delay);
        m_frameTimer.start(delay);
        requestNextFrame(false);
    } else if (!m_decodeInFlight) {
        requestNextFrame(true);
    }
}

void AnimatedImageItem::commitDisplayFrame(QImage img, int frameIndex, int frameCount, int delayMs) {
    Q_UNUSED(delayMs);
    m_currentImage = std::move(img);
    ++m_textureGen;
    m_currentFrame = frameIndex;
    if (frameCount > 0) m_frameCount = frameCount;
    else if (frameIndex + 1 > m_frameCount) m_frameCount = frameIndex + 1;
    emit stateChanged();
    emit frameChanged();
    update();
}

void AnimatedImageItem::releaseResources() { resetSession(); }

QSGNode* AnimatedImageItem::updatePaintNode(QSGNode* oldNode, UpdatePaintNodeData* data) {
    Q_UNUSED(data);
    QQuickWindow* win = window();
    if (!m_active || !m_animated || m_currentImage.isNull() || !win || width() <= 0.0 || height() <= 0.0) {
        delete oldNode;
        return nullptr;
    }
    auto* node = oldNode ? static_cast<AnimTextureNode*>(oldNode) : new AnimTextureNode();
    if (!node->tex || node->gen != m_textureGen) {
        node->tex.reset(win->createTextureFromImage(m_currentImage));
        node->gen = m_textureGen;
    }
    if (!node->tex) return node;
    node->setTexture(node->tex.get());
    node->setRect(QRectF(0.0, 0.0, width(), height()));
    return node;
}

}  // namespace miaopic
