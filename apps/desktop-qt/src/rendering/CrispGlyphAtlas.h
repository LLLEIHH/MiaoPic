#pragma once

#include <QImage>
#include <QMetaObject>
#include <QMutex>
#include <QPointF>
#include <QSGTexture>
#include <QSize>

#include <cstddef>
#include <cstdint>
#include <memory>
#include <unordered_map>
#include <unordered_set>
#include <utility>
#include <vector>

class QQuickWindow;
class QRhi;
class QRhiResourceUpdateBatch;
class QRhiTexture;

namespace miaopic {

class CrispTextItem;

struct CrispGlyphKey {
    uint64_t faceHash = 0;
    int32_t faceIndex = 0;
    uint32_t glyphId = 0;
    uint16_t pixelSizePx = 0;
    uint16_t wghtQuantized = 400;
    uint8_t subpixelBinX = 0;
    uint8_t italic = 0;
    bool operator==(const CrispGlyphKey&) const noexcept = default;
};

struct CrispGlyphKeyHash {
    size_t operator()(const CrispGlyphKey& k) const noexcept {
        uint64_t h = k.faceHash ^ 0x9E3779B97F4A7C15ULL;
        h = (h ^ static_cast<uint64_t>(k.faceIndex)) * 0xBF58476D1CE4E5B9ULL;
        h = (h ^ static_cast<uint64_t>(k.glyphId)) * 0x94D049BB133111EBULL;
        const uint64_t pack = (static_cast<uint64_t>(k.pixelSizePx) << 32) |
                              (static_cast<uint64_t>(k.wghtQuantized) << 16) |
                              (static_cast<uint64_t>(k.subpixelBinX) << 8) |
                              static_cast<uint64_t>(k.italic);
        h ^= pack;
        h ^= (h >> 30);
        h *= 0xBF58476D1CE4E5B9ULL;
        h ^= (h >> 27);
        return static_cast<size_t>(h);
    }
};

struct CrispCachedGlyph {
    float u0 = 0.0f, v0 = 0.0f, u1 = 0.0f, v1 = 0.0f;
    int16_t bearingX = 0, bearingY = 0;
    uint16_t width = 0, height = 0;
    bool empty = false;
};

struct CrispDirtyRect {
    uint16_t x = 0, y = 0, w = 0, h = 0;
};

class CrispAtlasTexture;
class CrispAtlasLinearProxy;

/// 全局共享 R8 单通道字形图集与多窗口 QRhiTexture 管理器。
class CrispGlyphAtlas final {
public:
    static constexpr uint32_t kInitialSize = 1024;
    static constexpr uint32_t kMaxSize = 2048;

    static CrispGlyphAtlas& instance();

    [[nodiscard]] uint64_t generation() const { QMutexLocker l(&m_atlasMutex); return m_generation; }
    [[nodiscard]] QPointF solidWhiteUv() const {
        QMutexLocker l(&m_atlasMutex);
        const qreal uv = 2.0 / static_cast<qreal>(m_size);
        return {uv, uv};
    }

    bool lookup(const CrispGlyphKey& key, CrispCachedGlyph& outGlyph) const;
    void insertEmpty(const CrispGlyphKey& key);
    CrispCachedGlyph insertBitmap(const CrispGlyphKey& key, const QImage& alphaMask,
                                  int bearingX, int bearingY, uint64_t& outGeneration);

    QSGTexture* textureForWindow(QQuickWindow* window, QSGTexture::Filtering filtering);

    void uploadToRhi(QRhi* rhi, QRhiResourceUpdateBatch* updates,
                     std::unique_ptr<QRhiTexture>& textureSlot,
                     std::vector<std::pair<uint64_t, std::unique_ptr<QRhiTexture>>>& retiredTextures,
                     uint64_t currentFrame, QSize& uploadedSize, uint64_t& uploadedGeneration,
                     size_t& uploadedDirtyCursor) const;

    void releaseWindow(QQuickWindow* window, bool onRenderThread);
    void registerTextItem(CrispTextItem* item) { if (item) m_liveItems.insert(item); }
    void unregisterTextItem(CrispTextItem* item) { m_liveItems.erase(item); }

private:
    CrispGlyphAtlas();
    ~CrispGlyphAtlas();

    struct Shelf {
        uint32_t y = 0, height = 0, nextX = 0;
    };
    struct WindowEntry {
        std::unique_ptr<CrispAtlasTexture> nearest;
        std::unique_ptr<CrispAtlasLinearProxy> linear;
        QMetaObject::Connection beforeRenderConn;
        QMetaObject::Connection invalidatedConn;
        QMetaObject::Connection destroyedConn;
    };

    void advanceWindowFrame(QQuickWindow* window);
    void cleanupDestroyedWindow(QQuickWindow* window);
    void resetAtlasLocked(uint32_t newSize);
    bool allocateRectLocked(uint32_t cellW, uint32_t cellH, uint32_t& outX, uint32_t& outY);
    void notifyAllItemsAtlasReset();
    void disconnectAllWindowsOnQuit();

    mutable QMutex m_atlasMutex;
    uint32_t m_size = kInitialSize;
    uint64_t m_generation = 1;
    uint32_t m_nextShelfY = 0;
    std::vector<uint8_t> m_pixels;
    std::vector<Shelf> m_shelves;
    std::vector<CrispDirtyRect> m_dirtyRects;
    std::unordered_map<CrispGlyphKey, CrispCachedGlyph, CrispGlyphKeyHash> m_cache;

    QMutex m_windowsMutex;
    std::unordered_map<QQuickWindow*, WindowEntry> m_windows;
    std::unordered_set<CrispTextItem*> m_liveItems;
};

}  // namespace miaopic
