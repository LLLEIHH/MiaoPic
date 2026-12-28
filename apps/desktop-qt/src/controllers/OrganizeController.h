#pragma once

#include <QObject>
#include <QQmlEngine>
#include <QString>
#include <QStringList>
#include <QUrl>
#include <QVariantMap>

#include <cstdint>

#include "controllers/ControllerCommon.h"

namespace miaopic {

class AppShellController;
class EngineController;
class LibraryController;

/// Step 1.3 素材整理控制器（QML 单例）：
/// 统一调度详情查询、1~5 星标、备注（300ms 防抖落盘+FTS5）、标签 CRUD、多级文件夹 CRUD、
/// 一图多分组（含拖拽归类）及回收站（软删除 / 恢复 / 永久移除）。
class OrganizeController : public QObject {
    Q_OBJECT
    QML_ELEMENT
    QML_SINGLETON

    Q_PROPERTY(QVariantMap activeDetail READ activeDetail NOTIFY detailChanged)
    Q_PROPERTY(QString activeDetailAssetId READ activeDetailAssetId NOTIFY detailChanged)
    Q_PROPERTY(bool noteSaving READ noteSaving NOTIFY noteStateChanged)
    Q_PROPERTY(QString noteSaveState READ noteSaveState NOTIFY noteStateChanged)

    Q_PROPERTY(bool cardDragActive READ cardDragActive NOTIFY cardDragChanged)
    Q_PROPERTY(int cardDragCount READ cardDragCount NOTIFY cardDragChanged)
    Q_PROPERTY(double cardDragSceneX READ cardDragSceneX NOTIFY cardDragChanged)
    Q_PROPERTY(double cardDragSceneY READ cardDragSceneY NOTIFY cardDragChanged)
    Q_PROPERTY(QString hoveredDropFolderId READ hoveredDropFolderId NOTIFY cardDragChanged)
    Q_PROPERTY(QString hoveredDropBoardId READ hoveredDropBoardId NOTIFY cardDragChanged)
    Q_PROPERTY(QString hoveredDropBoardName READ hoveredDropBoardName NOTIFY cardDragChanged)
    Q_PROPERTY(bool cardDragOverBoardWindow READ cardDragOverBoardWindow NOTIFY cardDragChanged)
    Q_PROPERTY(double cardDragBoardWinX READ cardDragBoardWinX NOTIFY cardDragChanged)
    Q_PROPERTY(double cardDragBoardWinY READ cardDragBoardWinY NOTIFY cardDragChanged)
    Q_PROPERTY(bool exporting READ exporting NOTIFY exportingChanged)

public:
    explicit OrganizeController(QObject* parent);
    ~OrganizeController() override = default;

    MIAOPIC_QML_SINGLETON(OrganizeController);

    void initialize(EngineController* engineCtrl, LibraryController* libraryCtrl,
                    AppShellController* shellCtrl);

    // 详情与元信息
    Q_INVOKABLE void loadAssetDetail(const QString& assetId);
    Q_INVOKABLE void clearAssetDetail();
    Q_INVOKABLE void setRating(const QStringList& assetIds, int rating);
    Q_INVOKABLE void updateNote(const QString& assetId, const QString& note);
    Q_INVOKABLE void flushNoteSync();
    Q_INVOKABLE void updateSourceUrl(const QString& assetId, const QString& sourceUrl);
    Q_INVOKABLE void addTags(const QStringList& assetIds, const QStringList& tagNames) {
        dispatchTagMutation(assetIds, tagNames, true);
    }
    Q_INVOKABLE void removeTags(const QStringList& assetIds, const QStringList& tagNames) {
        dispatchTagMutation(assetIds, tagNames, false);
    }

