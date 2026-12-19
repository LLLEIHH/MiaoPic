#include "items/TiledImageItem.h"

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

namespace miaopic {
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

std::unique_ptr<QSGSimpleTextureNode> makeLinearTexNode() {
    auto node = std::make_unique<QSGSimpleTextureNode>();
    node->setOwnsTexture(false);
    node->setFiltering(QSGTexture::Linear);
    return node;
}

class TiledRootNode final : public QSGNode {
public:
    struct TileGpuSlot {
        std::unique_ptr<QSGSimpleTextureNode> node;
        std::unique_ptr<QSGTexture> tex;
        uint64_t gen = 0;
    };

    ~TiledRootNode() override {
        for (auto& kv : tileSlots) {
            if (kv.second.node) {
                kv.second.node->setTexture(nullptr);
                removeChildNode(kv.second.node.get());
            }
        }
        tileSlots.clear();
        if (overviewNode) {
            overviewNode->setTexture(nullptr);
            removeChildNode(overviewNode.get());
            overviewNode.reset();
        }
        overviewTex.reset();
    }

    bool syncOverview(QQuickWindow* win, const QImage& img, uint64_t gen, const QRectF& rect,
                      bool grayscale) {
        if (img.isNull() || !win) return false;
        if (!overviewTex || overviewGen != gen) {
            const QImage grayImg = grayscale ? toGrayscaleRgba8(img) : QImage();
            const QImage& uploadImg = grayscale ? grayImg : img;
            std::unique_ptr<QSGTexture> nextTex(win->createTextureFromImage(uploadImg));
            if (!nextTex) {
                if (overviewNode) {
                    overviewNode->setTexture(nullptr);
                    removeChildNode(overviewNode.get());
                    overviewNode.reset();
                }
                overviewTex.reset();
                overviewGen = 0;
                return false;
            }
            if (!overviewNode) {
                overviewNode = makeLinearTexNode();
                prependChildNode(overviewNode.get());
            }
            overviewNode->setTexture(nextTex.get());
            overviewTex = std::move(nextTex);
            overviewGen = gen;
        }
        if (!overviewTex) return false;
        if (!overviewNode) {
            overviewNode = makeLinearTexNode();
            prependChildNode(overviewNode.get());
        }
        overviewNode->setTexture(overviewTex.get());
        overviewNode->setRect(rect);
        return true;
    }

    std::unique_ptr<QSGSimpleTextureNode> overviewNode;
    std::unique_ptr<QSGTexture> overviewTex;
    uint64_t overviewGen = 0;
    std::unordered_map<uint64_t, TileGpuSlot> tileSlots;
};

}  // namespace

TiledImageItem::TiledImageItem(QQuickItem* parent) : QQuickItem(parent) { setFlag(ItemHasContents, true); }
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
    if (m_active) scheduleVisibleTiles();
}

void TiledImageItem::setNaturalHeight(int h) {
    const int clamped = std::max(0, h);
    if (m_naturalHeight == clamped) return;
    m_naturalHeight = clamped; emit sourceChanged();
    if (m_active) scheduleVisibleTiles();
}

void TiledImageItem::setVisibleRect(const QRectF& rect) {
    if (m_visibleRect == rect) return;
    m_visibleRect = rect; emit viewportChanged();
    if (m_active && m_status == QStringLiteral("ready")) scheduleVisibleTiles();
}

void TiledImageItem::setGrayscale(bool grayscale) {
    if (m_grayscale == grayscale) return;
    m_grayscale = grayscale;
    ++m_overviewGen;
    emit renderParamsChanged();
    evictAllHighResTiles();
    if (m_active && m_status == QStringLiteral("ready")) scheduleVisibleTiles();
    update();
}

void TiledImageItem::prepareForSwitch() {
    cancelAllInFlight(); clearAllData(true);
    if (m_status != QStringLiteral("idle")) {
        m_status = QStringLiteral("idle"); emit stateChanged();
    }
    update();
}

void TiledImageItem::cancelAllInFlight() {
    ++m_sessionSeq;
    ++m_tileBatchSeq;
    if (m_cancelToken) { m_cancelToken->store(true, std::memory_order_relaxed); m_cancelToken.reset(); }
    for (uint64_t tid : m_activeTaskIds) if (tid > 0) miaopic_preview_cancel(tid);
    m_activeTaskIds.clear();
    m_inFlightTiles.clear();
}

void TiledImageItem::clearAllData(bool clearRustSession) {
    m_overviewImage = QImage();
    // 单调递增鸟瞰图代数，杜绝隐藏态旧 TiledRootNode 复用上一张大图的 GPU 纹理
    ++m_overviewGen;
    m_tiles.clear(); m_lruOrder.clear(); m_visibleTileKeys.clear(); m_vramBytes = 0;
    if (clearRustSession) miaopic_media_clear_tile_cache();
}

