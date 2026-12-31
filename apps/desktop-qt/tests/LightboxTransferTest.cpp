#include <QClipboard>
#include <QCoreApplication>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QGuiApplication>
#include <QImage>
#include <QJsonArray>
#include <QJsonDocument>
#include <QMimeData>
#include <QQmlComponent>
#include <QQmlEngine>
#include <QQuickWindow>
#include <QSignalSpy>
#include <QTemporaryDir>
#include <QThreadPool>
#include <QWheelEvent>
#include <QtTest/QtTest>

#include <cmath>

#include "controllers/AppShellController.h"
#include "controllers/EngineController.h"
#include "controllers/ImportController.h"
#include "controllers/LibraryController.h"
#include "controllers/OrganizeController.h"
#include "controllers/TransferController.h"
#include "items/HdrImageItem.h"
#include "items/MasonryViewportItem.h"
#include "layout/LayoutIndex.h"
#include "layout/MasonrySourceBase.h"
#include "providers/MediaRegistry.h"

namespace {

class MockMasonrySource final : public miaopic::MasonrySourceBase {
public:
    explicit MockMasonrySource(QObject* parent = nullptr) : MasonrySourceBase(parent) {}

    void recompute(double containerWidth, int count, int columns, bool bumpEpoch = false) {
        const MiaoFfiLayoutConfig cfg{containerWidth, static_cast<uint32_t>(columns), 12.0, 44.0,
                                      0.0};
        QString err;
        auto buf =
            miaopic::LayoutBuffer::computeMock(cfg, static_cast<uint32_t>(count), 20260403ULL, &err);
        if (!buf) {
            return;
        }
        auto idx = std::make_shared<miaopic::LayoutIndex>();
        idx->build(buf->cards());
        m_buffer = std::move(buf);
        m_index = std::move(idx);
        if (bumpEpoch) ++m_epoch;
        emit layoutUpdated();
    }

    void setAssetIds(const QStringList& ids) {
        m_assetIds = ids;
        ++m_epoch;
    }

    [[nodiscard]] std::shared_ptr<const miaopic::LayoutBuffer> buffer() const override {
        return m_buffer;
    }
    [[nodiscard]] std::shared_ptr<const miaopic::LayoutIndex> index() const override {
        return m_index;
    }
    [[nodiscard]] uint64_t dataEpoch() const noexcept override { return m_epoch; }
    [[nodiscard]] QString cardAssetIdForIndex(uint32_t itemIndex) const override {
        return static_cast<qsizetype>(itemIndex) < m_assetIds.size()
                   ? m_assetIds[static_cast<qsizetype>(itemIndex)]
                   : QString();
    }
    [[nodiscard]] QString thumbnailUrlForIndex(uint32_t itemIndex) const override {
        const QString aid = cardAssetIdForIndex(itemIndex);
        return aid.isEmpty() ? QString() : (QStringLiteral("image://miaopic-thumb/asset/") + aid);
    }
    void prewarmThumbnailIndices(const std::vector<uint32_t>& indices, int requestedEdge,
                                 bool highPriority) override {
        m_lastPrefetchIndices = indices;
        m_lastPrefetchEdge = requestedEdge;
        m_lastPrefetchHigh = highPriority;
        ++m_prefetchCalls;
    }

    std::vector<uint32_t> m_lastPrefetchIndices;
    int m_lastPrefetchEdge = 0;
    bool m_lastPrefetchHigh = false;
    int m_prefetchCalls = 0;

private:
    std::shared_ptr<miaopic::LayoutBuffer> m_buffer;
    std::shared_ptr<miaopic::LayoutIndex> m_index;
    QStringList m_assetIds;
    uint64_t m_epoch = 1;
};

bool writePng(const QString& path, int w, int h, const QColor& c) {
    QImage img(w, h, QImage::Format_RGBA8888);
    img.fill(c);
    return img.save(path, "PNG");
}

QString findFixturePsd() {
    QDir dir(QCoreApplication::applicationDirPath());
    for (int i = 0; i < 7; ++i) {
        const QString cand = dir.filePath(QStringLiteral("test-fixtures/s2_cmyk8.psd"));
        if (QFileInfo::exists(cand)) {
            return cand;
        }
        const QString cand2 = dir.filePath(QStringLiteral("v3/test-fixtures/s2_cmyk8.psd"));
        if (QFileInfo::exists(cand2)) {
            return cand2;
        }
        if (!dir.cdUp()) break;
    }
    return {};
}

}  // namespace

class LightboxTransferTest final : public QObject {
    Q_OBJECT

private slots:
    void copyBitmapPngAndPsdFallbackPlusDragUrlsAndPreload();
    void managedDragOutPreservesOriginalFileName();
    void switchingToBoardClosesInspector();
    void viewportScrollToIndexCentersTargetCardWithZeroDrift();
    void viewportRightClickEmitsContextMenuAndPreservesMultiSelect();
    void viewportCtrlWheelZoomsWithoutScrolling();
    void viewportLayoutTransitionInterpolatesAndDeferOverscan();
    void viewportReusesCardsByAssetIdAndPrefetchesScrollDirection();
    void galleryDragMimeDataEnforcesCopyOnlyAndLazyUrls();
    void viewportAdoptNativeCardDragClearsPressWithoutCancel();
    void organizeSidebarBoardDropDirectHelper();
    void hdrImageItemUpgradesMaxEdgeInPlaceWithoutBlanking();
};

