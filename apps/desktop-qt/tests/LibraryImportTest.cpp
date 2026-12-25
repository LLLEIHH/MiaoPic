#include <QClipboard>
#include <QDir>
#include <QFile>
#include <QGuiApplication>
#include <QImage>
#include <QSignalSpy>
#include <QTemporaryDir>
#include <QtTest/QtTest>

#include "controllers/AppShellController.h"
#include "controllers/EngineController.h"
#include "controllers/ImportController.h"
#include "controllers/LibraryController.h"
#include "models/FolderTreeModel.h"
#include "providers/MediaImageProvider.h"
#include "providers/MediaRegistry.h"

namespace {

bool writePng(const QString& path, int w, int h, const QColor& color) {
    QImage img(w, h, QImage::Format_RGBA8888);
    img.fill(color);
    return img.save(path, "PNG");
}

void buildFakeEagleLibrary(const QString& rootDir, int itemCount) {
    QDir().mkpath(rootDir + QStringLiteral("/images"));
    QFile meta(rootDir + QStringLiteral("/metadata.json"));
    QVERIFY(meta.open(QIODevice::WriteOnly | QIODevice::Truncate));
    meta.write(R"({"folders":[{"id":"F1","name":"视觉灵感","children":[{"id":"F2","name":"卡片排版","children":[]}]}]})");
    meta.close();

    for (int i = 0; i < itemCount; ++i) {
        const QString eid = QStringLiteral("EIG%1").arg(i, 4, 10, QLatin1Char('0'));
        const QString infoDir = rootDir + QStringLiteral("/images/%1.info").arg(eid);
        QDir().mkpath(infoDir);
        const QString imgName = QStringLiteral("sample_%1.png").arg(i, 4, 10, QLatin1Char('0'));
        const QString imgPath = infoDir + QStringLiteral("/") + imgName;
        QVERIFY(writePng(imgPath, 64, 48, QColor((i * 37) % 250, 90, 170)));

        const qint64 sz = QFileInfo(imgPath).size();
        const QString fid = (i % 2 == 0) ? QStringLiteral("F2") : QStringLiteral("F1");
        QFile itemMeta(infoDir + QStringLiteral("/metadata.json"));
        QVERIFY(itemMeta.open(QIODevice::WriteOnly | QIODevice::Truncate));
        const QString json =
            QStringLiteral(
                R"({"id":"%1","name":"sample_%2","ext":"png","width":64,"height":48,"size":%3,"folders":["%4"],"tags":["测试"],"palettes":[{"color":[64,128,192],"ratio":65}]})")
                .arg(eid)
                .arg(i, 4, 10, QLatin1Char('0'))
                .arg(sz)
                .arg(fid);
        itemMeta.write(json.toUtf8());
        itemMeta.close();
    }
}

}  // namespace

class LibraryImportTest final : public QObject {
    Q_OBJECT

private slots:
    void lockConflictReadOnlyAndTakeover();
    void eagleImportFolderTreeThumbAndOfflineRelocate();
    void batchImportCancelPreservesCommittedRows();
    void clipboardBitmapPasteImportsManagedAsset();
    void watcherAsyncStartAndImmediateShutdownSafe();
    void shutdownDuringOpenClearsBusyState();
};

void LibraryImportTest::lockConflictReadOnlyAndTakeover() {
    QTemporaryDir tmp;
    QVERIFY(tmp.isValid());
    const QString dbPath = tmp.filePath(QStringLiteral("library.db"));
    const QString lockPath = tmp.filePath(QStringLiteral(".miaopic-lock"));

    QFile lockFile(lockPath);
    QVERIFY(lockFile.open(QIODevice::WriteOnly | QIODevice::Truncate));
    lockFile.write(R"({"pid":888888,"host":"WORKSTATION-B","locked_at":1700000000000,"app_version":"2.0.0"})");
    lockFile.close();

    miaopic::AppShellController shell(nullptr);
    shell.initialize(tmp.filePath(QStringLiteral("cfg")));
    miaopic::EngineController engine(nullptr);
    QVERIFY(engine.initialize());
    miaopic::MediaRegistry registry;
    registry.setCacheRoot(tmp.filePath(QStringLiteral("cache")));

    miaopic::LibraryController lib(nullptr);
    lib.initialize(&engine, &registry, &shell, tmp.filePath(QStringLiteral("cfg")), false);

    miaopic::ImportController imp(nullptr);
    imp.initialize(&engine, &lib, &shell);

    // 1) 正常打开应触发锁冲突并打开 LibraryLockModal 状态
    lib.openLibrary(dbPath, false, false);
    QTRY_VERIFY_WITH_TIMEOUT(lib.lockConflictOpen(), 5000);
    QCOMPARE(lib.lockConflictOwner().value(QStringLiteral("host")).toString(),
             QStringLiteral("WORKSTATION-B"));
    QVERIFY(!lib.libraryOpen());

    // 2) 选择只读打开：成功打开且拦截写入
    lib.openReadOnlyAfterConflict();
    QTRY_VERIFY_WITH_TIMEOUT(lib.libraryOpen() && lib.readOnly(), 5000);
    QVERIFY(!lib.lockConflictOpen());
    QVERIFY(QFile::exists(lockPath));

    QSignalSpy toastSpy(&shell, &miaopic::AppShellController::toastChanged);
    imp.importPaths({tmp.path()});
    QVERIFY(!imp.importing());
    QVERIFY(toastSpy.count() >= 1);

    // 3) 强制接管：转为可写并初始化库，关闭后安全释放锁
    lib.openLibrary(dbPath, false, true);
    QTRY_VERIFY_WITH_TIMEOUT(lib.libraryOpen() && !lib.readOnly(), 5000);
    QVERIFY(QFile::exists(dbPath));

    lib.closeLibrary();
    QVERIFY(!QFile::exists(lockPath));
    engine.shutdown();
}

