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
    void folderReorderAndMoveTargetCandidatesPersistence();
    void folderDeleteChoiceKeepOrDeleteAssets();
    void folderCreateSiblingAfterAndSubfolderAtTop();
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

void OrganizeTest::folderReorderAndMoveTargetCandidatesPersistence() {
    // 1) FolderTreeModel 本地兄弟区块范围 + 乐观重排 + 展开路径校验
    miaopic::FolderTreeModel tree;
    tree.setTreeFromJson(QJsonArray{
        QJsonObject{
            {QStringLiteral("id"), QStringLiteral("r1")},
            {QStringLiteral("name"), QStringLiteral("根一")},
            {QStringLiteral("children"),
             QJsonArray{
                 QJsonObject{{QStringLiteral("id"), QStringLiteral("c1")},
                             {QStringLiteral("name"), QStringLiteral("子一")}},
                 QJsonObject{{QStringLiteral("id"), QStringLiteral("c2")},
                             {QStringLiteral("name"), QStringLiteral("子二")}},
             }},
        },
        QJsonObject{{QStringLiteral("id"), QStringLiteral("r2")},
                    {QStringLiteral("name"), QStringLiteral("根二")}},
        QJsonObject{{QStringLiteral("id"), QStringLiteral("r3")},
                    {QStringLiteral("name"), QStringLiteral("根三")}},
    });

    tree.toggleExpanded(QStringLiteral("r1"));
    const QVariantList rootBlocks = tree.siblingRowBlocks(QString());
    QCOMPARE(rootBlocks.size(), 3);
    QCOMPARE(rootBlocks.at(0).toMap().value(QStringLiteral("folderId")).toString(),
             QStringLiteral("r1"));
    QCOMPARE(rootBlocks.at(0).toMap().value(QStringLiteral("startRow")).toInt(), 0);
    QCOMPARE(rootBlocks.at(0).toMap().value(QStringLiteral("endRow")).toInt(), 2);
    QCOMPARE(rootBlocks.at(1).toMap().value(QStringLiteral("startRow")).toInt(), 3);
    QCOMPARE(rootBlocks.at(1).toMap().value(QStringLiteral("endRow")).toInt(), 3);

    const QVariantList childBlocks = tree.siblingRowBlocks(QStringLiteral("r1"));
    QCOMPARE(childBlocks.size(), 2);
    QCOMPARE(childBlocks.at(0).toMap().value(QStringLiteral("folderId")).toString(),
             QStringLiteral("c1"));
    QCOMPARE(childBlocks.at(1).toMap().value(QStringLiteral("folderId")).toString(),
             QStringLiteral("c2"));

    QVERIFY(tree.reorderSibling(QStringLiteral("r3"), QStringLiteral("r1")));
    QCOMPARE(tree.folderIdAtVisibleRow(0), QStringLiteral("r3"));
    QCOMPARE(tree.folderIdAtVisibleRow(1), QStringLiteral("r1"));
    QCOMPARE(tree.folderIdAtVisibleRow(2), QStringLiteral("c1"));
    QCOMPARE(tree.folderIdAtVisibleRow(3), QStringLiteral("c2"));
    QCOMPARE(tree.folderIdAtVisibleRow(4), QStringLiteral("r2"));
    QVERIFY(!tree.reorderSibling(QStringLiteral("r3"), QStringLiteral("r1")));
    QVERIFY(tree.reorderSibling(QStringLiteral("c2"), QStringLiteral("c1")));
    QCOMPARE(tree.folderIdAtVisibleRow(2), QStringLiteral("c2"));
    QCOMPARE(tree.folderIdAtVisibleRow(3), QStringLiteral("c1"));
    QCOMPARE(tree.parentFolderIdOf(QStringLiteral("c2")), QStringLiteral("r1"));

    // 2) 真实 DB 端到端校验：手动拖动排序持久化 + 「移动到文件夹」最近 10 个与搜索候选过滤
    QTemporaryDir tmp;
    QVERIFY(tmp.isValid());
    const QString dbPath = tmp.filePath(QStringLiteral("reorder-move/library.db"));
    const QString cfgDir = tmp.filePath(QStringLiteral("cfg"));

    miaopic::AppShellController shell(nullptr);
    shell.initialize(cfgDir);
    miaopic::EngineController engine(nullptr);
    QVERIFY(engine.initialize());
    miaopic::MediaRegistry registry;
    registry.setCacheRoot(tmp.filePath(QStringLiteral("cache")));

    miaopic::LibraryController lib(nullptr);
    lib.initialize(&engine, &registry, &shell, cfgDir, false);
    lib.openLibrary(dbPath, false, false);
    QTRY_VERIFY_WITH_TIMEOUT(lib.libraryOpen(), 5000);

    miaopic::OrganizeController org(nullptr);
    org.initialize(&engine, &lib, &shell);

    // 创建 12 个根文件夹 + 1 个子文件夹 + 1 个孙文件夹（共 14 个）
    QStringList rootNames;
    for (int i = 1; i <= 12; ++i) {
        const QString nm = QStringLiteral("目录_%1").arg(i, 2, 10, QLatin1Char('0'));
        rootNames.append(nm);
        org.createFolder(QString(), nm);
        QTRY_COMPARE_WITH_TIMEOUT(lib.totalFolderCount(), i, 5000);
    }

    QStringList rootIds;
    for (const QString& nm : rootNames) {
        const QString fid = findFolderId(lib.flatFolders(), nm);
        QVERIFY(!fid.isEmpty());
        rootIds.append(fid);
    }

    org.createFolder(rootIds.at(0), QStringLiteral("子层A"));
    QTRY_COMPARE_WITH_TIMEOUT(lib.totalFolderCount(), 13, 5000);
    const QString subA = findFolderId(lib.flatFolders(), QStringLiteral("子层A"));
    QVERIFY(!subA.isEmpty());

    org.createFolder(subA, QStringLiteral("孙层B"));
    QTRY_COMPARE_WITH_TIMEOUT(lib.totalFolderCount(), 14, 5000);
    const QString grandB = findFolderId(lib.flatFolders(), QStringLiteral("孙层B"));
    QVERIFY(!grandB.isEmpty());

    // 依次访问全部 14 个文件夹，使最近使用队列装满（最新在前）
    for (const QString& fid : rootIds) lib.recordRecentFolder(fid);
    lib.recordRecentFolder(subA);
    lib.recordRecentFolder(grandB);
    lib.recordRecentFolder(rootIds.at(0));

    // 对 rootIds[0] 查询最近使用的 10 个可移动目标：必须排除自身、子孙(subA/grandB)并补足 10 个
    const QVariantList recentTargets = lib.moveTargetFolders(rootIds.at(0), QString(), 10);
    QCOMPARE(recentTargets.size(), 10);
    for (const QVariant& v : recentTargets) {
        const QString tid = v.toMap().value(QStringLiteral("id")).toString();
        QVERIFY(tid != rootIds.at(0));
        QVERIFY(tid != subA);
        QVERIFY(tid != grandB);
    }
    // 对 subA 查询目标：必须排除自身、孙层B 以及当前父级 rootIds[0]
    const QVariantList subTargets = lib.moveTargetFolders(subA, QStringLiteral("目录_01"), 30);
    QVERIFY(subTargets.isEmpty());
    // 搜索应命中其他有效目录并带出 parentName
    const QVariantList searchSub = lib.moveTargetFolders(rootIds.at(1), QStringLiteral("子层"), 30);
    QCOMPARE(searchSub.size(), 1);
    QCOMPARE(searchSub.first().toMap().value(QStringLiteral("id")).toString(), subA);
    QCOMPARE(searchSub.first().toMap().value(QStringLiteral("parentName")).toString(),
             QStringLiteral("目录_01"));

    // 执行同级重排：把 目录_12 拖到 目录_01 之前，再把 目录_02 拖到末尾
    QSignalSpy mutSpy(&org, &miaopic::OrganizeController::mutationCompleted);
    org.reorderFolder(rootIds.at(11), rootIds.at(0));
    // 乐观更新立即生效
    QCOMPARE(lib.folderIdAtVisibleRow(0), rootIds.at(11));
    QCOMPARE(lib.folderIdAtVisibleRow(1), rootIds.at(0));
    QTRY_VERIFY_WITH_TIMEOUT(mutSpy.count() >= 1, 5000);

    org.reorderFolder(rootIds.at(1), QString());
    QTRY_VERIFY_WITH_TIMEOUT(mutSpy.count() >= 2, 5000);

    // 通过「移动到文件夹」将 目录_03 移入 目录_01 成为其子文件夹，并记录最近使用
    const QString movingId = rootIds.at(2);
    org.moveFolder(movingId, rootIds.at(0));
    QTRY_VERIFY_WITH_TIMEOUT(mutSpy.count() >= 3, 5000);
    QTRY_VERIFY_WITH_TIMEOUT(
        lib.recentFolders().first().toMap().value(QStringLiteral("id")).toString() == rootIds.at(0),
        5000);

    // 重启库验证重排顺序与子文件夹归属完整持久化
    lib.shutdown();

    miaopic::LibraryController lib2(nullptr);
    lib2.initialize(&engine, &registry, &shell, cfgDir, false);
    lib2.openLibrary(dbPath, false, false);
    QTRY_VERIFY_WITH_TIMEOUT(lib2.libraryOpen() && lib2.totalFolderCount() == 14, 5000);

    QCOMPARE(lib2.folderIdAtVisibleRow(0), rootIds.at(11));
    QCOMPARE(lib2.folderIdAtVisibleRow(1), rootIds.at(0));
    QCOMPARE(lib2.folderIdAtVisibleRow(10), rootIds.at(1));  // 11 个根目录的最后一个是 目录_02

    bool foundMovedUnderParent = false;
    for (const QVariant& v : lib2.flatFolders()) {
        const QVariantMap m = v.toMap();
        if (m.value(QStringLiteral("id")).toString() == movingId) {
            QCOMPARE(m.value(QStringLiteral("parentId")).toString(), rootIds.at(0));
            foundMovedUnderParent = true;
            break;
        }
    }
    QVERIFY(foundMovedUnderParent);

    lib2.shutdown();
    engine.shutdown();
}

