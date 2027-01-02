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

#include <algorithm>
#include <array>
#include <cstdint>
#include <memory>
#include <vector>

#include "layout/LayoutIndex.h"
#include "layout/MasonrySourceBase.h"

namespace miaopic {

/// 确定性虚拟瀑布流视口、卡片回收池、多选与橡皮筋框选。
class MasonryViewportItem : public QQuickItem {
    Q_OBJECT
    QML_ELEMENT

    Q_PROPERTY(QQmlComponent* cardDelegate READ cardDelegate WRITE setCardDelegate NOTIFY cardDelegateChanged)
    Q_PROPERTY(miaopic::MasonrySourceBase* controller READ controller WRITE setController NOTIFY controllerChanged)
    Q_PROPERTY(double scrollY READ scrollY WRITE setScrollY NOTIFY scrollYChanged)
    Q_PROPERTY(double overscan READ overscan WRITE setOverscan NOTIFY overscanChanged)
    Q_PROPERTY(int displayThumbEdge READ displayThumbEdge WRITE setDisplayThumbEdge NOTIFY displayThumbEdgeChanged)
    Q_PROPERTY(double topPadding READ topPadding WRITE setTopPadding NOTIFY paddingChanged)
    Q_PROPERTY(double bottomPadding READ bottomPadding WRITE setBottomPadding NOTIFY paddingChanged)
    Q_PROPERTY(double logicalHeight READ logicalHeight NOTIFY layoutMetricsChanged)
    Q_PROPERTY(double maxScrollY READ maxScrollY NOTIFY layoutMetricsChanged)
    Q_PROPERTY(int totalCount READ totalCount NOTIFY layoutMetricsChanged)
    Q_PROPERTY(int selectedIndex READ selectedIndex WRITE setSelectedIndex NOTIFY selectedIndexChanged)
    Q_PROPERTY(int selectedCount READ selectedCount NOTIFY selectionChanged)
    Q_PROPERTY(int selectionVersion READ selectionVersion NOTIFY selectionChanged)
    Q_PROPERTY(QVariantList selectedIndices READ selectedIndices NOTIFY selectionChanged)
    Q_PROPERTY(bool marqueeActive READ marqueeActive NOTIFY marqueeChanged)
    Q_PROPERTY(QRectF marqueeRect READ marqueeRect NOTIFY marqueeChanged)
    Q_PROPERTY(bool scrolling READ scrolling NOTIFY scrollingChanged)
    Q_PROPERTY(bool fastScrolling READ fastScrolling NOTIFY fastScrollingChanged)
    Q_PROPERTY(bool layoutTransitionActive READ layoutTransitionActive NOTIFY layoutTransitionChanged)
    Q_PROPERTY(double layoutTransitionProgress READ layoutTransitionProgress WRITE setLayoutTransitionProgress NOTIFY layoutTransitionChanged)

public:
    explicit MasonryViewportItem(QQuickItem* parent = nullptr);
    ~MasonryViewportItem() override { releaseAllCards(); }

    [[nodiscard]] QQmlComponent* cardDelegate() const noexcept { return m_cardDelegate.data(); }
    void setCardDelegate(QQmlComponent* delegate);
    [[nodiscard]] MasonrySourceBase* controller() const noexcept { return m_controller.data(); }
    void setController(MasonrySourceBase* controller);
    [[nodiscard]] double scrollY() const noexcept { return m_scrollY; }
    void setScrollY(double y);
    [[nodiscard]] double overscan() const noexcept { return m_overscan; }
    void setOverscan(double px);
    [[nodiscard]] int displayThumbEdge() const noexcept { return m_displayThumbEdge; }
    void setDisplayThumbEdge(int edge);
    [[nodiscard]] double topPadding() const noexcept { return m_topPadding; }
    void setTopPadding(double px) { setPadding(m_topPadding, px); }
    [[nodiscard]] double bottomPadding() const noexcept { return m_bottomPadding; }
    void setBottomPadding(double px) { setPadding(m_bottomPadding, px); }