void LightboxTransferTest::copyBitmapPngAndPsdFallbackPlusDragUrlsAndPreload() {
    QTemporaryDir tmp;
    QVERIFY(tmp.isValid());
    const QString dbPath = tmp.filePath(QStringLiteral("lb-lib/library.db"));
    const QString imgDir = tmp.filePath(QStringLiteral("src"));
    QDir().mkpath(imgDir);

    const QString pngPath = imgDir + QStringLiteral("/hero.png");
    QVERIFY(writePng(pngPath, 160, 90, QColor(42, 130, 210)));

    const QString fixturePsd = findFixturePsd();
    QVERIFY2(!fixturePsd.isEmpty(), "test-fixtures/sample_cmyk.psd must exist");
    const QString psdPath = imgDir + QStringLiteral("/cmyk_ref.psd");
    QVERIFY(QFile::copy(fixturePsd, psdPath));

    miaopic::AppShellController shell(nullptr);
    shell.initialize(tmp.filePath(QStringLiteral("cfg")));
    miaopic::EngineController engine(nullptr);
    QVERIFY(engine.initialize());
    miaopic::MediaRegistry registry;
    registry.setCacheRoot(tmp.filePath(QStringLiteral("cache")));
    QThreadPool pool;
    pool.setMaxThreadCount(2);

    miaopic::LibraryController lib(nullptr);
    lib.initialize(&engine, &registry, &shell, tmp.filePath(QStringLiteral("cfg")), false);
    lib.openLibrary(dbPath, false, false);
    QTRY_VERIFY_WITH_TIMEOUT(lib.libraryOpen(), 5000);

    miaopic::ImportController imp(nullptr);
    imp.initialize(&engine, &lib, &shell);

    QSignalSpy impSpy(&imp, &miaopic::ImportController::importCompleted);
    imp.importPaths({imgDir}, QStringLiteral("indexed"));
    QTRY_VERIFY_WITH_TIMEOUT(impSpy.count() == 1, 10000);
    QTRY_COMPARE_WITH_TIMEOUT(lib.countAll(), 2, 5000);

    QString pngId;
    QString psdId;
    for (int i = 0; i < lib.currentAssetCount(); ++i) {
        const QVariantMap m = lib.assetAt(i);
        QVERIFY(!m.value(QStringLiteral("previewUrl")).toString().isEmpty());
        if (m.value(QStringLiteral("fileName")).toString() == QStringLiteral("hero.png")) {
            pngId = m.value(QStringLiteral("id")).toString();
        } else if (m.value(QStringLiteral("fileName")).toString() == QStringLiteral("cmyk_ref.psd")) {
            psdId = m.value(QStringLiteral("id")).toString();
        }
    }
    QVERIFY(!pngId.isEmpty() && !psdId.isEmpty());

    miaopic::TransferController transfer(nullptr);
    transfer.initialize(&lib, &registry, &pool, &shell);

    // 1) 原生 PNG 复制位图到系统剪贴板
    QSignalSpy copySpy(&transfer, &miaopic::TransferController::copyBitmapCompleted);
    transfer.copyBitmapToClipboard(pngId);
    QTRY_VERIFY_WITH_TIMEOUT(copySpy.count() == 1, 5000);
    QCOMPARE(copySpy.at(0).at(1).toBool(), true);
    const QImage clipPng = QGuiApplication::clipboard()->image();
    QVERIFY(!clipPng.isNull());
    QCOMPARE(clipPng.width(), 160);
    QCOMPARE(clipPng.height(), 90);

    // 2) 非原生 CMYK PSD 走 Rust 预览解码兜底复制位图
    transfer.copyBitmapToClipboard(psdId);
    QTRY_VERIFY_WITH_TIMEOUT(copySpy.count() == 2, 10000);
    QCOMPARE(copySpy.at(1).at(1).toBool(), true);
    const QImage clipPsd = QGuiApplication::clipboard()->image();
    QVERIFY(!clipPsd.isNull());
    QVERIFY(clipPsd.width() > 0 && clipPsd.height() > 0);

    // 3) 原生拖出原图 URL 构造与离线/无效 ID 防御
    const QList<QUrl> urls = transfer.buildDragUrls({pngId, psdId, QStringLiteral("missing-id")});
    QCOMPARE(urls.size(), 2);
    QVERIFY(QFileInfo::exists(urls.at(0).toLocalFile()));
    QVERIFY(QFileInfo::exists(urls.at(1).toLocalFile()));

    // 4) 选中/邻近高清预览预解码写入磁盘 + 内存 QImage LRU 缓存（供空格秒开直出）
    QVERIFY(!transfer.hasCachedPreview(pngId));
    QVERIFY(!transfer.hasCachedPreview(psdId));
    QSignalSpy preSpy(&transfer, &miaopic::TransferController::preloadCompleted);
    transfer.preloadPreviewNeighbors({pngId, psdId});
    QTRY_VERIFY_WITH_TIMEOUT(preSpy.count() == 2, 10000);
    QCOMPARE(preSpy.at(0).at(1).toBool(), true);
    QCOMPARE(preSpy.at(1).at(1).toBool(), true);
    QVERIFY(transfer.hasCachedPreview(pngId));
    QVERIFY(transfer.hasCachedPreview(psdId));
    QImage cachedPng;
    QVERIFY(registry.lookupPreviewImage(QStringLiteral("asset/") + pngId, &cachedPng));
    QCOMPARE(cachedPng.width(), 160);
    QCOMPARE(cachedPng.height(), 90);

    pool.waitForDone();
    lib.shutdown();
    engine.shutdown();
}

