#include "items/AnimatedImageItem.h"

#include <QCoreApplication>
#include <QJsonDocument>
#include <QJsonObject>
#include <QMetaObject>
#include <QPoint>
#include <QPointer>
#include <QQuickWindow>
#include <QRunnable>
#include <QSGSimpleTextureNode>
#include <QSGTexture>
#include <QThreadPool>
#include <rhi/qrhi.h>

#include <algorithm>
#include <vector>

#include "miaopic_ffi.h"
#include "providers/MediaImageProvider.h"
#include "providers/MediaRegistry.h"
#include "rendering/SGGrayscaleTextureMaterial.h"

namespace miaopic {

namespace {

qint64 nextAnimTextureKey() noexcept {
    static std::atomic<qint64> s_nextKey{1};
    return s_nextKey.fetch_add(1, std::memory_order_relaxed);
}

}  // namespace

/// 复用单张 `QRhiTexture`（RGBA8 预乘）按帧原地上传的动图 `QSGTexture` 封装：
/// 同尺寸帧播放零 GPU 纹理分配/释放抖动，仅在帧尺寸变化或切图时重建纹理。
class ReusableAnimRhiTexture final : public QSGTexture {
public:
    ReusableAnimRhiTexture() : m_comparisonKey(nextAnimTextureKey()) {
        setFiltering(QSGTexture::Linear);
        setMipmapFiltering(QSGTexture::None);
        setHorizontalWrapMode(QSGTexture::ClampToEdge);
        setVerticalWrapMode(QSGTexture::ClampToEdge);
    }

    ~ReusableAnimRhiTexture() override { releaseRhiResources(); }

    void setFrameImage(const QImage& img, uint64_t generation) {
        if (img.isNull() || img.size().isEmpty()) return;
        if (m_rhiTexture && m_uploadedGen == generation && m_rhiTexture->pixelSize() == img.size()) {
            return;
        }
        m_pendingImage = (img.format() == QImage::Format_RGBA8888_Premultiplied)
                             ? img
                             : img.convertToFormat(QImage::Format_RGBA8888_Premultiplied);
        m_pendingGen = generation;
        m_size = m_pendingImage.size();
    }

    [[nodiscard]] bool hasPendingFrame() const noexcept { return !m_pendingImage.isNull(); }

    void clearRetired() { m_retiredTextures.clear(); }

    void releaseRhiResources() {
        m_rhiTexture.reset();
        m_retiredTextures.clear();
        m_pendingImage = QImage();
        m_size = {};
        m_pendingGen = 0;
        m_uploadedGen = 0;
        m_comparisonKey = nextAnimTextureKey();
    }

    [[nodiscard]] qint64 comparisonKey() const override { return m_comparisonKey; }
    [[nodiscard]] QRhiTexture* rhiTexture() const override { return m_rhiTexture.get(); }
    [[nodiscard]] QSize textureSize() const override { return m_size; }
    [[nodiscard]] bool hasAlphaChannel() const override { return true; }
    [[nodiscard]] bool hasMipmaps() const override { return false; }

