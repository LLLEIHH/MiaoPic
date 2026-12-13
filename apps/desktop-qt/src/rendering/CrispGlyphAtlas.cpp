#include "rendering/CrispGlyphAtlas.h"
#include "items/CrispTextItem.h"

#include <QByteArray>
#include <QCoreApplication>
#include <QObject>
#include <QPoint>
#include <QQuickWindow>
#include <QRunnable>
#include <rhi/qrhi.h>

#include <algorithm>
#include <cstring>

namespace miaopic {

class CrispAtlasTextureBase : public QSGTexture {
public:
    explicit CrispAtlasTextureBase(QSGTexture::Filtering filtering) {
        setFiltering(filtering);
        setMipmapFiltering(QSGTexture::None);
        setHorizontalWrapMode(QSGTexture::ClampToEdge);
        setVerticalWrapMode(QSGTexture::ClampToEdge);
    }
    qint64 comparisonKey() const override { return reinterpret_cast<qint64>(this); }
    bool hasAlphaChannel() const override { return true; }
    bool hasMipmaps() const override { return false; }
};

class CrispAtlasTexture final : public CrispAtlasTextureBase {
public:
    explicit CrispAtlasTexture(CrispGlyphAtlas* atlas)
        : CrispAtlasTextureBase(QSGTexture::Nearest), m_atlas(atlas) {}
    ~CrispAtlasTexture() override {
        // 析构若在非渲染线程触发（例如窗口已析构或退出阶段），严禁销毁 QRhiTexture
        abandonRhiResources();
    }

    QRhiTexture* rhiTexture() const override { return m_rhiTexture.get(); }
    QSize textureSize() const override { return m_size; }
    [[nodiscard]] bool hasRhiResources() const noexcept {
        return m_rhiTexture != nullptr || !m_retiredTextures.empty();
    }

    /// 仅在渲染线程调用：真正销毁本窗口持有的所有 QRhiTexture。
    void releaseRhiResources() {
        m_rhiTexture.reset();
        m_retiredTextures.clear();
        m_frameIndex = 0;
        m_uploadedGeneration = 0;
        m_uploadedDirtyCursor = 0;
        m_size = {};
    }

    /// 仅清理 CPU 侧记账并放弃裸指针所有权，绝不在 GUI 线程或已销毁的 QRhi 上触发 delete。
    void abandonRhiResources() noexcept {
        [[maybe_unused]] QRhiTexture* detachedCurrent = m_rhiTexture.release();
        for (auto& [retiredFrame, tex] : m_retiredTextures) {
            Q_UNUSED(retiredFrame);
            [[maybe_unused]] QRhiTexture* detachedRetired = tex.release();
        }
        m_retiredTextures.clear();
        m_frameIndex = 0;
        m_uploadedGeneration = 0;
        m_uploadedDirtyCursor = 0;
        m_size = {};
    }

    /// 仅在渲染线程每帧 beforeRendering 调用一次：递增真实帧计数并摘出已满 3 帧的过期纹理。
    std::vector<std::unique_ptr<QRhiTexture>> advanceFrameAndTakeExpired() {
        ++m_frameIndex;
        std::vector<std::unique_ptr<QRhiTexture>> expired;
        const uint64_t frame = m_frameIndex;
        auto it = m_retiredTextures.begin();
        while (it != m_retiredTextures.end()) {
            if (frame >= it->first + 3u) {
                expired.push_back(std::move(it->second));
                it = m_retiredTextures.erase(it);
            } else {
                ++it;
            }
        }
        return expired;
    }

    void commitTextureOperations(QRhi* rhi, QRhiResourceUpdateBatch* resourceUpdates) override {
        if (m_atlas && rhi && resourceUpdates) {
            m_atlas->uploadToRhi(rhi, resourceUpdates, m_rhiTexture, m_retiredTextures,
                                 m_frameIndex, m_size, m_uploadedGeneration, m_uploadedDirtyCursor);
        }
    }

private:
    CrispGlyphAtlas* m_atlas = nullptr;
    std::unique_ptr<QRhiTexture> m_rhiTexture;
    std::vector<std::pair<uint64_t, std::unique_ptr<QRhiTexture>>> m_retiredTextures;
    uint64_t m_frameIndex = 0;
    QSize m_size;
    uint64_t m_uploadedGeneration = 0;
    size_t m_uploadedDirtyCursor = 0;
};

class CrispAtlasLinearProxy final : public CrispAtlasTextureBase {
public:
    explicit CrispAtlasLinearProxy(CrispAtlasTexture* primary)
        : CrispAtlasTextureBase(QSGTexture::Linear), m_primary(primary) {}

