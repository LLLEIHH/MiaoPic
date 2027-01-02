#pragma once

#include <QHash>
#include <QObject>
#include <QPair>
#include <QQmlEngine>
#include <QSet>
#include <QString>
#include <QStringList>
#include <QUrl>
#include <QVariantList>
#include <QVariantMap>
#include <QVector>

#include <cstdint>

#include "bridge/SafeCallbackRegistry.h"
#include "controllers/ControllerCommon.h"

namespace miaopic {

class AppShellController;
class EngineController;
class LibraryController;
class OrganizeController;

/// MiaoPic v3 Sidecar 进程隔离插件控制器（QML 单例）：
/// 统一管理官方/第三方 Sidecar 插件发现、包/目录导入与预检、安全卸载、声明式设置、
/// 启停状态、隔离动作执行与中止、全界面挂载点与检查器扩展元数据面板。
class PluginController : public QObject {
    Q_OBJECT
    QML_ELEMENT
    QML_SINGLETON

    Q_PROPERTY(QVariantList plugins READ plugins NOTIFY pluginsChanged)
    Q_PROPERTY(QVariantList inspectorActions READ inspectorActions NOTIFY pluginsChanged)
    Q_PROPERTY(QVariantList multiSelectActions READ multiSelectActions NOTIFY pluginsChanged)
    Q_PROPERTY(QVariantList commandPaletteActions READ commandPaletteActions NOTIFY pluginsChanged)
    Q_PROPERTY(QVariantList previewBarActions READ previewBarActions NOTIFY pluginsChanged)
    Q_PROPERTY(QVariantList searchFields READ searchFields NOTIFY pluginsChanged)
    Q_PROPERTY(QVariantList activeAssetMeta READ activeAssetMeta NOTIFY activeAssetMetaChanged)
    Q_PROPERTY(QVariantMap l3CodecStatus READ l3CodecStatus NOTIFY l3CodecStatusChanged)
    Q_PROPERTY(bool running READ running NOTIFY runningChanged)
    Q_PROPERTY(QString runningPluginId READ runningPluginId NOTIFY runningChanged)
    Q_PROPERTY(double progressPercent READ progressPercent NOTIFY progressChanged)
    Q_PROPERTY(QString progressMessage READ progressMessage NOTIFY progressChanged)
    Q_PROPERTY(bool importing READ importing NOTIFY importingChanged)
    Q_PROPERTY(QString lastSummary READ lastSummary NOTIFY lastSummaryChanged)
    Q_PROPERTY(bool videoEngineAvailable READ videoEngineAvailable NOTIFY videoEngineAvailableChanged)

public:
    explicit PluginController(QObject* parent);
    ~PluginController() override;

    MIAOPIC_QML_SINGLETON(PluginController);

    void initialize(EngineController* engineCtrl, LibraryController* libraryCtrl,
                    OrganizeController* organizeCtrl, AppShellController* shellCtrl,
                    const QString& customConfigDir = QString());

    /// 测试或外部环境可覆写插件目录与 Sidecar 二进制搜索目录。
    void setSearchDirs(const QStringList& officialDirs, const QStringList& userDirs,
                       const QStringList& binDirs);

    Q_INVOKABLE void refreshPlugins();
    void loadAssetMeta(const QString& assetId);
    void clearAssetMeta();
    Q_INVOKABLE void runAction(const QString& pluginId, const QString& actionId,
                               const QStringList& assetIds,
                               const QVariantMap& options = QVariantMap(),
                               const QString& placement = QString());
    Q_INVOKABLE bool hasEnabledAction(const QString& pluginId, const QString& actionId) const;
    Q_INVOKABLE void cancelRunningAction();
    Q_INVOKABLE void setPluginEnabled(const QString& pluginId, bool enabled);
    void refreshL3Codecs();
    Q_INVOKABLE void openL3CodecsDir();
    Q_INVOKABLE void cleanupPluginData(const QString& pluginId);

    // 导入预检 / 导入安装 / 卸载 / 声明式设置 / 目录操作
    Q_INVOKABLE void inspectPluginSource(const QString& pathOrUrl);
    Q_INVOKABLE void importPlugin(const QString& pathOrUrl, bool overwrite = true);
    Q_INVOKABLE void uninstallPlugin(const QString& pluginId, bool cleanupData = true);
    Q_INVOKABLE void savePluginSettings(const QString& pluginId, const QVariantMap& settings);
    Q_INVOKABLE void openUserPluginsDir();
    Q_INVOKABLE QString urlToLocalPath(const QUrl& url) const { return AppPaths::urlToNativePath(url); }

    Q_INVOKABLE QVariantList contextMenuActionsFor(const QStringList& extensions,
                                                   int selectionCount) const;
    Q_INVOKABLE QVariantList inspectorActionsFor(const QString& ext) const {
        return filterActionsByExt(m_inspectorActions, ext);
    }
    Q_INVOKABLE QVariantList previewBarActionsFor(const QString& ext) const {
        return filterActionsByExt(m_previewBarActions, ext);
    }

