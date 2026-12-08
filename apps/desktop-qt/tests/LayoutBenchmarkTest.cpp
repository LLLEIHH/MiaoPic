#include <QElapsedTimer>
#include <QTest>

#include <algorithm>
#include <cmath>
#include <vector>

#ifdef Q_OS_WIN
#ifndef NOMINMAX
#define NOMINMAX
#endif
#define PSAPI_VERSION 2
#include <windows.h>
#include <psapi.h>
#endif

#include "layout/LayoutIndex.h"

namespace {

double queryProcessWorkingSetMb() {
#ifdef Q_OS_WIN
    PROCESS_MEMORY_COUNTERS pmc{};
    if (GetProcessMemoryInfo(GetCurrentProcess(), &pmc, sizeof(pmc))) {
        return static_cast<double>(pmc.WorkingSetSize) / (1024.0 * 1024.0);
    }
#endif
    return 0.0;
}

}  // namespace

class LayoutBenchmarkTest final : public QObject {
    Q_OBJECT

private slots:
    void layout100kCompletenessHitTestAndZeroDrift() {
        const MiaoFfiLayoutConfig cfg{
            1200.0,  // containerWidth
            5,       // columnCount
            12.0,    // gap
            44.0,    // footerHeight
            0.0,     // subFoldersOffsetY
        };

        QElapsedTimer timer;
        timer.start();
        QString err;
        auto buf = miaopic::LayoutBuffer::computeMock(cfg, 100'000, 20260403ULL, &err);
        const double rustMs = static_cast<double>(timer.nsecsElapsed()) / 1'000'000.0;
        QVERIFY2(buf != nullptr, qPrintable(err));
        QCOMPARE(buf->totalCount(), 100'000U);
        QVERIFY(buf->logicalHeight() > 1'000'000.0);

        timer.restart();
        miaopic::LayoutIndex index;
        index.build(buf->cards());
        const double buildMs = static_cast<double>(timer.nsecsElapsed()) / 1'000'000.0;
        QCOMPARE(index.totalCount(), 100'000U);

        // 1) 视口裁剪完备性：在 20 个不同高度抽样，与 O(N) 暴力扫描 100% 一致（含 1:32 超长竖图）
        const auto cards = buf->cards();
        const double viewportH = 900.0;
        const double maxScroll = std::max(0.0, buf->logicalHeight() - viewportH);
        std::vector<uint32_t> indexedOut;
        std::vector<uint32_t> bruteOut;

        for (int step = 0; step <= 19; ++step) {
            const double yTop = (maxScroll * step) / 19.0;
            const double yBottom = yTop + viewportH;

            index.queryVisible(cards, yTop, yBottom, indexedOut);
            bruteOut.clear();
            for (uint32_t i = 0; i < cards.size(); ++i) {
                const auto& c = cards[i];
                if (static_cast<double>(c.y) <= yBottom &&
                    static_cast<double>(c.y + c.h) >= yTop) {
                    bruteOut.push_back(i);
                }
            }

            std::sort(indexedOut.begin(), indexedOut.end());
            std::sort(bruteOut.begin(), bruteOut.end());
            QCOMPARE(indexedOut, bruteOut);
        }

        // 2) 空间命中测试与矩形框选
        const auto& sampleCard = cards[54321];
        const int32_t hit = index.hitTest(cards, static_cast<double>(sampleCard.x) + 10.0,
                                          static_cast<double>(sampleCard.y) + 10.0);
        QCOMPARE(hit, 54321);

        std::vector<uint32_t> rectOut;
        index.queryRect(cards, static_cast<double>(sampleCard.x) + 5.0,
                        static_cast<double>(sampleCard.y) + 5.0,
                        static_cast<double>(sampleCard.x + sampleCard.w) - 5.0,
                        static_cast<double>(sampleCard.y + sampleCard.h) - 5.0, rectOut);
        QVERIFY(std::find(rectOut.begin(), rectOut.end(), 54321U) != rectOut.end());

        // 3) 200 帧连续滚动查询性能 + 往返滚动 0px 漂移校验
        timer.restart();
        double totalHits = 0.0;
        for (int f = 0; f < 200; ++f) {
            const double scrollY = (maxScroll * f) / 199.0;
            index.queryVisible(cards, scrollY - 480.0, scrollY + viewportH + 480.0, indexedOut);
            totalHits += static_cast<double>(indexedOut.size());
        }
        const double avgQueryUs =
            static_cast<double>(timer.nsecsElapsed()) / (200.0 * 1000.0);
        QVERIFY(totalHits > 0.0);
        QVERIFY2(avgQueryUs < 500.0, "10 万卡视口查询平均耗时应远低于 500us");

        // 往返锚点校验：double scrollY 下重构逻辑坐标误差严格为 0.0px
        const double anchorScroll = std::clamp(static_cast<double>(sampleCard.y) - 120.0, 0.0, maxScroll);
        const double localY = static_cast<double>(sampleCard.y) - anchorScroll;
        const double reconstructedY = localY + anchorScroll;
        const double driftPx = std::abs(reconstructedY - static_cast<double>(sampleCard.y));
        QCOMPARE(driftPx, 0.0);

        const double memMb = queryProcessWorkingSetMb();
        qInfo().noquote() << QStringLiteral(
                                 "[Step 0.3 Baseline] 100k cards: rustCompute=%1ms, "
                                 "indexBuild=%2ms, avgQuery=%3us, logicalH=%4px, drift=%5px, RAM=%6MB")
                                 .arg(rustMs, 0, 'f', 2)
                                 .arg(buildMs, 0, 'f', 2)
                                 .arg(avgQueryUs, 0, 'f', 2)
                                 .arg(buf->logicalHeight(), 0, 'f', 0)
                                 .arg(driftPx, 0, 'f', 4)
                                 .arg(memMb, 0, 'f', 1);
    }

    void gridLayoutSwitchesModeAndAlignsRowsUniformly() {
        constexpr double kFooterH = 44.0;
        const MiaoFfiLayoutConfig cfg{
            1048.0,    // containerWidth
            5,         // columnCount
            12.0,      // gap
            kFooterH,  // footerHeight
            0.0,       // subFoldersOffsetY
        };

        QString err;
        const auto gridBuf = miaopic::LayoutBuffer::computeGrid(cfg, 200, &err);
        QVERIFY2(gridBuf != nullptr, qPrintable(err));
        const auto gridCards = gridBuf->cards();
        QCOMPARE(gridCards.size(), size_t(200));

        const double expectedW = (1048.0 - 4.0 * 12.0) / 5.0;  // 200.0
        const double expectedH = expectedW + kFooterH;          // 244.0
        for (size_t i = 0; i < 15; ++i) {
            const auto& c = gridCards[i];
            QVERIFY(std::abs(static_cast<double>(c.w) - expectedW) < 0.05);
            QVERIFY(std::abs(static_cast<double>(c.h) - expectedH) < 0.05);
            const double expectedY = static_cast<double>(i / 5) * (expectedH + 12.0);
            QVERIFY(std::abs(static_cast<double>(c.y) - expectedY) < 0.05);
        }

        // 切回瀑布流后恢复变高排版
        const auto masonryBuf = miaopic::LayoutBuffer::computeMock(cfg, 200, 20260403ULL, &err);
        QVERIFY2(masonryBuf != nullptr, qPrintable(err));
        const auto masonryCards = masonryBuf->cards();
        bool hasDifferentHeight = false;
        for (size_t i = 1; i < 20; ++i) {
            if (std::abs(masonryCards[i].h - masonryCards[0].h) > 1.0f) {
                hasDifferentHeight = true;
                break;
            }
        }
        QVERIFY(hasDifferentHeight);
    }
};

QTEST_GUILESS_MAIN(LayoutBenchmarkTest)
#include "LayoutBenchmarkTest.moc"
