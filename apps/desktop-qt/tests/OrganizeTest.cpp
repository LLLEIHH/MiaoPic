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
#include "controllers/OrganizeController.h"
#include "layout/LayoutIndex.h"
#include "models/FolderTreeModel.h"
#include "providers/MediaRegistry.h"

namespace {

bool writeColoredPng(const QString& path, int w, int h, const QColor& c1, const QColor& c2) {
    QImage img(w, h, QImage::Format_RGBA8888);
    img.fill(c1);
    for (int y = 0; y < h / 2; ++y) {
        for (int x = 0; x < w; ++x) {
            img.setPixelColor(x, y, c2);
        }
    }
    return img.save(path, "PNG");
}

QString findTagId(const QVariantList& tags, const QString& lowerName) {
    for (const QVariant& v : tags) {
        const QVariantMap m = v.toMap();
        if (m.value(QStringLiteral("name")).toString().toLower() == lowerName) {
            return m.value(QStringLiteral("id")).toString();
        }
    }
    return {};
}

QString findFolderId(const QVariantList& flatFolders, const QString& name) {
    for (const QVariant& v : flatFolders) {
        const QVariantMap m = v.toMap();
        if (m.value(QStringLiteral("name")).toString() == name) {
            return m.value(QStringLiteral("id")).toString();
        }
    }
    return {};
}

}  // namespace

class OrganizeTest final : public QObject {
    Q_OBJECT

private slots:
    void foldersTagsMetaMultiGroupAndRestartPersistence();
    void trashRestoreAndPermanentRemoveConsistency();
    void folderTreeIncrementalSignalsBatchFiltersAndInPlacePatching();
    void libraryFolderExportAndMiaoPackRoundtrip();
};

