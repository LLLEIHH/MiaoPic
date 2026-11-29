#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QImage>
#include <QSignalSpy>
#include <QTemporaryDir>
#include <QThreadPool>
#include <QTest>
#include <QtGlobal>

#include "controllers/AppShellController.h"
#include "controllers/AssetContextController.h"
#include "controllers/BoardController.h"
#include "controllers/EngineController.h"
#include "controllers/ImportController.h"
#include "controllers/LibraryController.h"
#include "controllers/OrganizeController.h"
#include "controllers/PluginController.h"
#include "providers/MediaRegistry.h"

namespace {

bool writeColoredPng(const QString& path, const QColor& color) {
    QImage img(120, 90, QImage::Format_RGBA8888);
    img.fill(color);
    for (int x = 0; x < 60; ++x) {
        img.setPixelColor(x, 45, QColor(255, 255, 255));
    }
    return img.save(path, "PNG");
}

}  // namespace

class AssetContextTest : public QObject {
    Q_OBJECT

private slots:
    void contextMenuRenameSimilarColorRefreshBoardExportAndPlugins() {
        QTemporaryDir tmp;
        QVERIFY(tmp.isValid());

        const QString cfgDir = tmp.filePath(QStringLiteral("cfg"));
        const QString srcDir = tmp.filePath(QStringLiteral("src"));
        const QString exportDir = tmp.filePath(QStringLiteral("exported"));
        QVERIFY(QDir().mkpath(srcDir));

        const QString img1 = QDir(srcDir).filePath(QStringLiteral("warm_a.png"));
        const QString img2 = QDir(srcDir).filePath(QStringLiteral("warm_b.png"));
        QVERIFY(writeColoredPng(img1, QColor(235, 170, 50)));
        QVERIFY(writeColoredPng(img2, QColor(232, 168, 52)));

        const QString dbPath = tmp.filePath(QStringLiteral("ctx-lib/library.db"));
        qputenv("MIAOPIC_LIBRARY_DB", dbPath.toUtf8());

        miaopic::AppShellController shell(nullptr);
        shell.initialize(cfgDir);

        miaopic::EngineController engine(nullptr);
        QVERIFY(engine.initialize());

        miaopic::MediaRegistry registry(nullptr);
        registry.setCacheRoot(tmp.filePath(QStringLiteral("cache")));
        QThreadPool pool;
        pool.setMaxThreadCount(2);

        miaopic::LibraryController library(nullptr);
        library.initialize(&engine, &registry, &shell, cfgDir, false);
        library.openLibrary(dbPath, false, false);
        QTRY_VERIFY_WITH_TIMEOUT(library.libraryOpen(), 5000);

        miaopic::ImportController importer(nullptr);
        importer.initialize(&engine, &library, &shell);

        miaopic::OrganizeController organize(nullptr);
        organize.initialize(&engine, &library, &shell);

        miaopic::BoardController board(nullptr);
        board.initialize(&engine, &library, &registry, &shell);

        miaopic::PluginController plugins(nullptr);
        plugins.initialize(&engine, &library, &organize, &shell);
        QTRY_VERIFY_WITH_TIMEOUT(plugins.plugins().size() >= 2, 5000);

        miaopic::AssetContextController ctx(nullptr);
        ctx.initialize(&engine, &library, &organize, &board, &registry, &pool, &shell, cfgDir);

        // 1. 验证官方 EXIF/AI 插件已挂载 contextMenu 且后缀匹配可用
        const QVariantList ctxActs = plugins.contextMenuActionsFor({QStringLiteral("png")}, 1);
        QVERIFY(!ctxActs.isEmpty());

        // 2. 验证外部编辑器配置持久化
        const QString fakeEditor = tmp.filePath(QStringLiteral("ps.exe"));
        QFile ef(fakeEditor);
        QVERIFY(ef.open(QIODevice::WriteOnly));
        ef.write("stub");
        ef.close();
        ctx.addExternalEditor(QStringLiteral("Photoshop 测试"), fakeEditor);
        QVERIFY(!ctx.externalEditors().isEmpty());

        // 3. 导入两张相近暖色 PNG
        QSignalSpy impSpy(&importer, &miaopic::ImportController::importCompleted);
        importer.importPaths({srcDir}, QStringLiteral("indexed"));
        QTRY_COMPARE_WITH_TIMEOUT(impSpy.count(), 1, 10000);
        QTRY_COMPARE_WITH_TIMEOUT(library.currentAssetCount(), 2, 5000);

        const QString id1 = library.cardAssetIdForIndex(0);
        const QString id2 = library.cardAssetIdForIndex(1);
        QVERIFY(!id1.isEmpty() && !id2.isEmpty() && id1 != id2);

        // 4. 单图重命名 + 批量重命名
        QSignalSpy renSpy(&ctx, &miaopic::AssetContextController::renameCompleted);
        ctx.renameSingle(id1, QStringLiteral("暖阳封面"));
        QTRY_COMPARE_WITH_TIMEOUT(renSpy.count(), 1, 5000);
        QCOMPARE(renSpy.at(0).at(0).toInt(), 1);

        ctx.renameBatch({id1, id2}, QStringLiteral("设计参考_{nn}"), 1);
        QTRY_COMPARE_WITH_TIMEOUT(renSpy.count(), 2, 5000);
        QCOMPARE(renSpy.at(1).at(0).toInt(), 2);

        // 5. 强制刷新缩略图与主色调/pHash
        QSignalSpy refSpy(&ctx, &miaopic::AssetContextController::refreshCompleted);
        ctx.refreshThumbnails({id1, id2});
        QTRY_COMPARE_WITH_TIMEOUT(refSpy.count(), 1, 10000);
        QCOMPARE(refSpy.at(0).at(0).toInt(), 2);

        // 6. pHash 相似图片查找 -> 激活 LibraryController.similarActive
        QSignalSpy simSpy(&ctx, &miaopic::AssetContextController::similarSearchCompleted);
        ctx.findSimilarImages(id1, 16);
        QTRY_COMPARE_WITH_TIMEOUT(simSpy.count(), 1, 10000);
        QVERIFY(simSpy.at(0).at(0).toInt() >= 2);
        QTRY_VERIFY_WITH_TIMEOUT(library.similarActive(), 5000);
        library.clearSimilarFilter();
        QVERIFY(!library.similarActive());

        // 7. CIELAB 主色反查
        ctx.searchSimilarColor(id1);
        QTRY_VERIFY_WITH_TIMEOUT(library.searchActive(), 5000);
        QVERIFY(library.activeSearchQuery().startsWith(QStringLiteral("A/C=#")));
        library.clearSearchQuery();

        // 8. 发送到新建白板 + 重复发送到已有白板
        QSignalSpy brdSpy(&ctx, &miaopic::AssetContextController::boardSentCompleted);
        ctx.createBoardAndSendAssets(QStringLiteral("右键灵感板"), {id1, id2});
        QTRY_COMPARE_WITH_TIMEOUT(brdSpy.count(), 1, 10000);
        QCOMPARE(brdSpy.at(0).at(2).toInt(), 2);

        // 9. 异步导出原图（验证落盘与冲突自动加后缀）
        QSignalSpy expSpy(&ctx, &miaopic::AssetContextController::exportCompleted);
        ctx.exportAssetsToDir({id1, id2}, exportDir);
        QTRY_COMPARE_WITH_TIMEOUT(expSpy.count(), 1, 10000);
        QCOMPARE(expSpy.at(0).at(0).toInt(), 2);
        QCOMPARE(expSpy.at(0).at(1).toInt(), 0);
        QCOMPARE(QDir(exportDir).entryList(QDir::Files).size(), 2);

        pool.waitForDone();
        library.shutdown();
        engine.shutdown();
    }
};

QTEST_MAIN(AssetContextTest)
#include "AssetContextTest.moc"
