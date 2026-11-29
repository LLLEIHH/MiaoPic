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

#include "providers/MediaImageProvider.h"
#include "providers/MediaRegistry.h"

namespace {

QString findFixturesDir() {
    QDir probe(QCoreApplication::applicationDirPath());
    for (int depth = 0; depth < 7; ++depth) {
        if (QDir(probe.filePath(QStringLiteral("test-fixtures"))).exists()) {
            return QDir(probe.filePath(QStringLiteral("test-fixtures"))).absolutePath();
        }
        if (QDir(probe.filePath(QStringLiteral("v2-qt/test-fixtures"))).exists()) {
            return QDir(probe.filePath(QStringLiteral("v2-qt/test-fixtures"))).absolutePath();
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
    void thumbAndPreviewProvidersDecodeAllFixtureFormats() {
        const QString fixturesDir = findFixturesDir();
        QVERIFY2(!fixturesDir.isEmpty(), "未能定位 v2-qt/test-fixtures 目录");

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
                QCOMPARE(img.colorSpace(), QColorSpace::SRgb);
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
    }
};

QTEST_MAIN(MediaProviderTest)
#include "MediaProviderTest.moc"