void TiledImageItem::evictAllHighResTiles() {
    ++m_tileBatchSeq;
    for (uint64_t tid : m_activeTaskIds) {
        if (tid > 0) miaopic_preview_cancel(tid);
    }
    m_activeTaskIds.clear();
    m_inFlightTiles.clear();
    m_visibleTileKeys.clear();
    if (!m_tiles.empty() || m_vramBytes > 0) {
        m_tiles.clear();
        m_lruOrder.clear();
        m_vramBytes = 0;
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
    m_activeTaskIds.insert(taskId);
    const QString path = m_sourcePath;
    QPointer<TiledImageItem> self(this);

    resolveDecodePool()->start(
        QRunnable::create([self, seq, taskId, path, cancel = m_cancelToken]() {
            if (cancel->load(std::memory_order_relaxed)) return;
            const QByteArray pathUtf8 = path.toUtf8();
            MiaoFfiImageResult res = miaopic_media_decode_overview(taskId, pathUtf8.constData(), 2048);
            int natW = 0, natH = 0;
            QImage img = takeTileZeroCopy(res, &natW, &natH);
            miaopic_ffi_image_result_free(res);

            if (QObject* app = QCoreApplication::instance()) {
                QMetaObject::invokeMethod(app, [self, seq, taskId, img = std::move(img), natW, natH]() mutable {
                    if (!self) return;
                    self->m_activeTaskIds.remove(taskId);
                    if (seq != self->m_sessionSeq || !self->m_active) return;
                    if (!img.isNull()) {
                        if (natW > 0) self->m_naturalWidth = natW;
                        if (natH > 0) self->m_naturalHeight = natH;
                        self->m_overviewImage = std::move(img);
                        ++self->m_overviewGen;
                        self->m_status = QStringLiteral("ready");
                        emit self->stateChanged();
                        self->update();
                        self->scheduleVisibleTiles();
                    } else {
                        self->m_status = QStringLiteral("error");
                        emit self->stateChanged();
                    }
                }, Qt::QueuedConnection);
            }
        }), 2);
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

    const QRectF itemBounds(0.0, 0.0, width(), height());
    const QRectF vis = m_visibleRect.isEmpty() ? itemBounds : m_visibleRect.intersected(itemBounds);
    if (vis.isEmpty()) return;

    const double pxX = static_cast<double>(m_naturalWidth) / width();
    const double pxY = static_cast<double>(m_naturalHeight) / height();
    const int cols = (m_naturalWidth + m_tileSize - 1) / m_tileSize;
    const int rows = (m_naturalHeight + m_tileSize - 1) / m_tileSize;
    const int tx0 = std::clamp(static_cast<int>(std::floor(vis.left() * pxX / m_tileSize)), 0, cols - 1);
    const int tx1 = std::clamp(static_cast<int>(std::floor(vis.right() * pxX / m_tileSize)), 0, cols - 1);
    const int ty0 = std::clamp(static_cast<int>(std::floor(vis.top() * pxY / m_tileSize)), 0, rows - 1);
    const int ty1 = std::clamp(static_cast<int>(std::floor(vis.bottom() * pxY / m_tileSize)), 0, rows - 1);

    QSet<uint64_t> visibleKeys;
    std::vector<std::pair<int, int>> missing;
    for (int ty = ty0; ty <= ty1; ++ty) {
        for (int tx = tx0; tx <= tx1; ++tx) {
            const uint64_t key = packTileKey(tx, ty);
            visibleKeys.insert(key);
            if (auto it = m_tiles.find(key); it != m_tiles.end()) {
                m_lruOrder.splice(m_lruOrder.begin(), m_lruOrder, it->second.lruIt);
            } else if (!m_inFlightTiles.contains(key) && missing.size() < 32) {
                missing.emplace_back(tx, ty);
            }
        }
    }

    m_visibleTileKeys = visibleKeys;
    evictLruIfNeeded(m_visibleTileKeys);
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
        m_inFlightTiles.insert(key);
        m_activeTaskIds.insert(taskId);

        pool->start(
            QRunnable::create([self, seq, tileSeq, taskId, path, tx, ty, ts, key, cancel]() {
                if (cancel->load(std::memory_order_relaxed)) return;
                const QByteArray pathUtf8 = path.toUtf8();
                MiaoFfiImageResult res = miaopic_media_decode_tile(
                    taskId, pathUtf8.constData(), static_cast<uint32_t>(tx), static_cast<uint32_t>(ty), ts);
                QImage img = takeTileZeroCopy(res);
                miaopic_ffi_image_result_free(res);

                if (QObject* app = QCoreApplication::instance()) {
                    QMetaObject::invokeMethod(app, [self, seq, tileSeq, taskId, tx, ty, key, img = std::move(img)]() mutable {
                        if (!self) return;
                        self->m_activeTaskIds.remove(taskId);
                        if (seq != self->m_sessionSeq || tileSeq != self->m_tileBatchSeq || !self->m_active) {
                            return;
                        }
                        self->m_inFlightTiles.remove(key);
                        if (img.isNull()) return;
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
                                !self->m_inFlightTiles.contains(vk)) {
                                self->scheduleVisibleTiles();
                                break;
                            }
                        }
                    }, Qt::QueuedConnection);
                }
            }), 1);
    }
}

