#pragma once

#include <QElapsedTimer>
#include <QHash>
#include <QMetaProperty>
#include <QPointF>
#include <QPointer>
#include <QQmlComponent>
#include <QQuickItem>
#include <QRectF>
#include <QSet>
#include <QTimer>
#include <QVariantList>
#include <QVariantMap>

#include <cstdint>
#include <memory>
#include <vector>

#include "layout/LayoutIndex.h"
#include "layout/MasonrySourceBase.h"

namespace miaopic {

/// 确定性虚拟瀑布流视口、卡片回收池、多选与橡皮筋框选（Step 0.3 / Step 1.2 / Step 1.3）。
class MasonryViewportItem : public QQuickItem {
    Q_OBJECT
    QML_ELEMENT

    Q_PROPERTY(QQmlComponent* cardDelegate READ cardDelegate WRITE setCardDelegate NOTIFY cardDelegateChanged)
    Q_PROPERTY(miaopic::MasonrySourceBase* controller READ controller WRITE setController NOTIFY controllerChanged)
    Q_PROPERTY(double scrollY READ scrollY WRITE setScrollY NOTIFY scrollYChanged)
    Q_PROPERTY(double overscan READ overscan WRITE setOverscan NOTIFY overscanChanged)
    Q_PROPERTY(double topPadding READ topPadding WRITE setTopPadding NOTIFY paddingChanged)
    Q_PROPERTY(double bottomPadding READ bottomPadding WRITE setBottomPadding NOTIFY paddingChanged)
    Q_PROPERTY(double logicalHeight READ logicalHeight NOTIFY layoutMetricsChanged)
    Q_PROPERTY(double maxScrollY READ maxScrollY NOTIFY layoutMetricsChanged)
    Q_PROPERTY(int totalCount READ totalCount NOTIFY layoutMetricsChanged)
    Q_PROPERTY(int visibleCount READ visibleCount NOTIFY poolMetricsChanged)
    Q_PROPERTY(int poolSize READ poolSize NOTIFY poolMetricsChanged)
    Q_PROPERTY(int hoveredIndex READ hoveredIndex NOTIFY hoveredIndexChanged)
    Q_PROPERTY(int selectedIndex READ selectedIndex WRITE setSelectedIndex NOTIFY selectedIndexChanged)
    Q_PROPERTY(int selectedCount READ selectedCount NOTIFY selectionChanged)
    Q_PROPERTY(QVariantList selectedIndices READ selectedIndices NOTIFY selectionChanged)
    Q_PROPERTY(bool marqueeActive READ marqueeActive NOTIFY marqueeChanged)
    Q_PROPERTY(QRectF marqueeRect READ marqueeRect NOTIFY marqueeChanged)
    Q_PROPERTY(double lastQueryUs READ lastQueryUs NOTIFY poolMetricsChanged)
    Q_PROPERTY(double lastSyncMs READ lastSyncMs NOTIFY poolMetricsChanged)
    Q_PROPERTY(bool scrolling READ scrolling NOTIFY scrollingChanged)
    Q_PROPERTY(bool fastScrolling READ fastScrolling NOTIFY fastScrollingChanged)
    Q_PROPERTY(bool lodSettled READ lodSettled NOTIFY lodSettledChanged)

public:
    explicit MasonryViewportItem(QQuickItem* parent = nullptr);
    ~MasonryViewportItem() override;

    [[nodiscard]] QQmlComponent* cardDelegate() const noexcept { return m_cardDelegate.data(); }
    void setCardDelegate(QQmlComponent* delegate);

    [[nodiscard]] MasonrySourceBase* controller() const noexcept { return m_controller.data(); }
    void setController(MasonrySourceBase* controller);

    [[nodiscard]] double scrollY() const noexcept { return m_scrollY; }
    void setScrollY(double y);

    [[nodiscard]] double overscan() const noexcept { return m_overscan; }
    void setOverscan(double px);

    [[nodiscard]] double topPadding() const noexcept { return m_topPadding; }
    void setTopPadding(double px);

    [[nodiscard]] double bottomPadding() const noexcept { return m_bottomPadding; }
    void setBottomPadding(double px);

