#include <QColorSpace>
#include <QCoreApplication>
#include <QDir>
#include <QFile>
#include <QImage>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QQuickImageResponse>
#include <QQuickTextureFactory>
#include <QSignalSpy>
#include <QTemporaryDir>
#include <QTest>
#include <QThread>
#include <QThreadPool>
#include <QTimer>

#include <atomic>
#include <memory>

#include "miaopic_ffi.h"
#include "providers/MediaImageProvider.h"
#include "providers/MediaRegistry.h"
#include "rendering/HdrRhiHelpers.h"
#include "rendering/HdrUniformMath.h"
#include "rendering/HdrViewportWindow.h"

namespace {

QString findFixturesDir() {
    QDir probe(QCoreApplication::applicationDirPath());
    for (int depth = 0; depth < 7; ++depth) {
        if (QDir(probe.filePath(QStringLiteral("test-fixtures"))).exists()) {
            return QDir(probe.filePath(QStringLiteral("test-fixtures"))).absolutePath();
        }
        if (QDir(probe.filePath(QStringLiteral("v3/test-fixtures"))).exists()) {
            return QDir(probe.filePath(QStringLiteral("v3/test-fixtures"))).absolutePath();
        }
        if (!probe.cdUp()) {
            break;
        }
    }
    return QString();
}

}  // namespace

class MediaProviderTest final : public QObject {
    Q_OBJECT

private slots:
    void cleanup() { miaopic_thumb_shutdown_all(); }

    void thumbAndPreviewProvidersDecodeAllFixtureFormats() {
        const QString fixturesDir = findFixturesDir();
        QVERIFY2(!fixturesDir.isEmpty(), "未能定位 v3/test-fixtures 目录");

        QTemporaryDir cacheDir;
        QVERIFY(cacheDir.isValid());

        miaopic::MediaRegistry registry;
        registry.setCacheRoot(cacheDir.path());

        QThreadPool pool;
        pool.setMaxThreadCount(4);

        miaopic::ThumbImageProvider thumbProvider(&registry, &pool);
        miaopic::PreviewImageProvider previewProvider(&registry, &pool);

        const QStringList files = {
            QStringLiteral("test.png"),     QStringLiteral("test.jpg"),
            QStringLiteral("test.svg"),     QStringLiteral("s1_rgb8.psd"),
            QStringLiteral("s2_cmyk8.psd"), QStringLiteral("s4_rgb16.psd"),
            QStringLiteral("s5_cmyk16.psd"),
        };

        for (const QString& file : files) {
            const QString key = QStringLiteral("fixture/") + file;
            const QString fullPath = QDir(fixturesDir).filePath(file);
            QVERIFY2(QFile::exists(fullPath), qPrintable(fullPath));
            registry.registerSource(key, fullPath, false);

            // 1) 缩略图冷解码
            {
                std::unique_ptr<QQuickImageResponse> resp(
                    thumbProvider.requestImageResponse(key + QStringLiteral("?rev=1"), QSize()));
                QSignalSpy spy(resp.get(), &QQuickImageResponse::finished);
                QVERIFY2(spy.wait(8000), qPrintable(file));
                QVERIFY2(resp->errorString().isEmpty(), qPrintable(resp->errorString()));

                std::unique_ptr<QQuickTextureFactory> factory(resp->textureFactory());
                QVERIFY(factory != nullptr);
                const QImage img = factory->image();
                QVERIFY(!img.isNull());
                QCOMPARE(img.depth(), 32);
                QCOMPARE(img.format(), QImage::Format_RGBA8888_Premultiplied);
                QVERIFY(!img.colorSpace().isValid() || img.colorSpace() == QColorSpace::SRgb);
                QVERIFY(img.width() > 0 && img.height() > 0);
            }

            // 2) 缩略图二次命中缓存
            {
                std::unique_ptr<QQuickImageResponse> resp(
                    thumbProvider.requestImageResponse(key + QStringLiteral("?rev=2"), QSize()));
                QSignalSpy spy(resp.get(), &QQuickImageResponse::finished);
                QVERIFY(spy.wait(5000));
                QVERIFY(resp->errorString().isEmpty());
                const auto st = registry.stateFor(key, QStringLiteral("thumb"));
                QCOMPARE(st.status, QStringLiteral("ready"));
                QVERIFY(st.fromCache);
            }

            // 3) 高清预览图
            {
                std::unique_ptr<QQuickImageResponse> resp(
                    previewProvider.requestImageResponse(key, QSize()));
                QSignalSpy spy(resp.get(), &QQuickImageResponse::finished);
                QVERIFY2(spy.wait(8000), qPrintable(file));
                QVERIFY2(resp->errorString().isEmpty(), qPrintable(resp->errorString()));

                std::unique_ptr<QQuickTextureFactory> factory(resp->textureFactory());
                QVERIFY(factory != nullptr);
                const QImage img = factory->image();
                QVERIFY(!img.isNull());
                QVERIFY(img.width() > 0 && img.height() > 0);
            }
        }

        pool.waitForDone(3000);
        miaopic_thumb_shutdown_all();
    }

