#pragma once

#include <QColor>
#include <QFont>
#include <QPointer>
#include <QQuickItem>
#include <QScreen>
#include <QString>
#include <QtQml/qqmlregistration.h>

#include <algorithm>
#include <atomic>
#include <cstdint>
#include <vector>

#include "rendering/CrispTextLayout.h"

class QQuickWindow;

namespace miaopic {

/// 类 macOS 高清晰度 Scene Graph 文本图元（支撑全局 MText.qml）。
class CrispTextItem : public QQuickItem {
    Q_OBJECT
    QML_ELEMENT

    Q_PROPERTY(QString text READ text WRITE setText NOTIFY textChanged)
    Q_PROPERTY(QColor color READ color WRITE setColor NOTIFY colorChanged)
    Q_PROPERTY(qreal fontSize READ fontSize WRITE setFontSize NOTIFY fontMetricsChanged)
    Q_PROPERTY(int fontWeight READ fontWeight WRITE setFontWeight NOTIFY fontMetricsChanged)
    Q_PROPERTY(QString fontFamily READ fontFamily WRITE setFontFamily NOTIFY fontMetricsChanged)
    Q_PROPERTY(QFont font READ font WRITE setFont NOTIFY fontChanged)
    Q_PROPERTY(bool wrap READ wrap WRITE setWrap NOTIFY layoutOptionsChanged)
    Q_PROPERTY(bool elideRight READ elideRight WRITE setElideRight NOTIFY layoutOptionsChanged)
    Q_PROPERTY(int maxLines READ maxLines WRITE setMaxLines NOTIFY layoutOptionsChanged)
    Q_PROPERTY(int horizontalAlignment READ horizontalAlignment WRITE setHorizontalAlignment
                   NOTIFY layoutOptionsChanged)
    Q_PROPERTY(int verticalAlignment READ verticalAlignment WRITE setVerticalAlignment
                   NOTIFY layoutOptionsChanged)

    Q_PROPERTY(qreal contentWidth READ contentWidth NOTIFY contentMetricsChanged)
    Q_PROPERTY(qreal contentHeight READ contentHeight NOTIFY contentMetricsChanged)
    Q_PROPERTY(bool truncated READ truncated NOTIFY contentMetricsChanged)
    Q_PROPERTY(int lineCount READ lineCount NOTIFY contentMetricsChanged)

public:
    explicit CrispTextItem(QQuickItem* parent = nullptr);
    ~CrispTextItem() override;

    [[nodiscard]] QString text() const noexcept { return m_text; }
    void setText(const QString& t) { setLayoutProp(m_text, t, &CrispTextItem::textChanged, true); }
    [[nodiscard]] QColor color() const noexcept { return m_color; }
    void setColor(const QColor& color);
    [[nodiscard]] qreal fontSize() const noexcept { return m_fontSize; }
    void setFontSize(qreal size);
    [[nodiscard]] int fontWeight() const noexcept { return m_fontWeight; }
    void setFontWeight(int w) {
        setLayoutProp(m_fontWeight, std::clamp(w, 100, 900), &CrispTextItem::fontMetricsChanged, true);
    }
    [[nodiscard]] QString fontFamily() const noexcept { return m_fontFamily; }
    void setFontFamily(const QString& f) {
        setLayoutProp(m_fontFamily, f, &CrispTextItem::fontMetricsChanged, true);
    }
    [[nodiscard]] QFont font() const noexcept { return m_font; }
    void setFont(const QFont& font);
    [[nodiscard]] bool wrap() const noexcept { return m_wrap; }
    void setWrap(bool w) { setLayoutProp(m_wrap, w, &CrispTextItem::layoutOptionsChanged, true); }
    [[nodiscard]] bool elideRight() const noexcept { return m_elideRight; }
    void setElideRight(bool e) { setLayoutProp(m_elideRight, e, &CrispTextItem::layoutOptionsChanged, true); }
    [[nodiscard]] int maxLines() const noexcept { return m_maxLines; }
    void setMaxLines(int n) { setLayoutProp(m_maxLines, std::max(0, n), &CrispTextItem::layoutOptionsChanged, true); }
    [[nodiscard]] int horizontalAlignment() const noexcept { return m_hAlign; }
    void setHorizontalAlignment(int a) { setLayoutProp(m_hAlign, a, &CrispTextItem::layoutOptionsChanged, false); }
    [[nodiscard]] int verticalAlignment() const noexcept { return m_vAlign; }
    void setVerticalAlignment(int a) { setLayoutProp(m_vAlign, a, &CrispTextItem::layoutOptionsChanged, false); }

    [[nodiscard]] qreal contentWidth() const noexcept { return m_contentWidth; }
    [[nodiscard]] qreal contentHeight() const noexcept { return m_contentHeight; }
    [[nodiscard]] bool truncated() const noexcept { return m_truncated; }
    [[nodiscard]] int lineCount() const noexcept { return m_lineCount; }

    void handleAtlasReset();

signals:
    void textChanged();
    void colorChanged();
    void fontMetricsChanged();
    void fontChanged();
    void layoutOptionsChanged();
    void contentMetricsChanged();

protected:
    void componentComplete() override;
    void geometryChange(const QRectF& newGeometry, const QRectF& oldGeometry) override;
    void itemChange(ItemChange change, const ItemChangeData& value) override;
    void updatePolish() override;
    QSGNode* updatePaintNode(QSGNode* oldNode, UpdatePaintNodeData* data) override;

private slots:
    void handleWindowChanged(QQuickWindow* window);
    void handleDprMaybeChanged();
    void handleAsyncRebuildRequest();

private:
    template <typename T, typename Signal>
    void setLayoutProp(T& field, const T& value, Signal sig, bool metricsChanged) {
        if (field == value) return;
        field = value;
        (this->*sig)();
        markLayoutDirty(metricsChanged);
    }

    [[nodiscard]] qreal resolveDpr() const;
    [[nodiscard]] bool isAtlasStale() const;
    bool syncDprMetrics();
    [[nodiscard]] CrispTextLayoutParams currentParams(qreal dpr) const;
    void scheduleRepaintIfVisible();
    void markLayoutDirty(bool metricsChanged);
    void updateImplicitMetrics();
    void rebuildGlyphGeometry();
    void bindScreenSignals(QScreen* screen);

    QString m_text;
    QColor m_color = QColor(0x14, 0x14, 0x19);
    qreal m_fontSize = 14.0;
    int m_fontWeight = 465;
    QString m_fontFamily;
    QFont m_font;
    bool m_wrap = false;
    bool m_elideRight = false;
    int m_maxLines = 0;
    int m_hAlign = Qt::AlignLeft;
    int m_vAlign = Qt::AlignVCenter;

    qreal m_contentWidth = 0.0;
    qreal m_contentHeight = 0.0;
    bool m_truncated = false;
    int m_lineCount = 0;

    qreal m_layoutDpr = 1.0;
    bool m_glyphsDirty = true;
    bool m_geometryUploadedDirty = true;
    bool m_rasterClamped = false;
    uint64_t m_builtAtlasGen = 0;
    std::vector<CrispGlyphVertex> m_vertices;

    std::atomic<bool> m_asyncRebuildPending{false};
    QPointer<QQuickWindow> m_connectedWindow;
    QPointer<QScreen> m_connectedScreen;
};

}  // namespace miaopic
