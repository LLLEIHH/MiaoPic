#include <QDir>
#include <QImage>
#include <QSignalSpy>
#include <QTemporaryDir>
#include <QtTest/QtTest>

#include "controllers/AiMcpController.h"
#include "controllers/AppShellController.h"
#include "controllers/EngineController.h"
#include "controllers/ImportController.h"
#include "controllers/LibraryController.h"
#include "controllers/OrganizeController.h"
#include "controllers/SearchController.h"
#include "providers/MediaRegistry.h"

namespace {

bool writeSolidPng(const QString& path, int w, int h, const QColor& c) {
    QImage img(w, h, QImage::Format_RGBA8888);
    img.fill(c);
    return img.save(path, "PNG");
}

QString findAssetIdByName(const miaopic::LibraryController& lib, const QString& fileName) {
    for (int i = 0; i < lib.currentAssetCount(); ++i) {
        const QVariantMap m = lib.assetAt(i);
        if (m.value(QStringLiteral("fileName")).toString() == fileName) {
            return m.value(QStringLiteral("id")).toString();
        }
    }
    return {};
}

QString findFolderIdByName(const miaopic::LibraryController& lib, const QString& name) {
    for (const QVariant& v : lib.flatFolders()) {
        const QVariantMap m = v.toMap();
        if (m.value(QStringLiteral("name")).toString() == name) {
            return m.value(QStringLiteral("id")).toString();
        }
    }
    return {};
}

}  // namespace

class SearchSmartFolderTest final : public QObject {
    Q_OBJECT

private slots:
    void parseDirectivesColorHintsAndQuotes();
    void omniSearchJiebaColorSizeScopeAndSmartFolderPersistence();
    void stackCollapseAcrossAllViewsSearchAndLocate();
};

void SearchSmartFolderTest::parseDirectivesColorHintsAndQuotes() {
    miaopic::SearchController sc(nullptr);

    const QVariantMap parsed =
        sc.parseQuery(QStringLiteral(R"(A/W+2000 F=PNG,PSD C=暖黄 "W-2000" W= 极简海报)"));
    QCOMPARE(parsed.value(QStringLiteral("scope")).toString(), QStringLiteral("all"));
    QCOMPARE(parsed.value(QStringLiteral("scopeRaw")).toString(), QStringLiteral("A/"));
    QCOMPARE(parsed.value(QStringLiteral("hasOnlyErrors")).toBool(), false);

    const QVariantList terms = parsed.value(QStringLiteral("terms")).toList();
    QCOMPARE(terms.size(), 6);
    QCOMPARE(terms.at(0).toMap().value(QStringLiteral("prefix")).toString(), QStringLiteral("宽度"));
    QCOMPARE(terms.at(2).toMap().value(QStringLiteral("colorHex")).toString(),
             QStringLiteral("#F8D25A"));
    QCOMPARE(terms.at(3).toMap().value(QStringLiteral("quoted")).toBool(), true);
    QCOMPARE(terms.at(3).toMap().value(QStringLiteral("label")).toString(),
             QStringLiteral("W-2000"));
    QCOMPARE(terms.at(4).toMap().value(QStringLiteral("kind")).toString(), QStringLiteral("issue"));
    QCOMPARE(terms.at(5).toMap().value(QStringLiteral("label")).toString(),
             QStringLiteral("极简海报"));

    // 色彩联想提示（键入 C=黄 应匹配预设暖黄/黄等）
    const QVariantList colorHints = sc.suggestHints(QStringLiteral("C=黄"));
    QVERIFY(!colorHints.isEmpty());
    QVERIFY(!colorHints.first().toMap().value(QStringLiteral("colorHex")).toString().isEmpty());
}

