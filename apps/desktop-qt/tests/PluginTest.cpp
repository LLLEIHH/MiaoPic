#include <QDir>
#include <QFile>
#include <QSignalSpy>
#include <QTemporaryDir>
#include <QTest>
#include <QtGlobal>

#include "controllers/AiMcpController.h"
#include "controllers/AppShellController.h"
#include "controllers/EngineController.h"
#include "controllers/ImportController.h"
#include "controllers/LibraryController.h"
#include "controllers/OrganizeController.h"
#include "controllers/PluginController.h"
#include "providers/MediaRegistry.h"

namespace {

QByteArray buildSampleTiffExif() {
    QByteArray buf;
    buf.append("II", 2);
    auto appendU16 = [&](quint16 v) {
        buf.append(static_cast<char>(v & 0xFF));
        buf.append(static_cast<char>((v >> 8) & 0xFF));
    };
    auto appendU32 = [&](quint32 v) {
        for (int i = 0; i < 4; ++i) buf.append(static_cast<char>((v >> (i * 8)) & 0xFF));
    };
    appendU16(42);
    appendU32(8); // IFD0 offset

    // IFD0: Make ("SONY"), Model ("ILCE-7M4"), ExifOffset (0x8769)
    const QByteArray make("SONY\0", 5);
    const QByteArray model("ILCE-7M4\0", 9);
    const quint32 ifd0DataOff = 8 + 2 + 3 * 12 + 4;
    const quint32 makeOff = ifd0DataOff;
    const quint32 modelOff = makeOff + static_cast<quint32>(make.size());
    const quint32 exifIfdOff = modelOff + static_cast<quint32>(model.size());

    appendU16(3);
    appendU16(0x010F); appendU16(2); appendU32(static_cast<quint32>(make.size())); appendU32(makeOff);
    appendU16(0x0110); appendU16(2); appendU32(static_cast<quint32>(model.size())); appendU32(modelOff);
    appendU16(0x8769); appendU16(4); appendU32(1); appendU32(exifIfdOff);
    appendU32(0); // next IFD
    buf.append(make);
    buf.append(model);

    // Exif SubIFD: ExposureTime (1/500), FNumber (2.8), ISO (400), FocalLength (50), LensModel
    const QByteArray lens("FE 50mm F1.4 GM\0", 16);
    const quint32 exifDataOff = exifIfdOff + 2 + 5 * 12 + 4;
    const quint32 expOff = exifDataOff;
    const quint32 fnOff = expOff + 8;
    const quint32 flOff = fnOff + 8;
    const quint32 lensOff = flOff + 8;

    appendU16(5);
    appendU16(0x829A); appendU16(5); appendU32(1); appendU32(expOff);
    appendU16(0x829D); appendU16(5); appendU32(1); appendU32(fnOff);
    appendU16(0x8827); appendU16(3); appendU32(1); appendU16(400); appendU16(0);
    appendU16(0x920A); appendU16(5); appendU32(1); appendU32(flOff);
    appendU16(0xA434); appendU16(2); appendU32(static_cast<quint32>(lens.size())); appendU32(lensOff);
    appendU32(0);
    appendU32(1); appendU32(500);
    appendU32(28); appendU32(10);
    appendU32(50); appendU32(1);
    buf.append(lens);
    return buf;
}

quint32 pngCrc32(const char type[4], const QByteArray& payload) {
    quint32 crc = 0xFFFFFFFFu;
    auto feed = [&crc](const char* data, int len) {
        for (int i = 0; i < len; ++i) {
            crc ^= static_cast<unsigned char>(data[i]);
            for (int b = 0; b < 8; ++b) {
                crc = (crc & 1u) ? ((crc >> 1) ^ 0xEDB88320u) : (crc >> 1);
            }
        }
    };
    feed(type, 4);
    feed(payload.constData(), payload.size());
    return crc ^ 0xFFFFFFFFu;
}

QByteArray injectPngChunk(QByteArray pngBytes, const char type[4], const QByteArray& payload) {
    const int iendPos = pngBytes.lastIndexOf("IEND");
    if (iendPos < 4) return {};
    const quint32 plen = static_cast<quint32>(payload.size());
    const quint32 crc = pngCrc32(type, payload);
    QByteArray chunk;
    chunk.append(static_cast<char>((plen >> 24) & 0xFF));
    chunk.append(static_cast<char>((plen >> 16) & 0xFF));
    chunk.append(static_cast<char>((plen >> 8) & 0xFF));
    chunk.append(static_cast<char>(plen & 0xFF));
    chunk.append(type, 4);
    chunk.append(payload);
    chunk.append(static_cast<char>((crc >> 24) & 0xFF));
    chunk.append(static_cast<char>((crc >> 16) & 0xFF));
    chunk.append(static_cast<char>((crc >> 8) & 0xFF));
    chunk.append(static_cast<char>(crc & 0xFF));
    pngBytes.insert(iendPos - 4, chunk);
    return pngBytes;
}

QByteArray injectPngTextChunk(QByteArray pngBytes, const QByteArray& payload) {
    return injectPngChunk(std::move(pngBytes), "tEXt", payload);
}

QString findFixture(const QString& relPath) {
    QDir probe(QCoreApplication::applicationDirPath());
    for (int i = 0; i < 7; ++i) {
        const QString cand = probe.filePath(relPath);
        if (QFile::exists(cand)) return cand;
        if (!probe.cdUp()) break;
    }
    return {};
}

}  // namespace