    void uriQueryLazyUpgradeLodAndShortAlias() {
        const QString fixturesDir = findFixturesDir();
        QVERIFY2(!fixturesDir.isEmpty(), "未能定位 test-fixtures 目录");

        QTemporaryDir cacheDir;
        QVERIFY(cacheDir.isValid());

        miaopic::MediaRegistry registry;
        registry.setCacheRoot(cacheDir.path());
        registry.setThumbPolicy(0, 2, 384);

        QThreadPool pool;
        pool.setMaxThreadCount(2);
        miaopic::ThumbImageProvider thumbProvider(&registry, &pool);

        const QString psdPath = QDir(fixturesDir).filePath(QStringLiteral("s1_rgb8.psd"));
        QVERIFY(QFile::exists(psdPath));
        registry.registerSource(QStringLiteral("asset/psd_upgrade"), psdPath, false);

        // 1) 短别名 image://thumb/{asset_id}?tier=speed&bucket=384&v=1&prio=high
        {
            std::unique_ptr<QQuickImageResponse> resp(thumbProvider.requestImageResponse(
                QStringLiteral("psd_upgrade?tier=speed&bucket=384&v=1&prio=high"), QSize(384, 384)));
            QSignalSpy spy(resp.get(), &QQuickImageResponse::finished);
            QVERIFY(spy.wait(8000));
            QVERIFY2(resp->errorString().isEmpty(), qPrintable(resp->errorString()));
            std::unique_ptr<QQuickTextureFactory> factory(resp->textureFactory());
            QVERIFY(factory != nullptr);
            const QImage img = factory->image();
            QCOMPARE(img.format(), QImage::Format_RGBA8888_Premultiplied);
            const auto st = registry.stateFor(QStringLiteral("psd_upgrade"), QStringLiteral("thumb"));
            QCOMPARE(st.thumbBucket, 384);
            QCOMPARE(st.thumbTier, QStringLiteral("speed"));
        }

        // 2) 切换质量档高桶 -> 立即返回旧档占位或新档（零报错、零白屏），后台惰性升级
        registry.setThumbPolicy(1, 2, 768);
        {
            std::unique_ptr<QQuickImageResponse> resp(thumbProvider.requestImageResponse(
                QStringLiteral("psd_upgrade?tier=quality&bucket=768&v=1&prio=high"), QSize(768, 768)));
            QSignalSpy spy(resp.get(), &QQuickImageResponse::finished);
            QVERIFY(spy.wait(8000));
            QVERIFY2(resp->errorString().isEmpty(), qPrintable(resp->errorString()));
            std::unique_ptr<QQuickTextureFactory> factory(resp->textureFactory());
            QVERIFY(factory != nullptr);
            const QImage img = factory->image();
            QCOMPARE(img.format(), QImage::Format_RGBA8888_Premultiplied);
        }

        // 3) 质量档二段 LOD 临时高清请求（lod=1024）
        {
            std::unique_ptr<QQuickImageResponse> resp(thumbProvider.requestImageResponse(
                QStringLiteral("psd_upgrade?tier=quality&bucket=768&v=2&lod=1024&prio=high"),
                QSize(1024, 1024)));
            QSignalSpy spy(resp.get(), &QQuickImageResponse::finished);
            QVERIFY(spy.wait(8000));
            QVERIFY2(resp->errorString().isEmpty(), qPrintable(resp->errorString()));
            std::unique_ptr<QQuickTextureFactory> factory(resp->textureFactory());
            QVERIFY(factory != nullptr);
            QCOMPARE(factory->image().format(), QImage::Format_RGBA8888_Premultiplied);
        }

        // 4) 高速滚动 cacheOnly=1：已缓存项秒出图，未缓存项快速跳过且不触发重型原图解码
        {
            std::unique_ptr<QQuickImageResponse> hitResp(thumbProvider.requestImageResponse(
                QStringLiteral("psd_upgrade?tier=quality&bucket=768&v=3&prio=high&cacheOnly=1"),
                QSize()));
            QSignalSpy hitSpy(hitResp.get(), &QQuickImageResponse::finished);
            QVERIFY(hitSpy.wait(5000));
            QVERIFY2(hitResp->errorString().isEmpty(), qPrintable(hitResp->errorString()));
            std::unique_ptr<QQuickTextureFactory> factory(hitResp->textureFactory());
            QVERIFY(factory != nullptr);
            QVERIFY(!factory->image().isNull());

            registry.registerSource(QStringLiteral("asset/uncached_fast"), psdPath, false);
            std::unique_ptr<QQuickImageResponse> missResp(thumbProvider.requestImageResponse(
                QStringLiteral("uncached_fast?tier=quality&bucket=768&v=1&prio=high&cacheOnly=1"),
                QSize()));
            QSignalSpy missSpy(missResp.get(), &QQuickImageResponse::finished);
            QVERIFY(missSpy.wait(3000));
            QVERIFY(!missResp->errorString().isEmpty());
            QVERIFY(missResp->textureFactory() == nullptr);
        }

        // 5) 离散显示边长 edge=512 缩放 + 极端长图缓存 WebP 短边保护 + prewarm 窗口 + 兼容 LRU 复用
        {
            const QString tallPath = cacheDir.filePath(QStringLiteral("tall_banner.png"));
            QImage tallImg(600, 2400, QImage::Format_RGBA8888);
            tallImg.fill(QColor(48, 162, 232));
            QVERIFY(tallImg.save(tallPath, "PNG"));
            registry.registerSource(QStringLiteral("asset/tall_edge"), tallPath, false);

            // 首次生成 768 像素桶 SSD WebP
            std::unique_ptr<QQuickImageResponse> firstResp(thumbProvider.requestImageResponse(
                QStringLiteral("tall_edge?tier=quality&bucket=768&v=1&prio=high"), QSize()));
            QSignalSpy firstSpy(firstResp.get(), &QQuickImageResponse::finished);
            QVERIFY(firstSpy.wait(8000));
            QVERIFY2(firstResp->errorString().isEmpty(), qPrintable(firstResp->errorString()));

            // 清空内存 LRU 后通过 prewarm_cached_batch(requestedEdge=512, Medium, replaceGroup=2) 预热 SSD 缓存
            miaopic_ffi_result_free(miaopic_thumb_trim_memory(cacheDir.path().toUtf8().constData(), 0));
            const QByteArray prewarmJson = QByteArrayLiteral(
                R"({"bucket":768,"tier":1,"displayTier":2,"requestedEdge":512,"priority":1,"replaceGroup":2,"maxItems":48,"items":[{"assetId":"asset/tall_edge"}]})");
            miaopic_ffi_result_free(miaopic_thumb_prewarm_cached_batch(
                cacheDir.path().toUtf8().constData(), prewarmJson.constData()));

            // 请求 edge=512：缓存 WebP 缩放必须保护极端长图短边清晰度（>= 360px）且返回预乘 Alpha
            std::unique_ptr<QQuickImageResponse> edgeResp(thumbProvider.requestImageResponse(
                QStringLiteral("tall_edge?tier=quality&bucket=768&v=1&prio=high&edge=512&cacheOnly=1"),
                QSize()));
            QSignalSpy edgeSpy(edgeResp.get(), &QQuickImageResponse::finished);
            QVERIFY(edgeSpy.wait(5000));
            QVERIFY2(edgeResp->errorString().isEmpty(), qPrintable(edgeResp->errorString()));
            std::unique_ptr<QQuickTextureFactory> edgeFactory(edgeResp->textureFactory());
            QVERIFY(edgeFactory != nullptr);
            const QImage edgeImg = edgeFactory->image();
            QCOMPARE(edgeImg.format(), QImage::Format_RGBA8888_Premultiplied);
            QVERIFY2(edgeImg.width() >= 360,
                     qPrintable(QStringLiteral("Expected tall portrait short edge >= 360, got %1x%2")
                                    .arg(edgeImg.width())
                                    .arg(edgeImg.height())));

            // 文件夹封面/详情面板请求 (edge=384, memOnly=1) 沿用活跃桶并在内存中 0ms 兼容命中 (768, quality, edge=512)
            registry.registerSource(QStringLiteral("folder-preview/tall_edge"), tallPath, false);
            std::unique_ptr<QQuickImageResponse> compatResp(thumbProvider.requestImageResponse(
                QStringLiteral("folder-preview/tall_edge?edge=384&memOnly=1"), QSize()));
            QSignalSpy compatSpy(compatResp.get(), &QQuickImageResponse::finished);
            QVERIFY(compatSpy.wait(3000));
            QVERIFY2(compatResp->errorString().isEmpty(), qPrintable(compatResp->errorString()));
            std::unique_ptr<QQuickTextureFactory> compatFactory(compatResp->textureFactory());
            QVERIFY(compatFactory != nullptr);
            QCOMPARE(compatFactory->image().width(), edgeImg.width());

            // 6) 次级视图冷加载仅传 edge=384（不传 bucket=384）：磁盘应直接按活跃 768/quality 落盘，零 384 桶污染
            const QString secPath = cacheDir.filePath(QStringLiteral("secondary_cover.png"));
            QImage secImg(1600, 1200, QImage::Format_RGBA8888);
            secImg.fill(QColor(180, 110, 60));
            QVERIFY(secImg.save(secPath, "PNG"));
            registry.registerSource(QStringLiteral("asset/sec_cover"), secPath, false);
            std::unique_ptr<QQuickImageResponse> secResp(thumbProvider.requestImageResponse(
                QStringLiteral("sec_cover?edge=384&prio=med"), QSize(384, 384)));
            QSignalSpy secSpy(secResp.get(), &QQuickImageResponse::finished);
            QVERIFY(secSpy.wait(8000));
            QVERIFY2(secResp->errorString().isEmpty(), qPrintable(secResp->errorString()));
            std::unique_ptr<QQuickTextureFactory> secFactory(secResp->textureFactory());
            QVERIFY(secFactory != nullptr);
            QVERIFY(secFactory->image().width() <= 400);
            const auto secSt = registry.stateFor(QStringLiteral("sec_cover"), QStringLiteral("thumb"));
            QCOMPARE(secSt.thumbBucket, 768);
            QCOMPARE(secSt.thumbTier, QStringLiteral("quality"));
        }

        pool.waitForDone(3000);
        miaopic_thumb_shutdown_all();
    }

