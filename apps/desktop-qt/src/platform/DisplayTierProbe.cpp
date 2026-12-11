#include "platform/DisplayTierProbe.h"

#include <QGuiApplication>
#include <QScreen>

#include <algorithm>
#include <cmath>

namespace miaopic {

DisplayTierProfile computeDisplayTierProfile(int maxPhysicalWidth, double maxDpr) {
    const int safePhysW = std::max(800, maxPhysicalWidth);
    const double safeDpr = std::clamp(maxDpr, 1.0, 4.0);
    const int scalePct = static_cast<int>(std::lround(safeDpr * 100.0));

    struct TierSpec {
        int maxExclusiveW;
        const char* name;
        uint8_t code;
        int speed;
        int quality;
        const char* label;
    };
    static constexpr TierSpec kTiers[] = {
        {2400, "S", 0, 384, 512, "S 档 (FHD · %1px @ %2%)"},
        {3400, "M", 1, 512, 768, "M 档 (2K QHD · %1px @ %2%)"},
        {4800, "L", 2, 512, 768, "L 档 (4K HiDPI · %1px @ %2%)"},
        {0, "XL", 3, 768, 1024, "XL 档 (5K/6K · %1px @ %2%)"},
    };

    const TierSpec* chosen = &kTiers[3];
    for (const TierSpec& t : kTiers) {
        if (t.maxExclusiveW == 0 || safePhysW < t.maxExclusiveW) {
            chosen = &t;
            break;
        }
    }
    const int quality = (chosen->code == 2 && safeDpr >= 1.75) ? 1024 : chosen->quality;
    return DisplayTierProfile{
        QString::fromLatin1(chosen->name),
        chosen->code,
        safePhysW,
        safeDpr,
        chosen->speed,
        quality,
        QString::fromUtf8(chosen->label).arg(safePhysW).arg(scalePct),
    };
}

DisplayTierProfile probeCurrentDisplayTier() {
    int maxPhysW = 0;
    double bestDpr = 1.0;

    for (const QScreen* scr : QGuiApplication::screens()) {
        if (scr == nullptr) continue;
        const double dpr = std::max(1.0, static_cast<double>(scr->devicePixelRatio()));
        const int logicalLongEdge = std::max(scr->size().width(), scr->size().height());
        const int physW = static_cast<int>(std::lround(static_cast<double>(logicalLongEdge) * dpr));
        if (physW > maxPhysW || (physW == maxPhysW && dpr > bestDpr)) {
            maxPhysW = physW;
            bestDpr = dpr;
        }
    }
    return maxPhysW <= 0 ? computeDisplayTierProfile(3840, 1.5)
                         : computeDisplayTierProfile(maxPhysW, bestDpr);
}

int quantizeStandardBucket(int px) noexcept {
    for (const int b : {384, 512, 768}) {
        if (px <= b) return b;
    }
    return 1024;
}

int recommendedBucketForMode(const DisplayTierProfile& profile,
                             const QString& thumbMode) noexcept {
    return (thumbMode == QStringLiteral("speed")) ? profile.speedBucket : profile.qualityBucket;
}

}  // namespace miaopic