class PluginTest : public QObject {
    Q_OBJECT

private slots:
    void builtinExifAndAiMetadataOnImportAndRescan() {
        QTemporaryDir tmp;
        QVERIFY(tmp.isValid());
        const QString dbPath = QDir(tmp.path()).filePath(QStringLiteral("lib/library.db"));
        qputenv("MIAOPIC_LIBRARY_DB", dbPath.toUtf8());

        miaopic::AppShellController shell(nullptr);
        shell.initialize(tmp.filePath(QStringLiteral("cfg")));
        miaopic::EngineController engine(nullptr);
        QVERIFY(engine.initialize());
        miaopic::MediaRegistry registry(nullptr);
        registry.setCacheRoot(QDir(tmp.path()).filePath(QStringLiteral("cache")));
        miaopic::LibraryController library(nullptr);
        library.initialize(&engine, &registry, &shell, tmp.filePath(QStringLiteral("cfg")), false);
        library.openLibrary(dbPath, false, false);
        QTRY_VERIFY_WITH_TIMEOUT(library.libraryOpen(), 5000);

        miaopic::ImportController importer(nullptr);
        importer.initialize(&engine, &library, &shell);
        miaopic::OrganizeController organize(nullptr);
        organize.initialize(&engine, &library, &shell);
        miaopic::AiMcpController aiMcp(nullptr);
        aiMcp.initialize(&engine, &library, &organize, nullptr, &shell,
                         tmp.filePath(QStringLiteral("cfg")));

        // 1. 构造含 A1111 AI 参数的 PNG 与含完整相机 EXIF 的 PNG (eXIf chunk)
        const QString fixturePng = findFixture(QStringLiteral("test-fixtures/test.png"));
        QVERIFY(!fixturePng.isEmpty());
        QFile srcF(fixturePng);
        QVERIFY(srcF.open(QIODevice::ReadOnly));
        const QByteArray basePng = srcF.readAll();
        srcF.close();

        const QByteArray aiPayload =
            QByteArray("parameters\0", 11) +
            QByteArray("neon cat portrait\nNegative prompt: blurry\nSteps: 25, Sampler: Euler, Schedule type: Karras, CFG scale: 6.5, Seed: 4242, Model: sdxl_turbo");
        const QByteArray aiPng = injectPngTextChunk(basePng, aiPayload);
        QVERIFY(!aiPng.isEmpty());
        const QString aiPath = QDir(tmp.path()).filePath(QStringLiteral("ai_builtin.png"));
        QFile f1(aiPath);
        QVERIFY(f1.open(QIODevice::WriteOnly | QIODevice::Truncate));
        f1.write(aiPng);
        f1.close();

        const QByteArray tiff = buildSampleTiffExif();
        const QByteArray exifPng = injectPngChunk(basePng, "eXIf", tiff);
        QVERIFY(!exifPng.isEmpty());
        const QString exifPath = QDir(tmp.path()).filePath(QStringLiteral("cam_builtin.png"));
        QFile f2(exifPath);
        QVERIFY(f2.open(QIODevice::WriteOnly | QIODevice::Truncate));
        f2.write(exifPng);
        f2.close();

        // 2. 不加载任何插件直接导入，验证内置解析自动落库
        QSignalSpy impSpy(&importer, &miaopic::ImportController::importCompleted);
        importer.importPaths({aiPath, exifPath}, QStringLiteral("indexed"));
        QTRY_VERIFY_WITH_TIMEOUT(impSpy.count() == 1, 10000);
        QTRY_COMPARE_WITH_TIMEOUT(library.currentAssetCount(), 2, 5000);

        QString aiAssetId, exifAssetId;
        for (int i = 0; i < 2; ++i) {
            const QString id = library.cardAssetIdForIndex(i);
            const QString fn = library.assetAt(i).value(QStringLiteral("fileName")).toString();
            if (fn.contains(QStringLiteral("ai_builtin"))) aiAssetId = id;
            if (fn.contains(QStringLiteral("cam_builtin"))) exifAssetId = id;
        }
        QVERIFY(!aiAssetId.isEmpty() && !exifAssetId.isEmpty());

        organize.loadAssetDetail(aiAssetId);
        QTRY_COMPARE_WITH_TIMEOUT(
            organize.activeDetail().value(QStringLiteral("id")).toString(), aiAssetId, 5000);
        const QVariantMap aiMeta =
            organize.activeDetail().value(QStringLiteral("aiMeta")).toMap();
        QCOMPARE(aiMeta.value(QStringLiteral("baseModel")).toString(), QStringLiteral("sdxl_turbo"));
        QCOMPARE(aiMeta.value(QStringLiteral("steps")).toInt(), 25);
        QCOMPARE(aiMeta.value(QStringLiteral("scheduler")).toString(), QStringLiteral("Karras"));
        QCOMPARE(aiMeta.value(QStringLiteral("negativePrompt")).toString(), QStringLiteral("blurry"));

        organize.loadAssetDetail(exifAssetId);
        QTRY_COMPARE_WITH_TIMEOUT(
            organize.activeDetail().value(QStringLiteral("id")).toString(), exifAssetId, 5000);
        const QVariantMap exifMeta =
            organize.activeDetail().value(QStringLiteral("exifMeta")).toMap();
        QCOMPARE(exifMeta.value(QStringLiteral("make")).toString(), QStringLiteral("SONY"));
        QCOMPARE(exifMeta.value(QStringLiteral("model")).toString(), QStringLiteral("ILCE-7M4"));
        QCOMPARE(exifMeta.value(QStringLiteral("iso")).toInt(), 400);
        QCOMPARE(exifMeta.value(QStringLiteral("exposureLabel")).toString(), QStringLiteral("1/500s"));
        QCOMPARE(exifMeta.value(QStringLiteral("lensModel")).toString(), QStringLiteral("FE 50mm F1.4 GM"));

        // 3. 验证内置重扫接口与内置 Omni-Bar 指令检索
        QSignalSpy rescanSpy(&aiMcp, &miaopic::AiMcpController::aiMetaRescanChanged);
        aiMcp.rescanAiMetadata({exifAssetId});
        QTRY_VERIFY_WITH_TIMEOUT(rescanSpy.count() >= 2 && !aiMcp.aiMetaRescanning(), 10000);

        library.setSearchQuery(QStringLiteral("A/MODEL=sdxl STEPS=20~30"));
        QTRY_COMPARE_WITH_TIMEOUT(library.currentAssetCount(), 1, 5000);
        library.setSearchQuery(QStringLiteral("A/CAMERA=SONY ISO=400"));
        QTRY_COMPARE_WITH_TIMEOUT(library.currentAssetCount(), 1, 5000);

        library.shutdown();
        engine.shutdown();
    }

