#include "items/CrispTextItem.h"

#include <QGuiApplication>
#include <QMetaObject>
#include <QQuickWindow>
#include <QSGGeometry>
#include <QSGGeometryNode>

#include <algorithm>
#include <cmath>
#include <cstring>

#include "rendering/CrispGlyphAtlas.h"
#include "rendering/SGCrispTextMaterial.h"

namespace miaopic {

CrispTextItem::CrispTextItem(QQuickItem* parent) : QQuickItem(parent) {
    setFlag(ItemHasContents, true);
    connect(this, &QQuickItem::windowChanged, this, &CrispTextItem::handleWindowChanged);
    connect(this, &QQuickItem::scaleChanged, this, &QQuickItem::update);
    connect(this, &QQuickItem::rotationChanged, this, &QQuickItem::update);
}

CrispTextItem::~CrispTextItem() = default;

void CrispTextItem::setText(const QString& text) {
    if (m_text == text) return;
    m_text = text;
    emit textChanged();
    markLayoutDirty(true);
}

void CrispTextItem::setColor(const QColor& color) {
    if (m_color == color) return;
    m_color = color;
    emit colorChanged();
    update();
}

void CrispTextItem::setFontSize(qreal size) {
    const qreal clamped = std::max<qreal>(4.0, size);
    if (qFuzzyCompare(m_fontSize, clamped)) return;
    m_fontSize = clamped;
    emit fontMetricsChanged();
    markLayoutDirty(true);
}

void CrispTextItem::setFontWeight(int weight) {
    const int clamped = std::clamp(weight, 100, 900);
    if (m_fontWeight == clamped) return;
    m_fontWeight = clamped;
    emit fontMetricsChanged();
    markLayoutDirty(true);
}

void CrispTextItem::setFontFamily(const QString& family) {
    if (m_fontFamily == family) return;
    m_fontFamily = family;
    emit fontMetricsChanged();
    markLayoutDirty(true);
}

void CrispTextItem::setFont(const QFont& font) {
    const bool visualChanged = (m_font.italic() != font.italic() ||
                                m_font.underline() != font.underline() ||
                                m_font.family() != font.family());
    m_font = font;
    emit fontChanged();
    if (visualChanged) {
        markLayoutDirty(true);
    }
}

void CrispTextItem::setWrap(bool wrap) {
    if (m_wrap == wrap) return;
    m_wrap = wrap;
    emit layoutOptionsChanged();
    markLayoutDirty(true);
}

void CrispTextItem::setElideRight(bool elide) {
    if (m_elideRight == elide) return;
    m_elideRight = elide;
    emit layoutOptionsChanged();
    markLayoutDirty(true);
}

void CrispTextItem::setMaxLines(int maxLines) {
    const int clamped = std::max(0, maxLines);
    if (m_maxLines == clamped) return;
    m_maxLines = clamped;
    emit layoutOptionsChanged();
    markLayoutDirty(true);
}

void CrispTextItem::setHorizontalAlignment(int alignment) {
    if (m_hAlign == alignment) return;
    m_hAlign = alignment;
    emit layoutOptionsChanged();
    markLayoutDirty(false);
}

void CrispTextItem::setVerticalAlignment(int alignment) {
    if (m_vAlign == alignment) return;
    m_vAlign = alignment;
    emit layoutOptionsChanged();
    markLayoutDirty(false);
}

void CrispTextItem::componentComplete() {
    QQuickItem::componentComplete();
    m_layoutDpr = resolveDpr();
    updateImplicitMetrics();
    m_glyphsDirty = true;
    if (isVisible()) {
        polish();
        update();
    }
}

void CrispTextItem::geometryChange(const QRectF& newGeometry, const QRectF& oldGeometry) {
    QQuickItem::geometryChange(newGeometry, oldGeometry);
    const bool wChanged = !qFuzzyCompare(newGeometry.width(), oldGeometry.width());
    const bool hChanged = !qFuzzyCompare(newGeometry.height(), oldGeometry.height());
    if (!wChanged && !hChanged) return;
    if (isComponentComplete() && wChanged && m_wrap) {
        updateImplicitMetrics();
    }
    m_glyphsDirty = true;
    if (isVisible()) {
        polish();
        update();
    }
}

void CrispTextItem::itemChange(ItemChange change, const ItemChangeData& value) {
    QQuickItem::itemChange(change, value);
    if (change == ItemVisibleHasChanged && value.boolValue && isComponentComplete()) {
        const qreal dpr = resolveDpr();
        const uint64_t liveGen = CrispGlyphAtlas::instance().generation();
        const bool staleAtlas = (m_builtAtlasGen != 0 && m_builtAtlasGen != liveGen);
        const bool staleDpr = (std::abs(dpr - m_layoutDpr) > 0.005);
        if (staleDpr) {
            m_layoutDpr = dpr;
            updateImplicitMetrics();
        }
        if (m_glyphsDirty || staleAtlas || staleDpr) {
            m_glyphsDirty = true;
            polish();
            update();
        }
    }
}

void CrispTextItem::handleWindowChanged(QQuickWindow* win) {
    if (m_connectedWindow == win) return;
    if (m_connectedWindow) {
        disconnect(m_connectedWindow, nullptr, this, nullptr);
    }
    bindScreenSignals(nullptr);
    m_connectedWindow = win;
    if (m_connectedWindow) {
        connect(m_connectedWindow, &QWindow::screenChanged, this, [this](QScreen* scr) {
            bindScreenSignals(scr);
            handleDprMaybeChanged();
        });
        bindScreenSignals(m_connectedWindow->screen());
        handleDprMaybeChanged();
    }
}

void CrispTextItem::bindScreenSignals(QScreen* screen) {
    if (m_connectedScreen == screen) return;
    if (m_connectedScreen) {
        disconnect(m_connectedScreen, nullptr, this, nullptr);
    }
    m_connectedScreen = screen;
    if (m_connectedScreen) {
        connect(m_connectedScreen, &QScreen::logicalDotsPerInchChanged, this,
                &CrispTextItem::handleDprMaybeChanged);
        connect(m_connectedScreen, &QScreen::physicalDotsPerInchChanged, this,
                &CrispTextItem::handleDprMaybeChanged);
    }
}

void CrispTextItem::handleDprMaybeChanged() {
    const qreal dpr = resolveDpr();
    if (std::abs(dpr - m_layoutDpr) > 0.005) {
        m_layoutDpr = dpr;
        markLayoutDirty(true);
    }
}

void CrispTextItem::handleAsyncRebuildRequest() {
    m_asyncRebuildPending.store(false, std::memory_order_release);
    if (!isVisible()) {
        m_glyphsDirty = true;
        return;
    }
    const qreal dpr = resolveDpr();
    if (std::abs(dpr - m_layoutDpr) > 0.005) {
        m_layoutDpr = dpr;
        updateImplicitMetrics();
    }
    m_glyphsDirty = true;
    polish();
    update();
}

qreal CrispTextItem::resolveDpr() const {
    if (window() != nullptr) {
        return std::max<qreal>(1.0, window()->effectiveDevicePixelRatio());
    }
    if (const auto* app = qobject_cast<QGuiApplication*>(QCoreApplication::instance())) {
        return std::max<qreal>(1.0, app->devicePixelRatio());
    }
    return 1.0;
}

CrispTextLayoutParams CrispTextItem::currentParams(qreal dpr) const {
    CrispTextLayoutParams p;
    p.text = m_text;
    p.fontFamily = m_fontFamily;
    p.fontSize = m_fontSize;
    p.fontWeight = m_fontWeight;
    p.italic = m_font.italic();
    p.underline = m_font.underline();
    p.wrap = m_wrap;
    p.elideRight = m_elideRight;
    p.maxLines = m_maxLines;
    p.hAlign = m_hAlign;
    p.vAlign = m_vAlign;
    p.availWidth = (width() > 0.0) ? width() : implicitWidth();
    p.availHeight = (height() > 0.0) ? height() : implicitHeight();
    p.dpr = dpr;
    return p;
}

void CrispTextItem::markLayoutDirty(bool metricsChanged) {
    if (!isComponentComplete()) return;
    if (metricsChanged) {
        updateImplicitMetrics();
    }
    m_glyphsDirty = true;
    if (isVisible()) {
        polish();
        update();
    }
}

void CrispTextItem::updateImplicitMetrics() {
    const qreal dpr = resolveDpr();
    m_layoutDpr = dpr;
    CrispTextLayoutParams p = currentParams(dpr);
    p.availWidth = width();
    p.availHeight = height();
    const CrispTextMetricsResult m = measureCrispTextMetrics(p);
    setImplicitSize(m.implicitWidth, m.implicitHeight);
}

void CrispTextItem::updatePolish() {
    if (!m_glyphsDirty || !isVisible()) {
        return;
    }
    rebuildGlyphGeometry();
}

void CrispTextItem::rebuildGlyphGeometry() {
    m_glyphsDirty = false;
    m_geometryUploadedDirty = true;

    const qreal dpr = resolveDpr();
    m_layoutDpr = dpr;
    CrispTextBuildResult built = buildCrispTextGeometry(currentParams(dpr));
    m_vertices = std::move(built.vertices);
    m_rasterClamped = built.rasterClamped;
    m_builtAtlasGen = built.atlasGeneration;

    if (!qFuzzyCompare(m_contentWidth, built.contentWidth) ||
        !qFuzzyCompare(m_contentHeight, built.contentHeight) || m_truncated != built.truncated ||
        m_lineCount != built.lineCount) {
        m_contentWidth = built.contentWidth;
        m_contentHeight = built.contentHeight;
        m_truncated = built.truncated;
        m_lineCount = built.lineCount;
        emit contentMetricsChanged();
    }
}

QSGNode* CrispTextItem::updatePaintNode(QSGNode* oldNode, UpdatePaintNodeData* /*data*/) {
    QQuickWindow* win = window();
    if (win == nullptr) {
        delete oldNode;
        return nullptr;
    }

    const qreal winDpr = std::max<qreal>(1.0, win->effectiveDevicePixelRatio());
    const uint64_t liveGen = CrispGlyphAtlas::instance().generation();
    const bool staleAtlas = (m_builtAtlasGen != 0 && m_builtAtlasGen != liveGen);
    const bool staleDpr = (std::abs(winDpr - m_layoutDpr) > 0.005);

    if (!isVisible()) {
        if (m_vertices.empty() || staleAtlas) {
            delete oldNode;
            return nullptr;
        }
        return oldNode;
    }

    if ((staleAtlas || staleDpr || m_glyphsDirty) &&
        !m_asyncRebuildPending.exchange(true, std::memory_order_acq_rel)) {
        QMetaObject::invokeMethod(this, &CrispTextItem::handleAsyncRebuildRequest,
                                  Qt::QueuedConnection);
    }

    if (m_vertices.empty() || staleAtlas) {
        delete oldNode;
        return nullptr;
    }

    const bool transformed =
        (std::abs(scale() - 1.0) > 1e-4 || std::abs(rotation()) > 1e-4 || m_rasterClamped);
    const QSGTexture::Filtering filtering = transformed ? QSGTexture::Linear : QSGTexture::Nearest;
    QSGTexture* tex = CrispGlyphAtlas::instance().textureForWindow(win, filtering);
    if (tex == nullptr) {
        delete oldNode;
        return nullptr;
    }

    bool createdNode = false;
    auto* node = static_cast<QSGGeometryNode*>(oldNode);
    if (node == nullptr) {
        createdNode = true;
        node = new QSGGeometryNode();
        auto* geom = new QSGGeometry(QSGGeometry::defaultAttributes_TexturedPoint2D(),
                                     static_cast<int>(m_vertices.size()));
        geom->setDrawingMode(QSGGeometry::DrawTriangles);
        node->setGeometry(geom);
        node->setFlag(QSGNode::OwnsGeometry, true);

        auto* mat = new SGCrispTextMaterial();
        node->setMaterial(mat);
        node->setFlag(QSGNode::OwnsMaterial, true);
        m_geometryUploadedDirty = true;
    }

    if (m_geometryUploadedDirty) {
        QSGGeometry* geom = node->geometry();
        const int vCount = static_cast<int>(m_vertices.size());
        if (geom->vertexCount() != vCount) {
            geom->allocate(vCount);
        }
        auto* dst = geom->vertexDataAsTexturedPoint2D();
        static_assert(sizeof(QSGGeometry::TexturedPoint2D) == sizeof(CrispGlyphVertex),
                      "顶点布局必须与 TexturedPoint2D 完全一致");
        std::memcpy(dst, m_vertices.data(), m_vertices.size() * sizeof(CrispGlyphVertex));
        node->markDirty(QSGNode::DirtyGeometry);
        m_geometryUploadedDirty = false;
    }

    auto* mat = static_cast<SGCrispTextMaterial*>(node->material());
    const float nextGamma = 1.45f;
    const float nextStemBoost = crispStemBoostForDpr(winDpr);
    const bool nextSnap = !transformed;
    const bool matChanged = createdNode || mat->texture() != tex || mat->textColor() != m_color ||
                            std::abs(mat->gamma() - nextGamma) > 1e-4f ||
                            std::abs(mat->stemBoost() - nextStemBoost) > 1e-4f ||
                            mat->snapToPixels() != nextSnap;
    if (matChanged) {
        mat->setTexture(tex);
        mat->setTextColor(m_color);
        mat->setGamma(nextGamma);
        mat->setStemBoost(nextStemBoost);
        mat->setSnapToPixels(nextSnap);
        node->markDirty(QSGNode::DirtyMaterial);
    }

    return node;
}

}  // namespace miaopic