void LightboxTransferTest::managedDragOutPreservesOriginalFileName() {
    QTemporaryDir tmp;
    QVERIFY(tmp.isValid());
    const QString dbPath = tmp.filePath(QStringLiteral("managed-lib/library.db"));
    const QString imgDir = tmp.filePath(QStringLiteral("src"));
    QDir().mkpath(imgDir);

    const QString origName = QStringLiteral("PBZ_22.png");
    const QString pngPath = imgDir + QLatin1Char('/') + origName;
    QVERIFY(writePng(pngPath, 80, 60, QColor(240, 110, 40)));
    const qint64 origSize = QFileInfo(pngPath).size();

    miaopic::AppShellController shell(nullptr);
    shell.initialize(tmp.filePath(QStringLiteral("cfg")));
    miaopic::EngineController engine(nullptr);
    QVERIFY(engine.initialize());
    miaopic::MediaRegistry registry;
    registry.setCacheRoot(tmp.filePath(QStringLiteral("cache")));
    QThreadPool pool;
    pool.setMaxThreadCount(2);

    miaopic::LibraryController lib(nullptr);
    lib.initialize(&engine, &registry, &shell, tmp.filePath(QStringLiteral("cfg")), false);
    lib.openLibrary(dbPath, false, false);
    QTRY_VERIFY_WITH_TIMEOUT(lib.libraryOpen(), 5000);

    miaopic::ImportController imp(nullptr);
    imp.initialize(&engine, &lib, &shell);

    QSignalSpy impSpy(&imp, &miaopic::ImportController::importCompleted);
    imp.importPaths({pngPath}, QStringLiteral("managed"));
    QTRY_VERIFY_WITH_TIMEOUT(impSpy.count() == 1, 10000);
    QTRY_COMPARE_WITH_TIMEOUT(lib.countAll(), 1, 5000);

    const QVariantMap meta = lib.assetAt(0);
    const QString assetId = meta.value(QStringLiteral("id")).toString();
    QVERIFY(!assetId.isEmpty());
    QCOMPARE(meta.value(QStringLiteral("fileName")).toString(), origName);

    miaopic::TransferController transfer(nullptr);
    transfer.initialize(&lib, &registry, &pool, &shell);

    const QList<QUrl> urls = transfer.buildDragUrls({assetId});
    QCOMPARE(urls.size(), 1);
    const QFileInfo draggedFi(urls.at(0).toLocalFile());
    QVERIFY(draggedFi.exists());
    QCOMPARE(draggedFi.fileName(), origName);
    QCOMPARE(draggedFi.size(), origSize);

    pool.waitForDone();
    lib.shutdown();
    engine.shutdown();
}

void LightboxTransferTest::switchingToBoardClosesInspector() {
    QTemporaryDir tmp;
    QVERIFY(tmp.isValid());
    const QString cfgDir = tmp.filePath(QStringLiteral("cfg"));
    {
        miaopic::AppShellController shell(nullptr);
        shell.initialize(cfgDir);

        shell.setActivePage(QStringLiteral("gallery"));
        shell.setInspectorOpen(true);
        QVERIFY(shell.inspectorOpen());

        shell.setActivePage(QStringLiteral("board"));
        QCOMPARE(shell.activePage(), QStringLiteral("board"));
        QVERIFY(!shell.inspectorOpen());

        shell.setGlassBlurEnabled(false);
        shell.setLightboxDefaultBg(QStringLiteral("checker"));
        shell.setSlideshowIntervalSec(8);
    }

    // 重载配置，验证新增设置项持久化往返与一键复位
    miaopic::AppShellController reloaded(nullptr);
    reloaded.initialize(cfgDir);
    QCOMPARE(reloaded.glassBlurEnabled(), false);
    QCOMPARE(reloaded.lightboxDefaultBg(), QStringLiteral("checker"));
    QCOMPARE(reloaded.slideshowIntervalSec(), 8);

    reloaded.resetUiDefaults();
    QCOMPARE(reloaded.glassBlurEnabled(), true);
    QCOMPARE(reloaded.lightboxDefaultBg(), QStringLiteral("auto"));
    QCOMPARE(reloaded.slideshowIntervalSec(), 3);
}

void LightboxTransferTest::viewportScrollToIndexCentersTargetCardWithZeroDrift() {
    MockMasonrySource lab;
    lab.recompute(1000.0, 200, 4);
    QVERIFY(lab.buffer() != nullptr);
    QCOMPARE(lab.buffer()->totalCount(), 200u);

    miaopic::MasonryViewportItem viewport;
    viewport.setSize(QSizeF(1000.0, 600.0));
    viewport.setController(&lab);

    constexpr int kTarget = 123;
    viewport.scrollToIndex(kTarget);
    QCOMPARE(viewport.selectedIndex(), kTarget);

    const QVariantMap rect = viewport.cardRect(kTarget);
    const double cardCenterY =
        rect.value(QStringLiteral("y")).toDouble() + rect.value(QStringLiteral("h")).toDouble() * 0.5;
    const double viewportCenterY = viewport.scrollY() + viewport.height() * 0.5;
    QVERIFY2(std::abs(cardCenterY - viewportCenterY) < 2.0,
             qPrintable(QStringLiteral("Expected centered card: cardCenter=%1, viewCenter=%2")
                            .arg(cardCenterY)
                            .arg(viewportCenterY)));
}