    [[nodiscard]] double logicalHeight() const noexcept { return m_buffer ? m_buffer->logicalHeight() : 0.0; }
    [[nodiscard]] double maxScrollY() const noexcept {
        return std::max(0.0, logicalHeight() + m_topPadding + m_bottomPadding - height());
    }
    [[nodiscard]] int totalCount() const noexcept { return m_buffer ? static_cast<int>(m_buffer->totalCount()) : 0; }
    [[nodiscard]] int selectedIndex() const noexcept { return m_selectedIndex; }
    void setSelectedIndex(int idx);
    [[nodiscard]] int selectedCount() const noexcept { return static_cast<int>(m_selectedIndices.size()); }
    [[nodiscard]] int selectionVersion() const noexcept { return m_selectionVersion; }
    [[nodiscard]] QVariantList selectedIndices() const;
    [[nodiscard]] bool marqueeActive() const noexcept { return m_marqueeActive; }
    [[nodiscard]] QRectF marqueeRect() const noexcept { return m_marqueeRect; }
    [[nodiscard]] bool scrolling() const noexcept { return m_scrolling; }
    [[nodiscard]] bool fastScrolling() const noexcept { return m_fastScrolling; }
    [[nodiscard]] bool layoutTransitionActive() const noexcept { return m_layoutTransitionActive; }
    [[nodiscard]] double layoutTransitionProgress() const noexcept { return m_layoutTransitionProgress; }
    void setLayoutTransitionProgress(double progress);

    Q_INVOKABLE void beginLayoutTransition();
    Q_INVOKABLE void finishLayoutTransition();

    Q_INVOKABLE void scrollToRatio(double ratio) { setScrollY(std::clamp(ratio, 0.0, 1.0) * maxScrollY()); }
    Q_INVOKABLE void scrollToIndex(int itemIndex);
    Q_INVOKABLE void resetScrollOnNextLayout();
    Q_INVOKABLE void setScrollbarDragging(bool dragging);
    Q_INVOKABLE void clearSelection() { applySelectionSet({}, -1); }
    Q_INVOKABLE void selectAll();
    Q_INVOKABLE void selectIndices(const QVariantList& indices);
    void toggleCardSelection(int itemIndex);
    Q_INVOKABLE QVariantMap cardRect(int itemIndex) const;
    Q_INVOKABLE void adoptNativeCardDrag();

signals:
    void cardDelegateChanged();
    void controllerChanged();
    void scrollYChanged();
    void overscanChanged();
    void displayThumbEdgeChanged();
    void paddingChanged();
    void layoutMetricsChanged();
    void selectedIndexChanged();
    void selectionChanged();
    void marqueeChanged();
    void cardDragStarted(const QVariantList& indices, double sceneX, double sceneY, double globalX,
                         double globalY);
    void cardDragMoved(double sceneX, double sceneY, double globalX, double globalY);
    void cardDragFinished(double sceneX, double sceneY, double globalX, double globalY);
    void cardDragCancelled();
    void cardDoubleClicked(int itemIndex);
    void cardContextMenuRequested(int itemIndex, double localX, double localY,
                                  double sceneX, double sceneY);
    void zoomWheelRequested(int steps);
    void scrollingChanged();
    void fastScrollingChanged();
    void layoutTransitionChanged();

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
    enum class CardProp : uint8_t {
        Hydrating, Index, FooterHeight, IsHovered, IsSelected,
        InViewport, LodSettled, FastScrolling, Transitioning, Title, Subtitle, Offline, AssetId,
        HdrType, MediaKind, DurationMs, ColorBadge, Rating, Ext, Colors, ThumbRevision, NaturalWidth, NaturalHeight,
        StackId, StackCount, StackTitle, Provenance, ImageUrl, Count,
    };
    static constexpr size_t kCardPropCount = static_cast<size_t>(CardProp::Count);

    void ensureCardPropCache(const QQuickItem* item);
    void writeCardProp(QQuickItem* item, CardProp prop, const QVariant& value);
    [[nodiscard]] QVariant readCardProp(const QQuickItem* item, CardProp prop) const;

    void setPadding(double& field, double px);
    bool clampScrollAndNotify();
    [[nodiscard]] double toLogicalY(double localY) const noexcept { return localY + m_scrollY - m_topPadding; }
    [[nodiscard]] int hitTestAt(const QPointF& pos) const;

