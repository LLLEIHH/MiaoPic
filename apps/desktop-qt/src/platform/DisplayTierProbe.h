#pragma once

#include <QString>

#include <cstdint>

namespace miaopic {

/// 显示器物理分辨率探针结果（离散 4 档向上吸附，对齐缩略图方案 §2.1）。
struct DisplayTierProfile {
    QString tierName = QStringLiteral("L");  // S | M | L | XL
    uint8_t tierCode = 2;                    // 0=S, 1=M, 2=L, 3=XL
    int maxPhysicalWidth = 3840;
    double maxDpr = 1.5;
    int speedBucket = 512;
    int qualityBucket = 768;
    QString summary;
};

/// 根据所有屏幕的最大物理像素宽 `W_phys = W_logical * DPR` 与最大 DPR 计算标准显示档位。
[[nodiscard]] DisplayTierProfile computeDisplayTierProfile(int maxPhysicalWidth, double maxDpr);

/// 遍历 `QGuiApplication::screens()` 探测当前多屏环境的最高物理像素档位。
[[nodiscard]] DisplayTierProfile probeCurrentDisplayTier();

/// 将任意目标像素边长向上吸附至 4 个标准磁盘像素桶 `{384, 512, 768, 1024}`。
[[nodiscard]] int quantizeStandardBucket(int px) noexcept;

/// 获取当前显示档位与渲染模式（`speed` / `quality`）对应的推荐基准像素桶。
[[nodiscard]] int recommendedBucketForMode(const DisplayTierProfile& profile,
                                           const QString& thumbMode) noexcept;

}  // namespace miaopic