void OrganizeTest::foldersTagsMetaMultiGroupAndRestartPersistence() {
    QTemporaryDir tmp;
    QVERIFY(tmp.isValid());
    const QString dbPath = tmp.filePath(QStringLiteral("org-lib/library.db"));
    const QString imgDir = tmp.filePath(QStringLiteral("src-imgs"));
    QDir().mkpath(imgDir);

    QVERIFY(writeColoredPng(imgDir + QStringLiteral("/a.png"), 96, 72, QColor(40, 120, 210), QColor(230, 180, 60)));
    QVERIFY(writeColoredPng(imgDir + QStringLiteral("/b.png"), 72, 96, QColor(180, 60, 90), QColor(50, 190, 140)));
    QVERIFY(writeColoredPng(imgDir + QStringLiteral("/c.png"), 80, 80, QColor(90, 90, 90), QColor(220, 220, 220)));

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

    miaopic::OrganizeController org(nullptr);
    org.initialize(&engine, &lib, &shell);

    // 1) 导入 3 张图片
    QSignalSpy impSpy(&imp, &miaopic::ImportController::importCompleted);
    imp.importPaths({imgDir}, QStringLiteral("indexed"));
    QTRY_VERIFY_WITH_TIMEOUT(impSpy.count() == 1, 10000);
    QTRY_COMPARE_WITH_TIMEOUT(lib.countAll(), 3, 5000);
    QCOMPARE(lib.countOrphans(), 3);
    QCOMPARE(lib.countUntagged(), 3);

    // 校验橡皮筋框选底层 LayoutIndex::queryRect 命中准确性 + 自适应行排模式
    lib.recomputeLayout(900.0, 3, QStringLiteral("masonry"));
    QVERIFY(lib.buffer() != nullptr && lib.index() != nullptr);
    std::vector<uint32_t> hits;
    lib.index()->queryRect(lib.buffer()->cards(), 0.0, 0.0, 900.0, 500.0, hits);
    QCOMPARE(hits.size(), 3u);

    lib.recomputeLayout(900.0, 4, QStringLiteral("adaptive"));
    QVERIFY(lib.buffer() != nullptr && lib.buffer()->totalCount() == 3u);
    lib.recomputeLayout(900.0, 3, QStringLiteral("masonry"));

    const QString id0 = lib.cardAssetIdForIndex(0);
    const QString id1 = lib.cardAssetIdForIndex(1);
    QVERIFY(!id0.isEmpty() && !id1.isEmpty());

    // 2) 多级文件夹 CRUD + 拖拽归类一图多分组
    QSignalSpy mutSpy(&org, &miaopic::OrganizeController::mutationCompleted);
    org.createFolder(QString(), QStringLiteral("视觉参考"));
    QTRY_COMPARE_WITH_TIMEOUT(lib.totalFolderCount(), 1, 5000);
    const QString rootFid = findFolderId(lib.flatFolders(), QStringLiteral("视觉参考"));
    QVERIFY(!rootFid.isEmpty());
    QCOMPARE(lib.folderIdAtVisibleRow(0), rootFid);

    org.createFolder(rootFid, QStringLiteral("卡片排版"));
    QTRY_COMPARE_WITH_TIMEOUT(lib.totalFolderCount(), 2, 5000);
    const QString childFid = findFolderId(lib.flatFolders(), QStringLiteral("卡片排版"));
    QVERIFY(!childFid.isEmpty());

    // 校验目录树就地新建子文件夹自动展开父目录并插入草稿行与层级连线标志
    auto* fModel = qobject_cast<miaopic::FolderTreeModel*>(lib.folderModel());
    QVERIFY(fModel != nullptr);
    lib.beginInlineCreateFolder(rootFid);
    QVERIFY(lib.inlineFolderCreateActive());
    QCOMPARE(fModel->rowCount(), 3);
    QCOMPARE(fModel->data(fModel->index(0), miaopic::FolderTreeModel::ExpandedRole).toBool(), true);
    QCOMPARE(fModel->data(fModel->index(1), miaopic::FolderTreeModel::IsLastSiblingRole).toBool(), false);
    QCOMPARE(fModel->data(fModel->index(2), miaopic::FolderTreeModel::IsInlineDraftRole).toBool(), true);
    QCOMPARE(fModel->data(fModel->index(2), miaopic::FolderTreeModel::IsLastSiblingRole).toBool(), true);
    lib.cancelInlineCreateFolder();
    QVERIFY(!lib.inlineFolderCreateActive());
    QCOMPARE(fModel->rowCount(), 2);
    QCOMPARE(fModel->data(fModel->index(1), miaopic::FolderTreeModel::IsLastSiblingRole).toBool(), true);

    org.renameFolder(childFid, QStringLiteral("瀑布流排版"));
    QTRY_VERIFY_WITH_TIMEOUT(!findFolderId(lib.flatFolders(), QStringLiteral("瀑布流排版")).isEmpty(), 5000);

    // 一图多分组：通过 assignFolders + 拖拽归类流加入两个分组
    org.assignFolders({id0}, {rootFid}, QStringLiteral("add"));
    QTRY_COMPARE_WITH_TIMEOUT(lib.countOrphans(), 2, 5000);

    org.beginCardDrag({id0}, 100.0, 100.0);
    QVERIFY(org.cardDragActive());
    QCOMPARE(org.cardDragCount(), 1);
    org.setHoveredDropFolder(childFid);
    org.finishCardDrag();
    QVERIFY(!org.cardDragActive());
    QTRY_VERIFY_WITH_TIMEOUT(mutSpy.count() >= 5, 5000);

    // 侧栏白板拖拽悬停与文件夹互斥 + boardSidebarDropRequested 发射校验
    QSignalSpy boardDropSpy(&org, &miaopic::OrganizeController::boardSidebarDropRequested);
    org.beginCardDrag({id0, id1}, 120.0, 120.0);
    org.setHoveredDropFolder(childFid);
    org.setHoveredDropBoard(QStringLiteral("brd_test_1"), QStringLiteral("灵感板"));
    QCOMPARE(org.hoveredDropFolderId(), QString());
    QCOMPARE(org.hoveredDropBoardId(), QStringLiteral("brd_test_1"));
    QCOMPARE(org.hoveredDropBoardName(), QStringLiteral("灵感板"));
    org.finishCardDrag();
    QCOMPARE(boardDropSpy.count(), 1);
    QCOMPARE(boardDropSpy.at(0).at(0).toString(), QStringLiteral("brd_test_1"));
    QCOMPARE(boardDropSpy.at(0).at(1).toStringList(), (QStringList{id0, id1}));
    QVERIFY(!org.cardDragActive());

    // 3) 标签大小写不敏感复用 + 多标签 OR/AND 组合筛选 + 重命名
    org.addTags({id0}, {QStringLiteral("UI"), QStringLiteral("配色")});
    QTRY_COMPARE_WITH_TIMEOUT(lib.countUntagged(), 2, 5000);
    org.addTags({id1}, {QStringLiteral("ui")});
    QTRY_COMPARE_WITH_TIMEOUT(lib.countUntagged(), 1, 5000);
    QCOMPARE(lib.tags().size(), 2);

    const QString uiTagId = findTagId(lib.tags(), QStringLiteral("ui"));
    const QString colorTagId = findTagId(lib.tags(), QStringLiteral("配色"));
    QVERIFY(!uiTagId.isEmpty() && !colorTagId.isEmpty());

    QSignalSpy tagsChangedSpy(&lib, &miaopic::LibraryController::tagsChanged);
    lib.toggleTagFilter(uiTagId);
    QTRY_COMPARE_WITH_TIMEOUT(lib.currentAssetCount(), 2, 5000);
    lib.toggleTagFilter(colorTagId);
    QTRY_COMPARE_WITH_TIMEOUT(lib.currentAssetCount(), 2, 5000);  // 默认 OR
    lib.setTagMatchMode(QStringLiteral("and"));
    QTRY_COMPARE_WITH_TIMEOUT(lib.currentAssetCount(), 1, 5000);  // AND 仅命中 id0
    lib.clearTagFilters();
    QTRY_COMPARE_WITH_TIMEOUT(lib.currentAssetCount(), 3, 5000);
    QCOMPARE(tagsChangedSpy.count(), 0);  // 纯筛选切换不触发 tagsChanged 重建标签面板

    // 4) 星标 + 备注（含退出同步刷盘 flushNoteSync）+ 详情主色调色卡 + 剪贴板复制
    org.setRating({id0}, 5);
    org.updateNote(id0, QStringLiteral("极简高质感主视觉"));
    org.flushNoteSync();
    QCOMPARE(org.noteSaveState(), QStringLiteral("已保存"));

    org.loadAssetDetail(id0);
    QTRY_VERIFY_WITH_TIMEOUT(
        org.activeDetail().value(QStringLiteral("id")).toString() == id0 &&
            org.activeDetail().value(QStringLiteral("rating")).toInt() == 5,
        5000);
    const QVariantMap detail = org.activeDetail();
    QCOMPARE(detail.value(QStringLiteral("note")).toString(), QStringLiteral("极简高质感主视觉"));
    QCOMPARE(detail.value(QStringLiteral("folders")).toList().size(), 2);
    QCOMPARE(detail.value(QStringLiteral("tags")).toList().size(), 2);
    const QVariantList palettes = detail.value(QStringLiteral("palettes")).toList();
    QVERIFY(!palettes.isEmpty());
    const QString topHex = palettes.first().toMap().value(QStringLiteral("hex")).toString();
    QVERIFY(topHex.startsWith(QLatin1Char('#')));
    org.copyTextToClipboard(topHex, QStringLiteral("色值"));
    QCOMPARE(QGuiApplication::clipboard()->text(), topHex);

    // 5) 删除子文件夹不删素材，资产仍保留在父文件夹
    org.deleteFolder(childFid);
    QTRY_COMPARE_WITH_TIMEOUT(lib.totalFolderCount(), 1, 5000);
    QCOMPARE(lib.countAll(), 3);

    // 6) 关闭并重新打开库（验证跨重启完全持久化）
    lib.shutdown();

    miaopic::LibraryController lib2(nullptr);
    lib2.initialize(&engine, &registry, &shell, tmp.filePath(QStringLiteral("cfg")), false);
    lib2.openLibrary(dbPath, false, false);
    QTRY_VERIFY_WITH_TIMEOUT(lib2.libraryOpen() && lib2.countAll() == 3, 5000);

    miaopic::OrganizeController org2(nullptr);
    org2.initialize(&engine, &lib2, &shell);
    org2.loadAssetDetail(id0);
    QTRY_VERIFY_WITH_TIMEOUT(org2.activeDetail().value(QStringLiteral("id")).toString() == id0, 5000);
    QCOMPARE(org2.activeDetail().value(QStringLiteral("rating")).toInt(), 5);
    QCOMPARE(org2.activeDetail().value(QStringLiteral("note")).toString(), QStringLiteral("极简高质感主视觉"));
    QCOMPARE(org2.activeDetail().value(QStringLiteral("folders")).toList().size(), 1);
    QCOMPARE(org2.activeDetail().value(QStringLiteral("tags")).toList().size(), 2);

    lib2.shutdown();
    engine.shutdown();
}

