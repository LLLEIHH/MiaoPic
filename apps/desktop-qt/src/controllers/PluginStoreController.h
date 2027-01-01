#pragma once

#include <QDateTime>
#include <QObject>
#include <QQmlEngine>
#include <QString>
#include <QVariantList>
#include <QVariantMap>

#include <cstdint>

#include "bridge/SafeCallbackRegistry.h"
#include "controllers/ControllerCommon.h"

namespace miaopic {

class AppShellController;
class EngineController;
class PluginController;
class UpdateController;

/// MiaoPic 内置插件商店控制器（QML 单例，严格锁定 `LLLEIHH/MiaoPic-Plugins`）。
///
/// 职责：
/// 1. 复用 UpdateController 的网络源偏好（自动 / 国内加速镜像 / GitHub 官方直连）拉取 `registry.json`；
/// 2. 结合本地 `PluginController::plugins()` 实时演算每个商店插件的状态（未安装 / 已安装 / 可更新 / 不兼容 / 官方内置）；
/// 3. 驱动带实时进度流、SHA-256 强校验与 manifest 二次核验的 Sidecar `.mplugin` 下载与原子安装。
class PluginStoreController : public QObject {
    Q_OBJECT
    QML_ELEMENT
    QML_SINGLETON

    Q_PROPERTY(QVariantList items READ items NOTIFY itemsChanged)
    Q_PROPERTY(int totalCount READ totalCount NOTIFY itemsChanged)
    Q_PROPERTY(int updateCount READ updateCount NOTIFY itemsChanged)
    Q_PROPERTY(bool loading READ loading NOTIFY loadingChanged)
    Q_PROPERTY(bool loadedOnce READ loadedOnce NOTIFY loadedOnceChanged)
    Q_PROPERTY(bool fromCache READ fromCache NOTIFY catalogMetaChanged)
    Q_PROPERTY(QString usedSource READ usedSource NOTIFY catalogMetaChanged)
    Q_PROPERTY(QString updatedAt READ updatedAt NOTIFY catalogMetaChanged)
    Q_PROPERTY(QString errorMessage READ errorMessage NOTIFY errorMessageChanged)
    Q_PROPERTY(QString staleWarning READ staleWarning NOTIFY catalogMetaChanged)
    Q_PROPERTY(QString repoSlug READ repoSlug CONSTANT)
    Q_PROPERTY(QString repoUrl READ repoUrl CONSTANT)

    Q_PROPERTY(bool busy READ busy NOTIFY transferStateChanged)
    Q_PROPERTY(QString activePluginId READ activePluginId NOTIFY transferStateChanged)
    Q_PROPERTY(QString activeStage READ activeStage NOTIFY transferStateChanged)
    Q_PROPERTY(qint64 downloadedBytes READ downloadedBytes NOTIFY progressChanged)
    Q_PROPERTY(qint64 totalBytes READ totalBytes NOTIFY progressChanged)
    Q_PROPERTY(double downloadProgress READ downloadProgress NOTIFY progressChanged)

public:
    explicit PluginStoreController(QObject* parent);
    ~PluginStoreController() override;

    MIAOPIC_QML_SINGLETON(PluginStoreController);

    static constexpr qint64 kCatalogRefreshCooldownMs = 15LL * 60 * 1000;

    void initialize(EngineController* engineCtrl, PluginController* pluginCtrl,
                    UpdateController* updateCtrl, AppShellController* shellCtrl,
                    const QString& customConfigDir = QString());
    void shutdown();

    /// 进入商店分区时调用：立即加载本地缓存，若超过刷新冷却期或从未联网拉取则自动后台刷新。
    Q_INVOKABLE void ensureCatalogLoaded();
    /// 主动从 `LLLEIHH/MiaoPic-Plugins` 拉取最新 `registry.json`。
    Q_INVOKABLE void refreshCatalog(bool forceRefresh = true);
    /// 下载并原子安装/更新指定商店插件（后端强制锁定仓库、SHA-256 与 manifest 一致性核验）。
    Q_INVOKABLE void installPlugin(const QString& pluginId);
    /// 取消当前正在进行的商店插件下载。
    Q_INVOKABLE void cancelDownload();
    /// 在外部浏览器中打开官方插件仓库。
    Q_INVOKABLE void openStoreRepo() const;
    /// 安全打开插件详情中的外部 HTTPS 链接。
    Q_INVOKABLE void openExternalUrl(const QString& url) const;

