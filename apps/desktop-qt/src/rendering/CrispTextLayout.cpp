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
    for (size_t i = 0; i < len; ++i) h = (h ^ static_cast<uint8_t>(data[i])) * 1099511628211ULL;
    return h;
}

void pushQuad(std::vector<CrispGlyphVertex>& out, float x0, float y0, float x1, float y1,
              float u0, float v0, float u1, float v1) {
    out.insert(out.end(), {{x0, y0, u0, v0}, {x1, y0, u1, v0}, {x0, y1, u0, v1},
                           {x1, y0, u1, v0}, {x1, y1, u1, v1}, {x0, y1, u0, v1}});
}

qreal alignOffset(int align, int centerFlag, int endFlag, qreal avail, qreal content) {
    if ((align & centerFlag) != 0) return std::round((avail - content) * 0.5);
    if ((align & endFlag) != 0) return std::round(avail - content);
    return 0.0;
}

uint64_t faceHashForRun(const QRawFont& rawFont, const QFontEngine::FaceId& fid) {
    if (!fid.filename.isEmpty()) {
        return fnv1a64(fid.filename.constData(), static_cast<size_t>(fid.filename.size()));
    }
    const QByteArray fb = (rawFont.familyName() + QLatin1Char('|') + rawFont.styleName()).toUtf8();
    return fnv1a64(fb.constData(), static_cast<size_t>(fb.size()));
}

struct LayoutEnv {
    qreal dpr = 1.0;
    int rasterPx = 14;
    qreal scaleFactor = 1.0;
    uint16_t wghtQ = 465;
    QFont physFont;
    QFontMetricsF fm;
    qreal invDpr = 1.0;
    qreal availRasterW = 0.0;
    qreal availRasterH = 0.0;
    int lineLimit = 1;

    explicit LayoutEnv(const CrispTextLayoutParams& params)
        : dpr(std::max<qreal>(1.0, params.dpr)),
          physFont(buildCrispPhysicalFont(params, rasterPx, scaleFactor, wghtQ)),
          fm(physFont),
          invDpr(scaleFactor / dpr),
          availRasterW(params.availWidth > 0.0 ? (params.availWidth * dpr / scaleFactor) : 0.0),
          availRasterH(params.availHeight > 0.0 ? (params.availHeight * dpr / scaleFactor) : 0.0),
          lineLimit(params.maxLines > 0 ? params.maxLines : (params.wrap ? 100000 : 1)) {}
};

struct LaidOutLine {
    qreal naturalWidth = 0.0;
    qreal ascent = 0.0;
    qreal height = 0.0;
    qreal yOffset = 0.0;
    QList<QGlyphRun> runs;
};

struct ParagraphLayoutResult {
    std::vector<LaidOutLine> lines;
    qreal totalH = 0.0;
    int lineCount = 0;
    bool truncated = false;
};

void pushLaidOutLine(const QTextLine& d, std::vector<LaidOutLine>& lines, qreal& yCursor) {
    lines.push_back({d.naturalTextWidth(), d.ascent(), d.height(), yCursor, d.glyphRuns()});
    yCursor += d.height();
}

void appendSingleLine(const QString& text, const LayoutEnv& env, const QTextOption& opt,
                      std::vector<LaidOutLine>& lines, qreal& yCursor) {
    QTextLayout tl(text, env.physFont);
    tl.setTextOption(opt);
    tl.beginLayout();
    if (QTextLine line = tl.createLine(); line.isValid()) line.setPosition(QPointF(0.0, 0.0));
    tl.endLayout();
    if (tl.lineCount() > 0) {
        pushLaidOutLine(tl.lineAt(0), lines, yCursor);
    } else {
        yCursor += env.fm.height();
    }
}

