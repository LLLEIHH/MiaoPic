#include <QGuiApplication>
#include <QMouseEvent>
#include <QQmlComponent>
#include <QQmlEngine>
#include <QQuickItem>
#include <QQuickWindow>
#include <QSignalSpy>
#include <QTemporaryDir>
#include <QTest>

#include <memory>

#ifdef Q_OS_WIN
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#endif

#include "controllers/AppShellController.h"
#include "platform/DisplayTierProbe.h"
#include "platform/FontLoader.h"
#include "platform/HdrDisplayMonitor.h"
#include "rendering/CrispGlyphAtlas.h"
#include "rendering/CrispTextLayout.h"

class AppShellTest final : public QObject {
    Q_OBJECT

private slots:
    void sidebarWidthClampingAndPersistenceRoundTrip() {
        QTemporaryDir cfgDir;
        QVERIFY(cfgDir.isValid());

        {
            miaopic::AppShellController ctrl(nullptr);
            ctrl.initialize(cfgDir.path());
            QCOMPARE(ctrl.sidebarWidth(), miaopic::AppShellController::kDefaultSidebarWidth);
            QVERIFY(!ctrl.sidebarCollapsed());
            QVERIFY(ctrl.dockPinned());
            QCOMPARE(ctrl.themeMode(), QStringLiteral("light"));
            QVERIFY(!ctrl.isDarkTheme());
            QVERIFY(!ctrl.inspectorPinned());
            QVERIFY(ctrl.showCardMeta());

            // 越界夹紧校验
            ctrl.setSidebarWidth(90.0);
            QCOMPARE(ctrl.sidebarWidth(), miaopic::AppShellController::kMinSidebarWidth);
            ctrl.setSidebarWidth(480.0);
            QCOMPARE(ctrl.sidebarWidth(), miaopic::AppShellController::kMaxSidebarWidth);

            ctrl.setSidebarWidth(200.0);
            ctrl.setSidebarCollapsed(true);
            ctrl.setDockPinned(false);
            ctrl.toggleTheme();
            QCOMPARE(ctrl.themeMode(), QStringLiteral("dark"));
            QVERIFY(ctrl.isDarkTheme());
            ctrl.setInspectorPinned(true);
            ctrl.setShowCardMeta(false);
            ctrl.setActiveViewMode(QStringLiteral("grid"));
            ctrl.setGalleryColumns(1);
            QCOMPARE(ctrl.galleryColumns(), miaopic::AppShellController::kMinGalleryColumns);
            ctrl.setGalleryColumns(99);
            QCOMPARE(ctrl.galleryColumns(), miaopic::AppShellController::kMaxGalleryColumns);
            ctrl.setGalleryColumns(6);
            ctrl.saveState();
        }

        // 重启恢复校验
        {
            miaopic::AppShellController ctrl2(nullptr);
            ctrl2.initialize(cfgDir.path());
            QCOMPARE(ctrl2.sidebarWidth(), 200.0);
            QVERIFY(ctrl2.sidebarCollapsed());
            QVERIFY(!ctrl2.dockPinned());
            QCOMPARE(ctrl2.themeMode(), QStringLiteral("dark"));
            QVERIFY(ctrl2.isDarkTheme());
            QVERIFY(ctrl2.inspectorPinned());
            QVERIFY(!ctrl2.showCardMeta());
            QCOMPARE(ctrl2.activeViewMode(), QStringLiteral("grid"));
            QCOMPARE(ctrl2.galleryColumns(), 6);
        }
    }

    void defaultWindowSizeScalesFrom4K() {
        // 4K (3840×2160) @ 100% -> 2200×1600
        QCOMPARE(miaopic::AppShellController::computeDefaultWindowSize(
                     QSize(3840, 2160), 1.0, QRect(0, 0, 3840, 2112)),
                 QSize(2200, 1600));

        // 4K (3840×2160) @ 150% -> 逻辑 1467×1067（物理约 2200×1600）
        QCOMPARE(miaopic::AppShellController::computeDefaultWindowSize(
                     QSize(2560, 1440), 1.5, QRect(0, 0, 2560, 1392)),
                 QSize(1467, 1067));

        // 2.5K (2560×1440) @ 100% -> 等比缩放 2/3 -> 1467×1067
        QCOMPARE(miaopic::AppShellController::computeDefaultWindowSize(
                     QSize(2560, 1440), 1.0, QRect(0, 0, 2560, 1400)),
                 QSize(1467, 1067));

        // 1080p (1920×1080) @ 100% -> 等比缩放 1/2 -> 1100×800
        QCOMPARE(miaopic::AppShellController::computeDefaultWindowSize(
                     QSize(1920, 1080), 1.0, QRect(0, 0, 1920, 1040)),
                 QSize(1100, 800));

        // 1080p (1920×1080) @ 125% -> 宽度下限夹紧到 900，高度 640
        QCOMPARE(miaopic::AppShellController::computeDefaultWindowSize(
                     QSize(1536, 864), 1.25, QRect(0, 0, 1536, 824)),
                 QSize(900, 640));
    }

