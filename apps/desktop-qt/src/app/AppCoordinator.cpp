#include "app/AppCoordinator.h"

#include <QCoreApplication>
#include <QDir>
#include <QFileInfo>
#include <QGuiApplication>
#include <QQmlApplicationEngine>
#include <QQuickWindow>
#include <QScreen>
#include <QThreadPool>

#include <algorithm>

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

namespace miaopic {

AppCoordinator::AppCoordinator(QObject* parent)
    : QObject(parent),
      m_appShellController(nullptr),
      m_hdrDisplayMonitor(nullptr),
      m_engineController(nullptr),
      m_mediaLabController(nullptr),
      m_libraryController(nullptr),
      m_importController(nullptr),
      m_organizeController(nullptr),
      m_searchController(nullptr),
      m_transferController(nullptr),
      m_boardController(nullptr),
      m_pluginController(nullptr),
      m_syncController(nullptr),
      m_assetContextController(nullptr),
      m_studioController(nullptr),
      m_bgStartupDeferTimer(this),
      m_idleTrimTimer(this) {
    // 首屏打开素材库后延后 1.2s 再启动后台全量预生成与 NAS 预热，
    // 避免与首屏可见卡片争抢 SSD I/O、SQLite 与 2 并发重型解码闸门
    m_bgStartupDeferTimer.setSingleShot(true);
    m_bgStartupDeferTimer.setInterval(1200);

    // 窗口失焦 / 最小化 15 秒后主动收缩 Rust 缩略图内存 LRU、QML JS 堆与 Windows 进程堆
    m_idleTrimTimer.setSingleShot(true);
    m_idleTrimTimer.setInterval(15'000);
}

AppCoordinator::~AppCoordinator() {
    teardown();
    if (m_singletonsRegistered) {
        resetSingletons();
        m_singletonsRegistered = false;
    }
}

QIcon AppCoordinator::loadAppIcon() {
    QIcon appIcon;
    for (const int sz : {16, 24, 32, 48, 64, 128, 256}) {
        appIcon.addFile(QStringLiteral(":/qt/qml/MiaoPic/icons/app-icon-%1.png").arg(sz),
                        QSize(sz, sz));
    }
    return appIcon;
}

void AppCoordinator::registerSingletons() {
    AppShellController::setSingletonInstance(&m_appShellController);
    HdrDisplayMonitor::setSingletonInstance(&m_hdrDisplayMonitor);
    EngineController::setSingletonInstance(&m_engineController);
    MediaLabController::setSingletonInstance(&m_mediaLabController);
    LibraryController::setSingletonInstance(&m_libraryController);
    ImportController::setSingletonInstance(&m_importController);
    OrganizeController::setSingletonInstance(&m_organizeController);
    SearchController::setSingletonInstance(&m_searchController);
    TransferController::setSingletonInstance(&m_transferController);
    BoardController::setSingletonInstance(&m_boardController);
    PluginController::setSingletonInstance(&m_pluginController);
    SyncController::setSingletonInstance(&m_syncController);
    AssetContextController::setSingletonInstance(&m_assetContextController);
    StudioController::setSingletonInstance(&m_studioController);
    m_singletonsRegistered = true;
}

void AppCoordinator::resetSingletons() {
    StudioController::setSingletonInstance(nullptr);
    AssetContextController::setSingletonInstance(nullptr);
    SyncController::setSingletonInstance(nullptr);
    PluginController::setSingletonInstance(nullptr);
    BoardController::setSingletonInstance(nullptr);
    TransferController::setSingletonInstance(nullptr);
    SearchController::setSingletonInstance(nullptr);
    OrganizeController::setSingletonInstance(nullptr);
    ImportController::setSingletonInstance(nullptr);
    LibraryController::setSingletonInstance(nullptr);
    MediaLabController::setSingletonInstance(nullptr);
    EngineController::setSingletonInstance(nullptr);
    HdrDisplayMonitor::setSingletonInstance(nullptr);
    AppShellController::setSingletonInstance(nullptr);
}

void AppCoordinator::initialize(QGuiApplication& app, const FontLoadSummary& fonts,
                                const Options& opts) {
    m_disableBackgroundPregen = opts.disableBackgroundPregen;

    m_appShellController.setFontFamilies(fonts.uiFamily, fonts.monoFamily,
                                         fonts.usingBundledPrimary, fonts.bundledFileName);
    m_appShellController.initialize(opts.customConfigDir);
    m_appShellController.refreshTextEngineSummary();

    m_engineController.initialize();
    m_mediaLabController.initialize();
    m_libraryController.initialize(&m_engineController, m_mediaLabController.registry(),
                                   &m_appShellController, opts.customConfigDir);
    m_importController.initialize(&m_engineController, &m_libraryController, &m_appShellController);
    m_organizeController.initialize(&m_engineController, &m_libraryController,
                                    &m_appShellController);
    m_searchController.initialize(&m_engineController, &m_libraryController, &m_appShellController);
    m_transferController.initialize(&m_libraryController, m_mediaLabController.registry(),
                                    m_mediaLabController.decodePool(), &m_appShellController);
    m_boardController.initialize(&m_engineController, &m_libraryController,
                                 m_mediaLabController.registry(), &m_appShellController);
    m_pluginController.initialize(&m_engineController, &m_libraryController, &m_organizeController,
                                  &m_appShellController);
    m_syncController.initialize(&m_engineController, &m_libraryController, &m_boardController,
                                m_mediaLabController.registry(), &m_appShellController,
                                opts.customConfigDir);
    m_assetContextController.initialize(&m_engineController, &m_libraryController,
                                        &m_organizeController, &m_boardController,
                                        m_mediaLabController.registry(),
                                        m_mediaLabController.decodePool(), &m_appShellController);
    m_studioController.initialize(&m_engineController, &m_libraryController,
                                  m_mediaLabController.registry(), &m_appShellController);

    registerSingletons();

    connect(&m_bgStartupDeferTimer, &QTimer::timeout, this, [this]() {
        m_startupBgSettled = true;
        syncThumbConfig();
    });

    syncThumbConfig();

    // `refreshDisplayProfile()` 同时发 `displayProfileChanged` 与 `thumbConfigChanged`，仅连后者防双重配置
    connect(&m_appShellController, &AppShellController::thumbConfigChanged, this,
            &AppCoordinator::syncThumbConfig);
    connect(&m_appShellController, &AppShellController::galleryFastScrollingChanged, this,
            [this]() {
                m_mediaLabController.setFastScrolling(m_appShellController.galleryFastScrolling());
            });
    connect(&m_libraryController, &LibraryController::libraryStateChanged, this,
            &AppCoordinator::syncThumbConfig);
    connect(&m_syncController, &SyncController::syncStateChanged, this,
            &AppCoordinator::syncThumbConfig);
    connect(&m_mediaLabController, &MediaLabController::thumbCacheCleared, &m_libraryController,
            &LibraryController::reloadAllThumbnails);

    // 导入进行中先暂避后台预生成避免抢占磁盘 I/O；导入完成 / 外部目录监听新增素材后静默补齐
    connect(&m_importController, &ImportController::progressChanged, this, [this]() {
        if (m_importController.importing() && m_mediaLabController.thumbPregenActive()) {
            m_pausedPregenForImport = true;
            m_mediaLabController.cancelBackgroundThumbPregen();
        }
    });
    connect(&m_importController, &ImportController::importCompleted, this,
            [this](bool /*cancelled*/, int created, int /*failed*/, int /*duplicates*/) {
                const bool shouldResume = m_pausedPregenForImport;
                m_pausedPregenForImport = false;
                if (created > 0 || shouldResume) {
                    triggerBgPregenIfEnabled();
                }
            });
    connect(&m_importController, &ImportController::importFailed, this,
            [this](const QString&, const QString&) {
                if (m_pausedPregenForImport) {
                    m_pausedPregenForImport = false;
                    triggerBgPregenIfEnabled();
                }
            });
    connect(&m_libraryController, &LibraryController::watchBatchReceived, this,
            [this](const QString& /*rootId*/, int created, int restored, int /*markedOffline*/) {
                if (created > 0 || restored > 0) {
                    triggerBgPregenIfEnabled();
                }
            });
    connect(&m_syncController, &SyncController::syncCompleted, this,
            [this](bool ok, const QString&) {
                if (!ok || !m_libraryController.libraryOpen()) {
                    return;
                }
                if (m_syncController.isNasShared() && !m_syncController.nasRootPath().isEmpty()) {
                    const QString syncDir = QDir(m_syncController.nasRootPath())
                                                .filePath(QStringLiteral(".miaopic-sync"));
                    m_mediaLabController.startNasThumbPrewarm(m_libraryController.currentDbPath(),
                                                              syncDir);
                } else {
                    triggerBgPregenIfEnabled();
                }
            });

    connect(&app, &QCoreApplication::aboutToQuit, this, &AppCoordinator::teardown);
}

QQuickWindow* AppCoordinator::attachQmlEngine(QQmlApplicationEngine& engine, QGuiApplication& app,
                                              const QIcon& appIcon) {
    connect(&m_idleTrimTimer, &QTimer::timeout, this, [this, &engine]() {
        m_mediaLabController.trimMemory(32);
        engine.collectGarbage();
#ifdef Q_OS_WIN
        _heapmin();
        HeapCompact(GetProcessHeap(), 0);
#endif
    });
    connect(&app, &QGuiApplication::applicationStateChanged, this,
            [this](Qt::ApplicationState state) {
                if (state == Qt::ApplicationActive) {
                    m_idleTrimTimer.stop();
                } else {
                    m_idleTrimTimer.start();
                }
            });

    engine.addImageProvider(QStringLiteral("miaopic-thumb"),
                            m_mediaLabController.createThumbProvider());
    engine.addImageProvider(QStringLiteral("miaopic-preview"),
                            m_mediaLabController.createPreviewProvider());

    connect(
        &engine, &QQmlApplicationEngine::objectCreationFailed, &app,
        []() { QCoreApplication::exit(-1); }, Qt::QueuedConnection);

    engine.loadFromModule("MiaoPic", "Main");

    if (engine.rootObjects().isEmpty()) {
        return nullptr;
    }

    auto* mainWindow = qobject_cast<QQuickWindow*>(engine.rootObjects().first());
    if (mainWindow != nullptr) {
        if (!appIcon.isNull()) {
            mainWindow->setIcon(appIcon);
        }
        if (const QScreen* scr = mainWindow->screen() != nullptr
                                     ? mainWindow->screen()
                                     : QGuiApplication::primaryScreen()) {
            const QRect avail = scr->availableGeometry();
            const int cx = avail.x() + std::max(0, (avail.width() - mainWindow->width()) / 2);
            const int cy = avail.y() + std::max(0, (avail.height() - mainWindow->height()) / 2);
            mainWindow->setPosition(cx, cy);
        }
        m_appShellController.attachWindow(mainWindow);
        m_hdrDisplayMonitor.attachWindow(mainWindow);
    }
    return mainWindow;
}

void AppCoordinator::syncThumbConfig() {
    QString syncDir;
    const bool nasShared =
        m_syncController.isNasShared() && !m_syncController.nasRootPath().isEmpty();
    if (nasShared) {
        syncDir = QDir(m_syncController.nasRootPath()).filePath(QStringLiteral(".miaopic-sync"));
    } else if (m_appShellController.syncThumbsToLibrary() && m_libraryController.libraryOpen()) {
        const QString remote = m_syncController.remotePath().trimmed();
        if (!remote.isEmpty()) {
            syncDir = remote;
        } else {
            const QString dbPath = m_libraryController.currentDbPath();
            if (!dbPath.isEmpty()) {
                // 使用隐藏 `.miaopic-sync` 避免在用户原图目录直接生成可见 `thumbs/` 文件夹
                syncDir = QDir(QFileInfo(dbPath).absolutePath())
                              .filePath(QStringLiteral(".miaopic-sync"));
            }
        }
    }

    const int recBucket = m_appShellController.recommendedThumbBucket();
    const QString thumbCfgKey = QStringLiteral("%1|%2|%3|%4|%5")
                                    .arg(m_appShellController.thumbMode())
                                    .arg(m_appShellController.displayTierCode())
                                    .arg(recBucket)
                                    .arg(m_appShellController.thumbDiskQuotaMb())
                                    .arg(syncDir);
    if (thumbCfgKey != m_lastThumbCfgKey) {
        m_lastThumbCfgKey = thumbCfgKey;
        m_mediaLabController.syncThumbEngineConfig(
            m_appShellController.thumbMode(), m_appShellController.displayTierCode(), recBucket,
            m_appShellController.thumbDiskQuotaMb(), syncDir);
    }
    m_mediaLabController.setBackgroundPregenTarget(
        m_libraryController.libraryOpen() ? m_libraryController.currentDbPath() : QString(),
        recBucket);

    if (m_libraryController.libraryOpen() && !m_startupBgSettled) {
        if (!m_bgStartupDeferTimer.isActive()) {
            m_bgStartupDeferTimer.start();
        }
        return;
    }

    if (nasShared && m_libraryController.libraryOpen()) {
        const QString dbPath = m_libraryController.currentDbPath();
        const QString nextKey = dbPath + QLatin1Char('|') + syncDir;
        if (!dbPath.isEmpty() && nextKey != m_lastPrewarmKey) {
            m_lastPrewarmKey = nextKey;
            m_mediaLabController.startNasThumbPrewarm(dbPath, syncDir);
        }
    } else if (!m_lastPrewarmKey.isEmpty()) {
        m_lastPrewarmKey.clear();
        m_mediaLabController.cancelNasThumbPrewarm();
    }

    const bool wantBgPregen =
        !m_disableBackgroundPregen && m_libraryController.libraryOpen() &&
        m_appShellController.thumbGenMode() == QStringLiteral("background");
    if (wantBgPregen) {
        const QString dbPath = m_libraryController.currentDbPath();
        const QString nextBgKey = QStringLiteral("%1|%2|%3|%4")
                                      .arg(dbPath, m_appShellController.thumbMode())
                                      .arg(recBucket)
                                      .arg(m_appShellController.thumbDiskQuotaMb());
        if (!dbPath.isEmpty() && nextBgKey != m_lastBgPregenKey) {
            m_lastBgPregenKey = nextBgKey;
            m_mediaLabController.startBackgroundThumbPregen(dbPath, recBucket);
        }
    } else if (!m_lastBgPregenKey.isEmpty() ||
               m_appShellController.thumbGenMode() != QStringLiteral("background")) {
        m_lastBgPregenKey.clear();
        m_mediaLabController.cancelBackgroundThumbPregen();
    }
}

void AppCoordinator::triggerBgPregenIfEnabled() {
    if (m_disableBackgroundPregen || !m_libraryController.libraryOpen() ||
        m_appShellController.thumbGenMode() != QStringLiteral("background")) {
        return;
    }
    const QString dbPath = m_libraryController.currentDbPath();
    if (!dbPath.isEmpty()) {
        m_mediaLabController.startBackgroundThumbPregen(
            dbPath, m_appShellController.recommendedThumbBucket());
    }
}

void AppCoordinator::teardown() {
    if (m_tornDown) {
        return;
    }
    m_tornDown = true;
    m_bgStartupDeferTimer.stop();
    m_idleTrimTimer.stop();
    m_boardController.flushDirtyPatchSync();
    m_appShellController.saveState();
    m_hdrDisplayMonitor.attachWindow(nullptr);
    m_appShellController.attachWindow(nullptr);
    m_mediaLabController.shutdown();
    QThreadPool::globalInstance()->waitForDone(2000);
    m_libraryController.shutdown();
    m_engineController.shutdown();
}

}  // namespace miaopic
