#include <QDir>
#include <QFile>
#include <QFont>
#include <QGuiApplication>
#include <QImage>
#include <QRawFont>
#include <QSignalSpy>
#include <QTemporaryDir>
#include <QtTest/QtTest>

#include <cmath>

#include "controllers/AppShellController.h"
#include "controllers/BoardController.h"
#include "controllers/EngineController.h"
#include "controllers/ImportController.h"
#include "controllers/LibraryController.h"
#include "controllers/OrganizeController.h"
#include "platform/FontLoader.h"
#include "providers/MediaRegistry.h"

namespace {

bool writePng(const QString& path, int w, int h, const QColor& c) {
    QImage img(w, h, QImage::Format_RGBA8888);
    img.fill(c);
    return img.save(path, "PNG");
}

QVariantMap findNode(const QVariantList& nodes, const QString& id) {
    for (const QVariant& v : nodes) {
        const QVariantMap m = v.toMap();
        if (m.value(QStringLiteral("id")).toString() == id) {
            return m;
        }
    }
    return {};
}

}  // namespace

class BoardTest final : public QObject {
    Q_OBJECT

private slots:
    void bundledFontWeightGlyphConsistency();
    void boardCrudAlignNormalizeUndoExportBSearchAndReverseRefDegrade();
    void granularModelUpdatesAndFractionalTopZOrder();
    void contextMenuActionsTransformsGroupingAndCollageExport();
    void dropImageNodesAndImportedAssetsIntoFrames();
    void imageDockBarStateRotatedBoundsAndBatchReset();
    void permanentDeleteScrubsOpenBoardFailedSwitchPreservesSessionAndDeletedReloadCloses();
};

void BoardTest::bundledFontWeightGlyphConsistency() {
    auto* guiApp = qobject_cast<QGuiApplication*>(QCoreApplication::instance());
    QVERIFY(guiApp != nullptr);
    const miaopic::FontLoadSummary fonts = miaopic::FontLoader::installApplicationFonts(*guiApp);
    QVERIFY2(fonts.usingBundledPrimary, "Bundled Sarasa UI SC must load");
    QCOMPARE(fonts.uiFamily, QStringLiteral("Sarasa UI SC"));

    const QString sample = QStringLiteral("极细纤细细体常规中等半粗粗体特粗黑体0123456789");
    for (const QFont::Weight w : {QFont::ExtraLight, QFont::Light, QFont::Normal, QFont::DemiBold, QFont::Bold}) {
        QFont f;
        f.setFamily(fonts.uiFamily);
        f.setPixelSize(12);
        f.setWeight(w);
        f.setHintingPreference(QFont::PreferDefaultHinting);
        const QRawFont raw = QRawFont::fromFont(f);
        QVERIFY(raw.isValid());
        QCOMPARE(raw.familyName(), QStringLiteral("Sarasa UI SC"));
        const QList<quint32> gids = raw.glyphIndexesForString(sample);
        QCOMPARE(gids.size(), sample.size());
        for (const quint32 gid : gids) {
            QVERIFY(gid != 0);
        }
    }
}

