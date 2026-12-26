#pragma once

#include <QByteArray>
#include <QImage>
#include <QPointer>
#include <QQuickItem>
#include <QString>
#include <QtQmlIntegration/qqmlintegration.h>

#include <atomic>
#include <cstdint>
#include <memory>

namespace miaopic {

struct ThumbGpuState;

/// 零拷贝直出画廊缩略图与单槽位静止 LOD 升级组件（替代 `2×Image + 2×ShaderEffect`）。
///
/// 核心内存优化：
/// - `updatePaintNode()` 完成 GPU 纹理上传后立即释放 CPU `QImage`（`Arc<[u8]>`），消除每张卡片常驻 CPU 像素双持；
/// - 常规缩略图与静止高清 LOD 共用单一 `QSGTexture` 槽位，LOD 就绪后原地替换并销毁旧纹理；
/// - 卡片滚出视口回收或隐藏时异步释放 GPU 纹理，空闲池零 VRAM 驻留；
/// - 仅当源像素显著大于物理显示尺寸（`> 1.45×`）且处于质量档时按需开启 Mipmap。
class MasonryThumbItem : public QQuickItem {
    Q_OBJECT
    QML_ELEMENT

    Q_PROPERTY(bool active READ active WRITE setActive NOTIFY configChanged)
    Q_PROPERTY(QString sourceUrl READ sourceUrl WRITE setSourceUrl NOTIFY configChanged)
    Q_PROPERTY(QString thumbMode READ thumbMode WRITE setThumbMode NOTIFY configChanged)
    Q_PROPERTY(int bucket READ bucket WRITE setBucket NOTIFY configChanged)
    Q_PROPERTY(int thumbRevision READ thumbRevision WRITE setThumbRevision NOTIFY configChanged)
    Q_PROPERTY(QString priority READ priority WRITE setPriority NOTIFY configChanged)
    Q_PROPERTY(int displayEdge READ displayEdge WRITE setDisplayEdge NOTIFY configChanged)
    Q_PROPERTY(bool cacheOnly READ cacheOnly WRITE setCacheOnly NOTIFY configChanged)
    Q_PROPERTY(bool wantLod READ wantLod WRITE setWantLod NOTIFY configChanged)
    Q_PROPERTY(int lodEdge READ lodEdge WRITE setLodEdge NOTIFY configChanged)

    Q_PROPERTY(qreal fitMode READ fitMode WRITE setFitMode NOTIFY renderParamsChanged)
    Q_PROPERTY(qreal topRadius READ topRadius WRITE setTopRadius NOTIFY renderParamsChanged)
    Q_PROPERTY(qreal bottomRadius READ bottomRadius WRITE setBottomRadius NOTIFY renderParamsChanged)
    Q_PROPERTY(QQuickItem* lutSource READ lutSource WRITE setLutSource NOTIFY renderParamsChanged)
    Q_PROPERTY(bool lutEnabled READ lutEnabled WRITE setLutEnabled NOTIFY renderParamsChanged)

    Q_PROPERTY(bool ready READ ready NOTIFY statusChanged)
    Q_PROPERTY(bool failed READ failed NOTIFY statusChanged)
    Q_PROPERTY(int decodedWidth READ decodedWidth NOTIFY statusChanged)
    Q_PROPERTY(int decodedHeight READ decodedHeight NOTIFY statusChanged)
    Q_PROPERTY(bool lodLoaded READ lodLoaded NOTIFY statusChanged)

public:
    explicit MasonryThumbItem(QQuickItem* parent = nullptr);
    ~MasonryThumbItem() override;

    [[nodiscard]] bool active() const noexcept { return m_active; }
    void setActive(bool active);

    [[nodiscard]] QString sourceUrl() const { return m_sourceUrl; }
    void setSourceUrl(const QString& url);

    [[nodiscard]] QString thumbMode() const { return m_thumbMode; }
    void setThumbMode(const QString& mode);

    [[nodiscard]] int bucket() const noexcept { return m_bucket; }
    void setBucket(int bucket);

    [[nodiscard]] int thumbRevision() const noexcept { return m_thumbRevision; }
    void setThumbRevision(int rev);

    [[nodiscard]] QString priority() const { return m_priority; }
    void setPriority(const QString& prio);

    [[nodiscard]] int displayEdge() const noexcept { return m_displayEdge; }
    void setDisplayEdge(int edge);

    [[nodiscard]] bool cacheOnly() const noexcept { return m_cacheOnly; }
    void setCacheOnly(bool cacheOnly);