void LightboxTransferTest::viewportRightClickEmitsContextMenuAndPreservesMultiSelect() {
    MockMasonrySource lab;
    lab.recompute(960.0, 20, 4);
    QVERIFY(lab.buffer() != nullptr);

    QQuickWindow win;
    win.resize(960, 600);
    win.show();
    QVERIFY(QTest::qWaitForWindowExposed(&win));

    miaopic::MasonryViewportItem viewport(win.contentItem());
    viewport.setSize(QSizeF(960.0, 600.0));
    viewport.setController(&lab);
    QVERIFY(viewport.acceptedMouseButtons().testFlag(Qt::RightButton));

    QSignalSpy ctxSpy(&viewport, &miaopic::MasonryViewportItem::cardContextMenuRequested);
    const QVariantMap r0 = viewport.cardRect(0);
    const QPoint p0(qRound(r0.value(QStringLiteral("x")).toDouble() + 20.0),
                    qRound(r0.value(QStringLiteral("y")).toDouble() + 20.0));
    QTest::mouseClick(&win, Qt::RightButton, Qt::NoModifier, p0);
    QCOMPARE(ctxSpy.count(), 1);
    QCOMPARE(ctxSpy.at(0).at(0).toInt(), 0);
    QCOMPARE(viewport.selectedCount(), 1);
    QCOMPARE(viewport.selectedIndex(), 0);

    // 多选态下右键已选卡片：必须保留多选集合不丢失
    viewport.selectIndices({0, 1, 2});
    QCOMPARE(viewport.selectedCount(), 3);
    const QVariantMap r1 = viewport.cardRect(1);
    const QPoint p1(qRound(r1.value(QStringLiteral("x")).toDouble() + 20.0),
                    qRound(r1.value(QStringLiteral("y")).toDouble() + 20.0));
    QTest::mouseClick(&win, Qt::RightButton, Qt::NoModifier, p1);
    QCOMPARE(ctxSpy.count(), 2);
    QCOMPARE(ctxSpy.at(1).at(0).toInt(), 1);
    QCOMPARE(viewport.selectedCount(), 3);
    QCOMPARE(viewport.selectedIndex(), 1);
}

void LightboxTransferTest::viewportCtrlWheelZoomsWithoutScrolling() {
    MockMasonrySource lab;
    lab.recompute(960.0, 200, 4);
    QVERIFY(lab.buffer() != nullptr);

    QQuickWindow win;
    win.resize(960, 600);
    win.show();
    QVERIFY(QTest::qWaitForWindowExposed(&win));

    miaopic::MasonryViewportItem viewport(win.contentItem());
    viewport.setSize(QSizeF(960.0, 600.0));
    viewport.setController(&lab);
    viewport.setScrollY(200.0);

    QSignalSpy zoomSpy(&viewport, &miaopic::MasonryViewportItem::zoomWheelRequested);
    const QPointF pos(300.0, 240.0);

    // Ctrl + 滚轮向上：触发放大缩略图（steps = +1），且不滚动页面
    QWheelEvent wheelUp(pos, pos, QPoint(0, 0), QPoint(0, 120), Qt::NoButton,
                        Qt::ControlModifier, Qt::NoScrollPhase, false);
    QCoreApplication::sendEvent(&viewport, &wheelUp);
    QCOMPARE(zoomSpy.count(), 1);
    QCOMPARE(zoomSpy.at(0).at(0).toInt(), 1);
    QCOMPARE(viewport.scrollY(), 200.0);

    // Ctrl + 滚轮向下：触发缩小缩略图（steps = -1），且不滚动页面
    QWheelEvent wheelDown(pos, pos, QPoint(0, 0), QPoint(0, -120), Qt::NoButton,
                          Qt::ControlModifier, Qt::NoScrollPhase, false);
    QCoreApplication::sendEvent(&viewport, &wheelDown);
    QCOMPARE(zoomSpy.count(), 2);
    QCOMPARE(zoomSpy.at(1).at(0).toInt(), -1);
    QCOMPARE(viewport.scrollY(), 200.0);

    // 普通滚轮（无 Ctrl）：正常纵向滚动，不触发缩放信号
    QWheelEvent normalWheel(pos, pos, QPoint(0, 0), QPoint(0, -120), Qt::NoButton,
                            Qt::NoModifier, Qt::NoScrollPhase, false);
    QCoreApplication::sendEvent(&viewport, &normalWheel);
    QCOMPARE(zoomSpy.count(), 2);
    QVERIFY(viewport.scrollY() > 200.0);
}

