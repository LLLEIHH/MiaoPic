#include <QDir>
#include <QFile>
#include <QSignalSpy>
#include <QTemporaryDir>
#include <QTest>
#include <QtGlobal>

#include "controllers/AppShellController.h"
#include "controllers/EngineController.h"
#include "controllers/ImportController.h"
#include "controllers/LibraryController.h"
#include "controllers/OrganizeController.h"
#include "controllers/PluginController.h"
#include "providers/MediaRegistry.h"

class PluginTest : public QObject {
    Q_OBJECT

private slots:
    void sidecarDiscoveryExifAiExtractAndCleanup() {
        QTemporaryDir tmp;
        QVERIFY(tmp.isValid());

        const QString dbPath = QDir(tmp.path()).filePath(QStringLiteral("lib/library.db"));
        qputenv("MIAOPIC_LIBRARY_DB", dbPath.toUtf8());

        miaopic::AppShellController shell(nullptr);
        shell.initialize(tmp.filePath(QStringLiteral("cfg")));

        miaopic::EngineController engine(nullptr);
        QVERIFY(engine.initialize());
        QVERIFY(engine.ready());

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
        plugins.initialize(&engine, &library, &organize, &shell, tmp.filePath(QStringLiteral("cfg")));
        QTRY_VERIFY_WITH_TIMEOUT(plugins.plugins().size() >= 1, 5000);

        // 检查检查器动作与多选菜单动作均已从官方 manifest 注入
        QVERIFY(!plugins.inspectorActions().isEmpty());
        QVERIFY(!plugins.multiSelectActions().isEmpty());

        // 写入含 Stable Diffusion A1111 参数的真实 PNG 并导入库
        const QString samplePng = QDir(tmp.path()).filePath(QStringLiteral("ai_test.png"));

        // 查找内置真实 PNG 样本并在 IEND 之前插入 A1111 tEXt 块，保证同时可解码且可解析 AI 参数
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

        // 将 fixturePng 复制并在 IEND 之前插入 A1111 tEXt 块，保证同时可解码且可解析 AI 参数
        QFile srcF(fixturePng);
        QVERIFY(srcF.open(QIODevice::ReadOnly));
        QByteArray pngBytes = srcF.readAll();
        srcF.close();
        const int iendPos = pngBytes.lastIndexOf("IEND");
        QVERIFY(iendPos >= 4);
        const QByteArray payload =
            QByteArray("parameters\0", 11) +
            QByteArray("neon cat portrait\nNegative prompt: blurry\nSteps: 25, Sampler: Euler, CFG scale: 6.5, Seed: 4242, Model: sdxl_turbo");
        const quint32 plen = static_cast<quint32>(payload.size());
        QByteArray chunk;
        chunk.append(static_cast<char>((plen >> 24) & 0xFF));
        chunk.append(static_cast<char>((plen >> 16) & 0xFF));
        chunk.append(static_cast<char>((plen >> 8) & 0xFF));
        chunk.append(static_cast<char>(plen & 0xFF));
        chunk.append("tEXt", 4);
        chunk.append(payload);
        chunk.append("\0\0\0\0", 4);
        pngBytes.insert(iendPos - 4, chunk);

        QFile dstF(samplePng);
        QVERIFY(dstF.open(QIODevice::WriteOnly | QIODevice::Truncate));
        dstF.write(pngBytes);
        dstF.close();

        QSignalSpy impSpy(&importer, &miaopic::ImportController::importCompleted);
        importer.importPaths({samplePng}, QStringLiteral("indexed"));
        QTRY_VERIFY_WITH_TIMEOUT(impSpy.count() == 1, 10000);
        QTRY_COMPARE_WITH_TIMEOUT(library.currentAssetCount(), 1, 5000);

        const QString assetId = library.cardAssetIdForIndex(0);
        QVERIFY(!assetId.isEmpty());

        // 加载检查器详情并在隔离 Sidecar 进程运行 EXIF/AI 解析
        organize.loadAssetDetail(assetId);
        QTRY_COMPARE_WITH_TIMEOUT(organize.activeDetailAssetId(), assetId, 5000);

        QSignalSpy doneSpy(&plugins, &miaopic::PluginController::actionCompleted);
        plugins.runAction(QStringLiteral("miaopic.exif-ai-inspector"),
                          QStringLiteral("extract-ai-exif"), {assetId});
        QTRY_COMPARE_WITH_TIMEOUT(doneSpy.count(), 1, 10000);
        QCOMPARE(doneSpy.at(0).at(2).toBool(), true);

        // 检查器扩展元数据面板应自动刷新并包含 ai.model / ai.steps / ai.prompt
        QTRY_VERIFY_WITH_TIMEOUT(plugins.activeAssetMeta().size() >= 5, 5000);
        bool foundModel = false;
        for (const QVariant& item : plugins.activeAssetMeta()) {
            const QVariantMap m = item.toMap();
            if (m.value(QStringLiteral("metaKey")).toString() == QStringLiteral("ai.model") &&
                m.value(QStringLiteral("metaValue")).toString() == QStringLiteral("sdxl_turbo")) {
                foundModel = true;
            }
        }
        QVERIFY(foundModel);

        // 停用插件后检查器与多选动作应即时过滤掉该插件的动作
        const auto hasPluginAction = [](const QVariantList& list, const QString& pid) {
            for (const QVariant& item : list) {
                if (item.toMap().value(QStringLiteral("pluginId")).toString() == pid) return true;
            }
            return false;
        };
        plugins.setPluginEnabled(QStringLiteral("miaopic.exif-ai-inspector"), false);
        QVERIFY(!hasPluginAction(plugins.inspectorActions(),
                                 QStringLiteral("miaopic.exif-ai-inspector")));
        plugins.setPluginEnabled(QStringLiteral("miaopic.exif-ai-inspector"), true);
        QVERIFY(hasPluginAction(plugins.inspectorActions(),
                                QStringLiteral("miaopic.exif-ai-inspector")));

        // 清理插件数据后扩展元数据应归零
        plugins.cleanupPluginData(QStringLiteral("miaopic.exif-ai-inspector"));
        QTRY_COMPARE_WITH_TIMEOUT(plugins.activeAssetMeta().size(), 0, 5000);

        // 检查命令面板、灯箱底栏动作与 Omni-Bar 搜索字段均已从官方 manifest 同步
        QVERIFY(!plugins.commandPaletteActions().isEmpty());
        QVERIFY(!plugins.previewBarActions().isEmpty());
        QVERIFY(!plugins.searchFields().isEmpty());

        // 测试第三方插件导入（预检 -> 导入 -> 启用与元数据自定义 label -> 卸载）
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
            // 模拟打包器（miaopic_plugin_cli.py pack）将唯一规范版 miaopic_sdk.py 打入待导入插件目录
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

            const QString userDir = QDir(tmp.path()).filePath(QStringLiteral("user-plugins"));
            plugins.setSearchDirs({plugins.officialPluginsDir()}, {userDir},
                                  {QCoreApplication::applicationDirPath()});

            QSignalSpy inspectSpy(&plugins, &miaopic::PluginController::pluginInspectCompleted);
            plugins.inspectPluginSource(stagedPyDir);
            QTRY_COMPARE_WITH_TIMEOUT(inspectSpy.count(), 1, 5000);
            QCOMPARE(inspectSpy.at(0).at(0).toBool(), true);
            const QVariantMap preview = inspectSpy.at(0).at(1).toMap();
            QCOMPARE(preview.value(QStringLiteral("runtime")).toString(), QStringLiteral("python"));

            QSignalSpy importSpy(&plugins, &miaopic::PluginController::pluginImportCompleted);
            plugins.importPlugin(stagedPyDir, true);
            QTRY_COMPARE_WITH_TIMEOUT(importSpy.count(), 1, 5000);
            QCOMPARE(importSpy.at(0).at(0).toBool(), true);
            QTRY_VERIFY_WITH_TIMEOUT(plugins.plugins().size() >= 2, 5000);

            // 若导入后检测到 Python 运行时就绪，直接运行并验证自定义 metaLabels 映射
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