    // 文件夹 CRUD 与一图多分组
    Q_INVOKABLE void createFolder(const QString& parentId, const QString& name,
                                  const QString& afterFolderId = QString(), bool prepend = false);
    Q_INVOKABLE void renameFolder(const QString& folderId, const QString& newName);
    Q_INVOKABLE void moveFolder(const QString& folderId, const QString& newParentId);
    Q_INVOKABLE void reorderFolder(const QString& folderId,
                                   const QString& beforeFolderId = QString());
    Q_INVOKABLE void setFolderColor(const QString& folderId, const QString& color);
    Q_INVOKABLE void deleteFolder(const QString& folderId);
    Q_INVOKABLE void requestDissolveFolder(const QString& folderId);
    Q_INVOKABLE void dissolveFolder(const QString& folderId);
    Q_INVOKABLE void exportFolder(const QString& folderId, const QString& targetDirOrUrl);
    Q_INVOKABLE QUrl suggestedPackSaveUrl(const QString& baseName) const;
    Q_INVOKABLE void exportLibraryToFolder(const QString& targetDirOrUrl);
    Q_INVOKABLE void exportLibraryToPack(const QString& targetFileOrUrl);
    Q_INVOKABLE void exportFolderToPack(const QString& folderId, const QString& targetFileOrUrl,
                                        const QString& folderName = QString());
    Q_INVOKABLE void requestDeleteFolderChoice(const QString& folderId);
    Q_INVOKABLE void requestDeleteFolderWithAssets(const QString& folderId);
    Q_INVOKABLE void confirmDeleteFolderWithAssets(const QString& folderId);
    Q_INVOKABLE void assignFolders(const QStringList& assetIds, const QStringList& folderIds,
                                   const QString& mode = QStringLiteral("add"));
    Q_INVOKABLE void forceAssignFolders(const QStringList& assetIds, const QStringList& folderIds,
                                        const QString& mode = QStringLiteral("add")) {
        executeAssignFoldersDirect(assetIds, folderIds, mode);
    }
    Q_INVOKABLE void confirmIndexedAssign(const QStringList& assetIds, const QStringList& folderIds,
                                          const QString& strategy);
    Q_INVOKABLE void confirmIndexedRelocateAndDetach(const QStringList& assetIds,
                                                     const QString& targetFolderId,
                                                     const QString& detachFolderId = QString());

    // 回收站与删除
    Q_INVOKABLE void removeAssets(const QStringList& assetIds,
                                  const QString& mode = QStringLiteral("trash"));
    Q_INVOKABLE void requestRemoveAssets(const QStringList& assetIds,
                                         const QString& mode = QStringLiteral("trash"),
                                         const QString& contextFolderId = QString());

    // 标签管理与剪贴板辅助
    Q_INVOKABLE void renameTag(const QString& tagId, const QString& newName);
    Q_INVOKABLE void deleteTag(const QString& tagId);
    Q_INVOKABLE void copyTextToClipboard(const QString& text,
                                         const QString& label = QString());

    // 卡片拖拽归类（拖拽至左侧文件夹 / 左侧白板项 / 独立白板窗口画布）
    Q_INVOKABLE void beginCardDrag(const QStringList& assetIds, double sceneX, double sceneY);
    Q_INVOKABLE void updateCardDragAt(double sceneX, double sceneY, double globalX, double globalY);
    Q_INVOKABLE void setHoveredDropFolder(const QString& folderId);
    Q_INVOKABLE void setHoveredDropBoard(const QString& boardId,
                                         const QString& boardName = QString());
    Q_INVOKABLE void finishCardDrag();
    Q_INVOKABLE void cancelCardDrag();
    Q_INVOKABLE void dropAssetsOnSidebarBoard(const QString& boardId,
                                              const QStringList& assetIds);

    [[nodiscard]] QVariantMap activeDetail() const { return m_activeDetail; }
    [[nodiscard]] QString activeDetailAssetId() const { return m_activeDetailAssetId; }
    [[nodiscard]] bool noteSaving() const noexcept { return m_noteSaving; }
    [[nodiscard]] QString noteSaveState() const { return m_noteSaveState; }

