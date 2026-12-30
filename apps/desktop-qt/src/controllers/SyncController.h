#pragma once

#include <QObject>
#include <QQmlEngine>
#include <QString>
#include <QTimer>
#include <QUrl>
#include <QVariantList>
#include <QVariantMap>

#include <cstdint>

#include "controllers/ControllerCommon.h"
#include "controllers/SyncLanNotifier.h"

namespace miaopic {

class AppShellController;
class BoardController;
class EngineController;
class LibraryController;
class MediaRegistry;

/// Step 2.2 多库切换与无服务端增量同步控制器（QML 单例）：
/// - 持久化维护最近打开的多个素材库列表，支持一键热切库（自动排空监听/白板脏补丁与 WAL checkpoint）与新建托管库；
/// - 桥接 Rust `miaopic-core::sync`（HLC + OpLog + 字段级 LWW + BLAKE3 CAS + 瘦客户端按需原图下载）。
class SyncController : public QObject {
    Q_OBJECT
    QML_ELEMENT
    QML_SINGLETON

    Q_PROPERTY(QVariantList recentLibraries READ recentLibraries NOTIFY recentLibrariesChanged)
    Q_PROPERTY(QString libraryKind READ libraryKind NOTIFY syncStateChanged)
    Q_PROPERTY(bool isManagedLibrary READ isManagedLibrary NOTIFY syncStateChanged)
    Q_PROPERTY(bool isNasShared READ isNasShared NOTIFY syncStateChanged)
    Q_PROPERTY(bool syncSupported READ syncSupported NOTIFY syncStateChanged)
    Q_PROPERTY(QString managedRootPath READ managedRootPath NOTIFY syncStateChanged)
    Q_PROPERTY(QString nasRootPath READ nasRootPath NOTIFY syncStateChanged)
    Q_PROPERTY(qint64 lastSyncedAt READ lastSyncedAt NOTIFY syncStateChanged)
    Q_PROPERTY(QString lastSyncedAtText READ lastSyncedAtText NOTIFY syncStateChanged)
    Q_PROPERTY(int trackedDevices READ trackedDevices NOTIFY syncStateChanged)
    Q_PROPERTY(int nasTrashFileCount READ nasTrashFileCount NOTIFY nasTrashChanged)
    Q_PROPERTY(QString nasTrashSizeText READ nasTrashSizeText NOTIFY nasTrashChanged)
    Q_PROPERTY(bool nasTrashBusy READ nasTrashBusy NOTIFY nasTrashChanged)

    Q_PROPERTY(QString backendType READ backendType NOTIFY syncStateChanged)
    Q_PROPERTY(QString remotePath READ remotePath NOTIFY syncStateChanged)
    Q_PROPERTY(QString deviceId READ deviceId NOTIFY syncStateChanged)
    Q_PROPERTY(bool thinClient READ thinClient NOTIFY syncStateChanged)
    Q_PROPERTY(bool autoSync READ autoSync NOTIFY syncStateChanged)
    Q_PROPERTY(int nasDiskScanIntervalSec READ nasDiskScanIntervalSec NOTIFY syncStateChanged)
    Q_PROPERTY(bool lanRealtimeActive READ lanRealtimeActive NOTIFY lanRealtimeChanged)
    Q_PROPERTY(QString lanRealtimeStatusText READ lanRealtimeStatusText NOTIFY lanRealtimeChanged)

    Q_PROPERTY(bool syncing READ syncing NOTIFY syncingChanged)
    Q_PROPERTY(QVariantMap lastReport READ lastReport NOTIFY lastReportChanged)
    Q_PROPERTY(QString lastSyncSummary READ lastSyncSummary NOTIFY lastReportChanged)
    Q_PROPERTY(QString lastError READ lastError NOTIFY syncStateChanged)

public:
    explicit SyncController(QObject* parent);
    ~SyncController() override = default;

    MIAOPIC_QML_SINGLETON(SyncController);

    void initialize(EngineController* engineCtrl, LibraryController* libraryCtrl,
                    BoardController* boardCtrl, MediaRegistry* mediaRegistry,
                    AppShellController* shellCtrl, const QString& customConfigDir = QString());
    void stopTimers() {
        m_autoSyncTimer.stop();
        m_mutationSyncDebounce.stop();
        m_mutationMaxWaitTimer.stop();
        m_nasDiskScanTimer.stop();
        m_lanPullCoalesceTimer.stop();
        m_pendingRemotePull = false;
        m_pendingLocalPush = false;
        m_pendingDiskScan = false;
        m_pendingDiskScanSilent = true;
        m_lanNotifier.stop();
    }

