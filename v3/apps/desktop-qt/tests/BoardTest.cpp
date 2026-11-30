#include <QDir>
#include <QFile>
#include <QImage>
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
    void boardCrudAlignNormalizeUndoExportBSearchAndReverseRefDegrade();
};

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
    QTRY_VERIFY_WITH_TIMEOUT(patchSpy.count() >= 3, 5000);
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

    // Z-Order 置顶/置底 + 视口缩放落盘
    board.bringSelectedToFront();
    board.setViewportInMemory(-80.0, -30.0, 1.5, false);
    board.flushDirtyPatch();
    QTRY_VERIFY_WITH_TIMEOUT(patchSpy.count() >= 7, 5000);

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

    board.closeBoard();
    lib.shutdown();
    engine.shutdown();
}

QTEST_MAIN(BoardTest)
#include "BoardTest.moc"