void BoardTest::boardCrudAlignNormalizeUndoExportBSearchAndReverseRefDegrade() {
    QTemporaryDir tmp;
    QVERIFY(tmp.isValid());
    const QString dbPath = tmp.filePath(QStringLiteral("board-lib/library.db"));
    const QString imgDir = tmp.filePath(QStringLiteral("imgs"));
    QDir().mkpath(imgDir);

    QVERIFY(writePng(imgDir + QStringLiteral("/wide.png"), 200, 100, QColor(40, 130, 210)));
    QVERIFY(writePng(imgDir + QStringLiteral("/tall.png"), 100, 200, QColor(210, 90, 60)));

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
    miaopic::BoardController board(nullptr);
    board.initialize(&engine, &lib, &registry, &shell);

    // 1) 导入 2 张素材
    QSignalSpy impSpy(&imp, &miaopic::ImportController::importCompleted);
    imp.importPaths({imgDir}, QStringLiteral("managed"));
    QTRY_VERIFY_WITH_TIMEOUT(impSpy.count() == 1, 10000);
    QTRY_COMPARE_WITH_TIMEOUT(lib.countAll(), 2, 5000);

    const QString a0 = lib.cardAssetIdForIndex(0);
    const QString a1 = lib.cardAssetIdForIndex(1);
    QVERIFY(!a0.isEmpty() && !a1.isEmpty());

    // 2) 创建并打开白板
    QSignalSpy loadedSpy(&board, &miaopic::BoardController::boardLoaded);
    board.createBoard(QStringLiteral("概念情绪板"), QStringLiteral("dots"), true);
    QTRY_COMPARE_WITH_TIMEOUT(loadedSpy.count(), 1, 5000);
    QVERIFY(board.boardOpen());
    const QString boardId = board.boardId();
    QTRY_COMPARE_WITH_TIMEOUT(lib.boards().size(), 1, 5000);

    // 3) 添加 Frame + 2 张图 + 文字注释（同步 board_text_fts）
    QSignalSpy patchSpy(&board, &miaopic::BoardController::patchCommitted);
    const QString frmId = board.addFrameNode(QStringLiteral("主视觉画板"), 100.0, 60.0, 600.0, 460.0);
    QVERIFY(!frmId.isEmpty());
    board.addImageNodes({a0, a1}, 140.0, 120.0);
    const QString txtId = board.addTextNode(QStringLiteral("暗黑无干扰情绪板设计"), 800.0, 200.0);
    QVERIFY(!txtId.isEmpty());
    QTRY_VERIFY_WITH_TIMEOUT(!board.patchBusy() && patchSpy.count() >= 1, 5000);
    QCOMPARE(board.nodeCount(), 4);

    // 找到两张图片节点 ID
    QString img0Id;
    QString img1Id;
    for (const QVariant& v : board.nodes()) {
        const QVariantMap m = v.toMap();
        if (m.value(QStringLiteral("nodeType")).toString() == QStringLiteral("image")) {
            if (m.value(QStringLiteral("assetId")).toString() == a0) img0Id = m.value(QStringLiteral("id")).toString();
            if (m.value(QStringLiteral("assetId")).toString() == a1) img1Id = m.value(QStringLiteral("id")).toString();
        }
    }
    QVERIFY(!img0Id.isEmpty() && !img1Id.isEmpty());

    // 4) 拖入小画板（局部坐标系换算）+ 跨 Frame 对齐 + PureRef 等宽规格化 + Undo/Redo
    board.reparentNode(img0Id, frmId);
    const QVariantMap img0InFrame = findNode(board.nodes(), img0Id);
    QCOMPARE(img0InFrame.value(QStringLiteral("parentId")).toString(), frmId);
    QVERIFY(std::abs(img0InFrame.value(QStringLiteral("wx")).toDouble() - 140.0) < 1e-4);
    QCOMPARE(img0InFrame.value(QStringLiteral("previewUrl")).toString(),
             QStringLiteral("image://miaopic-preview/asset/") + a0);
    QVERIFY(img0InFrame.value(QStringLiteral("naturalWidth")).toDouble() >= 100.0);

    // 5) 验证 BoardNodesModel 在拖拽移动与八方向调整大小时不触发 modelReset，且文字节点可移动/调大小
    QSignalSpy modelResetSpy(board.nodesModel(), &QAbstractItemModel::modelReset);
    QSignalSpy dataChangedSpy(board.nodesModel(), &QAbstractItemModel::dataChanged);
    board.beginTransform({txtId});
    board.moveNodesInMemory({txtId}, 45.0, -30.0);
    board.setNodeRectInMemory(txtId, 820.0, 150.0, 360.0, 180.0);
    board.finishTransform(false);
    QCOMPARE(modelResetSpy.count(), 0);
    QVERIFY(dataChangedSpy.count() >= 2);
    const QVariantMap movedTxt = findNode(board.nodes(), txtId);
    QVERIFY(std::abs(movedTxt.value(QStringLiteral("wx")).toDouble() - 820.0) < 1e-4);
    QVERIFY(std::abs(movedTxt.value(QStringLiteral("wy")).toDouble() - 150.0) < 1e-4);
    QVERIFY(std::abs(movedTxt.value(QStringLiteral("width")).toDouble() - 360.0) < 1e-4);
    QVERIFY(std::abs(movedTxt.value(QStringLiteral("height")).toDouble() - 180.0) < 1e-4);

    // 5b) 小画板内部框选多张图片：不反向选中小画板自身，仅选中内部图片
    board.reparentNode(img1Id, frmId);
    board.selectNodesInWorldRect(130.0, 110.0, 520.0, 320.0, false, frmId);
    QVERIFY(!board.selectedNodeIds().contains(frmId));
    QVERIFY(board.selectedNodeIds().contains(img0Id));
    QVERIFY(board.selectedNodeIds().contains(img1Id));

    // 从外部画布大范围框选覆盖整个小画板（未传 excludeFrameId）：可正常选中小画板
    board.selectNodesInWorldRect(50.0, 20.0, 720.0, 560.0, false);
    QVERIFY(board.selectedNodeIds().contains(frmId));

    // 5c) 验证强类型活跃文字样式属性、Dock 栏数值输入/字重预设与滑块预览、底框参数及单步 Undo/持久化
    board.selectNode(txtId, false);
    QVERIFY(board.hasSelectedTextNode());
    QCOMPARE(board.selectedTextNodeIds(), QStringList{txtId});
    QCOMPARE(board.activeTextNodeId(), txtId);
    QCOMPARE(board.activeTextFontSize(), 14);
    QCOMPARE(board.activeTextFontWeight(), 400);
    QCOMPARE(board.activeTextBold(), false);
    QCOMPARE(board.activeTextItalic(), false);
    QCOMPARE(board.activeTextUnderline(), false);
    QCOMPARE(board.activeTextBgOpacityPercent(), 100);
    QCOMPARE(board.activeTextBgRadius(), 8);
    const QRectF txtWorld = board.selectedTextWorldRect();
    QVERIFY(std::abs(txtWorld.x() - 820.0) < 1e-4);
    QVERIFY(std::abs(txtWorld.y() - 150.0) < 1e-4);
    QVERIFY(std::abs(txtWorld.width() - 360.0) < 1e-4);
    QVERIFY(std::abs(txtWorld.height() - 180.0) < 1e-4);

    // 直接输入字号 + 切换 B/I/U + 选择预设字重
    board.setSelectedTextFontSize(28);
    QCOMPARE(board.activeTextFontSize(), 28);
    board.toggleSelectedTextBold();
    QCOMPARE(board.activeTextBold(), true);
    QCOMPARE(board.activeTextFontWeight(), 700);
    board.toggleSelectedTextBold();
    QCOMPARE(board.activeTextBold(), false);
    QCOMPARE(board.activeTextFontWeight(), 400);
    board.setSelectedTextFontWeight(600, false);
    QCOMPARE(board.activeTextFontWeight(), 600);
    QCOMPARE(board.activeTextBold(), false);
    board.setSelectedTextBgOpacity(0, false);
    QCOMPARE(board.activeTextBgOpacityPercent(), 0);
    // 透明度为 0 时选定底框色应自动恢复为可见
    board.setSelectedTextBgColor(QStringLiteral("#2a2a32"), false);
    QCOMPARE(board.activeTextBgColor(), QStringLiteral("#2A2A32"));
    QCOMPARE(board.activeTextBgOpacityPercent(), 100);

    // 连续滑块预览合并为单条 Undo，且不触发 modelReset
    const int resetBeforeStyle = modelResetSpy.count();
    board.beginSelectedTextStyleEdit();
    board.setSelectedTextFontWeight(550, true);
    board.setSelectedTextBgOpacity(55, true);
    board.setSelectedTextBgRadius(18, true);
    board.previewTextStyle({txtId}, QVariantMap{
        {QStringLiteral("fontSize"), 32.0},
        {QStringLiteral("bold"), true},
        {QStringLiteral("italic"), true},
        {QStringLiteral("underline"), true},
        {QStringLiteral("fontWeight"), 750},
        {QStringLiteral("textColor"), QStringLiteral("#f5a")},
        {QStringLiteral("bgColor"), QStringLiteral("#1e3a5f")},
        {QStringLiteral("bgOpacity"), 0.42},
        {QStringLiteral("bgRadius"), 24.0},
    });
    board.commitStyleEdit();
    QCOMPARE(modelResetSpy.count(), resetBeforeStyle);

    QCOMPARE(board.activeTextFontSize(), 32);
    QCOMPARE(board.activeTextBold(), true);
    QCOMPARE(board.activeTextItalic(), true);
    QCOMPARE(board.activeTextUnderline(), true);
    QCOMPARE(board.activeTextFontWeight(), 750);
    QCOMPARE(board.activeTextColor(), QStringLiteral("#FF55AA"));
    QCOMPARE(board.activeTextBgColor(), QStringLiteral("#1E3A5F"));
    QCOMPARE(board.activeTextBgOpacityPercent(), 42);
    QCOMPARE(board.activeTextBgRadius(), 24);

    // 单步 Undo 应完整回到预览前状态，Redo 应完整恢复
    board.undo();
    QCOMPARE(board.activeTextFontSize(), 28);
    QCOMPARE(board.activeTextFontWeight(), 600);
    QCOMPARE(board.activeTextBgColor(), QStringLiteral("#2A2A32"));
    board.redo();
    QCOMPARE(board.activeTextFontSize(), 32);
    QCOMPARE(board.activeTextFontWeight(), 750);
    QCOMPARE(board.activeTextBgColor(), QStringLiteral("#1E3A5F"));

    // 重置样式保留文字内容，再撤销恢复自定义样式供后续重载持久化校验
    board.resetSelectedTextStyle();
    QCOMPARE(board.nodeById(txtId).value(QStringLiteral("text")).toString(), QStringLiteral("暗黑无干扰情绪板设计"));
    QCOMPARE(board.activeTextFontSize(), 14);
    QCOMPARE(board.activeTextFontWeight(), 400);
    QCOMPARE(board.activeTextBgColor(), QString());
    QCOMPARE(board.activeTextBgOpacityPercent(), 100);
    QCOMPARE(board.activeTextBgRadius(), 8);
    board.undo();
    QCOMPARE(board.activeTextBgColor(), QStringLiteral("#1E3A5F"));

    // 跨 Frame 对齐：选 img0（在 frmId 内，wx=140）与 txtId（根画布，wx=820）左对齐 → 均落到 wx=140
    board.selectNode(img0Id, false);
    board.selectNode(txtId, true);
    board.alignSelected(QStringLiteral("left"));
    QVERIFY(std::abs(findNode(board.nodes(), txtId).value(QStringLiteral("wx")).toDouble() - 140.0) < 1e-4);

    // PureRef 统一宽度规格化（targetWidth = 300）
    board.selectNode(img0Id, false);
    board.selectNode(img1Id, true);
    board.normalizeSelected(QStringLiteral("same_width"), 300.0);
    QVERIFY(std::abs(findNode(board.nodes(), img0Id).value(QStringLiteral("width")).toDouble() - 300.0) < 1e-4);
    QVERIFY(std::abs(findNode(board.nodes(), img1Id).value(QStringLiteral("width")).toDouble() - 300.0) < 1e-4);

    // Undo 撤销规格化 → Redo 恢复规格化
    QVERIFY(board.canUndo());
    board.undo();
    QVERIFY(std::abs(findNode(board.nodes(), img0Id).value(QStringLiteral("width")).toDouble() - 240.0) < 1e-4);
    QVERIFY(board.canRedo());
    board.redo();
    QVERIFY(std::abs(findNode(board.nodes(), img0Id).value(QStringLiteral("width")).toDouble() - 300.0) < 1e-4);

    // Z-Order 置顶/置底 + 视口缩放落盘（覆盖 flushDirtyPatch 刚发异步请求立刻 flushDirtyPatchSync 的竞态）
    board.bringSelectedToFront();
    board.setViewportInMemory(-80.0, -30.0, 1.5, false);
    board.flushDirtyPatch();
    board.flushDirtyPatchSync();
    QVERIFY(!board.patchBusy());

    // 5) B/ 白板作用域检索命中 board_text_fts 文字注释
    lib.setSearchQuery(QStringLiteral("B/情绪板设计"));
    QTRY_VERIFY_WITH_TIMEOUT(lib.searchActive() && lib.searchTotal() == 2, 5000);
    lib.clearSearchQuery();

    // 6) .mboard ZIP 导出验证
    const QString mboardOut = tmp.filePath(QStringLiteral("export/mood.mboard"));
    QSignalSpy expSpy(&board, &miaopic::BoardController::exportCompleted);
    board.exportMboard(mboardOut, true);
    QTRY_COMPARE_WITH_TIMEOUT(expSpy.count(), 1, 5000);
    QCOMPARE(expSpy.at(0).at(0).toBool(), true);
    QFile zf(mboardOut);
    QVERIFY(zf.open(QIODevice::ReadOnly));
    QCOMPARE(zf.read(4), QByteArray("PK\x03\x04", 4));
    zf.close();

    // 7) 反向引用查询 + 画廊永久删除素材后，重新打开白板验证节点保留且安全降级占位
    QSignalSpy refSpy(&board, &miaopic::BoardController::reverseRefChanged);
    board.checkAssetBoardReferences({a0});
    QTRY_VERIFY_WITH_TIMEOUT(board.reverseRefBoards().size() == 1, 5000);
    QCOMPARE(board.reverseRefBoards().first().toMap().value(QStringLiteral("id")).toString(), boardId);

    org.removeAssets({a0}, QStringLiteral("trash"));
    QTRY_COMPARE_WITH_TIMEOUT(lib.countTrashed(), 1, 5000);
    org.removeAssets({a0}, QStringLiteral("index_only"));
    QTRY_COMPARE_WITH_TIMEOUT(lib.countTrashed(), 0, 5000);

    board.openBoard(boardId);
    QTRY_COMPARE_WITH_TIMEOUT(loadedSpy.count(), 2, 5000);
    const QVariantMap degraded = findNode(board.nodes(), img0Id);
    QVERIFY(!degraded.isEmpty());
    QCOMPARE(degraded.value(QStringLiteral("missingAsset")).toBool(), true);
    QVERIFY(std::abs(board.viewportZoom() - 1.5) < 1e-4);
    const QVariantMap persistedTxt = board.nodeById(txtId);
    QVERIFY(std::abs(persistedTxt.value(QStringLiteral("fontSize")).toDouble() - 32.0) < 1e-4);
    QCOMPARE(persistedTxt.value(QStringLiteral("bold")).toBool(), true);
    QCOMPARE(persistedTxt.value(QStringLiteral("italic")).toBool(), true);
    QCOMPARE(persistedTxt.value(QStringLiteral("underline")).toBool(), true);
    QCOMPARE(persistedTxt.value(QStringLiteral("fontWeight")).toInt(), 750);
    QCOMPARE(persistedTxt.value(QStringLiteral("textColor")).toString(), QStringLiteral("#FF55AA"));
    QCOMPARE(persistedTxt.value(QStringLiteral("bgColor")).toString(), QStringLiteral("#1E3A5F"));
    QVERIFY(std::abs(persistedTxt.value(QStringLiteral("bgOpacity")).toDouble() - 0.42) < 1e-4);
    QVERIFY(std::abs(persistedTxt.value(QStringLiteral("bgRadius")).toDouble() - 24.0) < 1e-4);

    board.closeBoard();
    lib.shutdown();
    engine.shutdown();
}