    void ratingToggleSemanticsAndInspectorToggle() {
        miaopic::AppShellController ctrl(nullptr);
        QCOMPARE(ctrl.activeRating(), 0);

        ctrl.toggleRating(4);
        QCOMPARE(ctrl.activeRating(), 4);
        // 再点同一颗星清零
        ctrl.toggleRating(4);
        QCOMPARE(ctrl.activeRating(), 0);
        // 切换不同星级
        ctrl.toggleRating(5);
        QCOMPARE(ctrl.activeRating(), 5);
        ctrl.toggleRating(2);
        QCOMPARE(ctrl.activeRating(), 2);

        QVERIFY(!ctrl.inspectorOpen());
        ctrl.toggleInspector();
        QVERIFY(ctrl.inspectorOpen());
        ctrl.toggleInspector();
        QVERIFY(!ctrl.inspectorOpen());
    }

    void windowMaximizeAndRestoreWorks() {
        QQuickWindow win;
        win.setWidth(960);
        win.setHeight(640);
        win.setMinimumWidth(860);
        win.setMinimumHeight(560);
        win.show();
        QVERIFY(QTest::qWaitForWindowExposed(&win, 3000));

        miaopic::AppShellController ctrl(nullptr);
        ctrl.attachWindow(&win);
        ctrl.setTitleBarHeight(40.0);
        ctrl.setMaximizeButtonRect(860.0, 0.0, 44.0, 39.0);

        QVERIFY(!ctrl.windowMaximized());
        const int normalW = win.width();

#ifdef Q_OS_WIN
        auto verifyClientMatchesQt = [&win](const char* stage) {
            if (QGuiApplication::platformName().compare(QStringLiteral("windows"), Qt::CaseInsensitive) != 0) {
                return;
            }
            QTest::qWait(80);
            const auto hwnd = reinterpret_cast<HWND>(win.winId());
            RECT cr{};
            GetClientRect(hwnd, &cr);
            const double dpr = win.devicePixelRatio();
            const int qtPxW = qRound(win.width() * dpr);
            const int qtPxH = qRound(win.height() * dpr);
            const int clientW = cr.right - cr.left;
            const int clientH = cr.bottom - cr.top;
            qInfo() << "[FramelessCheck]" << stage
                    << "dpr=" << dpr
                    << "qtPx=" << QSize(qtPxW, qtPxH)
                    << "clientPx=" << QSize(clientW, clientH);
            QVERIFY2(qAbs(qtPxW - clientW) <= 2 && qAbs(qtPxH - clientH) <= 2,
                     qPrintable(QStringLiteral("%1: qtPx(%2x%3) != clientPx(%4x%5)")
                                    .arg(QString::fromLatin1(stage))
                                    .arg(qtPxW).arg(qtPxH).arg(clientW).arg(clientH)));
        };
        verifyClientMatchesQt("normal");
#endif

        ctrl.toggleMaximizeWindow();
        QTRY_VERIFY_WITH_TIMEOUT(ctrl.windowMaximized(), 2000);
#ifdef Q_OS_WIN
        verifyClientMatchesQt("maximized");
#endif

#ifdef Q_OS_WIN
        if (QGuiApplication::platformName().compare(QStringLiteral("windows"), Qt::CaseInsensitive) == 0) {
            const auto hwnd = reinterpret_cast<HWND>(win.winId());
            QVERIFY(IsZoomed(hwnd) != FALSE);
            QVERIFY(win.width() > normalW);

            // 模拟 Win32 HTMAXBUTTON 按下 + 抬起 → 还原窗口
            SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTMAXBUTTON, 0);
            SendMessageW(hwnd, WM_NCLBUTTONUP, HTMAXBUTTON, 0);
            QTRY_VERIFY_WITH_TIMEOUT(!ctrl.windowMaximized(), 2000);
            QVERIFY(IsZoomed(hwnd) == FALSE);

            // 模拟 Win32 标题栏双击（HTCAPTION）→ 再次最大化
            SendMessageW(hwnd, WM_NCLBUTTONDBLCLK, HTCAPTION, 0);
            QTRY_VERIFY_WITH_TIMEOUT(ctrl.windowMaximized(), 2000);
            QVERIFY(IsZoomed(hwnd) != FALSE);
        }
#else
        Q_UNUSED(normalW);
#endif

