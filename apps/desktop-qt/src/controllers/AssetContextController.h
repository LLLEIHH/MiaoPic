#pragma once

#include <QObject>
#include <QQmlEngine>
#include <QString>
#include <QStringList>
#include <QThreadPool>
#include <QUrl>
#include <QVariantList>
#include <QVariantMap>

#include <cstdint>
#include <functional>

#include "controllers/ControllerCommon.h"

namespace miaopic {

class AppShellController;
class BoardController;
class EngineController;
class LibraryController;
class MediaRegistry;
class OrganizeController;

/// 素材右键菜单高频扩展控制器（QML 单例）：
/// - `config.json` 外部编辑器（`externalEditors`）管理、启动与 Windows 原生“选择应用...”
/// - 单图 / 批量重命名（同步磁盘与 FTS5）、强制刷新缩略图/主色调/pHash
/// - pHash 相似图反查、CIELAB 主色反查、主色调 Hex 复制
/// - 直接发送素材到任意已有/新建白板
/// - 异步导出原图与移入系统回收站（`QFile::moveToTrash` + 索引移除）
class AssetContextController : public QObject {
    Q_OBJECT
    QML_ELEMENT
    QML_SINGLETON

    Q_PROPERTY(QVariantList externalEditors READ externalEditors NOTIFY externalEditorsChanged)
    Q_PROPERTY(bool busy READ busy NOTIFY busyChanged)

public:
    explicit AssetContextController(QObject* parent);
    ~AssetContextController() override = default;

    MIAOPIC_QML_SINGLETON(AssetContextController);

    void initialize(EngineController* engineCtrl, LibraryController* libraryCtrl,
                    OrganizeController* organizeCtrl, BoardController* boardCtrl,
                    MediaRegistry* mediaRegistry, QThreadPool* workerPool,
                    AppShellController* shellCtrl, const QString& customConfigDir = QString());

    // 外部编辑器（打开方式）
    Q_INVOKABLE void addExternalEditor(const QString& name, const QString& exePathOrUrl);
    Q_INVOKABLE void removeExternalEditor(const QString& editorPath);
    Q_INVOKABLE void openWithEditor(const QString& assetId, const QString& editorPath);
    Q_INVOKABLE void openWithSystemPicker(const QString& assetId);

    // 组织 / 维护 / 相似检索
    Q_INVOKABLE void renameSingle(const QString& assetId, const QString& newName);
    Q_INVOKABLE void renameBatch(const QStringList& assetIds, const QString& pattern,
                                 int startIndex = 1);
    Q_INVOKABLE void refreshThumbnails(const QStringList& assetIds);
    Q_INVOKABLE void findSimilarImages(const QString& assetId, int maxDistance = 16);
    Q_INVOKABLE void searchOnPinterest(const QString& assetId);
    Q_INVOKABLE void searchSimilarColor(const QString& assetId, const QString& knownHex = QString());
    Q_INVOKABLE void copyPrimaryColorHex(const QString& assetId, const QString& knownHex = QString());

    // 发送到白板
    Q_INVOKABLE void sendAssetsToBoard(const QString& boardId, const QStringList& assetIds);
    Q_INVOKABLE void createBoardAndSendAssets(const QString& boardName,
                                              const QStringList& assetIds);

    // 导出、内置格式转换与系统回收站
    Q_INVOKABLE void exportAssetsToDir(const QStringList& assetIds, const QString& destDirOrUrl);
    Q_INVOKABLE void convertAssetsFormat(const QStringList& assetIds, const QVariantMap& options);
    Q_INVOKABLE void moveAssetsToSystemTrash(const QStringList& assetIds);

    // 菜单辅助查询
    Q_INVOKABLE QStringList extensionsForAssetIds(const QStringList& assetIds) const;
    Q_INVOKABLE QVariantList recentBoards(int maxCount = 5) const;
    [[nodiscard]] QString primaryColorHexForActive(const QString& assetId) const;
    Q_INVOKABLE QString normalizePathOrUrl(const QString& input) const {
        return AppPaths::toCleanLocalPath(input);
    }
    Q_INVOKABLE QUrl parentFolderUrlOfAsset(const QString& assetId) const;
    Q_INVOKABLE QUrl suggestedSaveFileUrl(const QString& assetId, const QString& targetExt) const;

    [[nodiscard]] QVariantList externalEditors() const { return m_externalEditors; }
    [[nodiscard]] bool busy() const noexcept { return m_busyCount > 0; }

signals:
    void externalEditorsChanged();
    void busyChanged();
    void renameCompleted(int renamed, const QString& errorText);
    void refreshCompleted(int refreshed);
    void similarSearchCompleted(int count, const QString& targetName);
    void pinterestSearchOpened(const QString& assetId, const QString& url);
    void exportCompleted(int exported, int failed, const QString& destDir);
    void formatConvertCompleted(int converted, int failed, const QString& summary);
    void boardSentCompleted(const QString& boardId, const QString& boardName, int added);

private:
    void loadExternalEditors();
    void saveExternalEditors() const;
    QString resolveOnlineAssetPath(const QString& assetId);
    bool rejectIfReadOnly(const QString& msg);
    void dispatchRename(const QJsonObject& req, const QString& singleAssetId, bool isBatch);
    QVector<QPair<QString, QString>> collectPreviewTargets(const QStringList& assetIds,
                                                           qsizetype maxCount) const;
    void invalidatePreviews(const QVector<QPair<QString, QString>>& targets);
    QString currentDbPath() const;
    QString currentCacheRoot() const;
    void setBusy(bool value);
    void disconnectPendingBoardSend();
    void showToast(const QString& msg, const QString& tone = QStringLiteral("info"));
    void showDockNotice(const QString& msg);
    void onExportTaskFinished(int exported, int failed, const QString& destDir,
                              const QStringList& exportedNames);
    void fetchPrimaryHexThen(const QString& assetId,
                             std::function<void(const QString& hex)> callback);

    EngineController* m_engine = nullptr;
    LibraryController* m_library = nullptr;
    OrganizeController* m_organize = nullptr;
    BoardController* m_board = nullptr;
    MediaRegistry* m_mediaRegistry = nullptr;
    QThreadPool* m_pool = nullptr;
    AppShellController* m_shell = nullptr;

    QString m_configFilePath;
    QString m_aiConfigDir;
    QVariantList m_externalEditors;
    uint64_t m_editorsSeq = 0;
    QMetaObject::Connection m_pendingBoardSendConn;
    QMetaObject::Connection m_pendingBoardFailConn;
    int m_busyCount = 0;
};

}  // namespace miaopic