void BoardTest::granularModelUpdatesAndFractionalTopZOrder() {
    QTemporaryDir tmp;
    QVERIFY(tmp.isValid());
    const QString dbPath = tmp.filePath(QStringLiteral("p4-board/library.db"));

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

    miaopic::BoardController board(nullptr);
    board.initialize(&engine, &lib, &registry, &shell);

    QSignalSpy createdSpy(&board, &miaopic::BoardController::boardCreated);
    QSignalSpy loadedSpy(&board, &miaopic::BoardController::boardLoaded);
    board.createBoard(QStringLiteral("细粒度测试板"), QStringLiteral("dots"), true);
    QTRY_COMPARE_WITH_TIMEOUT(createdSpy.count(), 1, 5000);
    QTRY_COMPARE_WITH_TIMEOUT(loadedSpy.count(), 1, 5000);

    // 连续创建 16 个节点，验证 fractional::between 严格递增且长度收敛（杜绝旧版 maxZ + "V" 线性膨胀）
    QStringList ids;
    QString prevZ;
    for (int i = 0; i < 16; ++i) {
        const QString id = board.addTextNode(QStringLiteral("节点 %1").arg(i), i * 30.0, 20.0, 180.0, 80.0);
        QVERIFY(!id.isEmpty());
        ids.append(id);
        const QString z = board.nodeById(id).value(QStringLiteral("zIndex")).toString();
        QVERIFY2(!z.isEmpty(), "zIndex 不得为空");
        if (!prevZ.isEmpty()) {
            QVERIFY2(z > prevZ, "连续创建的节点 zIndex 必须严格递增");
        }
        QVERIFY2(z.size() <= 4,
                 qPrintable(QStringLiteral("fractional::between zIndex 长度应保持紧凑，实际: %1").arg(z)));
        prevZ = z;
    }

    auto* model = board.nodesModel();
    QVERIFY(model != nullptr);
    QCOMPARE(model->rowCount(), 16);

    QSignalSpy resetSpy(model, &QAbstractItemModel::modelReset);
    QSignalSpy dataSpy(model, &QAbstractItemModel::dataChanged);
    QSignalSpy nodesChangedSpy(&board, &miaopic::BoardController::nodesChanged);

    // 1) 60fps 拖拽仅原地发射 WxRole / WyRole，不触发 modelReset 或全量 nodesChanged
    const QString targetId = ids.first();
    board.beginTransform({targetId});
    board.moveNodesInMemory({targetId}, 45.0, 25.0);
    QCOMPARE(resetSpy.count(), 0);
    QCOMPARE(nodesChangedSpy.count(), 0);
    QCOMPARE(dataSpy.count(), 1);
    const QList<int> moveRoles = dataSpy.at(0).at(2).value<QList<int>>();
    QVERIFY(moveRoles.contains(miaopic::BoardNodesModel::WxRole));
    QVERIFY(moveRoles.contains(miaopic::BoardNodesModel::WyRole));
    QVERIFY(!moveRoles.contains(miaopic::BoardNodesModel::ThumbUrlRole));
    QVERIFY(!moveRoles.contains(miaopic::BoardNodesModel::FontSizeRole));
    board.finishTransform(false);

    // 2) 60fps 样式预览仅原地发射对应样式 Role，不触发 modelReset 或全量 nodesChanged
    dataSpy.clear();
    board.previewTextStyle({targetId}, QVariantMap{{QStringLiteral("fontSize"), 28},
                                                   {QStringLiteral("textColor"), QStringLiteral("#22AAEE")}});
    QCOMPARE(resetSpy.count(), 0);
    QCOMPARE(nodesChangedSpy.count(), 0);
    QCOMPARE(dataSpy.count(), 1);
    const QList<int> styleRoles = dataSpy.at(0).at(2).value<QList<int>>();
    QVERIFY(styleRoles.contains(miaopic::BoardNodesModel::FontSizeRole));
    QVERIFY(styleRoles.contains(miaopic::BoardNodesModel::TextColorRole));
    QVERIFY(!styleRoles.contains(miaopic::BoardNodesModel::WxRole));
    board.commitStyleEdit();

    // 延迟物化的 board.nodes() 必须与最新原地修改保持 100% 一致
    const QVariantMap movedMap = findNode(board.nodes(), targetId);
    QVERIFY(std::abs(movedMap.value(QStringLiteral("wx")).toDouble() - 45.0) < 1e-4);
    QVERIFY(std::abs(movedMap.value(QStringLiteral("fontSize")).toDouble() - 28.0) < 1e-4);

    board.closeBoard();
    lib.shutdown();
    engine.shutdown();
}