void OrganizeTest::trashRestoreAndPermanentRemoveConsistency() {
    QTemporaryDir tmp;
    QVERIFY(tmp.isValid());
    const QString dbPath = tmp.filePath(QStringLiteral("trash-lib/library.db"));
    const QString imgDir = tmp.filePath(QStringLiteral("trash-src"));
    QDir().mkpath(imgDir);

    QVERIFY(writeColoredPng(imgDir + QStringLiteral("/t1.png"), 64, 64, QColor(200, 40, 40), QColor(40, 40, 200)));
    QVERIFY(writeColoredPng(imgDir + QStringLiteral("/t2.png"), 64, 64, QColor(40, 200, 40), QColor(200, 200, 40)));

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
    miaopic::OrganizeController org(nullptr);
    org.initialize(&engine, &lib, &shell);

    QSignalSpy impSpy(&imp, &miaopic::ImportController::importCompleted);
    imp.importPaths({imgDir}, QStringLiteral("managed"));
    QTRY_VERIFY_WITH_TIMEOUT(impSpy.count() == 1, 10000);
    QTRY_COMPARE_WITH_TIMEOUT(lib.countAll(), 2, 5000);

    const QString id0 = lib.cardAssetIdForIndex(0);
    const QString id1 = lib.cardAssetIdForIndex(1);
    const QString absPath0 = lib.assetAt(0).value(QStringLiteral("absPath")).toString();
    const QString absPath1 = lib.assetAt(1).value(QStringLiteral("absPath")).toString();
    QVERIFY(QFile::exists(absPath0) && QFile::exists(absPath1));

    // 打标 + 归入文件夹
    org.createFolder(QString(), QStringLiteral("待删组"));
    QTRY_COMPARE_WITH_TIMEOUT(lib.totalFolderCount(), 1, 5000);
    const QString fid = findFolderId(lib.flatFolders(), QStringLiteral("待删组"));
    org.assignFolders({id0, id1}, {fid}, QStringLiteral("add"));
    org.addTags({id0, id1}, {QStringLiteral("临时标签")});
    QTRY_COMPARE_WITH_TIMEOUT(lib.countOrphans(), 0, 5000);
    QTRY_COMPARE_WITH_TIMEOUT(lib.countUntagged(), 0, 5000);

    // 1) 软删除 id0：主视图计数减 1，回收站增 1，文件夹与标签计数同步剔除回收站项
    org.removeAssets({id0}, QStringLiteral("trash"));
    QTRY_COMPARE_WITH_TIMEOUT(lib.countAll(), 1, 5000);
    QCOMPARE(lib.countTrashed(), 1);
    QCOMPARE(lib.flatFolders().first().toMap().value(QStringLiteral("totalCount")).toInt(), 1);
    QCOMPARE(lib.tags().first().toMap().value(QStringLiteral("assetCount")).toInt(), 1);

    // 切换到回收站视图可见 1 条
    lib.selectSection(QStringLiteral("trash"));
    QTRY_COMPARE_WITH_TIMEOUT(lib.currentAssetCount(), 1, 5000);

    // 2) 一键恢复：主视图与文件夹计数严格恢复
    org.removeAssets({id0}, QStringLiteral("restore"));
    QTRY_COMPARE_WITH_TIMEOUT(lib.countAll(), 2, 5000);
    QCOMPARE(lib.countTrashed(), 0);
    QCOMPARE(lib.flatFolders().first().toMap().value(QStringLiteral("totalCount")).toInt(), 2);

    // 3) 仅移出索引 (index_only)：删除 DB 行但保留磁盘文件
    org.removeAssets({id0}, QStringLiteral("trash"));
    QTRY_COMPARE_WITH_TIMEOUT(lib.countTrashed(), 1, 5000);
    org.removeAssets({id0}, QStringLiteral("index_only"));
    QTRY_COMPARE_WITH_TIMEOUT(lib.countTrashed(), 0, 5000);
    QCOMPARE(lib.countAll(), 1);
    QVERIFY(QFile::exists(absPath0));

    // 4) 彻底删除 (permanent)：删除 DB 行、删除磁盘原文件并清理孤儿标签
    org.removeAssets({id1}, QStringLiteral("trash"));
    QTRY_COMPARE_WITH_TIMEOUT(lib.countTrashed(), 1, 5000);
    org.removeAssets({id1}, QStringLiteral("permanent"));
    QTRY_COMPARE_WITH_TIMEOUT(lib.countTrashed(), 0, 5000);
    QCOMPARE(lib.countAll(), 0);
    QVERIFY(!QFile::exists(absPath1));
    QVERIFY(lib.tags().isEmpty());

    lib.shutdown();
    engine.shutdown();
}

