#pragma once

#include <QList>
#include <QObject>
#include <QQmlEngine>
#include <QString>
#include <QStringList>
#include <QUrl>

#include "bridge/SafeCallbackRegistry.h"
#include "controllers/ControllerCommon.h"

namespace miaopic {

class AppShellController;
class EngineController;
class LibraryController;

/// Step 1.2 导入管线控制器（QML 单例）：
/// 统一协调 Eagle 索引导入、通用文件/文件夹双模式批量导入、剪贴板 `Ctrl+V` 位图入库、
/// 100ms 节流进度展示与 `AtomicBool` 取消。
class ImportController : public QObject {
    Q_OBJECT
    QML_ELEMENT
    QML_SINGLETON

    Q_PROPERTY(bool importing READ importing NOTIFY progressChanged)
    Q_PROPERTY(bool barVisible READ barVisible NOTIFY progressChanged)
    Q_PROPERTY(QString taskId READ taskId NOTIFY progressChanged)
    Q_PROPERTY(QString importStatus READ importStatus NOTIFY progressChanged)
    Q_PROPERTY(QString importMode READ importMode WRITE setImportMode NOTIFY optionsChanged)
    Q_PROPERTY(QString duplicatePolicy READ duplicatePolicy WRITE setDuplicatePolicy NOTIFY optionsChanged)
    Q_PROPERTY(int totalCount READ totalCount NOTIFY progressChanged)
    Q_PROPERTY(int doneCount READ doneCount NOTIFY progressChanged)
    Q_PROPERTY(int failedCount READ failedCount NOTIFY progressChanged)
    Q_PROPERTY(int duplicateCount READ duplicateCount NOTIFY progressChanged)
    Q_PROPERTY(double progressRatio READ progressRatio NOTIFY progressChanged)
    Q_PROPERTY(QString currentFile READ currentFile NOTIFY progressChanged)
    Q_PROPERTY(QString lastSummary READ lastSummary NOTIFY progressChanged)
    Q_PROPERTY(QVariantList ignoredPaths READ ignoredPaths NOTIFY ignoredPathsChanged)

public:
    explicit ImportController(QObject* parent);
    ~ImportController() override = default;

    MIAOPIC_QML_SINGLETON(ImportController);

    void initialize(EngineController* engineCtrl, LibraryController* libraryCtrl,
                    AppShellController* shellCtrl);

    void setImportMode(const QString& mode);
    void setDuplicatePolicy(const QString& policy);

    Q_INVOKABLE void importEagleLibrary(const QString& eagleDirOrUrl,
                                        const QString& displayName = QString(),
                                        bool includeDeleted = false);
    Q_INVOKABLE void importPaths(const QStringList& paths, const QString& mode = QString(),
                                 const QString& targetFolderId = QString());
    Q_INVOKABLE void importUrls(const QList<QUrl>& urls, const QString& mode = QString(),
                                const QString& targetFolderId = QString());
    /// 外部文件直接拖入白板画布：按当前库模式导入（不绑定画廊当前文件夹，不弹出索引重名弹窗），完成后回传全部解析资产元数据。
    Q_INVOKABLE void importUrlsForBoard(const QList<QUrl>& urls, const QString& boardId,
                                        double worldX, double worldY);
    /// 按原目录树层级导入整个本地文件夹：`parentFolderId` 为空则导入至根层级，非空则作为该文件夹的子层级。
    Q_INVOKABLE void importFolderAt(const QString& dirOrUrl,
                                    const QString& parentFolderId = QString(),
                                    const QString& mode = QString());
    /// 导入 `.miaopack` 素材包：按素材包名在根目录（`parentFolderId` 为空）或指定文件夹下创建新文件夹并还原素材与子文件夹。
    Q_INVOKABLE void importMiaoPack(const QString& packFileOrUrl,
                                    const QString& parentFolderId = QString());
    Q_INVOKABLE void pasteFromClipboard(const QString& targetFolderId = QString());
    /// 将视频当前帧（全分辨率 QImage）异步编码 PNG 入库至目标文件夹，并自动写入 `asset_lineage(relation_type = "video_frame")` 血缘。
    void importVideoFrameImage(const QImage& frameImage, const QString& fileName,
                               const QString& sourceAssetId, qint64 ptsMs, qint64 frameIndex,
                               const QString& targetFolderId = QString());
    /// 将已编码的视频帧字节流（UltraHDR JPG / OpenEXR / SDR PNG）直接异步入库至目标文件夹并记录 `video_frame` 血缘。
    void importVideoFrameBytes(QByteArray encodedBytes, const QString& fileName,
                               const QString& formatLabel, const QString& sourceAssetId,
                               qint64 ptsMs, qint64 frameIndex,
                               const QString& targetFolderId = QString());
    Q_INVOKABLE void confirmPendingIndexedImport(const QString& strategy);
    Q_INVOKABLE void cancelPendingIndexedImport();
    Q_INVOKABLE void rescanIndexedLibrary(bool silent = false);
    Q_INVOKABLE void refreshIgnoredPaths();
    Q_INVOKABLE void restoreIgnoredPaths(const QStringList& relKeys = QStringList());
    Q_INVOKABLE void cancelImport();
    Q_INVOKABLE void dismissBar();

