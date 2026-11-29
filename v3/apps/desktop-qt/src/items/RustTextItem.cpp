#include "items/RustTextItem.h"

#include <QGuiApplication>
#include <QQuickWindow>
#include <QSGRendererInterface>
#include <QSGGeometry>
#include <QSGGeometryNode>
#include <QScreen>

#include <algorithm>
#include <cmath>
#include <cstring>

#include "rendering/GlyphAtlasTexture.h"
#include "rendering/SGGlyphMaterial.h"
#include "rendering/TextEngineService.h"

namespace miaopic {

namespace {

static_assert(sizeof(QSGGeometry::TexturedPoint2D) == sizeof(MiaoFfiGlyphVertex),
              "Qt TexturedPoint2D 与 Rust MiaoFfiGlyphVertex 必须同为 16 字节");

}  // namespace

RustTextItem::RustTextItem(QQuickItem* parent) : QQuickItem(parent) {
    setFlag(ItemHasContents, true);
    if (auto* svc = TextEngineService::instance()) {
        connect(svc, &TextEngineService::renderPresetChanged, this, [this]() {
            if (m_renderPreset < 0) {
                markLayoutDirty();
            }
        });
        connect(svc, &TextEngineService::darkThemeChanged, this, [this]() {
            if (!m_darkThemeExplicit) {
                emit fontChanged();
                markLayoutDirty();
            }
        });
    }
}

void RustTextItem::setText(const QString& text) {
    if (m_text == text) return;
    m_text = text;
    emit textChanged();
    markLayoutDirty();
}

void RustTextItem::setFontSize(qreal size) {
    const qreal clamped = std::clamp(size, 6.0, 256.0);
    if (qFuzzyCompare(m_fontSize, clamped)) return;
    m_fontSize = clamped;
    emit fontChanged();
    markLayoutDirty();
}

void RustTextItem::setFontWeight(int weight) {
    const int clamped = std::clamp(weight, 100, 900);
    if (m_fontWeight == clamped) return;
    m_fontWeight = clamped;
    emit fontChanged();
    markLayoutDirty();
}

void RustTextItem::setColor(const QColor& color) {
    if (m_color == color) return;
    m_color = color;
    emit colorChanged();
    update();
}

void RustTextItem::setDarkTheme(bool dark) {
    m_darkThemeExplicit = true;
    if (m_darkTheme == dark) return;
    m_darkTheme = dark;
    emit fontChanged();
    markLayoutDirty();
}

void RustTextItem::setEnableLigatures(bool enable) {
    if (m_enableLigatures == enable) return;
    m_enableLigatures = enable;
    emit fontChanged();
    markLayoutDirty();
}

void RustTextItem::setWrap(bool enable) {
    if (m_wrap == enable) return;
    m_wrap = enable;
    if (m_wrap && m_maxLines == 1) {
        m_maxLines = 0;
    }
    emit layoutOptionsChanged();
    markLayoutDirty();
}

void RustTextItem::setElideRight(bool enable) {
    if (m_elideRight == enable) return;
    m_elideRight = enable;
    emit layoutOptionsChanged();
    markLayoutDirty();
}

void RustTextItem::setMaxLines(int lines) {
    const int clamped = std::max(0, lines);
    if (m_maxLines == clamped) return;
    m_maxLines = clamped;
    emit layoutOptionsChanged();
    markLayoutDirty();
}

void RustTextItem::setHorizontalAlignment(int align) {
    if (m_hAlign == align) return;
    m_hAlign = align;
    emit layoutOptionsChanged();
    markLayoutDirty();
}

void RustTextItem::setVerticalAlignment(int align) {
    if (m_vAlign == align) return;
    m_vAlign = align;
    emit layoutOptionsChanged();
    markLayoutDirty();
}

void RustTextItem::setRenderPreset(int preset) {
    const int clamped = std::clamp(preset, -1, 2);
    if (m_renderPreset == clamped) return;
    m_renderPreset = clamped;
    emit fontChanged();
    markLayoutDirty();
}

uint8_t RustTextItem::effectivePreset() const noexcept {
    if (m_renderPreset >= 0) {
        return static_cast<uint8_t>(m_renderPreset);
    }
    if (const auto* svc = TextEngineService::instance()) {
        return static_cast<uint8_t>(svc->globalPreset());
    }
    return 0;
}

bool RustTextItem::effectiveDarkTheme() const noexcept {
    if (m_darkThemeExplicit) {
        return m_darkTheme;
    }
    if (const auto* svc = TextEngineService::instance()) {
        return svc->globalDarkTheme();
    }
    return m_darkTheme;
}

float RustTextItem::currentDpr() const noexcept {
    if (const auto* w = window()) {
        const qreal dpr = w->effectiveDevicePixelRatio();
        if (dpr > 0.25) {
            return static_cast<float>(dpr);
        }
    }
    if (const auto* screen = QGuiApplication::primaryScreen()) {
        const qreal dpr = screen->devicePixelRatio();
        if (dpr > 0.25) {
            return static_cast<float>(dpr);
        }
    }
    return 1.0f;
}

void RustTextItem::updateImplicitMetrics() {
    auto* svc = TextEngineService::instance();
    if (svc == nullptr || !svc->isReady()) {
        setImplicitSize(0.0, m_fontSize * 1.35);
        return;
    }

    const float maxW = (m_wrap && width() > 1.0) ? static_cast<float>(width()) : 0.0f;
    const uint32_t maxLines = m_wrap ? static_cast<uint32_t>(m_maxLines) : 1u;
    const TextLayoutBuffer buf = svc->layoutText(
        m_text, static_cast<float>(m_fontSize), static_cast<uint16_t>(m_fontWeight), maxW,
        m_enableLigatures, effectiveDarkTheme(), effectivePreset(), currentDpr(), 0.0f, 0.0f, maxLines,
        false);
    if (buf.isOk()) {
        // 高度保留精确物理像素对应逻辑值，避免 ceil 引入 0.3~0.9px 底部多余留白导致图标与文字中线偏置
        setImplicitSize(std::ceil(static_cast<qreal>(buf.logicalWidth())),
                        static_cast<qreal>(buf.logicalHeight()));
    }
}

void RustTextItem::markLayoutDirty() {
    m_layoutDirty = true;
    updateImplicitMetrics();
    update();
}

void RustTextItem::geometryChange(const QRectF& newGeometry, const QRectF& oldGeometry) {
    QQuickItem::geometryChange(newGeometry, oldGeometry);
    if (!qFuzzyCompare(newGeometry.width(), oldGeometry.width()) ||
        !qFuzzyCompare(newGeometry.height(), oldGeometry.height()) ||
        !qFuzzyCompare(newGeometry.x(), oldGeometry.x()) ||
        !qFuzzyCompare(newGeometry.y(), oldGeometry.y())) {
        m_layoutDirty = true;
        if (m_wrap && !qFuzzyCompare(newGeometry.width(), oldGeometry.width())) {
            updateImplicitMetrics();
        }
        update();
    }
}

void RustTextItem::itemChange(ItemChange change, const ItemChangeData& value) {
    QQuickItem::itemChange(change, value);
    if (change == ItemSceneChange || change == ItemDevicePixelRatioHasChanged) {
        m_layoutDirty = true;
        updateImplicitMetrics();
        update();
    }
}

QSGNode* RustTextItem::updatePaintNode(QSGNode* oldNode, UpdatePaintNodeData* data) {
    Q_UNUSED(data);
    QQuickWindow* win = window();
    auto* svc = TextEngineService::instance();
    if (win == nullptr || svc == nullptr || !svc->isReady() || m_text.isEmpty()) {
        delete oldNode;
        return nullptr;
    }

    // 无头/纯软件光栅后端下安全跳过自定义 RHI 着色器节点，避免崩溃
    if (const auto* ri = win->rendererInterface();
        ri == nullptr || ri->graphicsApi() == QSGRendererInterface::Software) {
        delete oldNode;
        return nullptr;
    }

    const qreal dpr = win->effectiveDevicePixelRatio() > 0.25 ? win->effectiveDevicePixelRatio() : 1.0;
    const QPointF scenePos = mapToScene(QPointF(0.0, 0.0));

    const bool needRelayout = m_layoutDirty || oldNode == nullptr || !qFuzzyCompare(m_lastDpr, dpr) ||
                              !qFuzzyCompare(m_lastWidth, width()) ||
                              !qFuzzyCompare(m_lastHeight, height()) ||
                              std::abs(m_lastScenePos.x() - scenePos.x()) > 1e-3 ||
                              std::abs(m_lastScenePos.y() - scenePos.y()) > 1e-3;

    auto* node = static_cast<QSGGeometryNode*>(oldNode);
    if (node == nullptr) {
        node = new QSGGeometryNode();
        auto* geom = new QSGGeometry(QSGGeometry::defaultAttributes_TexturedPoint2D(), 0);
        geom->setDrawingMode(QSGGeometry::DrawTriangles);
        node->setGeometry(geom);
        node->setFlag(QSGNode::OwnsGeometry, true);

        auto* mat = new SGGlyphMaterial();
        node->setMaterial(mat);
        node->setFlag(QSGNode::OwnsMaterial, true);
    }

    auto* mat = static_cast<SGGlyphMaterial*>(node->material());
    const bool isAnimating = (!qFuzzyIsNull(rotation()) || !qFuzzyCompare(scale(), 1.0));
    QSGTexture* atlasTex = GlyphAtlasManager::instance().textureForWindow(
        win, isAnimating ? QSGTexture::Linear : QSGTexture::Nearest);
    if (atlasTex == nullptr) {
        delete node;
        return nullptr;
    }

    if (mat->texture() != atlasTex || mat->textColor() != m_color) {
        mat->setTexture(atlasTex);
        mat->setTextColor(m_color);
        node->markDirty(QSGNode::DirtyMaterial);
    }

    if (needRelayout) {
        const bool constrainWidth = (m_wrap || m_elideRight) && width() > 1.0;
        const float maxW = constrainWidth ? static_cast<float>(width()) : 0.0f;
        const uint32_t maxLines =
            m_wrap ? static_cast<uint32_t>(m_maxLines) : static_cast<uint32_t>(std::max(1, m_maxLines));

        const TextLayoutBuffer layout = svc->layoutText(
            m_text, static_cast<float>(m_fontSize), static_cast<uint16_t>(m_fontWeight), maxW,
            m_enableLigatures, effectiveDarkTheme(), effectivePreset(), static_cast<float>(dpr),
            static_cast<float>(scenePos.x()), static_cast<float>(scenePos.y()), maxLines,
            m_elideRight && !m_wrap);

        // 根据对齐方式在物理整数像素空间微调局部偏移，绝不引入半像素模糊
        float offsetX = 0.0f;
        if (width() > 0.0 && layout.logicalWidth() < static_cast<float>(width())) {
            const float slack = static_cast<float>(width()) - layout.logicalWidth();
            if (m_hAlign == Qt::AlignHCenter) {
                offsetX = std::round(slack * 0.5f * static_cast<float>(dpr)) / static_cast<float>(dpr);
            } else if (m_hAlign == Qt::AlignRight) {
                offsetX = std::round(slack * static_cast<float>(dpr)) / static_cast<float>(dpr);
            }
        }
        float offsetY = 0.0f;
        if (height() > 0.0 && layout.logicalHeight() < static_cast<float>(height())) {
            const float slack = static_cast<float>(height()) - layout.logicalHeight();
            if (m_vAlign == Qt::AlignVCenter) {
                offsetY = std::round(slack * 0.5f * static_cast<float>(dpr)) / static_cast<float>(dpr);
            } else if (m_vAlign == Qt::AlignBottom) {
                offsetY = std::round(slack * static_cast<float>(dpr)) / static_cast<float>(dpr);
            }
        }

        auto* geom = node->geometry();
        const int vCount = static_cast<int>(layout.vertexCount());
        geom->allocate(vCount);
        if (vCount > 0 && layout.vertices() != nullptr) {
            auto* dst = geom->vertexDataAsTexturedPoint2D();
            if (std::abs(offsetX) < 1e-4f && std::abs(offsetY) < 1e-4f) {
                std::memcpy(dst, layout.vertices(),
                            static_cast<size_t>(vCount) * sizeof(QSGGeometry::TexturedPoint2D));
            } else {
                const MiaoFfiGlyphVertex* src = layout.vertices();
                for (int i = 0; i < vCount; ++i) {
                    dst[i].x = src[i].x + offsetX;
                    dst[i].y = src[i].y + offsetY;
                    dst[i].tx = src[i].u;
                    dst[i].ty = src[i].v;
                }
            }
        }
        node->markDirty(QSGNode::DirtyGeometry);

        if (std::abs(mat->gammaScale() - layout.gammaScale()) > 1e-4f) {
            mat->setGammaScale(layout.gammaScale());
            node->markDirty(QSGNode::DirtyMaterial);
        }

        m_layoutDirty = false;
        m_lastDpr = dpr;
        m_lastScenePos = scenePos;
        m_lastWidth = width();
        m_lastHeight = height();
        m_lastAtlasGen = layout.atlasGeneration();
    }

    return node;
}

}  // namespace miaopic