    [[nodiscard]] bool wantLod() const noexcept { return m_wantLod; }
    void setWantLod(bool wantLod);

    [[nodiscard]] int lodEdge() const noexcept { return m_lodEdge; }
    void setLodEdge(int edge);

    [[nodiscard]] qreal fitMode() const noexcept { return m_fitMode; }
    void setFitMode(qreal fitMode);

    [[nodiscard]] qreal topRadius() const noexcept { return m_topRadius; }
    void setTopRadius(qreal radius);

    [[nodiscard]] qreal bottomRadius() const noexcept { return m_bottomRadius; }
    void setBottomRadius(qreal radius);

    [[nodiscard]] QQuickItem* lutSource() const noexcept { return m_lutSource.data(); }
    void setLutSource(QQuickItem* item);

    [[nodiscard]] bool lutEnabled() const noexcept { return m_lutEnabled; }
    void setLutEnabled(bool enabled);

    [[nodiscard]] bool ready() const noexcept { return m_ready; }
    [[nodiscard]] bool failed() const noexcept { return m_failed; }
    [[nodiscard]] int decodedWidth() const noexcept { return m_decodedWidth; }
    [[nodiscard]] int decodedHeight() const noexcept { return m_decodedHeight; }
    [[nodiscard]] bool lodLoaded() const noexcept { return m_lodLoaded; }

signals:
    void configChanged();
    void renderParamsChanged();
    void statusChanged();

protected:
    bool event(QEvent* ev) override;
    void updatePolish() override;
    void itemChange(ItemChange change, const ItemChangeData& value) override;
    QSGNode* updatePaintNode(QSGNode* oldNode, UpdatePaintNodeData* data) override;
    void releaseResources() override;

private:
    struct DeliveryGate;
    struct RustThumbCtx;

    struct BaseKey {
        QString sourceUrl;
        QString thumbMode;
        int bucket = 768;
        int revision = 1;
        int displayEdge = 0;

        bool operator==(const BaseKey&) const = default;
    };

    struct LodKey {
        QString sourceUrl;
        int bucket = 768;
        int revision = 1;
        int lodEdge = 0;

        bool operator==(const LodKey&) const = default;
    };

    void scheduleRequestSync();
    void syncRequestsNow();
    void launchRequest(bool isLod);
    void cancelBaseTask();
    void cancelLodTask();
    void cancelAllTasks();
    void deactivateAndClear(bool releaseGpu);
    void releaseGpuTextureAsync();
    void bumpGpuEpoch();
    void reloadAfterGpuReset();
    void handleDelivery(uint64_t generation, bool isLod, QImage image, bool failed, bool cancelled);

    bool m_active = false;
    QString m_sourceUrl;
    QString m_thumbMode = QStringLiteral("quality");
    int m_bucket = 768;
    int m_thumbRevision = 1;
    QString m_priority = QStringLiteral("high");
    int m_displayEdge = 0;
    bool m_cacheOnly = false;
    bool m_wantLod = false;
    int m_lodEdge = 512;

    qreal m_fitMode = 0.0;
    qreal m_topRadius = 8.0;
    qreal m_bottomRadius = 0.0;
    QPointer<QQuickItem> m_lutSource;
    bool m_lutEnabled = false;

    bool m_ready = false;
    bool m_failed = false;
    int m_decodedWidth = 0;
    int m_decodedHeight = 0;
    bool m_lodLoaded = false;

    bool m_syncDirty = false;
    bool m_clearTexture = false;
    bool m_gpuLostNeedsReload = false;

    BaseKey m_requestedBaseKey;
    bool m_requestedBaseCacheOnly = false;
    bool m_baseInFlight = false;
    uint64_t m_baseGen = 0;
    std::atomic<uint64_t> m_baseTaskId{0};
    std::shared_ptr<std::atomic_bool> m_baseCancelled;

    LodKey m_requestedLodKey;
    bool m_lodInFlight = false;
    uint64_t m_lodGen = 0;
    std::atomic<uint64_t> m_lodTaskId{0};
    std::shared_ptr<std::atomic_bool> m_lodCancelled;

    QByteArray m_rustCacheRootUtf8;
    std::shared_ptr<DeliveryGate> m_deliveryGate;

    QImage m_pendingImage;
    uint64_t m_pendingGen = 0;
    std::weak_ptr<ThumbGpuState> m_gpuState;
};

}  // namespace miaopic