    void pullFromController();
    void scheduleSyncVisibleCards(bool forceUpdateGeometry);
    void syncVisibleCards(bool forceUpdateGeometry);
    void maybeTriggerThumbPrefetch(bool force);
    void cancelLayoutTransition();
    void startTransitionFromNewLayout();
    void applyTransitionGeometry(double progress);
    [[nodiscard]] bool lookupTransitionStartRect(uint32_t itemIndex, QRectF* out) const noexcept;
    void setFastScrolling(bool fast);
    void broadcastActiveCardProp(CardProp prop, const QVariant& value);
    void setCardGeometry(QQuickItem* item, const LayoutCard& card) const;
    QQuickItem* acquireCardItem(const LayoutCard& card);
    void applyCardData(QQuickItem* item, const LayoutCard& card);
    void updateCardInteractionFlag(int itemIndex, CardProp prop, bool value);
    void setHoverState(int nextCard);
    void selectSingle(int itemIndex);
    void applySelectionSet(const QSet<int>& next, int primaryIndex);
    void clearMarqueeState();
    void flushPendingMarqueeSelection();
    void resetDragInteraction();
    static int smallestIndexInSet(const QSet<int>& set) noexcept;
    void trimFreePool(size_t targetSize);
    void releaseAllCards();

    QPointer<QQmlComponent> m_cardDelegate;
    QPointer<MasonrySourceBase> m_controller;
    std::shared_ptr<const LayoutBuffer> m_buffer;
    std::shared_ptr<const LayoutIndex> m_index;

    double m_scrollY = 0.0;
    double m_overscan = 360.0;
    int m_displayThumbEdge = 0;
    double m_topPadding = 0.0;
    double m_bottomPadding = 0.0;
    int m_scrollDirection = 1;
    double m_lastPrefetchScrollY = -1e9;
    int m_lastPrefetchDir = 0;
    uint64_t m_lastPrefetchEpoch = 0;
    uint64_t m_syncedDataEpoch = 0;
    int m_ctrlWheelAccum = 0;
    int m_hoveredIndex = -1;
    int m_selectedIndex = -1;
    int m_selectionVersion = 0;
    QSet<int> m_selectedIndices;
    QTimer m_scrollIdleTimer;
    QTimer m_lodSettleTimer;
    QTimer m_fastScrollSettleTimer;
    QTimer m_poolTrimTimer;
    QElapsedTimer m_lastScrollClock;
    double m_scrollVelocityEma = 0.0;
    int m_fastScrollFrames = 0;
    bool m_scrolling = false;
    bool m_fastScrolling = false;
    bool m_scrollbarDragging = false;
    bool m_lodSettled = true;
    bool m_syncPending = false;
    bool m_forceSyncPending = false;
    bool m_inSync = false;
    bool m_pendingResetScroll = false;

    struct TransitionEntry {
        QQuickItem* item = nullptr;
        double x0 = 0.0;
        double y0 = 0.0;
        double w0 = 0.0;
        double h0 = 0.0;
        double dx = 0.0;
        double dy = 0.0;
        double dw = 0.0;
        double dh = 0.0;
        bool sizeChanged = false;
    };

    bool m_layoutTransitionArmed = false;
    bool m_layoutTransitionActive = false;
    bool m_transitionInterruptedActive = false;
    double m_layoutTransitionProgress = 1.0;
    uint64_t m_transitionDataEpoch = 0;
    std::shared_ptr<const LayoutBuffer> m_transitionFromBuffer;
    QHash<uint32_t, QRectF> m_transitionStartRects;
    std::vector<TransitionEntry> m_transitionEntries;
    bool m_transitionScrollAnimating = false;
    int m_transitionAnchorIndex = -1;
    double m_transitionAnchorOffset = 0.0;
    double m_transitionStartScrollY = 0.0;
    double m_transitionEndScrollY = 0.0;

    bool m_pressing = false;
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
    bool m_marqueeSelectionPending = false;
    bool m_hasLastMarqueeScratch = false;
    QPointF m_marqueeCurPos;
    QRectF m_marqueeRect;

    struct ActiveCardSlot {
        QQuickItem* item = nullptr;
        bool inViewport = false;
        uint64_t dataEpoch = 0;
        double footerHeight = -1.0;
        QString assetId;
    };

    QHash<uint32_t, ActiveCardSlot> m_activeCards;
    std::vector<QQuickItem*> m_freePool;
    const QMetaObject* m_cardPropMeta = nullptr;
    std::array<QMetaProperty, kCardPropCount> m_cardProps{};
    std::vector<uint32_t> m_visibleScratch;
    std::vector<uint32_t> m_prefetchScratch;
    std::vector<uint32_t> m_toRecycleScratch;
    std::vector<uint32_t> m_marqueeScratch;
    std::vector<uint32_t> m_lastMarqueeScratch;
    std::vector<uint8_t> m_seenScratch;
};

}  // namespace miaopic
