#include "items/TiledImageItem.h"

#include <QColorSpace>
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
#include <limits>
#include <vector>

#include "miaopic_ffi.h"
#include "providers/MediaRegistry.h"

namespace miaopic {
namespace {

struct TileVecCleanup {
    uint8_t* ptr = nullptr;
    uintptr_t len = 0;
    uintptr_t cap = 0;
};

void freeTileVec(void* info) {
    auto* c = static_cast<TileVecCleanup*>(info);
    if (!c) return;
    miaopic_ffi_rgba_vec_free(c->ptr, c->len, (c->cap > 0) ? c->cap : c->len);
    delete c;
}

QThreadPool* resolveDecodePool() {
    auto* reg = MediaRegistry::globalInstance();
    return (reg && reg->decodePool()) ? reg->decodePool() : QThreadPool::globalInstance();
}

QImage takeTileZeroCopy(MiaoFfiImageResult& res, int* outNatW = nullptr, int* outNatH = nullptr) {
    const uint64_t expected =
        static_cast<uint64_t>(res.width) * static_cast<uint64_t>(res.height) * 4ULL;
    if (res.status.code != MiaoFfiErrorCode_Ok || !res.rgba_ptr || res.width == 0 ||
        res.height == 0 || res.width > static_cast<uint32_t>(std::numeric_limits<int>::max() / 4) ||
        res.height > static_cast<uint32_t>(std::numeric_limits<int>::max()) ||
        static_cast<uint64_t>(res.rgba_len) < expected) {
        return {};
    }
    auto* cleanup = new TileVecCleanup{res.rgba_ptr, res.rgba_len, res.rgba_cap};
    const QImage::Format fmt =
        res.premultiplied ? QImage::Format_RGBA8888_Premultiplied : QImage::Format_RGBA8888;
    QImage img(res.rgba_ptr, static_cast<int>(res.width), static_cast<int>(res.height),
               static_cast<qsizetype>(res.width) * 4, fmt, &freeTileVec, cleanup);
    res.rgba_ptr = nullptr;
    res.rgba_len = 0;
    res.rgba_cap = 0;
    if (img.isNull()) {
        freeTileVec(cleanup);
        return {};
    }
    img.setColorSpace(QColorSpace::SRgb);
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
        for (auto& kv : tileSlots) if (kv.second.node) removeChildNode(kv.second.node.get());
        tileSlots.clear();
        overviewNode.reset();
        overviewTex.reset();
    }