void BoardTest::contextMenuActionsTransformsGroupingAndCollageExport() {
    QTemporaryDir tmp;
    QVERIFY(tmp.isValid());
    const QString dbPath = tmp.filePath(QStringLiteral("ctx-board/library.db"));
    const QString imgDir = tmp.filePath(QStringLiteral("imgs"));
    QDir().mkpath(imgDir);

    QVERIFY(writePng(imgDir + QStringLiteral("/a.png"), 320, 160, QColor(200, 60, 60)));
    QVERIFY(writePng(imgDir + QStringLiteral("/b.png"), 160, 320, QColor(60, 140, 220)));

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
    miaopic::BoardController board(nullptr);
    board.initialize(&engine, &lib, &registry, &shell);

    QSignalSpy impSpy(&imp, &miaopic::ImportController::importCompleted);
    imp.importPaths({imgDir}, QStringLiteral("managed"));
    QTRY_VERIFY_WITH_TIMEOUT(impSpy.count() == 1, 10000);
    QTRY_COMPARE_WITH_TIMEOUT(lib.countAll(), 2, 5000);

    const QString a0 = lib.cardAssetIdForIndex(0);
    const QString a1 = lib.cardAssetIdForIndex(1);

    QSignalSpy loadedSpy(&board, &miaopic::BoardController::boardLoaded);
    board.createBoard(QStringLiteral("右键规范验证板"), QStringLiteral("dots"), true);
    QTRY_COMPARE_WITH_TIMEOUT(loadedSpy.count(), 1, 5000);

    board.addImageNodes({a0, a1}, 100.0, 100.0);
    const QString txtId = board.addTextNode(QStringLiteral("明度检查备注"), 700.0, 120.0, 220.0, 90.0);
    QCOMPARE(board.nodeCount(), 3);

    QString img0Id;
    QString img1Id;
    for (const QVariant& v : board.nodes()) {
        const QVariantMap m = v.toMap();
        if (m.value(QStringLiteral("nodeType")).toString() == QStringLiteral("image")) {
            if (m.value(QStringLiteral("assetId")).toString() == a0) img0Id = m.value(QStringLiteral("id")).toString();
            if (m.value(QStringLiteral("assetId")).toString() == a1) img1Id = m.value(QStringLiteral("id")).toString();
        }
    }
    QVERIFY(!img0Id.isEmpty() && !img1Id.isEmpty());

    // 1) 右键命中测试优先级 & 多选保持规则
    board.selectNode(img0Id, false);
    board.selectNode(img1Id, true);
    const QVariantMap img0Before = board.nodeById(img0Id);
    const QString hit = board.hitTestNodeAtWorld(
        img0Before.value(QStringLiteral("wx")).toDouble() + 20.0,
        img0Before.value(QStringLiteral("wy")).toDouble() + 20.0);
    QCOMPARE(hit, img0Id);
    // 右键点在已多选集合内的节点上：保持多选态不变
    board.prepareContextMenuSelection(img0Id);
    QCOMPARE(board.selectedCount(), 2);
    QCOMPARE(board.selectionSummary().value(QStringLiteral("mode")).toString(), QStringLiteral("multi_image"));
    // 右键点在未选中的文字节点上：切换为单选该节点
    board.prepareContextMenuSelection(txtId);
    QCOMPARE(board.selectedCount(), 1);
    QCOMPARE(board.selectionSummary().value(QStringLiteral("mode")).toString(), QStringLiteral("single_text"));

    // 2) 非破坏性图片变换（镜像/翻转/旋转/灰度/裁切/重置）+ 单步 Undo
    board.toggleImageFlipH({img0Id});
    board.toggleImageFlipV({img0Id});
    board.rotateImageCw90({img0Id});
    board.toggleImageGrayscale({img0Id});
    board.setImageCrop(img0Id, 0.1, 0.2, 0.6, 0.5);
    const QVariantMap xform = board.nodeById(img0Id);
    QCOMPARE(xform.value(QStringLiteral("flipH")).toBool(), true);
    QCOMPARE(xform.value(QStringLiteral("flipV")).toBool(), true);
    QCOMPARE(xform.value(QStringLiteral("rotation")).toDouble(), 90.0);
    QCOMPARE(xform.value(QStringLiteral("grayscale")).toBool(), true);
    QCOMPARE(xform.value(QStringLiteral("hasCrop")).toBool(), true);
    QVERIFY(std::abs(xform.value(QStringLiteral("cropX")).toDouble() - 0.1) < 1e-4);

    board.resetImageTransforms(img0Id);
    QCOMPARE(board.nodeById(img0Id).value(QStringLiteral("rotation")).toDouble(), 0.0);
    QCOMPARE(board.nodeById(img0Id).value(QStringLiteral("flipH")).toBool(), false);
    QCOMPARE(board.nodeById(img0Id).value(QStringLiteral("grayscale")).toBool(), false);
    board.clearImageCrop(img0Id);
    QCOMPARE(board.nodeById(img0Id).value(QStringLiteral("hasCrop")).toBool(), false);
    board.resetImageSize1to1(img0Id);
    QVERIFY(std::abs(board.nodeById(img0Id).value(QStringLiteral("width")).toDouble() -
                     board.nodeById(img0Id).value(QStringLiteral("naturalWidth")).toDouble()) < 1e-3);

    // 3) 文字形态切换（sticky <-> plain）与对齐
    board.toggleTextVariant(txtId);
    QCOMPARE(board.nodeById(txtId).value(QStringLiteral("textVariant")).toString(), QStringLiteral("plain"));
    QCOMPARE(board.nodeById(txtId).value(QStringLiteral("bgOpacity")).toDouble(), 0.0);
    board.toggleTextVariant(txtId);
    QCOMPARE(board.nodeById(txtId).value(QStringLiteral("textVariant")).toString(), QStringLiteral("sticky"));
    board.setTextAlign({txtId}, QStringLiteral("center"));
    QCOMPARE(board.nodeById(txtId).value(QStringLiteral("textAlign")).toString(), QStringLiteral("center"));

    // 4) 框选为小画板（单次 Undo）+ 配色 + 锁定含内部节点 + 锁定防拖拽 + 自适应尺寸 + 解散小画板
    board.selectNode(img0Id, false);
    board.selectNode(img1Id, true);
    board.autoArrangeSelected(QStringLiteral("row"), 16.0);
    const QString wrappedFrm = board.wrapSelectedInFrame(QStringLiteral("分组画板"), 24.0);
    QVERIFY(!wrappedFrm.isEmpty());
    QCOMPARE(board.nodeById(img0Id).value(QStringLiteral("parentId")).toString(), wrappedFrm);
    QCOMPARE(board.nodeById(img1Id).value(QStringLiteral("parentId")).toString(), wrappedFrm);

    board.setFrameColors(wrappedFrm, QStringLiteral("#25364A"), QStringLiteral("#3E5A7A"));
    QCOMPARE(board.nodeById(wrappedFrm).value(QStringLiteral("bgColor")).toString(), QStringLiteral("#25364A"));

    board.selectNode(wrappedFrm, false);
    board.toggleLockSelected();
    QVERIFY(board.isNodeEffectivelyLocked(wrappedFrm));
    QVERIFY(board.isNodeEffectivelyLocked(img0Id));
    const double lockedWx = board.nodeById(img0Id).value(QStringLiteral("wx")).toDouble();
    board.moveNodesInMemory({img0Id}, 50.0, 50.0);
    QVERIFY(std::abs(board.nodeById(img0Id).value(QStringLiteral("wx")).toDouble() - lockedWx) < 1e-4);
    board.toggleLockSelected();
    QVERIFY(!board.isNodeEffectivelyLocked(wrappedFrm));

    board.fitFrameToContent(wrappedFrm, 24.0);

    // 5) 高清拼图 PNG 离屏导出（覆盖小画板及内部节点）
    const QString collageOut = tmp.filePath(QStringLiteral("export/collage.png"));
    QSignalSpy expSpy(&board, &miaopic::BoardController::exportCompleted);
    board.exportNodesAsCollagePng({wrappedFrm}, collageOut, 1.5);
    QTRY_COMPARE_WITH_TIMEOUT(expSpy.count(), 1, 10000);
    QCOMPARE(expSpy.at(0).at(0).toBool(), true);
    QImage exported(collageOut);
    QVERIFY(!exported.isNull());
    QVERIFY(exported.width() > 100 && exported.height() > 100);

    // 6) 解散小画板（子节点保持世界坐标不变）+ 克隆 + 全选 + 适应视口 + 替换素材
    const double wxBeforeUngroup = board.nodeById(img0Id).value(QStringLiteral("wx")).toDouble();
    board.ungroupFrame(wrappedFrm);
    QVERIFY(board.nodeById(wrappedFrm).isEmpty());
    QCOMPARE(board.nodeById(img0Id).value(QStringLiteral("parentId")).toString(), QString());
    QVERIFY(std::abs(board.nodeById(img0Id).value(QStringLiteral("wx")).toDouble() - wxBeforeUngroup) < 1e-4);

    board.selectNode(img0Id, false);
    board.cloneSelectedNodes();
    QCOMPARE(board.nodeCount(), 4);

    board.replaceImageNodeAsset(img0Id, a1);
    QCOMPARE(board.nodeById(img0Id).value(QStringLiteral("assetId")).toString(), a1);

    board.selectAllNodes();
    QCOMPARE(board.selectedCount(), 4);
    const QVariantMap fitVp = board.computeFitAllViewport(1280.0, 720.0, 64.0);
    QVERIFY(fitVp.value(QStringLiteral("zoom")).toDouble() >= 0.1);

    board.flushDirtyPatchSync();
    board.closeBoard();
    lib.shutdown();
    engine.shutdown();
}