        ctrl.toggleMaximizeWindow();
        QTRY_VERIFY_WITH_TIMEOUT(!ctrl.windowMaximized(), 2000);
        ctrl.attachWindow(nullptr);
    }

    void clickOutsideTextInputBlursFocus() {
        QQmlEngine engine;
        QQmlComponent comp(&engine);
        comp.setData(
            "import QtQuick\n"
            "Window {\n"
            "  width: 600; height: 400; visible: true\n"
            "  Rectangle {\n"
            "    id: box; property bool omniBarFocusContainer: true\n"
            "    x: 100; y: 10; width: 200; height: 30\n"
            "    TextInput { id: inp; objectName: 'omniInput'; anchors.fill: parent }\n"
            "  }\n"
            "}\n",
            QUrl());
        QVERIFY2(!comp.isError(), qPrintable(comp.errorString()));
        std::unique_ptr<QObject> obj(comp.create());
        auto* win = qobject_cast<QQuickWindow*>(obj.get());
        QVERIFY(win != nullptr);
        QVERIFY(QTest::qWaitForWindowExposed(win, 3000));

        auto* input = win->findChild<QQuickItem*>(QStringLiteral("omniInput"));
        QVERIFY(input != nullptr);

        miaopic::AppShellController ctrl(nullptr);
        ctrl.attachWindow(win);
        QSignalSpy focusSpy(&ctrl, &miaopic::AppShellController::canvasFocusRequested);

        input->forceActiveFocus();
        QVERIFY(input->hasActiveFocus());

        // 点击 Omni-Bar 内部不应失焦
        QTest::mousePress(win, Qt::LeftButton, Qt::NoModifier, QPoint(150, 20));
        QTest::mouseRelease(win, Qt::LeftButton, Qt::NoModifier, QPoint(150, 20));
        QVERIFY(input->hasActiveFocus());
        QCOMPARE(focusSpy.count(), 0);

        // 点击 Omni-Bar 外部应立即退出编辑态并交还画布焦点
        QTest::mousePress(win, Qt::LeftButton, Qt::NoModifier, QPoint(300, 250));
        QTest::mouseRelease(win, Qt::LeftButton, Qt::NoModifier, QPoint(300, 250));
        QVERIFY(!input->hasActiveFocus());
        QCOMPARE(focusSpy.count(), 1);

        ctrl.attachWindow(nullptr);
    }

    void hdrDisplayMonitorTracksStateAndTogglesSimulateSdr() {
        miaopic::HdrDisplayMonitor monitor(nullptr);
        QVERIFY(monitor.sdrWhiteLevelNits() >= 80.0f && monitor.sdrWhiteLevelNits() <= 600.0f);
        QVERIFY(monitor.sdrScale() >= 1.0f);
        QVERIFY(monitor.hdrHeadroom() >= 1.0f);
        QVERIFY(!monitor.displayStatusLabel().isEmpty());

        QSignalSpy spy(&monitor, &miaopic::HdrDisplayMonitor::displayStateChanged);
        QVERIFY(!monitor.simulateSdr());
        monitor.toggleSimulateSdr();
        QVERIFY(monitor.simulateSdr());
        QVERIFY(!monitor.effectiveHdrOutput());
        QCOMPARE(spy.count(), 1);

        monitor.toggleSimulateSdr();
        QVERIFY(!monitor.simulateSdr());
        QCOMPARE(monitor.effectiveHdrOutput(), monitor.hdrDisplayActive());
        QCOMPARE(spy.count(), 2);

        // RHI 回填 SDR 不支持时必须安全回落
        monitor.applyRhiSwapChainHint(false, 203.0f, 203.0f);
        QVERIFY(!monitor.hdrDisplayActive());
        QVERIFY(!monitor.effectiveHdrOutput());
        QCOMPARE(monitor.hdrHeadroom(), 1.0f);
    }

    void displayTierProbeAndThumbSettingsPersistence() {
        // 1) 离散 4 档分辨率探针校验（S / M / L / XL）
        const auto s = miaopic::computeDisplayTierProfile(1920, 1.0);
        QCOMPARE(s.tierName, QStringLiteral("S"));
        QCOMPARE(s.tierCode, uint8_t(0));
        QCOMPARE(s.speedBucket, 384);
        QCOMPARE(s.qualityBucket, 512);

        const auto m = miaopic::computeDisplayTierProfile(2560, 1.0);
        QCOMPARE(m.tierName, QStringLiteral("M"));
        QCOMPARE(m.tierCode, uint8_t(1));
        QCOMPARE(m.speedBucket, 512);
        QCOMPARE(m.qualityBucket, 768);

        const auto l = miaopic::computeDisplayTierProfile(3840, 1.5);
        QCOMPARE(l.tierName, QStringLiteral("L"));
        QCOMPARE(l.tierCode, uint8_t(2));
        QCOMPARE(l.speedBucket, 512);
        QCOMPARE(l.qualityBucket, 768);

        const auto xl = miaopic::computeDisplayTierProfile(5120, 2.0);
        QCOMPARE(xl.tierName, QStringLiteral("XL"));
        QCOMPARE(xl.tierCode, uint8_t(3));
        QCOMPARE(xl.speedBucket, 768);
        QCOMPARE(xl.qualityBucket, 1024);

        QCOMPARE(miaopic::quantizeStandardBucket(240), 384);
        QCOMPARE(miaopic::quantizeStandardBucket(480), 512);
        QCOMPARE(miaopic::quantizeStandardBucket(700), 768);
        QCOMPARE(miaopic::quantizeStandardBucket(1200), 1024);

        // 2) 缩略图模式、配额与跨设备同步配置持久化往返
        QTemporaryDir cfgDir;
        QVERIFY(cfgDir.isValid());
        {
            miaopic::AppShellController ctrl(nullptr);
            ctrl.initialize(cfgDir.path());
            QCOMPARE(ctrl.thumbMode(), QStringLiteral("quality"));
            QCOMPARE(ctrl.thumbGenMode(), QStringLiteral("background"));
            QCOMPARE(ctrl.thumbDiskQuotaMb(), 4096);
            QVERIFY(!ctrl.syncThumbsToLibrary());
            QVERIFY(ctrl.showSubfolderContents());

            ctrl.setThumbMode(QStringLiteral("speed"));
            QCOMPARE(ctrl.thumbMode(), QStringLiteral("speed"));
            ctrl.setThumbGenMode(QStringLiteral("on_demand"));
            QCOMPARE(ctrl.thumbGenMode(), QStringLiteral("on_demand"));
            ctrl.setThumbDiskQuotaMb(100);
            QCOMPARE(ctrl.thumbDiskQuotaMb(), 512);
            ctrl.setThumbDiskQuotaMb(8192);
            ctrl.setSyncThumbsToLibrary(true);
            ctrl.setShowSubfolderContents(false);
            ctrl.saveState();
        }
        {
            miaopic::AppShellController ctrl2(nullptr);
            ctrl2.initialize(cfgDir.path());
            QCOMPARE(ctrl2.thumbMode(), QStringLiteral("speed"));
            QCOMPARE(ctrl2.thumbGenMode(), QStringLiteral("on_demand"));
            QCOMPARE(ctrl2.thumbDiskQuotaMb(), 8192);
            QVERIFY(ctrl2.syncThumbsToLibrary());
            QVERIFY(!ctrl2.showSubfolderContents());
        }
    }

    void crispTextLayoutProducesSnappedGlyphQuadsAndRespectsElideAndWrap() {
        const auto fontSummary = miaopic::FontLoader::installApplicationFonts(*qApp);
        QVERIFY2(fontSummary.usingBundledPrimary, "Bundled Noto Sans SC VF must load for text test");

        QCOMPARE(miaopic::quantizeCrispWeightForDpr(465, 1.5), uint16_t(465));
        QCOMPARE(miaopic::quantizeCrispWeightForDpr(465, 1.0), uint16_t(485));
        QVERIFY(miaopic::crispStemBoostForDpr(1.0) > miaopic::crispStemBoostForDpr(1.5));
        QVERIFY(miaopic::crispStemBoostForDpr(1.5) > miaopic::crispStemBoostForDpr(2.0));

        miaopic::CrispTextLayoutParams params;
        params.text = QStringLiteral("瀑布流 网格 等高行 · 粘贴剪贴板图片 (Ctrl+V) 3840×2160");
        params.fontSize = 14.0;
        params.fontWeight = 465;
        params.dpr = 1.5;
        params.underline = true;

        const auto metrics = miaopic::measureCrispTextMetrics(params);
        QVERIFY(metrics.implicitWidth > 120.0);
        QVERIFY(metrics.implicitHeight >= 14.0);
        QCOMPARE(metrics.lineCount, 1);

        params.availWidth = metrics.implicitWidth;
        params.availHeight = metrics.implicitHeight;
        const auto built = miaopic::buildCrispTextGeometry(params);
        QVERIFY(!built.vertices.empty());
        QCOMPARE(built.vertices.size() % 6, size_t(0));
        QVERIFY(!built.truncated);
        QCOMPARE(built.lineCount, 1);
        QVERIFY(built.atlasGeneration >= 1);

        // 严格物理像素对齐检验：同一字号字重在不同容器高度垂直居中后，所有顶点坐标乘 DPR 均为精确整数
        for (const auto& v : built.vertices) {
            const double px = static_cast<double>(v.x) * params.dpr;
            const double py = static_cast<double>(v.y) * params.dpr;
            QVERIFY2(std::abs(px - std::round(px)) < 1e-2, "X vertex must land on integer physical px");
            QVERIFY2(std::abs(py - std::round(py)) < 1e-2, "Y vertex must land on integer physical px");
        }

        // 窄宽自动省略校验
        params.elideRight = true;
        params.availWidth = 60.0;
        const auto elided = miaopic::buildCrispTextGeometry(params);
        QVERIFY(elided.truncated);
        QVERIFY(elided.contentWidth <= 62.0);

        // 多行折行与 maxLines 截断校验
        params.wrap = true;
        params.maxLines = 2;
        params.availWidth = 90.0;
        const auto wrapped = miaopic::buildCrispTextGeometry(params);
        QVERIFY(wrapped.lineCount >= 1 && wrapped.lineCount <= 2);
        QVERIFY(!wrapped.vertices.empty());
    }

    void shortcutOverridesFormatAndPersistenceRoundTrip() {
        QTemporaryDir cfgDir;
        QVERIFY(cfgDir.isValid());

        {
            miaopic::AppShellController ctrl(nullptr);
            ctrl.initialize(cfgDir.path());
            QVERIFY(ctrl.shortcutOverrides().isEmpty());

            // 纯修饰键应返回空串，组合键规范输出 PortableText
            QCOMPARE(ctrl.formatKeyEventSequence(Qt::Key_Control, Qt::ControlModifier), QString());
            QCOMPARE(ctrl.formatKeyEventSequence(Qt::Key_Shift, Qt::ShiftModifier), QString());
            QCOMPARE(ctrl.formatKeyEventSequence(Qt::Key_Z, Qt::ControlModifier | Qt::ShiftModifier),
                     QStringLiteral("Ctrl+Shift+Z"));
            QCOMPARE(ctrl.formatKeyEventSequence(Qt::Key_Left, Qt::AltModifier),
                     QStringLiteral("Alt+Left"));
            QCOMPARE(ctrl.formatKeyEventSequence(Qt::Key_F2, Qt::NoModifier),
                     QStringLiteral("F2"));
            QCOMPARE(ctrl.formatKeyEventSequence(Qt::Key_Backtab, Qt::ShiftModifier),
                     QStringLiteral("Shift+Tab"));

            QSignalSpy spy(&ctrl, &miaopic::AppShellController::shortcutOverridesChanged);
            ctrl.setShortcutOverride(QStringLiteral("seqToggleTheme"), QStringLiteral("Ctrl+Shift+T"));
            ctrl.setShortcutOverride(QStringLiteral("seqRename"), QStringLiteral("F3"));
            QCOMPARE(spy.count(), 2);
            QCOMPARE(ctrl.shortcutOverrides().value(QStringLiteral("seqToggleTheme")).toString(),
                     QStringLiteral("Ctrl+Shift+T"));
            QCOMPARE(ctrl.shortcutOverrides().value(QStringLiteral("seqRename")).toString(),
                     QStringLiteral("F3"));
            ctrl.saveState();
        }

        // 重启后自定义快捷键持久恢复，且支持单项还原与全部重置
        {
            miaopic::AppShellController ctrl2(nullptr);
            ctrl2.initialize(cfgDir.path());
            QCOMPARE(ctrl2.shortcutOverrides().value(QStringLiteral("seqToggleTheme")).toString(),
                     QStringLiteral("Ctrl+Shift+T"));
            QCOMPARE(ctrl2.shortcutOverrides().value(QStringLiteral("seqRename")).toString(),
                     QStringLiteral("F3"));

            ctrl2.resetShortcutOverride(QStringLiteral("seqRename"));
            QVERIFY(!ctrl2.shortcutOverrides().contains(QStringLiteral("seqRename")));
            QVERIFY(ctrl2.shortcutOverrides().contains(QStringLiteral("seqToggleTheme")));

            ctrl2.resetAllShortcuts();
            QVERIFY(ctrl2.shortcutOverrides().isEmpty());
        }
    }
};

QTEST_MAIN(AppShellTest)
#include "AppShellTest.moc"