void TiledImageItem::evictLruIfNeeded(const QSet<uint64_t>& pinnedKeys) {
    auto it = m_lruOrder.end();
    while (m_vramBytes > m_vramBudgetBytes && it != m_lruOrder.begin()) {
        --it;
        const uint64_t key = *it;
        if (pinnedKeys.contains(key)) continue;
        if (auto found = m_tiles.find(key); found != m_tiles.end()) {
            m_vramBytes = (m_vramBytes >= found->second.bytes) ? (m_vramBytes - found->second.bytes) : 0;
            m_tiles.erase(found);
        }
        it = m_lruOrder.erase(it);
    }
}

void TiledImageItem::geometryChange(const QRectF& newGeometry, const QRectF& oldGeometry) {
    QQuickItem::geometryChange(newGeometry, oldGeometry);
    if (newGeometry.size() != oldGeometry.size() && m_active && m_status == QStringLiteral("ready")) {
        scheduleVisibleTiles(); update();
    }
}

void TiledImageItem::releaseResources() {
    // 窗口最小化或场景图重建时 Qt 自动销毁 QSGNode 与 GPU 纹理；
    // 保留 CPU 侧概览图与瓦片缓存及 ready 状态，恢复后 updatePaintNode(nullptr) 即可无缝重传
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
    const bool overviewOk = root->syncOverview(win, m_overviewImage, m_overviewGen,
                                               QRectF(0.0, 0.0, width(), height()), m_grayscale);

    for (auto it = root->tileSlots.begin(); it != root->tileSlots.end();) {
        if (m_tiles.find(it->first) == m_tiles.end()) {
            if (it->second.node) {
                it->second.node->setTexture(nullptr);
                root->removeChildNode(it->second.node.get());
            }
            it = root->tileSlots.erase(it);
        } else {
            ++it;
        }
    }

    const double sx = width() / static_cast<double>(m_naturalWidth);
    const double sy = height() / static_cast<double>(m_naturalHeight);
    std::vector<uint64_t> missingCpuKeys;
    for (auto& [key, entry] : m_tiles) {
        auto& slot = root->tileSlots[key];
        if (!slot.tex || slot.gen != entry.generation) {
            if (entry.pendingImage.isNull()) {
                // Scene Graph 重建导致 GPU 纹理丢失且 CPU 副本已释放：摘除旧条目并在主线程重调度可视瓦片
                missingCpuKeys.push_back(key);
                continue;
            }
            const QImage grayTile = m_grayscale ? toGrayscaleRgba8(entry.pendingImage) : QImage();
            const QImage& uploadTile = m_grayscale ? grayTile : entry.pendingImage;
            std::unique_ptr<QSGTexture> nextTex(win->createTextureFromImage(uploadTile));
            if (!nextTex) {
                if (slot.node) {
                    slot.node->setTexture(nullptr);
                    root->removeChildNode(slot.node.get());
                    slot.node.reset();
                }
                slot.tex.reset();
                slot.gen = 0;
                continue;
            }
            // 已移交 QSGTexture 上传：立即释放 CPU QImage（仅保留 pixelSize 元数据），峰值内存减半
            entry.pendingImage = QImage();
            if (!slot.node) {
                slot.node = makeLinearTexNode();
                root->appendChildNode(slot.node.get());
            }
            slot.node->setTexture(nextTex.get());
            slot.tex = std::move(nextTex);
            slot.gen = entry.generation;
        }
        if (!slot.tex) continue;
        if (!slot.node) {
            slot.node = makeLinearTexNode();
            root->appendChildNode(slot.node.get());
        }
        slot.node->setTexture(slot.tex.get());
        slot.node->setRect(QRectF(static_cast<double>(entry.tx * m_tileSize) * sx,
                                  static_cast<double>(entry.ty * m_tileSize) * sy,
                                  static_cast<double>(entry.pixelSize.width()) * sx,
                                  static_cast<double>(entry.pixelSize.height()) * sy));
    }
    if (!missingCpuKeys.empty()) {
        for (uint64_t key : missingCpuKeys) {
            if (auto found = m_tiles.find(key); found != m_tiles.end()) {
                m_vramBytes =
                    (m_vramBytes >= found->second.bytes) ? (m_vramBytes - found->second.bytes) : 0;
                m_lruOrder.erase(found->second.lruIt);
                m_tiles.erase(found);
            }
            if (auto slotIt = root->tileSlots.find(key); slotIt != root->tileSlots.end()) {
                if (slotIt->second.node) {
                    slotIt->second.node->setTexture(nullptr);
                    root->removeChildNode(slotIt->second.node.get());
                }
                root->tileSlots.erase(slotIt);
            }
        }
        QPointer<TiledImageItem> self(this);
        QMetaObject::invokeMethod(
            this,
            [self]() {
                if (!self) return;
                emit self->stateChanged();
                self->scheduleVisibleTiles();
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