ParagraphLayoutResult layoutParagraphs(const CrispTextLayoutParams& params, const LayoutEnv& env,
                                       const QStringList& paragraphs, bool collectRuns) {
    ParagraphLayoutResult res;
    if (!collectRuns && !(params.wrap && env.availRasterW > 1.0)) {
        res.lineCount = std::min(static_cast<int>(paragraphs.size()), env.lineLimit);
        res.totalH = env.fm.height() * std::max(1, res.lineCount);
        return res;
    }

    QTextOption opt;
    opt.setWrapMode(params.wrap ? QTextOption::WrapAtWordBoundaryOrAnywhere : QTextOption::NoWrap);
    if (collectRuns) res.lines.reserve(static_cast<size_t>(std::min(env.lineLimit, 16)));

    for (int pIdx = 0; pIdx < paragraphs.size(); ++pIdx) {
        if (res.lineCount >= env.lineLimit) {
            res.truncated = true;
            break;
        }
        const QString& para = paragraphs[pIdx];
        if (!params.wrap) {
            QString drawStr = para;
            if (params.elideRight && env.availRasterW > 1.0 &&
                env.fm.horizontalAdvance(drawStr) > env.availRasterW + 1.0) {
                drawStr = env.fm.elidedText(drawStr, Qt::ElideRight, env.availRasterW);
                res.truncated = true;
            }
            appendSingleLine(drawStr, env, opt, res.lines, res.totalH);
            res.lineCount = static_cast<int>(res.lines.size());
            continue;
        }

        QTextLayout tl(para, env.physFont);
        tl.setTextOption(opt);
        tl.beginLayout();
        bool elideLastLine = false;
        int elideStart = 0;
        int plannedLines = 0;
        while (res.lineCount + plannedLines < env.lineLimit) {
            QTextLine line = tl.createLine();
            if (!line.isValid()) break;
            if (env.availRasterW > 1.0) line.setLineWidth(env.availRasterW);
            const bool isLast = (res.lineCount + plannedLines + 1 >= env.lineLimit);
            const bool hasMore = (line.textStart() + line.textLength() < para.size()) ||
                                 (pIdx + 1 < paragraphs.size());
            if (collectRuns && isLast && hasMore) {
                res.truncated = true;
                if (params.elideRight && env.availRasterW > 1.0) {
                    elideLastLine = true;
                    elideStart = line.textStart();
                    break;
                }
            }
            if (collectRuns) line.setPosition(QPointF(0.0, 0.0));
            ++plannedLines;
            if (!collectRuns) res.totalH += line.height();
            if (isLast) break;
        }
        tl.endLayout();

        if (!collectRuns) {
            res.lineCount += plannedLines;
            continue;
        }
        for (int li = 0, n = std::min(plannedLines, tl.lineCount()); li < n; ++li) {
            pushLaidOutLine(tl.lineAt(li), res.lines, res.totalH);
        }
        if (elideLastLine) {
            appendSingleLine(env.fm.elidedText(para.mid(elideStart), Qt::ElideRight, env.availRasterW),
                             env, QTextOption(), res.lines, res.totalH);
        }
        res.lineCount = static_cast<int>(res.lines.size());
    }
    return res;
}

bool lookupOrRasterizeGlyph(CrispGlyphAtlas& atlas, QFontEngine* fe, const CrispGlyphKey& key,
                            CrispCachedGlyph& outGlyph, uint64_t& currentGen) {
    if (atlas.lookup(key, outGlyph)) return true;
    const QFixedPoint subPos(QFixed::fromReal(static_cast<qreal>(key.subpixelBinX) * 0.25),
                             QFixed(0));
    const glyph_metrics_t gm =
        fe->alphaMapBoundingBox(key.glyphId, subPos, QTransform(), QFontEngine::Format_A8);
    const QImage mask = fe->alphaMapForGlyph(key.glyphId, subPos);
    if (mask.isNull() || mask.width() == 0 || mask.height() == 0) {
        atlas.insertEmpty(key);
        return false;
    }
    outGlyph = atlas.insertBitmap(key, mask, gm.x.floor().toInt(), gm.y.floor().toInt(), currentGen);
    return true;
}

}  // namespace

uint16_t quantizeCrispWeightForDpr(int baseWeight, qreal dpr) noexcept {
    const int clamped = std::clamp(baseWeight + ((dpr <= 1.05) ? 20 : 0), 100, 900);
    return static_cast<uint16_t>(((clamped + 2) / 5) * 5);
}

