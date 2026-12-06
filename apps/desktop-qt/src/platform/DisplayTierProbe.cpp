#include "platform/DisplayTierProbe.h"

#include <QGuiApplication>
#include <QScreen>

#include <algorithm>
#include <cmath>

namespace miaopic {

DisplayTierProfile computeDisplayTierProfile(int maxPhysicalWidth, double maxDpr) {
    const int safePhysW = std::max(800, maxPhysicalWidth);
    const double safeDpr = std::clamp(maxDpr, 1.0, 4.0);

    DisplayTierProfile p;
    p.maxPhysicalWidth = safePhysW;
    p.maxDpr = safeDpr;

    const int scalePct = static_cast<int>(std::lround(safeDpr * 100.0));
    if (safePhysW < 2400) {
        p.tierName = QStringLiteral("S");
        p.tierCode = 0;
        p.speedBucket = 384;
        p.qualityBucket = 512;
        p.summary = QStringLiteral("S 档 (FHD · %1px @ %2%)").arg(safePhysW).arg(scalePct);
    } else if (safePhysW < 3400) {
        p.tierName = QStringLiteral("M");
        p.tierCode = 1;
        p.speedBucket = 512;
        p.qualityBucket = 768;
        p.summary = QStringLiteral("M 档 (2K QHD · %1px @ %2%)").arg(safePhysW).arg(scalePct);
    } else if (safePhysW < 4800) {
        p.tierName = QStringLiteral("L");
        p.tierCode = 2;
        p.speedBucket = 512;
        p.qualityBucket = (safeDpr >= 1.75) ? 1024 : 768;
        p.summary = QStringLiteral("L 档 (4K HiDPI · %1px @ %2%)").arg(safePhysW).arg(scalePct);
    } else {
        p.tierName = QStringLiteral("XL");
        p.tierCode = 3;
        p.speedBucket = 768;
        p.qualityBucket = 1024;
        p.summary = QStringLiteral("XL 档 (5K/6K · %1px @ %2%)").arg(safePhysW).arg(scalePct);
    }
    return p;
}

DisplayTierProfile probeCurrentDisplayTier() {
    int maxPhysW = 0;
    double bestDpr = 1.0;

    const QList<QScreen*> screens = QGuiApplication::screens();
    for (const QScreen* scr : screens) {
        if (scr == nullptr) {
            continue;
        }
        const double dpr = std::max(1.0, static_cast<double>(scr->devicePixelRatio()));
        // 取逻辑长边（兼容竖屏 4K 2160×3840，避免被误判为 FHD S 档）
        const int logicalLongEdge = std::max(scr->size().width(), scr->size().height());
        const int physW =
            static_cast<int>(std::lround(static_cast<double>(logicalLongEdge) * dpr));
        if (physW > maxPhysW || (physW == maxPhysW && dpr > bestDpr)) {
            maxPhysW = physW;
            bestDpr = dpr;
        }
    }

    if (maxPhysW <= 0) {
        // 无头/offscreen 测试环境默认按 4K @ 150% L 档回退
        return computeDisplayTierProfile(3840, 1.5);
    }
    return computeDisplayTierProfile(maxPhysW, bestDpr);
}

int quantizeStandardBucket(int px) noexcept {
    if (px <= 384) {
        return 384;
    }
    if (px <= 512) {
        return 512;
    }
    if (px <= 768) {
        return 768;
    }
    return 1024;
}

int recommendedBucketForMode(const DisplayTierProfile& profile,
                             const QString& thumbMode) noexcept {
    return (thumbMode == QStringLiteral("speed")) ? profile.speedBucket : profile.qualityBucket;
}

}  // namespace miaopic