void SearchSmartFolderTest::omniSearchJiebaColorSizeScopeAndSmartFolderPersistence() {
    QTemporaryDir tmp;
    QVERIFY(tmp.isValid());
    const QString dbPath = tmp.filePath(QStringLiteral("search-lib/library.db"));
    const QString imgDir = tmp.filePath(QStringLiteral("imgs"));
    QDir().mkpath(imgDir);

    // 3 张不同主色与尺寸的素材：暖黄大图、红中图、蓝小图
    QVERIFY(writeSolidPng(imgDir + QStringLiteral("/poster_warm.png"), 240, 120, QColor(248, 210, 90)));
    QVERIFY(writeSolidPng(imgDir + QStringLiteral("/banner_red.png"), 120, 120, QColor(220, 38, 38)));
    QVERIFY(writeSolidPng(imgDir + QStringLiteral("/icon_blue.png"), 64, 64, QColor(35, 80, 210)));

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
    miaopic::SearchController sc(nullptr);
    sc.initialize(&engine, &lib, &shell);

    QSignalSpy impSpy(&imp, &miaopic::ImportController::importCompleted);
    imp.importPaths({imgDir}, QStringLiteral("indexed"));
    QTRY_VERIFY_WITH_TIMEOUT(impSpy.count() == 1, 10000);
    QTRY_COMPARE_WITH_TIMEOUT(lib.countAll(), 3, 5000);

    const QString warmId = findAssetIdByName(lib, QStringLiteral("poster_warm.png"));
    const QString redId = findAssetIdByName(lib, QStringLiteral("banner_red.png"));
    QVERIFY(!warmId.isEmpty() && !redId.isEmpty());

    // 写入中文备注、星标与标签（验证 jieba 中文短语 FTS5 同步）
    org.setRating({warmId}, 5);
    org.addTags({warmId}, {QStringLiteral("精选")});
    org.updateNote(warmId, QStringLiteral("极简海报主视觉方案"));
    QTRY_VERIFY_WITH_TIMEOUT(org.noteSaveState() == QStringLiteral("已保存"), 5000);

    // 建父/子文件夹测试作用域（默认子树 / ./仅当前层 / A/全局库）
    org.createFolder(QString(), QStringLiteral("设计稿"));
    QTRY_COMPARE_WITH_TIMEOUT(lib.totalFolderCount(), 1, 5000);
    const QString f1 = findFolderIdByName(lib, QStringLiteral("设计稿"));
    org.createFolder(f1, QStringLiteral("子集"));
    QTRY_COMPARE_WITH_TIMEOUT(lib.totalFolderCount(), 2, 5000);
    const QString f2 = findFolderIdByName(lib, QStringLiteral("子集"));

    org.assignFolders({warmId}, {f1}, QStringLiteral("add"));
    org.assignFolders({redId}, {f2}, QStringLiteral("add"));
    QTRY_COMPARE_WITH_TIMEOUT(lib.countOrphans(), 1, 5000);

    // 1) 中文短语分词检索
    lib.setSearchQuery(QStringLiteral("A/极简海报"));
    QTRY_VERIFY_WITH_TIMEOUT(lib.searchActive() && lib.searchTotal() == 1 && lib.currentAssetCount() == 1, 5000);
    QCOMPARE(lib.cardAssetIdForIndex(0), warmId);

    // 2) 色彩 C=暖黄 + 宽度 W+200 + 星标 *+4 联合检索
    lib.setSearchQuery(QStringLiteral("A/C=暖黄 W+200 *+4"));
    QTRY_VERIFY_WITH_TIMEOUT(lib.searchTotal() == 1 && lib.currentAssetCount() == 1, 5000);
    QCOMPARE(lib.cardAssetIdForIndex(0), warmId);

    // 3) 作用域验证：切到 f1 后，无前缀命中 2 张、./ 命中 1 张、A/ 命中 3 张
    lib.clearSearchQuery();
    lib.selectSection(QStringLiteral("folder"), f1);
    QTRY_COMPARE_WITH_TIMEOUT(lib.currentAssetCount(), 2, 5000);

    lib.setSearchQuery(QStringLiteral("F=PNG"));
    QTRY_COMPARE_WITH_TIMEOUT(lib.searchTotal(), 2, 5000);
    lib.setSearchQuery(QStringLiteral("./F=PNG"));
    QTRY_COMPARE_WITH_TIMEOUT(lib.searchTotal(), 1, 5000);
    lib.setSearchQuery(QStringLiteral("A/F=PNG"));
    QTRY_COMPARE_WITH_TIMEOUT(lib.searchTotal(), 3, 5000);

    // 4) 语法错误不中断快照，明确返回 searchError
    lib.setSearchQuery(QStringLiteral("W=abc"));
    QTRY_VERIFY_WITH_TIMEOUT(!lib.searchError().isEmpty() && lib.currentAssetCount() == 0, 5000);

    // 5) 智能文件夹：拦截非法规则 + 保存有效规则 + 实时计数 + 选中 + 重命名 + 跨重启持久化
    QSignalSpy failSpy(&sc, &miaopic::SearchController::smartFolderFailed);
    sc.createSmartFolder(QStringLiteral("无效规则"), QStringLiteral("C=乱写颜色"));
    QTRY_COMPARE_WITH_TIMEOUT(failSpy.count(), 1, 5000);

    QSignalSpy createdSpy(&sc, &miaopic::SearchController::smartFolderCreated);
    sc.createSmartFolder(QStringLiteral("高星暖黄"), QStringLiteral("A/C=暖黄 *+4"));
    QTRY_COMPARE_WITH_TIMEOUT(createdSpy.count(), 1, 5000);
    const QString sfId = createdSpy.at(0).at(0).toString();
    QVERIFY(!sfId.isEmpty());

    QTRY_COMPARE_WITH_TIMEOUT(lib.smartFolders().size(), 1, 5000);
    QCOMPARE(lib.smartFolders().first().toMap().value(QStringLiteral("assetCount")).toInt(), 1);

    lib.selectSmartFolder(sfId);
    QTRY_VERIFY_WITH_TIMEOUT(
        lib.activeSection() == QStringLiteral("smart") && lib.currentAssetCount() == 1, 5000);
    QCOMPARE(lib.cardAssetIdForIndex(0), warmId);
    QCOMPARE(lib.smartFolderQuery(sfId), QStringLiteral("A/C=暖黄 *+4"));

    sc.renameSmartFolder(sfId, QStringLiteral("精选暖黄大图"));
    QTRY_VERIFY_WITH_TIMEOUT(
        lib.smartFolders().first().toMap().value(QStringLiteral("name")).toString() ==
            QStringLiteral("精选暖黄大图"),
        5000);

    // 6) 关闭并重新打开库：验证智能文件夹及其实时计数持久化完整
    lib.shutdown();

    miaopic::LibraryController lib2(nullptr);
    lib2.initialize(&engine, &registry, &shell, tmp.filePath(QStringLiteral("cfg")), false);
    lib2.openLibrary(dbPath, false, false);
    QTRY_VERIFY_WITH_TIMEOUT(lib2.libraryOpen() && lib2.smartFolders().size() == 1, 5000);
    QCOMPARE(lib2.smartFolders().first().toMap().value(QStringLiteral("name")).toString(),
             QStringLiteral("精选暖黄大图"));
    QCOMPARE(lib2.smartFolders().first().toMap().value(QStringLiteral("assetCount")).toInt(), 1);

    miaopic::SearchController sc2(nullptr);
    sc2.initialize(&engine, &lib2, &shell);
    sc2.deleteSmartFolder(sfId);
    QTRY_COMPARE_WITH_TIMEOUT(lib2.smartFolders().size(), 0, 5000);

    lib2.shutdown();
    engine.shutdown();
}

