#include "items/TiledImageItem.h"

#include <QScreen>

#include <QCoreApplication>
#include <QMetaObject>
#include <QPointer>
#include <QQuickWindow>
#include <QRunnable>
#include <QSGNode>
#include <QSGSimpleTextureNode>
#include <QSGTexture>
#include <QThreadPool>

#include <algorithm>
#include <cmath>
#include <vector>

#include "miaopic_ffi.h"
#include "providers/MediaImageProvider.h"
#include "providers/MediaRegistry.h"
#include "rendering/SGGrayscaleTextureMaterial.h"

namespace miaopic {
class TiledRootNode;

struct TiledGpuState {
    struct TileGpuSlot {
        std::unique_ptr<SGGrayscaleQuadNode> rhiNode;
        std::unique_ptr<QSGSimpleTextureNode> fallbackNode;
        std::unique_ptr<QSGTexture> tex;
        uint64_t gen = 0;
        bool uploadedGrayscale = false;
    };

    TiledRootNode* ownerNode = nullptr;
    std::unique_ptr<SGGrayscaleQuadNode> overviewRhiNode;
    std::unique_ptr<QSGSimpleTextureNode> overviewFallbackNode;
    std::unique_ptr<QSGTexture> overviewTex;
    uint64_t overviewGen = 0;
    bool overviewGrayscale = false;
    std::unordered_map<uint64_t, TileGpuSlot> tileSlots;

    void releaseAllOnRenderThread();
};

namespace {

QThreadPool* resolveDecodePool() {
    auto* reg = MediaRegistry::globalInstance();
    return (reg && reg->decodePool()) ? reg->decodePool() : QThreadPool::globalInstance();
}

QImage takeTileZeroCopy(MiaoFfiImageResult& res, int* outNatW = nullptr, int* outNatH = nullptr) {
    if (res.status.code != MiaoFfiErrorCode_Ok) return {};
    QImage img = wrapRustRgba8Image(res.rgba_ptr, res.rgba_len, res.rgba_cap, res.rgba_arc_ctx,
                                    res.width, res.height, res.premultiplied);
    if (img.isNull()) return {};
    if (outNatW && res.natural_width > 0) *outNatW = static_cast<int>(res.natural_width);
    if (outNatH && res.natural_height > 0) *outNatH = static_cast<int>(res.natural_height);
    return img;
}

void configureLinearTexture(QSGTexture* tex) {
    if (!tex) return;
    tex->setFiltering(QSGTexture::Linear);
    tex->setMipmapFiltering(QSGTexture::None);
    tex->setHorizontalWrapMode(QSGTexture::ClampToEdge);
    tex->setVerticalWrapMode(QSGTexture::ClampToEdge);
}

std::unique_ptr<SGGrayscaleQuadNode> makeRhiQuadNode() {
    auto node = std::make_unique<SGGrayscaleQuadNode>();
    node->setFlag(QSGNode::OwnedByParent, false);
    return node;
}

std::unique_ptr<QSGSimpleTextureNode> makeFallbackTexNode() {
    auto node = std::make_unique<QSGSimpleTextureNode>();
    node->setFlag(QSGNode::OwnedByParent, false);
    node->setOwnsTexture(false);
    node->setFiltering(QSGTexture::Linear);
    return node;
}

}  // namespace

class TiledRootNode final : public QSGNode {
public:
    TiledRootNode() : state(std::make_shared<TiledGpuState>()) { state->ownerNode = this; }

    ~TiledRootNode() override {
        if (state) {
            state->releaseAllOnRenderThread();
            state->ownerNode = nullptr;
        }
    }

    void removeSlotNodes(TiledGpuState::TileGpuSlot& slot) {
        if (slot.rhiNode) {
            removeChildNode(slot.rhiNode.get());
            slot.rhiNode.reset();
        }
        if (slot.fallbackNode) {
            removeChildNode(slot.fallbackNode.get());
            slot.fallbackNode.reset();
        }
    }

