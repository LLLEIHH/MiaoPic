#include "rendering/CrispGlyphAtlas.h"

#include <QByteArray>
#include <QMutexLocker>
#include <QObject>
#include <QPoint>
#include <QQuickWindow>

#include <rhi/qrhi.h>

#include <algorithm>
#include <cstring>

namespace miaopic {

class CrispAtlasTexture final : public QSGTexture {
public:
    explicit CrispAtlasTexture(CrispGlyphAtlas* atlas) : m_atlas(atlas) {
        setFiltering(QSGTexture::Nearest);
        setMipmapFiltering(QSGTexture::None);
        setHorizontalWrapMode(QSGTexture::ClampToEdge);
        setVerticalWrapMode(QSGTexture::ClampToEdge);
    }

    ~CrispAtlasTexture() override { releaseRhiResources(); }

    qint64 comparisonKey() const override { return reinterpret_cast<qint64>(this); }
    QRhiTexture* rhiTexture() const override { return m_rhiTexture.get(); }
    QSize textureSize() const override { return m_size; }
    bool hasAlphaChannel() const override { return true; }
    bool hasMipmaps() const override { return false; }

    void releaseRhiResources() {
        m_rhiTexture.reset();
        m_retiredTextures.clear();
        m_size = QSize();
        m_uploadedGeneration = 0;
        m_uploadedDirtyCursor = 0;
    }

    void commitTextureOperations(QRhi* rhi, QRhiResourceUpdateBatch* resourceUpdates) override {
        if (m_atlas == nullptr || rhi == nullptr || resourceUpdates == nullptr) return;
        m_atlas->uploadToRhi(rhi, resourceUpdates, m_rhiTexture, m_retiredTextures, m_size,
                             m_uploadedGeneration, m_uploadedDirtyCursor);
    }

private:
    CrispGlyphAtlas* m_atlas = nullptr;
    std::unique_ptr<QRhiTexture> m_rhiTexture;
    std::vector<std::unique_ptr<QRhiTexture>> m_retiredTextures;
    QSize m_size;
    uint64_t m_uploadedGeneration = 0;
    size_t m_uploadedDirtyCursor = 0;
};

class CrispAtlasLinearProxy final : public QSGTexture {
public:
    explicit CrispAtlasLinearProxy(CrispAtlasTexture* primary) : m_primary(primary) {
        setFiltering(QSGTexture::Linear);
        setMipmapFiltering(QSGTexture::None);
        setHorizontalWrapMode(QSGTexture::ClampToEdge);
        setVerticalWrapMode(QSGTexture::ClampToEdge);
    }

