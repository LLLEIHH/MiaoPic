#include "rendering/CrispTextLayout.h"

#include <QFontMetricsF>
#include <QGlyphRun>
#include <QGuiApplication>
#include <QPointF>
#include <QRawFont>
#include <QTextLayout>
#include <QTextOption>

#include <private/qfontengine_p.h>
#include <private/qrawfont_p.h>

#include <algorithm>
#include <cmath>

#include "rendering/CrispGlyphAtlas.h"

namespace miaopic {

namespace {

constexpr int kMinRasterPx = 6;
constexpr int kMaxRasterPx = 256;

uint64_t fnv1a64(const char* data, size_t len) noexcept {
    uint64_t h = 14695981039346656037ULL;
    for (size_t i = 0; i < len; ++i) {
        h ^= static_cast<uint8_t>(data[i]);
        h *= 1099511628211ULL;
    }
    return h;
}

void pushQuad(std::vector<CrispGlyphVertex>& out, float x0, float y0, float x1, float y1,
              float u0, float v0, float u1, float v1) {
    out.push_back({x0, y0, u0, v0});
    out.push_back({x1, y0, u1, v0});
    out.push_back({x0, y1, u0, v1});
    out.push_back({x1, y0, u1, v0});
    out.push_back({x1, y1, u1, v1});
    out.push_back({x0, y1, u0, v1});
}

struct LaidOutLine {
    qreal naturalWidth = 0.0;
    qreal ascent = 0.0;
    qreal height = 0.0;
    qreal yOffset = 0.0;
    QList<QGlyphRun> runs;
};

void appendSingleLine(const QString& text, const QFont& physFont, const QFontMetricsF& fm,
                      const QTextOption& opt, std::vector<LaidOutLine>& lines, qreal& yCursor) {
    QTextLayout tl(text, physFont);
    tl.setTextOption(opt);
    tl.beginLayout();
    if (QTextLine line = tl.createLine(); line.isValid()) {
        line.setPosition(QPointF(0.0, 0.0));
    }
    tl.endLayout();
    if (tl.lineCount() > 0) {
        const QTextLine done = tl.lineAt(0);
        lines.push_back(
            {done.naturalTextWidth(), done.ascent(), done.height(), yCursor, done.glyphRuns()});
        yCursor += done.height();
    } else {
        yCursor += fm.height();
    }
}

}  // namespace

uint16_t quantizeCrispWeightForDpr(int baseWeight, qreal dpr) noexcept {
    const int lowDpiBoost = (dpr <= 1.05) ? 20 : 0;
    const int clamped = std::clamp(baseWeight + lowDpiBoost, 100, 900);
    return static_cast<uint16_t>(((clamped + 2) / 5) * 5);
}

float crispStemBoostForDpr(qreal dpr) noexcept {
    if (dpr <= 1.05) return 0.24f;
    if (dpr < 1.95) return 0.18f;
    return 0.10f;
}

QFont buildCrispPhysicalFont(const CrispTextLayoutParams& params, int& outRasterPx,
                             qreal& outScaleFactor, uint16_t& outWghtQ) {
    const qreal safeDpr = std::max<qreal>(1.0, params.dpr);
    const qreal logicalPx = std::max<qreal>(6.0, std::round(params.fontSize));
    const qreal targetPhysPx = std::max<qreal>(kMinRasterPx, logicalPx * safeDpr);
    outRasterPx =
        std::clamp(static_cast<int>(std::round(targetPhysPx)), kMinRasterPx, kMaxRasterPx);
    outScaleFactor = targetPhysPx / static_cast<qreal>(outRasterPx);
    outWghtQ = quantizeCrispWeightForDpr(params.fontWeight, safeDpr);

    QFont f = QGuiApplication::font();
    QStringList families;
    const QString primary = !params.fontFamily.isEmpty() ? params.fontFamily : f.family();
    if (!primary.isEmpty()) {
        families.append(primary);
    }
    for (const QString& fb : f.families()) {
        if (!families.contains(fb)) {
            families.append(fb);
        }
    }
    if (!families.contains(QStringLiteral("Segoe UI Symbol"))) {
        families.append(QStringLiteral("Segoe UI Symbol"));
    }
    f.setFamilies(families);
    f.setPixelSize(outRasterPx);
    f.setHintingPreference(QFont::PreferNoHinting);
    f.setStyleStrategy(QFont::NoSubpixelAntialias);
    f.setItalic(params.italic);
    f.setUnderline(false);
    f.setVariableAxis(QFont::Tag("wght"), static_cast<float>(outWghtQ));
    return f;
}

CrispTextMetricsResult measureCrispTextMetrics(const CrispTextLayoutParams& params) {
    CrispTextMetricsResult res;
    const qreal dpr = std::max<qreal>(1.0, params.dpr);
    int rasterPx = 14;
    qreal scaleFactor = 1.0;
    uint16_t wghtQ = 465;
    const QFont physFont = buildCrispPhysicalFont(params, rasterPx, scaleFactor, wghtQ);
    const QFontMetricsF fm(physFont);
    const qreal invDpr = scaleFactor / dpr;

    if (params.text.isEmpty()) {
        res.implicitHeight = std::ceil(fm.height() * invDpr);
        res.contentHeight = res.implicitHeight;
        return res;
    }

    const int lineLimit = (params.maxLines > 0) ? params.maxLines : (params.wrap ? 100000 : 1);
    const QStringList paragraphs = params.text.split(QLatin1Char('\n'));

    qreal naturalMaxW = 0.0;
    for (const QString& para : paragraphs) {
        naturalMaxW = std::max(naturalMaxW, fm.horizontalAdvance(para));
    }
    res.implicitWidth = std::ceil(naturalMaxW * invDpr);

    const qreal availRasterW = (params.availWidth > 0.0) ? (params.availWidth * dpr / scaleFactor) : 0.0;
    qreal totalH = 0.0;
    int linesCount = 0;

    if (params.wrap && availRasterW > 1.0) {
        QTextOption opt;
        opt.setWrapMode(QTextOption::WrapAtWordBoundaryOrAnywhere);
        for (const QString& para : paragraphs) {
            if (linesCount >= lineLimit) break;
            QTextLayout tl(para, physFont);
            tl.setTextOption(opt);
            tl.beginLayout();
            while (linesCount < lineLimit) {
                QTextLine line = tl.createLine();
                if (!line.isValid()) break;
                line.setLineWidth(availRasterW);
                totalH += line.height();
                ++linesCount;
            }
            tl.endLayout();
        }
    } else {
        linesCount = std::min(static_cast<int>(paragraphs.size()), lineLimit);
        totalH = fm.height() * std::max(1, linesCount);
    }

    res.implicitHeight = std::ceil(std::max(fm.height(), totalH) * invDpr);
    res.contentWidth = naturalMaxW * invDpr;
    res.contentHeight = totalH * invDpr;
    res.lineCount = linesCount;
    return res;
}

CrispTextBuildResult buildCrispTextGeometry(const CrispTextLayoutParams& params) {
    CrispTextBuildResult out;
    const qreal dpr = std::max<qreal>(1.0, params.dpr);

    int rasterPx = 14;
    qreal scaleFactor = 1.0;
    uint16_t wghtQ = 465;
    const QFont physFont = buildCrispPhysicalFont(params, rasterPx, scaleFactor, wghtQ);
    out.rasterClamped = (scaleFactor > 1.001);

    const QFontMetricsF fm(physFont);
    const qreal invDpr = scaleFactor / dpr;

    auto& atlas = CrispGlyphAtlas::instance();
    if (params.text.isEmpty()) {
        out.contentHeight = std::ceil(fm.height() * invDpr);
        out.atlasGeneration = atlas.generation();
        return out;
    }

    const qreal availRasterW = (params.availWidth > 0.0) ? (params.availWidth * dpr / scaleFactor) : 0.0;
    const qreal availRasterH = (params.availHeight > 0.0) ? (params.availHeight * dpr / scaleFactor) : 0.0;
    const int lineLimit = (params.maxLines > 0) ? params.maxLines : (params.wrap ? 100000 : 1);
    const QStringList paragraphs = params.text.split(QLatin1Char('\n'));

    QTextOption opt;
    opt.setWrapMode(params.wrap ? QTextOption::WrapAtWordBoundaryOrAnywhere : QTextOption::NoWrap);

    std::vector<LaidOutLine> lines;
    lines.reserve(static_cast<size_t>(std::min(lineLimit, 16)));
    qreal yCursor = 0.0;

    for (int pIdx = 0; pIdx < paragraphs.size(); ++pIdx) {
        if (static_cast<int>(lines.size()) >= lineLimit) {
            out.truncated = true;
            break;
        }
        const QString& para = paragraphs[pIdx];
        if (!params.wrap) {
            QString drawStr = para;
            if (params.elideRight && availRasterW > 1.0 &&
                fm.horizontalAdvance(drawStr) > availRasterW + 1.0) {
                drawStr = fm.elidedText(drawStr, Qt::ElideRight, availRasterW);
                out.truncated = true;
            }
            appendSingleLine(drawStr, physFont, fm, opt, lines, yCursor);
            continue;
        }

        QTextLayout tl(para, physFont);
        tl.setTextOption(opt);
        tl.beginLayout();
        bool elideLastLine = false;
        int elideStart = 0;
        int plannedLines = 0;
        while (true) {
            QTextLine line = tl.createLine();
            if (!line.isValid()) break;
            if (availRasterW > 1.0) line.setLineWidth(availRasterW);
            const bool isLast = (static_cast<int>(lines.size()) + plannedLines + 1 >= lineLimit);
            const bool hasMore = (line.textStart() + line.textLength() < para.size()) ||
                                 (pIdx + 1 < paragraphs.size());
            if (isLast && hasMore) {
                out.truncated = true;
                if (params.elideRight && availRasterW > 1.0) {
                    elideLastLine = true;
                    elideStart = line.textStart();
                    break;
                }
            }
            line.setPosition(QPointF(0.0, 0.0));
            ++plannedLines;
            if (isLast) break;
        }
        tl.endLayout();

        const int emitCount = std::min(plannedLines, tl.lineCount());
        for (int li = 0; li < emitCount; ++li) {
            const QTextLine done = tl.lineAt(li);
            lines.push_back(
                {done.naturalTextWidth(), done.ascent(), done.height(), yCursor, done.glyphRuns()});
            yCursor += done.height();
        }
        if (elideLastLine) {
            const QString elided = fm.elidedText(para.mid(elideStart), Qt::ElideRight, availRasterW);
            appendSingleLine(elided, physFont, fm, QTextOption(), lines, yCursor);
        }
    }

    qreal maxLineW = 0.0;
    for (const LaidOutLine& bl : lines) {
        maxLineW = std::max(maxLineW, bl.naturalWidth);
    }
    out.contentWidth = maxLineW * invDpr;
    out.contentHeight = yCursor * invDpr;
    out.lineCount = static_cast<int>(lines.size());
    if (lines.empty()) {
        out.atlasGeneration = atlas.generation();
        return out;
    }

    const qreal effectiveAvailW = (availRasterW > 1.0) ? availRasterW : maxLineW;
    const qreal effectiveAvailH = (availRasterH > 1.0) ? availRasterH : yCursor;

    qreal vOffset = 0.0;
    if ((params.vAlign & Qt::AlignVCenter) != 0) {
        vOffset = std::round((effectiveAvailH - yCursor) * 0.5);
    } else if ((params.vAlign & Qt::AlignBottom) != 0) {
        vOffset = std::round(effectiveAvailH - yCursor);
    }

    const bool allowSubpixelX = (rasterPx <= 42 && dpr > 1.05 && !out.rasterClamped);
    const uint8_t italicFlag = params.italic ? 1u : 0u;
    const float fInvDpr = static_cast<float>(invDpr);

    for (int pass = 0; pass < 2; ++pass) {
        out.vertices.clear();
        const uint64_t startGen = atlas.generation();
        uint64_t currentGen = startGen;

        for (const LaidOutLine& bl : lines) {
            qreal hOffset = 0.0;
            if ((params.hAlign & Qt::AlignHCenter) != 0) {
                hOffset = std::round((effectiveAvailW - bl.naturalWidth) * 0.5);
            } else if ((params.hAlign & Qt::AlignRight) != 0) {
                hOffset = std::round(effectiveAvailW - bl.naturalWidth);
            }
            const int baselineY = static_cast<int>(std::round(vOffset + bl.yOffset + bl.ascent));

            for (const QGlyphRun& run : bl.runs) {
                const QRawFont rawFont = run.rawFont();
                const QRawFontPrivate* rfPriv = QRawFontPrivate::get(rawFont);
                QFontEngine* fe = (rfPriv != nullptr) ? rfPriv->fontEngine : nullptr;
                if (fe == nullptr) continue;

                const QFontEngine::FaceId fid = fe->faceId();
                uint64_t faceHash = 0;
                if (!fid.filename.isEmpty()) {
                    faceHash = fnv1a64(fid.filename.constData(),
                                       static_cast<size_t>(fid.filename.size()));
                } else {
                    const QByteArray fb =
                        (rawFont.familyName() + QLatin1Char('|') + rawFont.styleName()).toUtf8();
                    faceHash = fnv1a64(fb.constData(), static_cast<size_t>(fb.size()));
                }

                const QList<quint32> glyphs = run.glyphIndexes();
                const QList<QPointF> positions = run.positions();
                const QList<QPointF> advances = rawFont.advancesForGlyphIndexes(glyphs);
                const int n = std::min(static_cast<int>(glyphs.size()),
                                       static_cast<int>(positions.size()));

                for (int i = 0; i < n; ++i) {
                    const quint32 gid = glyphs[i];
                    const qreal gx = hOffset + positions[i].x();
                    const qreal gy = static_cast<qreal>(baselineY) + (positions[i].y() - bl.ascent);

                    const bool narrowGlyph =
                        (i < advances.size() && advances[i].x() < static_cast<qreal>(rasterPx) * 0.85);
                    int snapX = static_cast<int>(std::round(gx));
                    uint8_t binX = 0;
                    if (allowSubpixelX && narrowGlyph) {
                        const int quarter = static_cast<int>(std::round(gx * 4.0));
                        snapX = (quarter >= 0) ? (quarter / 4) : ((quarter - 3) / 4);
                        binX = static_cast<uint8_t>(quarter - snapX * 4);
                    }
                    const int snapY = static_cast<int>(std::round(gy));

                    CrispGlyphKey key{faceHash,
                                      fid.index,
                                      gid,
                                      static_cast<uint16_t>(rasterPx),
                                      wghtQ,
                                      binX,
                                      italicFlag};

                    CrispCachedGlyph cached;
                    if (!atlas.lookup(key, cached)) {
                        const QFixedPoint subPos(
                            QFixed::fromReal(static_cast<qreal>(binX) * 0.25), QFixed(0));
                        const glyph_metrics_t gm = fe->alphaMapBoundingBox(
                            gid, subPos, QTransform(), QFontEngine::Format_A8);
                        const QImage mask = fe->alphaMapForGlyph(gid, subPos);
                        if (mask.isNull() || mask.width() == 0 || mask.height() == 0) {
                            atlas.insertEmpty(key);
                            continue;
                        }
                        cached = atlas.insertBitmap(key, mask, gm.x.floor().toInt(),
                                                    gm.y.floor().toInt(), currentGen);
                    }

                    if (cached.empty || cached.width == 0 || cached.height == 0) {
                        continue;
                    }

                    const float x0 = static_cast<float>(snapX + cached.bearingX) * fInvDpr;
                    const float y0 = static_cast<float>(snapY + cached.bearingY) * fInvDpr;
                    const float x1 = x0 + static_cast<float>(cached.width) * fInvDpr;
                    const float y1 = y0 + static_cast<float>(cached.height) * fInvDpr;
                    pushQuad(out.vertices, x0, y0, x1, y1, cached.u0, cached.v0, cached.u1, cached.v1);
                }
            }

            if (params.underline && bl.naturalWidth > 0.5) {
                const QPointF wUv = atlas.solidWhiteUv();
                const float thick = std::max(1.0f, static_cast<float>(std::round(fm.lineWidth())));
                const float uy0 = static_cast<float>(
                                      baselineY +
                                      std::max(1, static_cast<int>(std::round(fm.underlinePos())))) *
                                  fInvDpr;
                const float uy1 = uy0 + thick * fInvDpr;
                const float ux0 = static_cast<float>(std::round(hOffset)) * fInvDpr;
                const float ux1 = static_cast<float>(std::round(hOffset + bl.naturalWidth)) * fInvDpr;
                const float wu = static_cast<float>(wUv.x());
                const float wv = static_cast<float>(wUv.y());
                pushQuad(out.vertices, ux0, uy0, ux1, uy1, wu, wv, wu, wv);
            }
        }

        out.atlasGeneration = currentGen;
        if (currentGen == startGen) {
            break;
        }
    }

    return out;
}

}  // namespace miaopic