void LightboxTransferTest::viewportLayoutTransitionInterpolatesAndDeferOverscan() {
    MockMasonrySource lab;
    lab.recompute(1000.0, 120, 4);
    QVERIFY(lab.buffer() != nullptr);

    QQmlEngine qmlEngine;
    QQmlComponent delegateComp(&qmlEngine);
    delegateComp.setData(
        "import QtQuick\n"
        "Item {\n"
        "    property int cardIndex: -1\n"
        "    property real cardFooterHeight: 44\n"
        "    property bool isHovered: false\n"
        "    property bool isSelected: false\n"
        "    property bool cardInViewport: false\n"
        "    property bool cardLodSettled: true\n"
        "    property bool cardFastScrolling: false\n"
        "    property bool cardTransitioning: false\n"
        "    property bool cardHydrating: false\n"
        "    property string cardTitle: ''\n"
        "    property string cardSubtitle: ''\n"
        "    property bool cardOffline: false\n"
        "    property string cardAssetId: ''\n"
        "    property string cardHdrType: ''\n"
        "    property string cardColorBadge: ''\n"
        "    property int cardRating: 0\n"
        "    property string cardExt: ''\n"
        "    property var cardColors: []\n"
        "    property int cardThumbRevision: 1\n"
        "    property int cardNaturalWidth: 0\n"
        "    property int cardNaturalHeight: 0\n"
        "    property string cardStackId: ''\n"
        "    property int cardStackCount: 0\n"
        "    property string cardProvenance: ''\n"
        "    property string cardImageUrl: ''\n"
        "}\n",
        QUrl());
    QVERIFY2(delegateComp.isReady(), qPrintable(delegateComp.errorString()));

    QQuickWindow win;
    win.resize(1000, 500);
    win.show();
    QVERIFY(QTest::qWaitForWindowExposed(&win));

    miaopic::MasonryViewportItem viewport(win.contentItem());
    QQmlEngine::setContextForObject(&viewport, qmlEngine.rootContext());
    viewport.setSize(QSizeF(1000.0, 500.0));
    viewport.setOverscan(240.0);
    viewport.setCardDelegate(&delegateComp);
    viewport.setController(&lab);
    QCoreApplication::processEvents();

    auto findCardItem = [&viewport](int idx) -> QQuickItem* {
        for (QQuickItem* child : viewport.childItems()) {
            if (child && child->isVisible() && child->property("cardIndex").toInt() == idx) {
                return child;
            }
        }
        return nullptr;
    };

    QQuickItem* card0 = findCardItem(0);
    QVERIFY(card0 != nullptr);
    const QRectF startRect0(card0->x(), card0->y(), card0->width(), card0->height());
    QCOMPARE(card0->property("cardTransitioning").toBool(), false);

    // 模拟唤出详情面板：开始过渡并缩窄到 668px
    viewport.beginLayoutTransition();
    lab.recompute(668.0, 120, 4);
    QVERIFY(viewport.layoutTransitionActive());
    QCOMPARE(card0->property("cardTransitioning").toBool(), true);

    const QVariantMap dstMap0 = viewport.cardRect(0);
    const QRectF dstRect0(dstMap0.value(QStringLiteral("x")).toDouble(),
                          dstMap0.value(QStringLiteral("y")).toDouble(),
                          dstMap0.value(QStringLiteral("w")).toDouble(),
                          dstMap0.value(QStringLiteral("h")).toDouble());
    QVERIFY(dstRect0.width() < startRect0.width() - 40.0);

    // 首帧仅预挂载目标严格可见视口内的卡片，延迟屏幕外 overscan 卡片到动画结束后再挂载
    int visibleDuringTransition = 0;
    for (QQuickItem* child : viewport.childItems()) {
        if (child && child->isVisible()) ++visibleDuringTransition;
    }

    // 推至中点 t=0.5，验证卡片几何精准插值
    viewport.setLayoutTransitionProgress(0.5);
    const double midW = (startRect0.width() + dstRect0.width()) * 0.5;
    const double midX = (startRect0.x() + dstRect0.x()) * 0.5;
    QVERIFY(std::abs(card0->width() - midW) < 0.5);
    QVERIFY(std::abs(card0->x() - midX) < 0.5);

    // 完成过渡：恢复 cardTransitioning=false，精确收敛到目标几何，并补齐 overscan 卡片
    viewport.finishLayoutTransition();
    QVERIFY(!viewport.layoutTransitionActive());
    QCOMPARE(card0->property("cardTransitioning").toBool(), false);
    QVERIFY(std::abs(card0->width() - dstRect0.width()) < 0.5);
    QVERIFY(std::abs(card0->height() - dstRect0.height()) < 0.5);

    int visibleAfterFinish = 0;
    for (QQuickItem* child : viewport.childItems()) {
        if (child && child->isVisible()) ++visibleAfterFinish;
    }
    QVERIFY2(visibleAfterFinish >= visibleDuringTransition,
             qPrintable(QStringLiteral("Expected overscan cards mounted after finish: during=%1 after=%2")
                            .arg(visibleDuringTransition)
                            .arg(visibleAfterFinish)));
}