    void syncOverview(QQuickWindow* win, const QImage& img, uint64_t gen, const QRectF& rect) {
        if (img.isNull() || !win) return;
        if (!overviewTex || overviewGen != gen) {
            overviewTex.reset(win->createTextureFromImage(img));
            overviewGen = gen;
        }
        if (!overviewTex) return;
        if (!overviewNode) { overviewNode = makeLinearTexNode(); prependChildNode(overviewNode.get()); }
        overviewNode->setTexture(overviewTex.get());
        overviewNode->setRect(rect);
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

void TiledImageItem::setVramBudgetMb(int mb) {
    const int clamped = std::clamp(mb, 64, 1024);
    if (m_vramBudgetMb == clamped) return;
    m_vramBudgetMb = clamped; emit viewportChanged();
    evictLruIfNeeded({}); update();
}

void TiledImageItem::prepareForSwitch() {
    cancelAllInFlight(); clearAllData(true);
    if (m_status != QStringLiteral("idle") || !m_errorMessage.isEmpty()) {
        m_status = QStringLiteral("idle"); m_errorMessage.clear(); emit stateChanged();
    }
    update();
}

void TiledImageItem::cancelAllInFlight() {
    ++m_sessionSeq;
    if (m_cancelToken) { m_cancelToken->store(true, std::memory_order_relaxed); m_cancelToken.reset(); }
    for (uint64_t tid : m_activeTaskIds) if (tid > 0) miaopic_preview_cancel(tid);
    m_activeTaskIds.clear();
    m_inFlightTiles.clear();
}

void TiledImageItem::clearAllData(bool clearRustSession) {
    m_overviewImage = QImage();
    // 单调递增鸟瞰图代数，杜绝隐藏态旧 TiledRootNode 复用上一张大图的 GPU 纹理
    ++m_overviewGen;
    m_tiles.clear(); m_lruOrder.clear(); m_vramBytes = 0;
    if (clearRustSession) miaopic_media_clear_tile_cache();
}

void TiledImageItem::startOverviewLoad() {
    cancelAllInFlight();
    clearAllData(false);

    if (!m_active || m_sourcePath.trimmed().isEmpty()) {
        m_status = QStringLiteral("idle");
        m_errorMessage.clear();
        emit stateChanged();
        update();
        return;
    }

    m_status = QStringLiteral("loading");
    m_errorMessage.clear();
    emit stateChanged();
    update();

    const uint64_t seq = m_sessionSeq;
    const uint64_t taskId = MediaRegistry::nextPreviewTaskId();
    m_cancelToken = std::make_shared<std::atomic_bool>(false);
    m_activeTaskIds.push_back(taskId);
    const QString path = m_sourcePath;
    QPointer<TiledImageItem> self(this);

    resolveDecodePool()->start(
        QRunnable::create([self, seq, taskId, path, cancel = m_cancelToken]() {
            if (cancel->load(std::memory_order_relaxed)) return;
            const QByteArray pathUtf8 = path.toUtf8();
            MiaoFfiImageResult res = miaopic_media_decode_overview(taskId, pathUtf8.constData(), 2048);
            int natW = 0, natH = 0;
            QImage img = takeTileZeroCopy(res, &natW, &natH);
            const QString err = (res.status.code == MiaoFfiErrorCode_Ok)
                                    ? QString()
                                    : (res.status.message ? QString::fromUtf8(res.status.message)
                                                          : QStringLiteral("鸟瞰底图解码失败"));
            miaopic_ffi_image_result_free(res);

            if (QObject* app = QCoreApplication::instance()) {
                QMetaObject::invokeMethod(app, [self, seq, img = std::move(img), natW, natH, err]() mutable {
                    if (!self || seq != self->m_sessionSeq || !self->m_active) return;
                    if (!img.isNull()) {
                        if (natW > 0) self->m_naturalWidth = natW;
                        if (natH > 0) self->m_naturalHeight = natH;
                        self->m_overviewImage = std::move(img);
                        ++self->m_overviewGen;
                        self->m_status = QStringLiteral("ready");
                        self->m_errorMessage.clear();
                        emit self->stateChanged();
                        self->update();
                        self->scheduleVisibleTiles();
                    } else {
                        self->m_status = QStringLiteral("error");
                        self->m_errorMessage = err;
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

    // 仅当屏幕显示倍率高于鸟瞰底图实际像素时才调度局部 2048×2048 瓦片（缩小时零额外显存）
    const double dpr = window() ? std::max(1.0, window()->effectiveDevicePixelRatio()) : 1.0;
    if (width() * dpr <= static_cast<double>(m_overviewImage.width()) * 1.15 &&
        height() * dpr <= static_cast<double>(m_overviewImage.height()) * 1.15) {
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
            } else if (!m_inFlightTiles.contains(key) && missing.size() < 12) {
                missing.emplace_back(tx, ty);
            }
        }
    }

    evictLruIfNeeded(visibleKeys);
    if (missing.empty()) return;

    const uint64_t seq = m_sessionSeq;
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
        m_activeTaskIds.push_back(taskId);

        pool->start(
            QRunnable::create([self, seq, taskId, path, tx, ty, ts, key, cancel]() {
                if (cancel->load(std::memory_order_relaxed)) return;
                const QByteArray pathUtf8 = path.toUtf8();
                MiaoFfiImageResult res = miaopic_media_decode_tile(
                    taskId, pathUtf8.constData(), static_cast<uint32_t>(tx), static_cast<uint32_t>(ty), ts);
                QImage img = takeTileZeroCopy(res);
                miaopic_ffi_image_result_free(res);

                if (QObject* app = QCoreApplication::instance()) {
                    QMetaObject::invokeMethod(app, [self, seq, tx, ty, key, img = std::move(img)]() mutable {
                        if (!self || seq != self->m_sessionSeq || !self->m_active) return;
                        self->m_inFlightTiles.remove(key);
                        if (img.isNull()) return;
                        const size_t bytes = static_cast<size_t>(img.sizeInBytes());
                        if (auto prev = self->m_tiles.find(key); prev != self->m_tiles.end()) {
                            self->m_vramBytes -= prev->second.bytes;
                            self->m_lruOrder.erase(prev->second.lruIt);
                            self->m_tiles.erase(prev);
                        }
                        self->m_lruOrder.push_front(key);
                        TileEntry entry{tx, ty, std::move(img), bytes, ++self->m_tileGenCounter, self->m_lruOrder.begin()};
                        self->m_vramBytes += bytes;
                        self->m_tiles.emplace(key, std::move(entry));
                        self->evictLruIfNeeded({key});
                        emit self->stateChanged();
                        self->update();
                    }, Qt::QueuedConnection);
                }
            }), 1);
    }
}

void TiledImageItem::evictLruIfNeeded(const QSet<uint64_t>& pinnedKeys) {
    const size_t budgetBytes = static_cast<size_t>(m_vramBudgetMb) * 1024ULL * 1024ULL;
    auto it = m_lruOrder.end();
    while (m_vramBytes > budgetBytes && it != m_lruOrder.begin()) {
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

void TiledImageItem::releaseResources() { cancelAllInFlight(); clearAllData(true); }

QSGNode* TiledImageItem::updatePaintNode(QSGNode* oldNode, UpdatePaintNodeData* data) {
    Q_UNUSED(data);
    QQuickWindow* win = window();
    if (!m_active || m_overviewImage.isNull() || !win || width() <= 0.0 || height() <= 0.0 ||
        m_naturalWidth <= 0 || m_naturalHeight <= 0) {
        delete oldNode;
        return nullptr;
    }

    auto* root = oldNode ? static_cast<TiledRootNode*>(oldNode) : new TiledRootNode();
    root->syncOverview(win, m_overviewImage, m_overviewGen, QRectF(0.0, 0.0, width(), height()));

    for (auto it = root->tileSlots.begin(); it != root->tileSlots.end();) {
        if (m_tiles.find(it->first) == m_tiles.end()) {
            if (it->second.node) root->removeChildNode(it->second.node.get());
            it = root->tileSlots.erase(it);
        } else {
            ++it;
        }
    }

    const double sx = width() / static_cast<double>(m_naturalWidth);
    const double sy = height() / static_cast<double>(m_naturalHeight);
    for (const auto& [key, entry] : m_tiles) {
        auto& slot = root->tileSlots[key];
        if (!slot.tex || slot.gen != entry.generation) {
            slot.tex.reset(win->createTextureFromImage(entry.image));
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
                                  static_cast<double>(entry.image.width()) * sx,
                                  static_cast<double>(entry.image.height()) * sy));
    }
    return root;
}

}  // namespace miaopic