void OrganizeTest::folderDeleteChoiceKeepOrDeleteAssets() {
    QTemporaryDir tmp;
    QVERIFY(tmp.isValid());
    const QString dbPath = tmp.filePath(QStringLiteral("del-choice-lib/library.db"));
    const QString cfgDir = tmp.filePath(QStringLiteral("cfg"));
    const QString imgDir = tmp.filePath(QStringLiteral("src-imgs"));
    QDir().mkpath(imgDir);

    QVERIFY(writeColoredPng(imgDir + QStringLiteral("/keep.png"), 64, 64, QColor(50, 150, 220),
                            QColor(240, 200, 80)));
    QVERIFY(writeColoredPng(imgDir + QStringLiteral("/excl1.png"), 64, 64, QColor(220, 70, 60),
                            QColor(240, 180, 180)));
    QVERIFY(writeColoredPng(imgDir + QStringLiteral("/excl2.png"), 64, 64, QColor(180, 50, 140),
                            QColor(180, 220, 240)));
    QVERIFY(writeColoredPng(imgDir + QStringLiteral("/shared.png"), 64, 64, QColor(60, 180, 90),
                            QColor(220, 240, 180)));

    miaopic::AppShellController shell(nullptr);
    shell.initialize(cfgDir);
    miaopic::EngineController engine(nullptr);
    QVERIFY(engine.initialize());
    miaopic::MediaRegistry registry;
    registry.setCacheRoot(tmp.filePath(QStringLiteral("cache")));
    miaopic::LibraryController lib(nullptr);
    lib.initialize(&engine, &registry, &shell, cfgDir, false);
    miaopic::ImportController imp(nullptr);
    imp.initialize(&engine, &lib, &shell);
    miaopic::OrganizeController org(nullptr);
    org.initialize(&engine, &lib, &shell);

    lib.openLibrary(dbPath, false, false);
    QTRY_VERIFY_WITH_TIMEOUT(lib.libraryOpen(), 5000);

    QSignalSpy impSpy(&imp, &miaopic::ImportController::importCompleted);
    imp.importPaths({imgDir}, QStringLiteral("managed"));
    QTRY_COMPARE_WITH_TIMEOUT(impSpy.count(), 1, 10000);
    QTRY_COMPARE_WITH_TIMEOUT(lib.countAll(), 4, 5000);

    QString keepAid, excl1Aid, excl2Aid, sharedAid;
    for (int i = 0; i < lib.currentAssetCount(); ++i) {
        const QString title = lib.cardTitleForIndex(i);
        const QString aid = lib.cardAssetIdForIndex(i);
        if (title == QStringLiteral("keep.png")) keepAid = aid;
        else if (title == QStringLiteral("excl1.png")) excl1Aid = aid;
        else if (title == QStringLiteral("excl2.png")) excl2Aid = aid;
        else if (title == QStringLiteral("shared.png")) sharedAid = aid;
    }
    QVERIFY(!keepAid.isEmpty() && !excl1Aid.isEmpty() && !excl2Aid.isEmpty() &&
            !sharedAid.isEmpty());

    org.createFolder(QString(), QStringLiteral("仅删目录组"));
    org.createFolder(QString(), QStringLiteral("连素材删组"));
    org.createFolder(QString(), QStringLiteral("共享留存组"));
    QTRY_COMPARE_WITH_TIMEOUT(lib.totalFolderCount(), 3, 5000);

    const QString keepFid = findFolderId(lib.flatFolders(), QStringLiteral("仅删目录组"));
    const QString delParentFid = findFolderId(lib.flatFolders(), QStringLiteral("连素材删组"));
    const QString otherFid = findFolderId(lib.flatFolders(), QStringLiteral("共享留存组"));
    QVERIFY(!keepFid.isEmpty() && !delParentFid.isEmpty() && !otherFid.isEmpty());

    org.createFolder(keepFid, QStringLiteral("仅删子目录"));
    org.createFolder(delParentFid, QStringLiteral("连删子目录"));
    QTRY_COMPARE_WITH_TIMEOUT(lib.totalFolderCount(), 5, 5000);
    const QString keepChildFid = findFolderId(lib.flatFolders(), QStringLiteral("仅删子目录"));
    const QString delChildFid = findFolderId(lib.flatFolders(), QStringLiteral("连删子目录"));
    QVERIFY(!keepChildFid.isEmpty() && !delChildFid.isEmpty());

    QSignalSpy mutSpy(&org, &miaopic::OrganizeController::mutationCompleted);
    org.assignFolders({keepAid}, {keepChildFid}, QStringLiteral("add"));
    org.assignFolders({excl1Aid}, {delParentFid}, QStringLiteral("add"));
    org.assignFolders({excl2Aid}, {delChildFid}, QStringLiteral("add"));
    org.assignFolders({sharedAid}, {delParentFid, otherFid}, QStringLiteral("add"));
    QTRY_VERIFY_WITH_TIMEOUT(mutSpy.count() >= 4, 5000);

    // 1) requestDeleteFolderChoice 返回准确的文件夹、子文件夹与独占/共享素材统计
    QSignalSpy choiceSpy(&org, &miaopic::OrganizeController::folderDeleteChoiceRequested);
    org.requestDeleteFolderChoice(delParentFid);
    QTRY_COMPARE_WITH_TIMEOUT(choiceSpy.count(), 1, 5000);
    const QVariantMap plan = choiceSpy.at(0).at(0).toMap();
    QCOMPARE(plan.value(QStringLiteral("folderId")).toString(), delParentFid);
    QCOMPARE(plan.value(QStringLiteral("folderName")).toString(), QStringLiteral("连素材删组"));
    QCOMPARE(plan.value(QStringLiteral("subfolderCount")).toInt(), 1);
    QCOMPARE(plan.value(QStringLiteral("exclusiveCount")).toInt(), 2);
    QCOMPARE(plan.value(QStringLiteral("sharedCount")).toInt(), 1);

    // 2) 选择「保留素材」：停留在子文件夹时删除父文件夹，子孙目录移除、视角回退到 all、全部 4 项素材保留
    lib.selectSection(QStringLiteral("folder"), keepChildFid);
    QCOMPARE(lib.activeFolderId(), keepChildFid);
    org.deleteFolder(keepFid);
    QTRY_COMPARE_WITH_TIMEOUT(lib.totalFolderCount(), 3, 5000);
    QCOMPARE(lib.activeSection(), QStringLiteral("all"));
    QCOMPARE(lib.countAll(), 4);

    // 3) 选择「删除素材」：删除父/子文件夹及 2 项独占素材，保留 1 项共享素材与未受影响素材
    lib.selectSection(QStringLiteral("folder"), delParentFid);
    org.confirmDeleteFolderWithAssets(delParentFid);
    QTRY_COMPARE_WITH_TIMEOUT(lib.totalFolderCount(), 1, 5000);
    QCOMPARE(lib.activeSection(), QStringLiteral("all"));
    QTRY_COMPARE_WITH_TIMEOUT(lib.countAll(), 2, 5000);

    lib.shutdown();
    engine.shutdown();
}