void LightboxTransferTest::viewportReusesCardsByAssetIdAndPrefetchesScrollDirection() {
    MockMasonrySource lab;
    QStringList folderA;
    for (int i = 0; i < 120; ++i) folderA.append(QStringLiteral("a_%1").arg(i));
    lab.setAssetIds(folderA);
    lab.recompute(1000.0, 120, 4);
    QVERIFY(lab.buffer() != nullptr);

    QQmlEngine qmlEngine;
    QQmlComponent delegateComp(&qmlEngine);
    delegateComp.setData(
        "import QtQuick\n"
        "Item {\n"
        "    property int cardIndex: -1\n"
        "    property real cardFooterHeight: 44\n"
        "    property bool isHovered: false\n"
        "    property bool isSelected: false\n"
        "    property bool cardInViewport: false\n"
        "    property bool cardLodSettled: true\n"
        "    property bool cardFastScrolling: false\n"
        "    property bool cardTransitioning: false\n"
        "    property bool cardHydrating: false\n"
        "    property string cardTitle: ''\n"
        "    property string cardSubtitle: ''\n"
        "    property bool cardOffline: false\n"
        "    property string cardAssetId: ''\n"
        "    property string cardHdrType: ''\n"
        "    property string cardColorBadge: ''\n"
        "    property int cardRating: 0\n"
        "    property string cardExt: ''\n"
        "    property var cardColors: []\n"
        "    property int cardThumbRevision: 1\n"
        "    property int cardNaturalWidth: 0\n"
        "    property int cardNaturalHeight: 0\n"
        "    property string cardStackId: ''\n"
        "    property int cardStackCount: 0\n"
        "    property string cardProvenance: ''\n"
        "    property string cardImageUrl: ''\n"
        "    property int urlClears: 0\n"
        "    onCardImageUrlChanged: if (cardImageUrl.length === 0) urlClears += 1\n"
        "}\n",
        QUrl());
    QVERIFY2(delegateComp.isReady(), qPrintable(delegateComp.errorString()));

    QQuickWindow win;
    win.resize(1000, 500);
    win.show();
    QVERIFY(QTest::qWaitForWindowExposed(&win));

    miaopic::MasonryViewportItem viewport(win.contentItem());
    QQmlEngine::setContextForObject(&viewport, qmlEngine.rootContext());
    viewport.setSize(QSizeF(1000.0, 500.0));
    viewport.setOverscan(360.0);
    viewport.setDisplayThumbEdge(512);
    viewport.setCardDelegate(&delegateComp);
    viewport.setController(&lab);
    QCoreApplication::processEvents();

    auto findByAssetId = [&viewport](const QString& aid) -> QQuickItem* {
        for (QQuickItem* child : viewport.childItems()) {
            if (child && child->isVisible() && child->property("cardAssetId").toString() == aid) {
                return child;
            }
        }
        return nullptr;
    };

    // 1) 首屏挂载后应自动按 displayThumbEdge=512 触发下方前瞻预热
    QVERIFY(lab.m_prefetchCalls >= 1);
    QCOMPARE(lab.m_lastPrefetchEdge, 512);
    QVERIFY(!lab.m_lastPrefetchIndices.empty());

    QQuickItem* itemA2Before = findByAssetId(QStringLiteral("a_2"));
    QVERIFY(itemA2Before != nullptr);
    const int clearsBefore = itemA2Before->property("urlClears").toInt();

    // 2) 模拟在文件夹 A 向下滚动并触发方向性前瞻预热
    const int callsBeforeScroll = lab.m_prefetchCalls;
    viewport.setScrollY(1200.0);
    QTest::qWait(30);
    QVERIFY(lab.m_prefetchCalls > callsBeforeScroll);
    QVERIFY(!lab.m_lastPrefetchIndices.empty());
    const uint32_t maxDownIdx = *std::max_element(lab.m_lastPrefetchIndices.begin(),
                                                  lab.m_lastPrefetchIndices.end());
    QVERIFY(maxDownIdx > 10u);

    // 3) 模拟从滚动态切到文件夹 B：先回到顶部态的 resetScrollOnNextLayout 绝不误触发 fastScrolling，
    //    且切目录后新旧共享素材 "a_2"（从索引 2 挪到索引 0）复用同一 QQuickItem 且不清空 URL
    viewport.setScrollY(0.0);
    QTest::qWait(80);
    viewport.setScrollY(1500.0);
    QTest::qWait(80);
    viewport.resetScrollOnNextLayout();

    QStringList folderB;
    folderB.append(QStringLiteral("a_2"));
    for (int i = 0; i < 40; ++i) folderB.append(QStringLiteral("b_%1").arg(i));
    // 先把 a_2 保持在屏（回到 0 仅测未误触发 fastScrolling + 共享复用）
    viewport.setScrollY(0.0);
    QTest::qWait(80);
    QQuickItem* itemA2Active = findByAssetId(QStringLiteral("a_2"));
    QVERIFY(itemA2Active != nullptr);
    const int activeClearsBefore = itemA2Active->property("urlClears").toInt();

    viewport.resetScrollOnNextLayout();
    lab.setAssetIds(folderB);
    lab.recompute(1000.0, folderB.size(), 4);
    QCoreApplication::processEvents();

    QCOMPARE(viewport.scrollY(), 0.0);
    QCOMPARE(viewport.fastScrolling(), false);
    QQuickItem* itemA2After = findByAssetId(QStringLiteral("a_2"));
    QCOMPARE(itemA2After, itemA2Active);
    QCOMPARE(itemA2After->property("cardIndex").toInt(), 0);
    QCOMPARE(itemA2After->property("urlClears").toInt(), activeClearsBefore);
    Q_UNUSED(clearsBefore);

    // 4) 从深滚位置（scrollY=1500）切换文件夹：resetScrollOnNextLayout 必须归零 scrollY 且绝不误触发 fastScrolling
    viewport.setScrollY(1500.0);
    QTest::qWait(80);
    QCOMPARE(viewport.fastScrolling(), false);
    QVERIFY(viewport.scrollY() > 1000.0);
    viewport.resetScrollOnNextLayout();
    QStringList folderC;
    for (int i = 0; i < 60; ++i) folderC.append(QStringLiteral("c_%1").arg(i));
    lab.setAssetIds(folderC);
    lab.recompute(1000.0, folderC.size(), 4);
    QCoreApplication::processEvents();
    QCOMPARE(viewport.scrollY(), 0.0);
    QCOMPARE(viewport.fastScrolling(), false);
}