    // 多库切换与创建
    Q_INVOKABLE void switchLibrary(const QString& dbPath);
    Q_INVOKABLE void openLibraryFromDir(const QString& dirOrUrl);
    Q_INVOKABLE void createManagedLibrary(const QString& dirOrUrl, const QString& libraryName = QString());
    Q_INVOKABLE void createIndexedLibrary(const QString& dirOrUrl);
    Q_INVOKABLE void joinOrCreateNasSharedLibrary(const QString& nasDirOrUrl);
    Q_INVOKABLE void removeRecentLibrary(const QString& dbPath);

    // 增量同步配置与执行
    Q_INVOKABLE void refreshSyncStatus();
    void ensureManagedRoot(const QString& nameHint = QString());
    void ensureIndexedRoot(const QString& nameHint = QString());
    void initNasSharedRoot(const QString& nasDir, const QString& nameHint = QString());
    Q_INVOKABLE void saveSyncConfig(const QString& backendType, const QString& remotePath,
                                    const QString& deviceId, bool thinClient, bool autoSync,
                                    bool ensureManagedRoot = false,
                                    int nasDiskScanIntervalSec = 0) {
        saveSyncConfigInternal(backendType, remotePath, deviceId, thinClient, autoSync,
                               ensureManagedRoot, false, nasDiskScanIntervalSec);
    }
    Q_INVOKABLE void saveAndSync(const QString& backendType, const QString& remotePath,
                                 const QString& deviceId, bool thinClient, bool autoSync,
                                 int nasDiskScanIntervalSec = 0) {
        saveSyncConfigInternal(backendType, remotePath, deviceId, thinClient, autoSync, false, true,
                               nasDiskScanIntervalSec);
    }
    Q_INVOKABLE void syncNow() { syncNowInternal(false, true); }
    Q_INVOKABLE void fetchOriginal(const QString& assetId);
    Q_INVOKABLE void refreshNasTrashStatus();
    Q_INVOKABLE void emptyNasTrash();
    Q_INVOKABLE QString normalizePathOrUrl(const QString& input) const {
        return AppPaths::toCleanLocalPath(input);
    }

    [[nodiscard]] QVariantList recentLibraries() const { return m_recentLibraries; }
    [[nodiscard]] QString libraryKind() const { return m_libraryKind; }
    [[nodiscard]] bool isManagedLibrary() const noexcept { return m_isManagedLibrary; }
    [[nodiscard]] bool isNasShared() const noexcept { return m_isNasShared; }
    [[nodiscard]] bool syncSupported() const noexcept { return m_isManagedLibrary || m_isNasShared; }
    [[nodiscard]] QString managedRootPath() const { return m_managedRootPath; }
    [[nodiscard]] QString nasRootPath() const { return m_nasRootPath; }
    [[nodiscard]] qint64 lastSyncedAt() const noexcept { return m_lastSyncedAt; }
    [[nodiscard]] QString lastSyncedAtText() const;
    [[nodiscard]] int trackedDevices() const noexcept { return m_trackedDevices; }
    [[nodiscard]] int nasTrashFileCount() const noexcept { return m_nasTrashFileCount; }
    [[nodiscard]] qint64 nasTrashTotalBytes() const noexcept { return m_nasTrashTotalBytes; }
    [[nodiscard]] QString nasTrashSizeText() const;
    [[nodiscard]] bool nasTrashBusy() const noexcept { return m_nasTrashBusy; }

    [[nodiscard]] QString backendType() const { return m_backendType; }
    [[nodiscard]] QString remotePath() const { return m_remotePath; }
    [[nodiscard]] QString deviceId() const { return m_deviceId; }
    [[nodiscard]] bool thinClient() const noexcept { return m_thinClient; }
    [[nodiscard]] bool autoSync() const noexcept { return m_autoSync; }
    [[nodiscard]] int nasDiskScanIntervalSec() const noexcept { return m_nasDiskScanIntervalSec; }
    [[nodiscard]] bool lanRealtimeActive() const noexcept { return m_lanNotifier.isActive(); }
    [[nodiscard]] QString lanRealtimeStatusText() const;
    void setLanNotifyPortForTest(quint16 port) { m_lanNotifier.setPortOverride(port); }