void SearchSmartFolderTest::stackCollapseAcrossAllViewsSearchAndLocate() {
    QTemporaryDir tmp;
    QVERIFY(tmp.isValid());
    const QString dbPath = tmp.filePath(QStringLiteral("stack-lib/library.db"));
    const QString imgDir = tmp.filePath(QStringLiteral("stack-imgs"));
    const QString cfgDir = tmp.filePath(QStringLiteral("stack-cfg"));
    QDir().mkpath(imgDir);

    QVERIFY(writeSolidPng(imgDir + QStringLiteral("/s1.png"), 128, 128, QColor(240, 120, 40)));
    QVERIFY(writeSolidPng(imgDir + QStringLiteral("/s2.png"), 128, 128, QColor(235, 125, 45)));
    QVERIFY(writeSolidPng(imgDir + QStringLiteral("/s3.png"), 128, 128, QColor(40, 140, 230)));

    miaopic::AppShellController shell(nullptr);
    shell.initialize(cfgDir);
    QVERIFY(shell.collapseStacks());

    miaopic::EngineController engine(nullptr);
    QVERIFY(engine.initialize());
    miaopic::MediaRegistry registry;
    registry.setCacheRoot(tmp.filePath(QStringLiteral("stack-cache")));

    miaopic::LibraryController lib(nullptr);
    lib.initialize(&engine, &registry, &shell, cfgDir, false);
    lib.openLibrary(dbPath, false, false);
    QTRY_VERIFY_WITH_TIMEOUT(lib.libraryOpen(), 5000);
    QVERIFY(lib.collapseStacks());

    miaopic::ImportController imp(nullptr);
    imp.initialize(&engine, &lib, &shell);
    miaopic::OrganizeController org(nullptr);
    org.initialize(&engine, &lib, &shell);
    miaopic::SearchController sc(nullptr);
    sc.initialize(&engine, &lib, &shell);
    miaopic::AiMcpController ai(nullptr);
    ai.initialize(&engine, &lib, &org, nullptr, &shell, cfgDir, &registry);

    QSignalSpy impSpy(&imp, &miaopic::ImportController::importCompleted);
    imp.importPaths({imgDir}, QStringLiteral("indexed"));
    QTRY_VERIFY_WITH_TIMEOUT(impSpy.count() == 1, 10000);
    QTRY_COMPARE_WITH_TIMEOUT(lib.currentAssetCount(), 3, 5000);

    const QString id1 = findAssetIdByName(lib, QStringLiteral("s1.png"));
    const QString id2 = findAssetIdByName(lib, QStringLiteral("s2.png"));
    const QString id3 = findAssetIdByName(lib, QStringLiteral("s3.png"));
    QVERIFY(!id1.isEmpty() && !id2.isEmpty() && !id3.isEmpty());

    // 先手动切到平铺模式，再执行「叠放」应自动重新开启收拢，立刻把 3 张收拢为 2 张（s1 封面 + s3）
    shell.setCollapseStacks(false);
    QVERIFY(!lib.collapseStacks());
    ai.createStack({id1, id2}, QStringLiteral("测试堆叠"));
    QTRY_VERIFY_WITH_TIMEOUT(lib.collapseStacks() && lib.currentAssetCount() == 2, 5000);
    QCOMPARE(lib.countAll(), 3);

    const QVariantMap coverCard = lib.assetById(id1);
    const QString stackId = coverCard.value(QStringLiteral("stackId")).toString();
    QVERIFY(!stackId.isEmpty());
    QCOMPARE(coverCard.value(QStringLiteral("stackCount")).toInt(), 2);
    QCOMPARE(coverCard.value(QStringLiteral("stackTitle")).toString(), QStringLiteral("测试堆叠"));
    QCOMPARE(lib.indexForAssetId(id2), -1);

    // 重命名堆叠素材并校验折叠与展开卡片均同步更新，再清空后恢复空名
    ai.renameStack(stackId, QStringLiteral("角色定稿"));
    QTRY_COMPARE_WITH_TIMEOUT(
        lib.assetById(id1).value(QStringLiteral("stackTitle")).toString(),
        QStringLiteral("角色定稿"), 5000);
    lib.expandStackInline(stackId);
    QTRY_COMPARE_WITH_TIMEOUT(lib.currentAssetCount(), 3, 5000);
    QCOMPARE(lib.assetById(id1).value(QStringLiteral("stackTitle")).toString(),
             QStringLiteral("角色定稿"));
    QCOMPARE(lib.assetById(id2).value(QStringLiteral("stackTitle")).toString(),
             QStringLiteral("角色定稿"));
    lib.collapseStackInline(stackId);
    QTRY_COMPARE_WITH_TIMEOUT(lib.currentAssetCount(), 2, 5000);
    ai.renameStack(stackId, QString());
    QTRY_VERIFY_WITH_TIMEOUT(
        lib.assetById(id1).value(QStringLiteral("stackTitle")).toString().isEmpty(), 5000);

    // 模拟重开库后收拢态快照仅注册封面 s1、未注册被收拢的非封面成员 s2；
    // 打开堆叠素材窗口后，所有成员（含非封面 s2）都必须完成 MediaRegistry 注册并具备缩略图/预览 URL
    lib.closeLibrary();
    lib.openLibrary(dbPath, false, false);
    QTRY_VERIFY_WITH_TIMEOUT(lib.libraryOpen() && lib.currentAssetCount() == 2, 5000);
    miaopic::MediaSourceEntry beforeEntry;
    QVERIFY(registry.lookupSource(QStringLiteral("asset/") + id1, &beforeEntry));
    QVERIFY(!registry.lookupSource(QStringLiteral("asset/") + id2, &beforeEntry));

    ai.openStackDrawer(stackId);
    QTRY_VERIFY_WITH_TIMEOUT(ai.stackDrawerOpen(), 5000);
    miaopic::MediaSourceEntry afterCover;
    miaopic::MediaSourceEntry afterMember;
    QVERIFY(registry.lookupSource(QStringLiteral("asset/") + id1, &afterCover));
    QVERIFY(registry.lookupSource(QStringLiteral("asset/") + id2, &afterMember));
    QVERIFY(!afterCover.sourcePath.isEmpty());
    QVERIFY(!afterMember.sourcePath.isEmpty());

    const QVariantList drawerItems =
        ai.activeStackDetail().value(QStringLiteral("items")).toList();
    QCOMPARE(drawerItems.size(), 2);
    for (const QVariant& iv : drawerItems) {
        const QVariantMap m = iv.toMap();
        QVERIFY(!m.value(QStringLiteral("thumbUrl")).toString().isEmpty());
        QVERIFY(!m.value(QStringLiteral("previewUrl")).toString().isEmpty());
        QVERIFY(!m.value(QStringLiteral("absPath")).toString().isEmpty());
        QVERIFY(!m.value(QStringLiteral("dimensions")).toString().isEmpty());
    }
    ai.closeStackDrawer();
    QVERIFY(!ai.stackDrawerOpen());

    // 重置筛选不得意外关闭素材叠收拢状态
    lib.resetAllFilters();
    QVERIFY(lib.collapseStacks());
    QCOMPARE(lib.currentAssetCount(), 2);

    // 搜索结果同样遵守收拢模式；精确搜索非封面 s2 时仍能命中 s2
    lib.setSearchQuery(QStringLiteral("A/F=PNG"));
    QTRY_VERIFY_WITH_TIMEOUT(lib.searchActive() && lib.searchTotal() == 2 && lib.currentAssetCount() == 2, 5000);
    lib.setSearchQuery(QStringLiteral("A/\"s2.png\""));
    QTRY_VERIFY_WITH_TIMEOUT(lib.searchTotal() == 1 && lib.currentAssetCount() == 1, 5000);
    QCOMPARE(lib.cardAssetIdForIndex(0), id2);
    lib.clearSearchQuery();
    QTRY_COMPARE_WITH_TIMEOUT(lib.currentAssetCount(), 2, 5000);

    // 智能文件夹同样遵守收拢模式
    QSignalSpy sfSpy(&sc, &miaopic::SearchController::smartFolderCreated);
    sc.createSmartFolder(QStringLiteral("全部PNG"), QStringLiteral("A/F=PNG"));
    QTRY_COMPARE_WITH_TIMEOUT(sfSpy.count(), 1, 5000);
    const QString sfId = sfSpy.at(0).at(0).toString();
    lib.selectSmartFolder(sfId);
    QTRY_VERIFY_WITH_TIMEOUT(lib.activeSection() == QStringLiteral("smart") && lib.currentAssetCount() == 2, 5000);
    lib.resetAllFilters();
    QTRY_COMPARE_WITH_TIMEOUT(lib.currentAssetCount(), 2, 5000);

    // 在收拢模式下定位被折叠的非封面成员 s2，应优雅回退定位到封面 s1（不丢失也不破坏收拢状态）
    QSignalSpy locateSpy(&lib, &miaopic::LibraryController::assetLocateReady);
    lib.locateAssetInLibrary(id2);
    QTRY_COMPARE_WITH_TIMEOUT(locateSpy.count(), 1, 5000);
    QCOMPARE(locateSpy.at(0).at(1).toString(), id1);
    QVERIFY(lib.collapseStacks());

    // 单叠内联展开与收拢：在缩略图视图原地展开该叠（保持全局收拢态不变），展开后定位 s2 直接命中 s2，再次收拢恢复 2 张
    QVERIFY(lib.isStackCollapsed(stackId));
    lib.expandStackInline(stackId);
    QTRY_COMPARE_WITH_TIMEOUT(lib.currentAssetCount(), 3, 5000);
    QVERIFY(lib.collapseStacks());
    QVERIFY(!lib.isStackCollapsed(stackId));
    const int idx1 = lib.indexForAssetId(id1);
    const int idx2 = lib.indexForAssetId(id2);
    QVERIFY(idx1 >= 0 && idx2 >= 0);
    QCOMPARE(idx2, idx1 + 1);
    locateSpy.clear();
    lib.locateAssetInLibrary(id2);
    QTRY_COMPARE_WITH_TIMEOUT(locateSpy.count(), 1, 5000);
    QCOMPARE(locateSpy.at(0).at(1).toString(), id2);

    lib.collapseStackInline(stackId);
    QTRY_COMPARE_WITH_TIMEOUT(lib.currentAssetCount(), 2, 5000);
    QVERIFY(lib.isStackCollapsed(stackId));
    QCOMPARE(lib.indexForAssetId(id2), -1);

    // 全局平铺下同样支持按单叠收拢与再展开；切换全局收拢时自动重置单叠覆盖
    shell.toggleCollapseStacks();
    QTRY_COMPARE_WITH_TIMEOUT(lib.currentAssetCount(), 3, 5000);
    QVERIFY(!lib.isStackCollapsed(stackId));
    lib.collapseStackInline(stackId);
    QTRY_COMPARE_WITH_TIMEOUT(lib.currentAssetCount(), 2, 5000);
    QVERIFY(lib.isStackCollapsed(stackId));
    lib.expandStackInline(stackId);
    QTRY_COMPARE_WITH_TIMEOUT(lib.currentAssetCount(), 3, 5000);
    QVERIFY(!lib.isStackCollapsed(stackId));

    // 切回收拢 -> 2 张；解散叠放 -> 恢复 3 张
    shell.toggleCollapseStacks();
    QTRY_COMPARE_WITH_TIMEOUT(lib.currentAssetCount(), 2, 5000);
    ai.dissolveStack(stackId);
    QTRY_COMPARE_WITH_TIMEOUT(lib.currentAssetCount(), 3, 5000);

    ai.shutdown();
    lib.shutdown();
    engine.shutdown();
}

QTEST_MAIN(SearchSmartFolderTest)
#include "SearchSmartFolderTest.moc"
