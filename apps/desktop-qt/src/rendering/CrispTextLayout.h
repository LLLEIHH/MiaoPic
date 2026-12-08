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

/// 根据 DPR 推导光学笔画补偿与 wght 量化值（100% 低分屏补偿细笔画，高分屏保持纯 macOS 比例）。
[[nodiscard]] uint16_t quantizeCrispWeightForDpr(int baseWeight, qreal dpr) noexcept;
[[nodiscard]] float crispStemBoostForDpr(qreal dpr) noexcept;

/// 构造按物理像素 1:1 光栅化的无 Hinting 灰度字体。
[[nodiscard]] QFont buildCrispPhysicalFont(const CrispTextLayoutParams& params, int& outRasterPx,
                                           qreal& outScaleFactor, uint16_t& outWghtQ);

/// 轻量计算隐式宽高（不光栅化字形，可供离屏/隐藏 QML 项同步提供布局尺寸）。
[[nodiscard]] CrispTextMetricsResult measureCrispTextMetrics(const CrispTextLayoutParams& params);

/// 在 GUI 线程执行完整排版、按需光栅化进入全局 R8 图集并生成物理像素对齐的顶点网格。
[[nodiscard]] CrispTextBuildResult buildCrispTextGeometry(const CrispTextLayoutParams& params);

}  // namespace miaopic
