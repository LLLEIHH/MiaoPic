#pragma once

#include <QObject>
#include <QQmlEngine>
#include <QSet>
#include <QString>
#include <QStringList>
#include <QVariantList>
#include <QVariantMap>

#include <cstdint>

namespace miaopic {

class AppShellController;
class EngineController;
class LibraryController;
class OrganizeController;

/// Step 2.1 Sidecar 进程隔离插件控制器（QML 单例）：
/// 统一管理官方/第三方 Sidecar 插件发现、启停状态、隔离动作执行（超时熔断/崩溃隔离）、
/// 检查器 EXIF/AI 扩展元数据面板与 ImageMagick Tier 2 配置面板。
class PluginController : public QObject {
    Q_OBJECT
    QML_ELEMENT
    QML_SINGLETON

    Q_PROPERTY(QVariantList plugins READ plugins NOTIFY pluginsChanged)
    Q_PROPERTY(QVariantList inspectorActions READ inspectorActions NOTIFY pluginsChanged)
    Q_PROPERTY(QVariantList multiSelectActions READ multiSelectActions NOTIFY pluginsChanged)
    Q_PROPERTY(QVariantList activeAssetMeta READ activeAssetMeta NOTIFY activeAssetMetaChanged)
    Q_PROPERTY(QVariantMap magickStatus READ magickStatus NOTIFY magickStatusChanged)
    Q_PROPERTY(bool running READ running NOTIFY runningChanged)
    Q_PROPERTY(QString lastSummary READ lastSummary NOTIFY lastSummaryChanged)
    Q_PROPERTY(QString officialPluginsDir READ officialPluginsDir CONSTANT)

public:
    explicit PluginController(QObject* parent);
    ~PluginController() override = default;

    static void setSingletonInstance(PluginController* instance);
    static PluginController* create(QQmlEngine* qmlEngine, QJSEngine* jsEngine);

    void initialize(EngineController* engineCtrl, LibraryController* libraryCtrl,
                    OrganizeController* organizeCtrl, AppShellController* shellCtrl);

    /// 测试或外部环境可覆写插件目录与 Sidecar 二进制搜索目录。
    void setSearchDirs(const QStringList& officialDirs, const QStringList& userDirs,
                       const QStringList& binDirs);

    Q_INVOKABLE void refreshPlugins();
    Q_INVOKABLE void loadAssetMeta(const QString& assetId);
    Q_INVOKABLE void clearAssetMeta();
    Q_INVOKABLE void runAction(const QString& pluginId, const QString& actionId,
                               const QStringList& assetIds,
                               const QVariantMap& options = QVariantMap());
    Q_INVOKABLE void setPluginEnabled(const QString& pluginId, bool enabled);
    Q_INVOKABLE void configureMagick(const QString& userPath, int maxConcurrency = 2);
    Q_INVOKABLE void cleanupPluginData(const QString& pluginId);
    Q_INVOKABLE QVariantList contextMenuActionsFor(const QStringList& extensions,
                                                   int selectionCount) const;

    [[nodiscard]] QVariantList plugins() const { return m_plugins; }
    [[nodiscard]] QVariantList inspectorActions() const { return m_inspectorActions; }
    [[nodiscard]] QVariantList multiSelectActions() const { return m_multiSelectActions; }
    [[nodiscard]] QVariantList activeAssetMeta() const { return m_activeAssetMeta; }
    [[nodiscard]] QVariantMap magickStatus() const { return m_magickStatus; }
    [[nodiscard]] bool running() const noexcept { return m_running; }
    [[nodiscard]] QString lastSummary() const { return m_lastSummary; }
    [[nodiscard]] QString officialPluginsDir() const { return m_officialPluginsDir; }

signals:
    void pluginsChanged();
    void activeAssetMetaChanged();
    void magickStatusChanged();
    void runningChanged();
    void lastSummaryChanged();
    void actionCompleted(const QString& pluginId, const QString& actionId, bool ok,
                         const QString& summary);

private:
    void resolveDefaultDirs();
    void rebuildActionLists();
    void setRunning(bool value);
    void showToast(const QString& text, const QString& tone = QStringLiteral("info"));
    [[nodiscard]] QString currentDbPath() const;
    [[nodiscard]] QJsonObject baseRootsPayload() const;

    static PluginController* s_instance;

    EngineController* m_engine = nullptr;
    LibraryController* m_library = nullptr;
    OrganizeController* m_organize = nullptr;
    AppShellController* m_shell = nullptr;

    QString m_officialPluginsDir;
    QStringList m_officialDirs;
    QStringList m_userDirs;
    QStringList m_binDirs;

    QSet<QString> m_disabledIds;
    QVariantList m_plugins;
    QVariantList m_inspectorActions;
    QVariantList m_multiSelectActions;
    QVariantList m_contextMenuActions;
    QVariantList m_activeAssetMeta;
    QVariantMap m_magickStatus;
    QString m_metaAssetId;
    uint64_t m_metaReqSeq = 0;
    bool m_running = false;
    QString m_lastSummary;
};

}  // namespace miaopic