void BoardTest::dropImageNodesAndImportedAssetsIntoFrames() {
    QTemporaryDir tmp;
    QVERIFY(tmp.isValid());
    const QString dbPath = tmp.filePath(QStringLiteral("board-drop/library.db"));
    const QString imgDir = tmp.filePath(QStringLiteral("imgs"));
    QDir().mkpath(imgDir);
    QVERIFY(writePng(imgDir + QStringLiteral("/a.png"), 200, 100, QColor(30, 120, 220)));
    QVERIFY(writePng(imgDir + QStringLiteral("/b.png"), 100, 100, QColor(220, 80, 50)));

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
    miaopic::BoardController board(nullptr);
    board.initialize(&engine, &lib, &registry, &shell);

    QSignalSpy impSpy(&imp, &miaopic::ImportController::importCompleted);
    imp.importPaths({imgDir}, QStringLiteral("managed"));
    QTRY_VERIFY_WITH_TIMEOUT(impSpy.count() == 1, 10000);
    QTRY_COMPARE_WITH_TIMEOUT(lib.countAll(), 2, 5000);
    const QString a0 = lib.cardAssetIdForIndex(0);
    const QString a1 = lib.cardAssetIdForIndex(1);

    QSignalSpy loadedSpy(&board, &miaopic::BoardController::boardLoaded);
    board.createBoard(QStringLiteral("拖拽投放测试板"), QStringLiteral("dots"), true);
    QTRY_COMPARE_WITH_TIMEOUT(loadedSpy.count(), 1, 5000);

    // 1) 创建未锁定小画板与锁定小画板
    const QString unlockedFrame = board.addFrameNode(QStringLiteral("开放画板"), 100.0, 100.0, 500.0, 400.0);
    const QString lockedFrame = board.addFrameNode(QStringLiteral("锁定画板"), 700.0, 100.0, 400.0, 400.0);
    board.selectNode(lockedFrame, false);
    board.toggleLockSelected();
    QVERIFY(board.isNodeEffectivelyLocked(lockedFrame));

    // 2) 单图拖到空白处应以光标为中心放置
    board.dropImageNodesAtWorld({a0}, 0.0, 0.0);
    QCOMPARE(board.nodeCount(), 3);
    const QString n0 = board.selectedNodeIds().first();
    const QVariantMap m0 = board.nodeById(n0);
    QCOMPARE(m0.value(QStringLiteral("parentId")).toString(), QString());
    QVERIFY(std::abs((m0.value(QStringLiteral("wx")).toDouble() +
                      m0.value(QStringLiteral("width")).toDouble() * 0.5) - 0.0) < 0.5);
    QVERIFY(std::abs((m0.value(QStringLiteral("wy")).toDouble() +
                      m0.value(QStringLiteral("height")).toDouble() * 0.5) - 0.0) < 0.5);

    // 3) 允许同图重复放入，且落入未锁定小画板时自动归入并转为局部坐标
    const QVariantMap hitOpen = board.hitTestDropFrameAtWorld(300.0, 260.0);
    QCOMPARE(hitOpen.value(QStringLiteral("id")).toString(), unlockedFrame);
    board.dropImageNodesAtWorld({a0, a1}, 300.0, 260.0);
    QCOMPARE(board.nodeCount(), 5);
    const QStringList batchIds = board.selectedNodeIds();
    QCOMPARE(batchIds.size(), 2);
    for (const QString& nid : batchIds) {
        const QVariantMap nm = board.nodeById(nid);
        QCOMPARE(nm.value(QStringLiteral("parentId")).toString(), unlockedFrame);
        QVERIFY(std::abs((nm.value(QStringLiteral("wx")).toDouble() - 100.0) -
                         nm.value(QStringLiteral("x")).toDouble()) < 1e-4);
    }
    // 单次 Undo 应整批撤销
    board.undo();
    QCOMPARE(board.nodeCount(), 3);

    // 4) 锁定小画板不应吸收拖入素材
    QVERIFY(board.hitTestDropFrameAtWorld(850.0, 260.0).isEmpty());
    board.dropImageNodesAtWorld({a1}, 850.0, 260.0);
    QCOMPARE(board.nodeCount(), 4);
    QCOMPARE(board.nodeById(board.selectedNodeIds().first()).value(QStringLiteral("parentId")).toString(),
             QString());

    // 5) 外部导入结果直投（不依赖 LibraryController 当前筛选快照）
    const QString fakeExtPath = imgDir + QStringLiteral("/a.png");
    const QVariantList resolved{
        QVariantMap{
            {QStringLiteral("id"), QStringLiteral("ext_fake_001")},
            {QStringLiteral("fileName"), QStringLiteral("a.png")},
            {QStringLiteral("ext"), QStringLiteral("png")},
            {QStringLiteral("absPath"), fakeExtPath},
            {QStringLiteral("fileHash"), QStringLiteral("hash001")},
            {QStringLiteral("naturalWidth"), 300.0},
            {QStringLiteral("naturalHeight"), 150.0},
            {QStringLiteral("isOffline"), false},
        },
    };
    board.dropImportedAssetsAtWorld(board.boardId(), 300.0, 260.0, resolved);
    QCOMPARE(board.nodeCount(), 5);
    const QVariantMap importedNode = board.nodeById(board.selectedNodeIds().first());
    QCOMPARE(importedNode.value(QStringLiteral("assetId")).toString(), QStringLiteral("ext_fake_001"));
    QCOMPARE(importedNode.value(QStringLiteral("parentId")).toString(), unlockedFrame);
    QCOMPARE(importedNode.value(QStringLiteral("naturalWidth")).toDouble(), 300.0);

    board.flushDirtyPatchSync();
    board.closeBoard();
    lib.shutdown();
    engine.shutdown();
}

