#include <QDebug>
#include <QDir>
#include <QElapsedTimer>
#include <QFileInfo>
#include <QGuiApplication>
#include <QIcon>
#include <QMouseEvent>
#include <QPointingDevice>
#include <QQmlApplicationEngine>
#include <QQuickItem>
#include <QQuickStyle>
#include <QQuickWindow>
#include <QScreen>
#include <QThreadPool>
#include <QTimer>

#ifdef Q_OS_WIN
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <malloc.h>
#include <windows.h>
#endif

#include "controllers/AppShellController.h"
#include "controllers/AssetContextController.h"
#include "controllers/BoardController.h"
#include "controllers/EngineController.h"
#include "controllers/ImportController.h"
#include "controllers/LibraryController.h"
#include "controllers/MediaLabController.h"
#include "controllers/OrganizeController.h"
#include "controllers/PluginController.h"
#include "controllers/SearchController.h"
#include "controllers/StudioController.h"
#include "controllers/SyncController.h"
#include "controllers/TransferController.h"
#include "platform/FontLoader.h"
#include "platform/HdrDisplayMonitor.h"

int main(int argc, char* argv[]) {
    QElapsedTimer startupTimer;
    startupTimer.start();

#ifdef Q_OS_WIN
    // 1. 强制使用 FreeType 后端：支持 Noto Sans SC VF 连续 wght 轴 + 纯净灰度抗锯齿（无 ClearType 彩边）
    if (qEnvironmentVariableIsEmpty("QT_QPA_PLATFORM")) {
        qputenv("QT_QPA_PLATFORM", "windows:fontengine=freetype");
    }
#endif

    // 2. Windows 多屏异构 DPI 严格 1:1 透传（保持 150% 精确分数缩放，不做整数取整）
    QGuiApplication::setHighDpiScaleFactorRoundingPolicy(
        Qt::HighDpiScaleFactorRoundingPolicy::PassThrough);

    QGuiApplication app(argc, argv);
    app.setOrganizationName(QStringLiteral("MiaoPic"));
    app.setApplicationName(QStringLiteral("MiaoPic"));
    app.setApplicationVersion(QStringLiteral("3.0.0"));

    // 3. 全局关闭距离场（SDF），切回原生光栅化（消除 12-16px 中文发粘发糊）
    QQuickWindow::setTextRenderType(QQuickWindow::NativeTextRendering);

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

    // 4. 启动期注册内置思源黑体可变字体（Noto Sans SC VF，SIL OFL 1.1）
    const miaopic::FontLoadSummary fonts = miaopic::FontLoader::installApplicationFonts(app);

    const bool smokeMode = app.arguments().contains(QStringLiteral("--smoke-test"));

    // 声明顺序重要：控制器与线程池先构造、后析构
    miaopic::AppShellController appShellController(nullptr);
    appShellController.setFontFamilies(fonts.uiFamily, fonts.monoFamily, fonts.usingBundledPrimary,
                                       fonts.bundledFileName);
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

    // 同步显示器探针档位、缩略图渲染档位（性能/质量）、磁盘配额、跨设备/NAS L2.5 共享目录与后台预生成策略至 Rust 缩略图引擎
    QString lastThumbCfgKey;
    QString lastPrewarmKey;
    QString lastBgPregenKey;
    // 首屏打开素材库后延后 1.2s 再启动后台全量预生成与 NAS 预热，避免与首屏可见卡片争抢 SSD I/O、SQLite 与 2 并发重型解码闸门
    bool startupBgSettled = false;
    QTimer bgStartupDeferTimer(&app);
    bgStartupDeferTimer.setSingleShot(true);
    bgStartupDeferTimer.setInterval(1200);

    auto syncThumbConfig = [&appShellController, &libraryController, &syncController,
                            &mediaLabController, &lastThumbCfgKey, &lastPrewarmKey,
                            &lastBgPregenKey, &startupBgSettled, &bgStartupDeferTimer,
                            smokeMode]() mutable {
        QString syncDir;
        const bool nasShared =
            syncController.isNasShared() && !syncController.nasRootPath().isEmpty();
        if (nasShared) {
            syncDir = QDir(syncController.nasRootPath()).filePath(QStringLiteral(".miaopic-sync"));
        } else if (appShellController.syncThumbsToLibrary() && libraryController.libraryOpen()) {
            const QString remote = syncController.remotePath().trimmed();
            if (!remote.isEmpty()) {
                syncDir = remote;
            } else {
                const QString dbPath = libraryController.currentDbPath();
                if (!dbPath.isEmpty()) {
                    // 使用隐藏 `.miaopic-sync` 避免在用户原图目录直接生成可见 `thumbs/` 文件夹
                    syncDir = QDir(QFileInfo(dbPath).absolutePath())
                                  .filePath(QStringLiteral(".miaopic-sync"));
                }
            }
        }
        const int recBucket = appShellController.recommendedThumbBucket();
        const QString thumbCfgKey = QStringLiteral("%1|%2|%3|%4|%5")
                                        .arg(appShellController.thumbMode())
                                        .arg(appShellController.displayTierCode())
                                        .arg(recBucket)
                                        .arg(appShellController.thumbDiskQuotaMb())
                                        .arg(syncDir);
        if (thumbCfgKey != lastThumbCfgKey) {
            lastThumbCfgKey = thumbCfgKey;
            mediaLabController.syncThumbEngineConfig(
                appShellController.thumbMode(), appShellController.displayTierCode(), recBucket,
                appShellController.thumbDiskQuotaMb(), syncDir);
        }
        mediaLabController.setBackgroundPregenTarget(
            libraryController.libraryOpen() ? libraryController.currentDbPath() : QString(),
            recBucket);

        if (libraryController.libraryOpen() && !startupBgSettled) {
            if (!bgStartupDeferTimer.isActive()) {
                bgStartupDeferTimer.start();
            }
            return;
        }

        if (nasShared && libraryController.libraryOpen()) {
            const QString dbPath = libraryController.currentDbPath();
            const QString nextKey = dbPath + QLatin1Char('|') + syncDir;
            if (!dbPath.isEmpty() && nextKey != lastPrewarmKey) {
                lastPrewarmKey = nextKey;
                mediaLabController.startNasThumbPrewarm(dbPath, syncDir);
            }
        } else if (!lastPrewarmKey.isEmpty()) {
            lastPrewarmKey.clear();
            mediaLabController.cancelNasThumbPrewarm();
        }

        const bool wantBgPregen =
            !smokeMode && libraryController.libraryOpen() &&
            appShellController.thumbGenMode() == QStringLiteral("background");
        if (wantBgPregen) {
            const QString dbPath = libraryController.currentDbPath();
            const QString nextBgKey = QStringLiteral("%1|%2|%3|%4")
                                          .arg(dbPath, appShellController.thumbMode())
                                          .arg(recBucket)
                                          .arg(appShellController.thumbDiskQuotaMb());
            if (!dbPath.isEmpty() && nextBgKey != lastBgPregenKey) {
                lastBgPregenKey = nextBgKey;
                mediaLabController.startBackgroundThumbPregen(dbPath, recBucket);
            }
        } else if (!lastBgPregenKey.isEmpty() ||
                   appShellController.thumbGenMode() != QStringLiteral("background")) {
            lastBgPregenKey.clear();
            mediaLabController.cancelBackgroundThumbPregen();
        }
    };
    QObject::connect(&bgStartupDeferTimer, &QTimer::timeout, &app,
                     [&startupBgSettled, syncThumbConfig]() mutable {
                         startupBgSettled = true;
                         syncThumbConfig();
                     });
    syncThumbConfig();
    // `refreshDisplayProfile()` 同时发 `displayProfileChanged` 与 `thumbConfigChanged`，仅连后者防双重配置
    QObject::connect(&appShellController, &miaopic::AppShellController::thumbConfigChanged, &app,
                     syncThumbConfig);
    QObject::connect(&appShellController, &miaopic::AppShellController::galleryFastScrollingChanged,
                     &app, [&appShellController, &mediaLabController]() {
                         mediaLabController.setFastScrolling(
                             appShellController.galleryFastScrolling());
                     });
    QObject::connect(&libraryController, &miaopic::LibraryController::libraryStateChanged, &app,
                     syncThumbConfig);
    QObject::connect(&syncController, &miaopic::SyncController::syncStateChanged, &app,
                     syncThumbConfig);
    QObject::connect(&mediaLabController, &miaopic::MediaLabController::thumbCacheCleared,
                     &libraryController, &miaopic::LibraryController::reloadAllThumbnails);

    // 导入进行中先暂避后台预生成避免抢占磁盘 I/O；导入完成 / 外部目录监听新增素材后，若启用「后台自动预生成」则立即静默补齐
    bool pausedPregenForImport = false;
    auto triggerBgPregenIfEnabled = [&appShellController, &libraryController, &mediaLabController,
                                     smokeMode]() {
        if (smokeMode || !libraryController.libraryOpen() ||
            appShellController.thumbGenMode() != QStringLiteral("background")) {
            return;
        }
        const QString dbPath = libraryController.currentDbPath();
        if (!dbPath.isEmpty()) {
            mediaLabController.startBackgroundThumbPregen(
                dbPath, appShellController.recommendedThumbBucket());
        }
    };
    QObject::connect(&importController, &miaopic::ImportController::progressChanged, &app,
                     [&importController, &mediaLabController, &pausedPregenForImport]() {
                         if (importController.importing() && mediaLabController.thumbPregenActive()) {
                             pausedPregenForImport = true;
                             mediaLabController.cancelBackgroundThumbPregen();
                         }
                     });
    QObject::connect(&importController, &miaopic::ImportController::importCompleted, &app,
                     [triggerBgPregenIfEnabled, &pausedPregenForImport](
                         bool /*cancelled*/, int created, int /*failed*/, int /*duplicates*/) {
                         const bool shouldResume = pausedPregenForImport;
                         pausedPregenForImport = false;
                         if (created > 0 || shouldResume) {
                             triggerBgPregenIfEnabled();
                         }
                     });
    QObject::connect(&importController, &miaopic::ImportController::importFailed, &app,
                     [triggerBgPregenIfEnabled, &pausedPregenForImport](const QString&,
                                                                        const QString&) {
                         if (pausedPregenForImport) {
                             pausedPregenForImport = false;
                             triggerBgPregenIfEnabled();
                         }
                     });
    QObject::connect(&libraryController, &miaopic::LibraryController::watchBatchReceived, &app,
                     [triggerBgPregenIfEnabled](const QString& /*rootId*/, int created,
                                                int restored, int /*markedOffline*/) {
                         if (created > 0 || restored > 0) {
                             triggerBgPregenIfEnabled();
                         }
                     });
    QObject::connect(&syncController, &miaopic::SyncController::syncCompleted, &app,
                     [&libraryController, &syncController, &mediaLabController,
                      triggerBgPregenIfEnabled](bool ok, const QString&) {
                         if (!ok || !libraryController.libraryOpen()) {
                             return;
                         }
                         if (syncController.isNasShared() && !syncController.nasRootPath().isEmpty()) {
                             const QString syncDir = QDir(syncController.nasRootPath())
                                                         .filePath(QStringLiteral(".miaopic-sync"));
                             mediaLabController.startNasThumbPrewarm(
                                 libraryController.currentDbPath(), syncDir);
                         } else {
                             triggerBgPregenIfEnabled();
                         }
                     });

    // 退出前严格遵循 AGENTS.md §3.1 顺序：
    // 同步刷白板改动 → 保存 UI 状态 → 排空缩略图/NAS预热/全局预览池（释放 library.db 读句柄）→ 停监听/WAL checkpoint/释锁 → 关闭 Tokio
    bool tornDown = false;
    auto teardownAll = [&tornDown, &bgStartupDeferTimer, &appShellController, &hdrDisplayMonitor,
                        &boardController, &libraryController, &mediaLabController,
                        &engineController]() {
        if (tornDown) {
            return;
        }
        tornDown = true;
        bgStartupDeferTimer.stop();
        boardController.flushDirtyPatchSync();
        appShellController.saveState();
        hdrDisplayMonitor.attachWindow(nullptr);
        appShellController.attachWindow(nullptr);
        mediaLabController.shutdown();
        QThreadPool::globalInstance()->waitForDone(2000);
        libraryController.shutdown();
        engineController.shutdown();
    };
    QObject::connect(&app, &QCoreApplication::aboutToQuit, &app, teardownAll);

    QQmlApplicationEngine engine;

    // 窗口失焦 / 最小化 15 秒后主动收缩 Rust 缩略图内存 LRU、QML JS 堆与 Windows 进程堆，抑制长时间运行内存膨胀
    QTimer idleTrimTimer(&app);
    idleTrimTimer.setSingleShot(true);
    idleTrimTimer.setInterval(15'000);
    QObject::connect(&idleTrimTimer, &QTimer::timeout, &app, [&mediaLabController, &engine]() {
        mediaLabController.trimMemory(32);
        engine.collectGarbage();
#ifdef Q_OS_WIN
        _heapmin();
        HeapCompact(GetProcessHeap(), 0);
#endif
    });
    QObject::connect(&app, &QGuiApplication::applicationStateChanged, &app,
                     [&idleTrimTimer](Qt::ApplicationState state) {
                         if (state == Qt::ApplicationActive) {
                             idleTrimTimer.stop();
                         } else {
                             idleTrimTimer.start();
                         }
                     });
    engine.addImageProvider(QStringLiteral("miaopic-thumb"),
                            mediaLabController.createThumbProvider());
    engine.addImageProvider(QStringLiteral("thumb"),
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

    auto resetSingletons = []() {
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
        miaopic::MediaLabController::setSingletonInstance(nullptr);
        miaopic::EngineController::setSingletonInstance(nullptr);
        miaopic::AppShellController::setSingletonInstance(nullptr);
        miaopic::HdrDisplayMonitor::setSingletonInstance(nullptr);
    };

    if (smokeMode) {
        if (engine.rootObjects().isEmpty()) {
            teardownAll();
            resetSingletons();
            return 2;
        }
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
        auto* qmlSyncCtrl =
            engine.singletonInstance<miaopic::SyncController*>("MiaoPic", "SyncController");
        auto* qmlAssetCtxCtrl =
            engine.singletonInstance<miaopic::AssetContextController*>("MiaoPic", "AssetContextController");
        const bool requireBundledFonts =
            app.arguments().contains(QStringLiteral("--require-bundled-fonts"));
        if (qmlShellCtrl != &appShellController || qmlEngineCtrl != &engineController ||
            !qmlEngineCtrl->ready() || qmlMediaCtrl != &mediaLabController ||
            qmlLibraryCtrl != &libraryController || qmlImportCtrl != &importController ||
            qmlOrganizeCtrl != &organizeController || qmlSearchCtrl != &searchController ||
            qmlTransferCtrl != &transferController || qmlBoardCtrl != &boardController ||
            qmlPluginCtrl != &pluginController || qmlSyncCtrl != &syncController ||
            qmlAssetCtxCtrl != &assetContextController) {
            teardownAll();
            resetSingletons();
            return 5;
        }
        if (requireBundledFonts && !fonts.usingBundledPrimary) {
            qCritical() << "[Smoke] Bundled Noto Sans SC VF font was not loaded from assets/fonts!";
            teardownAll();
            resetSingletons();
            return 6;
        }
        qInfo().noquote()
            << QStringLiteral("[Smoke] coldStart=%1ms, uiFont=%2, bundledNoto=%3 (%4), sidebarW=%5, db=%6")
                   .arg(coldStartMs, 0, 'f', 1)
                   .arg(qmlShellCtrl->uiFontFamily())
                   .arg(fonts.usingBundledPrimary ? 1 : 0)
                   .arg(fonts.bundledFileName.isEmpty() ? QStringLiteral("fallback") : fonts.bundledFileName)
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
    resetSingletons();
    return exitCode;
}