    void offlineCorruptAndCancelStatesReportCleanly() {
        QTemporaryDir cacheDir;
        QVERIFY(cacheDir.isValid());

        miaopic::MediaRegistry registry;
        registry.setCacheRoot(cacheDir.path());

        QThreadPool pool;
        pool.setMaxThreadCount(2);
        miaopic::ThumbImageProvider thumbProvider(&registry, &pool);

        // 1) 离线卷
        const QString offlineKey = QStringLiteral("probe/offline");
        registry.registerSource(offlineKey, QStringLiteral("Z:/missing-vol/a.png"), true);
        {
            std::unique_ptr<QQuickImageResponse> resp(
                thumbProvider.requestImageResponse(offlineKey, QSize()));
            QSignalSpy spy(resp.get(), &QQuickImageResponse::finished);
            QVERIFY(spy.wait(3000));
            QVERIFY(resp->errorString().contains(QStringLiteral("ERR_VOLUME_OFFLINE")));
            QVERIFY(resp->textureFactory() == nullptr);
            QCOMPARE(registry.stateFor(offlineKey, QStringLiteral("thumb")).status,
                     QStringLiteral("offline"));
        }

        // 2) 损坏文件
        const QString badPath = cacheDir.filePath(QStringLiteral("corrupt.png"));
        {
            QFile f(badPath);
            QVERIFY(f.open(QIODevice::WriteOnly));
            f.write("\x89PNG\r\n\x1a\nBROKEN");
        }
        const QString badKey = QStringLiteral("probe/corrupt");
        registry.registerSource(badKey, badPath, false);
        {
            std::unique_ptr<QQuickImageResponse> resp(
                thumbProvider.requestImageResponse(badKey, QSize()));
            QSignalSpy spy(resp.get(), &QQuickImageResponse::finished);
            QVERIFY(spy.wait(3000));
            QVERIFY(resp->errorString().contains(QStringLiteral("ERR_DECODE_FAILED")));
            QCOMPARE(registry.stateFor(badKey, QStringLiteral("thumb")).status,
                     QStringLiteral("corrupt"));
        }

        // 3) 立即取消不崩溃、不挂死
        const QString fixturesDir = findFixturesDir();
        if (!fixturesDir.isEmpty()) {
            const QString psdKey = QStringLiteral("probe/cancel_psd");
            registry.registerSource(psdKey, QDir(fixturesDir).filePath(QStringLiteral("s5_cmyk16.psd")),
                                    false);
            std::unique_ptr<QQuickImageResponse> resp(
                thumbProvider.requestImageResponse(psdKey, QSize()));
            resp->cancel();
            QSignalSpy spy(resp.get(), &QQuickImageResponse::finished);
            QVERIFY(spy.wait(5000));
        }

        pool.waitForDone(3000);
        miaopic_thumb_shutdown_all();
    }

    void sharedRegistryStateSurvivesOwnerDestruction() {
        std::shared_ptr<miaopic::MediaRegistryState> shared;
        {
            miaopic::MediaRegistry tempReg;
            tempReg.setCacheRoot(QStringLiteral("C:/tmp-cache"));
            shared = tempReg.sharedState();
            QVERIFY(shared != nullptr);
            QVERIFY(shared->isAlive());
        }
        QVERIFY(!shared->isAlive());
        // 宿主已销毁后，后台线程继续写入状态与通知不得崩溃
        miaopic::MediaLoadState st;
        st.status = QStringLiteral("ready");
        shared->updateState(QStringLiteral("asset/gone"), QStringLiteral("thumb"), st);
        shared->notifyThumbUpgraded(QStringLiteral("asset/gone"), 512, QStringLiteral("quality"));
        shared->finishSdrPreview(QStringLiteral("asset/gone|2560"), 1, QImage(), st, QString());
        shared->finishHdrPreview(QStringLiteral("gone|2560|0"), 2, false, {}, QString());
        QCoreApplication::processEvents();
        QCOMPARE(shared->stateFor(QStringLiteral("asset/gone"), QStringLiteral("thumb")).status,
                 QStringLiteral("ready"));
    }