void LibraryImportTest::eagleImportFolderTreeThumbAndOfflineRelocate() {
    QTemporaryDir tmp;
    QVERIFY(tmp.isValid());
    const QString libDir = tmp.filePath(QStringLiteral("miao-lib"));
    const QString dbPath = libDir + QStringLiteral("/library.db");
    const QString eagleDir = tmp.filePath(QStringLiteral("Sample.library"));
    buildFakeEagleLibrary(eagleDir, 6);

    miaopic::AppShellController shell(nullptr);
    shell.initialize(tmp.filePath(QStringLiteral("cfg")));
    miaopic::EngineController engine(nullptr);
    QVERIFY(engine.initialize());
    miaopic::MediaRegistry registry;
    registry.setCacheRoot(tmp.filePath(QStringLiteral("cache")));
    QThreadPool decodePool;
    decodePool.setMaxThreadCount(2);

    miaopic::LibraryController lib(nullptr);
    lib.initialize(&engine, &registry, &shell, tmp.filePath(QStringLiteral("cfg")), false);
    lib.openLibrary(dbPath, false, false);
    QTRY_VERIFY_WITH_TIMEOUT(lib.libraryOpen(), 5000);

    miaopic::ImportController imp(nullptr);
    imp.initialize(&engine, &lib, &shell);

    QSignalSpy doneSpy(&imp, &miaopic::ImportController::importCompleted);
    imp.importEagleLibrary(eagleDir);
    QTRY_VERIFY_WITH_TIMEOUT(doneSpy.count() == 1, 10000);
    QCOMPARE(doneSpy.at(0).at(0).toBool(), false);
    QCOMPARE(doneSpy.at(0).at(1).toInt(), 6);

    // 等待快照刷新完成并校验文件夹树与瀑布流布局
    QTRY_COMPARE_WITH_TIMEOUT(lib.countAll(), 6, 5000);
    QCOMPARE(lib.totalFolderCount(), 2);

    auto* treeModel = qobject_cast<miaopic::FolderTreeModel*>(lib.folderModel());
    QVERIFY(treeModel != nullptr);
    QCOMPARE(treeModel->rowCount(), 1);
    const QString rootFolderId =
        treeModel->data(treeModel->index(0), miaopic::FolderTreeModel::FolderIdRole).toString();
    lib.toggleFolderExpanded(rootFolderId);
    QCOMPARE(treeModel->rowCount(), 2);

    // 验证确定性瀑布流坐标与真实缩略图出图管线
    lib.recomputeLayout(1000.0, 4, QStringLiteral("masonry"));
    QVERIFY(lib.buffer() != nullptr);
    QCOMPARE(lib.buffer()->totalCount(), 6u);
    const QString firstId = lib.cardAssetIdForIndex(0);
    QVERIFY(!firstId.isEmpty());

    miaopic::ThumbImageProvider provider(&registry, &decodePool);
    QQuickImageResponse* resp =
        provider.requestImageResponse(QStringLiteral("asset/") + firstId, QSize(400, 400));
    QSignalSpy imgSpy(resp, &QQuickImageResponse::finished);
    QTRY_VERIFY_WITH_TIMEOUT(imgSpy.count() == 1, 5000);
    QVERIFY2(resp->errorString().isEmpty(), qPrintable(resp->errorString()));
    auto* factory = resp->textureFactory();
    QVERIFY(factory != nullptr);
    QVERIFY(!factory->image().isNull());
    delete factory;
    resp->deleteLater();

    // 验证多槽目录监听已启动
    QTRY_VERIFY_WITH_TIMEOUT(lib.watcherCount() >= 1, 5000);

    // 模拟拔盘离线 → refreshOffline 标离线但不删元数据 → Relocate Root 恢复在线
    lib.stopAllWatchers();
    const QString movedEagle = tmp.filePath(QStringLiteral("MovedSample.library"));
    QVERIFY(QDir().rename(eagleDir, movedEagle));

    lib.refreshOffline();
    QTRY_COMPARE_WITH_TIMEOUT(lib.offlineRootCount(), 1, 5000);
    QCOMPARE(lib.countAll(), 6);

    const QString offlineRootId =
        lib.offlineRoots().first().toMap().value(QStringLiteral("id")).toString();
    lib.relocateRoot(offlineRootId, movedEagle);
    QTRY_COMPARE_WITH_TIMEOUT(lib.offlineRootCount(), 0, 5000);
    QCOMPARE(lib.countAll(), 6);

    lib.shutdown();
    decodePool.waitForDone();
    engine.shutdown();
}

