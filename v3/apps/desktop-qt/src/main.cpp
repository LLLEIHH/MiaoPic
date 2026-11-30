#include <QDebug>
#include <QDir>
#include <QElapsedTimer>
#include <QGuiApplication>
#include <QIcon>
#include <QMouseEvent>
#include <QPointingDevice>
#include <QQmlApplicationEngine>
#include <QQuickItem>
#include <QQuickStyle>
#include <QQuickWindow>
#include <QScreen>
#include <QTimer>

#include "controllers/AppShellController.h"
#include "controllers/AssetContextController.h"
#include "controllers/BoardController.h"
#include "controllers/EngineController.h"
#include "controllers/ImportController.h"
#include "controllers/LibraryController.h"
#include "controllers/MasonryLabController.h"
#include "controllers/MediaLabController.h"
#include "controllers/OrganizeController.h"
#include "controllers/PluginController.h"
#include "controllers/SearchController.h"
#include "controllers/StudioController.h"
#include "controllers/SyncController.h"
#include "controllers/TransferController.h"
#include "platform/FontLoader.h"
#include "platform/HdrDisplayMonitor.h"
#include "rendering/TextEngineService.h"

int main(int argc, char* argv[]) {
    QElapsedTimer startupTimer;
    startupTimer.start();

    // Windows 多屏异构 DPI 严格 1:1 透传
    QGuiApplication::setHighDpiScaleFactorRoundingPolicy(
        Qt::HighDpiScaleFactorRoundingPolicy::PassThrough);

    QGuiApplication app(argc, argv);
    app.setOrganizationName(QStringLiteral("MiaoPic"));
    app.setApplicationName(QStringLiteral("MiaoPic"));
    app.setApplicationVersion(QStringLiteral("3.0.0"));

    // 注册多分辨率 neon-ai-cat 品牌图标，确保任务栏、Alt+Tab 与顶层窗口在任意 DPI 下清晰显示
    QIcon appIcon;
    for (const int sz : {16, 24, 32, 48, 64, 128, 256}) {
        appIcon.addFile(QStringLiteral(":/qt/qml/MiaoPic/icons/app-icon-%1.png").arg(sz),
                        QSize(sz, sz));
    }
    if (!appIcon.isNull()) {
        app.setWindowIcon(appIcon);
    }

    // 锁定 Basic 样式以支持全自定义 0 饱和度中性灰控件，杜绝原生样式告警
    QQuickStyle::setStyle(QStringLiteral("Basic"));

    // 启动期注册 IME 输入框系统回退字体与自研 Rust 双 VF 渲染引擎（Step 1.1b）
    const miaopic::FontLoadSummary fonts = miaopic::FontLoader::installApplicationFonts(app);

    const float initialDpr =
        (QGuiApplication::primaryScreen() != nullptr)
            ? static_cast<float>(QGuiApplication::primaryScreen()->devicePixelRatio())
            : 1.5f;
    miaopic::TextEngineService textEngineService;
    textEngineService.initialize(QString(), initialDpr);
    miaopic::TextEngineService::setInstance(&textEngineService);

    const bool smokeMode = app.arguments().contains(QStringLiteral("--smoke-test"));

    // 声明顺序重要：控制器与线程池先构造、后析构
    miaopic::AppShellController appShellController(nullptr);
    appShellController.setFontFamilies(fonts.uiFamily, fonts.monoFamily);
    appShellController.initialize();
    appShellController.refreshTextEngineSummary();
    miaopic::AppShellController::setSingletonInstance(&appShellController);

    miaopic::HdrDisplayMonitor hdrDisplayMonitor(nullptr);
    miaopic::HdrDisplayMonitor::setSingletonInstance(&hdrDisplayMonitor);

    miaopic::EngineController engineController(nullptr);
    engineController.initialize();
    miaopic::EngineController::setSingletonInstance(&engineController);

    miaopic::MediaLabController mediaLabController(nullptr);
    mediaLabController.initialize();
    miaopic::MediaLabController::setSingletonInstance(&mediaLabController);

    miaopic::MasonryLabController masonryLabController(nullptr);
    QStringList realKeys;
    for (const QVariant& item : mediaLabController.samples()) {
        const QVariantMap map = item.toMap();
        if (!map.value(QStringLiteral("simulatedError")).toBool()) {
            realKeys.append(map.value(QStringLiteral("key")).toString());
        }
    }
    masonryLabController.setFixtureKeys(realKeys);
    miaopic::MasonryLabController::setSingletonInstance(&masonryLabController);

    // Step 1.2：素材库生命周期与导入控制器（烟测模式下隔离临时库目录，不触碰用户真实库）
    miaopic::LibraryController libraryController(nullptr);
    if (smokeMode && qEnvironmentVariableIsEmpty("MIAOPIC_LIBRARY_DB")) {
        const QString smokeDir =
            QDir::temp().filePath(QStringLiteral("miaopic-v2-smoke-lib-%1").arg(app.applicationPid()));
        qputenv("MIAOPIC_LIBRARY_DB", QDir(smokeDir).filePath(QStringLiteral("library.db")).toUtf8());
    }
    libraryController.initialize(&engineController, mediaLabController.registry(), &appShellController);
    miaopic::LibraryController::setSingletonInstance(&libraryController);

    miaopic::ImportController importController(nullptr);
    importController.initialize(&engineController, &libraryController, &appShellController);
    miaopic::ImportController::setSingletonInstance(&importController);

    miaopic::OrganizeController organizeController(nullptr);
    organizeController.initialize(&engineController, &libraryController, &appShellController);
    miaopic::OrganizeController::setSingletonInstance(&organizeController);

    miaopic::SearchController searchController(nullptr);
    searchController.initialize(&engineController, &libraryController, &appShellController);
    miaopic::SearchController::setSingletonInstance(&searchController);

    miaopic::TransferController transferController(nullptr);
    transferController.initialize(&libraryController, mediaLabController.registry(),
                                  mediaLabController.decodePool(), &appShellController);
    miaopic::TransferController::setSingletonInstance(&transferController);

    miaopic::BoardController boardController(nullptr);
    boardController.initialize(&engineController, &libraryController, mediaLabController.registry(),
                               &appShellController);
    miaopic::BoardController::setSingletonInstance(&boardController);

    miaopic::PluginController pluginController(nullptr);
    pluginController.initialize(&engineController, &libraryController, &organizeController,
                                &appShellController);
    miaopic::PluginController::setSingletonInstance(&pluginController);

    miaopic::SyncController syncController(nullptr);
    syncController.initialize(&engineController, &libraryController, &boardController,
                              mediaLabController.registry(), &appShellController);
    miaopic::SyncController::setSingletonInstance(&syncController);

    miaopic::AssetContextController assetContextController(nullptr);
    assetContextController.initialize(&engineController, &libraryController, &organizeController,
                                      &boardController, mediaLabController.registry(),
                                      mediaLabController.decodePool(), &appShellController);
    miaopic::AssetContextController::setSingletonInstance(&assetContextController);

    miaopic::StudioController studioController(nullptr);
    studioController.initialize(&engineController, &libraryController, mediaLabController.registry(),
                                &appShellController);
    miaopic::StudioController::setSingletonInstance(&studioController);

    // 退出前按红线顺序收尾：保存 UI 状态 → 关闭库（取消导入/停监听/WAL checkpoint/释锁）→ 排空解码池 → 关闭 Rust 运行时
    QObject::connect(&app, &QCoreApplication::aboutToQuit, &app,
                     [&appShellController, &hdrDisplayMonitor, &boardController, &libraryController,
                      &mediaLabController, &engineController]() {
                         boardController.flushDirtyPatch();
                         appShellController.saveState();
                         hdrDisplayMonitor.attachWindow(nullptr);
                         appShellController.attachWindow(nullptr);
                         libraryController.shutdown();
                         mediaLabController.shutdown();
                         engineController.shutdown();
                     });

    QQmlApplicationEngine engine;
    engine.addImageProvider(QStringLiteral("miaopic-thumb"),
                            mediaLabController.createThumbProvider());
    engine.addImageProvider(QStringLiteral("miaopic-preview"),
                            mediaLabController.createPreviewProvider());

    QObject::connect(
        &engine, &QQmlApplicationEngine::objectCreationFailed, &app,
        []() { QCoreApplication::exit(-1); }, Qt::QueuedConnection);

    engine.loadFromModule("MiaoPic", "Main");

    if (!engine.rootObjects().isEmpty()) {
        if (auto* mainWindow = qobject_cast<QQuickWindow*>(engine.rootObjects().first())) {
            if (!appIcon.isNull()) {
                mainWindow->setIcon(appIcon);
            }
            if (const QScreen* scr =
                    mainWindow->screen() != nullptr ? mainWindow->screen()
                                                    : QGuiApplication::primaryScreen()) {
                const QRect avail = scr->availableGeometry();
                const int cx = avail.x() + std::max(0, (avail.width() - mainWindow->width()) / 2);
                const int cy = avail.y() + std::max(0, (avail.height() - mainWindow->height()) / 2);
                mainWindow->setPosition(cx, cy);
            }
            appShellController.attachWindow(mainWindow);
            hdrDisplayMonitor.attachWindow(mainWindow);
        }
    }

    const double coldStartMs = static_cast<double>(startupTimer.nsecsElapsed()) / 1'000'000.0;
    masonryLabController.setColdStartMs(coldStartMs);

    if (smokeMode) {
        if (engine.rootObjects().isEmpty()) {
            miaopic::AssetContextController::setSingletonInstance(nullptr);
            miaopic::SyncController::setSingletonInstance(nullptr);
            miaopic::PluginController::setSingletonInstance(nullptr);
            miaopic::BoardController::setSingletonInstance(nullptr);
            miaopic::TransferController::setSingletonInstance(nullptr);
            miaopic::SearchController::setSingletonInstance(nullptr);
            miaopic::OrganizeController::setSingletonInstance(nullptr);
            miaopic::ImportController::setSingletonInstance(nullptr);
            miaopic::LibraryController::setSingletonInstance(nullptr);
            miaopic::MasonryLabController::setSingletonInstance(nullptr);
            miaopic::MediaLabController::setSingletonInstance(nullptr);
            miaopic::EngineController::setSingletonInstance(nullptr);
            miaopic::AppShellController::setSingletonInstance(nullptr);
    miaopic::HdrDisplayMonitor::setSingletonInstance(nullptr);
            return 2;
        }
        auto* qmlShellCtrl =
            engine.singletonInstance<miaopic::AppShellController*>("MiaoPic", "AppShellController");
        auto* qmlEngineCtrl =
            engine.singletonInstance<miaopic::EngineController*>("MiaoPic", "EngineController");
        auto* qmlMediaCtrl =
            engine.singletonInstance<miaopic::MediaLabController*>("MiaoPic", "MediaLabController");
        auto* qmlMasonryCtrl =
            engine.singletonInstance<miaopic::MasonryLabController*>("MiaoPic", "MasonryLabController");
        auto* qmlLibraryCtrl =
            engine.singletonInstance<miaopic::LibraryController*>("MiaoPic", "LibraryController");
        auto* qmlImportCtrl =
            engine.singletonInstance<miaopic::ImportController*>("MiaoPic", "ImportController");
        auto* qmlOrganizeCtrl =
            engine.singletonInstance<miaopic::OrganizeController*>("MiaoPic", "OrganizeController");
        auto* qmlSearchCtrl =
            engine.singletonInstance<miaopic::SearchController*>("MiaoPic", "SearchController");
        auto* qmlTransferCtrl =
            engine.singletonInstance<miaopic::TransferController*>("MiaoPic", "TransferController");
        auto* qmlBoardCtrl =
            engine.singletonInstance<miaopic::BoardController*>("MiaoPic", "BoardController");
        auto* qmlPluginCtrl =
            engine.singletonInstance<miaopic::PluginController*>("MiaoPic", "PluginController");
        auto* qmlSyncCtrl =
            engine.singletonInstance<miaopic::SyncController*>("MiaoPic", "SyncController");
        auto* qmlAssetCtxCtrl =
            engine.singletonInstance<miaopic::AssetContextController*>("MiaoPic", "AssetContextController");
        const int minSamples = qmlMediaCtrl->fixturesDir().isEmpty() ? 2 : 7;
        const bool requireBundledFonts =
            app.arguments().contains(QStringLiteral("--require-bundled-fonts"));
        if (qmlShellCtrl != &appShellController || qmlEngineCtrl != &engineController ||
            !qmlEngineCtrl->ready() || qmlMediaCtrl != &mediaLabController ||
            qmlMediaCtrl->samples().size() < minSamples ||
            qmlMasonryCtrl != &masonryLabController ||
            qmlLibraryCtrl != &libraryController || qmlImportCtrl != &importController ||
            qmlOrganizeCtrl != &organizeController || qmlSearchCtrl != &searchController ||
            qmlTransferCtrl != &transferController || qmlBoardCtrl != &boardController ||
            qmlPluginCtrl != &pluginController || qmlSyncCtrl != &syncController ||
            qmlAssetCtxCtrl != &assetContextController) {
            miaopic::AssetContextController::setSingletonInstance(nullptr);
            miaopic::SyncController::setSingletonInstance(nullptr);
            miaopic::PluginController::setSingletonInstance(nullptr);
            miaopic::BoardController::setSingletonInstance(nullptr);
            miaopic::TransferController::setSingletonInstance(nullptr);
            miaopic::SearchController::setSingletonInstance(nullptr);
            miaopic::OrganizeController::setSingletonInstance(nullptr);
            miaopic::ImportController::setSingletonInstance(nullptr);
            miaopic::LibraryController::setSingletonInstance(nullptr);
            miaopic::MasonryLabController::setSingletonInstance(nullptr);
            miaopic::MediaLabController::setSingletonInstance(nullptr);
            miaopic::EngineController::setSingletonInstance(nullptr);
            miaopic::AppShellController::setSingletonInstance(nullptr);
    miaopic::HdrDisplayMonitor::setSingletonInstance(nullptr);
            return 5;
        }
        if (requireBundledFonts &&
            (!textEngineService.usingBundledMono() || !textEngineService.usingBundledCjk())) {
            qCritical() << "[Step 1.7 Smoke] Bundled fonts were not loaded from assets/fonts!";
            return 6;
        }
        qInfo().noquote()
            << QStringLiteral("[Step 1.7 Smoke] coldStart=%1ms, uiFont=%2, bundledFonts=%3/%4, sidebarW=%5, db=%6")
                   .arg(coldStartMs, 0, 'f', 1)
                   .arg(qmlShellCtrl->uiFontFamily())
                   .arg(textEngineService.usingBundledMono() ? 1 : 0)
                   .arg(textEngineService.usingBundledCjk() ? 1 : 0)
                   .arg(qmlShellCtrl->sidebarWidth(), 0, 'f', 0)
                   .arg(qmlLibraryCtrl->currentDbPath());

        QQuickWindow* smokeWin = qobject_cast<QQuickWindow*>(engine.rootObjects().first());
        QObject::connect(
            qmlEngineCtrl, &miaopic::EngineController::pingSucceeded, &app,
            [smokeWin, qmlShellCtrl, qmlLibraryCtrl, qmlOrganizeCtrl]() {
                auto sendClickToWin = [](QQuickWindow* targetWin, const QPointF& scenePt,
                                         Qt::MouseButton btn) {
                    const QPointF globalPt = targetWin->mapToGlobal(scenePt);
                    const auto* dev = QPointingDevice::primaryPointingDevice();
                    QMouseEvent press(QEvent::MouseButtonPress, scenePt, scenePt, globalPt, btn, btn,
                                      Qt::NoModifier, dev);
                    press.setTimestamp(100);
                    QCoreApplication::sendEvent(targetWin, &press);
                    QMouseEvent release(QEvent::MouseButtonRelease, scenePt, scenePt, globalPt, btn,
                                        Qt::NoButton, Qt::NoModifier, dev);
                    release.setTimestamp(120);
                    QCoreApplication::sendEvent(targetWin, &release);
                    QCoreApplication::processEvents();
                };
                auto sendClick = [smokeWin, sendClickToWin](const QPointF& scenePt,
                                                            Qt::MouseButton btn) {
                    sendClickToWin(smokeWin, scenePt, btn);
                };

                if (smokeWin == nullptr) {
                    QCoreApplication::exit(0);
                    return;
                }

                auto* boardBtn = smokeWin->findChild<QQuickItem*>(QStringLiteral("createBoardPlusBtn"));
                auto* folderBtn = smokeWin->findChild<QQuickItem*>(QStringLiteral("createFolderPlusBtn"));
                auto* modal = smokeWin->findChild<QQuickItem*>(QStringLiteral("folderActionModal"));
                auto* listBox = smokeWin->findChild<QQuickItem*>(QStringLiteral("folderListContainer"));
                auto* ctxMenu = smokeWin->findChild<QObject*>(QStringLiteral("folderContextMenu"));

                bool ok = true;
                if (boardBtn != nullptr && modal != nullptr) {
                    const QPointF pt = boardBtn->mapToScene(QPointF(boardBtn->width() * 0.5, boardBtn->height() * 0.5));
                    sendClick(pt, Qt::LeftButton);
                    const bool opened = modal->property("open").toBool();
                    qInfo().noquote() << QStringLiteral("[Smoke Click] boardPlusClicked -> modalOpen=%1").arg(opened ? 1 : 0);
                    ok = ok && opened;
                    modal->setProperty("open", false);
                } else {
                    ok = false;
                }

                if (folderBtn != nullptr) {
                    const QPointF pt = folderBtn->mapToScene(QPointF(folderBtn->width() * 0.5, folderBtn->height() * 0.5));
                    sendClick(pt, Qt::LeftButton);
                    const bool inlineActive = qmlLibraryCtrl->inlineFolderCreateActive();
                    qInfo().noquote() << QStringLiteral("[Smoke Click] folderPlusClicked -> inlineActive=%1").arg(inlineActive ? 1 : 0);
                    ok = ok && inlineActive;
                    qmlLibraryCtrl->cancelInlineCreateFolder();
                } else {
                    ok = false;
                }

                if (listBox != nullptr && ctxMenu != nullptr) {
                    const QPointF emptyPt = listBox->mapToScene(QPointF(listBox->width() * 0.5, listBox->height() * 0.7));
                    sendClick(emptyPt, Qt::RightButton);
                    const bool menuOpen = ctxMenu->property("opened").toBool() || ctxMenu->property("visible").toBool();
                    const QString targetId = ctxMenu->property("targetFolderId").toString();
                    qInfo().noquote() << QStringLiteral("[Smoke Click] emptyRightClick -> menuVisible=%1 targetFolderId='%2'")
                                             .arg(menuOpen ? 1 : 0)
                                             .arg(targetId);
                    ok = ok && menuOpen && targetId.isEmpty();
                    QMetaObject::invokeMethod(ctxMenu, "close");
                } else {
                    ok = false;
                }

                if (!ok) {
                    QCoreApplication::exit(7);
                    return;
                }

                // 阶段 2：创建一个真实根文件夹，实测点击行右键命中子层级 + 真实鼠标点击菜单项「新建文件夹」在 160ms 后不被取消
                qmlOrganizeCtrl->createFolder(QString(), QStringLiteral("烟测根文件夹"));
                QTimer::singleShot(250, smokeWin, [smokeWin, qmlShellCtrl, qmlLibraryCtrl, listBox, ctxMenu, sendClick, sendClickToWin]() {
                    const QPointF rowPt = listBox->mapToScene(QPointF(40.0, 13.0));
                    sendClick(rowPt, Qt::RightButton);
                    const bool menuOpen = ctxMenu->property("opened").toBool() || ctxMenu->property("visible").toBool();
                    const QString targetId = ctxMenu->property("targetFolderId").toString();
                    const QString targetName = ctxMenu->property("targetFolderName").toString();
                    qInfo().noquote() << QStringLiteral("[Smoke Click] rowRightClick -> menuVisible=%1 targetFolderId='%2' name='%3'")
                                             .arg(menuOpen ? 1 : 0)
                                             .arg(targetId)
                                             .arg(targetName);
                    if (!menuOpen || targetId.isEmpty() || targetName != QStringLiteral("烟测根文件夹")) {
                        QCoreApplication::exit(8);
                        return;
                    }
                    auto* createItem = smokeWin->findChild<QQuickItem*>(QStringLiteral("ctxCreateFolderItem"));
                    if (createItem == nullptr) {
                        qWarning() << "[Smoke Click] ctxCreateFolderItem NOT FOUND";
                        QCoreApplication::exit(9);
                        return;
                    }
                    QTimer::singleShot(40, smokeWin, [smokeWin, qmlShellCtrl, qmlLibraryCtrl, createItem, sendClickToWin]() {
                        QQuickWindow* itemWin = createItem->window() ? createItem->window() : smokeWin;
                        const QPointF itemPt = createItem->mapToScene(QPointF(createItem->width() * 0.5, createItem->height() * 0.5));
                        sendClickToWin(itemWin, itemPt, Qt::LeftButton);
                        QTimer::singleShot(160, smokeWin, [smokeWin, qmlShellCtrl, qmlLibraryCtrl]() {
                            const bool stillActive = qmlLibraryCtrl->inlineFolderCreateActive();
                            const int draftIdx = qmlLibraryCtrl->inlineDraftRowIndex();
                            qInfo().noquote() << QStringLiteral("[Smoke Click] ctxCreateFolder(160ms) -> inlineActive=%1 draftIdx=%2")
                                                     .arg(stillActive ? 1 : 0)
                                                     .arg(draftIdx);
                            if (!stillActive || draftIdx < 0) {
                                QCoreApplication::exit(10);
                                return;
                            }
                            qmlLibraryCtrl->cancelInlineCreateFolder();

                            // 阶段 3：验证唤出检查器时 TopSearchHud 与右段按钮/窗控保持原位不左移，同时画廊宽度正常让位重排
                            auto* topHud = smokeWin->findChild<QQuickItem*>(QStringLiteral("topSearchHud"));
                            auto* rightTools = smokeWin->findChild<QQuickItem*>(QStringLiteral("topSearchRightTools"));
                            auto* gallery = smokeWin->findChild<QQuickItem*>(QStringLiteral("galleryView"));
                            if (!topHud || !rightTools || !gallery) {
                                QCoreApplication::exit(11);
                                return;
                            }
                            qmlShellCtrl->setInspectorOpen(false);
                            QCoreApplication::processEvents();
                            const qreal hudW0 = topHud->width();
                            const qreal toolsX0 = rightTools->mapToScene(QPointF(0, 0)).x();
                            const qreal galW0 = gallery->width();
                            qmlShellCtrl->setInspectorOpen(true);
                            QTimer::singleShot(320, smokeWin, [topHud, rightTools, gallery, hudW0, toolsX0, galW0]() {
                                const qreal hudW1 = topHud->width();
                                const qreal toolsX1 = rightTools->mapToScene(QPointF(0, 0)).x();
                                const qreal galW1 = gallery->width();
                                const bool hudStable = qAbs(hudW1 - hudW0) < 0.5 && qAbs(toolsX1 - toolsX0) < 0.5;
                                const bool galleryShrank = (galW0 - galW1) > 250.0;
                                qInfo().noquote() << QStringLiteral("[Smoke Inspector] hudW=%1->%2 toolsX=%3->%4 galW=%5->%6")
                                                         .arg(hudW0, 0, 'f', 1).arg(hudW1, 0, 'f', 1)
                                                         .arg(toolsX0, 0, 'f', 1).arg(toolsX1, 0, 'f', 1)
                                                         .arg(galW0, 0, 'f', 1).arg(galW1, 0, 'f', 1);
                                QCoreApplication::exit((hudStable && galleryShrank) ? 0 : 12);
                            });
                        });
                    });
                });
            });
        QObject::connect(qmlEngineCtrl, &miaopic::EngineController::pingFailed, &app,
                         []() { QCoreApplication::exit(3); });
        QTimer::singleShot(5000, &app, []() { QCoreApplication::exit(4); });
        QTimer::singleShot(0, qmlEngineCtrl, [qmlEngineCtrl]() {
            qmlEngineCtrl->ping(QStringLiteral("smoke-test"), 50);
        });
    }

    const int exitCode = app.exec();
    miaopic::StudioController::setSingletonInstance(nullptr);
    miaopic::AssetContextController::setSingletonInstance(nullptr);
    miaopic::SyncController::setSingletonInstance(nullptr);
    miaopic::PluginController::setSingletonInstance(nullptr);
    miaopic::BoardController::setSingletonInstance(nullptr);
    miaopic::TransferController::setSingletonInstance(nullptr);
    miaopic::SearchController::setSingletonInstance(nullptr);
    miaopic::OrganizeController::setSingletonInstance(nullptr);
    miaopic::ImportController::setSingletonInstance(nullptr);
    miaopic::LibraryController::setSingletonInstance(nullptr);
    miaopic::MasonryLabController::setSingletonInstance(nullptr);
    miaopic::MediaLabController::setSingletonInstance(nullptr);
    miaopic::EngineController::setSingletonInstance(nullptr);
    miaopic::AppShellController::setSingletonInstance(nullptr);
    miaopic::HdrDisplayMonitor::setSingletonInstance(nullptr);
    miaopic::TextEngineService::setInstance(nullptr);
    return exitCode;
}