    QRhiTexture* rhiTexture() const override { return m_primary ? m_primary->rhiTexture() : nullptr; }
    QSize textureSize() const override { return m_primary ? m_primary->textureSize() : QSize(); }
    void commitTextureOperations(QRhi* rhi, QRhiResourceUpdateBatch* updates) override {
        if (m_primary) m_primary->commitTextureOperations(rhi, updates);
    }

private:
    CrispAtlasTexture* m_primary = nullptr;
};

namespace {

/// 渲染线程安全清理任务：仅在 run()（渲染线程）中销毁 QRhiTexture；若未执行即析构则只放弃句柄。
class CrispAtlasRenderCleanupJob final : public QRunnable {
public:
    CrispAtlasRenderCleanupJob(std::unique_ptr<CrispAtlasLinearProxy> linear,
                               std::unique_ptr<CrispAtlasTexture> nearest)
        : m_linear(std::move(linear)), m_nearest(std::move(nearest)) {}

    ~CrispAtlasRenderCleanupJob() override {
        if (m_nearest) m_nearest->abandonRhiResources();
    }

    void run() override {
        if (m_nearest) m_nearest->releaseRhiResources();
        m_linear.reset();
        m_nearest.reset();
    }

private:
    std::unique_ptr<CrispAtlasLinearProxy> m_linear;
    std::unique_ptr<CrispAtlasTexture> m_nearest;
};

}  // namespace

CrispGlyphAtlas& CrispGlyphAtlas::instance() {
    static CrispGlyphAtlas s_atlas;
    return s_atlas;
}

CrispGlyphAtlas::CrispGlyphAtlas() {
    {
        QMutexLocker locker(&m_atlasMutex);
        resetAtlasLocked(kInitialSize);
    }
    qAddPostRoutine([]() { CrispGlyphAtlas::instance().disconnectAllWindowsOnQuit(); });
}

CrispGlyphAtlas::~CrispGlyphAtlas() { disconnectAllWindowsOnQuit(); }

void CrispGlyphAtlas::disconnectAllWindowsOnQuit() {
    std::vector<QMetaObject::Connection> conns;
    std::unordered_map<QQuickWindow*, WindowEntry> drained;
    {
        QMutexLocker locker(&m_windowsMutex);
        for (auto& [win, entry] : m_windows) {
            Q_UNUSED(win);
            if (entry.beforeRenderConn) conns.push_back(entry.beforeRenderConn);
            if (entry.invalidatedConn) conns.push_back(entry.invalidatedConn);
            if (entry.destroyedConn) conns.push_back(entry.destroyedConn);
            // 退出阶段运行在主线程且 QRhi 可能已销毁：严禁调用 releaseRhiResources()
            if (entry.nearest) entry.nearest->abandonRhiResources();
        }
        drained = std::move(m_windows);
    }
    if (QCoreApplication::instance()) {
        for (const auto& c : conns) QObject::disconnect(c);
    }
}

void CrispGlyphAtlas::notifyAllItemsAtlasReset() {
    const std::vector<CrispTextItem*> snapshot(m_liveItems.begin(), m_liveItems.end());
    for (CrispTextItem* item : snapshot) {
        if (item) item->handleAtlasReset();
    }
}

void CrispGlyphAtlas::resetAtlasLocked(uint32_t newSize) {
    m_size = newSize;
    m_pixels.assign(static_cast<size_t>(m_size) * m_size, 0u);
    m_shelves.clear();
    m_dirtyRects.clear();
    m_cache.clear();
    m_cache.reserve(2048);
    m_nextShelfY = 0;

    // 预留左上角 4×4（中心 2×2 填 255，四周 1px 透明防渗色）供下划线合批绘制
    uint32_t cx = 0, cy = 0;
    if (allocateRectLocked(4, 4, cx, cy)) {
        for (uint32_t r = 1; r <= 2; ++r) {
            const size_t off = static_cast<size_t>(cy + r) * m_size + (cx + 1);
            m_pixels[off] = m_pixels[off + 1] = 255u;
        }
    }
    ++m_generation;
}

bool CrispGlyphAtlas::allocateRectLocked(uint32_t cellW, uint32_t cellH, uint32_t& outX,
                                         uint32_t& outY) {
    if (cellW == 0 || cellH == 0 || cellW > m_size || cellH > m_size) return false;

    int bestIdx = -1, fallbackIdx = -1;
    uint32_t bestWaste = UINT32_MAX;
    for (size_t i = 0; i < m_shelves.size(); ++i) {
        const Shelf& s = m_shelves[i];
        if (s.height < cellH || s.nextX + cellW > m_size) continue;
        if (fallbackIdx < 0) fallbackIdx = static_cast<int>(i);
        if (const uint32_t waste = s.height - cellH; waste <= 10 && waste < bestWaste) {
            bestWaste = waste;
            bestIdx = static_cast<int>(i);
            if (waste == 0) break;
        }
    }

    auto commitShelf = [&](int idx) {
        Shelf& s = m_shelves[static_cast<size_t>(idx)];
        outX = s.nextX;
        outY = s.y;
        s.nextX += cellW;
        return true;
    };

    if (bestIdx >= 0) return commitShelf(bestIdx);
    const uint32_t shelfH = std::min(m_size - m_nextShelfY, ((cellH + 3u) & ~3u));
    if (shelfH >= cellH && m_nextShelfY + shelfH <= m_size) {
        outX = 0;
        outY = m_nextShelfY;
        m_shelves.push_back({m_nextShelfY, shelfH, cellW});
        m_nextShelfY += shelfH;
        return true;
    }
    return fallbackIdx >= 0 ? commitShelf(fallbackIdx) : false;
}

bool CrispGlyphAtlas::lookup(const CrispGlyphKey& key, CrispCachedGlyph& outGlyph) const {
    QMutexLocker locker(&m_atlasMutex);
    const auto it = m_cache.find(key);
    if (it == m_cache.end()) return false;
    outGlyph = it->second;
    return true;
}

void CrispGlyphAtlas::insertEmpty(const CrispGlyphKey& key) {
    QMutexLocker locker(&m_atlasMutex);
    CrispCachedGlyph g;
    g.empty = true;
    m_cache.emplace(key, g);
}

CrispCachedGlyph CrispGlyphAtlas::insertBitmap(const CrispGlyphKey& key, const QImage& alphaMask,
                                               int bearingX, int bearingY,
                                               uint64_t& outGeneration) {
    bool didResetAtlas = false;
    CrispCachedGlyph result;
    {
        QMutexLocker locker(&m_atlasMutex);
        if (const auto it = m_cache.find(key); it != m_cache.end()) {
            outGeneration = m_generation;
            return it->second;
        }

        const uint32_t w = static_cast<uint32_t>(std::max(0, alphaMask.width()));
        const uint32_t h = static_cast<uint32_t>(std::max(0, alphaMask.height()));
        if (w == 0 || h == 0 || w + 2 > kMaxSize || h + 2 > kMaxSize) {
            result.empty = true;
            m_cache.emplace(key, result);
            outGeneration = m_generation;
            return result;
        }

        constexpr uint32_t kPad = 1;
        uint32_t cellX = 0, cellY = 0;
        if (!allocateRectLocked(w + kPad * 2, h + kPad * 2, cellX, cellY)) {
            resetAtlasLocked(kMaxSize);
            didResetAtlas = true;
            if (!allocateRectLocked(w + kPad * 2, h + kPad * 2, cellX, cellY)) {
                result.empty = true;
                outGeneration = m_generation;
                locker.unlock();
                notifyAllItemsAtlasReset();
                return result;
            }
        }

        const uint32_t dstX = cellX + kPad, dstY = cellY + kPad;
        const QImage::Format fmt = alphaMask.format();
        const bool directCopy = (fmt == QImage::Format_Alpha8 || fmt == QImage::Format_Grayscale8 ||
                                 fmt == QImage::Format_Indexed8);
        const QImage converted =
            directCopy ? QImage()
                       : alphaMask.convertToFormat(
                             (fmt == QImage::Format_Mono || fmt == QImage::Format_MonoLSB)
                                 ? QImage::Format_Grayscale8
                                 : QImage::Format_Alpha8);
        const QImage& srcImg = directCopy ? alphaMask : converted;
        for (uint32_t row = 0; row < h; ++row) {
            std::memcpy(m_pixels.data() + static_cast<size_t>(dstY + row) * m_size + dstX,
                        srcImg.constScanLine(static_cast<int>(row)), w);
        }

        m_dirtyRects.push_back({static_cast<uint16_t>(dstX), static_cast<uint16_t>(dstY),
                                static_cast<uint16_t>(w), static_cast<uint16_t>(h)});

        const float invSize = 1.0f / static_cast<float>(m_size);
        result = {static_cast<float>(dstX) * invSize,
                  static_cast<float>(dstY) * invSize,
                  static_cast<float>(dstX + w) * invSize,
                  static_cast<float>(dstY + h) * invSize,
                  static_cast<int16_t>(std::clamp(bearingX, -32768, 32767)),
                  static_cast<int16_t>(std::clamp(bearingY, -32768, 32767)),
                  static_cast<uint16_t>(w),
                  static_cast<uint16_t>(h),
                  false};
        m_cache.emplace(key, result);
        outGeneration = m_generation;
    }

    if (didResetAtlas) notifyAllItemsAtlasReset();
    return result;
}

QSGTexture* CrispGlyphAtlas::textureForWindow(QQuickWindow* window,
                                              QSGTexture::Filtering filtering) {
    if (!window) return nullptr;
    QSGTexture* result = nullptr;
    bool newlyInserted = false;
    {
        QMutexLocker locker(&m_windowsMutex);
        auto it = m_windows.find(window);
        if (it == m_windows.end()) {
            WindowEntry entry;
            entry.nearest = std::make_unique<CrispAtlasTexture>(this);
            entry.linear = std::make_unique<CrispAtlasLinearProxy>(entry.nearest.get());
            it = m_windows.emplace(window, std::move(entry)).first;
            newlyInserted = true;
        }
        result = (filtering == QSGTexture::Linear)
                     ? static_cast<QSGTexture*>(it->second.linear.get())
                     : static_cast<QSGTexture*>(it->second.nearest.get());
    }
    if (newlyInserted) {
        // 在锁外连接 Qt 信号，避免与 Qt 内部 SignalSlotLock 形成跨线程锁序反转
        auto brConn = QObject::connect(
            window, &QQuickWindow::beforeRendering, window,
            [this, window]() { advanceWindowFrame(window); }, Qt::DirectConnection);
        auto invConn = QObject::connect(
            window, &QQuickWindow::sceneGraphInvalidated, window,
            [this, window]() { releaseWindow(window, true); }, Qt::DirectConnection);
        auto dstConn = QObject::connect(window, &QObject::destroyed, window,
                                        [this, window]() { cleanupDestroyedWindow(window); });
        QMutexLocker locker(&m_windowsMutex);
        if (auto it = m_windows.find(window); it != m_windows.end()) {
            it->second.beforeRenderConn = brConn;
            it->second.invalidatedConn = invConn;
            it->second.destroyedConn = dstConn;
        } else {
            locker.unlock();
            QObject::disconnect(brConn);
            QObject::disconnect(invConn);
            QObject::disconnect(dstConn);
        }
    }
    return result;
}

void CrispGlyphAtlas::advanceWindowFrame(QQuickWindow* window) {
    std::vector<std::unique_ptr<QRhiTexture>> expired;
    {
        QMutexLocker locker(&m_windowsMutex);
        const auto it = m_windows.find(window);
        if (it == m_windows.end() || !it->second.nearest) return;
        expired = it->second.nearest->advanceFrameAndTakeExpired();
    }
    // expired 在锁外于渲染线程自动析构，安全释放满 3 帧的旧 QRhiTexture
}

void CrispGlyphAtlas::uploadToRhi(
    QRhi* rhi, QRhiResourceUpdateBatch* updates, std::unique_ptr<QRhiTexture>& textureSlot,
    std::vector<std::pair<uint64_t, std::unique_ptr<QRhiTexture>>>& retiredTextures,
    uint64_t currentFrame, QSize& uploadedSize, uint64_t& uploadedGeneration,
    size_t& uploadedDirtyCursor) const {
    if (!rhi || !updates) return;
    retiredTextures.erase(
        std::remove_if(retiredTextures.begin(), retiredTextures.end(),
                       [currentFrame](const auto& p) { return currentFrame >= p.first + 3u; }),
        retiredTextures.end());

    // 在 m_atlasMutex 锁内一次性快照连续行带 [minY, maxY)，绝不在持锁状态调用 QRhi API
    bool needFull = false;
    QSize targetSize;
    QByteArray uploadBytes;
    int uploadY = 0, uploadH = 0;
    uint32_t stride = 0;
    uint64_t nextGen = 0;
    size_t nextCursor = 0;

    {
        QMutexLocker locker(&m_atlasMutex);
        targetSize = QSize(static_cast<int>(m_size), static_cast<int>(m_size));
        stride = m_size;
        nextGen = m_generation;
        nextCursor = m_dirtyRects.size();
        needFull = !textureSlot || (uploadedSize != targetSize) ||
                   (uploadedGeneration != m_generation) ||
                   (uploadedDirtyCursor > m_dirtyRects.size());

        if (needFull) {
            uploadBytes = QByteArray(reinterpret_cast<const char*>(m_pixels.data()),
                                     static_cast<qsizetype>(m_pixels.size()));
            uploadH = static_cast<int>(m_size);
        } else {
            if (uploadedDirtyCursor == m_dirtyRects.size()) return;
            uint32_t minY = m_size, maxY = 0;
            for (size_t i = uploadedDirtyCursor; i < m_dirtyRects.size(); ++i) {
                const CrispDirtyRect r = m_dirtyRects[i];
                if (r.w == 0 || r.h == 0 || static_cast<uint32_t>(r.x) + r.w > m_size ||
                    static_cast<uint32_t>(r.y) + r.h > m_size) {
                    continue;
                }
                minY = std::min(minY, static_cast<uint32_t>(r.y));
                maxY = std::max(maxY, static_cast<uint32_t>(r.y) + r.h);
            }
            if (minY >= maxY) {
                uploadedDirtyCursor = nextCursor;
                return;
            }
            uploadY = static_cast<int>(minY);
            uploadH = static_cast<int>(maxY - minY);
            uploadBytes = QByteArray(
                reinterpret_cast<const char*>(m_pixels.data() + static_cast<size_t>(minY) * m_size),
                static_cast<qsizetype>(static_cast<size_t>(uploadH) * m_size));
        }
    }

    if (needFull) {
        std::unique_ptr<QRhiTexture> nextTex(
            rhi->newTexture(QRhiTexture::R8, targetSize, 1, QRhiTexture::Flags{}));
        if (!nextTex || !nextTex->create()) return;
        if (textureSlot) retiredTextures.emplace_back(currentFrame, std::move(textureSlot));
        textureSlot = std::move(nextTex);
        uploadedSize = targetSize;
        uploadedGeneration = nextGen;
    }

    QRhiTextureSubresourceUploadDescription desc(uploadBytes);
    desc.setSourceSize(QSize(static_cast<int>(stride), uploadH));
    desc.setDestinationTopLeft(QPoint(0, uploadY));
    desc.setDataStride(stride);
    updates->uploadTexture(textureSlot.get(), QRhiTextureUploadEntry(0, 0, desc));
    uploadedDirtyCursor = nextCursor;
}

void CrispGlyphAtlas::cleanupDestroyedWindow(QQuickWindow* window) {
    WindowEntry entry;
    {
        QMutexLocker locker(&m_windowsMutex);
        const auto it = m_windows.find(window);
        if (it == m_windows.end()) return;
        entry = std::move(it->second);
        m_windows.erase(it);
    }
    if (entry.beforeRenderConn) QObject::disconnect(entry.beforeRenderConn);
    if (entry.invalidatedConn) QObject::disconnect(entry.invalidatedConn);
    if (entry.destroyedConn) QObject::disconnect(entry.destroyedConn);
    // window 正在 ~QObject 中，QQuickWindow 与 QRhi 均已销毁：仅释放 CPU 侧条目
    if (entry.nearest) entry.nearest->abandonRhiResources();
}

void CrispGlyphAtlas::releaseWindow(QQuickWindow* window, bool onRenderThread) {
    WindowEntry entry;
    {
        QMutexLocker locker(&m_windowsMutex);
        const auto it = m_windows.find(window);
        if (it == m_windows.end()) return;
        entry = std::move(it->second);
        m_windows.erase(it);
    }
    if (entry.beforeRenderConn) QObject::disconnect(entry.beforeRenderConn);
    if (entry.invalidatedConn) QObject::disconnect(entry.invalidatedConn);
    if (entry.destroyedConn) QObject::disconnect(entry.destroyedConn);
    if (onRenderThread) {
        if (entry.nearest) entry.nearest->releaseRhiResources();
        return;
    }
    // 非渲染线程路径：若窗口仍在运行 Scene Graph，则投递到渲染线程安全销毁；否则仅放弃 RHI 句柄
    if (entry.nearest && window && window->isSceneGraphInitialized()) {
        window->scheduleRenderJob(
            new CrispAtlasRenderCleanupJob(std::move(entry.linear), std::move(entry.nearest)),
            QQuickWindow::BeforeSynchronizingStage);
        if (window->isExposed()) window->update();
        return;
    }
    if (entry.nearest) entry.nearest->abandonRhiResources();
}

}  // namespace miaopic