void LibraryImportTest::batchImportCancelPreservesCommittedRows() {
    QTemporaryDir tmp;
    QVERIFY(tmp.isValid());
    const QString dbPath = tmp.filePath(QStringLiteral("cancel-lib/library.db"));
    const QString srcDir = tmp.filePath(QStringLiteral("src-imgs"));
    QDir().mkpath(srcDir);

    constexpr int kCount = 260;
    for (int i = 0; i < kCount; ++i) {
        QVERIFY(writePng(srcDir + QStringLiteral("/img_%1.png").arg(i, 3, 10, QLatin1Char('0')),
                         32, 32, QColor(i % 250, (i * 3) % 250, 120)));
    }

    miaopic::AppShellController shell(nullptr);
    shell.initialize(tmp.filePath(QStringLiteral("cfg")));
    miaopic::EngineController engine(nullptr);
    QVERIFY(engine.initialize());
    miaopic::MediaRegistry registry;
    miaopic::LibraryController lib(nullptr);
    lib.initialize(&engine, &registry, &shell, tmp.filePath(QStringLiteral("cfg")), false);
    lib.openLibrary(dbPath, false, false);
    QTRY_VERIFY_WITH_TIMEOUT(lib.libraryOpen(), 5000);

    miaopic::ImportController imp(nullptr);
    imp.initialize(&engine, &lib, &shell);

    bool cancelRequested = false;
    connect(&imp, &miaopic::ImportController::progressChanged, this, [&]() {
        if (!cancelRequested && imp.importing() && imp.doneCount() > 0 && !imp.taskId().isEmpty()) {
            cancelRequested = true;
            imp.cancelImport();
        }
    });

    QSignalSpy doneSpy(&imp, &miaopic::ImportController::importCompleted);
    imp.importPaths({srcDir}, QStringLiteral("managed"));
    QTRY_VERIFY_WITH_TIMEOUT(doneSpy.count() == 1, 20000);

    const bool wasCancelled = doneSpy.at(0).at(0).toBool();
    const int created = doneSpy.at(0).at(1).toInt();
    QVERIFY(wasCancelled);
    QVERIFY(created > 0);
    QVERIFY(created < kCount);

    QTRY_COMPARE_WITH_TIMEOUT(lib.countAll(), created, 5000);

    lib.shutdown();
    engine.shutdown();
}

void LibraryImportTest::clipboardBitmapPasteImportsManagedAsset() {
    QTemporaryDir tmp;
    QVERIFY(tmp.isValid());
    const QString dbPath = tmp.filePath(QStringLiteral("clip-lib/library.db"));

    miaopic::AppShellController shell(nullptr);
    shell.initialize(tmp.filePath(QStringLiteral("cfg")));
    miaopic::EngineController engine(nullptr);
    QVERIFY(engine.initialize());
    miaopic::MediaRegistry registry;
    miaopic::LibraryController lib(nullptr);
    lib.initialize(&engine, &registry, &shell, tmp.filePath(QStringLiteral("cfg")), false);
    lib.openLibrary(dbPath, false, false);
    QTRY_VERIFY_WITH_TIMEOUT(lib.libraryOpen(), 5000);

    miaopic::ImportController imp(nullptr);
    imp.initialize(&engine, &lib, &shell);

    QImage clipImg(40, 24, QImage::Format_RGBA8888);
    clipImg.fill(QColor(220, 70, 50));
    QGuiApplication::clipboard()->setImage(clipImg);

    QSignalSpy doneSpy(&imp, &miaopic::ImportController::importCompleted);
    imp.pasteFromClipboard();
    QTRY_VERIFY_WITH_TIMEOUT(doneSpy.count() == 1, 5000);
    QCOMPARE(doneSpy.at(0).at(1).toInt(), 1);
    QTRY_COMPARE_WITH_TIMEOUT(lib.countAll(), 1, 5000);

    // 再次粘贴同一位图应自动去重，不重复入库
    imp.pasteFromClipboard();
    QTRY_VERIFY_WITH_TIMEOUT(doneSpy.count() == 2, 5000);
    QCOMPARE(doneSpy.at(1).at(1).toInt(), 0);
    QCOMPARE(doneSpy.at(1).at(3).toInt(), 1);

    lib.shutdown();
    engine.shutdown();
}