void BoardTest::imageDockBarStateRotatedBoundsAndBatchReset() {
    QTemporaryDir tmp;
    QVERIFY(tmp.isValid());
    const QString dbPath = tmp.filePath(QStringLiteral("board-img-dock/library.db"));
    const QString imgDir = tmp.filePath(QStringLiteral("imgs"));
    QDir().mkpath(imgDir);
    QVERIFY(writePng(imgDir + QStringLiteral("/wide.png"), 400, 200, QColor(40, 130, 210)));
    QVERIFY(writePng(imgDir + QStringLiteral("/tall.png"), 180, 360, QColor(210, 90, 60)));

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
    miaopic::BoardController board(nullptr);
    board.initialize(&engine, &lib, &registry, &shell);

    QSignalSpy impSpy(&imp, &miaopic::ImportController::importCompleted);
    imp.importPaths({imgDir}, QStringLiteral("managed"));
    QTRY_VERIFY_WITH_TIMEOUT(impSpy.count() == 1, 10000);
    QTRY_COMPARE_WITH_TIMEOUT(lib.countAll(), 2, 5000);

    const QString a0 = lib.cardAssetIdForIndex(0);
    const QString a1 = lib.cardAssetIdForIndex(1);

    QSignalSpy loadedSpy(&board, &miaopic::BoardController::boardLoaded);
    board.createBoard(QStringLiteral("图片悬浮条测试板"), QStringLiteral("dots"), true);
    QTRY_COMPARE_WITH_TIMEOUT(loadedSpy.count(), 1, 5000);

    const QString frmId = board.addFrameNode(QStringLiteral("画板"), 40.0, 40.0, 600.0, 400.0);
    const QString txtId = board.addTextNode(QStringLiteral("说明文字"), 700.0, 60.0, 200.0, 90.0);
    board.addImageNodes({a0, a1}, 120.0, 120.0);

    QString img0Id;
    QString img1Id;
    for (const QVariant& v : board.nodes()) {
        const QVariantMap m = v.toMap();
        if (m.value(QStringLiteral("nodeType")).toString() == QStringLiteral("image")) {
            if (m.value(QStringLiteral("assetId")).toString() == a0) img0Id = m.value(QStringLiteral("id")).toString();
            if (m.value(QStringLiteral("assetId")).toString() == a1) img1Id = m.value(QStringLiteral("id")).toString();
        }
    }
    QVERIFY(!img0Id.isEmpty() && !img1Id.isEmpty());

    // 1) 选择态互斥：仅在单图或纯多图时启用图片悬浮条
    board.clearSelection();
    QVERIFY(!board.hasSelectedImageDock());
    board.selectNode(txtId, false);
    QVERIFY(!board.hasSelectedImageDock());
    board.selectNode(frmId, false);
    QVERIFY(!board.hasSelectedImageDock());
    board.selectNode(img0Id, false);
    QVERIFY(board.hasSelectedImageDock());
    QCOMPARE(board.selectedImageCount(), 1);
    QCOMPARE(board.activeImageNodeId(), img0Id);
    board.selectNode(img1Id, true);
    QVERIFY(board.hasSelectedImageDock());
    QCOMPARE(board.selectedImageCount(), 2);
    board.selectNode(txtId, true);
    QVERIFY(!board.hasSelectedImageDock());
    board.selectNode(img0Id, false);
    board.selectNode(frmId, true);
    QVERIFY(!board.hasSelectedImageDock());

    // 2) 旋转 90° 后包围盒尺寸互换并保持中心不动，拖拽仅触发 activeImageStateChanged 而不触发 modelReset/nodesChanged
    board.selectNode(img0Id, false);
    const QVariantMap m0 = board.nodeById(img0Id);
    const double cx0 = m0.value(QStringLiteral("wx")).toDouble() + m0.value(QStringLiteral("width")).toDouble() * 0.5;
    const double cy0 = m0.value(QStringLiteral("wy")).toDouble() + m0.value(QStringLiteral("height")).toDouble() * 0.5;
    const QRectF r0 = board.selectedImageWorldRect();
    QVERIFY(std::abs(r0.width() - m0.value(QStringLiteral("width")).toDouble()) < 0.5);
    QVERIFY(std::abs(r0.height() - m0.value(QStringLiteral("height")).toDouble()) < 0.5);
    QVERIFY(std::abs(r0.center().x() - cx0) < 0.5);
    QVERIFY(std::abs(r0.center().y() - cy0) < 0.5);

    QSignalSpy resetSpy(board.nodesModel(), &QAbstractItemModel::modelReset);
    QSignalSpy nodesChangedSpy(&board, &miaopic::BoardController::nodesChanged);
    QSignalSpy imgStateSpy(&board, &miaopic::BoardController::activeImageStateChanged);

    board.rotateImageCw90({img0Id});
    QCOMPARE(resetSpy.count(), 0);
    QCOMPARE(nodesChangedSpy.count(), 0);
    QVERIFY(imgStateSpy.count() >= 1);
    QCOMPARE(board.activeImageRotation(), 90.0);
    QVERIFY(board.activeImageHasTransform());
    const QRectF r90 = board.selectedImageWorldRect();
    QVERIFY(std::abs(r90.width() - r0.height()) < 0.5);
    QVERIFY(std::abs(r90.height() - r0.width()) < 0.5);
    QVERIFY(std::abs(r90.center().x() - cx0) < 0.5);
    QVERIFY(std::abs(r90.center().y() - cy0) < 0.5);

    imgStateSpy.clear();
    board.beginTransform({img0Id});
    board.moveNodesInMemory({img0Id}, 35.0, -20.0);
    board.finishTransform(false);
    QCOMPARE(resetSpy.count(), 0);
    QCOMPARE(nodesChangedSpy.count(), 0);
    QVERIFY(imgStateSpy.count() >= 1);
    const QRectF rMoved = board.selectedImageWorldRect();
    QVERIFY(std::abs(rMoved.center().x() - (cx0 + 35.0)) < 0.5);
    QVERIFY(std::abs(rMoved.center().y() - (cy0 - 20.0)) < 0.5);

    // 3) 变换状态与裁剪状态实时同步
    board.toggleImageFlipH({img0Id});
    board.toggleImageFlipV({img0Id});
    board.toggleImageGrayscale({img0Id});
    board.setImageCrop(img0Id, 0.1, 0.1, 0.5, 0.5);
    QCOMPARE(board.activeImageFlipH(), true);
    QCOMPARE(board.activeImageFlipV(), true);
    QCOMPARE(board.activeImageGrayscale(), true);
    QCOMPARE(board.activeImageHasCrop(), true);

    // 4) 多图批量重置（变换 / 裁剪 / 原始尺寸）单步 Undo/Redo + 锁定保护
    board.selectNode(img1Id, false);
    board.toggleImageFlipH({img1Id});
    board.setImageCrop(img1Id, 0.2, 0.1, 0.6, 0.6);

    // 锁定 img1 后执行批量重置，img1 必须保持不变，img0 正常重置
    board.selectNode(img1Id, false);
    board.toggleLockSelected();
    QCOMPARE(board.activeImageLocked(), true);

    board.selectNode(img0Id, false);
    board.selectNode(img1Id, true);
    QCOMPARE(board.activeImageLocked(), false);

    board.resetSelectedImagesTransforms();
    QCOMPARE(board.nodeById(img0Id).value(QStringLiteral("rotation")).toDouble(), 0.0);
    QCOMPARE(board.nodeById(img0Id).value(QStringLiteral("flipH")).toBool(), false);
    QCOMPARE(board.nodeById(img0Id).value(QStringLiteral("grayscale")).toBool(), false);
    QCOMPARE(board.nodeById(img1Id).value(QStringLiteral("flipH")).toBool(), true);

    board.clearSelectedImagesCrop();
    QCOMPARE(board.nodeById(img0Id).value(QStringLiteral("hasCrop")).toBool(), false);
    QCOMPARE(board.nodeById(img1Id).value(QStringLiteral("hasCrop")).toBool(), true);

    board.resetSelectedImagesSize1to1();
    const double img0NatW = board.nodeById(img0Id).value(QStringLiteral("naturalWidth")).toDouble();
    QVERIFY(std::abs(board.nodeById(img0Id).value(QStringLiteral("width")).toDouble() - img0NatW) < 0.5);
    const double img1WLocked = board.nodeById(img1Id).value(QStringLiteral("width")).toDouble();

    // 解锁 img1 后一起验证批量清除裁剪 + 单步 Undo/Redo
    board.selectNode(img1Id, false);
    board.toggleLockSelected();
    QCOMPARE(board.activeImageLocked(), false);
    board.setImageCrop(img0Id, 0.1, 0.2, 0.6, 0.5);
    board.selectNode(img0Id, false);
    board.selectNode(img1Id, true);
    QCOMPARE(board.activeImageHasCrop(), true);
    board.clearSelectedImagesCrop();
    QCOMPARE(board.activeImageHasCrop(), false);
    QCOMPARE(board.nodeById(img0Id).value(QStringLiteral("hasCrop")).toBool(), false);
    QCOMPARE(board.nodeById(img1Id).value(QStringLiteral("hasCrop")).toBool(), false);
    board.undo();
    QCOMPARE(board.nodeById(img0Id).value(QStringLiteral("hasCrop")).toBool(), true);
    QCOMPARE(board.nodeById(img1Id).value(QStringLiteral("hasCrop")).toBool(), true);
    board.redo();
    QCOMPARE(board.activeImageHasCrop(), false);

    // 验证批量恢复原始尺寸单步 Undo/Redo（含锁定跳过前 img1 的变化）
    board.resetSelectedImagesSize1to1();
    const double img1NatW = board.nodeById(img1Id).value(QStringLiteral("naturalWidth")).toDouble();
    QVERIFY(std::abs(board.nodeById(img1Id).value(QStringLiteral("width")).toDouble() - img1NatW) < 0.5);
    QVERIFY(img1WLocked > 0.0);
    board.undo();
    QVERIFY(std::abs(board.nodeById(img1Id).value(QStringLiteral("width")).toDouble() - img1NatW) > 0.5 ||
            std::abs(img1WLocked - img1NatW) < 0.5);

    board.flushDirtyPatchSync();
    board.closeBoard();
    lib.shutdown();
    engine.shutdown();
}

