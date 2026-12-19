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
#include <QTemporaryDir>
#include <QTimer>

#include "app/AppCoordinator.h"
#include "platform/FontLoader.h"

int main(int argc, char* argv[]) {
    QElapsedTimer startupTimer;
    startupTimer.start();

    if (qEnvironmentVariableIsEmpty("QSG_DISTANCEFIELD_ANTIALIASING")) {
        qputenv("QSG_DISTANCEFIELD_ANTIALIASING", "gray");
    }

    QGuiApplication::setHighDpiScaleFactorRoundingPolicy(
        Qt::HighDpiScaleFactorRoundingPolicy::PassThrough);

    QGuiApplication app(argc, argv);
    app.setOrganizationName(QStringLiteral("MiaoPic"));
    app.setApplicationName(QStringLiteral("MiaoPicSmokeTest"));
    app.setApplicationVersion(QStringLiteral("3.0.0"));

    QQuickWindow::setTextRenderType(QQuickWindow::QtTextRendering);
    QQuickStyle::setStyle(QStringLiteral("Basic"));

    const QIcon appIcon = miaopic::AppCoordinator::loadAppIcon();
    if (!appIcon.isNull()) {
        app.setWindowIcon(appIcon);
    }

    const miaopic::FontLoadSummary fonts = miaopic::FontLoader::installApplicationFonts(app);

    // 独立隔离临时库与配置目录，绝不触碰用户真实素材库
    QTemporaryDir tempRoot;
    if (!tempRoot.isValid()) {
        qCritical() << "[Smoke] Failed to create temporary test directory";
        return 1;
    }
    if (qEnvironmentVariableIsEmpty("MIAOPIC_LIBRARY_DB")) {
        const QString smokeDb = tempRoot.filePath(QStringLiteral("miaopic-v3-smoke-lib/library.db"));
        qputenv("MIAOPIC_LIBRARY_DB", smokeDb.toUtf8());
    }

    miaopic::AppCoordinator coordinator;
    miaopic::AppCoordinator::Options opts;
    opts.disableBackgroundPregen = true;
    opts.customConfigDir = tempRoot.filePath(QStringLiteral("cfg"));
    coordinator.initialize(app, fonts, opts);

    QQmlApplicationEngine engine;
    QQuickWindow* smokeWin = coordinator.attachQmlEngine(engine, app, appIcon);
    if (smokeWin == nullptr) {
        qCritical() << "[Smoke] Failed to instantiate Main QML window";
        return 2;
    }

    // 校验全部 QML 单例指向同一 C++ 实例，杜绝双实例漂移
    auto* qmlShellCtrl =
        engine.singletonInstance<miaopic::AppShellController*>("MiaoPic", "AppShellController");
    auto* qmlEngineCtrl =
        engine.singletonInstance<miaopic::EngineController*>("MiaoPic", "EngineController");
    auto* qmlMediaCtrl =
        engine.singletonInstance<miaopic::MediaLabController*>("MiaoPic", "MediaLabController");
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
    auto* qmlAiMcpCtrl =
        engine.singletonInstance<miaopic::AiMcpController*>("MiaoPic", "AiMcpController");
    auto* qmlSyncCtrl =
        engine.singletonInstance<miaopic::SyncController*>("MiaoPic", "SyncController");
    auto* qmlAssetCtxCtrl = engine.singletonInstance<miaopic::AssetContextController*>(
        "MiaoPic", "AssetContextController");
    auto* qmlStudioCtrl =
        engine.singletonInstance<miaopic::StudioController*>("MiaoPic", "StudioController");

    if (qmlShellCtrl != &coordinator.appShell() || qmlEngineCtrl != &coordinator.engine() ||
        !qmlEngineCtrl->ready() || qmlMediaCtrl != &coordinator.mediaLab() ||
        qmlLibraryCtrl != &coordinator.library() || qmlImportCtrl != &coordinator.importCtrl() ||
        qmlOrganizeCtrl != &coordinator.organize() || qmlSearchCtrl != &coordinator.search() ||
        qmlTransferCtrl != &coordinator.transfer() || qmlBoardCtrl != &coordinator.board() ||
        qmlPluginCtrl != &coordinator.plugin() || qmlAiMcpCtrl != &coordinator.aiMcp() ||
        qmlSyncCtrl != &coordinator.sync() || qmlAssetCtxCtrl != &coordinator.assetContext() ||
        qmlStudioCtrl != &coordinator.studio()) {
        qCritical() << "[Smoke] QML singleton identity mismatch!";
        return 5;
    }

    const bool requireBundledFonts =
        app.arguments().contains(QStringLiteral("--require-bundled-fonts"));
    if (requireBundledFonts && !fonts.usingBundledPrimary) {
        qCritical() << "[Smoke] Bundled Sarasa UI SC font was not loaded from assets/fonts!";
        return 6;
    }

    const double coldStartMs = static_cast<double>(startupTimer.nsecsElapsed()) / 1'000'000.0;
    qInfo().noquote()
        << QStringLiteral("[Smoke] coldStart=%1ms, uiFont=%2, bundledFont=%3 (%4), sidebarW=%5, db=%6")
               .arg(coldStartMs, 0, 'f', 1)
               .arg(qmlShellCtrl->uiFontFamily())
               .arg(fonts.usingBundledPrimary ? 1 : 0)
               .arg(fonts.bundledFileName.isEmpty() ? QStringLiteral("fallback")
                                                    : fonts.bundledFileName)
               .arg(qmlShellCtrl->sidebarWidth(), 0, 'f', 0)
               .arg(qmlLibraryCtrl->currentDbPath());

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

            auto* boardBtn = smokeWin->findChild<QQuickItem*>(QStringLiteral("createBoardPlusBtn"));
            auto* folderBtn =
                smokeWin->findChild<QQuickItem*>(QStringLiteral("createFolderPlusBtn"));
            auto* modal = smokeWin->findChild<QQuickItem*>(QStringLiteral("folderActionModal"));
            auto* listBox = smokeWin->findChild<QQuickItem*>(QStringLiteral("folderListContainer"));
            auto* ctxMenu = smokeWin->findChild<QObject*>(QStringLiteral("folderContextMenu"));

            bool ok = true;
            if (boardBtn != nullptr && modal != nullptr) {
                const QPointF pt =
                    boardBtn->mapToScene(QPointF(boardBtn->width() * 0.5, boardBtn->height() * 0.5));
                sendClick(pt, Qt::LeftButton);
                const bool opened = modal->property("open").toBool();
                qInfo().noquote()
                    << QStringLiteral("[Smoke Click] boardPlusClicked -> modalOpen=%1")
                           .arg(opened ? 1 : 0);
                ok = ok && opened;
                modal->setProperty("open", false);
            } else {
                ok = false;
            }

            if (folderBtn != nullptr) {
                const QPointF pt = folderBtn->mapToScene(
                    QPointF(folderBtn->width() * 0.5, folderBtn->height() * 0.5));
                sendClick(pt, Qt::LeftButton);
                const bool inlineActive = qmlLibraryCtrl->inlineFolderCreateActive();
                qInfo().noquote()
                    << QStringLiteral("[Smoke Click] folderPlusClicked -> inlineActive=%1")
                           .arg(inlineActive ? 1 : 0);
                ok = ok && inlineActive;
                qmlLibraryCtrl->cancelInlineCreateFolder();
            } else {
                ok = false;
            }

            if (listBox != nullptr && ctxMenu != nullptr) {
                const QPointF emptyPt =
                    listBox->mapToScene(QPointF(listBox->width() * 0.5, listBox->height() * 0.7));
                sendClick(emptyPt, Qt::RightButton);
                const bool menuOpen =
                    ctxMenu->property("opened").toBool() || ctxMenu->property("visible").toBool();
                const QString targetId = ctxMenu->property("targetFolderId").toString();
                qInfo().noquote() << QStringLiteral(
                                         "[Smoke Click] emptyRightClick -> menuVisible=%1 "
                                         "targetFolderId='%2'")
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

            // 阶段 2：创建真实根文件夹，验证右键行命中 + 点击菜单项「新建文件夹」在 160ms 后不被取消
            qmlOrganizeCtrl->createFolder(QString(), QStringLiteral("烟测根文件夹"));
            QTimer::singleShot(
                250, smokeWin,
                [smokeWin, qmlShellCtrl, qmlLibraryCtrl, listBox, ctxMenu, sendClick,
                 sendClickToWin]() {
                    const QPointF rowPt = listBox->mapToScene(QPointF(40.0, 13.0));
                    sendClick(rowPt, Qt::RightButton);
                    const bool menuOpen = ctxMenu->property("opened").toBool() ||
                                          ctxMenu->property("visible").toBool();
                    const QString targetId = ctxMenu->property("targetFolderId").toString();
                    const QString targetName = ctxMenu->property("targetFolderName").toString();
                    qInfo().noquote() << QStringLiteral(
                                             "[Smoke Click] rowRightClick -> menuVisible=%1 "
                                             "targetFolderId='%2' name='%3'")
                                             .arg(menuOpen ? 1 : 0)
                                             .arg(targetId)
                                             .arg(targetName);
                    if (!menuOpen || targetId.isEmpty() ||
                        targetName != QStringLiteral("烟测根文件夹")) {
                        QCoreApplication::exit(8);
                        return;
                    }
                    auto* createItem =
                        smokeWin->findChild<QQuickItem*>(QStringLiteral("ctxCreateFolderItem"));
                    if (createItem == nullptr) {
                        qWarning() << "[Smoke Click] ctxCreateFolderItem NOT FOUND";
                        QCoreApplication::exit(9);
                        return;
                    }
                    QTimer::singleShot(
                        40, smokeWin,
                        [smokeWin, qmlShellCtrl, qmlLibraryCtrl, createItem, sendClickToWin]() {
                            QQuickWindow* itemWin =
                                createItem->window() ? createItem->window() : smokeWin;
                            const QPointF itemPt = createItem->mapToScene(
                                QPointF(createItem->width() * 0.5, createItem->height() * 0.5));
                            sendClickToWin(itemWin, itemPt, Qt::LeftButton);
                            QTimer::singleShot(
                                160, smokeWin, [smokeWin, qmlShellCtrl, qmlLibraryCtrl]() {
                                    const bool stillActive =
                                        qmlLibraryCtrl->inlineFolderCreateActive();
                                    const int draftIdx = qmlLibraryCtrl->inlineDraftRowIndex();
                                    qInfo().noquote()
                                        << QStringLiteral(
                                               "[Smoke Click] ctxCreateFolder(160ms) -> "
                                               "inlineActive=%1 draftIdx=%2")
                                               .arg(stillActive ? 1 : 0)
                                               .arg(draftIdx);
                                    if (!stillActive || draftIdx < 0) {
                                        QCoreApplication::exit(10);
                                        return;
                                    }
                                    qmlLibraryCtrl->cancelInlineCreateFolder();

                                    // 阶段 3：验证检查器「悬浮 (inspectorPinned=false)」不挤压画廊，
                                    // 「右侧固定 (inspectorPinned=true)」时 TopSearchHud 保持满宽贴右且画廊让位重排
                                    auto* topHud = smokeWin->findChild<QQuickItem*>(
                                        QStringLiteral("topSearchHud"));
                                    auto* rightTools = smokeWin->findChild<QQuickItem*>(
                                        QStringLiteral("topSearchRightTools"));
                                    auto* gallery = smokeWin->findChild<QQuickItem*>(
                                        QStringLiteral("galleryView"));
                                    if (!topHud || !rightTools || !gallery) {
                                        QCoreApplication::exit(11);
                                        return;
                                    }
                                    qmlShellCtrl->setInspectorOpen(false);
                                    qmlShellCtrl->setInspectorPinned(false);
                                    QCoreApplication::processEvents();
                                    const qreal hudW0 = topHud->width();
                                    const qreal toolsX0 = rightTools->mapToScene(QPointF(0, 0)).x();
                                    const qreal galW0 = gallery->width();
                                    qmlShellCtrl->setInspectorOpen(true);
                                    QCoreApplication::processEvents();
                                    const qreal galWFloat = gallery->width();
                                    const bool floatUnchanged = qAbs(galWFloat - galW0) < 0.5;
                                    qmlShellCtrl->setInspectorPinned(true);
                                    QTimer::singleShot(
                                        320, smokeWin,
                                        [smokeWin, topHud, rightTools, gallery, hudW0, toolsX0,
                                         galW0, floatUnchanged]() {
                                            const qreal hudW1 = topHud->width();
                                            const qreal toolsX1 =
                                                rightTools->mapToScene(QPointF(0, 0)).x();
                                            const qreal galW1 = gallery->width();
                                            const bool hudStable = qAbs(hudW1 - hudW0) < 0.5 &&
                                                                   qAbs(toolsX1 - toolsX0) < 0.5;
                                            const bool galleryShrank = (galW0 - galW1) > 250.0;
                                            qInfo().noquote()
                                                << QStringLiteral(
                                                       "[Smoke Inspector] hudW=%1->%2 "
                                                       "toolsX=%3->%4 galW=%5->%6 floatOk=%7")
                                                       .arg(hudW0, 0, 'f', 1)
                                                       .arg(hudW1, 0, 'f', 1)
                                                       .arg(toolsX0, 0, 'f', 1)
                                                       .arg(toolsX1, 0, 'f', 1)
                                                       .arg(galW0, 0, 'f', 1)
                                                       .arg(galW1, 0, 'f', 1)
                                                       .arg(floatUnchanged ? 1 : 0);
                                            if (!hudStable || !floatUnchanged || !galleryShrank) {
                                                QCoreApplication::exit(12);
                                                return;
                                            }

                                            // 阶段 4：验证 PreferencesModal 7 个懒加载 Tab 与 ShortcutRegistry 零报错实例化
                                            smokeWin->setProperty("preferencesModalOpen", true);
                                            QCoreApplication::processEvents();
                                            auto* tabLoader = smokeWin->findChild<QObject*>(
                                                QStringLiteral("preferencesTabLoader"));
                                            bool prefsOk = (tabLoader != nullptr);
                                            const QStringList tabs = {
                                                QStringLiteral("appearance"),
                                                QStringLiteral("browse"),
                                                QStringLiteral("performance"),
                                                QStringLiteral("workflow"),
                                                QStringLiteral("ai"),
                                                QStringLiteral("mcp"),
                                                QStringLiteral("shortcuts"),
                                            };
                                            for (const QString& tabId : tabs) {
                                                if (!prefsOk) break;
                                                smokeWin->setProperty("preferencesModalTab", tabId);
                                                QCoreApplication::processEvents();
                                                QObject* loadedItem =
                                                    tabLoader->property("item").value<QObject*>();
                                                const int status =
                                                    tabLoader->property("status").toInt();
                                                // QQuickLoader::Ready == 1
                                                if (loadedItem == nullptr || status != 1) {
                                                    qWarning().noquote()
                                                        << QStringLiteral(
                                                               "[Smoke Prefs] tab=%1 failed status=%2")
                                                               .arg(tabId)
                                                               .arg(status);
                                                    prefsOk = false;
                                                }
                                            }
                                            smokeWin->setProperty("preferencesModalOpen", false);
                                            QCoreApplication::processEvents();
                                            qInfo().noquote()
                                                << QStringLiteral("[Smoke Prefs] 5 tabs lazy-loaded=%1")
                                                       .arg(prefsOk ? 1 : 0);
                                            QCoreApplication::exit(prefsOk ? 0 : 13);
                                        });
                                });
                        });
                });
        });

    QObject::connect(qmlEngineCtrl, &miaopic::EngineController::pingFailed, &app,
                     []() { QCoreApplication::exit(3); });
    QTimer::singleShot(8000, &app, []() { QCoreApplication::exit(4); });
    QTimer::singleShot(0, qmlEngineCtrl, [qmlEngineCtrl]() {
        qmlEngineCtrl->ping(QStringLiteral("smoke-test"), 50);
    });

    return app.exec();
}
