#pragma once

#include <QImage>
#include <QQuickItem>
#include <QRectF>
#include <QSet>
#include <QSize>
#include <QString>
#include <QtQml/qqmlregistration.h>

#include <atomic>
#include <cstdint>
#include <list>
#include <memory>
#include <unordered_map>

namespace miaopic {

/// Lightbox 超大图（单边 `> 8192 px` 或 `> 64MP`）视口虚拟瓦片渲染图元。
///
/// 底层先以 `<= 2048 px` 鸟瞰底图铺满（零白屏），放大至超过鸟瞰清晰度时按可视区动态调度
/// `2048×2048` 局部瓦片上传 GPU，并以 `vramBudgetMb`（默认 256 MB）执行严格 LRU 显存淘汰。
class TiledImageItem : public QQuickItem {
    Q_OBJECT
    QML_ELEMENT

    Q_PROPERTY(QString sourcePath READ sourcePath WRITE setSourcePath NOTIFY sourceChanged)
    Q_PROPERTY(bool active READ active WRITE setActive NOTIFY activeChanged)
    Q_PROPERTY(int naturalWidth READ naturalWidth WRITE setNaturalWidth NOTIFY sourceChanged)
    Q_PROPERTY(int naturalHeight READ naturalHeight WRITE setNaturalHeight NOTIFY sourceChanged)
    Q_PROPERTY(QRectF visibleRect READ visibleRect WRITE setVisibleRect NOTIFY viewportChanged)
    Q_PROPERTY(int vramBudgetMb READ vramBudgetMb WRITE setVramBudgetMb NOTIFY viewportChanged)

    Q_PROPERTY(QString status READ status NOTIFY stateChanged)
    Q_PROPERTY(int activeTileCount READ activeTileCount NOTIFY stateChanged)
    Q_PROPERTY(double vramUsedMb READ vramUsedMb NOTIFY stateChanged)
    Q_PROPERTY(QString errorMessage READ errorMessage NOTIFY stateChanged)

public:
    explicit TiledImageItem(QQuickItem* parent = nullptr);
    ~TiledImageItem() override;

    [[nodiscard]] QString sourcePath() const { return m_sourcePath; }
    void setSourcePath(const QString& path);
    [[nodiscard]] bool active() const noexcept { return m_active; }
    void setActive(bool active);
    [[nodiscard]] int naturalWidth() const noexcept { return m_naturalWidth; }
    void setNaturalWidth(int w);
    [[nodiscard]] int naturalHeight() const noexcept { return m_naturalHeight; }
    void setNaturalHeight(int h);
    [[nodiscard]] QRectF visibleRect() const noexcept { return m_visibleRect; }
    void setVisibleRect(const QRectF& rect);
    [[nodiscard]] int vramBudgetMb() const noexcept { return m_vramBudgetMb; }
    void setVramBudgetMb(int mb);

    [[nodiscard]] QString status() const { return m_status; }
    [[nodiscard]] int activeTileCount() const noexcept { return static_cast<int>(m_tiles.size()); }
    [[nodiscard]] double vramUsedMb() const noexcept {
        return static_cast<double>(m_vramBytes) / (1024.0 * 1024.0);
    }
    [[nodiscard]] QString errorMessage() const { return m_errorMessage; }

    Q_INVOKABLE void prepareForSwitch();

signals:
    void sourceChanged();
    void activeChanged();
    void viewportChanged();
    void stateChanged();

protected:
    QSGNode* updatePaintNode(QSGNode* oldNode, UpdatePaintNodeData* data) override;
    void geometryChange(const QRectF& newGeometry, const QRectF& oldGeometry) override;
    void releaseResources() override;

private:
    static uint64_t packTileKey(int tx, int ty) noexcept {
        return (static_cast<uint64_t>(static_cast<uint32_t>(tx)) << 32) |
               static_cast<uint64_t>(static_cast<uint32_t>(ty));
    }

    struct TileEntry {
        int tx = 0;
        int ty = 0;
        QImage image;
        size_t bytes = 0;
        uint64_t generation = 0;
        std::list<uint64_t>::iterator lruIt;
    };

    void startOverviewLoad();
    void scheduleVisibleTiles();
    void cancelAllInFlight();
    void clearAllData(bool clearRustSession);
    void evictLruIfNeeded(const QSet<uint64_t>& pinnedKeys);

    QString m_sourcePath;
    bool m_active = false;
    int m_naturalWidth = 0;
    int m_naturalHeight = 0;
    int m_tileSize = 2048;
    int m_vramBudgetMb = 256;
    QRectF m_visibleRect;

    QString m_status = QStringLiteral("idle");
    QString m_errorMessage;

    uint64_t m_sessionSeq = 0;
    uint64_t m_overviewGen = 0;
    uint64_t m_tileGenCounter = 0;
    QImage m_overviewImage;

    std::list<uint64_t> m_lruOrder;
    std::unordered_map<uint64_t, TileEntry> m_tiles;
    size_t m_vramBytes = 0;
    QSet<uint64_t> m_inFlightTiles;
    std::vector<uint64_t> m_activeTaskIds;
    std::shared_ptr<std::atomic_bool> m_cancelToken;
};

}  // namespace miaopic