float crispStemBoostForDpr(qreal dpr) noexcept {
    return (dpr <= 1.05) ? 0.24f : (dpr < 1.95 ? 0.18f : 0.10f);
}

QFont buildCrispPhysicalFont(const CrispTextLayoutParams& params, int& outRasterPx,
                             qreal& outScaleFactor, uint16_t& outWghtQ) {
    const qreal safeDpr = std::max<qreal>(1.0, params.dpr);
    const qreal targetPhysPx =
        std::max<qreal>(kMinRasterPx, std::max<qreal>(6.0, std::round(params.fontSize)) * safeDpr);
    outRasterPx = std::clamp(static_cast<int>(std::round(targetPhysPx)), kMinRasterPx, kMaxRasterPx);
    outScaleFactor = targetPhysPx / static_cast<qreal>(outRasterPx);
    outWghtQ = quantizeCrispWeightForDpr(params.fontWeight, safeDpr);

    QFont f = QGuiApplication::font();
    QStringList families;
    if (const QString p = !params.fontFamily.isEmpty() ? params.fontFamily : f.family(); !p.isEmpty()) {
        families.append(p);
    }
    for (const QString& fb : f.families()) {
        if (!families.contains(fb)) families.append(fb);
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
    const LayoutEnv env(params);
    if (params.text.isEmpty()) {
        res.implicitHeight = res.contentHeight = std::ceil(env.fm.height() * env.invDpr);
        return res;
    }

    const QStringList paragraphs = params.text.split(QLatin1Char('\n'));
    qreal naturalMaxW = 0.0;
    for (const QString& para : paragraphs) {
        naturalMaxW = std::max(naturalMaxW, env.fm.horizontalAdvance(para));
    }

    const ParagraphLayoutResult laid = layoutParagraphs(params, env, paragraphs, false);
    res.implicitWidth = std::ceil(naturalMaxW * env.invDpr);
    res.implicitHeight = std::ceil(std::max(env.fm.height(), laid.totalH) * env.invDpr);
    res.contentWidth = naturalMaxW * env.invDpr;
    res.contentHeight = laid.totalH * env.invDpr;
    res.lineCount = laid.lineCount;
    return res;
}

CrispTextBuildResult buildCrispTextGeometry(const CrispTextLayoutParams& params) {
    CrispTextBuildResult out;
    const LayoutEnv env(params);
    out.rasterClamped = (env.scaleFactor > 1.001);

    auto& atlas = CrispGlyphAtlas::instance();
    if (params.text.isEmpty()) {
        out.contentHeight = std::ceil(env.fm.height() * env.invDpr);
        out.atlasGeneration = atlas.generation();
        return out;
    }

    const ParagraphLayoutResult laid =
        layoutParagraphs(params, env, params.text.split(QLatin1Char('\n')), true);
    out.truncated = laid.truncated;

    qreal maxLineW = 0.0;
    for (const LaidOutLine& bl : laid.lines) maxLineW = std::max(maxLineW, bl.naturalWidth);
    out.contentWidth = maxLineW * env.invDpr;
    out.contentHeight = laid.totalH * env.invDpr;
    out.lineCount = static_cast<int>(laid.lines.size());
    if (laid.lines.empty()) {
        out.atlasGeneration = atlas.generation();
        return out;
    }

    const qreal effectiveAvailW = (env.availRasterW > 1.0) ? env.availRasterW : maxLineW;
    const qreal effectiveAvailH = (env.availRasterH > 1.0) ? env.availRasterH : laid.totalH;
    const qreal vOffset =
        alignOffset(params.vAlign, Qt::AlignVCenter, Qt::AlignBottom, effectiveAvailH, laid.totalH);
    const bool allowSubpixelX = (env.rasterPx <= 42 && env.dpr > 1.05 && !out.rasterClamped);
    const uint8_t italicFlag = params.italic ? 1u : 0u;
    const float fInvDpr = static_cast<float>(env.invDpr);

    for (int pass = 0; pass < 2; ++pass) {
        out.vertices.clear();
        uint64_t startGen = atlas.generation();
        uint64_t currentGen = startGen;
        bool abortPassOnReset = false;

        for (const LaidOutLine& bl : laid.lines) {
            if (abortPassOnReset) break;
            const qreal hOffset = alignOffset(params.hAlign, Qt::AlignHCenter, Qt::AlignRight,
                                              effectiveAvailW, bl.naturalWidth);
            const int baselineY = static_cast<int>(std::round(vOffset + bl.yOffset + bl.ascent));

            for (const QGlyphRun& run : bl.runs) {
                if (abortPassOnReset) break;
                const QRawFont rawFont = run.rawFont();
                const QRawFontPrivate* rfPriv = QRawFontPrivate::get(rawFont);
                QFontEngine* fe = rfPriv ? rfPriv->fontEngine : nullptr;
                if (!fe) continue;

                const QFontEngine::FaceId fid = fe->faceId();
                const uint64_t faceHash = faceHashForRun(rawFont, fid);
                const QList<quint32> glyphs = run.glyphIndexes();
                const QList<QPointF> positions = run.positions();
                const QList<QPointF> advances = rawFont.advancesForGlyphIndexes(glyphs);
                const int n =
                    std::min(static_cast<int>(glyphs.size()), static_cast<int>(positions.size()));

                for (int i = 0; i < n; ++i) {
                    const qreal gx = hOffset + positions[i].x();
                    const qreal gy = static_cast<qreal>(baselineY) + (positions[i].y() - bl.ascent);
                    int snapX = static_cast<int>(std::round(gx));
                    uint8_t binX = 0;
                    if (allowSubpixelX && i < advances.size() &&
                        advances[i].x() < static_cast<qreal>(env.rasterPx) * 0.85) {
                        const int quarter = static_cast<int>(std::round(gx * 4.0));
                        snapX = (quarter >= 0) ? (quarter / 4) : ((quarter - 3) / 4);
                        binX = static_cast<uint8_t>(quarter - snapX * 4);
                    }

                    const CrispGlyphKey key{faceHash, fid.index, glyphs[i],
                                            static_cast<uint16_t>(env.rasterPx), env.wghtQ, binX,
                                            italicFlag};
                    CrispCachedGlyph cached;
                    if (!lookupOrRasterizeGlyph(atlas, fe, key, cached, currentGen)) continue;
                    if (currentGen != startGen) {
                        out.vertices.clear();
                        if (pass == 0) {
                            abortPassOnReset = true;
                            break;
                        }
                        startGen = currentGen;
                    }
                    if (cached.empty || cached.width == 0 || cached.height == 0) continue;

                    const float x0 = static_cast<float>(snapX + cached.bearingX) * fInvDpr;
                    const float y0 =
                        static_cast<float>(static_cast<int>(std::round(gy)) + cached.bearingY) *
                        fInvDpr;
                    pushQuad(out.vertices, x0, y0, x0 + static_cast<float>(cached.width) * fInvDpr,
                             y0 + static_cast<float>(cached.height) * fInvDpr, cached.u0, cached.v0,
                             cached.u1, cached.v1);
                }
            }

            if (params.underline && bl.naturalWidth > 0.5) {
                const QPointF wUv = atlas.solidWhiteUv();
                const float thick =
                    std::max(1.0f, static_cast<float>(std::round(env.fm.lineWidth())));
                const float uy0 =
                    static_cast<float>(
                        baselineY + std::max(1, static_cast<int>(std::round(env.fm.underlinePos())))) *
                    fInvDpr;
                const float wu = static_cast<float>(wUv.x()), wv = static_cast<float>(wUv.y());
                pushQuad(out.vertices, static_cast<float>(std::round(hOffset)) * fInvDpr, uy0,
                         static_cast<float>(std::round(hOffset + bl.naturalWidth)) * fInvDpr,
                         uy0 + thick * fInvDpr, wu, wv, wu, wv);
            }
        }

        out.atlasGeneration = currentGen;
        if (currentGen == startGen) break;
    }

    return out;
}

}  // namespace miaopic