    [[nodiscard]] QVariantList plugins() const { return m_plugins; }
    [[nodiscard]] QVariantList inspectorActions() const { return m_inspectorActions; }
    [[nodiscard]] QVariantList multiSelectActions() const { return m_multiSelectActions; }
    [[nodiscard]] QVariantList commandPaletteActions() const { return m_commandPaletteActions; }
    [[nodiscard]] QVariantList previewBarActions() const { return m_previewBarActions; }
    [[nodiscard]] QVariantList searchFields() const { return m_searchFields; }
    [[nodiscard]] QVariantList activeAssetMeta() const { return m_activeAssetMeta; }
    [[nodiscard]] QVariantMap l3CodecStatus() const { return m_l3CodecStatus; }
    [[nodiscard]] bool running() const noexcept { return m_running; }
    [[nodiscard]] QString runningPluginId() const { return m_runningPluginId; }
    [[nodiscard]] double progressPercent() const noexcept { return m_progressPercent; }
    [[nodiscard]] QString progressMessage() const { return m_progressMessage; }
    [[nodiscard]] bool importing() const noexcept { return m_importing; }
    [[nodiscard]] QString lastSummary() const { return m_lastSummary; }
    [[nodiscard]] bool videoEngineAvailable() const noexcept { return m_videoEngineAvailable; }
    [[nodiscard]] QString officialPluginsDir() const { return m_officialPluginsDir; }
    [[nodiscard]] QString userPluginsDir() const { return m_userPluginsDir; }
    [[nodiscard]] QStringList officialDirs() const { return m_officialDirs; }
    [[nodiscard]] QStringList binDirs() const { return m_binDirs; }
    void onStorePluginInstalled(const QString& pluginId);
    void prepareUnloadVideoEngine();
    void syncVideoEngineRuntime();

signals:
    void pluginsChanged();
    void activeAssetMetaChanged();
    void l3CodecStatusChanged();
    void runningChanged();
    void progressChanged();
    void importingChanged();
    void lastSummaryChanged();
    void videoEngineAvailableChanged();
    void actionCompleted(const QString& pluginId, const QString& actionId, bool ok,
                         const QString& summary);
    void actionInputRequested(const QString& pluginId, const QString& actionId,
                              const QVariantMap& actionMeta, const QStringList& assetIds,
                              const QString& placement, const QVariantMap& pluginSettings);
    void openLibraryRequested(const QString& dbPath);
    void pluginInspectCompleted(bool ok, const QVariantMap& preview, const QString& error);
    void pluginImportCompleted(bool ok, const QVariantMap& report, const QString& error);
    void pluginUninstallCompleted(const QString& pluginId, bool ok, const QString& message);

private:
    static void onProgressEventStatic(const char* eventType, const char* payloadJson,
                                      void* userData) noexcept;
    void handleProgressOnGui(const QByteArray& payloadJsonUtf8);
    void resetProgress();
    void resolveDefaultDirs();
    void syncVideoEngineFromDirs();
    void syncVideoEngineFromPlugins();
    void updateVideoEngineAvailability(bool available, bool notifyLibraryOnGain);
    [[nodiscard]] QString pluginStateFilePath() const { return m_stateFilePath; }
    void refreshPluginsInternal(bool includeL3);
    void loadDisabledIds();
    void saveDisabledIds() const;
    void rebuildActionLists();
    void setRunning(bool value, const QString& pluginId = QString());
    void removeRunningRequest(uint64_t reqId);
    void cancelAllRunningActionsSilent();
    void adjustImportOps(int delta);
    void adjustUninstallOps(int delta);
    void showToast(const QString& text, const QString& tone = QStringLiteral("info"));
    [[nodiscard]] QString currentDbPath() const;
    [[nodiscard]] QString pluginDataDirFor(const QString& pluginId) const;
    [[nodiscard]] QString resolveMetaLabel(const QString& key) const;
    [[nodiscard]] QJsonObject baseRootsPayload() const;
    [[nodiscard]] QVariantList filterActionsByExt(const QVariantList& source,
                                                  const QString& extension) const;
    [[nodiscard]] QVariantMap findActionMeta(const QString& pluginId, const QString& actionId,
                                             QVariantMap* outSettings) const;

    EngineController* m_engine = nullptr;
    LibraryController* m_library = nullptr;
    OrganizeController* m_organize = nullptr;
    AppShellController* m_shell = nullptr;

    QString m_stateFilePath;
    QString m_officialPluginsDir;
    QString m_userPluginsDir;
    QStringList m_officialDirs;
    QStringList m_userDirs;
    QStringList m_binDirs;

    QSet<QString> m_disabledIds;
    QHash<QString, QString> m_metaLabels;
    QHash<QString, QString> m_pluginNames;
    QVariantList m_plugins;
    QVariantList m_inspectorActions;
    QVariantList m_multiSelectActions;
    QVariantList m_contextMenuActions;
    QVariantList m_commandPaletteActions;
    QVariantList m_previewBarActions;
    QVariantList m_searchFields;
    QVariantList m_activeAssetMeta;
    QVariantMap m_l3CodecStatus;
    QString m_metaAssetId;
    uint64_t m_listReqSeq = 0;
    uint64_t m_metaReqSeq = 0;
    uint64_t m_l3Seq = 0;
    QString m_lastListDbKey;
    uint64_t m_lastListEpoch = 0;
    QVector<QPair<uint64_t, QString>> m_runningRequests;
    bool m_running = false;
    QString m_runningPluginId;
    double m_progressPercent = -1.0;
    QString m_progressMessage;
    int m_importOpCount = 0;
    int m_uninstallOpCount = 0;
    bool m_importing = false;
    QString m_lastSummary;
    QString m_lastInspectedPluginId;
    bool m_videoEngineAvailable = false;
    SafeEventHandle m_progressEventHandle;
};

}  // namespace miaopic
