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
#include <vector>

class QQuickWindow;
class QRhi;
class QRhiResourceUpdateBatch;
class QRhiTexture;

namespace miaopic {

/// 全局字形图集缓存键：完全基于字体值语义（零悬空指针风险），支持多字体回退、VF wght、斜体与 4 分桶亚像素。
struct CrispGlyphKey {
    uint64_t faceHash = 0;
    int32_t faceIndex = 0;
    uint32_t glyphId = 0;
    uint16_t pixelSizePx = 0;
    uint16_t wghtQuantized = 400;
    uint8_t subpixelBinX = 0;  // 0..3 => 0.00 / 0.25 / 0.50 / 0.75 px
    uint8_t italic = 0;

    bool operator==(const CrispGlyphKey& o) const noexcept {
        return faceHash == o.faceHash && faceIndex == o.faceIndex && glyphId == o.glyphId &&
               pixelSizePx == o.pixelSizePx && wghtQuantized == o.wghtQuantized &&
               subpixelBinX == o.subpixelBinX && italic == o.italic;
    }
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
    float u0 = 0.0f;
    float v0 = 0.0f;
    float u1 = 0.0f;
    float v1 = 0.0f;
    int16_t bearingX = 0;  // 相对画笔 X 的物理像素左偏移
    int16_t bearingY = 0;  // 相对基线 Y 的物理像素顶偏移（通常为负值，向上）
    uint16_t width = 0;    // 物理像素宽
    uint16_t height = 0;   // 物理像素高
    bool empty = false;    // 空格/不可见控制符
};

struct CrispDirtyRect {
    uint16_t x = 0;
    uint16_t y = 0;
    uint16_t w = 0;
    uint16_t h = 0;
};

class CrispAtlasTexture;
class CrispAtlasLinearProxy;

/// 全局共享 R8 单通道字形图集与多窗口 QRhiTexture 管理器。
/// - CPU 端写入（lookup/insert）仅在 GUI 线程调用；
/// - GPU 端上传（syncWindowTexture）在各窗口 Scene Graph 渲染线程经短临界区增量上传；
/// - 单窗口独立维护上传游标，确保主窗口 / 置顶预览窗 / 菜单弹窗共享同一 CPU 图集且互不漏字。
class CrispGlyphAtlas final {
public:
    static constexpr uint32_t kInitialSize = 1024;
    static constexpr uint32_t kMaxSize = 2048;

    static CrispGlyphAtlas& instance();

    [[nodiscard]] uint64_t generation() const;
    [[nodiscard]] uint32_t atlasSize() const;
    [[nodiscard]] QPointF solidWhiteUv() const;

    /// 查询缓存；命中返回 true 并填充 outGlyph。
    bool lookup(const CrispGlyphKey& key, CrispCachedGlyph& outGlyph) const;

    /// 插入空白字形（如空格）以跳过重复光栅化。
    void insertEmpty(const CrispGlyphKey& key);

    /// 写入 8-bit 灰度覆盖率位图并返回缓存项（若图集满将自动扩容至 2048 或温和重置代际）。
    CrispCachedGlyph insertBitmap(const CrispGlyphKey& key, const QImage& alphaMask,
                                  int bearingX, int bearingY, uint64_t& outGeneration);

    /// 获取当前窗口专属的 R8 Scene Graph 纹理（支持 Nearest 与 Linear 切换）。
    QSGTexture* textureForWindow(QQuickWindow* window, QSGTexture::Filtering filtering);

    /// 供 CrispAtlasTexture::commitTextureOperations 调用：执行全量或脏矩形增量上传。
    void uploadToRhi(QRhi* rhi, QRhiResourceUpdateBatch* updates,
                     std::unique_ptr<QRhiTexture>& textureSlot,
                     std::vector<std::unique_ptr<QRhiTexture>>& retiredTextures,
                     QSize& uploadedSize, uint64_t& uploadedGeneration,
                     size_t& uploadedDirtyCursor) const;

    void releaseWindow(QQuickWindow* window);

private:
    CrispGlyphAtlas();
    ~CrispGlyphAtlas();

    struct Shelf {
        uint32_t y = 0;
        uint32_t height = 0;
        uint32_t nextX = 0;
    };

    struct WindowEntry {
        std::unique_ptr<CrispAtlasTexture> nearest;
        std::unique_ptr<CrispAtlasLinearProxy> linear;
        QMetaObject::Connection invalidatedConn;
        QMetaObject::Connection destroyedConn;
    };

    void resetAtlasLocked(uint32_t newSize);
    bool allocateRectLocked(uint32_t cellW, uint32_t cellH, uint32_t& outX, uint32_t& outY);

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
};

}  // namespace miaopic
