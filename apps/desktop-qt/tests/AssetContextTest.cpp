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

        // 构造临时第三方右键菜单插件，验证动态挂载与扩展名过滤（不再依赖已退役的官方 EXIF/AI 插件）
        const QString userPluginsDir = tmp.filePath(QStringLiteral("user-plugins"));
        const QString demoDir = QDir(userPluginsDir).filePath(QStringLiteral("demo.ctx-menu"));
        QVERIFY(QDir().mkpath(demoDir));
        {
            QFile mf(QDir(demoDir).filePath(QStringLiteral("manifest.json")));
            QVERIFY(mf.open(QIODevice::WriteOnly | QIODevice::Truncate));
            mf.write(R"({
                "id": "demo.ctx-menu",
                "name": "右键菜单测试插件",
                "version": "1.0.0",
                "apiVersion": "1.0",
                "minAppVersion": ">=1.0.0",
                "runtime": "python",
                "main": "plugin.py",
                "permissions": ["library:read"],
                "activationEvents": ["onAction:demo-ctx"],
                "contributes": {
                    "actions": [{
                        "id": "demo-ctx",
                        "title": "测试右键动作",
                        "placements": ["contextMenu"],
                        "selection": "any",
                        "whenExtensions": ["png"]
                    }]
                }
            })");
            mf.close();
            QFile py(QDir(demoDir).filePath(QStringLiteral("plugin.py")));
            QVERIFY(py.open(QIODevice::WriteOnly | QIODevice::Truncate));
            py.write("pass\n");
            py.close();
        }

        miaopic::PluginController plugins(nullptr);
        plugins.initialize(&engine, &library, &organize, &shell, cfgDir);
        plugins.setSearchDirs({}, {userPluginsDir}, {});
        plugins.refreshPlugins();
        QTRY_COMPARE_WITH_TIMEOUT(plugins.plugins().size(), 1, 5000);

        miaopic::AssetContextController ctx(nullptr);
        ctx.initialize(&engine, &library, &organize, &board, &registry, &pool, &shell, cfgDir);

        // 1. 验证第三方插件已挂载 contextMenu 且后缀匹配可用
        const QVariantList ctxActs = plugins.contextMenuActionsFor({QStringLiteral("png")}, 1);
        QVERIFY(!ctxActs.isEmpty());
        QVERIFY(plugins.contextMenuActionsFor({QStringLiteral("jpg")}, 1).isEmpty());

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

        // 9. 异步导出原图（验证落盘与 Dock 上方成功提示）
        QSignalSpy expSpy(&ctx, &miaopic::AssetContextController::exportCompleted);
        const int seqBeforeMulti = shell.dockNoticeSeq();
        ctx.exportAssetsToDir({id1, id2}, exportDir);
        QTRY_COMPARE_WITH_TIMEOUT(expSpy.count(), 1, 10000);
        QCOMPARE(expSpy.at(0).at(0).toInt(), 2);
        QCOMPARE(expSpy.at(0).at(1).toInt(), 0);
        QCOMPARE(QDir(exportDir).entryList(QDir::Files).size(), 2);
        QVERIFY(shell.dockNoticeSeq() > seqBeforeMulti);
        QVERIFY(shell.dockNoticeText().startsWith(QStringLiteral("已成功导出 ")));
        QVERIFY(shell.dockNoticeText().contains(QStringLiteral("等 2 张图片")));

        pool.waitForDone();
        library.shutdown();
        engine.shutdown();
    }

    void managedExportPreservesOriginalNameAndShowsDockNotice() {
        QTemporaryDir tmp;
        QVERIFY(tmp.isValid());

        const QString cfgDir = tmp.filePath(QStringLiteral("cfg_m"));
        const QString srcDir = tmp.filePath(QStringLiteral("src_m"));
        const QString exportDir = tmp.filePath(QStringLiteral("exported_m"));
        QVERIFY(QDir().mkpath(srcDir));

        const QString origName = QStringLiteral("角色原画_测试.png");
        const QString srcImg = QDir(srcDir).filePath(origName);
        QVERIFY(writeColoredPng(srcImg, QColor(90, 160, 235)));

        const QString dbPath = tmp.filePath(QStringLiteral("managed-lib/library.db"));
        qputenv("MIAOPIC_LIBRARY_DB", dbPath.toUtf8());

        miaopic::AppShellController shell(nullptr);
        shell.initialize(cfgDir);

        miaopic::EngineController engine(nullptr);
        QVERIFY(engine.initialize());

        miaopic::MediaRegistry registry(nullptr);
        registry.setCacheRoot(tmp.filePath(QStringLiteral("cache_m")));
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

        miaopic::AssetContextController ctx(nullptr);
        ctx.initialize(&engine, &library, &organize, &board, &registry, &pool, &shell, cfgDir);

        // 托管模式导入：磁盘内文件名为软件生成的哈希，但库内保留原名 fileName
        QSignalSpy impSpy(&importer, &miaopic::ImportController::importCompleted);
        importer.importPaths({srcImg}, QStringLiteral("managed"));
        QTRY_COMPARE_WITH_TIMEOUT(impSpy.count(), 1, 10000);
        QTRY_COMPARE_WITH_TIMEOUT(library.currentAssetCount(), 1, 5000);

        const QString assetId = library.cardAssetIdForIndex(0);
        QVERIFY(!assetId.isEmpty());
        const QVariantMap meta = library.assetById(assetId);
        QCOMPARE(meta.value(QStringLiteral("fileName")).toString(), origName);
        const QString diskName = QFileInfo(meta.value(QStringLiteral("absPath")).toString()).fileName();
        QVERIFY2(diskName != origName,
                 qPrintable(QStringLiteral("托管磁盘文件名应为哈希而非原名: %1").arg(diskName)));

        // 第一次导出：应还原原名而非磁盘哈希名，并触发 Dock 上方提示
        QSignalSpy expSpy(&ctx, &miaopic::AssetContextController::exportCompleted);
        QSignalSpy dockSpy(&shell, &miaopic::AppShellController::dockNoticeChanged);
        ctx.exportAssetsToDir({assetId}, exportDir);
        QTRY_COMPARE_WITH_TIMEOUT(expSpy.count(), 1, 10000);
        QCOMPARE(expSpy.at(0).at(0).toInt(), 1);
        QCOMPARE(expSpy.at(0).at(1).toInt(), 0);
        QVERIFY(QFileInfo::exists(QDir(exportDir).filePath(origName)));
        QVERIFY(!QFileInfo::exists(QDir(exportDir).filePath(diskName)));
        QCOMPARE(dockSpy.count(), 1);
        QCOMPARE(shell.dockNoticeText(), QStringLiteral("已成功导出 ") + origName);

        // 第二次导出到同一目录：自动加序号后缀避免覆盖，提示同步展示实际落盘名
        ctx.exportAssetsToDir({assetId}, exportDir);
        QTRY_COMPARE_WITH_TIMEOUT(expSpy.count(), 2, 10000);
        const QString dupName = QStringLiteral("角色原画_测试 (1).png");
        QVERIFY(QFileInfo::exists(QDir(exportDir).filePath(dupName)));
        QCOMPARE(dockSpy.count(), 2);
        QCOMPARE(shell.dockNoticeText(), QStringLiteral("已成功导出 ") + dupName);

        pool.waitForDone();
        library.shutdown();
        engine.shutdown();
    }

    void builtinFormatConvertSameDirSaveAsAndOverwriteConfirm() {
        QTemporaryDir tmp;
        QVERIFY(tmp.isValid());

        const QString dbPath = QDir(tmp.path()).filePath(QStringLiteral("lib/library.db"));
        const QString cfgDir = QDir(tmp.path()).filePath(QStringLiteral("cfg"));
        const QString srcDir = QDir(tmp.path()).filePath(QStringLiteral("src"));
        const QString saveAsDir = QDir(tmp.path()).filePath(QStringLiteral("save-as"));
        QDir().mkpath(srcDir);

        QString fixturePng;
        QDir probe(QCoreApplication::applicationDirPath());
        for (int i = 0; i < 7; ++i) {
            const QString cand = probe.filePath(QStringLiteral("test-fixtures/test.png"));
            if (QFile::exists(cand)) {
                fixturePng = cand;
                break;
            }
            if (!probe.cdUp()) break;
        }
        QVERIFY(!fixturePng.isEmpty());

        const QString img1 = QDir(srcDir).filePath(QStringLiteral("hero.png"));
        QVERIFY(QFile::copy(fixturePng, img1));

        qputenv("MIAOPIC_LIBRARY_DB", dbPath.toUtf8());

        miaopic::AppShellController shell(nullptr);
        shell.initialize(cfgDir);
        miaopic::EngineController engine(nullptr);
        QVERIFY(engine.initialize());
        miaopic::MediaRegistry registry(nullptr);
        registry.setCacheRoot(QDir(tmp.path()).filePath(QStringLiteral("cache")));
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
        miaopic::AssetContextController ctx(nullptr);
        ctx.initialize(&engine, &library, &organize, &board, &registry, &pool, &shell, cfgDir);

        QSignalSpy impSpy(&importer, &miaopic::ImportController::importCompleted);
        importer.importPaths({img1}, QStringLiteral("indexed"));
        QTRY_COMPARE_WITH_TIMEOUT(impSpy.count(), 1, 10000);
        QTRY_COMPARE_WITH_TIMEOUT(library.currentAssetCount(), 1, 5000);
        const QString assetId = library.cardAssetIdForIndex(0);
        QVERIFY(!assetId.isEmpty());

        // 校验另存为建议路径 helper 返回正确的原图目录与新后缀
        const QUrl suggested = ctx.suggestedSaveFileUrl(assetId, QStringLiteral("jpg"));
        QVERIFY(suggested.isLocalFile());
        QVERIFY(suggested.toLocalFile().endsWith(QStringLiteral("hero.jpg")));

        QSignalSpy cvtSpy(&ctx, &miaopic::AssetContextController::formatConvertCompleted);

        // 1) 保存到原图目录：PNG -> WebP (quality=82)
        ctx.convertAssetsFormat(
            {assetId}, QVariantMap{
                           {QStringLiteral("format"), QStringLiteral("webp")},
                           {QStringLiteral("quality"), 82},
                           {QStringLiteral("hdrToSdr"), true},
                           {QStringLiteral("saveMode"), QStringLiteral("same_dir")},
                       });
        QTRY_COMPARE_WITH_TIMEOUT(cvtSpy.count(), 1, 10000);
        QCOMPARE(cvtSpy.at(0).at(0).toInt(), 1);
        QCOMPARE(cvtSpy.at(0).at(1).toInt(), 0);
        QVERIFY(QFileInfo::exists(QDir(srcDir).filePath(QStringLiteral("hero.webp"))));

        // 2) 另存为到指定文件路径（模拟 Windows FileDialog.SaveFile 返回的 file:/// URL）
        const QString customFile = QDir(saveAsDir).filePath(QStringLiteral("custom_out.jpg"));
        ctx.convertAssetsFormat(
            {assetId}, QVariantMap{
                           {QStringLiteral("format"), QStringLiteral("jpg")},
                           {QStringLiteral("quality"), 88},
                           {QStringLiteral("saveMode"), QStringLiteral("save_as")},
                           {QStringLiteral("outputPath"), QUrl::fromLocalFile(customFile).toString()},
                       });
        QTRY_COMPARE_WITH_TIMEOUT(cvtSpy.count(), 2, 10000);
        QCOMPARE(cvtSpy.at(1).at(0).toInt(), 1);
        QVERIFY(QFileInfo::exists(customFile));

        // 3) 另存为未提供路径：必须拒绝而非静默写入错误位置
        ctx.convertAssetsFormat(
            {assetId}, QVariantMap{
                           {QStringLiteral("format"), QStringLiteral("jpg")},
                           {QStringLiteral("saveMode"), QStringLiteral("save_as")},
                           {QStringLiteral("outputPath"), QString()},
                       });
        QTRY_COMPARE_WITH_TIMEOUT(cvtSpy.count(), 3, 10000);
        QCOMPARE(cvtSpy.at(2).at(0).toInt(), 0);

        // 4) 覆盖原图但未二次确认：必须拒绝且原 PNG 完好
        ctx.convertAssetsFormat(
            {assetId}, QVariantMap{
                           {QStringLiteral("format"), QStringLiteral("jpg")},
                           {QStringLiteral("quality"), 90},
                           {QStringLiteral("saveMode"), QStringLiteral("overwrite")},
                           {QStringLiteral("overwriteConfirmed"), false},
                       });
        QTRY_COMPARE_WITH_TIMEOUT(cvtSpy.count(), 4, 10000);
        QCOMPARE(cvtSpy.at(3).at(0).toInt(), 0);
        QVERIFY(QFileInfo::exists(img1));

        // 5) 二次确认后覆盖原图：PNG -> JPG，原 PNG 删除并同步更新库内后缀
        ctx.convertAssetsFormat(
            {assetId}, QVariantMap{
                           {QStringLiteral("format"), QStringLiteral("jpg")},
                           {QStringLiteral("quality"), 90},
                           {QStringLiteral("saveMode"), QStringLiteral("overwrite")},
                           {QStringLiteral("overwriteConfirmed"), true},
                       });
        QTRY_COMPARE_WITH_TIMEOUT(cvtSpy.count(), 5, 10000);
        QCOMPARE(cvtSpy.at(4).at(0).toInt(), 1);
        QVERIFY(QFileInfo::exists(QDir(srcDir).filePath(QStringLiteral("hero.jpg"))));
        QVERIFY(!QFileInfo::exists(img1));
        QTRY_COMPARE_WITH_TIMEOUT(
            library.assetById(assetId).value(QStringLiteral("ext")).toString().toLower(),
            QStringLiteral("jpg"), 5000);

        pool.waitForDone();
        library.shutdown();
        engine.shutdown();
    }

    void builtinFormatConvertManagedPreservesOriginalAndCustomNames() {
        QTemporaryDir temp;
        QVERIFY(temp.isValid());
        const QString dbPath = temp.filePath(QStringLiteral("lib/library.db"));
        const QString cfgDir = temp.filePath(QStringLiteral("cfg"));
        const QString srcDir = temp.filePath(QStringLiteral("src"));
        const QString saveAsDir = temp.filePath(QStringLiteral("save_as"));
        QVERIFY(QDir().mkpath(srcDir));
        QVERIFY(QDir().mkpath(saveAsDir));

        QString fixturePng;
        QDir probe(QCoreApplication::applicationDirPath());
        for (int i = 0; i < 7; ++i) {
            const QString cand = probe.filePath(QStringLiteral("test-fixtures/test.png"));
            if (QFile::exists(cand)) {
                fixturePng = cand;
                break;
            }
            if (!probe.cdUp()) break;
        }
        QVERIFY(!fixturePng.isEmpty());

        const QString origName = QStringLiteral("角色原画_测试.png");
        const QString imgPath = QDir(srcDir).filePath(origName);
        QVERIFY(QFile::copy(fixturePng, imgPath));

        qputenv("MIAOPIC_LIBRARY_DB", dbPath.toUtf8());

        miaopic::AppShellController shell(nullptr);
        shell.initialize(cfgDir);
        miaopic::EngineController engine(nullptr);
        QVERIFY(engine.initialize());

        miaopic::MediaRegistry registry(nullptr);
        registry.setCacheRoot(temp.filePath(QStringLiteral("cache")));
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
        miaopic::AssetContextController ctx(nullptr);
        ctx.initialize(&engine, &library, &organize, &board, &registry, &pool, &shell, cfgDir);

        // 托管模式导入：磁盘文件为内容哈希，DB fileName 保留「角色原画_测试.png」
        QSignalSpy impSpy(&importer, &miaopic::ImportController::importCompleted);
        importer.importPaths({imgPath}, QStringLiteral("managed"));
        QTRY_COMPARE_WITH_TIMEOUT(impSpy.count(), 1, 10000);
        QTRY_COMPARE_WITH_TIMEOUT(library.currentAssetCount(), 1, 5000);
        const QString assetId = library.cardAssetIdForIndex(0);
        const QVariantMap assetInfo = library.assetById(assetId);
        const QString managedAbs = assetInfo.value(QStringLiteral("absPath")).toString();
        const QString managedDir = QFileInfo(managedAbs).absolutePath();
        QVERIFY(!managedAbs.isEmpty());
        QCOMPARE(assetInfo.value(QStringLiteral("fileName")).toString(), origName);

        // 1) 另存为建议路径必须使用原名「角色原画_测试.jpg」，绝非磁盘哈希
        const QUrl suggested = ctx.suggestedSaveFileUrl(assetId, QStringLiteral("jpg"));
        QVERIFY(suggested.isLocalFile());
        QVERIFY(suggested.toLocalFile().endsWith(QStringLiteral("角色原画_测试.jpg")));

        QSignalSpy cvtSpy(&ctx, &miaopic::AssetContextController::formatConvertCompleted);

        // 2) 保存到原图目录：应输出「角色原画_测试.webp」，而非 <hash>.webp
        ctx.convertAssetsFormat(
            {assetId}, QVariantMap{
                           {QStringLiteral("format"), QStringLiteral("webp")},
                           {QStringLiteral("quality"), 86},
                           {QStringLiteral("saveMode"), QStringLiteral("same_dir")},
                       });
        QTRY_COMPARE_WITH_TIMEOUT(cvtSpy.count(), 1, 10000);
        QCOMPARE(cvtSpy.at(0).at(0).toInt(), 1);
        QVERIFY(QFileInfo::exists(QDir(managedDir).filePath(QStringLiteral("角色原画_测试.webp"))));

        // 3) 另存为到目录：保留原名「角色原画_测试.jpg」
        ctx.convertAssetsFormat(
            {assetId}, QVariantMap{
                           {QStringLiteral("format"), QStringLiteral("jpg")},
                           {QStringLiteral("quality"), 88},
                           {QStringLiteral("saveMode"), QStringLiteral("save_as")},
                           {QStringLiteral("outputPath"), saveAsDir},
                       });
        QTRY_COMPARE_WITH_TIMEOUT(cvtSpy.count(), 2, 10000);
        QCOMPARE(cvtSpy.at(1).at(0).toInt(), 1);
        QVERIFY(QFileInfo::exists(QDir(saveAsDir).filePath(QStringLiteral("角色原画_测试.jpg"))));

        // 4) 另存为用户自定义文件名（不含扩展名且含点号版本号）
        const QString customNoExt = QDir(saveAsDir).filePath(QStringLiteral("我的自定义封面 v1.2"));
        ctx.convertAssetsFormat(
            {assetId}, QVariantMap{
                           {QStringLiteral("format"), QStringLiteral("jpg")},
                           {QStringLiteral("quality"), 90},
                           {QStringLiteral("saveMode"), QStringLiteral("save_as")},
                           {QStringLiteral("outputPath"), customNoExt},
                       });
        QTRY_COMPARE_WITH_TIMEOUT(cvtSpy.count(), 3, 10000);
        QCOMPARE(cvtSpy.at(2).at(0).toInt(), 1);
        QVERIFY(QFileInfo::exists(QDir(saveAsDir).filePath(QStringLiteral("我的自定义封面 v1.2.jpg"))));

        // 5) 覆盖原图后：DB fileName 必须保留「角色原画_测试.jpg」，绝不退化为内容哈希
        ctx.convertAssetsFormat(
            {assetId}, QVariantMap{
                           {QStringLiteral("format"), QStringLiteral("jpg")},
                           {QStringLiteral("quality"), 90},
                           {QStringLiteral("saveMode"), QStringLiteral("overwrite")},
                           {QStringLiteral("overwriteConfirmed"), true},
                       });
        QTRY_COMPARE_WITH_TIMEOUT(cvtSpy.count(), 4, 10000);
        QCOMPARE(cvtSpy.at(3).at(0).toInt(), 1);
        QTRY_COMPARE_WITH_TIMEOUT(
            library.assetById(assetId).value(QStringLiteral("fileName")).toString(),
            QStringLiteral("角色原画_测试.jpg"), 5000);
        QCOMPARE(library.assetById(assetId).value(QStringLiteral("ext")).toString().toLower(),
                 QStringLiteral("jpg"));

        pool.waitForDone();
        library.shutdown();
        engine.shutdown();
    }

    void pinterestSearchCreatesSessionAndEmitsLoopbackUrl() {
        struct SkipBrowserEnvGuard {
            SkipBrowserEnvGuard() { qputenv("MIAOPIC_TEST_SKIP_BROWSER_OPEN", "1"); }
            ~SkipBrowserEnvGuard() { qunsetenv("MIAOPIC_TEST_SKIP_BROWSER_OPEN"); }
        } envGuard;

        QTemporaryDir tmp;
        QVERIFY(tmp.isValid());

        const QString cfgDir = tmp.filePath(QStringLiteral("cfg_pin"));
        const QString srcDir = tmp.filePath(QStringLiteral("src_pin"));
        QVERIFY(QDir().mkpath(srcDir));
        const QString imgPath = QDir(srcDir).filePath(QStringLiteral("pin_query_sample.png"));
        QVERIFY(writeColoredPng(imgPath, QColor(42, 118, 210)));

        const QString dbPath = tmp.filePath(QStringLiteral("pin_lib/library.db"));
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
        miaopic::AssetContextController ctx(nullptr);
        ctx.initialize(&engine, &library, &organize, &board, &registry, &pool, &shell, cfgDir);

        QSignalSpy impSpy(&importer, &miaopic::ImportController::importCompleted);
        importer.importPaths({imgPath}, QStringLiteral("managed"));
        QTRY_COMPARE_WITH_TIMEOUT(impSpy.count(), 1, 10000);
        QTRY_COMPARE_WITH_TIMEOUT(library.currentAssetCount(), 1, 5000);
        const QString assetId = library.cardAssetIdForIndex(0);
        QVERIFY(!assetId.isEmpty());

        QSignalSpy pinSpy(&ctx, &miaopic::AssetContextController::pinterestSearchOpened);
        ctx.searchOnPinterest(assetId);
        QTRY_COMPARE_WITH_TIMEOUT(pinSpy.count(), 1, 10000);
        QCOMPARE(pinSpy.at(0).at(0).toString(), assetId);
        const QString openedUrl = pinSpy.at(0).at(1).toString();
        QVERIFY2(openedUrl.startsWith(QStringLiteral("http://127.0.0.1:")),
                 qPrintable(openedUrl));
        QVERIFY2(openedUrl.contains(QStringLiteral("/pinterest-search/ps_")),
                 qPrintable(openedUrl));

        // 不存在/离线素材不发起有效会话
        ctx.searchOnPinterest(QStringLiteral("missing_asset_id"));
        QTest::qWait(150);
        QCOMPARE(pinSpy.count(), 1);

        pool.waitForDone();
        library.shutdown();
        engine.shutdown();
    }

    void batchMoveTrashedAssetsResolvesViaOnlyTrashedSnapshot() {
        QTemporaryDir tmp;
        QVERIFY(tmp.isValid());

        const QString cfgDir = tmp.filePath(QStringLiteral("cfg_trash"));
        const QString srcDir = tmp.filePath(QStringLiteral("src_trash"));
        QVERIFY(QDir().mkpath(srcDir));
        const QString img1 = QDir(srcDir).filePath(QStringLiteral("trash_a.png"));
        const QString img2 = QDir(srcDir).filePath(QStringLiteral("trash_b.png"));
        QVERIFY(writeColoredPng(img1, QColor(200, 70, 60)));
        QVERIFY(writeColoredPng(img2, QColor(60, 170, 110)));

        const QString dbPath = tmp.filePath(QStringLiteral("trash_lib/library.db"));
        qputenv("MIAOPIC_LIBRARY_DB", dbPath.toUtf8());

        miaopic::AppShellController shell(nullptr);
        shell.initialize(cfgDir);
        miaopic::EngineController engine(nullptr);
        QVERIFY(engine.initialize());
        miaopic::MediaRegistry registry(nullptr);
        registry.setCacheRoot(tmp.filePath(QStringLiteral("cache_trash")));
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
        miaopic::AssetContextController ctx(nullptr);
        ctx.initialize(&engine, &library, &organize, &board, &registry, &pool, &shell, cfgDir);

        QSignalSpy impSpy(&importer, &miaopic::ImportController::importCompleted);
        importer.importPaths({img1, img2}, QStringLiteral("managed"));
        QTRY_COMPARE_WITH_TIMEOUT(impSpy.count(), 1, 10000);
        QTRY_COMPARE_WITH_TIMEOUT(library.currentAssetCount(), 2, 5000);

        const QString id0 = library.cardAssetIdForIndex(0);
        const QString id1 = library.cardAssetIdForIndex(1);
        const QString abs0 = library.assetById(id0).value(QStringLiteral("absPath")).toString();
        const QString abs1 = library.assetById(id1).value(QStringLiteral("absPath")).toString();
        QVERIFY(!abs0.isEmpty() && !abs1.isEmpty());

        // [P3-03] 移入软件回收站并停留在 all 视图（使前端内存快照不含该两项），验证二次 onlyTrashed 批量快照解析并彻底清除索引
        QSignalSpy rmSpy(&organize, &miaopic::OrganizeController::assetsRemoved);
        organize.removeAssets({id0, id1}, QStringLiteral("trash"));
        QTRY_COMPARE_WITH_TIMEOUT(rmSpy.count(), 1, 5000);
        QTRY_COMPARE_WITH_TIMEOUT(library.currentAssetCount(), 0, 5000);
        QTRY_COMPARE_WITH_TIMEOUT(library.countTrashed(), 2, 5000);
        QVERIFY(library.assetById(id0).isEmpty());

        // 先移除临时测试文件避免向宿主真实 Windows 回收站写入测试垃圾，同时要求 trashSnapReq 成功解析出在线 absPath
        QVERIFY(QFile::remove(abs0));
        QVERIFY(QFile::remove(abs1));

        QSignalSpy permSpy(&organize, &miaopic::OrganizeController::assetsPermanentlyRemoved);
        ctx.moveAssetsToSystemTrash({id0, id1});
        QTRY_COMPARE_WITH_TIMEOUT(permSpy.count(), 1, 10000);
        QCOMPARE(permSpy.at(0).at(0).toStringList().size(), 2);
        QTRY_COMPARE_WITH_TIMEOUT(library.countTrashed(), 0, 5000);

        pool.waitForDone();
        library.shutdown();
        engine.shutdown();
    }
};

QTEST_MAIN(AssetContextTest)
#include "AssetContextTest.moc"
