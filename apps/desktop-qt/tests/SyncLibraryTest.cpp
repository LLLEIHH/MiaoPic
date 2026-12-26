#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QSignalSpy>
#include <QTemporaryDir>
#include <QTest>
#include <QtGlobal>

#include "controllers/AppShellController.h"
#include "controllers/BoardController.h"
#include "controllers/EngineController.h"
#include "controllers/ImportController.h"
#include "controllers/LibraryController.h"
#include "controllers/OrganizeController.h"
#include "controllers/SyncController.h"
#include "providers/MediaRegistry.h"

namespace {

QString findFixturePng() {
    QDir probe(QCoreApplication::applicationDirPath());
    for (int i = 0; i < 7; ++i) {
        const QString cand = probe.filePath(QStringLiteral("test-fixtures/test.png"));
        if (QFile::exists(cand)) {
            return cand;
        }
        if (!probe.cdUp()) break;
    }
    return QString();
}

}  // namespace

class SyncLibraryTest : public QObject {
    Q_OBJECT

private slots:
    void multiLibrarySwitchAndDualDeviceThinClientSync() {
        QTemporaryDir tmp;
        QVERIFY(tmp.isValid());

        const QString fixturePng = findFixturePng();
        QVERIFY(!fixturePng.isEmpty());

        const QString cfgDir = tmp.filePath(QStringLiteral("cfg"));
        const QString libADir = tmp.filePath(QStringLiteral("lib-device-a"));
        const QString libBDir = tmp.filePath(QStringLiteral("lib-device-b"));
        const QString shareDir = tmp.filePath(QStringLiteral("remote-share"));
        QVERIFY(QDir().mkpath(libADir));
        QVERIFY(QDir().mkpath(libBDir));
        QVERIFY(QDir().mkpath(shareDir));

        const QString dbAInit = QDir(libADir).filePath(QStringLiteral("library.db"));
        qputenv("MIAOPIC_LIBRARY_DB", dbAInit.toUtf8());

        miaopic::AppShellController shell(nullptr);
        shell.initialize(cfgDir);

        miaopic::EngineController engine(nullptr);
        QVERIFY(engine.initialize());
        QVERIFY(engine.ready());

        miaopic::MediaRegistry registry(nullptr);
        registry.setCacheRoot(tmp.filePath(QStringLiteral("cache-a")));

        miaopic::LibraryController library(nullptr);
        library.initialize(&engine, &registry, &shell, cfgDir, false);

        miaopic::ImportController importer(nullptr);
        importer.initialize(&engine, &library, &shell);

        miaopic::OrganizeController organize(nullptr);
        organize.initialize(&engine, &library, &shell);

        miaopic::BoardController board(nullptr);
        board.initialize(&engine, &library, &registry, &shell);

        miaopic::SyncController sync(nullptr);
        sync.initialize(&engine, &library, &board, &registry, &shell, cfgDir);

        // 1. 创建并打开设备 A 托管库
        sync.createManagedLibrary(libADir, QStringLiteral("工作室主库A"));
        QTRY_VERIFY_WITH_TIMEOUT(library.libraryOpen(), 5000);
        QTRY_VERIFY_WITH_TIMEOUT(sync.isManagedLibrary() && !sync.managedRootPath().isEmpty(), 5000);
        const QString actualDbA = library.currentDbPath();
        QVERIFY(!actualDbA.isEmpty());
        QCOMPARE(sync.recentLibraries().size(), 1);

        // 2. 在设备 A 以托管模式导入真实 PNG，并打 5 星、备注与标签
        QSignalSpy impSpy(&importer, &miaopic::ImportController::importCompleted);
        importer.importPaths({fixturePng}, QStringLiteral("managed"));
        QTRY_COMPARE_WITH_TIMEOUT(impSpy.count(), 1, 10000);
        QTRY_COMPARE_WITH_TIMEOUT(library.currentAssetCount(), 1, 5000);

        const QString assetId = library.cardAssetIdForIndex(0);
        QVERIFY(!assetId.isEmpty());

        organize.loadAssetDetail(assetId);
        QTRY_COMPARE_WITH_TIMEOUT(organize.activeDetailAssetId(), assetId, 5000);

        organize.setRating({assetId}, 5);
        organize.updateNote(assetId, QStringLiteral("Step 2.2 跨端同步验收备注"));
        organize.addTags({assetId}, {QStringLiteral("同步标签")});
        QTRY_COMPARE_WITH_TIMEOUT(
            organize.activeDetail().value(QStringLiteral("rating")).toInt(), 5, 5000);
        QTRY_COMPARE_WITH_TIMEOUT(
            organize.activeDetail().value(QStringLiteral("note")).toString(),
            QStringLiteral("Step 2.2 跨端同步验收备注"), 5000);
        QTRY_VERIFY_WITH_TIMEOUT(
            organize.activeDetail().value(QStringLiteral("tags")).toList().size() >= 1, 5000);

        // 3. 设备 A 保存同步配置并执行首次双向同步（推送 OpLog + 原图 CAS）
        QSignalSpy syncSpy(&sync, &miaopic::SyncController::syncCompleted);
        sync.saveAndSync(QStringLiteral("fs"), shareDir, QStringLiteral("dev-studio-a"), false,
                         false);
        QTRY_COMPARE_WITH_TIMEOUT(syncSpy.count(), 1, 15000);
        QCOMPARE(syncSpy.at(0).at(0).toBool(), true);
        QVERIFY(sync.lastReport().value(QStringLiteral("pushedOps")).toInt() > 0);
        QVERIFY(sync.lastReport().value(QStringLiteral("blobsUploaded")).toInt() >= 1);

        // 验证三层分离红线：远端共享目录绝不出现 .db/.db-wal/.db-shm
        QVERIFY(!QFile::exists(QDir(shareDir).filePath(QStringLiteral("library.db"))));
        QVERIFY(QDir(shareDir).exists(QStringLiteral("oplogs")));
        QVERIFY(QDir(shareDir).exists(QStringLiteral("blobs")));

        // 4. 创建并一键热切到设备 B 托管库，验证多库注册表持久化
        sync.createManagedLibrary(libBDir, QStringLiteral("笔记本瘦端B"));
        QTRY_VERIFY_WITH_TIMEOUT(
            QDir::fromNativeSeparators(library.currentDbPath()).contains(
                QStringLiteral("lib-device-b"), Qt::CaseInsensitive) &&
                library.libraryOpen(),
            5000);
        QTRY_VERIFY_WITH_TIMEOUT(sync.isManagedLibrary() && !sync.managedRootPath().isEmpty(), 5000);
        const QString actualDbB = library.currentDbPath();
        QVERIFY(actualDbB != actualDbA);
        QCOMPARE(library.currentAssetCount(), 0);
        QVERIFY(sync.recentLibraries().size() >= 2);

        // 5. 设备 B 开启瘦客户端模式并拉取远端同步（仅合并 OpLog + 缩略图，不自动下原图）
        syncSpy.clear();
        sync.saveAndSync(QStringLiteral("fs"), shareDir, QStringLiteral("dev-laptop-b"), true,
                         false);
        QTRY_COMPARE_WITH_TIMEOUT(syncSpy.count(), 1, 15000);
        QCOMPARE(syncSpy.at(0).at(0).toBool(), true);
        QVERIFY(sync.lastReport().value(QStringLiteral("appliedOps")).toInt() > 0);
        QCOMPARE(sync.lastReport().value(QStringLiteral("blobsDownloaded")).toInt(), 0);

        // 6. 验证设备 B 已合并素材、5 星评分、备注与标签
        QTRY_COMPARE_WITH_TIMEOUT(library.currentAssetCount(), 1, 5000);
        const QString syncedAssetId = library.cardAssetIdForIndex(0);
        QCOMPARE(syncedAssetId, assetId);

        organize.loadAssetDetail(syncedAssetId);
        QTRY_COMPARE_WITH_TIMEOUT(
            organize.activeDetail().value(QStringLiteral("rating")).toInt(), 5, 5000);
        QTRY_COMPARE_WITH_TIMEOUT(
            organize.activeDetail().value(QStringLiteral("note")).toString(),
            QStringLiteral("Step 2.2 跨端同步验收备注"), 5000);
        QTRY_VERIFY_WITH_TIMEOUT(
            organize.activeDetail().value(QStringLiteral("tags")).toList().size() >= 1, 5000);

        // 7. 瘦客户端按需拉取原图（BLAKE3 校验 + 二次命中本地缓存）
        QSignalSpy fetchSpy(&sync, &miaopic::SyncController::originalFetched);
        sync.fetchOriginal(syncedAssetId);
        QTRY_COMPARE_WITH_TIMEOUT(fetchSpy.count(), 1, 10000);
        QCOMPARE(fetchSpy.at(0).at(1).toBool(), true);
        QCOMPARE(fetchSpy.at(0).at(2).toBool(), true);
        const QString fetchedPath = fetchSpy.at(0).at(3).toString();
        QVERIFY(QFileInfo::exists(fetchedPath));

        fetchSpy.clear();
        sync.fetchOriginal(syncedAssetId);
        QTRY_COMPARE_WITH_TIMEOUT(fetchSpy.count(), 1, 10000);
        QCOMPARE(fetchSpy.at(0).at(1).toBool(), true);
        QCOMPARE(fetchSpy.at(0).at(2).toBool(), false);

        // 8. 验证热切回设备 A 素材库成功
        sync.switchLibrary(actualDbA);
        QTRY_VERIFY_WITH_TIMEOUT(
            QDir::fromNativeSeparators(library.currentDbPath()).contains(
                QStringLiteral("lib-device-a"), Qt::CaseInsensitive) &&
                library.libraryOpen(),
            5000);
        QTRY_COMPARE_WITH_TIMEOUT(library.currentAssetCount(), 1, 5000);

        // 验证最近库持久化列表在重建 SyncController 时自动恢复
        miaopic::SyncController syncReloaded(nullptr);
        syncReloaded.initialize(&engine, &library, &board, &registry, &shell, cfgDir);
        QVERIFY(syncReloaded.recentLibraries().size() >= 2);
        syncReloaded.removeRecentLibrary(actualDbB);
        QCOMPARE(syncReloaded.recentLibraries().size(), 1);

        library.shutdown();
        engine.shutdown();
    }