    [[nodiscard]] bool cardDragActive() const noexcept { return m_cardDragActive; }
    [[nodiscard]] int cardDragCount() const noexcept { return static_cast<int>(m_cardDragAssetIds.size()); }
    [[nodiscard]] double cardDragSceneX() const noexcept { return m_cardDragSceneX; }
    [[nodiscard]] double cardDragSceneY() const noexcept { return m_cardDragSceneY; }
    [[nodiscard]] QString hoveredDropFolderId() const { return m_hoveredDropFolderId; }
    [[nodiscard]] QString hoveredDropBoardId() const { return m_hoveredDropBoardId; }
    [[nodiscard]] QString hoveredDropBoardName() const { return m_hoveredDropBoardName; }
    [[nodiscard]] bool cardDragOverBoardWindow() const noexcept { return m_cardDragOverBoardWindow; }
    [[nodiscard]] double cardDragBoardWinX() const noexcept { return m_cardDragBoardWinX; }
    [[nodiscard]] double cardDragBoardWinY() const noexcept { return m_cardDragBoardWinY; }
    [[nodiscard]] bool exporting() const noexcept { return m_exporting; }

signals:
    void detailChanged();
    void noteStateChanged();
    void cardDragChanged();
    void boardSidebarDropRequested(const QString& boardId, const QStringList& assetIds);
    void boardCanvasDropRequested(const QStringList& assetIds, double winX, double winY);
    void mutationCompleted(const QString& action, int affected);
    void assetsRemoved(const QStringList& assetIds, const QString& mode);
    void assetsPermanentlyRemoved(const QStringList& assetIds);
    void folderDissolveConfirmRequested(const QVariantMap& plan);
    void libraryExportCompleted(const QString& exportPath, const QString& mode,
                                int exportedFolders, int exportedFiles);
    void packExportCompleted(const QString& packPath, int exportedFolders, int exportedFiles);
    void exportingChanged();
    void folderDeleteChoiceRequested(const QVariantMap& plan);
    void folderDeleteAssetsConfirmRequested(const QVariantMap& plan);
    void indexedMultiFolderConfirmRequested(const QVariantMap& plan);
    void indexedRealDeleteConfirmRequested(const QVariantMap& plan);
    void systemTrashProceedRequested(const QStringList& assetIds);

private:
    EngineHandle& engineHandle() const;
    BridgeDispatcher& dispatcher() const;
    uint64_t currentEpoch() const;
    bool isEpochCurrent(uint64_t epoch) const;
    QByteArray currentDbUtf8() const;

    template <typename FfiFn, typename OkFn, typename... Args>
    void dispatchOrg(FfiFn ffiFn, const QString& action, const QString& errPrefix,
                     bool failOnSubmit, OkFn&& onOk, Args&&... args) {
        const uint64_t epoch = currentEpoch();
        FfiAsync::dispatchOrFail(
            engineHandle(), dispatcher(), this, ffiFn,
            [this, epoch, action, errPrefix,
             ok = std::forward<OkFn>(onOk)](const FfiCallResult& res) mutable {
                if (!isEpochCurrent(epoch)) return;
                if (!res.isOk()) {
                    failMutation(action, errPrefix, res);
                    return;
                }
                ok(JsonUtil::parseObject(res.payloadJsonUtf8));
            },
            [this, failOnSubmit, action, errPrefix](const FfiCallResult& sub) {
                if (failOnSubmit) failMutation(action, errPrefix, sub);
            },
            currentDbUtf8().constData(), std::forward<Args>(args)...);
    }

    void completeMutation(const QString& action, const QString& toastMsg, bool reloadDetail,
                          int affected = 1, const QString& tone = QStringLiteral("ok"));
    void dispatchTagMutation(const QStringList& assetIds, const QStringList& tagNames, bool add);
    void executeAssignFoldersDirect(const QStringList& assetIds, const QStringList& folderIds,
                                    const QString& mode);
    void runIndexedDeletePlan(const QString& action, const QString& errPrefix,
                              const QStringList& assetIds, const QString& contextFolderId,
                              const QString& actionType, const QStringList& folderIds,
                              std::function<void()> onProceed);
    void failMutation(const QString& action, const QString& errPrefix, const FfiCallResult& res);
    bool ensureWritable(const QString& action);
    void refreshAfterMutation(bool reloadDetail);
    void showToast(const QString& msg, const QString& tone = QStringLiteral("info"));
    void setExporting(bool busy);
    static QString formatTimestamp(qint64 ms);

    EngineController* m_engineCtrl = nullptr;
    LibraryController* m_libraryCtrl = nullptr;
    AppShellController* m_shellCtrl = nullptr;

    QVariantMap m_activeDetail;
    QString m_activeDetailAssetId;
    uint64_t m_detailSeq = 0;

    bool m_noteSaving = false;
    QString m_noteSaveState;
    uint64_t m_noteSeq = 0;
    bool m_hasPendingNote = false;
    QString m_pendingNoteDbPath;
    QString m_pendingNoteAssetId;
    QString m_pendingNoteText;

    bool m_cardDragActive = false;
    QStringList m_cardDragAssetIds;
    double m_cardDragSceneX = 0.0;
    double m_cardDragSceneY = 0.0;
    QString m_hoveredDropFolderId;
    QString m_hoveredDropBoardId;
    QString m_hoveredDropBoardName;
    bool m_cardDragOverBoardWindow = false;
    double m_cardDragBoardWinX = 0.0;
    double m_cardDragBoardWinY = 0.0;
    bool m_exporting = false;
};

}  // namespace miaopic
