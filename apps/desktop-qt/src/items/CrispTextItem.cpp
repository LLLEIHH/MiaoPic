#include "items/CrispTextItem.h"

#include <QGuiApplication>
#include <QMetaObject>
#include <QQuickWindow>
#include <QSGGeometry>
#include <QSGGeometryNode>

#include <cmath>
#include <cstring>

#include "rendering/CrispGlyphAtlas.h"
#include "rendering/SGCrispTextMaterial.h"

namespace miaopic {

CrispTextItem::CrispTextItem(QQuickItem* parent) : QQuickItem(parent) {
    setFlag(ItemHasContents, true);
    CrispGlyphAtlas::instance().registerTextItem(this);
    connect(this, &QQuickItem::windowChanged, this, &CrispTextItem::handleWindowChanged);
    connect(this, &QQuickItem::scaleChanged, this, &QQuickItem::update);
    connect(this, &QQuickItem::rotationChanged, this, &QQuickItem::update);
}

CrispTextItem::~CrispTextItem() {
    CrispGlyphAtlas::instance().unregisterTextItem(this);
}

void CrispTextItem::scheduleRepaintIfVisible() {
    if (isVisible()) {
        polish();
        update();
    }
}

bool CrispTextItem::isAtlasStale() const {
    return m_builtAtlasGen != 0 && m_builtAtlasGen != CrispGlyphAtlas::instance().generation();
}

void CrispTextItem::handleAtlasReset() {
    m_glyphsDirty = true;
    m_geometryUploadedDirty = true;
    if (isComponentComplete()) scheduleRepaintIfVisible();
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

void CrispTextItem::setFont(const QFont& font) {
    const bool visualChanged = (m_font.italic() != font.italic() ||
                                m_font.underline() != font.underline() ||
                                m_font.family() != font.family());
    m_font = font;
    emit fontChanged();
    if (visualChanged) markLayoutDirty(true);
}

void CrispTextItem::componentComplete() {
    QQuickItem::componentComplete();
    m_layoutDpr = resolveDpr();
    updateImplicitMetrics();
    m_glyphsDirty = true;
    scheduleRepaintIfVisible();
}

void CrispTextItem::geometryChange(const QRectF& newGeometry, const QRectF& oldGeometry) {
    QQuickItem::geometryChange(newGeometry, oldGeometry);
    const bool wChanged = !qFuzzyCompare(newGeometry.width(), oldGeometry.width());
    if (!wChanged && qFuzzyCompare(newGeometry.height(), oldGeometry.height())) return;
    if (isComponentComplete() && wChanged && m_wrap) updateImplicitMetrics();
    m_glyphsDirty = true;
    scheduleRepaintIfVisible();
}

bool CrispTextItem::syncDprMetrics() {
    const qreal dpr = resolveDpr();
    if (std::abs(dpr - m_layoutDpr) <= 0.005) return false;
    m_layoutDpr = dpr;
    updateImplicitMetrics();
    return true;
}

void CrispTextItem::itemChange(ItemChange change, const ItemChangeData& value) {
    QQuickItem::itemChange(change, value);
    if (change == ItemVisibleHasChanged && value.boolValue && isComponentComplete()) {
        const bool staleDpr = syncDprMetrics();
        if (m_glyphsDirty || isAtlasStale() || staleDpr) {
            m_glyphsDirty = true;
            scheduleRepaintIfVisible();
        }
    }
}

void CrispTextItem::handleWindowChanged(QQuickWindow* win) {
    if (m_connectedWindow == win) return;
    if (m_connectedWindow) disconnect(m_connectedWindow, nullptr, this, nullptr);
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
    if (m_connectedScreen) disconnect(m_connectedScreen, nullptr, this, nullptr);
    m_connectedScreen = screen;
    if (m_connectedScreen) {
        connect(m_connectedScreen, &QScreen::logicalDotsPerInchChanged, this,
                &CrispTextItem::handleDprMaybeChanged);
        connect(m_connectedScreen, &QScreen::physicalDotsPerInchChanged, this,
                &CrispTextItem::handleDprMaybeChanged);
    }
}

void CrispTextItem::handleDprMaybeChanged() {
    if (const qreal dpr = resolveDpr(); std::abs(dpr - m_layoutDpr) > 0.005) {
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
    syncDprMetrics();
    m_glyphsDirty = true;
    scheduleRepaintIfVisible();
}

qreal CrispTextItem::resolveDpr() const {
    if (window()) return std::max<qreal>(1.0, window()->effectiveDevicePixelRatio());
    if (const auto* app = qobject_cast<QGuiApplication*>(QCoreApplication::instance())) {
        return std::max<qreal>(1.0, app->devicePixelRatio());
    }
    return 1.0;
}

CrispTextLayoutParams CrispTextItem::currentParams(qreal dpr) const {
    return {m_text, m_fontFamily, m_fontSize, m_fontWeight, m_font.italic(), m_font.underline(),
            m_wrap, m_elideRight, m_maxLines, m_hAlign, m_vAlign,
            (width() > 0.0) ? width() : implicitWidth(),
            (height() > 0.0) ? height() : implicitHeight(), dpr};
}

void CrispTextItem::markLayoutDirty(bool metricsChanged) {
    if (!isComponentComplete()) return;
    if (metricsChanged) updateImplicitMetrics();
    m_glyphsDirty = true;
    scheduleRepaintIfVisible();
}

void CrispTextItem::updateImplicitMetrics() {
    m_layoutDpr = resolveDpr();
    CrispTextLayoutParams p = currentParams(m_layoutDpr);
    p.availWidth = width();
    p.availHeight = height();
    const CrispTextMetricsResult m = measureCrispTextMetrics(p);
    setImplicitSize(m.implicitWidth, m.implicitHeight);
}

void CrispTextItem::updatePolish() {
    if (m_glyphsDirty && isVisible()) rebuildGlyphGeometry();
}

void CrispTextItem::rebuildGlyphGeometry() {
    m_glyphsDirty = false;
    m_geometryUploadedDirty = true;
    m_layoutDpr = resolveDpr();

    CrispTextBuildResult built = buildCrispTextGeometry(currentParams(m_layoutDpr));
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
    if (!win) {
        delete oldNode;
        return nullptr;
    }

    const qreal winDpr = std::max<qreal>(1.0, win->effectiveDevicePixelRatio());
    const bool staleAtlas = isAtlasStale();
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
    QSGTexture* tex = CrispGlyphAtlas::instance().textureForWindow(
        win, transformed ? QSGTexture::Linear : QSGTexture::Nearest);
    if (!tex) {
        delete oldNode;
        return nullptr;
    }

    bool createdNode = false;
    auto* node = static_cast<QSGGeometryNode*>(oldNode);
    if (!node) {
        createdNode = true;
        node = new QSGGeometryNode();
        auto* geom = new QSGGeometry(QSGGeometry::defaultAttributes_TexturedPoint2D(),
                                     static_cast<int>(m_vertices.size()));
        geom->setDrawingMode(QSGGeometry::DrawTriangles);
        node->setGeometry(geom);
        node->setFlag(QSGNode::OwnsGeometry, true);
        node->setMaterial(new SGCrispTextMaterial());
        node->setFlag(QSGNode::OwnsMaterial, true);
        m_geometryUploadedDirty = true;
    }

    if (m_geometryUploadedDirty) {
        QSGGeometry* geom = node->geometry();
        const int vCount = static_cast<int>(m_vertices.size());
        if (geom->vertexCount() != vCount) geom->allocate(vCount);
        static_assert(sizeof(QSGGeometry::TexturedPoint2D) == sizeof(CrispGlyphVertex),
                      "顶点布局必须与 TexturedPoint2D 完全一致");
        std::memcpy(geom->vertexDataAsTexturedPoint2D(), m_vertices.data(),
                    m_vertices.size() * sizeof(CrispGlyphVertex));
        node->markDirty(QSGNode::DirtyGeometry);
        m_geometryUploadedDirty = false;
    }

    auto* mat = static_cast<SGCrispTextMaterial*>(node->material());
    constexpr float kGamma = 1.45f;
    const float nextStemBoost = crispStemBoostForDpr(winDpr);
    const bool nextSnap = !transformed;
    if (createdNode || mat->texture() != tex || mat->textColor() != m_color ||
        std::abs(mat->gamma() - kGamma) > 1e-4f ||
        std::abs(mat->stemBoost() - nextStemBoost) > 1e-4f || mat->snapToPixels() != nextSnap) {
        mat->setTexture(tex);
        mat->setTextColor(m_color);
        mat->setGamma(kGamma);
        mat->setStemBoost(nextStemBoost);
        mat->setSnapToPixels(nextSnap);
        node->markDirty(QSGNode::DirtyMaterial);
    }
    return node;
}

}  // namespace miaopic