    bool syncOverview(QQuickWindow* win, const QImage& img, uint64_t gen, const QRectF& rect,
                      bool grayscale) {
        if (img.isNull() || !win || !state) return false;
        const bool useRhi = (win->rhi() != nullptr);
        const bool needUpload =
            !state->overviewTex || state->overviewGen != gen ||
            (!useRhi && state->overviewGrayscale != grayscale);
        if (needUpload) {
            const QImage grayImg = (!useRhi && grayscale) ? toGrayscaleRgba8(img) : QImage();
            const QImage& uploadImg = (!useRhi && grayscale) ? grayImg : img;
            std::unique_ptr<QSGTexture> nextTex(win->createTextureFromImage(uploadImg));
            if (!nextTex) {
                if (state->overviewRhiNode) {
                    removeChildNode(state->overviewRhiNode.get());
                    state->overviewRhiNode.reset();
                }
                if (state->overviewFallbackNode) {
                    removeChildNode(state->overviewFallbackNode.get());
                    state->overviewFallbackNode.reset();
                }
                state->overviewTex.reset();
                state->overviewGen = 0;
                return false;
            }
            configureLinearTexture(nextTex.get());
            state->overviewTex = std::move(nextTex);
            state->overviewGen = gen;
            state->overviewGrayscale = grayscale;
        }
        if (!state->overviewTex) return false;
        if (useRhi) {
            if (state->overviewFallbackNode) {
                removeChildNode(state->overviewFallbackNode.get());
                state->overviewFallbackNode.reset();
            }
            if (!state->overviewRhiNode) {
                state->overviewRhiNode = makeRhiQuadNode();
                prependChildNode(state->overviewRhiNode.get());
            }
            state->overviewRhiNode->syncMaterial(state->overviewTex.get(), grayscale, needUpload);
            state->overviewRhiNode->setQuadRect(rect);
        } else {
            if (state->overviewRhiNode) {
                removeChildNode(state->overviewRhiNode.get());
                state->overviewRhiNode.reset();
            }
            if (!state->overviewFallbackNode) {
                state->overviewFallbackNode = makeFallbackTexNode();
                prependChildNode(state->overviewFallbackNode.get());
            }
            state->overviewFallbackNode->setTexture(state->overviewTex.get());
            state->overviewFallbackNode->setRect(rect);
        }
        return true;
    }

