#include <QDir>
#include <QFile>
#include <QProcess>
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
#include "controllers/PluginStoreController.h"
#include "controllers/UpdateController.h"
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

    void standaloneLibraryConverterMpluginEndToEnd() {
        QTemporaryDir tmp;
        QVERIFY(tmp.isValid());
        const QString initialDb = QDir(tmp.path()).filePath(QStringLiteral("init_lib/library.db"));
        qputenv("MIAOPIC_LIBRARY_DB", initialDb.toUtf8());

        // 1. 构造含 2 级嵌套目录与一图双文件夹引用的 Eagle .library
        const QString eagleDir = QDir(tmp.path()).filePath(QStringLiteral("DemoRef.library"));
        const QString infoDir = QDir(eagleDir).filePath(QStringLiteral("images/E_ITEM1.info"));
        QVERIFY(QDir().mkpath(infoDir));

        const QString fixturePng = findFixture(QStringLiteral("test-fixtures/test.png"));
        QVERIFY(!fixturePng.isEmpty());
        QVERIFY(QFile::copy(fixturePng, QDir(infoDir).filePath(QStringLiteral("角色主图.png"))));
        const qint64 imgSize = QFileInfo(QDir(infoDir).filePath(QStringLiteral("角色主图.png"))).size();

        {
            QFile rootMeta(QDir(eagleDir).filePath(QStringLiteral("metadata.json")));
            QVERIFY(rootMeta.open(QIODevice::WriteOnly));
            rootMeta.write(R"({
                "applicationVersion": "4.0.0",
                "folders": [
                    {
                        "id": "EF_A",
                        "name": "场景",
                        "children": [
                            { "id": "EF_B", "name": "夜景", "children": [] }
                        ]
                    },
                    { "id": "EF_C", "name": "精选", "children": [] }
                ]
            })");
        }
        {
            QFile itemMeta(QDir(infoDir).filePath(QStringLiteral("metadata.json")));
            QVERIFY(itemMeta.open(QIODevice::WriteOnly));
            const QByteArray payload = QStringLiteral(
                R"({"id":"E_ITEM1","name":"角色主图","ext":"png","size":%1,"width":16,"height":16,"star":4,"isDeleted":false,"tags":["测试"],"folders":["EF_B","EF_C"]})")
                                           .arg(imgSize)
                                           .toUtf8();
            itemMeta.write(payload);
        }

        // 2. 组装独立的 .mplugin 插件目录并打包为 .mplugin 压缩包，走真实导入安装链路
        const QString pluginManifest =
            findFixture(QStringLiteral("plugins/miaopic.library-converter/manifest.json"));
        QVERIFY2(!pluginManifest.isEmpty(), "未找到独立插件源码 plugins/miaopic.library-converter");
        const QString repoRoot =
            QDir(QFileInfo(pluginManifest).absolutePath()).filePath(QStringLiteral("../.."));
        QString converterBin;
        for (const QString& cand : {
                 QDir(repoRoot).filePath(QStringLiteral("target/debug/miaopic-plugin-library-converter")),
                 QDir(repoRoot).filePath(QStringLiteral("target/debug/miaopic-plugin-library-converter.exe")),
                 QDir(repoRoot).filePath(QStringLiteral("target/release/miaopic-plugin-library-converter")),
                 QDir(repoRoot).filePath(QStringLiteral("target/release/miaopic-plugin-library-converter.exe")),
             }) {
            if (QFileInfo::exists(cand)) {
                converterBin = cand;
                break;
            }
        }
        QVERIFY2(!converterBin.isEmpty(), "未找到已编译的 miaopic-plugin-library-converter 二进制");

        const QString stageDir = QDir(tmp.path()).filePath(QStringLiteral("pkg-stage"));
        QVERIFY(QDir().mkpath(QDir(stageDir).filePath(QStringLiteral("bin"))));
        QVERIFY(QFile::copy(pluginManifest, QDir(stageDir).filePath(QStringLiteral("manifest.json"))));
        const QString binName = QFileInfo(converterBin).fileName();
        const QString stagedBin = QDir(stageDir).filePath(QStringLiteral("bin/") + binName);
        QVERIFY(QFile::copy(converterBin, stagedBin));
        QFile::setPermissions(stagedBin, QFile::permissions(converterBin) | QFileDevice::ExeOwner |
                                             QFileDevice::ExeGroup | QFileDevice::ExeOther);

        const QString mpluginPath =
            QDir(tmp.path()).filePath(QStringLiteral("miaopic.library-converter-v1.0.0.mplugin"));
        const QString cliScript = QDir(repoRoot).filePath(QStringLiteral("sdk/tools/miaopic_plugin_cli.py"));
        QString importSource = stageDir;
        if (QFileInfo::exists(cliScript)) {
            QProcess packer;
            packer.start(QStringLiteral("python3"),
                         {cliScript, QStringLiteral("pack"), stageDir, QStringLiteral("--output"), mpluginPath});
            if (packer.waitForFinished(10000) && packer.exitCode() == 0 && QFileInfo::exists(mpluginPath)) {
                importSource = mpluginPath;
            }
        }

        // 3. 启动宿主控制器并通过「导入插件包」安装独立 .mplugin
        miaopic::AppShellController shell(nullptr);
        shell.initialize(tmp.filePath(QStringLiteral("cfg")));
        miaopic::EngineController engine(nullptr);
        QVERIFY(engine.initialize());
        miaopic::MediaRegistry registry(nullptr);
        registry.setCacheRoot(QDir(tmp.path()).filePath(QStringLiteral("cache")));
        miaopic::LibraryController library(nullptr);
        library.initialize(&engine, &registry, &shell, tmp.filePath(QStringLiteral("cfg")), false);
        library.openLibrary(initialDb, false, false);
        QTRY_VERIFY_WITH_TIMEOUT(library.libraryOpen(), 5000);

        miaopic::OrganizeController organize(nullptr);
        organize.initialize(&engine, &library, &shell);
        miaopic::PluginController plugins(nullptr);
        plugins.initialize(&engine, &library, &organize, &shell, tmp.filePath(QStringLiteral("cfg")));

        const QString emptyOfficial = QDir(tmp.path()).filePath(QStringLiteral("empty-official"));
        const QString userPluginsDir = QDir(tmp.path()).filePath(QStringLiteral("user-plugins"));
        QVERIFY(QDir().mkpath(emptyOfficial));
        QVERIFY(QDir().mkpath(userPluginsDir));
        plugins.setSearchDirs({emptyOfficial}, {userPluginsDir}, {});

        QSignalSpy inspectSpy(&plugins, &miaopic::PluginController::pluginInspectCompleted);
        plugins.inspectPluginSource(importSource);
        QTRY_COMPARE_WITH_TIMEOUT(inspectSpy.count(), 1, 5000);
        QVERIFY2(inspectSpy.at(0).at(0).toBool(), qPrintable(inspectSpy.at(0).at(2).toString()));
        const QVariantMap preview = inspectSpy.at(0).at(1).toMap();
        QCOMPARE(preview.value(QStringLiteral("conflictsOfficial")).toBool(), false);
        QCOMPARE(preview.value(QStringLiteral("entryExistsInSource")).toBool(), true);

        QSignalSpy importSpy(&plugins, &miaopic::PluginController::pluginImportCompleted);
        plugins.importPlugin(importSource, true);
        QTRY_COMPARE_WITH_TIMEOUT(importSpy.count(), 1, 5000);
        QVERIFY2(importSpy.at(0).at(0).toBool(), qPrintable(importSpy.at(0).at(2).toString()));
        QCOMPARE(importSpy.at(0).at(1).toMap().value(QStringLiteral("entryResolved")).toBool(), true);

        QTRY_VERIFY_WITH_TIMEOUT(
            plugins.hasEnabledAction(QStringLiteral("miaopic.library-converter"),
                                     QStringLiteral("convert-library")),
            5000);

        // 4. 通过已导入的独立插件将 Eagle 转为「索引库」，验证目录层级与一图双文件夹引用
        const QString indexedSaveDir = QDir(tmp.path()).filePath(QStringLiteral("save_indexed"));
        QVERIFY(QDir().mkpath(indexedSaveDir));
        QSignalSpy doneSpy(&plugins, &miaopic::PluginController::actionCompleted);
        QSignalSpy openSpy(&plugins, &miaopic::PluginController::openLibraryRequested);
        plugins.runAction(QStringLiteral("miaopic.library-converter"),
                          QStringLiteral("convert-library"), {},
                          QVariantMap{
                              {QStringLiteral("sourceLibraryDir"), eagleDir},
                              {QStringLiteral("targetKind"), QStringLiteral("indexed")},
                              {QStringLiteral("outputParentDir"), indexedSaveDir},
                              {QStringLiteral("openAfterConvert"), true},
                          },
                          QStringLiteral("pluginManager"));
        QTRY_COMPARE_WITH_TIMEOUT(doneSpy.count(), 1, 15000);
        QVERIFY2(doneSpy.at(0).at(2).toBool(), qPrintable(doneSpy.at(0).at(3).toString()));
        QCOMPARE(openSpy.count(), 1);

        const QString convertedIndexedDb = openSpy.at(0).at(0).toString();
        QVERIFY(QFileInfo::exists(convertedIndexedDb));
        const QString convertedIndexedRoot = QFileInfo(convertedIndexedDb).absolutePath();
        QVERIFY(QFileInfo::exists(QDir(convertedIndexedRoot).filePath(QStringLiteral("场景/夜景/角色主图.png"))));
        QVERIFY(!QFileInfo::exists(QDir(convertedIndexedRoot).filePath(QStringLiteral("精选/角色主图.png"))));

        library.openLibrary(convertedIndexedDb, false, false);
        QTRY_VERIFY_WITH_TIMEOUT(
            library.libraryOpen() &&
                QDir::fromNativeSeparators(library.currentDbPath())
                    .endsWith(QStringLiteral("DemoRef/library.db")),
            5000);
        QTRY_COMPARE_WITH_TIMEOUT(library.libraryKind(), QStringLiteral("indexed"), 5000);
        QTRY_COMPARE_WITH_TIMEOUT(library.currentAssetCount(), 1, 5000);
        QCOMPARE(library.flatFolders().size(), 3);

        QString nightFid;
        QString pickedFid;
        for (const QVariant& fv : library.flatFolders()) {
            const QVariantMap fm = fv.toMap();
            if (fm.value(QStringLiteral("name")).toString() == QStringLiteral("夜景")) {
                nightFid = fm.value(QStringLiteral("id")).toString();
            } else if (fm.value(QStringLiteral("name")).toString() == QStringLiteral("精选")) {
                pickedFid = fm.value(QStringLiteral("id")).toString();
            }
        }
        QVERIFY(!nightFid.isEmpty());
        QVERIFY(!pickedFid.isEmpty());
        library.selectSection(QStringLiteral("folder"), nightFid);
        QTRY_COMPARE_WITH_TIMEOUT(library.currentAssetCount(), 1, 5000);
        library.selectSection(QStringLiteral("folder"), pickedFid);
        QTRY_COMPARE_WITH_TIMEOUT(library.currentAssetCount(), 1, 5000);

        // 5. 再转为「托管库」并验证
        const QString managedSaveDir = QDir(tmp.path()).filePath(QStringLiteral("save_managed"));
        QVERIFY(QDir().mkpath(managedSaveDir));
        plugins.runAction(QStringLiteral("miaopic.library-converter"),
                          QStringLiteral("convert-library"), {},
                          QVariantMap{
                              {QStringLiteral("sourceLibraryDir"), eagleDir},
                              {QStringLiteral("targetKind"), QStringLiteral("managed")},
                              {QStringLiteral("outputParentDir"), managedSaveDir},
                              {QStringLiteral("openAfterConvert"), true},
                          },
                          QStringLiteral("pluginManager"));
        QTRY_COMPARE_WITH_TIMEOUT(doneSpy.count(), 2, 15000);
        QVERIFY2(doneSpy.at(1).at(2).toBool(), qPrintable(doneSpy.at(1).at(3).toString()));
        QCOMPARE(openSpy.count(), 2);

        const QString convertedManagedDb = openSpy.at(1).at(0).toString();
        library.openLibrary(convertedManagedDb, false, false);
        QTRY_VERIFY_WITH_TIMEOUT(
            library.libraryOpen() && library.libraryKind() == QStringLiteral("managed"), 5000);
        QTRY_COMPARE_WITH_TIMEOUT(library.currentAssetCount(), 1, 5000);
        QCOMPARE(library.flatFolders().size(), 3);

        // 6. 同一个已导入的独立插件转换 Billfish 3.x 素材库（索引库 + 托管库）
        const QString bfDir = QDir(tmp.path()).filePath(QStringLiteral("DemoBillfish"));
        QVERIFY(QDir().mkpath(QDir(bfDir).filePath(QStringLiteral(".bf"))));
        QVERIFY(QDir().mkpath(QDir(bfDir).filePath(QStringLiteral("角色/立绘"))));
        QVERIFY(QFile::copy(fixturePng, QDir(bfDir).filePath(QStringLiteral("角色/立绘/女主.png"))));
        QVERIFY(QFile::copy(fixturePng, QDir(bfDir).filePath(QStringLiteral("散图.png"))));

        {
            QProcess py;
            const QString script = QStringLiteral(
                "import sqlite3, sys; "
                "c = sqlite3.connect(sys.argv[1]); "
                "c.executescript('''"
                "CREATE TABLE library(id INTEGER PRIMARY KEY, version INTEGER, platform TEXT);"
                "CREATE TABLE bf_type(id INTEGER PRIMARY KEY, tid INTEGER, name TEXT, gid INTEGER, can_analyze INTEGER);"
                "CREATE TABLE bf_folder(id INTEGER PRIMARY KEY, born INTEGER, pid INTEGER NOT NULL, name TEXT, desc TEXT, cover_tid INTEGER, hide INTEGER, seq REAL, color INTEGER, is_recycle INTEGER);"
                "CREATE TABLE bf_file(id INTEGER PRIMARY KEY, name TEXT, pid INTEGER NOT NULL, is_hide INTEGER, is_link INTEGER, file_size INTEGER, ctime INTEGER, mtime INTEGER, md5 TEXT, tid INTEGER, born INTEGER, ttid INTEGER);"
                "CREATE TABLE bf_material_v2(file_id INTEGER PRIMARY KEY, status INTEGER, thumb_tid INTEGER, image_tid INTEGER, w INTEGER, h INTEGER, is_recycle INTEGER, colors TEXT);"
                "CREATE TABLE bf_material_userdata(id INTEGER PRIMARY KEY, file_id INTEGER NOT NULL, comments_summary TEXT, comments_count INTEGER, comments_detail TEXT, note TEXT, origin TEXT, score INTEGER, rotation INTEGER, hflip INTEGER, vflip INTEGER, cover_tid TEXT);"
                "CREATE TABLE bf_tag_v2(id INTEGER PRIMARY KEY, name TEXT, pid INTEGER, seq REAL, icon INTEGER, color INTEGER, born INTEGER);"
                "CREATE TABLE bf_tag_join_file(id INTEGER PRIMARY KEY, file_id INTEGER, tag_id INTEGER, born INTEGER);"
                "INSERT INTO library VALUES(1, 41, 'win');"
                "INSERT INTO bf_type VALUES(1, 10, 'png', 0, 1);"
                "INSERT INTO bf_folder VALUES(1, 1, 0, '角色', '', 0, 0, 0.1, 4, 0);"
                "INSERT INTO bf_folder VALUES(2, 1, 1, '立绘', '', 0, 0, 0.2, 7, 0);"
                "INSERT INTO bf_file VALUES(1, '女主.png', 2, 0, 0, 100, 1798807597, 1798807597, '', 10, 1798807597, 0);"
                "INSERT INTO bf_file VALUES(2, '散图.png', 0, 0, 0, 100, 1798807597, 1798807597, '', 10, 1798807597, 0);"
                "INSERT INTO bf_material_v2 VALUES(1, 1, 0, 0, 16, 16, 0, '80.00,255');"
                "INSERT INTO bf_material_v2 VALUES(2, 1, 0, 0, 16, 16, 0, '');"
                "INSERT INTO bf_material_userdata VALUES(1, 1, '', 0, '', '测试备注', 'https://example.com/bf', 5, 0, 0, 0, '0');"
                "INSERT INTO bf_tag_v2 VALUES(1, '风格', 0, 0.1, 0, 7, 1);"
                "INSERT INTO bf_tag_v2 VALUES(2, '赛博', 1, 0.1, 0, 0, 1);"
                "INSERT INTO bf_tag_join_file VALUES(1, 1, 2, 1);"
                "'''); c.commit(); c.close()");
            const QString bfDb = QDir(bfDir).filePath(QStringLiteral(".bf/billfish.db"));
#ifdef Q_OS_WIN
            py.start(QStringLiteral("python"), {QStringLiteral("-c"), script, bfDb});
#else
            py.start(QStringLiteral("python3"), {QStringLiteral("-c"), script, bfDb});
#endif
            QVERIFY2(py.waitForFinished(10000) && py.exitCode() == 0,
                     qPrintable(QString::fromUtf8(py.readAllStandardError())));
        }

        const QString bfIndexedSaveDir = QDir(tmp.path()).filePath(QStringLiteral("save_bf_indexed"));
        QVERIFY(QDir().mkpath(bfIndexedSaveDir));
        plugins.runAction(QStringLiteral("miaopic.library-converter"),
                          QStringLiteral("convert-library"), {},
                          QVariantMap{
                              {QStringLiteral("sourceLibraryDir"), bfDir},
                              {QStringLiteral("targetKind"), QStringLiteral("indexed")},
                              {QStringLiteral("outputParentDir"), bfIndexedSaveDir},
                              {QStringLiteral("openAfterConvert"), true},
                          },
                          QStringLiteral("pluginManager"));
        QTRY_COMPARE_WITH_TIMEOUT(doneSpy.count(), 3, 15000);
        QVERIFY2(doneSpy.at(2).at(2).toBool(), qPrintable(doneSpy.at(2).at(3).toString()));
        QCOMPARE(openSpy.count(), 3);

        const QString bfIndexedDb = openSpy.at(2).at(0).toString();
        const QString bfIndexedRoot = QFileInfo(bfIndexedDb).absolutePath();
        QVERIFY(QFileInfo::exists(QDir(bfIndexedRoot).filePath(QStringLiteral("角色/立绘/女主.png"))));
        QVERIFY(QFileInfo::exists(QDir(bfIndexedRoot).filePath(QStringLiteral("散图.png"))));

        library.openLibrary(bfIndexedDb, false, false);
        QTRY_VERIFY_WITH_TIMEOUT(
            library.libraryOpen() &&
                QDir::fromNativeSeparators(library.currentDbPath())
                    .endsWith(QStringLiteral("DemoBillfish/library.db")),
            5000);
        QTRY_COMPARE_WITH_TIMEOUT(library.libraryKind(), QStringLiteral("indexed"), 5000);
        QTRY_COMPARE_WITH_TIMEOUT(library.currentAssetCount(), 2, 5000);
        QCOMPARE(library.flatFolders().size(), 2);

        // 7. 验证独立插件可正常卸载
        QSignalSpy uninstSpy(&plugins, &miaopic::PluginController::pluginUninstallCompleted);
        plugins.uninstallPlugin(QStringLiteral("miaopic.library-converter"), true);
        QTRY_COMPARE_WITH_TIMEOUT(uninstSpy.count(), 1, 5000);
        QCOMPARE(uninstSpy.at(0).at(1).toBool(), true);

        library.shutdown();
        engine.shutdown();
    }

    void pluginStoreMergesLocalStateAndDetectsUpdates() {
        QTemporaryDir tmp;
        QVERIFY(tmp.isValid());

        const QString officialRoot = QDir(tmp.path()).filePath(QStringLiteral("official"));
        const QString userRoot = QDir(tmp.path()).filePath(QStringLiteral("user"));
        const QString configDir = QDir(tmp.path()).filePath(QStringLiteral("cfg"));
        QVERIFY(QDir().mkpath(QDir(officialRoot).filePath(QStringLiteral("miaopic.builtin-demo"))));
        QVERIFY(QDir().mkpath(QDir(userRoot).filePath(QStringLiteral("miaopic.library-converter"))));
        QVERIFY(QDir().mkpath(QDir(userRoot).filePath(QStringLiteral("demo.uptodate"))));

        auto writeManifest = [](const QString& dir, const QByteArray& manifestJson) {
            QFile mf(QDir(dir).filePath(QStringLiteral("manifest.json")));
            QVERIFY(mf.open(QIODevice::WriteOnly | QIODevice::Truncate));
            mf.write(manifestJson);
            QFile pf(QDir(dir).filePath(QStringLiteral("plugin.py")));
            QVERIFY(pf.open(QIODevice::WriteOnly | QIODevice::Truncate));
            pf.write("print('ok')\n");
        };

        writeManifest(
            QDir(officialRoot).filePath(QStringLiteral("miaopic.builtin-demo")),
            R"({"id":"miaopic.builtin-demo","name":"官方内置","version":"1.0.0","apiVersion":"1.0","minAppVersion":">=1.0.0","runtime":"python","main":"plugin.py","permissions":["library:read"],"activationEvents":["onAction:a"],"contributes":{"actions":[{"id":"a","title":"A","placements":["commandPalette"]}]}})");
        writeManifest(
            QDir(userRoot).filePath(QStringLiteral("miaopic.library-converter")),
            R"({"id":"miaopic.library-converter","name":"素材库转换器","version":"1.0.0","apiVersion":"1.0","minAppVersion":">=1.0.0","runtime":"python","main":"plugin.py","permissions":["fs:read","fs:write","library:write"],"activationEvents":["onAction:a"],"contributes":{"actions":[{"id":"a","title":"A","placements":["commandPalette"]}]}})");
        writeManifest(
            QDir(userRoot).filePath(QStringLiteral("demo.uptodate")),
            R"({"id":"demo.uptodate","name":"最新插件","version":"2.1.0","apiVersion":"1.0","minAppVersion":">=1.0.0","runtime":"python","main":"plugin.py","permissions":["library:read"],"activationEvents":["onAction:a"],"contributes":{"actions":[{"id":"a","title":"A","placements":["commandPalette"]}]}})");

        miaopic::EngineController engine(nullptr);
        miaopic::AppShellController shell(nullptr);
        miaopic::LibraryController library(nullptr);
        miaopic::OrganizeController organize(nullptr);
        miaopic::PluginController plugins(nullptr);
        miaopic::UpdateController updater(nullptr);
        miaopic::PluginStoreController store(nullptr);
        miaopic::MediaRegistry registry;

        shell.setSystemTrayDisabled(true);
        shell.initialize(configDir);
        engine.initialize();
        QVERIFY(engine.ready());
        library.initialize(&engine, &registry, &shell, configDir);
        organize.initialize(&engine, &library, &shell);
        plugins.initialize(&engine, &library, &organize, &shell, configDir);
        plugins.setSearchDirs({officialRoot}, {userRoot}, {});
        plugins.refreshPlugins();
        QTRY_COMPARE_WITH_TIMEOUT(plugins.plugins().size(), 3, 5000);

        updater.initialize(&engine, &shell, configDir);
        store.initialize(&engine, &plugins, &updater, &shell, configDir);

        QCOMPARE(store.repoSlug(), QStringLiteral("LLLEIHH/MiaoPic-Plugins"));
        QCOMPARE(store.repoUrl(), QStringLiteral("https://github.com/LLLEIHH/MiaoPic-Plugins"));

        const QString fakeSha = QString(64, QLatin1Char('a'));
        const QVariantList rawCatalog = {
            QVariantMap{
                {QStringLiteral("id"), QStringLiteral("miaopic.library-converter")},
                {QStringLiteral("name"), QStringLiteral("素材库转换器")},
                {QStringLiteral("version"), QStringLiteral("1.1.0")},
                {QStringLiteral("compatible"), true},
                {QStringLiteral("permissions"), QStringList{QStringLiteral("fs:read"), QStringLiteral("fs:write"), QStringLiteral("library:write")}},
                {QStringLiteral("packageUrl"), QStringLiteral("https://github.com/LLLEIHH/MiaoPic-Plugins/releases/download/v1.1.0/miaopic.library-converter-v1.1.0-win-x64.mplugin")},
                {QStringLiteral("packageSha256"), fakeSha},
                {QStringLiteral("packageSize"), 1024},
            },
            QVariantMap{
                {QStringLiteral("id"), QStringLiteral("demo.uptodate")},
                {QStringLiteral("name"), QStringLiteral("最新插件")},
                {QStringLiteral("version"), QStringLiteral("2.1.0")},
                {QStringLiteral("compatible"), true},
                {QStringLiteral("permissions"), QStringList{QStringLiteral("library:read")}},
                {QStringLiteral("packageUrl"), QStringLiteral("https://github.com/LLLEIHH/MiaoPic-Plugins/releases/download/v2.1.0/demo.uptodate-v2.1.0.mplugin")},
                {QStringLiteral("packageSha256"), fakeSha},
                {QStringLiteral("packageSize"), 512},
            },
            QVariantMap{
                {QStringLiteral("id"), QStringLiteral("demo.brand-new")},
                {QStringLiteral("name"), QStringLiteral("全新插件")},
                {QStringLiteral("version"), QStringLiteral("1.0.0")},
                {QStringLiteral("compatible"), true},
                {QStringLiteral("permissions"), QStringList{QStringLiteral("library:read")}},
                {QStringLiteral("packageUrl"), QStringLiteral("https://github.com/LLLEIHH/MiaoPic-Plugins/releases/download/v1.0.0/demo.brand-new-v1.0.0.mplugin")},
                {QStringLiteral("packageSha256"), fakeSha},
                {QStringLiteral("packageSize"), 256},
            },
            QVariantMap{
                {QStringLiteral("id"), QStringLiteral("miaopic.builtin-demo")},
                {QStringLiteral("name"), QStringLiteral("官方内置")},
                {QStringLiteral("version"), QStringLiteral("2.0.0")},
                {QStringLiteral("compatible"), true},
                {QStringLiteral("permissions"), QStringList{QStringLiteral("library:read")}},
                {QStringLiteral("packageUrl"), QStringLiteral("https://github.com/LLLEIHH/MiaoPic-Plugins/releases/download/v2.0.0/miaopic.builtin-demo-v2.0.0.mplugin")},
                {QStringLiteral("packageSha256"), fakeSha},
                {QStringLiteral("packageSize"), 256},
            },
            QVariantMap{
                {QStringLiteral("id"), QStringLiteral("demo.future")},
                {QStringLiteral("name"), QStringLiteral("高版本插件")},
                {QStringLiteral("version"), QStringLiteral("1.0.0")},
                {QStringLiteral("compatible"), false},
                {QStringLiteral("incompatibilityReason"), QStringLiteral("需要 MiaoPic v9.0.0 及以上")},
                {QStringLiteral("permissions"), QStringList{QStringLiteral("library:read")}},
                {QStringLiteral("packageUrl"), QStringLiteral("https://github.com/LLLEIHH/MiaoPic-Plugins/releases/download/v1.0.0/demo.future-v1.0.0.mplugin")},
                {QStringLiteral("packageSha256"), fakeSha},
                {QStringLiteral("packageSize"), 256},
            },
        };

        store.applyRawCatalogForTest(rawCatalog, QStringLiteral("2027-01-01T08:00:00Z"), false);
        QCOMPARE(store.totalCount(), 5);
        QCOMPARE(store.updateCount(), 1);

        QHash<QString, QVariantMap> byId;
        for (const QVariant& iv : store.items()) {
            const QVariantMap m = iv.toMap();
            byId.insert(m.value(QStringLiteral("id")).toString(), m);
        }

        QCOMPARE(byId[QStringLiteral("miaopic.library-converter")].value(QStringLiteral("installState")).toString(),
                 QStringLiteral("update_available"));
        QCOMPARE(byId[QStringLiteral("miaopic.library-converter")].value(QStringLiteral("installedVersion")).toString(),
                 QStringLiteral("1.0.0"));
        QCOMPARE(byId[QStringLiteral("miaopic.library-converter")].value(QStringLiteral("hasHighRiskPerms")).toBool(),
                 true);
        QCOMPARE(byId[QStringLiteral("demo.uptodate")].value(QStringLiteral("installState")).toString(),
                 QStringLiteral("installed"));
        QCOMPARE(byId[QStringLiteral("demo.brand-new")].value(QStringLiteral("installState")).toString(),
                 QStringLiteral("not_installed"));
        QCOMPARE(byId[QStringLiteral("demo.brand-new")].value(QStringLiteral("hasHighRiskPerms")).toBool(),
                 false);
        QCOMPARE(byId[QStringLiteral("miaopic.builtin-demo")].value(QStringLiteral("installState")).toString(),
                 QStringLiteral("official_builtin"));
        QCOMPARE(byId[QStringLiteral("demo.future")].value(QStringLiteral("installState")).toString(),
                 QStringLiteral("incompatible"));

        store.shutdown();
        updater.shutdown();
        library.shutdown();
        engine.shutdown();
    }
};

QTEST_MAIN(PluginTest)
#include "PluginTest.moc"