void OrganizeTest::folderTreeIncrementalSignalsBatchFiltersAndInPlacePatching() {
    // 1) 验证 FolderTreeModel 展开/折叠与就地新建行走增量 rowsInserted/rowsRemoved（零 modelReset）
    miaopic::FolderTreeModel tree;
    const QJsonArray initialTree{
        QJsonObject{
            {QStringLiteral("id"), QStringLiteral("f1")},
            {QStringLiteral("name"), QStringLiteral("根目录A")},
            {QStringLiteral("assetCount"), 1},
            {QStringLiteral("totalCount"), 3},
            {QStringLiteral("children"),
             QJsonArray{
                 QJsonObject{{QStringLiteral("id"), QStringLiteral("f1a")},
                             {QStringLiteral("name"), QStringLiteral("子目录1")},
                             {QStringLiteral("assetCount"), 1},
                             {QStringLiteral("totalCount"), 1}},
                 QJsonObject{{QStringLiteral("id"), QStringLiteral("f1b")},
                             {QStringLiteral("name"), QStringLiteral("子目录2")},
                             {QStringLiteral("assetCount"), 1},
                             {QStringLiteral("totalCount"), 1}},
             }},
        },
        QJsonObject{
            {QStringLiteral("id"), QStringLiteral("f2")},
            {QStringLiteral("name"), QStringLiteral("根目录B")},
            {QStringLiteral("assetCount"), 0},
            {QStringLiteral("totalCount"), 0},
        },
    };
    tree.setTreeFromJson(initialTree);
    QCOMPARE(tree.rowCount(), 2);
    const QVariantList flat = tree.allFoldersFlat();
    QCOMPARE(flat.size(), 4);
    QCOMPARE(flat.at(0).toMap().value(QStringLiteral("id")).toString(), QStringLiteral("f1"));
    QCOMPARE(flat.at(0).toMap().value(QStringLiteral("parentId")).toString(), QString());
    QCOMPARE(flat.at(0).toMap().value(QStringLiteral("hasChildren")).toBool(), true);
    QCOMPARE(flat.at(1).toMap().value(QStringLiteral("id")).toString(), QStringLiteral("f1a"));
    QCOMPARE(flat.at(1).toMap().value(QStringLiteral("parentId")).toString(), QStringLiteral("f1"));
    QCOMPARE(flat.at(1).toMap().value(QStringLiteral("hasChildren")).toBool(), false);
    QCOMPARE(flat.at(3).toMap().value(QStringLiteral("id")).toString(), QStringLiteral("f2"));
    QCOMPARE(flat.at(3).toMap().value(QStringLiteral("parentId")).toString(), QString());
    QCOMPARE(flat.at(3).toMap().value(QStringLiteral("hasChildren")).toBool(), false);

    QSignalSpy resetSpy(&tree, &QAbstractItemModel::modelReset);
    QSignalSpy insSpy(&tree, &QAbstractItemModel::rowsInserted);
    QSignalSpy remSpy(&tree, &QAbstractItemModel::rowsRemoved);

    tree.toggleExpanded(QStringLiteral("f1"));
    QCOMPARE(tree.rowCount(), 4);
    QCOMPARE(resetSpy.count(), 0);
    QCOMPARE(insSpy.count(), 1);
    QCOMPARE(insSpy.at(0).at(1).toInt(), 1);
    QCOMPARE(insSpy.at(0).at(2).toInt(), 2);

    tree.beginInlineCreate(QStringLiteral("f1"));
    QCOMPARE(tree.rowCount(), 5);
    QCOMPARE(resetSpy.count(), 0);
    QCOMPARE(insSpy.count(), 2);

    tree.cancelInlineCreate();
    QCOMPARE(tree.rowCount(), 4);
    QCOMPARE(resetSpy.count(), 0);
    QCOMPARE(remSpy.count(), 1);

    tree.toggleExpanded(QStringLiteral("f1"));
    QCOMPARE(tree.rowCount(), 2);
    QCOMPARE(resetSpy.count(), 0);
    QCOMPARE(remSpy.count(), 2);

    // 2) 验证 LibraryController 批处理筛选事务、resetAllFilters() 单次触发与评分/备注原地补丁
    QTemporaryDir tmp;
    QVERIFY(tmp.isValid());
    const QString dbPath = tmp.filePath(QStringLiteral("p4-lib/library.db"));
    const QString imgDir = tmp.filePath(QStringLiteral("p4-src"));
    QDir().mkpath(imgDir);
    QVERIFY(writeColoredPng(imgDir + QStringLiteral("/p1.png"), 64, 64, QColor(200, 80, 60), QColor(60, 120, 220)));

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
    miaopic::OrganizeController org(nullptr);
    org.initialize(&engine, &lib, &shell);

    QSignalSpy impSpy(&imp, &miaopic::ImportController::importCompleted);
    imp.importPaths({imgDir}, QStringLiteral("managed"));
    QTRY_COMPARE_WITH_TIMEOUT(impSpy.count(), 1, 10000);
    QTRY_COMPARE_WITH_TIMEOUT(lib.currentAssetCount(), 1, 5000);
    const QString aid = lib.cardAssetIdForIndex(0);

    // 批处理多个筛选器仅发射一次 filterChanged，并等待筛选快照落地（命中 0 条）
    QSignalSpy filterSpy(&lib, &miaopic::LibraryController::filterChanged);
    QSignalSpy preSnapSpy(&lib, &miaopic::LibraryController::snapshotChanged);
    lib.beginFilterBatch();
    lib.toggleExtensionFilter(QStringLiteral("png"));
    lib.setFilterMinWidth(32);
    lib.setMinRating(3);
    lib.endFilterBatch();
    QCOMPARE(filterSpy.count(), 1);
    QCOMPARE(lib.activeFacetCount(), 3);
    QTRY_COMPARE_WITH_TIMEOUT(preSnapSpy.count(), 1, 5000);
    QCOMPARE(lib.currentAssetCount(), 0);

    // resetAllFilters() 单次重置所有筛选条件并仅触发一次 filterChanged，等待恢复快照落地（命中 1 条）
    lib.resetAllFilters();
    QCOMPARE(filterSpy.count(), 2);
    QCOMPARE(lib.activeFacetCount(), 0);
    QCOMPARE(lib.minRating(), 0);
    QCOMPARE(lib.activeSection(), QStringLiteral("all"));
    QTRY_COMPARE_WITH_TIMEOUT(preSnapSpy.count(), 2, 5000);
    QCOMPARE(lib.currentAssetCount(), 1);

    // 无评分/搜索筛选时，setRating / updateNote 走原地补丁（发射 singleCardDataChanged，不触发全库 snapshotChanged）
    QSignalSpy snapSpy(&lib, &miaopic::LibraryController::snapshotChanged);
    QSignalSpy cardSpy(&lib, &miaopic::MasonrySourceBase::singleCardDataChanged);
    QSignalSpy mutSpy(&org, &miaopic::OrganizeController::mutationCompleted);
    org.setRating({aid}, 4);
    QTRY_COMPARE_WITH_TIMEOUT(mutSpy.count(), 1, 5000);
    QCOMPARE(lib.cardRatingForIndex(0), 4);
    QCOMPARE(cardSpy.count(), 1);
    QCOMPARE(snapSpy.count(), 0);

    org.updateNote(aid, QStringLiteral("原地补丁备注"));
    QTRY_COMPARE_WITH_TIMEOUT(mutSpy.count(), 2, 5000);
    QCOMPARE(lib.assetAt(0).value(QStringLiteral("note")).toString(), QStringLiteral("原地补丁备注"));
    QCOMPARE(snapSpy.count(), 0);

    lib.shutdown();
    engine.shutdown();
}

