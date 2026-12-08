#include <QColorSpace>
#include <QCoreApplication>
#include <QDir>
#include <QFile>
#include <QImage>
#include <QQuickImageResponse>
#include <QQuickTextureFactory>
#include <QSignalSpy>
#include <QTemporaryDir>
#include <QTest>
#include <QThreadPool>

#include <memory>

#include "miaopic_ffi.h"
#include "providers/MediaImageProvider.h"
#include "providers/MediaRegistry.h"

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
};

QTEST_MAIN(MediaProviderTest)
#include "MediaProviderTest.moc"
