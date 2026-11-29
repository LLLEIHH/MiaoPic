#include "rendering/GlyphAtlasTexture.h"

#include <QByteArray>
#include <QMutexLocker>
#include <QPoint>

#include <rhi/qrhi.h>

#include <cstring>

#include "rendering/TextEngineService.h"

namespace miaopic {

namespace {

struct RhiUploadContext {
    QRhi* rhi = nullptr;
    QRhiResourceUpdateBatch* updates = nullptr;
    std::unique_ptr<QRhiTexture>* textureSlot = nullptr;
    QSize* sizeSlot = nullptr;
    uint64_t* genSlot = nullptr;
};

void uploadAtlasCallback(uint32_t atlasSize, uint64_t atlasGeneration, const uint8_t* pixelsPtr,
                         uintptr_t pixelsLen, const MiaoFfiAtlasDirtyRect* dirtyRectsPtr,
                         uintptr_t dirtyRectsLen, void* userData) {
    auto* ctx = static_cast<RhiUploadContext*>(userData);
    if (ctx == nullptr || ctx->rhi == nullptr || ctx->updates == nullptr || pixelsPtr == nullptr ||
        atlasSize == 0 || pixelsLen < static_cast<size_t>(atlasSize) * atlasSize) {
        return;
    }

    const QSize targetSize(static_cast<int>(atlasSize), static_cast<int>(atlasSize));
    const bool needRecreate = !(*ctx->textureSlot) || (*ctx->sizeSlot != targetSize) ||
                              (*ctx->genSlot != atlasGeneration);

    if (needRecreate) {
        ctx->textureSlot->reset(
            ctx->rhi->newTexture(QRhiTexture::R8, targetSize, 1, QRhiTexture::Flags{}));
        if (!(*ctx->textureSlot) || !(*ctx->textureSlot)->create()) {
            ctx->textureSlot->reset();
            return;
        }
        *ctx->sizeSlot = targetSize;
        *ctx->genSlot = atlasGeneration;

        // 首次创建或扩容代际变化：全量上传一次 R8 缓冲
        QByteArray fullBytes(reinterpret_cast<const char*>(pixelsPtr),
                             static_cast<qsizetype>(static_cast<size_t>(atlasSize) * atlasSize));
        QRhiTextureSubresourceUploadDescription desc(fullBytes);
        desc.setSourceSize(targetSize);
        desc.setDestinationTopLeft(QPoint(0, 0));
        desc.setDataStride(atlasSize);
        ctx->updates->uploadTexture(ctx->textureSlot->get(), QRhiTextureUploadEntry(0, 0, desc));
        return;
    }

    if (dirtyRectsPtr == nullptr || dirtyRectsLen == 0) {
        return;
    }

    // 增量局部脏矩形上传：仅打包每个新光栅化字形的紧凑 R8 像素块
    for (uintptr_t i = 0; i < dirtyRectsLen; ++i) {
        const MiaoFfiAtlasDirtyRect r = dirtyRectsPtr[i];
        if (r.w == 0 || r.h == 0 || r.x + r.w > atlasSize || r.y + r.h > atlasSize) {
            continue;
        }
        QByteArray sub(static_cast<qsizetype>(static_cast<size_t>(r.w) * r.h), Qt::Uninitialized);
        auto* dst = reinterpret_cast<uint8_t*>(sub.data());
        for (uint32_t row = 0; row < r.h; ++row) {
            const uint8_t* srcRow =
                pixelsPtr + static_cast<size_t>(r.y + row) * atlasSize + r.x;
            std::memcpy(dst + static_cast<size_t>(row) * r.w, srcRow, r.w);
        }

        QRhiTextureSubresourceUploadDescription desc(sub);
        desc.setSourceSize(QSize(static_cast<int>(r.w), static_cast<int>(r.h)));
        desc.setDestinationTopLeft(QPoint(static_cast<int>(r.x), static_cast<int>(r.y)));
        desc.setDataStride(r.w);
        ctx->updates->uploadTexture(ctx->textureSlot->get(), QRhiTextureUploadEntry(0, 0, desc));
    }
}

}  // namespace

GlyphAtlasTexture::GlyphAtlasTexture(TextEngineService* service, QSGTexture::Filtering filtering)
    : m_service(service) {
    setFiltering(filtering);
    setMipmapFiltering(QSGTexture::None);
    setHorizontalWrapMode(QSGTexture::ClampToEdge);
    setVerticalWrapMode(QSGTexture::ClampToEdge);
}

GlyphAtlasTexture::~GlyphAtlasTexture() {
    releaseRhiResources();
}

qint64 GlyphAtlasTexture::comparisonKey() const {
    return reinterpret_cast<qint64>(this);
}

void GlyphAtlasTexture::releaseRhiResources() {
    m_rhiTexture.reset();
    m_size = QSize();
    m_uploadedGeneration = 0;
}

void GlyphAtlasTexture::commitTextureOperations(QRhi* rhi,
                                                QRhiResourceUpdateBatch* resourceUpdates) {
    if (m_service == nullptr || !m_service->isReady() || rhi == nullptr ||
        resourceUpdates == nullptr) {
        return;
    }

    const bool needFull = !m_rhiTexture;
    RhiUploadContext ctx{
        rhi,
        resourceUpdates,
        &m_rhiTexture,
        &m_size,
        &m_uploadedGeneration,
    };
    m_service->consumeAtlasUpdates(needFull, &uploadAtlasCallback, &ctx);
}

GlyphAtlasLinearProxy::GlyphAtlasLinearProxy(GlyphAtlasTexture* primary) : m_primary(primary) {
    setFiltering(QSGTexture::Linear);
    setMipmapFiltering(QSGTexture::None);
    setHorizontalWrapMode(QSGTexture::ClampToEdge);
    setVerticalWrapMode(QSGTexture::ClampToEdge);
}

qint64 GlyphAtlasLinearProxy::comparisonKey() const {
    return reinterpret_cast<qint64>(this);
}

QRhiTexture* GlyphAtlasLinearProxy::rhiTexture() const {
    return m_primary != nullptr ? m_primary->rhiTexture() : nullptr;
}

QSize GlyphAtlasLinearProxy::textureSize() const {
    return m_primary != nullptr ? m_primary->textureSize() : QSize();
}

void GlyphAtlasLinearProxy::commitTextureOperations(QRhi* rhi,
                                                    QRhiResourceUpdateBatch* resourceUpdates) {
    if (m_primary != nullptr) {
        m_primary->commitTextureOperations(rhi, resourceUpdates);
    }
}

GlyphAtlasManager& GlyphAtlasManager::instance() {
    static GlyphAtlasManager mgr;
    return mgr;
}

QSGTexture* GlyphAtlasManager::textureForWindow(QQuickWindow* window,
                                                QSGTexture::Filtering filtering) {
    auto* svc = TextEngineService::instance();
    if (window == nullptr || svc == nullptr || !svc->isReady()) {
        return nullptr;
    }

    QMutexLocker locker(&m_mutex);
    auto it = m_entries.find(window);
    if (it == m_entries.end()) {
        WindowEntry entry;
        entry.nearest = std::make_unique<GlyphAtlasTexture>(svc, QSGTexture::Nearest);
        entry.linear = std::make_unique<GlyphAtlasLinearProxy>(entry.nearest.get());
        auto [inserted, _] = m_entries.emplace(window, std::move(entry));
        it = inserted;

        // 渲染线程销毁 Scene Graph 时同步释放 QRhiTexture，避免悬空 GPU 资源
        QObject::connect(
            window, &QQuickWindow::sceneGraphInvalidated, window,
            [this, window]() { releaseWindow(window); }, Qt::DirectConnection);
        QObject::connect(window, &QObject::destroyed, window,
                         [this, window]() { releaseWindow(window); });
    }
    return (filtering == QSGTexture::Linear) ? static_cast<QSGTexture*>(it->second.linear.get())
                                             : static_cast<QSGTexture*>(it->second.nearest.get());
}

void GlyphAtlasManager::releaseWindow(QQuickWindow* window) {
    QMutexLocker locker(&m_mutex);
    auto it = m_entries.find(window);
    if (it != m_entries.end()) {
        if (it->second.nearest) {
            it->second.nearest->releaseRhiResources();
        }
        m_entries.erase(it);
    }
}

}  // namespace miaopic
