#include "controllers/PluginController.h"

#include <QCoreApplication>
#include <QDir>
#include <QFile>
#include <QJSEngine>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QStandardPaths>

#include <type_traits>

#include "bridge/BridgeDispatcher.h"
#include "controllers/AppShellController.h"
#include "controllers/EngineController.h"
#include "controllers/LibraryController.h"
#include "controllers/OrganizeController.h"
#include "miaopic_ffi.h"

namespace miaopic {

static_assert(!std::is_default_constructible_v<PluginController>,
              "QML_SINGLETON 必须不可默认构造，确保 Qt 6 调用 create() 工厂方法");

PluginController* PluginController::s_instance = nullptr;

namespace {

QString builtinMetaDisplayLabel(const QString& key) {
    if (key == QStringLiteral("ai.prompt")) return QStringLiteral("正向提示词");
    if (key == QStringLiteral("ai.negative_prompt")) return QStringLiteral("负向提示词");
    if (key == QStringLiteral("ai.model")) return QStringLiteral("生成模型");
    if (key == QStringLiteral("ai.sampler")) return QStringLiteral("采样器");
    if (key == QStringLiteral("ai.steps")) return QStringLiteral("迭代步数");
    if (key == QStringLiteral("ai.cfg")) return QStringLiteral("CFG 引导");
    if (key == QStringLiteral("ai.seed")) return QStringLiteral("随机种子");
    if (key == QStringLiteral("ai.engine")) return QStringLiteral("生成引擎");
    if (key == QStringLiteral("ai.workflow_nodes")) return QStringLiteral("工作流节点数");
    if (key == QStringLiteral("exif.make")) return QStringLiteral("相机品牌");
    if (key == QStringLiteral("exif.model")) return QStringLiteral("相机型号");
    if (key == QStringLiteral("exif.software")) return QStringLiteral("处理软件");
    if (key == QStringLiteral("exif.iso")) return QStringLiteral("ISO 感光度");
    if (key == QStringLiteral("exif.exposure")) return QStringLiteral("快门速度");
    if (key == QStringLiteral("exif.fnumber")) return QStringLiteral("光圈 F 值");
    if (key == QStringLiteral("exif.focal_length")) return QStringLiteral("焦距 (mm)");
    return key;
}

QJsonArray toJsonArray(const QStringList& list) {
    QJsonArray arr;
    for (const QString& s : list) {
        if (!s.isEmpty()) arr.append(s);
    }
    return arr;
}

QString normalizeExt(const QString& raw) {
    QString clean = raw.trimmed().toLower();
    if (clean.startsWith(QLatin1Char('.'))) clean.remove(0, 1);
    return clean;
}

}  // namespace

PluginController::PluginController(QObject* parent) : QObject(parent) {
    m_magickStatus = QVariantMap{
        {QStringLiteral("available"), false},
        {QStringLiteral("binPath"), QString()},
        {QStringLiteral("source"), QString()},
        {QStringLiteral("maxConcurrency"), 2},
    };
}

void PluginController::setSingletonInstance(PluginController* instance) {
    s_instance = instance;
}

PluginController* PluginController::create(QQmlEngine* qmlEngine, QJSEngine* jsEngine) {
    Q_UNUSED(qmlEngine);
    Q_UNUSED(jsEngine);
    Q_ASSERT(s_instance != nullptr);
    QJSEngine::setObjectOwnership(s_instance, QJSEngine::CppOwnership);
    return s_instance;
}

void PluginController::initialize(EngineController* engineCtrl, LibraryController* libraryCtrl,
                                  OrganizeController* organizeCtrl, AppShellController* shellCtrl) {
    m_engine = engineCtrl;
    m_library = libraryCtrl;
    m_organize = organizeCtrl;
    m_shell = shellCtrl;

    resolveDefaultDirs();
    loadDisabledIds();

    if (m_organize != nullptr) {
        connect(m_organize, &OrganizeController::detailChanged, this, [this]() {
            const QString aid = m_organize->activeDetailAssetId();
            if (aid.isEmpty()) {
                clearAssetMeta();
            } else if (aid != m_metaAssetId) {
                loadAssetMeta(aid);
            }
        });
    }
    if (m_library != nullptr) {
        connect(m_library, &LibraryController::libraryStateChanged, this, [this]() {
            refreshPlugins();
            if (!m_metaAssetId.isEmpty()) {
                loadAssetMeta(m_metaAssetId);
            }
        });
    }

    refreshPlugins();
}

void PluginController::setSearchDirs(const QStringList& officialDirs, const QStringList& userDirs,
                                     const QStringList& binDirs) {
    m_officialDirs = officialDirs;
    m_userDirs = userDirs;
    m_binDirs = binDirs;
    m_officialPluginsDir = officialDirs.isEmpty() ? QString() : officialDirs.first();
    m_userPluginsDir = userDirs.isEmpty() ? QString() : userDirs.first();
    emit pluginsChanged();
}

void PluginController::resolveDefaultDirs() {
    m_officialDirs.clear();
    m_userDirs.clear();
    m_binDirs.clear();

    const QString appDir = QCoreApplication::applicationDirPath();
    m_binDirs.append(appDir);

    QDir probe(appDir);
    const QStringList relCandidates = {
        QStringLiteral("plugins-official"),
        QStringLiteral("v3/plugins-official"),
        QStringLiteral("v2-qt/plugins-official"),
    };
    for (int depth = 0; depth < 7; ++depth) {
        bool found = false;
        for (const QString& rel : relCandidates) {
            const QString cand = probe.filePath(rel);
            if (QDir(cand).exists()) {
                m_officialPluginsDir = QDir(cand).absolutePath();
                m_officialDirs.append(m_officialPluginsDir);
                QDir rootDir(m_officialPluginsDir);
                rootDir.cdUp();
                const QString dbgBin = rootDir.filePath(QStringLiteral("target/debug"));
                const QString relBin = rootDir.filePath(QStringLiteral("target/release"));
                if (QDir(dbgBin).exists()) m_binDirs.append(QDir(dbgBin).absolutePath());
                if (QDir(relBin).exists()) m_binDirs.append(QDir(relBin).absolutePath());
                found = true;
                break;
            }
        }
        if (found || !probe.cdUp()) {
            break;
        }
    }

    const QString envUser = qEnvironmentVariable("MIAOPIC_PLUGINS_DIR").trimmed();
    if (!envUser.isEmpty()) {
        m_userPluginsDir = QDir(envUser).absolutePath();
        m_userDirs.append(m_userPluginsDir);
    }
    const QString appData = QStandardPaths::writableLocation(QStandardPaths::AppLocalDataLocation);
    if (!appData.isEmpty()) {
        const QString defaultUserDir = QDir(appData).filePath(QStringLiteral("plugins"));
        if (m_userPluginsDir.isEmpty()) {
            m_userPluginsDir = defaultUserDir;
        }
        if (!m_userDirs.contains(defaultUserDir)) {
            m_userDirs.append(defaultUserDir);
        }
    }
}

QString PluginController::currentDbPath() const {
    return (m_library != nullptr) ? m_library->currentDbPath() : QString();
}

QString PluginController::pluginDataDirFor(const QString& pluginId) const {
    if (pluginId.isEmpty()) return QString();
    const QString appData = QStandardPaths::writableLocation(QStandardPaths::AppLocalDataLocation);
    if (appData.isEmpty()) return QString();
    return QDir(appData).filePath(QStringLiteral("plugin-data/") + pluginId);
}

QString PluginController::resolveMetaLabel(const QString& key) const {
    const auto it = m_metaLabels.constFind(key);
    if (it != m_metaLabels.constEnd() && !it->isEmpty()) {
        return *it;
    }
    return builtinMetaDisplayLabel(key);
}

QJsonObject PluginController::baseRootsPayload() const {
    QJsonObject obj;
    obj.insert(QStringLiteral("officialDirs"), toJsonArray(m_officialDirs));
    obj.insert(QStringLiteral("userDirs"), toJsonArray(m_userDirs));
    obj.insert(QStringLiteral("binDirs"), toJsonArray(m_binDirs));
    QStringList disabledList(m_disabledIds.cbegin(), m_disabledIds.cend());
    disabledList.sort();
    obj.insert(QStringLiteral("disabledIds"), toJsonArray(disabledList));
    return obj;
}

void PluginController::setRunning(bool value, const QString& pluginId) {
    const QString nextId = value ? pluginId : QString();
    if (m_running == value && m_runningPluginId == nextId) return;
    m_running = value;
    m_runningPluginId = nextId;
    emit runningChanged();
}

void PluginController::setImporting(bool value) {
    if (m_importing == value) return;
    m_importing = value;
    emit importingChanged();
}

void PluginController::showToast(const QString& text, const QString& tone) {
    if (m_shell != nullptr && !text.isEmpty()) {
        m_shell->showToast(text, tone);
    }
}

void PluginController::rebuildActionLists() {
    QVariantList insp;
    QVariantList multi;
    QVariantList ctx;
    QVariantList palette;
    QVariantList preview;
    m_metaLabels.clear();
    m_pluginNames.clear();

    for (const QVariant& v : m_plugins) {
        const QVariantMap p = v.toMap();
        const QString pid = p.value(QStringLiteral("id")).toString();
        const QString pname = p.value(QStringLiteral("name")).toString();
        m_pluginNames.insert(pid, pname);

        const QVariantMap labels = p.value(QStringLiteral("metaLabels")).toMap();
        for (auto it = labels.cbegin(); it != labels.cend(); ++it) {
            const QString val = it.value().toString().trimmed();
            if (!val.isEmpty()) {
                m_metaLabels.insert(it.key(), val);
            }
        }

        if (!p.value(QStringLiteral("enabled"), true).toBool() ||
            !p.value(QStringLiteral("entryResolved"), false).toBool()) {
            continue;
        }
        const QVariantList actions = p.value(QStringLiteral("actions")).toList();
        for (const QVariant& av : actions) {
            QVariantMap act = av.toMap();
            act.insert(QStringLiteral("pluginId"), pid);
            act.insert(QStringLiteral("pluginName"), pname);
            const QVariantList placements = act.value(QStringLiteral("placements")).toList();
            bool inInsp = false;
            bool inMulti = false;
            bool inCtx = false;
            bool inPalette = false;
            bool inPreview = false;
            for (const QVariant& pl : placements) {
                const QString s = pl.toString();
                if (s == QStringLiteral("inspector")) inInsp = true;
                if (s == QStringLiteral("multiSelectBar")) inMulti = true;
                if (s == QStringLiteral("contextMenu")) inCtx = true;
                if (s == QStringLiteral("commandPalette")) inPalette = true;
                if (s == QStringLiteral("previewBar")) inPreview = true;
            }
            if (inInsp) insp.append(act);
            if (inMulti) multi.append(act);
            if (inCtx) ctx.append(act);
            if (inPalette) palette.append(act);
            if (inPreview) preview.append(act);
        }
    }
    m_inspectorActions = insp;
    m_multiSelectActions = multi;
    m_contextMenuActions = ctx;
    m_commandPaletteActions = palette;
    m_previewBarActions = preview;
}

QVariantList PluginController::filterActionsByExt(const QVariantList& source,
                                                  const QString& extension) const {
    const QString normExt = normalizeExt(extension);
    QVariantList out;
    for (const QVariant& v : source) {
        const QVariantMap act = v.toMap();
        const QVariantList whenList = act.value(QStringLiteral("whenExtensions")).toList();
        if (!whenList.isEmpty() && !normExt.isEmpty()) {
            bool matched = false;
            for (const QVariant& wv : whenList) {
                if (normalizeExt(wv.toString()) == normExt) {
                    matched = true;
                    break;
                }
            }
            if (!matched) continue;
        }
        out.append(act);
    }
    return out;
}

QVariantList PluginController::inspectorActionsFor(const QString& extension) const {
    return filterActionsByExt(m_inspectorActions, extension);
}

QVariantList PluginController::previewBarActionsFor(const QString& extension) const {
    return filterActionsByExt(m_previewBarActions, extension);
}

QVariantList PluginController::contextMenuActionsFor(const QStringList& extensions,
                                                     int selectionCount) const {
    if (selectionCount <= 0) return {};
    QSet<QString> normExts;
    for (const QString& e : extensions) {
        const QString clean = normalizeExt(e);
        if (!clean.isEmpty()) normExts.insert(clean);
    }
    QVariantList out;
    for (const QVariant& v : m_contextMenuActions) {
        const QVariantMap act = v.toMap();
        const QString sel = act.value(QStringLiteral("selection")).toString().toLower();
        if (sel == QStringLiteral("single") && selectionCount != 1) continue;
        if (sel == QStringLiteral("multiple") && selectionCount < 2) continue;

        const QVariantList whenList = act.value(QStringLiteral("whenExtensions")).toList();
        if (!whenList.isEmpty()) {
            QSet<QString> allowed;
            for (const QVariant& wv : whenList) {
                const QString w = normalizeExt(wv.toString());
                if (!w.isEmpty()) allowed.insert(w);
            }
            bool anyMatch = normExts.isEmpty();
            for (const QString& ext : normExts) {
                if (allowed.contains(ext)) {
                    anyMatch = true;
                    break;
                }
            }
            if (!anyMatch) continue;
        }
        out.append(act);
    }
    return out;
}

void PluginController::refreshPlugins() {
    if (m_engine == nullptr || !m_engine->ready()) return;
    BridgeDispatcher& dispatcher = m_engine->dispatcher();
    const QByteArray reqBytes = QJsonDocument(baseRootsPayload()).toJson(QJsonDocument::Compact);
    const QByteArray dbUtf8 = currentDbPath().toUtf8();
    const char* dbPtr = dbUtf8.isEmpty() ? nullptr : dbUtf8.constData();

    const uint64_t reqId = dispatcher.registerRequest([this](const FfiCallResult& res) {
        if (!res.isOk()) return;
        const QJsonObject root = QJsonDocument::fromJson(res.payloadJsonUtf8).object();
        QVariantList list;
        const QJsonArray arr = root.value(QStringLiteral("plugins")).toArray();
        for (const QJsonValue& item : arr) {
            QVariantMap m = item.toObject().toVariantMap();
            const QString pid = m.value(QStringLiteral("id")).toString();
            m.insert(QStringLiteral("enabled"), !m_disabledIds.contains(pid));
            list.append(m);
        }
        m_plugins = list;
        m_searchFields = root.value(QStringLiteral("registeredSearchFields")).toArray().toVariantList();
        rebuildActionLists();
        emit pluginsChanged();

        if (root.contains(QStringLiteral("magickStatus"))) {
            m_magickStatus = root.value(QStringLiteral("magickStatus")).toObject().toVariantMap();
            emit magickStatusChanged();
        }
    });

    const FfiCallResult sub = FfiCallResult::takeRaw(miaopic_plugin_list_async(
        m_engine->engineHandle().raw(), reqId, reqBytes.constData(), dbPtr,
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!sub.isOk()) {
        dispatcher.cancelRequest(reqId);
    }
}

void PluginController::loadAssetMeta(const QString& assetId) {
    m_metaAssetId = assetId;
    if (assetId.isEmpty() || m_engine == nullptr || !m_engine->ready()) {
        clearAssetMeta();
        return;
    }
    const QString dbPath = currentDbPath();
    if (dbPath.isEmpty()) {
        clearAssetMeta();
        return;
    }
    const uint64_t seq = ++m_metaReqSeq;
    BridgeDispatcher& dispatcher = m_engine->dispatcher();
    const QByteArray dbUtf8 = dbPath.toUtf8();
    const QByteArray aidUtf8 = assetId.toUtf8();

    const uint64_t reqId = dispatcher.registerRequest([this, seq](const FfiCallResult& res) {
        if (seq != m_metaReqSeq) return;
        if (!res.isOk()) {
            m_activeAssetMeta.clear();
            emit activeAssetMetaChanged();
            return;
        }
        const QJsonObject root = QJsonDocument::fromJson(res.payloadJsonUtf8).object();
        const QJsonArray arr = root.value(QStringLiteral("items")).toArray();
        QVariantList list;
        for (const QJsonValue& item : arr) {
            QVariantMap m = item.toObject().toVariantMap();
            const QString key = m.value(QStringLiteral("metaKey")).toString();
            const QString pid = m.value(QStringLiteral("pluginId")).toString();
            m.insert(QStringLiteral("label"), resolveMetaLabel(key));
            m.insert(QStringLiteral("pluginName"), m_pluginNames.value(pid, pid));
            list.append(m);
        }
        m_activeAssetMeta = list;
        emit activeAssetMetaChanged();
    });

    const FfiCallResult sub = FfiCallResult::takeRaw(miaopic_plugin_asset_meta_async(
        m_engine->engineHandle().raw(), reqId, dbUtf8.constData(), aidUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!sub.isOk()) {
        dispatcher.cancelRequest(reqId);
    }
}

void PluginController::clearAssetMeta() {
    ++m_metaReqSeq;
    m_metaAssetId.clear();
    if (!m_activeAssetMeta.isEmpty()) {
        m_activeAssetMeta.clear();
        emit activeAssetMetaChanged();
    }
}

void PluginController::loadDisabledIds() {
    m_disabledIds.clear();
    if (QStandardPaths::isTestModeEnabled()) return;
    const QString appData = QStandardPaths::writableLocation(QStandardPaths::AppLocalDataLocation);
    if (appData.isEmpty()) return;
    QFile f(QDir(appData).filePath(QStringLiteral("plugin-state.json")));
    if (!f.open(QIODevice::ReadOnly)) return;
    const QJsonObject root = QJsonDocument::fromJson(f.readAll()).object();
    const QJsonArray arr = root.value(QStringLiteral("disabledIds")).toArray();
    for (const QJsonValue& v : arr) {
        const QString id = v.toString().trimmed();
        if (!id.isEmpty()) m_disabledIds.insert(id);
    }
}

void PluginController::saveDisabledIds() const {
    if (QStandardPaths::isTestModeEnabled()) return;
    const QString appData = QStandardPaths::writableLocation(QStandardPaths::AppLocalDataLocation);
    if (appData.isEmpty()) return;
    QDir().mkpath(appData);
    QJsonArray arr;
    QStringList sorted(m_disabledIds.cbegin(), m_disabledIds.cend());
    sorted.sort();
    for (const QString& id : sorted) {
        arr.append(id);
    }
    QJsonObject root;
    root.insert(QStringLiteral("disabledIds"), arr);
    QFile f(QDir(appData).filePath(QStringLiteral("plugin-state.json")));
    if (f.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
        f.write(QJsonDocument(root).toJson(QJsonDocument::Indented));
    }
}

}  // namespace miaopic