    void commitTextureOperations(QRhi* rhi, QRhiResourceUpdateBatch* resourceUpdates) override {
        if (rhi == nullptr || resourceUpdates == nullptr) return;
        if (m_pendingImage.isNull() || m_pendingImage.size().isEmpty()) {
            if (!m_rhiTexture) {
                m_rhiTexture.reset(
                    rhi->newTexture(QRhiTexture::RGBA8, QSize(1, 1), 1, QRhiTexture::Flags{}));
                if (m_rhiTexture && m_rhiTexture->create()) {
                    static const QByteArray kZero4(4, '\0');
                    QRhiTextureSubresourceUploadDescription desc(kZero4);
                    desc.setSourceSize(QSize(1, 1));
                    desc.setDestinationTopLeft(QPoint(0, 0));
                    desc.setDataStride(4u);
                    resourceUpdates->uploadTexture(m_rhiTexture.get(),
                                                   QRhiTextureUploadEntry(0, 0, desc));
                    m_size = QSize(1, 1);
                    m_comparisonKey = nextAnimTextureKey();
                } else {
                    m_rhiTexture.reset();
                }
            }
            return;
        }
        if (m_rhiTexture && m_uploadedGen == m_pendingGen &&
            m_rhiTexture->pixelSize() == m_pendingImage.size()) {
            m_pendingImage = QImage();
            return;
        }

        const QSize imgSize = m_pendingImage.size();
        if (!m_rhiTexture || m_rhiTexture->pixelSize() != imgSize) {
            std::unique_ptr<QRhiTexture> nextTex(
                rhi->newTexture(QRhiTexture::RGBA8, imgSize, 1, QRhiTexture::Flags{}));
            if (!nextTex || !nextTex->create()) {
                m_pendingImage = QImage();
                return;
            }
            if (m_rhiTexture) {
                m_retiredTextures.push_back(std::move(m_rhiTexture));
            }
            m_rhiTexture = std::move(nextTex);
            m_size = imgSize;
            m_comparisonKey = nextAnimTextureKey();
        }

        QRhiTextureSubresourceUploadDescription desc(m_pendingImage);
        desc.setDestinationTopLeft(QPoint(0, 0));
        resourceUpdates->uploadTexture(m_rhiTexture.get(), QRhiTextureUploadEntry(0, 0, desc));
        m_uploadedGen = m_pendingGen;
        m_pendingImage = QImage();
    }

private:
    QImage m_pendingImage;
    QSize m_size;
    uint64_t m_pendingGen = 0;
    uint64_t m_uploadedGen = 0;
    std::unique_ptr<QRhiTexture> m_rhiTexture;
    std::vector<std::unique_ptr<QRhiTexture>> m_retiredTextures;
    qint64 m_comparisonKey = 0;
};

namespace {

QThreadPool* resolveAnimPool() {
    auto* reg = MediaRegistry::globalInstance();
    return (reg && reg->decodePool()) ? reg->decodePool() : QThreadPool::globalInstance();
}

QImage takeAnimFrameZeroCopy(MiaoFfiAnimFrameResult& res) {
    if (res.status.code != MiaoFfiErrorCode_Ok || res.is_eof) return {};
    return wrapRustRgba8Image(res.rgba_ptr, res.rgba_len, res.rgba_cap, res.width, res.height,
                              res.premultiplied);
}

class AnimRhiQuadNode final : public SGGrayscaleQuadNode {
public:
    AnimRhiQuadNode() { setFlag(QSGNode::OwnedByParent, false); }
    ~AnimRhiQuadNode() override {
        if (rhiTex) rhiTex->releaseRhiResources();
    }
    std::shared_ptr<ReusableAnimRhiTexture> rhiTex;
    uint64_t gen = 0;
};

class AnimFallbackTextureNode final : public QSGSimpleTextureNode {
public:
    AnimFallbackTextureNode() {
        setFlag(QSGNode::OwnedByParent, false);
        setOwnsTexture(false);
        setFiltering(QSGTexture::Linear);
    }
    ~AnimFallbackTextureNode() override { setTexture(nullptr); }
    std::unique_ptr<QSGTexture> fallbackTex;
    uint64_t gen = 0;
    bool grayscale = false;
};

class AnimRootNode final : public QSGNode {
public:
    ~AnimRootNode() override { clearChildren(); }

    void clearChildren() {
        if (rhiNode) {
            removeChildNode(rhiNode.get());
            rhiNode.reset();
        }
        if (fallbackNode) {
            removeChildNode(fallbackNode.get());
            fallbackNode.reset();
        }
    }