void OrganizeTest::folderCreateSiblingAfterAndSubfolderAtTop() {
    // 1) FolderTreeModel 就地新建草稿行位置与树形连线校验
    miaopic::FolderTreeModel tree;
    tree.setTreeFromJson(QJsonArray{
        QJsonObject{
            {QStringLiteral("id"), QStringLiteral("r1")},
            {QStringLiteral("name"), QStringLiteral("根一")},
            {QStringLiteral("children"),
             QJsonArray{
                 QJsonObject{{QStringLiteral("id"), QStringLiteral("c1")},
                             {QStringLiteral("name"), QStringLiteral("子一")}},
                 QJsonObject{{QStringLiteral("id"), QStringLiteral("c2")},
                             {QStringLiteral("name"), QStringLiteral("子二")}},
             }},
        },
        QJsonObject{{QStringLiteral("id"), QStringLiteral("r2")},
                    {QStringLiteral("name"), QStringLiteral("根二")}},
    });

    // 新建子文件夹（prepend = true）：展开 r1 且草稿行在子文件夹树顶部（row 1，位于 c1 之前）
    tree.beginInlineCreate(QStringLiteral("r1"), QString(), true);
    QCOMPARE(tree.rowCount(), 5);
    QCOMPARE(tree.inlineDraftRowIndex(), 1);
    QCOMPARE(tree.data(tree.index(1), miaopic::FolderTreeModel::IsInlineDraftRole).toBool(), true);
    QCOMPARE(tree.data(tree.index(1), miaopic::FolderTreeModel::IsLastSiblingRole).toBool(), false);
    QCOMPARE(tree.folderIdAtVisibleRow(2), QStringLiteral("c1"));
    QCOMPARE(tree.folderIdAtVisibleRow(3), QStringLiteral("c2"));
    QCOMPARE(tree.data(tree.index(3), miaopic::FolderTreeModel::IsLastSiblingRole).toBool(), true);
    tree.cancelInlineCreate();

    // 在已展开的 r1 上新建同级文件夹（after = r1）：草稿行出现在 r1 整棵子树之后、r2 之前（row 3）
    tree.beginInlineCreate(QString(), QStringLiteral("r1"), false);
    QCOMPARE(tree.rowCount(), 5);
    QCOMPARE(tree.inlineDraftRowIndex(), 3);
    QCOMPARE(tree.folderIdAtVisibleRow(0), QStringLiteral("r1"));
    QCOMPARE(tree.folderIdAtVisibleRow(1), QStringLiteral("c1"));
    QCOMPARE(tree.folderIdAtVisibleRow(2), QStringLiteral("c2"));
    QCOMPARE(tree.data(tree.index(3), miaopic::FolderTreeModel::IsInlineDraftRole).toBool(), true);
    QCOMPARE(tree.data(tree.index(3), miaopic::FolderTreeModel::DepthRole).toInt(), 0);
    QCOMPARE(tree.folderIdAtVisibleRow(4), QStringLiteral("r2"));
    tree.cancelInlineCreate();

    // 在子级 c1 上新建同级文件夹（after = c1）：草稿行插在 c1 与 c2 之间（row 2）
    tree.beginInlineCreate(QStringLiteral("r1"), QStringLiteral("c1"), false);
    QCOMPARE(tree.inlineDraftRowIndex(), 2);
    QCOMPARE(tree.data(tree.index(1), miaopic::FolderTreeModel::IsLastSiblingRole).toBool(), false);
    QCOMPARE(tree.data(tree.index(2), miaopic::FolderTreeModel::IsLastSiblingRole).toBool(), false);
    QCOMPARE(tree.data(tree.index(3), miaopic::FolderTreeModel::IsLastSiblingRole).toBool(), true);
    tree.cancelInlineCreate();

    // 在子级末位 c2 上新建同级文件夹（after = c2）：c2 不再是末位，草稿行成为末位（row 3）
    tree.beginInlineCreate(QStringLiteral("r1"), QStringLiteral("c2"), false);
    QCOMPARE(tree.inlineDraftRowIndex(), 3);
    QCOMPARE(tree.data(tree.index(2), miaopic::FolderTreeModel::IsLastSiblingRole).toBool(), false);
    QCOMPARE(tree.data(tree.index(3), miaopic::FolderTreeModel::IsLastSiblingRole).toBool(), true);
    tree.cancelInlineCreate();

    // 2) 端到端控制器 + SQLite 持久化校验
    QTemporaryDir tmp;
    QVERIFY(tmp.isValid());
    const QString dbPath = tmp.filePath(QStringLiteral("create-pos-lib/library.db"));
    const QString cfgDir = tmp.filePath(QStringLiteral("cfg"));

    miaopic::AppShellController shell(nullptr);
    shell.initialize(cfgDir);
    miaopic::EngineController engine(nullptr);
    QVERIFY(engine.initialize());
    miaopic::MediaRegistry registry;
    registry.setCacheRoot(tmp.filePath(QStringLiteral("cache")));
    miaopic::LibraryController lib(nullptr);
    lib.initialize(&engine, &registry, &shell, cfgDir, false);
    miaopic::OrganizeController org(nullptr);
    org.initialize(&engine, &lib, &shell);

    lib.openLibrary(dbPath, false, false);
    QTRY_VERIFY_WITH_TIMEOUT(lib.libraryOpen(), 5000);

    org.createFolder(QString(), QStringLiteral("根A"));
    org.createFolder(QString(), QStringLiteral("根B"));
    QTRY_COMPARE_WITH_TIMEOUT(lib.totalFolderCount(), 2, 5000);
    const QString rootA = findFolderId(lib.flatFolders(), QStringLiteral("根A"));
    const QString rootB = findFolderId(lib.flatFolders(), QStringLiteral("根B"));
    QVERIFY(!rootA.isEmpty() && !rootB.isEmpty());

    // 在根A 的下一个位置新建同级文件夹「根A之后」
    org.createFolder(QString(), QStringLiteral("根A之后"), rootA, false);
    QTRY_COMPARE_WITH_TIMEOUT(lib.totalFolderCount(), 3, 5000);
    const QString rootAfterA = findFolderId(lib.flatFolders(), QStringLiteral("根A之后"));
    QCOMPARE(lib.folderIdAtVisibleRow(0), rootA);
    QCOMPARE(lib.folderIdAtVisibleRow(1), rootAfterA);
    QCOMPARE(lib.folderIdAtVisibleRow(2), rootB);

    // 在根A 下依次以 prepend = true 新建子文件夹「子1」「子2」，「子2」应在子文件夹树顶部
    org.createFolder(rootA, QStringLiteral("子1"), QString(), true);
    QTRY_COMPARE_WITH_TIMEOUT(lib.totalFolderCount(), 4, 5000);
    org.createFolder(rootA, QStringLiteral("子2"), QString(), true);
    QTRY_COMPARE_WITH_TIMEOUT(lib.totalFolderCount(), 5, 5000);
    const QString sub1 = findFolderId(lib.flatFolders(), QStringLiteral("子1"));
    const QString sub2 = findFolderId(lib.flatFolders(), QStringLiteral("子2"));
    QCOMPARE(lib.folderIdAtVisibleRow(0), rootA);
    QCOMPARE(lib.folderIdAtVisibleRow(1), sub2);
    QCOMPARE(lib.folderIdAtVisibleRow(2), sub1);
    QCOMPARE(lib.folderIdAtVisibleRow(3), rootAfterA);
    QCOMPARE(lib.folderIdAtVisibleRow(4), rootB);

    // 重启库验证顺序完整持久化
    lib.shutdown();
    miaopic::LibraryController lib2(nullptr);
    lib2.initialize(&engine, &registry, &shell, cfgDir, false);
    lib2.openLibrary(dbPath, false, false);
    QTRY_VERIFY_WITH_TIMEOUT(lib2.libraryOpen() && lib2.totalFolderCount() == 5, 5000);
    lib2.expandFolderPath(rootA);
    QCOMPARE(lib2.folderIdAtVisibleRow(0), rootA);
    QCOMPARE(lib2.folderIdAtVisibleRow(1), sub2);
    QCOMPARE(lib2.folderIdAtVisibleRow(2), sub1);
    QCOMPARE(lib2.folderIdAtVisibleRow(3), rootAfterA);
    QCOMPARE(lib2.folderIdAtVisibleRow(4), rootB);

    lib2.shutdown();
    engine.shutdown();
}

QTEST_MAIN(OrganizeTest)
#include "OrganizeTest.moc"