    void indexedLibraryReplaceFolderSkipsUnreachableOfflineFiles() {
        QTemporaryDir tmp;
        QVERIFY(tmp.isValid());

        const QString fixturePng = findFixturePng();
        QVERIFY(!fixturePng.isEmpty());

        const QString cfgDir = tmp.filePath(QStringLiteral("cfg-idx"));
        const QString idxDir = tmp.filePath(QStringLiteral("indexed-root"));
        const QString f1Dir = QDir(idxDir).filePath(QStringLiteral("FolderA"));
        const QString f2Dir = QDir(idxDir).filePath(QStringLiteral("FolderB"));
        QVERIFY(QDir().mkpath(f1Dir));
        QVERIFY(QDir().mkpath(f2Dir));
        const QString fileInF1 = QDir(f1Dir).filePath(QStringLiteral("offline_case.png"));
        QVERIFY(QFile::copy(fixturePng, fileInF1));

        miaopic::AppShellController shell(nullptr);
        shell.initialize(cfgDir);
        miaopic::EngineController engine(nullptr);
        QVERIFY(engine.initialize());
        miaopic::MediaRegistry registry(nullptr);
        registry.setCacheRoot(tmp.filePath(QStringLiteral("cache-idx")));
        miaopic::LibraryController library(nullptr);
        library.initialize(&engine, &registry, &shell, cfgDir, false);
        miaopic::ImportController importer(nullptr);
        importer.initialize(&engine, &library, &shell);
        miaopic::OrganizeController organize(nullptr);
        organize.initialize(&engine, &library, &shell);
        miaopic::BoardController board(nullptr);
        board.initialize(&engine, &library, &registry, &shell);
        miaopic::SyncController sync(nullptr);
        sync.initialize(&engine, &library, &board, &registry, &shell, cfgDir);

        QObject::connect(&sync, &miaopic::SyncController::indexedRootInitialized, &importer,
                         [&importer](const QString&) { importer.rescanIndexedLibrary(false); });

        sync.createIndexedLibrary(idxDir);
        QTRY_VERIFY_WITH_TIMEOUT(library.libraryOpen(), 5000);
        QTRY_COMPARE_WITH_TIMEOUT(library.countAll(), 1, 10000);
        QTRY_VERIFY_WITH_TIMEOUT(library.flatFolders().size() >= 2, 5000);

        QString f1Id;
        QString f2Id;
        for (const QVariant& v : library.flatFolders()) {
            const QVariantMap m = v.toMap();
            if (m.value(QStringLiteral("name")).toString() == QStringLiteral("FolderA")) {
                f1Id = m.value(QStringLiteral("id")).toString();
            } else if (m.value(QStringLiteral("name")).toString() == QStringLiteral("FolderB")) {
                f2Id = m.value(QStringLiteral("id")).toString();
            }
        }
        QVERIFY(!f1Id.isEmpty() && !f2Id.isEmpty());
        const QString assetId = library.cardAssetIdForIndex(0);
        QVERIFY(!assetId.isEmpty());

        // [P2-09] 停监听并模拟文件临时离线不可达，执行 replace 单目录归类不应将数据库归属强写到未迁移的 FolderB
        library.stopAllWatchers();
        const QString parkedPath = tmp.filePath(QStringLiteral("parked_offline.png"));
        QVERIFY(QFile::rename(fileInF1, parkedPath));

        QSignalSpy mutSpy(&organize, &miaopic::OrganizeController::mutationCompleted);
        organize.assignFolders({assetId}, {f2Id}, QStringLiteral("replace"));
        QTRY_COMPARE_WITH_TIMEOUT(mutSpy.count(), 1, 5000);

        organize.loadAssetDetail(assetId);
        QTRY_COMPARE_WITH_TIMEOUT(
            organize.activeDetail().value(QStringLiteral("id")).toString(), assetId, 5000);
        const QVariantList assigned =
            organize.activeDetail().value(QStringLiteral("folders")).toList();
        bool stillInF1 = false;
        bool wronglyInF2 = false;
        for (const QVariant& fv : assigned) {
            const QString fid = fv.toMap().value(QStringLiteral("id")).toString();
            if (fid == f1Id) stillInF1 = true;
            if (fid == f2Id) wronglyInF2 = true;
        }
        QVERIFY(stillInF1);
        QVERIFY(!wronglyInF2);

        QVERIFY(QFile::rename(parkedPath, fileInF1));
        library.shutdown();
        engine.shutdown();
    }
};

QTEST_MAIN(SyncLibraryTest)
#include "SyncLibraryTest.moc"