    [[nodiscard]] double logicalHeight() const noexcept {
        return m_buffer ? m_buffer->logicalHeight() : 0.0;
    }
    [[nodiscard]] double maxScrollY() const noexcept;
    [[nodiscard]] int totalCount() const noexcept {
        return m_buffer ? static_cast<int>(m_buffer->totalCount()) : 0;
    }
    [[nodiscard]] int visibleCount() const noexcept {
        return static_cast<int>(m_activeCards.size());
    }
    [[nodiscard]] int poolSize() const noexcept {
        return static_cast<int>(m_activeCards.size() + m_freePool.size());
    }
    [[nodiscard]] int hoveredIndex() const noexcept { return m_hoveredIndex; }
    [[nodiscard]] int selectedIndex() const noexcept { return m_selectedIndex; }
    void setSelectedIndex(int idx);

    [[nodiscard]] int selectedCount() const noexcept {
        return static_cast<int>(m_selectedIndices.size());
    }
    [[nodiscard]] QVariantList selectedIndices() const;
    [[nodiscard]] bool marqueeActive() const noexcept { return m_marqueeActive; }
    [[nodiscard]] QRectF marqueeRect() const noexcept { return m_marqueeRect; }

    [[nodiscard]] double lastQueryUs() const noexcept { return m_lastQueryUs; }
    [[nodiscard]] double lastSyncMs() const noexcept { return m_lastSyncMs; }
    [[nodiscard]] bool scrolling() const noexcept { return m_scrolling; }
    [[nodiscard]] bool fastScrolling() const noexcept { return m_fastScrolling; }
    [[nodiscard]] bool lodSettled() const noexcept { return m_lodSettled; }

    Q_INVOKABLE void scrollBy(double deltaY);
    Q_INVOKABLE void scrollToRatio(double ratio);
    Q_INVOKABLE void scrollToIndex(int itemIndex);
    Q_INVOKABLE void setScrollbarDragging(bool dragging);
    Q_INVOKABLE void clearSelection();
    Q_INVOKABLE void selectAll();
    Q_INVOKABLE void selectIndices(const QVariantList& indices);
    Q_INVOKABLE void toggleCardSelection(int itemIndex);
    Q_INVOKABLE QVariantMap cardRect(int itemIndex) const;
    Q_INVOKABLE double runRoundTripDriftCheck(int anchorIndex);

signals:
    void cardDelegateChanged();
    void controllerChanged();
    void scrollYChanged();
    void overscanChanged();
    void paddingChanged();
    void layoutMetricsChanged();
    void poolMetricsChanged();
    void hoveredIndexChanged();
    void selectedIndexChanged();
    void selectionChanged();
    void marqueeChanged();
    void cardDragStarted(const QVariantList& indices, double sceneX, double sceneY);
    void cardDragMoved(double sceneX, double sceneY);
    void cardDragFinished(double sceneX, double sceneY);
    void cardDragCancelled();
    void cardDoubleClicked(int itemIndex);
    void cardContextMenuRequested(int itemIndex, double localX, double localY,
                                  double sceneX, double sceneY);
    void zoomWheelRequested(int steps);
    void scrollingChanged();
    void fastScrollingChanged();
    void lodSettledChanged();

protected:
    void itemChange(ItemChange change, const ItemChangeData& value) override;
    void updatePolish() override;
    void geometryChange(const QRectF& newGeometry, const QRectF& oldGeometry) override;
    void wheelEvent(QWheelEvent* event) override;
    void hoverMoveEvent(QHoverEvent* event) override;
    void hoverLeaveEvent(QHoverEvent* event) override;
    void mousePressEvent(QMouseEvent* event) override;
    void mouseMoveEvent(QMouseEvent* event) override;
    void mouseReleaseEvent(QMouseEvent* event) override;
    void mouseDoubleClickEvent(QMouseEvent* event) override;
    void mouseUngrabEvent() override;

private:
    enum class DragMode { None, Marquee, CardDrag };

