#pragma once

#include <QColor>
#include <QPointF>
#include <QQuickItem>
#include <QString>
#include <QtQml/qqmlregistration.h>

namespace miaopic {

/// 自研高性能双可变字体 QML 文本项（导出为 `MText`，Step 1.1b）。
///
/// 底层直连 Rust `miaopic-text`（`memmap2 + parley + skrifa + zeno + etagere`）与
/// Qt 6 Scene Graph `QRhiTexture::R8` 图集，彻底绕过 Windows GDI / ClearType 彩边。
class RustTextItem : public QQuickItem {
    Q_OBJECT
    QML_NAMED_ELEMENT(MText)

    Q_PROPERTY(QString text READ text WRITE setText NOTIFY textChanged)
    Q_PROPERTY(qreal fontSize READ fontSize WRITE setFontSize NOTIFY fontChanged)
    Q_PROPERTY(int fontWeight READ fontWeight WRITE setFontWeight NOTIFY fontChanged)
    Q_PROPERTY(QColor color READ color WRITE setColor NOTIFY colorChanged)
    Q_PROPERTY(bool darkTheme READ darkTheme WRITE setDarkTheme NOTIFY fontChanged)
    Q_PROPERTY(bool enableLigatures READ enableLigatures WRITE setEnableLigatures NOTIFY fontChanged)
    Q_PROPERTY(bool wrap READ wrap WRITE setWrap NOTIFY layoutOptionsChanged)
    Q_PROPERTY(bool elideRight READ elideRight WRITE setElideRight NOTIFY layoutOptionsChanged)
    Q_PROPERTY(int maxLines READ maxLines WRITE setMaxLines NOTIFY layoutOptionsChanged)
    Q_PROPERTY(int horizontalAlignment READ horizontalAlignment WRITE setHorizontalAlignment NOTIFY layoutOptionsChanged)
    Q_PROPERTY(int verticalAlignment READ verticalAlignment WRITE setVerticalAlignment NOTIFY layoutOptionsChanged)
    /// `-1` 跟随全局预设，`0 = Auto`，`1 = Crisp`，`2 = Smooth`。
    Q_PROPERTY(int renderPreset READ renderPreset WRITE setRenderPreset NOTIFY fontChanged)

public:
    explicit RustTextItem(QQuickItem* parent = nullptr);
    ~RustTextItem() override = default;

    [[nodiscard]] QString text() const { return m_text; }
    void setText(const QString& text);

    [[nodiscard]] qreal fontSize() const noexcept { return m_fontSize; }
    void setFontSize(qreal size);

    [[nodiscard]] int fontWeight() const noexcept { return m_fontWeight; }
    void setFontWeight(int weight);

    [[nodiscard]] QColor color() const noexcept { return m_color; }
    void setColor(const QColor& color);

    [[nodiscard]] bool darkTheme() const noexcept { return effectiveDarkTheme(); }
    void setDarkTheme(bool dark);

    [[nodiscard]] bool enableLigatures() const noexcept { return m_enableLigatures; }
    void setEnableLigatures(bool enable);

    [[nodiscard]] bool wrap() const noexcept { return m_wrap; }
    void setWrap(bool enable);

    [[nodiscard]] bool elideRight() const noexcept { return m_elideRight; }
    void setElideRight(bool enable);

    [[nodiscard]] int maxLines() const noexcept { return m_maxLines; }
    void setMaxLines(int lines);

    [[nodiscard]] int horizontalAlignment() const noexcept { return m_hAlign; }
    void setHorizontalAlignment(int align);

    [[nodiscard]] int verticalAlignment() const noexcept { return m_vAlign; }
    void setVerticalAlignment(int align);

    [[nodiscard]] int renderPreset() const noexcept { return m_renderPreset; }
    void setRenderPreset(int preset);

signals:
    void textChanged();
    void fontChanged();
    void colorChanged();
    void layoutOptionsChanged();

protected:
    void geometryChange(const QRectF& newGeometry, const QRectF& oldGeometry) override;
    void itemChange(ItemChange change, const ItemChangeData& value) override;
    QSGNode* updatePaintNode(QSGNode* oldNode, UpdatePaintNodeData* data) override;

private:
    uint8_t effectivePreset() const noexcept;
    bool effectiveDarkTheme() const noexcept;
    float currentDpr() const noexcept;
    void updateImplicitMetrics();
    void markLayoutDirty();

    QString m_text;
    qreal m_fontSize = 13.0;
    int m_fontWeight = 400;
    QColor m_color = QColor(20, 20, 24);
    bool m_darkTheme = false;
    bool m_darkThemeExplicit = false;
    bool m_enableLigatures = false;
    bool m_wrap = false;
    bool m_elideRight = false;
    int m_maxLines = 1;
    int m_hAlign = Qt::AlignLeft;
    int m_vAlign = Qt::AlignVCenter;
    int m_renderPreset = -1;

    bool m_layoutDirty = true;
    qreal m_lastDpr = 0.0;
    QPointF m_lastScenePos;
    qreal m_lastWidth = -1.0;
    qreal m_lastHeight = -1.0;
    uint64_t m_lastAtlasGen = 0;
};

}  // namespace miaopic