    std::shared_ptr<TiledGpuState> state;
};

void TiledGpuState::releaseAllOnRenderThread() {
    for (auto& kv : tileSlots) {
        if (kv.second.rhiNode) {
            if (ownerNode) ownerNode->removeChildNode(kv.second.rhiNode.get());
            kv.second.rhiNode.reset();
        }
        if (kv.second.fallbackNode) {
            if (ownerNode) ownerNode->removeChildNode(kv.second.fallbackNode.get());
            kv.second.fallbackNode.reset();
        }
        kv.second.tex.reset();
    }
    tileSlots.clear();
    if (overviewRhiNode) {
        if (ownerNode) ownerNode->removeChildNode(overviewRhiNode.get());
        overviewRhiNode.reset();
    }
    if (overviewFallbackNode) {
        if (ownerNode) ownerNode->removeChildNode(overviewFallbackNode.get());
        overviewFallbackNode.reset();
    }
    overviewTex.reset();
    overviewGen = 0;
    overviewGrayscale = false;
}

TiledImageItem::TiledImageItem(QQuickItem* parent)
    : QQuickItem(parent), m_sessionIdleTimer(this) {
    setFlag(ItemHasContents, true);
    m_sessionIdleTimer.setSingleShot(true);
    m_sessionIdleTimer.setInterval(10'000);
    connect(&m_sessionIdleTimer, &QTimer::timeout, this, [this]() {
        if (m_tiles.empty() && m_inFlightTiles.empty()) {
            miaopic_media_clear_tile_cache();
        }
    });
}
TiledImageItem::~TiledImageItem() { cancelAllInFlight(); clearAllData(true); }

void TiledImageItem::setSourcePath(const QString& path) {
    if (m_sourcePath == path) return;
    m_sourcePath = path; emit sourceChanged();
    if (m_active) startOverviewLoad(); else prepareForSwitch();
}

void TiledImageItem::setActive(bool active) {
    if (m_active == active) return;
    m_active = active; emit activeChanged();
    if (!m_active) prepareForSwitch(); else startOverviewLoad();
}

void TiledImageItem::setNaturalWidth(int w) {
    const int clamped = std::max(0, w);
    if (m_naturalWidth == clamped) return;
    m_naturalWidth = clamped; emit sourceChanged();
    if (m_active) scheduleVisibleTilesDeferred();
}

void TiledImageItem::setNaturalHeight(int h) {
    const int clamped = std::max(0, h);
    if (m_naturalHeight == clamped) return;
    m_naturalHeight = clamped; emit sourceChanged();
    if (m_active) scheduleVisibleTilesDeferred();
}

void TiledImageItem::setVisibleRect(const QRectF& rect) {
    if (m_visibleRect == rect) return;
    m_visibleRect = rect; emit viewportChanged();
    if (m_active && m_status == QStringLiteral("ready")) scheduleVisibleTilesDeferred();
}

void TiledImageItem::setGrayscale(bool grayscale) {
    if (m_grayscale == grayscale) return;
    m_grayscale = grayscale;
    emit renderParamsChanged();
    // RHI 路径在片元着色器中 0ms 瞬切灰度，完全保留已加载 2048px 高清瓦片与在途鸟瞰解码；
    // 仅在无 RHI 软件回退后端上刷新 CPU 灰度缓存（且不取消 m_overviewTaskId）
    if (window() != nullptr && window()->rhi() == nullptr) {
        ++m_overviewGen;
        evictAllHighResTiles();
        if (m_active && m_status == QStringLiteral("ready")) scheduleVisibleTilesDeferred();
    }
    update();
}

void TiledImageItem::prepareForSwitch() {
    cancelAllInFlight();
    clearAllData(true);
    releaseSceneGraphTextureAsync();
    if (m_status != QStringLiteral("idle")) {
        m_status = QStringLiteral("idle");
        emit stateChanged();
    }
    update();
}

void TiledImageItem::releaseSceneGraphTextureAsync() {
    auto weakState = m_liveGpuState;
    if (weakState.expired()) return;
    if (QQuickWindow* win = window()) {
        win->scheduleRenderJob(
            QRunnable::create([weakState]() {
                if (auto st = weakState.lock()) st->releaseAllOnRenderThread();
            }),
            QQuickWindow::BeforeSynchronizingStage);
        win->update();
    }
}

void TiledImageItem::cancelAllInFlight() {
    ++m_sessionSeq;
    ++m_tileBatchSeq;
    m_schedulePending = false;
    m_sessionIdleTimer.stop();
    if (m_cancelToken) { m_cancelToken->store(true, std::memory_order_relaxed); m_cancelToken.reset(); }
    if (m_overviewTaskId > 0) {
        miaopic_preview_cancel(m_overviewTaskId);
        m_overviewTaskId = 0;
    }
    for (const auto& [key, flight] : m_inFlightTiles) {
        Q_UNUSED(key);
        if (flight.cancelled) flight.cancelled->store(true, std::memory_order_relaxed);
        if (flight.taskId > 0) miaopic_preview_cancel(flight.taskId);
    }
    m_inFlightTiles.clear();
}

void TiledImageItem::clearAllData(bool clearRustSession) {
    m_sessionIdleTimer.stop();
    m_overviewImage = QImage();
    // 单调递增鸟瞰图代数，杜绝隐藏态旧 TiledRootNode 复用上一张大图的 GPU 纹理
    ++m_overviewGen;
    m_tiles.clear(); m_lruOrder.clear(); m_visibleTileKeys.clear(); m_vramBytes = 0;
    if (clearRustSession) miaopic_media_clear_tile_cache();
}

void TiledImageItem::evictAllHighResTiles() {
    ++m_tileBatchSeq;
    // 仅取消高清瓦片在途任务，绝不误取消正在解码中的鸟瞰底图任务 m_overviewTaskId
    for (const auto& [key, flight] : m_inFlightTiles) {
        Q_UNUSED(key);
        if (flight.cancelled) flight.cancelled->store(true, std::memory_order_relaxed);
        if (flight.taskId > 0) miaopic_preview_cancel(flight.taskId);
    }
    m_inFlightTiles.clear();
    m_visibleTileKeys.clear();
    if (!m_tiles.empty() || m_vramBytes > 0) {
        m_tiles.clear();
        m_lruOrder.clear();
        m_vramBytes = 0;
        // 缩回鸟瞰比例后保留 10s Rust 会话缓存供秒速重放大，超时无再放大则自动释放 256MB 整图会话
        m_sessionIdleTimer.start();
        emit stateChanged();
        update();
    }
}

void TiledImageItem::startOverviewLoad() {
    cancelAllInFlight();
    clearAllData(false);

    if (!m_active || m_sourcePath.trimmed().isEmpty()) {
        m_status = QStringLiteral("idle");
        emit stateChanged();
        update();
        return;
    }

    m_status = QStringLiteral("loading");
    emit stateChanged();
    update();

    const uint64_t seq = m_sessionSeq;
    const uint64_t taskId = MediaRegistry::nextPreviewTaskId();
    m_cancelToken = std::make_shared<std::atomic_bool>(false);
    m_overviewTaskId = taskId;
    const QString path = m_sourcePath;
    uint32_t overviewEdge = 2048u;
    if (QQuickWindow* win = window()) {
        const qreal dpr = std::max<qreal>(1.0, win->effectiveDevicePixelRatio());
        if (QScreen* scr = win->screen()) {
            const QSize scrSz = scr->size();
            const double physMax =
                static_cast<double>(std::max(scrSz.width(), scrSz.height())) * dpr;
            overviewEdge =
                std::clamp(static_cast<uint32_t>(std::ceil(physMax)), 2048u, 4096u);
        }
    }
    QPointer<TiledImageItem> self(this);

    resolveDecodePool()->start(
        QRunnable::create([self, seq, taskId, path, overviewEdge, cancel = m_cancelToken]() {
            if (cancel->load(std::memory_order_relaxed)) return;
            const QByteArray pathUtf8 = path.toUtf8();
            MiaoFfiImageResult res =
                miaopic_media_decode_overview(taskId, pathUtf8.constData(), overviewEdge);
            int natW = 0, natH = 0;
            QImage img = takeTileZeroCopy(res, &natW, &natH);
            miaopic_ffi_image_result_free(res);

            if (QObject* app = QCoreApplication::instance()) {
                QMetaObject::invokeMethod(app, [self, seq, taskId, img = std::move(img), natW, natH]() mutable {
                    if (!self) return;
                    if (self->m_overviewTaskId == taskId) self->m_overviewTaskId = 0;
                    if (seq != self->m_sessionSeq || !self->m_active) return;
                    if (!img.isNull()) {
                        if (natW > 0) self->m_naturalWidth = natW;
                        if (natH > 0) self->m_naturalHeight = natH;
                        self->m_overviewImage = std::move(img);
                        ++self->m_overviewGen;
                        self->m_status = QStringLiteral("ready");
                        emit self->stateChanged();
                        self->update();
                        self->scheduleVisibleTilesDeferred();
                    } else {
                        self->m_status = QStringLiteral("error");
                        emit self->stateChanged();
                    }
                }, Qt::QueuedConnection);
            }
        }), 2);
}

void TiledImageItem::scheduleVisibleTilesDeferred() {
    if (m_schedulePending) return;
    m_schedulePending = true;
    QPointer<TiledImageItem> self(this);
    QMetaObject::invokeMethod(
        this,
        [self]() {
            if (!self) return;
            self->m_schedulePending = false;
            self->scheduleVisibleTiles();
        },
        Qt::QueuedConnection);
}

void TiledImageItem::scheduleVisibleTiles() {
    if (!m_active || m_status != QStringLiteral("ready") || m_overviewImage.isNull() ||
        m_naturalWidth <= 0 || m_naturalHeight <= 0 || width() <= 1.0 || height() <= 1.0) {
        return;
    }

    // 仅当屏幕显示倍率高于鸟瞰底图实际像素时才调度局部 2048×2048 瓦片；缩回鸟瞰比例时立即淘汰全部高清瓦片释放显存
    const double dpr = window() ? std::max(1.0, window()->effectiveDevicePixelRatio()) : 1.0;
    if (width() * dpr <= static_cast<double>(m_overviewImage.width()) * 1.15 &&
        height() * dpr <= static_cast<double>(m_overviewImage.height()) * 1.15) {
        evictAllHighResTiles();
        return;
    }
    m_sessionIdleTimer.stop();

    // 放大态若 QML visibleRect 尚未绑定就绪，切勿回退至整张大图范围（否则瞬时调度数十张离屏瓦片撑爆显存）
    if (m_visibleRect.isEmpty() &&
        (width() > static_cast<double>(m_tileSize) || height() > static_cast<double>(m_tileSize))) {
        return;
    }

    const QRectF itemBounds(0.0, 0.0, width(), height());
    const QRectF vis = m_visibleRect.isEmpty() ? itemBounds : m_visibleRect.intersected(itemBounds);
    if (vis.isEmpty()) return;

    const double pxX = static_cast<double>(m_naturalWidth) / width();
    const double pxY = static_cast<double>(m_naturalHeight) / height();
    const int cols = (m_naturalWidth + m_tileSize - 1) / m_tileSize;
    const int rows = (m_naturalHeight + m_tileSize - 1) / m_tileSize;
    const double leftPx = vis.left() * pxX;
    const double topPx = vis.top() * pxY;
    // 右/底边界减 1e-3 避免恰好贴合 2048px 网格线时多拉取 0px 重叠的相邻整列/整行瓦片
    const double rightPx = std::max(leftPx, vis.right() * pxX - 1e-3);
    const double bottomPx = std::max(topPx, vis.bottom() * pxY - 1e-3);
    const int tx0 = std::clamp(static_cast<int>(std::floor(leftPx / m_tileSize)), 0, cols - 1);
    const int tx1 = std::clamp(static_cast<int>(std::floor(rightPx / m_tileSize)), 0, cols - 1);
    const int ty0 = std::clamp(static_cast<int>(std::floor(topPx / m_tileSize)), 0, rows - 1);
    const int ty1 = std::clamp(static_cast<int>(std::floor(bottomPx / m_tileSize)), 0, rows - 1);

    // 若当前倍率下可视瓦片总数超过显存预算可容纳上限（例如 4K/5K 屏低倍率整图入视口），保持鸟瞰层显示，拒绝全量拉取钉死数 GB 显存
    const size_t tileBytes =
        static_cast<size_t>(m_tileSize) * static_cast<size_t>(m_tileSize) * 4ULL;
    const size_t maxBudgetTiles =
        std::max<size_t>(4, m_vramBudgetBytes / std::max<size_t>(1, tileBytes));
    const size_t spanTiles =
        static_cast<size_t>(tx1 - tx0 + 1) * static_cast<size_t>(ty1 - ty0 + 1);
    if (spanTiles > maxBudgetTiles) {
        evictAllHighResTiles();
        return;
    }

    QSet<uint64_t> visibleKeys;
    std::vector<std::pair<int, int>> missing;
    for (int ty = ty0; ty <= ty1; ++ty) {
        for (int tx = tx0; tx <= tx1; ++tx) {
            const uint64_t key = packTileKey(tx, ty);
            visibleKeys.insert(key);
            if (auto it = m_tiles.find(key); it != m_tiles.end()) {
                m_lruOrder.splice(m_lruOrder.begin(), m_lruOrder, it->second.lruIt);
            } else if (m_inFlightTiles.find(key) == m_inFlightTiles.end() && missing.size() < 32) {
                missing.emplace_back(tx, ty);
            }
        }
    }

    // 取消已滑出当前可视区的在途瓦片任务（置位单瓦片原子取消令牌 + 通知 Rust），避免排队任务仍跨 FFI 唤醒解码
    for (auto it = m_inFlightTiles.begin(); it != m_inFlightTiles.end();) {
        if (!visibleKeys.contains(it->first)) {
            if (it->second.cancelled) it->second.cancelled->store(true, std::memory_order_relaxed);
            if (it->second.taskId > 0) miaopic_preview_cancel(it->second.taskId);
            it = m_inFlightTiles.erase(it);
        } else {
            ++it;
        }
    }

    m_visibleTileKeys = visibleKeys;
    if (evictLruIfNeeded(m_visibleTileKeys)) {
        update();
    }
    if (missing.empty()) return;

    const uint64_t seq = m_sessionSeq;
    const uint64_t tileSeq = m_tileBatchSeq;
    const QString path = m_sourcePath;
    const uint32_t ts = static_cast<uint32_t>(m_tileSize);
    if (!m_cancelToken) m_cancelToken = std::make_shared<std::atomic_bool>(false);
    auto cancel = m_cancelToken;
    QPointer<TiledImageItem> self(this);
    QThreadPool* pool = resolveDecodePool();

    for (const auto& [tx, ty] : missing) {
        const uint64_t key = packTileKey(tx, ty);
        const uint64_t taskId = MediaRegistry::nextPreviewTaskId();
        auto tileCancel = std::make_shared<std::atomic_bool>(false);
        m_inFlightTiles[key] = InFlightTile{taskId, tileCancel};

        pool->start(
            QRunnable::create([self, seq, tileSeq, taskId, path, tx, ty, ts, key, cancel,
                               tileCancel]() {
                if (cancel->load(std::memory_order_relaxed) ||
                    tileCancel->load(std::memory_order_relaxed)) {
                    return;
                }
                const QByteArray pathUtf8 = path.toUtf8();
                MiaoFfiImageResult res = miaopic_media_decode_tile(
                    taskId, pathUtf8.constData(), static_cast<uint32_t>(tx), static_cast<uint32_t>(ty), ts);
                QImage img = takeTileZeroCopy(res);
                miaopic_ffi_image_result_free(res);

                if (QObject* app = QCoreApplication::instance()) {
                    QMetaObject::invokeMethod(app, [self, seq, tileSeq, taskId, tx, ty, key, img = std::move(img)]() mutable {
                        if (!self) return;
                        if (auto it = self->m_inFlightTiles.find(key);
                            it != self->m_inFlightTiles.end() && it->second.taskId == taskId) {
                            self->m_inFlightTiles.erase(it);
                        }
                        if (seq != self->m_sessionSeq || tileSeq != self->m_tileBatchSeq || !self->m_active) {
                            return;
                        }
                        if (img.isNull() || !self->m_visibleTileKeys.contains(key)) return;
                        const QSize pxSize = img.size();
                        const size_t bytes = static_cast<size_t>(img.sizeInBytes());
                        if (auto prev = self->m_tiles.find(key); prev != self->m_tiles.end()) {
                            self->m_vramBytes = (self->m_vramBytes >= prev->second.bytes)
                                                    ? (self->m_vramBytes - prev->second.bytes)
                                                    : 0;
                            self->m_lruOrder.erase(prev->second.lruIt);
                            self->m_tiles.erase(prev);
                        }
                        self->m_lruOrder.push_front(key);
                        TileEntry entry{tx, ty, pxSize, std::move(img), bytes, ++self->m_tileGenCounter,
                                        self->m_lruOrder.begin()};
                        self->m_vramBytes += bytes;
                        self->m_tiles.emplace(key, std::move(entry));
                        QSet<uint64_t> pinned = self->m_visibleTileKeys;
                        pinned.insert(key);
                        self->evictLruIfNeeded(pinned);
                        emit self->stateChanged();
                        self->update();
                        // 若 4K/超宽视口内仍有未加载的可见瓦片（超出单批上限），自动接力续排
                        for (uint64_t vk : self->m_visibleTileKeys) {
                            if (self->m_tiles.find(vk) == self->m_tiles.end() &&
                                self->m_inFlightTiles.find(vk) == self->m_inFlightTiles.end()) {
                                self->scheduleVisibleTilesDeferred();
                                break;
                            }
                        }
                    }, Qt::QueuedConnection);
                }
            }), 1);
    }
}

bool TiledImageItem::evictLruIfNeeded(const QSet<uint64_t>& pinnedKeys) {
    bool evicted = false;
    auto it = m_lruOrder.end();
    while (m_vramBytes > m_vramBudgetBytes && it != m_lruOrder.begin()) {
        --it;
        const uint64_t key = *it;
        if (pinnedKeys.contains(key)) continue;
        if (auto found = m_tiles.find(key); found != m_tiles.end()) {
            m_vramBytes = (m_vramBytes >= found->second.bytes) ? (m_vramBytes - found->second.bytes) : 0;
            m_tiles.erase(found);
            evicted = true;
        }
        it = m_lruOrder.erase(it);
    }
    return evicted;
}

void TiledImageItem::geometryChange(const QRectF& newGeometry, const QRectF& oldGeometry) {
    QQuickItem::geometryChange(newGeometry, oldGeometry);
    if (newGeometry.size() != oldGeometry.size() && m_active && m_status == QStringLiteral("ready")) {
        scheduleVisibleTilesDeferred(); update();
    }
}

void TiledImageItem::releaseResources() {
    // 窗口最小化或场景图重建时 Qt 自动销毁 QSGNode 与 GPU 纹理；
    // 保留 CPU 侧概览图与瓦片缓存及 ready 状态，恢复后 updatePaintNode(nullptr) 即可无缝重传
    m_liveGpuState.reset();
    if (!m_active) {
        cancelAllInFlight();
        clearAllData(true);
        m_status = QStringLiteral("idle");
        emit stateChanged();
    }
}

QSGNode* TiledImageItem::updatePaintNode(QSGNode* oldNode, UpdatePaintNodeData* data) {
    Q_UNUSED(data);
    QQuickWindow* win = window();
    if (!m_active || m_overviewImage.isNull() || !win || width() <= 0.0 || height() <= 0.0 ||
        m_naturalWidth <= 0 || m_naturalHeight <= 0) {
        delete oldNode;
        return nullptr;
    }

    auto* root = oldNode ? static_cast<TiledRootNode*>(oldNode) : new TiledRootNode();
    m_liveGpuState = root->state;
    auto& gpu = *root->state;
    const bool overviewOk = root->syncOverview(win, m_overviewImage, m_overviewGen,
                                               QRectF(0.0, 0.0, width(), height()), m_grayscale);

    for (auto it = gpu.tileSlots.begin(); it != gpu.tileSlots.end();) {
        if (m_tiles.find(it->first) == m_tiles.end()) {
            root->removeSlotNodes(it->second);
            it->second.tex.reset();
            it = gpu.tileSlots.erase(it);
        } else {
            ++it;
        }
    }

    const bool useRhi = (win->rhi() != nullptr);
    const double sx = width() / static_cast<double>(m_naturalWidth);
    const double sy = height() / static_cast<double>(m_naturalHeight);
    std::vector<uint64_t> missingCpuKeys;
    for (auto& [key, entry] : m_tiles) {
        auto& slot = gpu.tileSlots[key];
        const bool needUpload =
            !slot.tex || slot.gen != entry.generation ||
            (!useRhi && slot.uploadedGrayscale != m_grayscale);
        if (needUpload) {
            if (entry.pendingImage.isNull()) {
                // Scene Graph 重建或软件后端灰度切换导致纹理失效且 CPU 副本已释放：摘除旧条目并在主线程重调度可视瓦片
                missingCpuKeys.push_back(key);
                continue;
            }
            const QImage grayTile =
                (!useRhi && m_grayscale) ? toGrayscaleRgba8(entry.pendingImage) : QImage();
            const QImage& uploadTile = (!useRhi && m_grayscale) ? grayTile : entry.pendingImage;
            std::unique_ptr<QSGTexture> nextTex(win->createTextureFromImage(uploadTile));
            if (!nextTex) {
                root->removeSlotNodes(slot);
                slot.tex.reset();
                slot.gen = 0;
                continue;
            }
            configureLinearTexture(nextTex.get());
            // 已移交 QSGTexture 上传：立即释放 CPU QImage（仅保留 pixelSize 元数据），峰值内存减半
            entry.pendingImage = QImage();
            slot.tex = std::move(nextTex);
            slot.gen = entry.generation;
            slot.uploadedGrayscale = m_grayscale;
        }
        if (!slot.tex) continue;
        const QRectF tileRect(static_cast<double>(entry.tx * m_tileSize) * sx,
                              static_cast<double>(entry.ty * m_tileSize) * sy,
                              static_cast<double>(entry.pixelSize.width()) * sx,
                              static_cast<double>(entry.pixelSize.height()) * sy);
        if (useRhi) {
            if (slot.fallbackNode) {
                root->removeChildNode(slot.fallbackNode.get());
                slot.fallbackNode.reset();
            }
            if (!slot.rhiNode) {
                slot.rhiNode = makeRhiQuadNode();
                root->appendChildNode(slot.rhiNode.get());
            }
            slot.rhiNode->syncMaterial(slot.tex.get(), m_grayscale, needUpload);
            slot.rhiNode->setQuadRect(tileRect);
        } else {
            if (slot.rhiNode) {
                root->removeChildNode(slot.rhiNode.get());
                slot.rhiNode.reset();
            }
            if (!slot.fallbackNode) {
                slot.fallbackNode = makeFallbackTexNode();
                root->appendChildNode(slot.fallbackNode.get());
            }
            slot.fallbackNode->setTexture(slot.tex.get());
            slot.fallbackNode->setRect(tileRect);
        }
    }
    if (!missingCpuKeys.empty()) {
        for (uint64_t key : missingCpuKeys) {
            if (auto found = m_tiles.find(key); found != m_tiles.end()) {
                m_vramBytes =
                    (m_vramBytes >= found->second.bytes) ? (m_vramBytes - found->second.bytes) : 0;
                m_lruOrder.erase(found->second.lruIt);
                m_tiles.erase(found);
            }
            if (auto slotIt = gpu.tileSlots.find(key); slotIt != gpu.tileSlots.end()) {
                root->removeSlotNodes(slotIt->second);
                slotIt->second.tex.reset();
                gpu.tileSlots.erase(slotIt);
            }
        }
        QPointer<TiledImageItem> self(this);
        QMetaObject::invokeMethod(
            this,
            [self]() {
                if (!self) return;
                emit self->stateChanged();
                self->scheduleVisibleTilesDeferred();
            },
            Qt::QueuedConnection);
    }
    if (!overviewOk && root->childCount() == 0) {
        delete root;
        return nullptr;
    }
    return root;
}

}  // namespace miaopic