void LightboxTransferTest::galleryDragMimeDataEnforcesCopyOnlyAndLazyUrls() {
    QTemporaryDir tmp;
    QVERIFY(tmp.isValid());
    const QString dbPath = tmp.filePath(QStringLiteral("drag-mime-lib/library.db"));
    const QString imgDir = tmp.filePath(QStringLiteral("src"));
    QDir().mkpath(imgDir);

    const QString origName = QStringLiteral("参考图 01.png");
    const QString pngPath = imgDir + QLatin1Char('/') + origName;
    QVERIFY(writePng(pngPath, 120, 80, QColor(72, 168, 250)));
    const qint64 origSize = QFileInfo(pngPath).size();

    miaopic::AppShellController shell(nullptr);
    shell.initialize(tmp.filePath(QStringLiteral("cfg")));
    miaopic::EngineController engine(nullptr);
    QVERIFY(engine.initialize());
    miaopic::MediaRegistry registry;
    registry.setCacheRoot(tmp.filePath(QStringLiteral("cache")));
    QThreadPool pool;
    pool.setMaxThreadCount(2);

    miaopic::LibraryController lib(nullptr);
    lib.initialize(&engine, &registry, &shell, tmp.filePath(QStringLiteral("cfg")), false);
    lib.openLibrary(dbPath, false, false);
    QTRY_VERIFY_WITH_TIMEOUT(lib.libraryOpen(), 5000);

    miaopic::ImportController imp(nullptr);
    imp.initialize(&engine, &lib, &shell);

    QSignalSpy impSpy(&imp, &miaopic::ImportController::importCompleted);
    imp.importPaths({pngPath}, QStringLiteral("managed"));
    QTRY_VERIFY_WITH_TIMEOUT(impSpy.count() == 1, 10000);
    QTRY_COMPARE_WITH_TIMEOUT(lib.countAll(), 1, 5000);

    const QString assetId = lib.assetAt(0).value(QStringLiteral("id")).toString();
    QVERIFY(!assetId.isEmpty());
    const QString offlineId = QStringLiteral("offline-asset-test");
    registry.registerSource(QStringLiteral("asset/") + offlineId,
                            tmp.filePath(QStringLiteral("missing/offline.png")), true);

    miaopic::TransferController transfer(nullptr);
    transfer.initialize(&lib, &registry, &pool, &shell);

    // 1) 混合（在线 + 离线）拖出 MIME：绝不含纯文本路径、显式声明复制语义、惰性延迟构建 URL
    auto urlsBuilt = std::make_shared<std::atomic_bool>(false);
    auto urlsEmpty = std::make_shared<std::atomic_bool>(false);
    std::unique_ptr<QMimeData> mime =
        transfer.createDragMimeData({assetId, offlineId}, true, urlsBuilt, urlsEmpty);
    QVERIFY(mime != nullptr);
    QVERIFY(!mime->hasFormat(QStringLiteral("text/plain")));
    QVERIFY(!mime->formats().contains(QStringLiteral("text/plain")));
    QVERIFY(mime->hasFormat(miaopic::TransferController::kInternalAssetDragMime));
    QVERIFY(mime->hasUrls());
    QVERIFY(mime->formats().contains(QStringLiteral("text/uri-list")));
    QVERIFY(mime->formats().contains(miaopic::TransferController::kInternalAssetDragMime));
    // 仅查 formats / hasUrls / 内部 ID 时绝不触发磁盘 stat 或硬链接创建
    QCOMPARE(urlsBuilt->load(), false);

    const QJsonDocument internalDoc =
        QJsonDocument::fromJson(mime->data(miaopic::TransferController::kInternalAssetDragMime));
    QVERIFY(internalDoc.isArray());
    QCOMPARE(internalDoc.array().size(), 2);
    QCOMPARE(internalDoc.array().at(0).toString(), assetId);
    QCOMPARE(internalDoc.array().at(1).toString(), offlineId);
    QCOMPARE(urlsBuilt->load(), false);

#ifdef Q_OS_WIN
    QVERIFY(mime->hasFormat(miaopic::TransferController::kWinPreferredDropEffectMime));
    const QByteArray dropEffectBytes =
        mime->data(miaopic::TransferController::kWinPreferredDropEffectMime);
    QCOMPARE(dropEffectBytes.size(), 4);
    uint32_t dropEffect = 0;
    memcpy(&dropEffect, dropEffectBytes.constData(), sizeof(dropEffect));
    QCOMPARE(dropEffect, 1U);  // DROPEFFECT_COPY
#endif

    // 2) 首次访问 urls() 惰性解析真实本地文件（保留中文原名，且原文件完整留存）
    const QList<QUrl> urls = mime->urls();
    QCOMPARE(urlsBuilt->load(), true);
    QCOMPARE(urlsEmpty->load(), false);
    QCOMPARE(urls.size(), 1);
    const QFileInfo draggedFi(urls.first().toLocalFile());
    QVERIFY(draggedFi.exists());
    QCOMPARE(draggedFi.fileName(), origName);
    QCOMPARE(draggedFi.size(), origSize);
    QVERIFY(QFileInfo::exists(lib.assetById(assetId).value(QStringLiteral("absPath")).toString()));

    // RFC 2483 text/uri-list 字节编码同样有效
    const QByteArray rawUriList = mime->data(QStringLiteral("text/uri-list"));
    QVERIFY(rawUriList.startsWith("file:///"));
    QVERIFY(rawUriList.endsWith("\r\n"));

    // 3) 纯离线素材：仍保留应用内整理 MIME（可拖入侧栏文件夹），但不向外部暴露 text/uri-list
    std::unique_ptr<QMimeData> offlineMime = transfer.createDragMimeData({offlineId}, true);
    QVERIFY(offlineMime != nullptr);
    QVERIFY(offlineMime->hasFormat(miaopic::TransferController::kInternalAssetDragMime));
    QVERIFY(!offlineMime->hasUrls());
    QVERIFY(!offlineMime->hasFormat(QStringLiteral("text/plain")));
    QVERIFY(!offlineMime->hasText());

    pool.waitForDone();
    lib.shutdown();
    engine.shutdown();
}