void OrganizeTest::libraryFolderExportAndMiaoPackRoundtrip() {
    QTemporaryDir tmp;
    QVERIFY(tmp.isValid());
    const QString srcDb = tmp.filePath(QStringLiteral("src-lib/library.db"));
    const QString dstDb = tmp.filePath(QStringLiteral("dst-lib/library.db"));
    const QString imgDir = tmp.filePath(QStringLiteral("src-imgs"));
    QDir().mkpath(imgDir);

    QVERIFY(writeColoredPng(imgDir + QStringLiteral("/hero.png"), 96, 72, QColor(220, 60, 50), QColor(240, 200, 80)));
    QVERIFY(writeColoredPng(imgDir + QStringLiteral("/sub.png"), 72, 96, QColor(40, 180, 120), QColor(30, 90, 200)));
    QVERIFY(writeColoredPng(imgDir + QStringLiteral("/orphan.png"), 64, 64, QColor(140, 90, 210), QColor(220, 220, 230)));

    miaopic::AppShellController shell(nullptr);
    shell.initialize(tmp.filePath(QStringLiteral("cfg")));
    miaopic::EngineController engine(nullptr);
    QVERIFY(engine.initialize());
    miaopic::MediaRegistry registry;
    registry.setCacheRoot(tmp.filePath(QStringLiteral("cache")));
    miaopic::LibraryController lib(nullptr);
    lib.initialize(&engine, &registry, &shell);
    miaopic::ImportController imp(nullptr);
    imp.initialize(&engine, &lib, &shell);
    miaopic::OrganizeController org(nullptr);
    org.initialize(&engine, &lib, &shell);

    lib.openLibrary(srcDb);
    QTRY_VERIFY_WITH_TIMEOUT(lib.libraryOpen(), 5000);

    // 导入 3 张素材并搭建嵌套文件夹（角色 -> 立绘）+ 1 张未分类素材
    QSignalSpy impSpy(&imp, &miaopic::ImportController::importCompleted);
    imp.importPaths({imgDir}, QStringLiteral("managed"));
    QTRY_COMPARE_WITH_TIMEOUT(impSpy.count(), 1, 10000);
    QTRY_COMPARE_WITH_TIMEOUT(lib.countAll(), 3, 5000);

    QString heroId, subId;
    for (int i = 0; i < lib.currentAssetCount(); ++i) {
        const QString fn = lib.cardTitleForIndex(i);
        if (fn == QStringLiteral("hero.png")) heroId = lib.cardAssetIdForIndex(i);
        else if (fn == QStringLiteral("sub.png")) subId = lib.cardAssetIdForIndex(i);
    }
    QVERIFY(!heroId.isEmpty() && !subId.isEmpty());

    QSignalSpy mutSpy(&org, &miaopic::OrganizeController::mutationCompleted);
    org.createFolder(QString(), QStringLiteral("角色参考"));
    QTRY_VERIFY_WITH_TIMEOUT(!findFolderId(lib.flatFolders(), QStringLiteral("角色参考")).isEmpty(), 5000);
    const QString charFid = findFolderId(lib.flatFolders(), QStringLiteral("角色参考"));

    org.createFolder(charFid, QStringLiteral("立绘"));
    QTRY_VERIFY_WITH_TIMEOUT(!findFolderId(lib.flatFolders(), QStringLiteral("立绘")).isEmpty(), 5000);
    const QString subFid = findFolderId(lib.flatFolders(), QStringLiteral("立绘"));

    org.assignFolders({heroId}, {charFid}, QStringLiteral("add"));
    org.assignFolders({subId}, {subFid}, QStringLiteral("add"));
    org.setRating({heroId}, 5);
    org.updateNote(heroId, QStringLiteral("素材包测试备注"));
    org.addTags({heroId}, {QStringLiteral("精选")});
    QTRY_VERIFY_WITH_TIMEOUT(mutSpy.count() >= 7, 5000);

    // 1) 整库导出为层级文件夹
    const QString folderExportOut = tmp.filePath(QStringLiteral("exp-folder-tree"));
    QSignalSpy libExpSpy(&org, &miaopic::OrganizeController::libraryExportCompleted);
    org.exportLibraryToFolder(folderExportOut);
    QTRY_COMPARE_WITH_TIMEOUT(libExpSpy.count(), 1, 10000);
    QCOMPARE(libExpSpy.at(0).at(1).toString(), QStringLiteral("folder"));
    QCOMPARE(libExpSpy.at(0).at(2).toInt(), 2);
    QCOMPARE(libExpSpy.at(0).at(3).toInt(), 3);
    const QString expRoot = libExpSpy.at(0).at(0).toString();
    QVERIFY(QFileInfo::exists(expRoot + QStringLiteral("/orphan.png")));
    QVERIFY(QFileInfo::exists(expRoot + QStringLiteral("/角色参考/hero.png")));
    QVERIFY(QFileInfo::exists(expRoot + QStringLiteral("/角色参考/立绘/sub.png")));

    // 2) 整库导出为 .miaopack
    const QString libPackPath = tmp.filePath(QStringLiteral("packs/全库备份.miaopack"));
    org.exportLibraryToPack(libPackPath);
    QTRY_COMPARE_WITH_TIMEOUT(libExpSpy.count(), 2, 10000);
    QCOMPARE(libExpSpy.at(1).at(1).toString(), QStringLiteral("pack"));
    QCOMPARE(libExpSpy.at(1).at(3).toInt(), 3);
    QVERIFY(QFileInfo::exists(libPackPath));

    // 3) 单文件夹（含子文件夹）导出为 .miaopack
    const QString folderPackPath = tmp.filePath(QStringLiteral("packs/角色设定集.miaopack"));
    QSignalSpy packExpSpy(&org, &miaopic::OrganizeController::packExportCompleted);
    org.exportFolderToPack(charFid, folderPackPath, QStringLiteral("角色参考"));
    QTRY_COMPARE_WITH_TIMEOUT(packExpSpy.count(), 1, 10000);
    QCOMPARE(packExpSpy.at(0).at(1).toInt(), 2);
    QCOMPARE(packExpSpy.at(0).at(2).toInt(), 2);
    QVERIFY(QFileInfo::exists(folderPackPath));

    // 4) 切换到全新目标库，验证根目录导入整库素材包 & 文件夹右键导入子素材包
    lib.openLibrary(dstDb);
    QTRY_VERIFY_WITH_TIMEOUT(lib.libraryOpen() && lib.countAll() == 0, 5000);

    QSignalSpy packImpSpy(&imp, &miaopic::ImportController::packImportCompleted);
    imp.importMiaoPack(libPackPath, QString());
    QTRY_COMPARE_WITH_TIMEOUT(packImpSpy.count(), 1, 10000);
    QCOMPARE(packImpSpy.at(0).at(1).toString(), QStringLiteral("全库备份"));
    QCOMPARE(packImpSpy.at(0).at(2).toInt(), 3);  // 全库备份 + 角色参考 + 立绘
    QCOMPARE(packImpSpy.at(0).at(3).toInt(), 3);
    QTRY_COMPARE_WITH_TIMEOUT(lib.countAll(), 3, 5000);

    const QString importedRootFid = packImpSpy.at(0).at(0).toString();
    QVERIFY(!importedRootFid.isEmpty());

    // 作为子文件夹导入「角色设定集.miaopack」到「全库备份」下
    imp.importMiaoPack(folderPackPath, importedRootFid);
    QTRY_COMPARE_WITH_TIMEOUT(packImpSpy.count(), 2, 10000);
    QCOMPARE(packImpSpy.at(1).at(1).toString(), QStringLiteral("角色设定集"));
    QCOMPARE(packImpSpy.at(1).at(2).toInt(), 2);  // 角色设定集 + 立绘（不双重嵌套）
    QCOMPARE(packImpSpy.at(1).at(4).toInt(), 2);  // 与库内已有素材自动去重关联

    lib.shutdown();
    engine.shutdown();
}

QTEST_MAIN(OrganizeTest)
#include "OrganizeTest.moc"