void LibraryImportTest::watcherAsyncStartAndImmediateShutdownSafe() {
    QTemporaryDir tmp;
    QVERIFY(tmp.isValid());
    const QString dbPath = tmp.filePath(QStringLiteral("watch-lib/library.db"));
    const QString eagleDir = tmp.filePath(QStringLiteral("WatchSample.library"));
    buildFakeEagleLibrary(eagleDir, 2);

    miaopic::AppShellController shell(nullptr);
    shell.initialize(tmp.filePath(QStringLiteral("cfg")));
    miaopic::EngineController engine(nullptr);
    QVERIFY(engine.initialize());
    miaopic::MediaRegistry registry;
    registry.setCacheRoot(tmp.filePath(QStringLiteral("cache")));
    miaopic::LibraryController lib(nullptr);
    lib.initialize(&engine, &registry, &shell, tmp.filePath(QStringLiteral("cfg")), false);
    lib.openLibrary(dbPath, false, false);
    QTRY_VERIFY_WITH_TIMEOUT(lib.libraryOpen(), 5000);

    miaopic::ImportController imp(nullptr);
    imp.initialize(&engine, &lib, &shell);

    QSignalSpy doneSpy(&imp, &miaopic::ImportController::importCompleted);
    imp.importEagleLibrary(eagleDir);
    QTRY_VERIFY_WITH_TIMEOUT(doneSpy.count() == 1, 10000);
    QCOMPARE(doneSpy.at(0).at(1).toInt(), 2);

    // 1) 异步启动索引目录监听后应正常上报监听槽数
    QTRY_VERIFY_WITH_TIMEOUT(lib.watcherCount() >= 1, 5000);

    // 2) 启动中途立即调用 stopAllWatchers：滞后回调必须安全停止监听且不重新拉起
    lib.stopAllWatchers();
    QCOMPARE(lib.watcherCount(), 0);
    lib.startIndexedWatchers();
    lib.stopAllWatchers();
    QTest::qWait(200);
    QCOMPARE(lib.watcherCount(), 0);

    // 3) 模拟 AppCoordinator::teardown 顺序：异步监听启动在途时立即销毁 Rust 引擎并静默关库，绝不 UAF 且干净释放锁
    lib.startIndexedWatchers();
    engine.shutdown();
    lib.shutdown(true);
    QCoreApplication::processEvents();
    QVERIFY(!QFile::exists(tmp.filePath(QStringLiteral("watch-lib/.miaopic-lock"))));
}

void LibraryImportTest::shutdownDuringOpenClearsBusyState() {
    QTemporaryDir tmp;
    QVERIFY(tmp.isValid());
    const QString dbPath = tmp.filePath(QStringLiteral("busy-lib/library.db"));

    miaopic::AppShellController shell(nullptr);
    shell.initialize(tmp.filePath(QStringLiteral("cfg")));
    miaopic::EngineController engine(nullptr);
    QVERIFY(engine.initialize());
    miaopic::MediaRegistry registry;
    miaopic::LibraryController lib(nullptr);
    lib.initialize(&engine, &registry, &shell, tmp.filePath(QStringLiteral("cfg")), false);

    QSignalSpy busySpy(&lib, &miaopic::LibraryController::busyChanged);
    lib.openLibrary(dbPath, false, false);
    QVERIFY(lib.busy());

    // 在初次开库回调尚未返回时调用 shutdown()，即使命中早退路径也必须清除 m_busy 并发射 busyChanged
    lib.shutdown(false);
    QVERIFY(!lib.busy());
    QVERIFY(busySpy.count() >= 2);
    QCoreApplication::processEvents();
    QVERIFY(!lib.busy());

    engine.shutdown();
}

QTEST_MAIN(LibraryImportTest)
#include "LibraryImportTest.moc"