    void phase2TrackBCmykSampleLutAndVirtualTiling() {
        const QString fixturesDir = findFixturesDir();
        QVERIFY2(!fixturesDir.isEmpty(), "未能定位 v3/test-fixtures 目录");

        // 1) 轨 B Linear Display P3 FP16 + 原始 CMYK 油墨吸管（s2_cmyk8.psd & s5_cmyk16.psd）
        for (const QString& name : {QStringLiteral("s2_cmyk8.psd"), QStringLiteral("s5_cmyk16.psd")}) {
            const QByteArray pathUtf8 = QDir(fixturesDir).filePath(name).toUtf8();
            MiaoFfiHdrImageResult hdr =
                miaopic_media_resolve_hdr_preview(pathUtf8.constData(), 2560, false);
            QCOMPARE(hdr.status.code, MiaoFfiErrorCode_Ok);
            QCOMPARE(hdr.color_space, static_cast<uint8_t>(1));  // LinearDisplayP3
            QVERIFY(hdr.rgba16f_ptr != nullptr && hdr.rgba16f_len > 0);
            miaopic_ffi_hdr_image_result_free(hdr);

            MiaoFfiResult sampleRes =
                miaopic_media_sample_source_pixel(pathUtf8.constData(), 0.5, 0.5);
            QCOMPARE(sampleRes.code, MiaoFfiErrorCode_Ok);
            const QJsonObject obj =
                QJsonDocument::fromJson(QByteArray(sampleRes.payload_json)).object();
            miaopic_ffi_result_free(sampleRes);
            QVERIFY2(obj.value(QStringLiteral("hasCmyk")).toBool(), qPrintable(name));
            QCOMPARE(obj.value(QStringLiteral("colorMode")).toString(), QStringLiteral("CMYK"));
            QVERIFY(obj.value(QStringLiteral("hex")).toString().startsWith(QLatin1Char('#')));
        }
        miaopic_media_clear_sample_cache();

        // 2) 画布 33×33×33 RGBA16F 3D LUT FFI 零拷贝构建
        MiaoFfiLut3DResult lut = miaopic_color_build_canvas_lut_3d(nullptr, nullptr, 0, false);
        QCOMPARE(lut.status.code, MiaoFfiErrorCode_Ok);
        QCOMPARE(lut.grid_size, 33u);
        QCOMPARE(lut.data_len, static_cast<size_t>(33 * 33 * 33 * 4));
        QVERIFY(lut.data_ptr != nullptr && lut.arc_ctx != nullptr);
        miaopic_ffi_lut3d_result_free(lut);

        // 3) 128×18000 超长条 PNG 虚拟瓦片鸟瞰 + 分块解码
        QTemporaryDir tmpDir;
        QVERIFY(tmpDir.isValid());
        const QString tallPath = tmpDir.filePath(QStringLiteral("tall_strip.png"));
        {
            QImage tall(128, 18000, QImage::Format_RGB888);
            tall.fill(QColor(220, 40, 50));
            for (int y = 2048; y < 4096; ++y) {
                uchar* line = tall.scanLine(y);
                for (int x = 0; x < 128; ++x) {
                    line[x * 3] = 40;
                    line[x * 3 + 1] = 200;
                    line[x * 3 + 2] = 60;
                }
            }
            QVERIFY(tall.save(tallPath, "PNG"));
        }
        const QByteArray tallUtf8 = tallPath.toUtf8();
        MiaoFfiResult probe = miaopic_media_probe_tile_info(tallUtf8.constData());
        QCOMPARE(probe.code, MiaoFfiErrorCode_Ok);
        const QJsonObject pObj = QJsonDocument::fromJson(QByteArray(probe.payload_json)).object();
        miaopic_ffi_result_free(probe);
        QVERIFY(pObj.value(QStringLiteral("needsTiling")).toBool());
        QCOMPARE(pObj.value(QStringLiteral("width")).toInt(), 128);
        QCOMPARE(pObj.value(QStringLiteral("height")).toInt(), 18000);
        QCOMPARE(pObj.value(QStringLiteral("rows")).toInt(), 9);

        MiaoFfiImageResult ov = miaopic_media_decode_overview(0, tallUtf8.constData(), 2048);
        QCOMPARE(ov.status.code, MiaoFfiErrorCode_Ok);
        QCOMPARE(ov.height, 2048u);
        miaopic_ffi_image_result_free(ov);

        MiaoFfiImageResult t1 = miaopic_media_decode_tile(0, tallUtf8.constData(), 0, 1, 2048);
        QCOMPARE(t1.status.code, MiaoFfiErrorCode_Ok);
        QCOMPARE(t1.width, 128u);
        QCOMPARE(t1.height, 2048u);
        QVERIFY(t1.rgba_ptr != nullptr);
        QCOMPARE(t1.rgba_ptr[0], static_cast<uint8_t>(40));
        QCOMPARE(t1.rgba_ptr[1], static_cast<uint8_t>(200));
        QCOMPARE(t1.rgba_ptr[2], static_cast<uint8_t>(60));
        miaopic_ffi_image_result_free(t1);
        miaopic_media_clear_tile_cache();
    }