void BoardTest::permanentDeleteScrubsOpenBoardFailedSwitchPreservesSessionAndDeletedReloadCloses() {
    QTemporaryDir tmp;
    QVERIFY(tmp.isValid());
    const QString dbPath = tmp.filePath(QStringLiteral("board-fk-safety/library.db"));
    const QString imgDir = tmp.filePath(QStringLiteral("imgs"));
    QDir().mkpath(imgDir);
    QVERIFY(writePng(imgDir + QStringLiteral("/a.png"), 160, 120, QColor(50, 130, 220)));
    QVERIFY(writePng(imgDir + QStringLiteral("/b.png"), 120, 160, QColor(220, 90, 60)));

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
    miaopic::BoardController board(nullptr);
    board.initialize(&engine, &lib, &registry, &shell);
    QObject::connect(&org, &miaopic::OrganizeController::assetsPermanentlyRemoved, &board,
                     &miaopic::BoardController::onAssetsPermanentlyRemoved);

    QSignalSpy impSpy(&imp, &miaopic::ImportController::importCompleted);
    imp.importPaths({imgDir}, QStringLiteral("managed"));
    QTRY_COMPARE_WITH_TIMEOUT(impSpy.count(), 1, 10000);
    QTRY_COMPARE_WITH_TIMEOUT(lib.countAll(), 2, 5000);
    const QString a0 = lib.cardAssetIdForIndex(0);
    const QString a1 = lib.cardAssetIdForIndex(1);
    QVERIFY(!a0.isEmpty() && !a1.isEmpty());

    QSignalSpy loadedSpy(&board, &miaopic::BoardController::boardLoaded);
    board.createBoard(QStringLiteral("外键与切库保护板"), QStringLiteral("dots"), true);
    QTRY_COMPARE_WITH_TIMEOUT(loadedSpy.count(), 1, 5000);
    const QString b1Id = board.boardId();
    QVERIFY(!b1Id.isEmpty());

    board.addImageNodes({a0, a1}, 100.0, 100.0);
    QCOMPARE(board.nodeCount(), 2);
    QString n0Id;
    for (const QVariant& v : board.nodes()) {
        const QVariantMap m = v.toMap();
        if (m.value(QStringLiteral("assetId")).toString() == a0) {
            n0Id = m.value(QStringLiteral("id")).toString();
        }
    }
    QVERIFY(!n0Id.isEmpty());

    // 先做一次位移产生包含 a0 的撤销快照并同步落盘
    board.beginTransform({n0Id});
    board.moveNodesInMemory({n0Id}, 30.0, 20.0);
    board.finishTransform(false);
    board.flushDirtyPatchSync();
    QVERIFY(board.canUndo());

    // 1) [P1-07] 白板保持打开期间永久删除 a0：节点与撤销栈应立即清洗为缺失占位，后续编辑与落盘不触发外键回滚
    QSignalSpy mutSpy(&org, &miaopic::OrganizeController::mutationCompleted);
    org.removeAssets({a0}, QStringLiteral("permanent"));
    QTRY_COMPARE_WITH_TIMEOUT(mutSpy.count(), 1, 5000);

    QCOMPARE(board.nodeById(n0Id).value(QStringLiteral("assetId")).toString(), QString());
    QCOMPARE(board.nodeById(n0Id).value(QStringLiteral("missingAsset")).toBool(), true);

    board.undo();
    QCOMPARE(board.nodeById(n0Id).value(QStringLiteral("assetId")).toString(), QString());
    board.redo();
    board.beginTransform({n0Id});
    board.moveNodesInMemory({n0Id}, 12.0, 18.0);
    board.finishTransform(false);
    const QString txtId =
        board.addTextNode(QStringLiteral("删图后新增文字不丢失"), 420.0, 260.0, 220.0, 80.0);
    QVERIFY(!txtId.isEmpty());
    board.flushDirtyPatchSync();
    board.closeBoard();

    loadedSpy.clear();
    board.openBoard(b1Id);
    QTRY_COMPARE_WITH_TIMEOUT(loadedSpy.count(), 1, 5000);
    QCOMPARE(board.nodeCount(), 3);
    QVERIFY(!board.nodeById(txtId).isEmpty());
    QCOMPARE(board.nodeById(n0Id).value(QStringLiteral("missingAsset")).toBool(), true);

    // 2) [P2-03] 尝试切换至无效目标库失败时，原库打开中的白板与撤销历史必须完整保留
    board.beginTransform({txtId});
    board.moveNodesInMemory({txtId}, 25.0, -10.0);
    board.finishTransform(false);
    QVERIFY(board.canUndo());

    const QString invalidDbDir = tmp.filePath(QStringLiteral("broken-target/library.db"));
    QVERIFY(QDir().mkpath(invalidDbDir));  // 目录冒充 .db 文件触发 SQLite 打开失败
    QSignalSpy openFailSpy(&lib, &miaopic::LibraryController::libraryOpenFailed);
    lib.openLibrary(invalidDbDir, false, false);
    QTRY_COMPARE_WITH_TIMEOUT(openFailSpy.count(), 1, 5000);
    QVERIFY(lib.libraryOpen());
    QVERIFY(board.boardOpen());
    QCOMPARE(board.boardId(), b1Id);
    QVERIFY(board.canUndo());

    // 3) [P2-05] 外部/AI 已删除当前白板后触发 reloadBoardFromExternalMutation：不反向刷脏且自动关板
    board.setViewportInMemory(120.0, 80.0, 1.5, true);
    miaopic::BoardController externalActor(nullptr);
    externalActor.initialize(&engine, &lib, &registry, &shell);
    externalActor.deleteBoard(b1Id);
    QTRY_COMPARE_WITH_TIMEOUT(lib.boards().size(), 0, 5000);

    board.reloadBoardFromExternalMutation(b1Id);
    QTRY_VERIFY_WITH_TIMEOUT(!board.boardOpen(), 5000);
    QVERIFY(board.boardId().isEmpty());

    lib.shutdown();
    engine.shutdown();
}

QTEST_MAIN(BoardTest)
#include "BoardTest.moc"