    [[nodiscard]] bool syncing() const noexcept { return m_syncing; }
    [[nodiscard]] QVariantMap lastReport() const { return m_lastReport; }
    [[nodiscard]] QString lastSyncSummary() const { return m_lastSyncSummary; }
    [[nodiscard]] QString lastError() const { return m_lastError; }

signals:
    void recentLibrariesChanged();
    void syncStateChanged();
    void syncingChanged();
    void lastReportChanged();
    void nasTrashChanged();
    void lanRealtimeChanged();
    void syncCompleted(bool ok, const QString& summary);
    void indexedRootInitialized(const QString& dbPath);
    void originalFetched(const QString& assetId, bool ok, bool downloaded, const QString& absPath);

private:
    struct PendingCreate {
        enum Kind { None, Managed, Indexed, Nas } kind = None;
        QString dbPath;
        QString name;
        QString nasRoot;
    };
    template <typename FfiFn, typename OkFn, typename ErrFn, typename... Args>
    void dispatchSyncJson(FfiFn ffiFn, OkFn&& onOk, ErrFn&& onErr, Args&&... args);
    void failSync(const FfiCallResult& res, bool toast = true);
    bool rejectIfReadOnly(const QString& msg, bool silent = false);
    [[nodiscard]] bool canAutoSyncNow() const;
    void finishJoinNasSharedLibrary(const QString& nasDir, const QString& manifestLibId,
                                    const QString& manifestName);
    void onLibraryStateUpdated();
    void onLibraryDataMutated();
    void updateAutoSyncTimerState();
    void updateLanNotifierState();
    [[nodiscard]] QString resolveLanChannelKey() const;
    void onLanRemoteChangeNotified(const QString& senderDeviceId, quint64 seq, int ops);
    void flushPendingSyncIfNeeded();
    void startNasTwoPhaseSync(bool silentPhase1, bool silentPhase2);
    void syncNowInternal(bool silent, bool scanDisk = true);
    void recordRecentLibrary(const QString& dbPath, const QString& nameHint = QString(),
                             const QString& displayDirOverride = QString(), bool nasShared = false,
                             const QString& nasLibraryId = QString());
    void loadRecentLibraries();
    void saveRecentLibraries() const;
    void refreshRecentEntriesMeta();
    void saveSyncConfigInternal(const QString& backendType, const QString& remotePath,
                                const QString& deviceId, bool thinClient, bool autoSync,
                                bool ensureManaged, bool triggerSyncAfter,
                                int nasDiskScanIntervalSec = 0);
    void applyStatusObject(const QJsonObject& obj);
    void setSyncing(bool value);
    void showToast(const QString& text, const QString& tone = QStringLiteral("info"));
    [[nodiscard]] QString currentDbPath() const;
    [[nodiscard]] QString currentCacheRoot() const;

    EngineController* m_engine = nullptr;
    LibraryController* m_library = nullptr;
    BoardController* m_board = nullptr;
    MediaRegistry* m_mediaRegistry = nullptr;
    AppShellController* m_shell = nullptr;

    QString m_recentFilePath;
    QVariantList m_recentLibraries;
    uint64_t m_recentProbeSeq = 0;
    uint64_t m_nasProbeSeq = 0;
    PendingCreate m_pending;

    QString m_libraryKind = QStringLiteral("managed");
    bool m_isManagedLibrary = false;
    bool m_isNasShared = false;
    QString m_managedRootPath;
    QString m_nasRootPath;
    QString m_nasLibraryId;
    qint64 m_lastSyncedAt = 0;
    int m_trackedDevices = 0;
    int m_nasTrashFileCount = 0;
    qint64 m_nasTrashTotalBytes = 0;
    bool m_nasTrashBusy = false;

    QString m_backendType = QStringLiteral("fs");
    QString m_remotePath;
    QString m_deviceId;
    bool m_thinClient = false;
    bool m_autoSync = false;
    int m_nasDiskScanIntervalSec = 120;

    bool m_syncing = false;
    bool m_pendingRemotePull = false;
    bool m_pendingLocalPush = false;
    bool m_pendingDiskScan = false;
    bool m_pendingDiskScanSilent = true;
    qint64 m_lastSilentToastMs = 0;
    int m_fallbackPollTicks = 0;
    QVariantMap m_lastReport;
    QString m_lastSyncSummary;
    QString m_lastError;
    QString m_lastSyncedDbKey;
    QString m_lastStatusRefreshedDbKey;
    uint64_t m_lastStatusRefreshedEpoch = 0;
    uint64_t m_libraryGen = 0;
    uint64_t m_nasOpenScanDoneGen = 0;
    uint64_t m_statusSeq = 0;
    SyncLanNotifier m_lanNotifier;
    QTimer m_autoSyncTimer;
    QTimer m_mutationSyncDebounce;
    QTimer m_mutationMaxWaitTimer;
    QTimer m_nasDiskScanTimer;
    QTimer m_lanPullCoalesceTimer;
};

}  // namespace miaopic
