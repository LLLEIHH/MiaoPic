#include <QDir>
#include <QElapsedTimer>
#include <QFile>
#include <QFileInfo>
#include <QHostAddress>
#include <QSignalSpy>
#include <QTemporaryDir>
#include <QTest>
#include <QUdpSocket>
#include <QtGlobal>

#include "controllers/AppShellController.h"
#include "controllers/BoardController.h"
#include "controllers/EngineController.h"
#include "controllers/ImportController.h"
#include "controllers/LibraryController.h"
#include "controllers/OrganizeController.h"
#include "controllers/SyncController.h"
#include "controllers/SyncLanNotifier.h"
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

    void lanNotifierMulticastDedupAndChannelIsolation() {
        constexpr quint16 kTestPort = 48921;
        miaopic::SyncLanNotifier senderA;
        miaopic::SyncLanNotifier receiverB;
        miaopic::SyncLanNotifier otherLibC;

        senderA.setPortOverride(kTestPort);
        receiverB.setPortOverride(kTestPort);
        otherLibC.setPortOverride(kTestPort);

        senderA.configure(QStringLiteral("nas:lib-udp-test-001"), QStringLiteral("dev-a"));
        receiverB.configure(QStringLiteral("nas:lib-udp-test-001"), QStringLiteral("dev-b"));
        otherLibC.configure(QStringLiteral("nas:lib-udp-test-other"), QStringLiteral("dev-c"));

        QVERIFY(senderA.start());
        QVERIFY(receiverB.start());
        QVERIFY(otherLibC.start());
        QVERIFY(senderA.isActive());
        QVERIFY(receiverB.isActive());

        QSignalSpy spyA(&senderA, &miaopic::SyncLanNotifier::remoteChangeNotified);
        QSignalSpy spyB(&receiverB, &miaopic::SyncLanNotifier::remoteChangeNotified);
        QSignalSpy spyC(&otherLibC, &miaopic::SyncLanNotifier::remoteChangeNotified);

        QVERIFY(senderA.notifyChange(3));
        QTRY_COMPARE_WITH_TIMEOUT(spyB.count(), 1, 2000);
        QCOMPARE(spyB.at(0).at(0).toString(), QStringLiteral("dev-a"));
        QCOMPARE(spyB.at(0).at(1).toULongLong(), static_cast<qulonglong>(1));
        QCOMPARE(spyB.at(0).at(2).toInt(), 3);

        // 等待 200ms 确认多路（组播 + 子网广播 + 全局广播）未重复触发、自身回环与异频道均被过滤
        QTest::qWait(200);
        QCOMPARE(spyB.count(), 1);
        QCOMPARE(spyA.count(), 0);
        QCOMPARE(spyC.count(), 0);

        // 注入畸形包、错误版本包与超大包，验证全部安全丢弃
        QUdpSocket fuzz;
        QVERIFY(fuzz.bind(QHostAddress::AnyIPv4, 0));
        fuzz.writeDatagram(QByteArrayLiteral("not-json"), QHostAddress::Broadcast, kTestPort);
        fuzz.writeDatagram(QByteArrayLiteral("{\"v\":99,\"p\":\"miaopic-sync\"}"),
                           QHostAddress::Broadcast, kTestPort);
        fuzz.writeDatagram(QByteArray(1024, 'x'), QHostAddress::Broadcast, kTestPort);
        QTest::qWait(150);
        QCOMPARE(spyB.count(), 1);

        // 发送第二条单调序号通知，接收端立即再次放行
        QVERIFY(senderA.notifyChange(7));
        QTRY_COMPARE_WITH_TIMEOUT(spyB.count(), 2, 2000);
        QCOMPARE(spyB.at(1).at(1).toULongLong(), static_cast<qulonglong>(2));
        QCOMPARE(spyB.at(1).at(2).toInt(), 7);

        senderA.stop();
        receiverB.stop();
        otherLibC.stop();
    }

    void nasDualDeviceUdpRealtimeSyncLowLatency() {
        QTemporaryDir tmp;
        QVERIFY(tmp.isValid());

        const QString fixturePng = findFixturePng();
        QVERIFY(!fixturePng.isEmpty());

        const QString nasDir = tmp.filePath(QStringLiteral("nas-shared-team"));
        QVERIFY(QDir().mkpath(nasDir));
        QVERIFY(QFile::copy(fixturePng, QDir(nasDir).filePath(QStringLiteral("shared_shot.png"))));

        const QString cfgA = tmp.filePath(QStringLiteral("cfg-nas-a"));
        const QString cfgB = tmp.filePath(QStringLiteral("cfg-nas-b"));
        QVERIFY(QDir().mkpath(cfgA));
        QVERIFY(QDir().mkpath(cfgB));
        constexpr quint16 kTestPort = 48923;

        miaopic::AppShellController shellA(nullptr);
        shellA.initialize(cfgA);
        miaopic::EngineController engineA(nullptr);
        QVERIFY(engineA.initialize());
        miaopic::MediaRegistry regA(nullptr);
        regA.setCacheRoot(tmp.filePath(QStringLiteral("cache-nas-a")));
        miaopic::LibraryController libA(nullptr);
        libA.initialize(&engineA, &regA, &shellA, cfgA, false);
        miaopic::OrganizeController orgA(nullptr);
        orgA.initialize(&engineA, &libA, &shellA);
        miaopic::BoardController boardA(nullptr);
        boardA.initialize(&engineA, &libA, &regA, &shellA);
        miaopic::SyncController syncA(nullptr);
        syncA.setLanNotifyPortForTest(kTestPort);
        syncA.initialize(&engineA, &libA, &boardA, &regA, &shellA, cfgA);

        miaopic::AppShellController shellB(nullptr);
        shellB.initialize(cfgB);
        miaopic::EngineController engineB(nullptr);
        QVERIFY(engineB.initialize());
        miaopic::MediaRegistry regB(nullptr);
        regB.setCacheRoot(tmp.filePath(QStringLiteral("cache-nas-b")));
        miaopic::LibraryController libB(nullptr);
        libB.initialize(&engineB, &regB, &shellB, cfgB, false);
        miaopic::OrganizeController orgB(nullptr);
        orgB.initialize(&engineB, &libB, &shellB);
        miaopic::BoardController boardB(nullptr);
        boardB.initialize(&engineB, &libB, &regB, &shellB);
        miaopic::SyncController syncB(nullptr);
        syncB.setLanNotifyPortForTest(kTestPort);
        syncB.initialize(&engineB, &libB, &boardB, &regB, &shellB, cfgB);

        // 两端依次接入同一 NAS 共享库（自动开启 autoSync + UDP 组播/广播实时通道）
        syncA.joinOrCreateNasSharedLibrary(nasDir);
        QTRY_VERIFY_WITH_TIMEOUT(syncA.isNasShared() && libA.currentAssetCount() == 1 && !syncA.syncing(),
                                 15000);
        syncB.joinOrCreateNasSharedLibrary(nasDir);
        QTRY_VERIFY_WITH_TIMEOUT(syncB.isNasShared() && libB.currentAssetCount() == 1 && !syncB.syncing(),
                                 15000);
        QVERIFY(syncA.lanRealtimeActive());
        QVERIFY(syncB.lanRealtimeActive());

        const QString assetIdA = libA.cardAssetIdForIndex(0);
        const QString assetIdB = libB.cardAssetIdForIndex(0);
        QCOMPARE(assetIdA, assetIdB);

        QSignalSpy syncSpyB(&syncB, &miaopic::SyncController::syncCompleted);
        QElapsedTimer elapsed;
        elapsed.start();

        // A 端打 5 星与标签（不手动触发同步，远快于 8 秒保底轮询：350ms 防抖推送 + UDP 实时唤醒 B）
        orgA.setRating({assetIdA}, 5);
        orgA.addTags({assetIdA}, {QStringLiteral("UDP秒同步")});

        QTRY_VERIFY_WITH_TIMEOUT(syncSpyB.count() >= 1 &&
                                     syncB.lastReport().value(QStringLiteral("appliedOps")).toInt() > 0,
                                 4000);
        const qint64 syncMs = elapsed.elapsed();
        qInfo() << "[SyncLibraryTest] NAS UDP realtime end-to-end latency:" << syncMs << "ms";
        QVERIFY2(syncMs < 4000, "UDP realtime sync should finish well before the 8s fallback poll");

        orgB.loadAssetDetail(assetIdB);
        QTRY_COMPARE_WITH_TIMEOUT(orgB.activeDetail().value(QStringLiteral("rating")).toInt(), 5, 3000);
        bool hasUdpTag = false;
        for (const QVariant& tv : orgB.activeDetail().value(QStringLiteral("tags")).toList()) {
            const QString tagName = tv.typeId() == QMetaType::QVariantMap
                                        ? tv.toMap().value(QStringLiteral("name")).toString()
                                        : tv.toString();
            if (tagName == QStringLiteral("UDP秒同步")) {
                hasUdpTag = true;
                break;
            }
        }
        QVERIFY(hasUdpTag);

        // 确认无乒乓转发风暴：额外等待 600ms 不应持续无限互相触发
        const int countAfterSync = syncSpyB.count();
        QTest::qWait(600);
        QVERIFY(syncSpyB.count() <= countAfterSync + 1);

        syncA.stopTimers();
        syncB.stopTimers();
        libA.shutdown();
        libB.shutdown();
        engineA.shutdown();
        engineB.shutdown();
    }

    void nasSharedSeedsLocalIndexedOrderAndReconnectsAfterReset() {
        QTemporaryDir tmp;
        QVERIFY(tmp.isValid());
        const QString nasDir = tmp.filePath(QStringLiteral("nas-seeded-lib"));
        const QString otherDir = tmp.filePath(QStringLiteral("other-lib"));
        const QString cfgDir = tmp.filePath(QStringLiteral("cfg-seed"));
        QVERIFY(QDir().mkpath(nasDir));
        QVERIFY(QDir().mkpath(otherDir));
        QVERIFY(QDir().mkpath(cfgDir));

        miaopic::AppShellController shell(nullptr);
        shell.initialize(cfgDir);
        miaopic::EngineController engine(nullptr);
        QVERIFY(engine.initialize());
        miaopic::MediaRegistry reg(nullptr);
        reg.setCacheRoot(tmp.filePath(QStringLiteral("cache-seed")));
        miaopic::LibraryController lib(nullptr);
        lib.initialize(&engine, &reg, &shell, cfgDir, false);
        miaopic::OrganizeController org(nullptr);
        org.initialize(&engine, &lib, &shell);
        miaopic::BoardController board(nullptr);
        board.initialize(&engine, &lib, &reg, &shell);
        miaopic::SyncController sync(nullptr);
        sync.initialize(&engine, &lib, &board, &reg, &shell, cfgDir);

        // 1. 先创建本地索引库，并按非字典序建立三个文件夹：Z_最后 -> M_中间 -> A_最前
        sync.createIndexedLibrary(nasDir);
        QTRY_VERIFY_WITH_TIMEOUT(lib.libraryOpen() && lib.libraryKind() == QStringLiteral("indexed"), 8000);

        org.createFolder(QString(), QStringLiteral("Z_最后"));
        QTRY_COMPARE_WITH_TIMEOUT(lib.flatFolders().size(), 1, 5000);
        org.createFolder(QString(), QStringLiteral("M_中间"));
        QTRY_COMPARE_WITH_TIMEOUT(lib.flatFolders().size(), 2, 5000);
        org.createFolder(QString(), QStringLiteral("A_最前"));
        QTRY_COMPARE_WITH_TIMEOUT(lib.flatFolders().size(), 3, 5000);

        auto folderNames = [&lib]() {
            QStringList names;
            for (const QVariant& fv : lib.flatFolders()) {
                names.append(fv.toMap().value(QStringLiteral("name")).toString());
            }
            return names;
        };
        const QStringList expectedOrder{QStringLiteral("Z_最后"), QStringLiteral("M_中间"),
                                        QStringLiteral("A_最前")};
        QCOMPARE(folderNames(), expectedOrder);

        // 切换到另一个库释放本地索引库句柄，再将该目录作为 NAS 共享库接入
        sync.createManagedLibrary(otherDir, QStringLiteral("Other"));
        QTRY_VERIFY_WITH_TIMEOUT(
            lib.libraryOpen() && lib.libraryKind() == QStringLiteral("managed"), 8000);

        // 2. 首次作为 NAS 共享库接入：应自动从 library.db 继承顺序，而非退化为字典序
        sync.joinOrCreateNasSharedLibrary(nasDir);
        QTRY_VERIFY_WITH_TIMEOUT(
            sync.isNasShared() && !sync.syncing() && lib.flatFolders().size() == 3, 15000);
        QCOMPARE(folderNames(), expectedOrder);
        QVERIFY(QFileInfo::exists(
            QDir(nasDir).filePath(QStringLiteral(".miaopic-sync/snapshots/checkpoint.json"))));
        const QString firstLocalWorkDb = lib.currentDbPath();

        // 3. 模拟用户删除 .miaopic-sync 后重新连接同一 NAS 目录（不得撞上残留本地工作库报错）
        sync.openLibraryFromDir(QDir(otherDir).filePath(QStringLiteral("Other")));
        QTRY_VERIFY_WITH_TIMEOUT(
            lib.libraryOpen() && lib.libraryKind() == QStringLiteral("managed"), 8000);
        QVERIFY(QDir(QDir(nasDir).filePath(QStringLiteral(".miaopic-sync"))).removeRecursively());

        sync.joinOrCreateNasSharedLibrary(nasDir);
        QTRY_VERIFY_WITH_TIMEOUT(
            sync.isNasShared() && !sync.syncing() && lib.flatFolders().size() == 3, 15000);
        QVERIFY2(sync.lastError().isEmpty(), qPrintable(sync.lastError()));
        QVERIFY(lib.currentDbPath() != firstLocalWorkDb);
        QCOMPARE(folderNames(), expectedOrder);

        sync.stopTimers();
        lib.shutdown();
        engine.shutdown();
    }
};

QTEST_MAIN(SyncLibraryTest)
#include "SyncLibraryTest.moc"