    void phase3PdfQoiAndStreamingAnimationAbi() {
        QTemporaryDir tmpDir;
        QVERIFY(tmpDir.isValid());
        const QString cacheDir = tmpDir.filePath(QStringLiteral("cache"));

        // 1) 纯 Rust hayro PDF 渲染经 FFI 直出验证
        const QString pdfPath = tmpDir.filePath(QStringLiteral("red.pdf"));
        {
            const QByteArray stream("0 0 1 rg 0 0 100 100 re f\n");
            QByteArray pdf("%PDF-1.4\n");
            QList<int> offs{0};
            auto pushObj = [&](const QByteArray& body) {
                offs.push_back(pdf.size());
                pdf.append(body);
            };
            pushObj("1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
            pushObj("2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n");
            pushObj("3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R >>\nendobj\n");
            pushObj(QByteArray("4 0 obj\n<< /Length ") + QByteArray::number(stream.size()) +
                    " >>\nstream\n" + stream + "endstream\nendobj\n");
            const int xref = pdf.size();
            pdf.append("xref\n0 " + QByteArray::number(offs.size()) + "\n0000000000 65535 f \n");
            for (int i = 1; i < offs.size(); ++i) {
                pdf.append(QStringLiteral("%1 00000 n \n").arg(offs[i], 10, 10, QLatin1Char('0')).toLatin1());
            }
            pdf.append("trailer\n<< /Size " + QByteArray::number(offs.size()) +
                       " /Root 1 0 R >>\nstartxref\n" + QByteArray::number(xref) + "\n%%EOF\n");
            QFile f(pdfPath);
            QVERIFY(f.open(QIODevice::WriteOnly));
            f.write(pdf);
        }
        const QByteArray pdfUtf8 = pdfPath.toUtf8();
        const QByteArray cacheUtf8 = cacheDir.toUtf8();
        MiaoFfiImageResult pdfRes = miaopic_media_resolve_preview_fast(
            0, pdfUtf8.constData(), cacheUtf8.constData(), nullptr, 128);
        QCOMPARE(pdfRes.status.code, MiaoFfiErrorCode_Ok);
        QCOMPARE(pdfRes.width, 128u);
        QCOMPARE(pdfRes.height, 128u);
        QVERIFY(pdfRes.rgba_ptr != nullptr);
        const size_t mid = (64 * 128 + 64) * 4;
        QVERIFY(pdfRes.rgba_ptr[mid + 2] > 200 && pdfRes.rgba_ptr[mid] < 30);
        miaopic_ffi_image_result_free(pdfRes);

        // 2) 流式双缓冲动图 C ABI（probe / open / next_frame / reset / close）
        const QString gifPath = tmpDir.filePath(QStringLiteral("two_frames.gif"));
        {
            // 合法最小 2 帧 1×1 GIF89a（帧 0 红色 50ms，帧 1 蓝色 80ms）
            const unsigned char gifBytes[] = {
                'G','I','F','8','9','a', 1,0, 1,0, 0x80, 0, 0,
                255,0,0, 0,0,255,
                0x21,0xFF,11,'N','E','T','S','C','A','P','E','2','.','0', 3,1,0,0, 0,
                0x21,0xF9,4, 0x04, 5,0, 0, 0,
                0x2C, 0,0, 0,0, 1,0, 1,0, 0, 2, 2, 0x44, 0x01, 0,
                0x21,0xF9,4, 0x04, 8,0, 0, 0,
                0x2C, 0,0, 0,0, 1,0, 1,0, 0, 2, 2, 0x4C, 0x01, 0,
                0x3B
            };
            QFile f(gifPath);
            QVERIFY(f.open(QIODevice::WriteOnly));
            f.write(reinterpret_cast<const char*>(gifBytes), sizeof(gifBytes));
        }
        const QByteArray gifUtf8 = gifPath.toUtf8();
        MiaoFfiResult ap = miaopic_anim_probe(gifUtf8.constData());
        QCOMPARE(ap.code, MiaoFfiErrorCode_Ok);
        const QJsonObject apObj = QJsonDocument::fromJson(QByteArray(ap.payload_json)).object();
        miaopic_ffi_result_free(ap);
        QVERIFY(apObj.value(QStringLiteral("animated")).toBool());

        MiaoAnimHandle* handle = nullptr;
        MiaoFfiResult openRes = miaopic_anim_open(gifUtf8.constData(), 0, &handle);
        QCOMPARE(openRes.code, MiaoFfiErrorCode_Ok);
        QVERIFY(handle != nullptr);
        miaopic_ffi_result_free(openRes);

        MiaoFfiAnimFrameResult f0 = miaopic_anim_next_frame(handle);
        QCOMPARE(f0.status.code, MiaoFfiErrorCode_Ok);
        QVERIFY(!f0.is_eof && f0.rgba_ptr != nullptr);
        QCOMPARE(f0.delay_ms, 50u);
        QCOMPARE(f0.rgba_ptr[0], static_cast<uint8_t>(255));
        miaopic_ffi_anim_frame_free(f0);

        MiaoFfiAnimFrameResult f1 = miaopic_anim_next_frame(handle);
        QCOMPARE(f1.status.code, MiaoFfiErrorCode_Ok);
        QVERIFY(!f1.is_eof && f1.rgba_ptr != nullptr);
        QCOMPARE(f1.delay_ms, 80u);
        QCOMPARE(f1.rgba_ptr[2], static_cast<uint8_t>(255));
        miaopic_ffi_anim_frame_free(f1);

        MiaoFfiAnimFrameResult eof = miaopic_anim_next_frame(handle);
        QCOMPARE(eof.status.code, MiaoFfiErrorCode_Ok);
        QVERIFY(eof.is_eof);
        miaopic_ffi_anim_frame_free(eof);

        MiaoFfiResult rst = miaopic_anim_reset(handle);
        QCOMPARE(rst.code, MiaoFfiErrorCode_Ok);
        miaopic_ffi_result_free(rst);

        MiaoFfiAnimFrameResult f0Again = miaopic_anim_next_frame(handle);
        QCOMPARE(f0Again.status.code, MiaoFfiErrorCode_Ok);
        QCOMPARE(f0Again.frame_index, 0u);
        miaopic_ffi_anim_frame_free(f0Again);

        miaopic_anim_close(handle);
    }

    void phase4UltraHdrDualTextureFfiAndUniformLayout() {
        // 1) 验证 224 字节 std140 UBO 布局与 GainMap / BT.2390 Uniform 计算
        static_assert(sizeof(miaopic::HdrUniformBlock) == 224, "HdrUniformBlock 必须严格 224B");
        miaopic::HdrUniformBlock ubo{};
        miaopic::GainMapShaderParams gm;
        gm.basePrimaries = 1;  // Display P3
        gm.gainMapMin = {0.0f, 0.0f, 0.0f};
        gm.gainMapMax = {2.5f, 2.5f, 2.5f};
        gm.gamma = {1.0f, 1.0f, 1.0f};
        gm.hdrCapacityMin = 0.0f;
        gm.hdrCapacityMax = 2.5f;
        ubo.hdrOutputMode = 1;
        ubo.hdrHeadroom = 4.0f;
        ubo.maxNits = 1000.0f;
        miaopic::fillGainMapUniforms(ubo, true, gm);
        miaopic::fillBt2390Uniforms(ubo);
        QCOMPARE(ubo.inputMode, 1);
        QCOMPARE(ubo.basePrimaries, 1);
        QCOMPARE(ubo.gainMapMax[0], 2.5f);
        QCOMPARE(ubo.gainMapMax[3], 2.5f);
        QVERIFY(ubo.btHeadroom >= 3.99f);

        // 2) 构造合法 UltraHDR JPEG（主图 JPEG + XMP hdrgm APP1 + 副图 GainMap JPEG）
        // 验证 FFI 零 CPU 合成双纹理快路径：has_gain_map_dual == true 且 rgba16f_ptr == nullptr
        QTemporaryDir tmpDir;
        QVERIFY(tmpDir.isValid());
        const QString baseJpg = tmpDir.filePath(QStringLiteral("base.jpg"));
        const QString gmJpg = tmpDir.filePath(QStringLiteral("gm.jpg"));
        QImage baseImg(16, 16, QImage::Format_RGB888);
        baseImg.fill(QColor(160, 140, 120));
        QVERIFY(baseImg.save(baseJpg, "JPG", 92));
        QImage gmImg(8, 8, QImage::Format_Grayscale8);
        gmImg.fill(220);
        QVERIFY(gmImg.save(gmJpg, "JPG", 90));

        QFile bf(baseJpg), gf(gmJpg);
        QVERIFY(bf.open(QIODevice::ReadOnly) && gf.open(QIODevice::ReadOnly));
        const QByteArray baseBytes = bf.readAll();
        const QByteArray gmBytes = gf.readAll();
        QVERIFY(baseBytes.size() > 4 && gmBytes.size() > 4);

        const QByteArray xmpPrefix("http://ns.adobe.com/xap/1.0/\0", 29);
        const QByteArray xmpXml(
            "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF "
            "xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description "
            "xmlns:hdrgm=\"http://ns.adobe.com/hdr-gain-map/1.0/\" hdrgm:Version=\"1.0\" "
            "hdrgm:GainMapMin=\"0.0\" hdrgm:GainMapMax=\"2.0\" hdrgm:Gamma=\"1.0\" "
            "hdrgm:OffsetSDR=\"0.015625\" hdrgm:OffsetHDR=\"0.015625\" "
            "hdrgm:HDRCapacityMax=\"2.0\"/></rdf:RDF></x:xmpmeta>");
        const QByteArray app1Body = xmpPrefix + xmpXml;
        const uint16_t segLen = static_cast<uint16_t>(app1Body.size() + 2);

        QByteArray uhdr;
        uhdr.append(baseBytes.left(2));
        uhdr.append('\xFF');
        uhdr.append('\xE1');
        uhdr.append(static_cast<char>((segLen >> 8) & 0xFF));
        uhdr.append(static_cast<char>(segLen & 0xFF));
        uhdr.append(app1Body);
        uhdr.append(baseBytes.mid(2));
        uhdr.append(gmBytes);

        const QString uhdrPath = tmpDir.filePath(QStringLiteral("test_uhdr.jpg"));
        {
            QFile uf(uhdrPath);
            QVERIFY(uf.open(QIODevice::WriteOnly));
            uf.write(uhdr);
        }

        const QByteArray pathUtf8 = uhdrPath.toUtf8();
        MiaoFfiHdrImageResult res = miaopic_media_resolve_hdr_preview(pathUtf8.constData(), 0, false);
        QCOMPARE(res.status.code, MiaoFfiErrorCode_Ok);
        QVERIFY(res.is_hdr);
        QVERIFY(res.has_gain_map_dual);
        QCOMPARE(res.rgba16f_ptr, nullptr);  // 零 CPU 浮点合成！
        QVERIFY(res.base_rgba8_ptr != nullptr);
        QCOMPARE(res.width, 16u);
        QCOMPARE(res.height, 16u);
        QCOMPARE(res.base_rgba8_len, static_cast<size_t>(16 * 16 * 4));
        QVERIFY(res.gainmap_rgba8_ptr != nullptr);
        QCOMPARE(res.gainmap_width, 8u);
        QCOMPARE(res.gainmap_height, 8u);
        QCOMPARE(res.gainmap_rgba8_len, static_cast<size_t>(8 * 8 * 4));
        QVERIFY(std::abs(res.gain_map_max[0] - 2.0f) < 0.01f);
        miaopic_ffi_hdr_image_result_free(res);
    }

    void phase5L3DynamicCodecFfiAndReferenceDll() {
        // 1) 定位已构建的 miaopic_codec_reference.dll 并通过 FFI 注册到 L3 宿主
        QString refDllPath;
        QDir probe(QCoreApplication::applicationDirPath());
        for (int depth = 0; depth < 8 && refDllPath.isEmpty(); ++depth) {
            for (const char* rel : {"target/debug/miaopic_codec_reference.dll",
                                    "target/release/miaopic_codec_reference.dll",
                                    "codecs-l3-dev/miaopic_codec_reference.dll"}) {
                const QString cand = probe.filePath(QLatin1String(rel));
                if (QFileInfo::exists(cand)) {
                    refDllPath = QFileInfo(cand).absoluteFilePath();
                    break;
                }
            }
            if (!probe.cdUp()) break;
        }
        QVERIFY2(!refDllPath.isEmpty(), "未找到已构建的 miaopic_codec_reference.dll");

        QTemporaryDir tmpDir;
        QVERIFY(tmpDir.isValid());
        const QString l3Dir = tmpDir.filePath(QStringLiteral("codecs-l3"));
        QVERIFY(QDir().mkpath(l3Dir));
        const QString copiedDll = QDir(l3Dir).filePath(QStringLiteral("miaopic_codec_reference.dll"));
        QVERIFY(QFile::copy(refDllPath, copiedDll));

        const QByteArray dirUtf8 = QDir::toNativeSeparators(l3Dir).toUtf8();
        MiaoFfiResult regRes = miaopic_media_register_l3_dir(dirUtf8.constData());
        QCOMPARE(regRes.code, MiaoFfiErrorCode_Ok);
        miaopic_ffi_result_free(regRes);

        MiaoFfiResult listRes = miaopic_media_list_l3_codecs();
        QCOMPARE(listRes.code, MiaoFfiErrorCode_Ok);
        const QJsonObject statusObj =
            QJsonDocument::fromJson(QByteArray(listRes.payload_json)).object();
        miaopic_ffi_result_free(listRes);
        QCOMPARE(statusObj.value(QStringLiteral("abiVersion")).toInt(), 2);
        const QJsonArray codecs = statusObj.value(QStringLiteral("codecs")).toArray();
        bool foundRef = false;
        for (const QJsonValue& v : codecs) {
            const QJsonObject c = v.toObject();
            if (c.value(QStringLiteral("name")).toString() == QStringLiteral("miaopic-codec-tga-dds")) {
                foundRef = true;
                QVERIFY(c.value(QStringLiteral("resident")).toBool());
                QCOMPARE(c.value(QStringLiteral("spdxLicense")).toString(),
                         QStringLiteral("GPL-3.0-or-later"));
            }
        }
        QVERIFY2(foundRef, "FFI L3 清单中应包含已常驻的 miaopic-codec-tga-dds");

        // 2) 构造 8x8 纯红不透明 TGA，经 miaopic_media_resolve_preview_fast 走 L3 动态插件直出
        const QString tgaPath = tmpDir.filePath(QStringLiteral("l3_red.tga"));
        {
            QByteArray tga(18 + 8 * 8 * 4, '\0');
            tga[2] = 2;   // uncompressed true-color
            tga[12] = 8;  // width = 8
            tga[14] = 8;  // height = 8
            tga[16] = 32; // 32-bit BGRA
            tga[17] = 0x28;
            for (int i = 0; i < 64; ++i) {
                const int off = 18 + i * 4;
                tga[off + 0] = static_cast<char>(20);   // B
                tga[off + 1] = static_cast<char>(40);   // G
                tga[off + 2] = static_cast<char>(230);  // R
                tga[off + 3] = static_cast<char>(255);  // A
            }
            QFile f(tgaPath);
            QVERIFY(f.open(QIODevice::WriteOnly));
            f.write(tga);
        }
        const QByteArray tgaUtf8 = tgaPath.toUtf8();
        const QByteArray cacheUtf8 = tmpDir.filePath(QStringLiteral("cache")).toUtf8();
        MiaoFfiImageResult img = miaopic_media_resolve_preview_fast(
            0, tgaUtf8.constData(), cacheUtf8.constData(), nullptr, 128);
        QCOMPARE(img.status.code, MiaoFfiErrorCode_Ok);
        QCOMPARE(img.width, 8u);
        QCOMPARE(img.height, 8u);
        QVERIFY(img.rgba_ptr != nullptr);
        QCOMPARE(img.rgba_ptr[0], static_cast<uint8_t>(230));
        QCOMPARE(img.rgba_ptr[1], static_cast<uint8_t>(40));
        QCOMPARE(img.rgba_ptr[2], static_cast<uint8_t>(20));
        QCOMPARE(img.rgba_ptr[3], static_cast<uint8_t>(255));
        miaopic_ffi_image_result_free(img);
    }

    void combinedPreviewCacheEnforcesCrossPipelineCeiling() {
        miaopic::MediaRegistry reg;
        // 1) 插入 2 张 28MB SDR 预览（合计 ~56MB，均命中 64MB 单池预算）
        QImage sdr1(2560, 2730, QImage::Format_RGBA8888_Premultiplied);
        sdr1.fill(Qt::red);
        QImage sdr2(2560, 2730, QImage::Format_RGBA8888_Premultiplied);
        sdr2.fill(Qt::blue);
        reg.storePreviewImage(QStringLiteral("asset/s1"), sdr1);
        reg.storePreviewImage(QStringLiteral("asset/s2"), sdr2);
        QVERIFY(reg.hasPreviewImage(QStringLiteral("asset/s1")));
        QVERIFY(reg.hasPreviewImage(QStringLiteral("asset/s2")));
        QVERIFY(reg.previewCacheBytes() > 50LL * 1024 * 1024);

        // 2) 通过真实 FFI 解码 2560×1800 线性 RGBA16F（~36.8MB）并存入两份 HDR 键（~73.7MB）：
        //    总组合占用必须严格约束在 96MB 以内，自动淘汰旧 SDR 条目避免 64+96=160MB 叠加常驻
        QTemporaryDir tmpDir;
        QVERIFY(tmpDir.isValid());
        const QString bigPng = tmpDir.filePath(QStringLiteral("hdr_cap_test.png"));
        QImage srcImg(2560, 1800, QImage::Format_RGBA8888);
        srcImg.fill(QColor(80, 140, 200));
        QVERIFY(srcImg.save(bigPng, "PNG"));

        miaopic::HdrPreviewEntry e1;
        QString err;
        QVERIFY2(miaopic::decodeHdrEntrySync(bigPng, 2560, false, 0, e1, err), qPrintable(err));
        reg.storeHdrPreview(QStringLiteral("hdr/1"), e1);
        reg.storeHdrPreview(QStringLiteral("hdr/2"), e1);

        QVERIFY(reg.hdrPreviewCacheBytes() > 60LL * 1024 * 1024);
        QVERIFY2(reg.previewCacheBytes() + reg.hdrPreviewCacheBytes() <= 96LL * 1024 * 1024,
                 "SDR + HDR 预览缓存组合占用必须严格 <= 96MB");
        QVERIFY(!reg.hasPreviewImage(QStringLiteral("asset/s1")));
        QVERIFY(!reg.hasPreviewImage(QStringLiteral("asset/s2")));

        reg.clearPreviewCache();
        QCOMPARE(reg.previewCacheBytes(), 0LL);
        QCOMPARE(reg.hdrPreviewCacheBytes(), 0LL);
    }

    void responseDeliversOnOwnerWorkerThreadAndSurvivesConcurrentDestruction() {
        const QString fixturesDir = findFixturesDir();
        QVERIFY2(!fixturesDir.isEmpty(), "未能定位 v3/test-fixtures 目录");

        QTemporaryDir cacheDir;
        QVERIFY(cacheDir.isValid());

        miaopic::MediaRegistry registry;
        registry.setCacheRoot(cacheDir.path());
        const QStringList files = {
            QStringLiteral("test.png"),
            QStringLiteral("test.jpg"),
            QStringLiteral("test.svg"),
        };
        for (const QString& f : files) {
            registry.registerSource(QStringLiteral("worker/") + f, QDir(fixturesDir).filePath(f),
                                    false);
        }

        QThreadPool pool;
        pool.setMaxThreadCount(4);
        miaopic::ThumbImageProvider thumbProvider(&registry, &pool);
        miaopic::PreviewImageProvider previewProvider(&registry, &pool);

        // 模拟 Qt Quick QQuickPixmapReader 独立工作线程持有 MediaImageResponse 的真实线程亲和模型
        QThread ownerThread;
        ownerThread.start();
        QObject* workerAnchor = new QObject();
        workerAnchor->moveToThread(&ownerThread);
        struct OwnerThreadGuard {
            QThread& thread;
            QObject* anchor;
            QThreadPool& pool;
            ~OwnerThreadGuard() {
                if (thread.isRunning()) {
                    if (anchor) {
                        QMetaObject::invokeMethod(
                            anchor, [a = anchor]() { delete a; }, Qt::BlockingQueuedConnection);
                    }
                    thread.quit();
                    thread.wait(5000);
                }
                pool.waitForDone(5000);
            }
        } threadGuard{ownerThread, workerAnchor, pool};

        // 1) 验证冷缩略图、热内存命中缩略图与高清预览均直接在 ownerThread 上触发 finished()，
        //    绝不绕道 GUI 主线程产生跨线程 QPointer TOCTOU UAF
        auto runSingleOnOwner = [&](miaopic::MediaImageProvider& provider, const QString& id) {
            struct SingleResult {
                std::atomic<bool> done{false};
                std::atomic<bool> onOwnerThread{false};
                std::atomic<bool> imageValid{false};
                QString errCopy;
            };
            auto res = std::make_shared<SingleResult>();
            QMetaObject::invokeMethod(
                workerAnchor,
                [&provider, &ownerThread, id, res]() {
                    auto* resp = provider.requestImageResponse(id, QSize());
                    QObject::connect(
                        resp, &QQuickImageResponse::finished, resp,
                        [resp, &ownerThread, res]() {
                            res->onOwnerThread.store(QThread::currentThread() == &ownerThread,
                                                     std::memory_order_release);
                            res->errCopy = resp->errorString();
                            if (res->errCopy.isEmpty()) {
                                std::unique_ptr<QQuickTextureFactory> fac(resp->textureFactory());
                                res->imageValid.store(fac && !fac->image().isNull(),
                                                      std::memory_order_release);
                            }
                            resp->deleteLater();
                            res->done.store(true, std::memory_order_release);
                        },
                        Qt::DirectConnection);
                },
                Qt::QueuedConnection);
            QVERIFY2(QTest::qWaitFor([res]() { return res->done.load(std::memory_order_acquire); },
                                     8000),
                     qPrintable(id));
            QVERIFY2(res->onOwnerThread.load(std::memory_order_acquire),
                     "finished() 必须在响应对象所属工作线程（而非 GUI 主线程）触发");
            QVERIFY2(res->errCopy.isEmpty(), qPrintable(res->errCopy));
            QVERIFY2(res->imageValid.load(std::memory_order_acquire), qPrintable(id));
        };

        runSingleOnOwner(thumbProvider, QStringLiteral("worker/test.png?rev=1"));
        runSingleOnOwner(thumbProvider, QStringLiteral("worker/test.png?rev=2"));  // RAM 热命中
        runSingleOnOwner(previewProvider, QStringLiteral("worker/test.jpg"));

        // 2) 并发竞态压测：在 ownerThread 上高频创建并立即/延迟销毁响应对象，
        //    同时 Rust 缩略图线程池与解码池并发调用 deliver()，验证零 UAF / 零崩溃
        auto destroyedCount = std::make_shared<std::atomic<int>>(0);
        constexpr int kIterations = 24;
        for (int i = 0; i < kIterations; ++i) {
            const QString key = QStringLiteral("worker/") + files.at(i % files.size());
            const bool isThumb = (i % 2 == 0);
            const int delayMs = i % 3;  // 0ms 同步销毁 / 1ms / 2ms 竞态窗口
            QMetaObject::invokeMethod(
                workerAnchor,
                [&, destroyedCount, key, isThumb, delayMs, i]() {
                    auto* resp = isThumb
                                     ? thumbProvider.requestImageResponse(
                                           key + QStringLiteral("?rev=%1").arg(i + 10), QSize())
                                     : previewProvider.requestImageResponse(key, QSize(512, 512));
                    if (delayMs == 0) {
                        delete resp;
                        destroyedCount->fetch_add(1, std::memory_order_release);
                    } else {
                        QTimer::singleShot(delayMs, workerAnchor, [resp, destroyedCount]() {
                            delete resp;
                            destroyedCount->fetch_add(1, std::memory_order_release);
                        });
                    }
                },
                Qt::QueuedConnection);
        }

        QVERIFY(QTest::qWaitFor(
            [&]() { return destroyedCount->load(std::memory_order_acquire) == kIterations; }, 8000));
    }

    void hdrAndLutBufferBoundsRejectShortAndOverflowInputs() {
        // 1) [P2-02] 2D / 3D 纹理上传无溢出字节长度守卫校验
        QVERIFY(miaopic::hasValidTexture2DBytes(64 * 64 * 8, QSize(64, 64), 8u));
        QVERIFY(!miaopic::hasValidTexture2DBytes(64 * 64 * 8 - 1, QSize(64, 64), 8u));
        QVERIFY(!miaopic::hasValidTexture2DBytes(0, QSize(64, 64), 8u));
        QVERIFY(!miaopic::hasValidTexture2DBytes(1024, QSize(0, 64), 8u));
        QVERIFY(!miaopic::hasValidTexture2DBytes(1024, QSize(-4, 64), 4u));
        // 超出 uint32 步长上限的异常宽度必须被拒绝
        QVERIFY(!miaopic::hasValidTexture2DBytes(1024 * 1024, QSize(0x40000000, 2), 8u));

        QVERIFY(miaopic::hasValidLut3DRgba16fBytes(33 * 33 * 33 * 8, 33));
        QVERIFY(!miaopic::hasValidLut3DRgba16fBytes(33 * 33 * 33 * 8 - 8, 33));
        QVERIFY(!miaopic::hasValidLut3DRgba16fBytes(64, 33));
        QVERIFY(!miaopic::hasValidLut3DRgba16fBytes(1024, 0));
        QVERIFY(!miaopic::hasValidLut3DRgba16fBytes(1024 * 1024 * 64, 1024));

        // 2) HdrViewportWindow 对短缓冲区的安全拦截（复用真实 Rust 分配，杜绝跨分配器释放）
        MiaoFfiLut3DResult lut = miaopic_color_build_canvas_lut_3d(nullptr, nullptr, 0, false);
        QCOMPARE(lut.status.code, MiaoFfiErrorCode_Ok);
        QVERIFY(lut.data_ptr != nullptr && lut.arc_ctx != nullptr);
        // 故意声明 gridSize = 64 使 33³ 真实缓冲小于期望的 64³ * 8 字节
        auto shortLut = std::make_shared<miaopic::Lut3DBuffer>(lut.data_ptr, lut.data_len,
                                                               lut.arc_ctx, 64);
        lut.data_ptr = nullptr;
        lut.data_len = 0;
        lut.arc_ctx = nullptr;
        miaopic_ffi_lut3d_result_free(lut);

        miaopic::HdrViewportWindow vp;
        vp.setLutBuffer(shortLut, 1, true);
        vp.setPixelBuffer(nullptr, QSize(256, 256), 1);
        vp.setGainMapBuffers(nullptr, QSize(256, 256), nullptr, QSize(64, 64), {}, 1);
    }

    void largePortraitPreviewDecodesFullResolutionUpTo8192() {
        QTemporaryDir tmpDir;
        QVERIFY(tmpDir.isValid());
        const QString tallPath = tmpDir.filePath(QStringLiteral("portrait_1400x6020.png"));
        {
            QImage tall(1400, 6020, QImage::Format_RGB888);
            tall.fill(QColor(30, 80, 160));
            for (int y = 0; y < 6020; ++y) {
                uchar* line = tall.scanLine(y);
                const bool bottomBand = (y >= 5000);
                const uchar r = bottomBand ? 220 : ((y % 4 < 2) ? 40 : 200);
                const uchar g = bottomBand ? 50 : 120;
                const uchar b = bottomBand ? 60 : 210;
                for (int x = 0; x < 1400; ++x) {
                    line[x * 3 + 0] = r;
                    line[x * 3 + 1] = g;
                    line[x * 3 + 2] = b;
                }
            }
            QVERIFY(tall.save(tallPath, "PNG"));
        }

        miaopic::MediaRegistry registry;
        registry.setCacheRoot(tmpDir.filePath(QStringLiteral("cache")));
        const QString key = QStringLiteral("asset/tall_1400x6020");
        registry.registerSource(key, tallPath, false);

        QThreadPool pool;
        pool.setMaxThreadCount(2);
        miaopic::PreviewImageProvider previewProvider(&registry, &pool);

        // 1) 默认预览保持 2560px 基础档并写入内存 LRU（保证翻图秒开）
        {
            std::unique_ptr<QQuickImageResponse> resp(
                previewProvider.requestImageResponse(key + QStringLiteral("?rev=1"), QSize()));
            QSignalSpy spy(resp.get(), &QQuickImageResponse::finished);
            QVERIFY(spy.wait(10000));
            QVERIFY2(resp->errorString().isEmpty(), qPrintable(resp->errorString()));
            std::unique_ptr<QQuickTextureFactory> factory(resp->textureFactory());
            QVERIFY(factory != nullptr);
            const QImage baseImg = factory->image();
            QCOMPARE(baseImg.width(), 595);
            QCOMPARE(baseImg.height(), 2560);
            QVERIFY(registry.hasPreviewImage(key));
        }

        // 2) 通过 URL `?edge=6020` 请求全分辨率：必须穿透 2560px 缓存直出 1400×6020，且不驱逐 2560px 缓存
        {
            std::unique_ptr<QQuickImageResponse> resp(previewProvider.requestImageResponse(
                key + QStringLiteral("?rev=1&edge=6020"), QSize()));
            QSignalSpy spy(resp.get(), &QQuickImageResponse::finished);
            QVERIFY(spy.wait(15000));
            QVERIFY2(resp->errorString().isEmpty(), qPrintable(resp->errorString()));
            std::unique_ptr<QQuickTextureFactory> factory(resp->textureFactory());
            QVERIFY(factory != nullptr);
            const QImage hiImg = factory->image();
            QCOMPARE(hiImg.width(), 1400);
            QCOMPARE(hiImg.height(), 6020);
            const QColor bottomPx = hiImg.pixelColor(700, 5500);
            QVERIFY(bottomPx.red() > 200 && bottomPx.green() < 80);
            QImage cachedBase;
            QVERIFY(registry.lookupPreviewImage(key, &cachedBase));
            QCOMPARE(cachedBase.height(), 2560);
        }

        // 3) 通过 QSize(6020, 6020) 请求同样突破旧 4096px 上限，完整解码 1400×6020
        {
            std::unique_ptr<QQuickImageResponse> resp(previewProvider.requestImageResponse(
                key + QStringLiteral("?rev=2"), QSize(6020, 6020)));
            QSignalSpy spy(resp.get(), &QQuickImageResponse::finished);
            QVERIFY(spy.wait(15000));
            QVERIFY2(resp->errorString().isEmpty(), qPrintable(resp->errorString()));
            std::unique_ptr<QQuickTextureFactory> factory(resp->textureFactory());
            QVERIFY(factory != nullptr);
            QCOMPARE(factory->image().size(), QSize(1400, 6020));
        }

        // 4) HDR / 广色域同步解码同样支持 6020px 完整分辨率
        miaopic::HdrPreviewEntry hdrEntry;
        QString hdrErr;
        QVERIFY2(miaopic::decodeHdrEntrySync(tallPath, 6020, false, 0, hdrEntry, hdrErr),
                 qPrintable(hdrErr));
        QCOMPARE(hdrEntry.size, QSize(1400, 6020));

        pool.waitForDone(5000);
    }
};

QTEST_MAIN(MediaProviderTest)
#include "MediaProviderTest.moc"
