#pragma once

#include <QFont>
#include <QString>

#include <cstdint>
#include <vector>

namespace miaopic {

struct CrispGlyphVertex {
    float x = 0.0f;
    float y = 0.0f;
    float u = 0.0f;
    float v = 0.0f;
};

struct CrispTextLayoutParams {
    QString text;
    QString fontFamily;
    qreal fontSize = 14.0;
    int fontWeight = 465;
    bool italic = false;
    bool underline = false;
    bool wrap = false;
    bool elideRight = false;
    int maxLines = 0;
    int hAlign = Qt::AlignLeft;
    int vAlign = Qt::AlignVCenter;
    qreal availWidth = 0.0;
    qreal availHeight = 0.0;
    qreal dpr = 1.0;
};

struct CrispTextMetricsResult {
    qreal implicitWidth = 0.0;
    qreal implicitHeight = 0.0;
    qreal contentWidth = 0.0;
    qreal contentHeight = 0.0;
    int lineCount = 0;
    bool truncated = false;
};

struct CrispTextBuildResult {
    qreal contentWidth = 0.0;
    qreal contentHeight = 0.0;
    int lineCount = 0;
    bool truncated = false;
    bool rasterClamped = false;
    uint64_t atlasGeneration = 0;
    std::vector<CrispGlyphVertex> vertices;
};

[[nodiscard]] uint16_t quantizeCrispWeightForDpr(int baseWeight, qreal dpr) noexcept;
[[nodiscard]] float crispStemBoostForDpr(qreal dpr) noexcept;
[[nodiscard]] QFont buildCrispPhysicalFont(const CrispTextLayoutParams& params, int& outRasterPx,
                                           qreal& outScaleFactor, uint16_t& outWghtQ);
[[nodiscard]] CrispTextMetricsResult measureCrispTextMetrics(const CrispTextLayoutParams& params);
[[nodiscard]] CrispTextBuildResult buildCrispTextGeometry(const CrispTextLayoutParams& params);

}  // namespace miaopic