    qint64 comparisonKey() const override { return reinterpret_cast<qint64>(this); }
    QRhiTexture* rhiTexture() const override { return m_primary ? m_primary->rhiTexture() : nullptr; }
    QSize textureSize() const override { return m_primary ? m_primary->textureSize() : QSize(); }
    bool hasAlphaChannel() const override { return true; }
    bool hasMipmaps() const override { return false; }
    void commitTextureOperations(QRhi* rhi, QRhiResourceUpdateBatch* updates) override {
        if (m_primary) m_primary->commitTextureOperations(rhi, updates);
    }

private:
    CrispAtlasTexture* m_primary = nullptr;
};

CrispGlyphAtlas& CrispGlyphAtlas::instance() {
    static CrispGlyphAtlas s_atlas;
    return s_atlas;
}

CrispGlyphAtlas::CrispGlyphAtlas() {
    QMutexLocker locker(&m_atlasMutex);
    resetAtlasLocked(kInitialSize);
}

CrispGlyphAtlas::~CrispGlyphAtlas() {
    std::vector<QMetaObject::Connection> conns;
    std::unordered_map<QQuickWindow*, WindowEntry> drained;
    {
        QMutexLocker locker(&m_windowsMutex);
        for (auto& [win, entry] : m_windows) {
            Q_UNUSED(win);
            if (entry.invalidatedConn) conns.push_back(entry.invalidatedConn);
            if (entry.destroyedConn) conns.push_back(entry.destroyedConn);
            if (entry.nearest) entry.nearest->releaseRhiResources();
        }
        drained = std::move(m_windows);
    }
    for (const auto& c : conns) QObject::disconnect(c);
}

void CrispGlyphAtlas::resetAtlasLocked(uint32_t newSize) {
    m_size = newSize;
    m_pixels.assign(static_cast<size_t>(m_size) * m_size, 0u);
    m_shelves.clear();
    m_dirtyRects.clear();
    m_cache.clear();
    m_cache.reserve(2048);
    m_nextShelfY = 0;

    // 预留左上角 4×4 单元格，中间 2×2 填满 255（四周 1px 透明防渗色），供下划线合批绘制
    uint32_t cellX = 0;
    uint32_t cellY = 0;
    if (allocateRectLocked(4, 4, cellX, cellY)) {
        for (uint32_t r = 1; r <= 2; ++r) {
            const size_t rowOff = static_cast<size_t>(cellY + r) * m_size + (cellX + 1);
            m_pixels[rowOff] = 255u;
            m_pixels[rowOff + 1] = 255u;
        }
    }
    ++m_generation;
}

bool CrispGlyphAtlas::allocateRectLocked(uint32_t cellW, uint32_t cellH, uint32_t& outX,
                                         uint32_t& outY) {
    if (cellW == 0 || cellH == 0 || cellW > m_size || cellH > m_size) {
        return false;
    }

    // Best-height shelf fit：避免小字形浪费高行空间
    int bestIdx = -1;
    uint32_t bestWaste = UINT32_MAX;
    for (size_t i = 0; i < m_shelves.size(); ++i) {
        const Shelf& s = m_shelves[i];
        if (s.height >= cellH && s.nextX + cellW <= m_size) {
            const uint32_t waste = s.height - cellH;
            if (waste <= 10 && waste < bestWaste) {
                bestWaste = waste;
                bestIdx = static_cast<int>(i);
                if (waste == 0) {
                    break;
                }
            }
        }
    }

    if (bestIdx >= 0) {
        Shelf& s = m_shelves[static_cast<size_t>(bestIdx)];
        outX = s.nextX;
        outY = s.y;
        s.nextX += cellW;
        return true;
    }

    // 开辟新行（按 4px 对齐行高以提升同类字号复用率）
    const uint32_t shelfH = std::min(m_size - m_nextShelfY, ((cellH + 3u) & ~3u));
    if (shelfH >= cellH && m_nextShelfY + shelfH <= m_size) {
        Shelf s;
        s.y = m_nextShelfY;
        s.height = shelfH;
        s.nextX = cellW;
        m_nextShelfY += shelfH;
        m_shelves.push_back(s);
        outX = 0;
        outY = s.y;
        return true;
    }

    // 兜底：若无法新开行，尝试任意能塞下的现有行
    for (Shelf& s : m_shelves) {
        if (s.height >= cellH && s.nextX + cellW <= m_size) {
            outX = s.nextX;
            outY = s.y;
            s.nextX += cellW;
            return true;
        }
    }
    return false;
}

uint64_t CrispGlyphAtlas::generation() const {
    QMutexLocker locker(&m_atlasMutex);
    return m_generation;
}

uint32_t CrispGlyphAtlas::atlasSize() const {
    QMutexLocker locker(&m_atlasMutex);
    return m_size;
}

QPointF CrispGlyphAtlas::solidWhiteUv() const {
    QMutexLocker locker(&m_atlasMutex);
    const qreal uv = 1.5 / static_cast<qreal>(m_size);
    return QPointF(uv, uv);
}

bool CrispGlyphAtlas::lookup(const CrispGlyphKey& key, CrispCachedGlyph& outGlyph) const {
    QMutexLocker locker(&m_atlasMutex);
    const auto it = m_cache.find(key);
    if (it == m_cache.end()) {
        return false;
    }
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
    QMutexLocker locker(&m_atlasMutex);
    if (const auto it = m_cache.find(key); it != m_cache.end()) {
        outGeneration = m_generation;
        return it->second;
    }

    const uint32_t w = static_cast<uint32_t>(std::max(0, alphaMask.width()));
    const uint32_t h = static_cast<uint32_t>(std::max(0, alphaMask.height()));
    if (w == 0 || h == 0 || w + 2 > kMaxSize || h + 2 > kMaxSize) {
        CrispCachedGlyph empty;
        empty.empty = true;
        m_cache.emplace(key, empty);
        outGeneration = m_generation;
        return empty;
    }

    constexpr uint32_t kPad = 1;
    const uint32_t cellW = w + kPad * 2;
    const uint32_t cellH = h + kPad * 2;

    uint32_t cellX = 0;
    uint32_t cellY = 0;
    if (!allocateRectLocked(cellW, cellH, cellX, cellY)) {
        const uint32_t nextSize = (m_size < kMaxSize) ? kMaxSize : kMaxSize;
        resetAtlasLocked(nextSize);
        if (!allocateRectLocked(cellW, cellH, cellX, cellY)) {
            CrispCachedGlyph empty;
            empty.empty = true;
            outGeneration = m_generation;
            return empty;
        }
    }

    const uint32_t dstX = cellX + kPad;
    const uint32_t dstY = cellY + kPad;
    const QImage::Format fmt = alphaMask.format();
    const bool directCopy = (fmt == QImage::Format_Alpha8 || fmt == QImage::Format_Grayscale8 ||
                             fmt == QImage::Format_Indexed8);
    const QImage converted =
        directCopy ? QImage() : alphaMask.convertToFormat(QImage::Format_Alpha8);
    const QImage& srcImg = directCopy ? alphaMask : converted;
    for (uint32_t row = 0; row < h; ++row) {
        uint8_t* dstRow = m_pixels.data() + static_cast<size_t>(dstY + row) * m_size + dstX;
        const uint8_t* srcRow = srcImg.constScanLine(static_cast<int>(row));
        std::memcpy(dstRow, srcRow, w);
    }

    m_dirtyRects.push_back(CrispDirtyRect{
        static_cast<uint16_t>(dstX),
        static_cast<uint16_t>(dstY),
        static_cast<uint16_t>(w),
        static_cast<uint16_t>(h),
    });

    const float invSize = 1.0f / static_cast<float>(m_size);
    CrispCachedGlyph g;
    g.u0 = static_cast<float>(dstX) * invSize;
    g.v0 = static_cast<float>(dstY) * invSize;
    g.u1 = static_cast<float>(dstX + w) * invSize;
    g.v1 = static_cast<float>(dstY + h) * invSize;
    g.bearingX = static_cast<int16_t>(std::clamp(bearingX, -32768, 32767));
    g.bearingY = static_cast<int16_t>(std::clamp(bearingY, -32768, 32767));
    g.width = static_cast<uint16_t>(w);
    g.height = static_cast<uint16_t>(h);
    g.empty = false;

    m_cache.emplace(key, g);
    outGeneration = m_generation;
    return g;
}

QSGTexture* CrispGlyphAtlas::textureForWindow(QQuickWindow* window,
                                              QSGTexture::Filtering filtering) {
    if (window == nullptr) return nullptr;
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
        // 在锁外连接 Qt 信号，彻底避免与 Qt 内部 SignalSlotLock 形成跨线程锁序反转
        QMetaObject::Connection invConn = QObject::connect(
            window, &QQuickWindow::sceneGraphInvalidated, window,
            [this, window]() { releaseWindow(window); }, Qt::DirectConnection);
        QMetaObject::Connection dstConn = QObject::connect(
            window, &QObject::destroyed, window, [this, window]() { releaseWindow(window); });
        QMutexLocker locker(&m_windowsMutex);
        if (auto it = m_windows.find(window); it != m_windows.end()) {
            it->second.invalidatedConn = invConn;
            it->second.destroyedConn = dstConn;
        } else {
            locker.unlock();
            QObject::disconnect(invConn);
            QObject::disconnect(dstConn);
        }
    }
    return result;
}

