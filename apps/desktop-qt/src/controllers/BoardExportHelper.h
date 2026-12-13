#pragma once

#include <QImage>
#include <QPointF>
#include <QRectF>
#include <QString>

#include <vector>

#include "models/BoardNodesModel.h"

namespace miaopic {

/// 离屏拼图导出单个节点不可变快照（供后台线程纯 C++ 渲染，零跨线程共享状态）。
struct CollageNodeSnap {
    QString nodeType;
    double wx = 0.0;
    double wy = 0.0;
    double width = 200.0;
    double height = 200.0;
    double rotation = 0.0;
    QString absPath;
    QString fileHash;
    bool flipH = false;
    bool flipV = false;
    bool grayscale = false;
    bool hasCrop = false;
    double cropX = 0.0;
    double cropY = 0.0;
    double cropW = 1.0;
    double cropH = 1.0;
    QString title;
    QString text;
    double fontSize = 14.0;
    int fontWeight = 400;
    bool italic = false;
    bool underline = false;
    QString textColor;
    QString bgColor;
    double bgOpacity = 1.0;
    double bgRadius = 8.0;
    QString textAlign;
    QString borderColor;
};

struct CollageExportResult {
    bool saved = false;
    int width = 0;
    int height = 0;
};

/// 将节点级非破坏性效果（裁剪 / 镜像 / 灰度 / 旋转）应用到源图像并统一转出 sRGB ARGB32。
[[nodiscard]] QImage applyNodeImageEffects(const QImage& src, bool hasCrop, double cx, double cy,
                                           double cw, double ch, bool flipH, bool flipV,
                                           bool grayscale, double rotationDeg, bool bakeRotation);

/// 从内存节点与世界坐标构造离屏导出快照。
[[nodiscard]] CollageNodeSnap makeCollageNodeSnap(const BoardNodeItemData& n,
                                                  const QPointF& worldPos);

/// 计算包含旋转后外接矩形的紧凑世界坐标包围盒。
[[nodiscard]] QRectF computeCollageWorldBounds(const std::vector<CollageNodeSnap>& snaps);

/// 纯 C++ 后台离屏渲染多节点高清拼图并写入 PNG 文件。
[[nodiscard]] CollageExportResult renderAndSaveCollagePng(
    const std::vector<CollageNodeSnap>& snaps, double reqScale, const QString& localPath,
    const QString& cacheRoot, const QString& baseFontFamily);

}  // namespace miaopic