    [[nodiscard]] bool importing() const noexcept { return m_importing; }
    [[nodiscard]] bool barVisible() const noexcept { return m_barVisible; }
    [[nodiscard]] QString taskId() const { return m_taskId; }
    [[nodiscard]] QString importStatus() const { return m_importStatus; }
    [[nodiscard]] QString importMode() const { return m_importMode; }
    [[nodiscard]] QString duplicatePolicy() const { return m_duplicatePolicy; }
    [[nodiscard]] int totalCount() const noexcept { return m_totalCount; }
    [[nodiscard]] int doneCount() const noexcept { return m_doneCount; }
    [[nodiscard]] int failedCount() const noexcept { return m_failedCount; }
    [[nodiscard]] int duplicateCount() const noexcept { return m_duplicateCount; }
    [[nodiscard]] double progressRatio() const noexcept;
    [[nodiscard]] QString currentFile() const { return m_currentFile; }
    [[nodiscard]] QString lastSummary() const { return m_lastSummary; }
    [[nodiscard]] QVariantList ignoredPaths() const { return m_ignoredPaths; }

signals:
    void progressChanged();
    void optionsChanged();
    void ignoredPathsChanged();
    void importCompleted(bool cancelled, int created, int failed, int duplicates);
    void packImportCompleted(const QString& rootFolderId, const QString& rootFolderName,
                             int foldersCreated, int assetsCreated, int duplicatesLinked);
    void importFailed(const QString& code, const QString& message);
    void boardImportDropReady(const QString& boardId, double worldX, double worldY,
                              const QVariantList& resolvedAssets);
    void indexedDuplicateImportConfirmRequested(const QVariantMap& plan);

private:
    struct PendingBoardDrop {
        bool active = false;
        QString boardId;
        double worldX = 0.0;
        double worldY = 0.0;
    };
    static PendingBoardDrop defaultBoardDrop() { return {}; }
    void beginImportProgress(const QString& initialLabel);
    void failImportTask(const QString& toastPrefix, const FfiCallResult& res);
    template <typename SubmitFn, typename OkFn>
    void submitImportTask(const QString& initialLabel, const QString& errPrefix,
                          SubmitFn&& submitFn, OkFn&& onOk);
    void startBatchImport(const QStringList& cleanPaths, const QString& effectiveMode,
                          const QString& effectiveFolder, bool preserveFolderStructure,
                          const QString& expandFolderAfter,
                          const QString& duplicatePolicyOverride = QString(),
                          const PendingBoardDrop& boardDrop = defaultBoardDrop());
    static void onProgressEventStatic(const char* eventType, const char* payloadJson,
                                      void* userData) noexcept;
    void handleProgressOnGui(const QByteArray& payloadJsonUtf8);
    bool ensureWritableLibrary();
    void showToast(const QString& msg, const QString& tone = QStringLiteral("info"));

    EngineController* m_engineCtrl = nullptr;
    LibraryController* m_libraryCtrl = nullptr;
    AppShellController* m_shellCtrl = nullptr;

    bool m_importing = false;
    bool m_checkingDups = false;
    bool m_barVisible = false;
    QString m_taskId;
    QString m_importStatus = QStringLiteral("idle");
    QString m_importMode = QStringLiteral("managed");
    QString m_duplicatePolicy = QStringLiteral("skip");
    int m_totalCount = 0;
    int m_doneCount = 0;
    int m_failedCount = 0;
    int m_duplicateCount = 0;
    QString m_currentFile;
    QString m_lastSummary;

    QStringList m_pendingIndexedPaths;
    QString m_pendingIndexedMode;
    QString m_pendingIndexedFolder;
    bool m_pendingIndexedPreserveStructure = false;
    QString m_pendingIndexedExpandFolder;
    bool m_foldersRefreshed = false;
    bool m_firstBatchRefreshed = false;
    qint64 m_lastProgressiveRefreshMs = 0;
    int m_progressiveRefreshCount = 0;
    int m_lastRefreshedCreated = 0;
    QVariantList m_ignoredPaths;
    SafeEventHandle m_progressEventHandle;
};

}  // namespace miaopic