    /// 供自动化测试注入远端原始目录以验证状态合并与 SemVer 更新检测（不触网）。
    void applyRawCatalogForTest(const QVariantList& rawPlugins, const QString& updatedAt = QString(),
                                bool fromCache = false);

    [[nodiscard]] QVariantList items() const { return m_items; }
    [[nodiscard]] int totalCount() const noexcept { return static_cast<int>(m_items.size()); }
    [[nodiscard]] int updateCount() const noexcept { return m_updateCount; }
    [[nodiscard]] bool loading() const noexcept { return m_loading; }
    [[nodiscard]] bool loadedOnce() const noexcept { return m_loadedOnce; }
    [[nodiscard]] bool fromCache() const noexcept { return m_fromCache; }
    [[nodiscard]] QString usedSource() const { return m_usedSource; }
    [[nodiscard]] QString updatedAt() const { return m_updatedAt; }
    [[nodiscard]] QString errorMessage() const { return m_errorMessage; }
    [[nodiscard]] QString staleWarning() const { return m_staleWarning; }
    [[nodiscard]] QString repoSlug() const { return QStringLiteral("LLLEIHH/MiaoPic-Plugins"); }
    [[nodiscard]] QString repoUrl() const {
        return QStringLiteral("https://github.com/LLLEIHH/MiaoPic-Plugins");
    }

    [[nodiscard]] bool busy() const noexcept { return m_busy; }
    [[nodiscard]] QString activePluginId() const { return m_activePluginId; }
    [[nodiscard]] QString activeStage() const { return m_activeStage; }
    [[nodiscard]] qint64 downloadedBytes() const noexcept { return m_downloadedBytes; }
    [[nodiscard]] qint64 totalBytes() const noexcept { return m_totalBytes; }
    [[nodiscard]] double downloadProgress() const noexcept;

signals:
    void itemsChanged();
    void loadingChanged();
    void loadedOnceChanged();
    void catalogMetaChanged();
    void errorMessageChanged();
    void transferStateChanged();
    void progressChanged();
    void pluginInstallCompleted(const QString& pluginId, bool ok, const QString& message);

private:
    static void onFfiEvent(const char* eventType, const char* payloadJson, void* userData) noexcept;
    void handleProgressOnGui(const QByteArray& payloadUtf8);
    void fetchCatalogInternal(bool cacheOnly, bool chainNetworkRefresh);
    void rebuildMergedItems();
    void setTransferState(bool busy, const QString& pluginId = QString(),
                          const QString& stage = QString());
    void resetProgress();
    void showToast(const QString& text, const QString& tone = QStringLiteral("info"));
    [[nodiscard]] QString currentSourceMode() const;
    [[nodiscard]] QString resolveCachePath() const;
    [[nodiscard]] QString resolveDownloadDir() const;

    EngineController* m_engine = nullptr;
    PluginController* m_plugins = nullptr;
    UpdateController* m_updater = nullptr;
    AppShellController* m_shell = nullptr;

    QString m_customConfigDir;
    QString m_cachePath;
    QString m_downloadDir;

    QVariantList m_rawItems;
    QVariantList m_items;
    int m_updateCount = 0;

    bool m_loading = false;
    bool m_loadedOnce = false;
    bool m_fromCache = false;
    bool m_shuttingDown = false;
    qint64 m_lastNetworkFetchMs = 0;
    uint64_t m_fetchSeq = 0;

    QString m_usedSource;
    QString m_updatedAt;
    QString m_errorMessage;
    QString m_staleWarning;

    bool m_busy = false;
    QString m_activePluginId;
    QString m_activeStage;
    qint64 m_downloadedBytes = 0;
    qint64 m_totalBytes = 0;

    SafeEventHandle m_progressEventHandle;
};

}  // namespace miaopic