void LightboxTransferTest::viewportAdoptNativeCardDragClearsPressWithoutCancel() {
    MockMasonrySource lab;
    lab.recompute(960.0, 20, 4);

    QQuickWindow win;
    win.resize(960, 720);
    miaopic::MasonryViewportItem viewport(win.contentItem());
    viewport.setSize(QSizeF(960.0, 720.0));
    viewport.setController(&lab);

    const QVariantMap r0 = viewport.cardRect(0);
    const QVariantMap r1 = viewport.cardRect(1);
    QVERIFY(!r0.isEmpty() && !r1.isEmpty());
    const QPointF p0(r0.value(QStringLiteral("x")).toDouble() + 20.0,
                     r0.value(QStringLiteral("y")).toDouble() + 20.0);
    const QPointF p1(r1.value(QStringLiteral("x")).toDouble() + 20.0,
                     r1.value(QStringLiteral("y")).toDouble() + 20.0);

    QSignalSpy startSpy(&viewport, &miaopic::MasonryViewportItem::cardDragStarted);
    QSignalSpy cancelSpy(&viewport, &miaopic::MasonryViewportItem::cardDragCancelled);
    QSignalSpy finishSpy(&viewport, &miaopic::MasonryViewportItem::cardDragFinished);

    // 模拟 GalleryShellView：收到 cardDragStarted 后立即 adoptNativeCardDrag()
    QObject::connect(&viewport, &miaopic::MasonryViewportItem::cardDragStarted, &viewport,
                     [&viewport](const QVariantList&, double, double, double, double) {
                         viewport.adoptNativeCardDrag();
                     });

    QMouseEvent press(QEvent::MouseButtonPress, p0, p0, Qt::LeftButton, Qt::LeftButton,
                      Qt::NoModifier);
    QCoreApplication::sendEvent(&viewport, &press);
    const QPointF dragged(p0.x() + 18.0, p0.y() + 14.0);
    QMouseEvent move(QEvent::MouseMove, dragged, dragged, Qt::NoButton, Qt::LeftButton,
                     Qt::NoModifier);
    QCoreApplication::sendEvent(&viewport, &move);

    QCOMPARE(startSpy.count(), 1);
    QCOMPARE(viewport.selectedIndex(), 0);

    // 原生 QDrag 抢占鼠标捕获后触发 mouseUngrabEvent，绝不应误发 cardDragCancelled / cardDragFinished
    QEvent ungrab(QEvent::UngrabMouse);
    QCoreApplication::sendEvent(&viewport, &ungrab);
    QMouseEvent release(QEvent::MouseButtonRelease, dragged, dragged, Qt::LeftButton,
                        Qt::NoButton, Qt::NoModifier);
    QCoreApplication::sendEvent(&viewport, &release);
    QCOMPARE(cancelSpy.count(), 0);
    QCOMPARE(finishSpy.count(), 0);

    // 原生拖拽结束后，后续正常单击另一张卡片应立刻恢复选择
    QMouseEvent press1(QEvent::MouseButtonPress, p1, p1, Qt::LeftButton, Qt::LeftButton,
                       Qt::NoModifier);
    QCoreApplication::sendEvent(&viewport, &press1);
    QMouseEvent release1(QEvent::MouseButtonRelease, p1, p1, Qt::LeftButton, Qt::NoButton,
                         Qt::NoModifier);
    QCoreApplication::sendEvent(&viewport, &release1);
    QCOMPARE(viewport.selectedIndex(), 1);
}

void LightboxTransferTest::organizeSidebarBoardDropDirectHelper() {
    QTemporaryDir tmp;
    QVERIFY(tmp.isValid());
    const QString dbPath = tmp.filePath(QStringLiteral("board-drop-lib/library.db"));

    miaopic::AppShellController shell(nullptr);
    shell.initialize(tmp.filePath(QStringLiteral("cfg")));
    miaopic::EngineController engine(nullptr);
    QVERIFY(engine.initialize());
    miaopic::MediaRegistry registry;
    miaopic::LibraryController lib(nullptr);
    lib.initialize(&engine, &registry, &shell, tmp.filePath(QStringLiteral("cfg")), false);
    lib.openLibrary(dbPath, false, false);
    QTRY_VERIFY_WITH_TIMEOUT(lib.libraryOpen(), 5000);

    miaopic::OrganizeController org(nullptr);
    org.initialize(&engine, &lib, &shell);

    QSignalSpy boardDropSpy(&org, &miaopic::OrganizeController::boardSidebarDropRequested);
    org.dropAssetsOnSidebarBoard(QStringLiteral("brd_direct_1"),
                                 {QStringLiteral("asset_a"), QStringLiteral("asset_b")});
    QCOMPARE(boardDropSpy.count(), 1);
    QCOMPARE(boardDropSpy.at(0).at(0).toString(), QStringLiteral("brd_direct_1"));
    QCOMPARE(boardDropSpy.at(0).at(1).toStringList(),
             (QStringList{QStringLiteral("asset_a"), QStringLiteral("asset_b")}));

    lib.shutdown();
    engine.shutdown();
}

void LightboxTransferTest::hdrImageItemUpgradesMaxEdgeInPlaceWithoutBlanking() {
    QTemporaryDir tmp;
    QVERIFY(tmp.isValid());
    const QString tallPath = tmp.filePath(QStringLiteral("hdr_tall_1400x6020.png"));
    QVERIFY(writePng(tallPath, 1400, 6020, QColor(88, 150, 210)));

    miaopic::MediaRegistry registry;
    registry.setCacheRoot(tmp.filePath(QStringLiteral("cache")));
    QThreadPool pool;
    pool.setMaxThreadCount(2);
    registry.setDecodePool(&pool);
    miaopic::MediaRegistry::setGlobalInstance(&registry);
    struct GlobalResetGuard {
        ~GlobalResetGuard() { miaopic::MediaRegistry::setGlobalInstance(nullptr); }
    } resetGuard;

    miaopic::HdrImageItem item;
    item.setSourcePath(tallPath);
    item.setActive(true);
    QTRY_COMPARE_WITH_TIMEOUT(item.status(), QStringLiteral("ready"), 15000);
    QCOMPARE(item.decodedSize(), QSize(595, 2560));

    // 同图原位升档到 6020px：状态必须始终保持 ready（零闪烁/零退回 loading），完成后像素升至 1400×6020
    bool droppedOutOfReady = false;
    QObject::connect(&item, &miaopic::HdrImageItem::loadStateChanged, &item, [&]() {
        if (item.status() != QStringLiteral("ready")) droppedOutOfReady = true;
    });
    item.setMaxEdge(6020);
    QTRY_COMPARE_WITH_TIMEOUT(item.decodedSize(), QSize(1400, 6020), 15000);
    QVERIFY2(!droppedOutOfReady, "HdrImageItem 原位升档期间不得退回 loading/error 造成闪烁");

    // 全分辨率 RGBA16F 不应写入 2560px 跨图 LRU，避免冲刷邻近预热缓存
    QVERIFY(!registry.hasHdrPreview(miaopic::MediaRegistry::hdrCacheKey(tallPath, 6020, false)));
    QVERIFY(registry.hasHdrPreview(miaopic::MediaRegistry::hdrCacheKey(tallPath, 2560, false)));

    item.setActive(false);
    pool.waitForDone(5000);
}

QTEST_MAIN(LightboxTransferTest)
#include "LightboxTransferTest.moc"