    struct CardPropCache {
        const QMetaObject* meta = nullptr;
        QMetaProperty cardHydrating;
        QMetaProperty cardIndex;
        QMetaProperty cardFooterHeight;
        QMetaProperty isHovered;
        QMetaProperty isCheckboxHovered;
        QMetaProperty isSelected;
        QMetaProperty cardInViewport;
        QMetaProperty cardLodSettled;
        QMetaProperty cardFastScrolling;
        QMetaProperty cardTitle;
        QMetaProperty cardSubtitle;
        QMetaProperty cardOffline;
        QMetaProperty cardAssetId;
        QMetaProperty cardHdrType;
        QMetaProperty cardRating;
        QMetaProperty cardExt;
        QMetaProperty cardColors;
        QMetaProperty cardThumbRevision;
        QMetaProperty cardNaturalWidth;
        QMetaProperty cardNaturalHeight;
        QMetaProperty cardImageUrl;
    };

    void ensureCardPropCache(const QQuickItem* item);
    static void writeCardProp(QQuickItem* item, const QMetaProperty& prop,
                              const char* fallbackName, const QVariant& value);
    static QVariant readCardProp(const QQuickItem* item, const QMetaProperty& prop,
                                 const char* fallbackName);

    void pullFromController();
    void scheduleSyncVisibleCards(bool forceUpdateGeometry);
    void syncVisibleCards(bool forceUpdateGeometry);
    void setFastScrolling(bool fast);
    void updateActiveCardsLodState();
    void updateActiveCardsFastScrollState();
    QQuickItem* acquireCardItem(const LayoutCard& card);
    void applyCardData(QQuickItem* item, const LayoutCard& card);
    void updateCardInteractionFlag(int itemIndex, const char* propName, bool value);
    [[nodiscard]] bool isPointInCardCheckbox(int itemIndex, double localX,
                                             double localY) const noexcept;
    void applySelectionSet(const QSet<int>& next, int primaryIndex);
    static int smallestIndexInSet(const QSet<int>& set) noexcept;
    void trimFreePool(size_t targetSize);
    void releaseAllCards();

    QPointer<QQmlComponent> m_cardDelegate;
    QPointer<MasonrySourceBase> m_controller;
    std::shared_ptr<const LayoutBuffer> m_buffer;
    std::shared_ptr<const LayoutIndex> m_index;

    double m_scrollY = 0.0;
    double m_overscan = 240.0;
    double m_topPadding = 0.0;
    double m_bottomPadding = 0.0;
    int m_ctrlWheelAccum = 0;
    int m_hoveredIndex = -1;
    int m_hoveredCheckboxIndex = -1;
    int m_selectedIndex = -1;
    QSet<int> m_selectedIndices;
    double m_lastQueryUs = 0.0;
    double m_lastSyncMs = 0.0;
    QTimer m_scrollIdleTimer;
    QTimer m_fastScrollSettleTimer;
    QTimer m_poolTrimTimer;
    QElapsedTimer m_lastScrollClock;
    bool m_scrolling = false;
    bool m_fastScrolling = false;
    bool m_scrollbarDragging = false;
    bool m_lodSettled = true;
    bool m_syncPending = false;
    bool m_forceSyncPending = false;

    bool m_pressing = false;
    bool m_pressOnCheckbox = false;
    bool m_rightPressing = false;
    DragMode m_dragMode = DragMode::None;
    QPointF m_pressPos;
    double m_pressLogicalY = 0.0;
    QPointF m_rightPressPos;
    int m_pressHitIndex = -1;
    int m_rightPressHitIndex = -1;
    Qt::KeyboardModifiers m_pressModifiers = Qt::NoModifier;
    QSet<int> m_preDragSelection;
    bool m_marqueeActive = false;
    QRectF m_marqueeRect;

    QHash<uint32_t, QQuickItem*> m_activeCards;
    std::vector<QQuickItem*> m_freePool;
    CardPropCache m_cardProps;
    std::vector<uint32_t> m_visibleScratch;
    std::vector<uint32_t> m_toRecycleScratch;
    std::vector<uint32_t> m_marqueeScratch;
    std::vector<uint8_t> m_seenScratch;
};

}  // namespace miaopic