    std::unique_ptr<AnimRhiQuadNode> rhiNode;
    std::unique_ptr<AnimFallbackTextureNode> fallbackNode;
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
    // Windows 默认 CoarseTimer 分辨率仅 15.6ms，导致 24/30/50/60fps 动图明显掉速；切换高精度定时器
    m_frameTimer.setTimerType(Qt::PreciseTimer);
    connect(&m_frameTimer, &QTimer::timeout, this, &AnimatedImageItem::onFrameTimer);
}

AnimatedImageItem::~AnimatedImageItem() {
    QObject::disconnect(m_winVisibleConn);
    QObject::disconnect(m_winVisibilityConn);
    resetSession();
}

void AnimatedImageItem::itemChange(ItemChange change, const ItemChangeData& value) {
    QQuickItem::itemChange(change, value);
    if (change == ItemSceneChange) {
        bindWindowVisibility(value.window);
    }
}

void AnimatedImageItem::bindWindowVisibility(QQuickWindow* win) {
    QObject::disconnect(m_winVisibleConn);
    QObject::disconnect(m_winVisibilityConn);
    if (win == nullptr) {
        m_frameTimer.stop();
        return;
    }
    auto syncPlaybackWithWindow = [this]() {
        if (!isWindowActivelyShown()) {
            m_frameTimer.stop();
        } else if (m_active && m_playing && m_animated && m_stream && !m_frameTimer.isActive() &&
                   !m_decodeInFlight) {
            onFrameTimer();
        }
    };
    m_winVisibleConn = QObject::connect(win, &QWindow::visibleChanged, this, syncPlaybackWithWindow);
    m_winVisibilityConn =
        QObject::connect(win, &QWindow::visibilityChanged, this, syncPlaybackWithWindow);
    syncPlaybackWithWindow();
}

bool AnimatedImageItem::isWindowActivelyShown() const noexcept {
    QQuickWindow* win = window();
    if (win == nullptr) return true;
    return win->isVisible() && win->visibility() != QWindow::Minimized;
}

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
    if (m_active && !m_sourcePath.trimmed().isEmpty()) {
        startProbeAndOpen();
    }
}

void AnimatedImageItem::setGrayscale(bool grayscale) {
    if (m_grayscale == grayscale) return;
    m_grayscale = grayscale;
    emit renderParamsChanged();
    update();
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
    const bool recoverErrorPlay = (m_status == QStringLiteral("error") && !m_playing);
    resetSession();
    releaseSceneGraphTextureAsync();
    if (recoverErrorPlay) {
        m_playing = true;
        emit playbackChanged();
    }
    m_status = QStringLiteral("idle");
    m_animated = false;
    m_currentFrame = 0;
    m_frameCount = 0;
    emit stateChanged();
    emit frameChanged();
    update();
}

void AnimatedImageItem::releaseSceneGraphTextureAsync() {
    auto weakTex = m_liveRhiTex;
    if (weakTex.expired()) return;
    if (QQuickWindow* win = window()) {
        win->scheduleRenderJob(
            QRunnable::create([weakTex]() {
                if (auto tex = weakTex.lock(); tex && !tex->hasPendingFrame()) {
                    tex->releaseRhiResources();
                }
            }),
            QQuickWindow::BeforeSynchronizingStage);
        win->update();
    }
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
    const bool recoverErrorPlay = (m_status == QStringLiteral("error") && !m_playing);
    resetSession();
    if (recoverErrorPlay) {
        m_playing = true;
        emit playbackChanged();
    }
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
            const bool cancelled = (cancel && cancel->load(std::memory_order_relaxed));
            QImage nextImg;
            int frameIdx = 0;
            int frameCount = 0;
            int delayMs = 100;

            if (!cancelled) {
                std::lock_guard<std::mutex> lock(stream->mu);
                if (stream->handle) {
                    MiaoFfiAnimFrameResult res = miaopic_anim_next_frame(stream->handle);
                    bool haveRes = true;
                    if (res.status.code == MiaoFfiErrorCode_Ok && res.is_eof) {
                        miaopic_ffi_anim_frame_free(res);
                        MiaoFfiResult r = miaopic_anim_reset(stream->handle);
                        const bool ok = (r.code == MiaoFfiErrorCode_Ok);
                        miaopic_ffi_result_free(r);
                        if (ok) {
                            res = miaopic_anim_next_frame(stream->handle);
                        } else {
                            haveRes = false;
                        }
                    }
                    if (haveRes) {
                        nextImg = takeAnimFrameZeroCopy(res);
                        frameIdx = static_cast<int>(res.frame_index);
                        frameCount = static_cast<int>(res.frame_count);
                        delayMs = std::max(16, static_cast<int>(res.delay_ms));
                        miaopic_ffi_anim_frame_free(res);
                    }
                }
            }

            if (QObject* app = QCoreApplication::instance()) {
                QMetaObject::invokeMethod(
                    app,
                    [self, seq, cancelled, immediateDisplay, nextImg = std::move(nextImg), frameIdx, frameCount, delayMs]() mutable {
                        if (!self || seq != self->m_sessionSeq || !self->m_active) return;
                        self->m_decodeInFlight = false;
                        if (cancelled) return;
                        if (nextImg.isNull()) {
                            // 帧解码失败或流异常中断：退出 playing 状态并进入 error，避免静默冻结而 UI 仍显示播放中
                            self->m_frameTimer.stop();
                            const bool wasPlaying = self->m_playing;
                            self->m_playing = false;
                            const bool statusChanged = (self->m_status != QStringLiteral("error"));
                            self->m_status = QStringLiteral("error");
                            if (wasPlaying) emit self->playbackChanged();
                            if (statusChanged) emit self->stateChanged();
                            return;
                        }
                        if (immediateDisplay) {
                            self->commitDisplayFrame(std::move(nextImg), frameIdx, frameCount, delayMs);
                            if (self->m_playing && self->isWindowActivelyShown()) {
                                self->m_frameTimer.start(delayMs);
                                self->requestNextFrame(false);
                            }
                        } else {
                            self->m_prefetchedImage = std::move(nextImg);
                            self->m_prefetchedFrame = frameIdx;
                            self->m_prefetchedCount = frameCount;
                            self->m_prefetchedDelayMs = delayMs;
                            if (self->m_playing && self->isWindowActivelyShown() &&
                                !self->m_frameTimer.isActive()) {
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
    if (!m_active || !m_playing || !m_animated || !m_stream || !isWindowActivelyShown()) {
        m_frameTimer.stop();
        return;
    }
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

void AnimatedImageItem::releaseResources() {
    // 场景图重建或最小化时仅异步释放 GPU RHI 纹理，保留解码会话与当前 CPU 帧，
    // 恢复可见后 updatePaintNode(nullptr) 立即重建纹理并继续播放，避免永久黑屏
    releaseSceneGraphTextureAsync();
    if (!m_active) {
        resetSession();
        m_status = QStringLiteral("idle");
        m_animated = false;
        m_currentFrame = 0;
        m_frameCount = 0;
        emit stateChanged();
        emit frameChanged();
    }
}

QSGNode* AnimatedImageItem::updatePaintNode(QSGNode* oldNode, UpdatePaintNodeData* data) {
    Q_UNUSED(data);
    QQuickWindow* win = window();
    if (!m_active || !m_animated || m_currentImage.isNull() || !win || width() <= 0.0 || height() <= 0.0) {
        delete oldNode;
        return nullptr;
    }
    auto* root = oldNode ? static_cast<AnimRootNode*>(oldNode) : new AnimRootNode();
    const QRectF bounds(0.0, 0.0, width(), height());
    if (win->rhi() != nullptr) {
        if (root->fallbackNode) {
            root->removeChildNode(root->fallbackNode.get());
            root->fallbackNode.reset();
        }
        if (!root->rhiNode) {
            root->rhiNode = std::make_unique<AnimRhiQuadNode>();
            root->appendChildNode(root->rhiNode.get());
        }
        auto* node = root->rhiNode.get();
        const bool createdTex = !node->rhiTex;
        if (createdTex) {
            node->rhiTex = std::make_shared<ReusableAnimRhiTexture>();
        }
        m_liveRhiTex = node->rhiTex;
        const bool frameUpdated =
            createdTex || (node->rhiTex->rhiTexture() == nullptr) || (node->gen != m_textureGen);
        if (frameUpdated) {
            const QSize prevSize = node->rhiTex->textureSize();
            const bool willResize = !prevSize.isEmpty() && prevSize != m_currentImage.size();
            node->rhiTex->setFrameImage(m_currentImage, m_textureGen);
            node->gen = m_textureGen;
            if (willResize) {
                std::weak_ptr<ReusableAnimRhiTexture> weakTex = node->rhiTex;
                win->scheduleRenderJob(
                    QRunnable::create([weakTex]() {
                        if (auto tex = weakTex.lock()) tex->clearRetired();
                    }),
                    QQuickWindow::AfterRenderingStage);
            }
        }
        node->setQuadRect(bounds);
        // 新帧到达时对同纹理指针强制标脏 DirtyMaterial 以触发原地 uploadTexture；
        // 仅切换灰度时零纹理上传、零 CPU 拷贝，仅更新片元着色器 uniform
        node->syncMaterial(node->rhiTex.get(), m_grayscale, frameUpdated);
    } else {
        // 软件/无 RHI 渲染后端保留 CPU 灰度回退路径
        if (root->rhiNode) {
            root->removeChildNode(root->rhiNode.get());
            root->rhiNode.reset();
        }
        if (!root->fallbackNode) {
            root->fallbackNode = std::make_unique<AnimFallbackTextureNode>();
            root->appendChildNode(root->fallbackNode.get());
        }
        auto* node = root->fallbackNode.get();
        if (!node->fallbackTex || node->gen != m_textureGen || node->grayscale != m_grayscale) {
            const QImage grayImg = m_grayscale ? toGrayscaleRgba8(m_currentImage) : QImage();
            const QImage& uploadImg = m_grayscale ? grayImg : m_currentImage;
            std::unique_ptr<QSGTexture> nextTex(win->createTextureFromImage(uploadImg));
            if (!nextTex) {
                delete root;
                return nullptr;
            }
            node->setTexture(nextTex.get());
            node->fallbackTex = std::move(nextTex);
            node->gen = m_textureGen;
            node->grayscale = m_grayscale;
        }
        if (!node->fallbackTex) {
            delete root;
            return nullptr;
        }
        node->setTexture(node->fallbackTex.get());
        node->setRect(bounds);
    }
    return root;
}

}  // namespace miaopic