void CrispGlyphAtlas::uploadToRhi(QRhi* rhi, QRhiResourceUpdateBatch* updates,
                                  std::unique_ptr<QRhiTexture>& textureSlot,
                                  std::vector<std::unique_ptr<QRhiTexture>>& retiredTextures,
                                  QSize& uploadedSize, uint64_t& uploadedGeneration,
                                  size_t& uploadedDirtyCursor) const {
    if (rhi == nullptr || updates == nullptr) return;
    QMutexLocker locker(&m_atlasMutex);
    const QSize targetSize(static_cast<int>(m_size), static_cast<int>(m_size));
    const bool needFull = !textureSlot || (uploadedSize != targetSize) ||
                          (uploadedGeneration != m_generation) ||
                          (uploadedDirtyCursor > m_dirtyRects.size());

    if (needFull) {
        std::unique_ptr<QRhiTexture> nextTex(
            rhi->newTexture(QRhiTexture::R8, targetSize, 1, QRhiTexture::Flags{}));
        if (!nextTex || !nextTex->create()) return;
        if (textureSlot) retiredTextures.push_back(std::move(textureSlot));
        textureSlot = std::move(nextTex);
        uploadedSize = targetSize;
        uploadedGeneration = m_generation;
        uploadedDirtyCursor = m_dirtyRects.size();

        QByteArray fullBytes(reinterpret_cast<const char*>(m_pixels.data()),
                             static_cast<qsizetype>(m_pixels.size()));
        QRhiTextureSubresourceUploadDescription desc(fullBytes);
        desc.setSourceSize(targetSize);
        desc.setDestinationTopLeft(QPoint(0, 0));
        desc.setDataStride(m_size);
        updates->uploadTexture(textureSlot.get(), QRhiTextureUploadEntry(0, 0, desc));
        return;
    }

    if (uploadedDirtyCursor == m_dirtyRects.size()) return;
    for (size_t i = uploadedDirtyCursor; i < m_dirtyRects.size(); ++i) {
        const CrispDirtyRect r = m_dirtyRects[i];
        if (r.w == 0 || r.h == 0 || static_cast<uint32_t>(r.x) + r.w > m_size ||
            static_cast<uint32_t>(r.y) + r.h > m_size) {
            continue;
        }
        QByteArray sub(static_cast<qsizetype>(static_cast<size_t>(r.w) * r.h), Qt::Uninitialized);
        auto* dst = reinterpret_cast<uint8_t*>(sub.data());
        for (uint32_t row = 0; row < r.h; ++row) {
            const uint8_t* srcRow =
                m_pixels.data() + static_cast<size_t>(r.y + row) * m_size + r.x;
            std::memcpy(dst + static_cast<size_t>(row) * r.w, srcRow, r.w);
        }
        QRhiTextureSubresourceUploadDescription desc(sub);
        desc.setSourceSize(QSize(r.w, r.h));
        desc.setDestinationTopLeft(QPoint(r.x, r.y));
        desc.setDataStride(r.w);
        updates->uploadTexture(textureSlot.get(), QRhiTextureUploadEntry(0, 0, desc));
    }
    uploadedDirtyCursor = m_dirtyRects.size();
}

void CrispGlyphAtlas::releaseWindow(QQuickWindow* window) {
    WindowEntry entry;
    bool found = false;
    {
        QMutexLocker locker(&m_windowsMutex);
        if (auto it = m_windows.find(window); it != m_windows.end()) {
            entry = std::move(it->second);
            m_windows.erase(it);
            found = true;
        }
    }
    if (!found) return;
    if (entry.invalidatedConn) QObject::disconnect(entry.invalidatedConn);
    if (entry.destroyedConn) QObject::disconnect(entry.destroyedConn);
    if (entry.nearest) entry.nearest->releaseRhiResources();
}

}  // namespace miaopic