    void thirdPartyPluginLifecycle() {
        QTemporaryDir tmp;
        QVERIFY(tmp.isValid());
        const QString dbPath = QDir(tmp.path()).filePath(QStringLiteral("lib/library.db"));
        qputenv("MIAOPIC_LIBRARY_DB", dbPath.toUtf8());

        miaopic::AppShellController shell(nullptr);
        shell.initialize(tmp.filePath(QStringLiteral("cfg")));
        miaopic::EngineController engine(nullptr);
        QVERIFY(engine.initialize());
        miaopic::MediaRegistry registry(nullptr);
        registry.setCacheRoot(QDir(tmp.path()).filePath(QStringLiteral("cache")));
        miaopic::LibraryController library(nullptr);
        library.initialize(&engine, &registry, &shell, tmp.filePath(QStringLiteral("cfg")), false);
        library.openLibrary(dbPath, false, false);
        QTRY_VERIFY_WITH_TIMEOUT(library.libraryOpen(), 5000);

        miaopic::ImportController importer(nullptr);
        importer.initialize(&engine, &library, &shell);
        miaopic::OrganizeController organize(nullptr);
        organize.initialize(&engine, &library, &shell);
        miaopic::PluginController plugins(nullptr);
        const QString emptyOfficial = QDir(tmp.path()).filePath(QStringLiteral("empty-official"));
        const QString userDir = QDir(tmp.path()).filePath(QStringLiteral("user-plugins"));
        QVERIFY(QDir().mkpath(emptyOfficial));
        QVERIFY(QDir().mkpath(userDir));
        plugins.initialize(&engine, &library, &organize, &shell, tmp.filePath(QStringLiteral("cfg")));
        plugins.setSearchDirs({emptyOfficial}, {userDir}, {});
        QTRY_VERIFY_WITH_TIMEOUT(plugins.plugins().isEmpty(), 5000);

        const QString fixturePng = findFixture(QStringLiteral("test-fixtures/test.png"));
        QVERIFY(!fixturePng.isEmpty());
        QSignalSpy impSpy(&importer, &miaopic::ImportController::importCompleted);
        importer.importPaths({fixturePng}, QStringLiteral("indexed"));
        QTRY_VERIFY_WITH_TIMEOUT(impSpy.count() == 1, 10000);
        QTRY_COMPARE_WITH_TIMEOUT(library.currentAssetCount(), 1, 5000);
        const QString assetId = library.cardAssetIdForIndex(0);
        organize.loadAssetDetail(assetId);
        QTRY_COMPARE_WITH_TIMEOUT(
            organize.activeDetail().value(QStringLiteral("id")).toString(), assetId, 5000);

        QString pyExampleDir;
        QString canonicalPySdk;
        QDir probeSdk(QCoreApplication::applicationDirPath());
        for (int i = 0; i < 7; ++i) {
            const QString cand =
                probeSdk.filePath(QStringLiteral("sdk/examples/resolution-tagger-python"));
            if (QDir(cand).exists()) {
                pyExampleDir = QDir(cand).absolutePath();
                canonicalPySdk = QDir(probeSdk.filePath(QStringLiteral("sdk/python")))
                                     .filePath(QStringLiteral("miaopic_sdk.py"));
                break;
            }
            if (!probeSdk.cdUp()) break;
        }
        if (!pyExampleDir.isEmpty()) {
            const QString stagedPyDir =
                QDir(tmp.path()).filePath(QStringLiteral("staged-resolution-tagger-python"));
            QVERIFY(QDir().mkpath(stagedPyDir));
            const QFileInfoList entries =
                QDir(pyExampleDir).entryInfoList(QDir::Files | QDir::NoDotAndDotDot);
            for (const QFileInfo& fi : entries) {
                QVERIFY(QFile::copy(fi.absoluteFilePath(),
                                    QDir(stagedPyDir).filePath(fi.fileName())));
            }
            if (!QFile::exists(QDir(stagedPyDir).filePath(QStringLiteral("miaopic_sdk.py"))) &&
                QFile::exists(canonicalPySdk)) {
                QVERIFY(QFile::copy(canonicalPySdk,
                                    QDir(stagedPyDir).filePath(QStringLiteral("miaopic_sdk.py"))));
            }

            QSignalSpy inspectSpy(&plugins, &miaopic::PluginController::pluginInspectCompleted);
            plugins.inspectPluginSource(stagedPyDir);
            QTRY_COMPARE_WITH_TIMEOUT(inspectSpy.count(), 1, 5000);
            QCOMPARE(inspectSpy.at(0).at(0).toBool(), true);
            QCOMPARE(inspectSpy.at(0).at(1).toMap().value(QStringLiteral("runtime")).toString(),
                     QStringLiteral("python"));

            QSignalSpy importSpy(&plugins, &miaopic::PluginController::pluginImportCompleted);
            plugins.importPlugin(stagedPyDir, true);
            QTRY_COMPARE_WITH_TIMEOUT(importSpy.count(), 1, 5000);
            QCOMPARE(importSpy.at(0).at(0).toBool(), true);
            QTRY_COMPARE_WITH_TIMEOUT(plugins.plugins().size(), 1, 5000);

            QVERIFY(!plugins.inspectorActions().isEmpty());
            QVERIFY(!plugins.multiSelectActions().isEmpty());
            QVERIFY(!plugins.commandPaletteActions().isEmpty());
            QVERIFY(!plugins.previewBarActions().isEmpty());
            QVERIFY(!plugins.searchFields().isEmpty());

            const auto hasPluginAction = [](const QVariantList& list, const QString& pid) {
                for (const QVariant& item : list) {
                    if (item.toMap().value(QStringLiteral("pluginId")).toString() == pid) {
                        return true;
                    }
                }
                return false;
            };
            plugins.setPluginEnabled(QStringLiteral("demo.resolution-tagger"), false);
            QVERIFY(!hasPluginAction(plugins.inspectorActions(),
                                     QStringLiteral("demo.resolution-tagger")));
            plugins.setPluginEnabled(QStringLiteral("demo.resolution-tagger"), true);
            QVERIFY(hasPluginAction(plugins.inspectorActions(),
                                    QStringLiteral("demo.resolution-tagger")));

            const QVariantMap importRep = importSpy.at(0).at(1).toMap();
            if (importRep.value(QStringLiteral("entryResolved")).toBool()) {
                QSignalSpy pyRunSpy(&plugins, &miaopic::PluginController::actionCompleted);
                plugins.runAction(QStringLiteral("demo.resolution-tagger"),
                                  QStringLiteral("analyze-spec"), {assetId});
                QTRY_COMPARE_WITH_TIMEOUT(pyRunSpy.count(), 1, 10000);
                QCOMPARE(pyRunSpy.at(0).at(2).toBool(), true);

                QTRY_VERIFY_WITH_TIMEOUT(!plugins.activeAssetMeta().isEmpty(), 5000);
                bool foundCustomLabel = false;
                for (const QVariant& item : plugins.activeAssetMeta()) {
                    const QVariantMap m = item.toMap();
                    if (m.value(QStringLiteral("metaKey")).toString() ==
                            QStringLiteral("spec.tier") &&
                        m.value(QStringLiteral("label")).toString() ==
                            QStringLiteral("分辨率档位")) {
                        foundCustomLabel = true;
                    }
                }
                QVERIFY(foundCustomLabel);
                plugins.cleanupPluginData(QStringLiteral("demo.resolution-tagger"));
                QTRY_COMPARE_WITH_TIMEOUT(plugins.activeAssetMeta().size(), 0, 5000);
            }

            QSignalSpy uninstSpy(&plugins, &miaopic::PluginController::pluginUninstallCompleted);
            plugins.uninstallPlugin(QStringLiteral("demo.resolution-tagger"), true);
            QTRY_COMPARE_WITH_TIMEOUT(uninstSpy.count(), 1, 5000);
            QCOMPARE(uninstSpy.at(0).at(1).toBool(), true);
            QVERIFY(!QDir(QDir(userDir).filePath(QStringLiteral("demo.resolution-tagger"))).exists());
        }

        library.shutdown();
        engine.shutdown();
    }
};

QTEST_MAIN(PluginTest)
#include "PluginTest.moc"
