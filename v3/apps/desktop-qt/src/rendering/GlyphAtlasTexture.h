#pragma once

#include <QMutex>
#include <QQuickWindow>
#include <QSGTexture>
#include <QSize>

#include <cstdint>
#include <memory>
#include <unordered_map>

namespace miaopic {

class TextEngineService;

/// 共享 R8 单通道字形图集纹理（封装 `QRhiTexture::R8` + 脏矩形增量上传）。
class GlyphAtlasTexture final : public QSGTexture {
    Q_OBJECT

public:
    explicit GlyphAtlasTexture(TextEngineService* service, QSGTexture::Filtering filtering);
    ~GlyphAtlasTexture() override;

    qint64 comparisonKey() const override;
    QRhiTexture* rhiTexture() const override { return m_rhiTexture.get(); }
    QSize textureSize() const override { return m_size; }
    bool hasAlphaChannel() const override { return true; }
    bool hasMipmaps() const override { return false; }

    void commitTextureOperations(QRhi* rhi, QRhiResourceUpdateBatch* resourceUpdates) override;

    /// 供关联的 Linear 代理纹理共享底层 `QRhiTexture*`（零显存复制）。
    void releaseRhiResources();

private:
    TextEngineService* m_service = nullptr;
    std::unique_ptr<QRhiTexture> m_rhiTexture;
    QSize m_size;
    uint64_t m_uploadedGeneration = 0;
};

/// 轻量代理纹理：复用 `GlyphAtlasTexture` 的同一份 `QRhiTexture::R8`，仅切换为 `Linear` 采样供动画态使用。
class GlyphAtlasLinearProxy final : public QSGTexture {
    Q_OBJECT

public:
    explicit GlyphAtlasLinearProxy(GlyphAtlasTexture* primary);
    ~GlyphAtlasLinearProxy() override = default;

    qint64 comparisonKey() const override;
    QRhiTexture* rhiTexture() const override;
    QSize textureSize() const override;
    bool hasAlphaChannel() const override { return true; }
    bool hasMipmaps() const override { return false; }

    void commitTextureOperations(QRhi* rhi, QRhiResourceUpdateBatch* resourceUpdates) override;

private:
    GlyphAtlasTexture* m_primary = nullptr;
};

/// 按窗口维度管理全局共享 R8 字形图集纹理（支持静态 Nearest 与动画态 Linear 零复制共享）。
class GlyphAtlasManager final {
public:
    static GlyphAtlasManager& instance();

    /// 返回目标窗口绑定的共享 R8 图集纹理（静态文本传 `Nearest`，缩放/旋转动画传 `Linear`）。
    QSGTexture* textureForWindow(QQuickWindow* window, QSGTexture::Filtering filtering);

private:
    struct WindowEntry {
        std::unique_ptr<GlyphAtlasTexture> nearest;
        std::unique_ptr<GlyphAtlasLinearProxy> linear;
    };

    void releaseWindow(QQuickWindow* window);

    QMutex m_mutex;
    std::unordered_map<QQuickWindow*, WindowEntry> m_entries;
};

}  // namespace miaopic
