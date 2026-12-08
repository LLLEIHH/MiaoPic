#include "controllers/OrganizeController.h"

#include <QCoreApplication>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QMetaObject>
#include <QPointer>
#include <QRunnable>
#include <QThreadPool>
#include <QUrl>

#include "controllers/EngineController.h"
#include "controllers/LibraryController.h"
#include "miaopic_ffi.h"

namespace miaopic {

void OrganizeController::createFolder(const QString& parentId, const QString& name) {
    const QString trimmed = name.trimmed();
    if (trimmed.isEmpty() || !ensureWritable(QStringLiteral("createFolder"))) {
        return;
    }
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray pidUtf8 = parentId.trimmed().toUtf8();
    const QByteArray nameUtf8 = trimmed.toUtf8();

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId = dispatcher.registerRequest(this, [this, trimmed](const FfiCallResult& res) {
        if (!res.isOk()) {
            emit mutationFailed(QStringLiteral("createFolder"), res.codeStr, res.message);
            showToast(QStringLiteral("新建文件夹失败：") + res.message, QStringLiteral("error"));
            return;
        }
        showToast(QStringLiteral("已创建文件夹「%1」").arg(trimmed), QStringLiteral("ok"));
        refreshAfterMutation(false);
        emit mutationCompleted(QStringLiteral("createFolder"), 1);
    });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_folder_create_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(),
        pidUtf8.isEmpty() ? nullptr : pidUtf8.constData(), nameUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) dispatcher.cancelRequest(reqId);
}

void OrganizeController::renameFolder(const QString& folderId, const QString& newName) {
    const QString trimmed = newName.trimmed();
    if (folderId.isEmpty() || trimmed.isEmpty() || !ensureWritable(QStringLiteral("renameFolder"))) {
        return;
    }
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray fidUtf8 = folderId.toUtf8();
    const QByteArray nameUtf8 = trimmed.toUtf8();

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId = dispatcher.registerRequest(this, [this](const FfiCallResult& res) {
        if (!res.isOk()) {
            emit mutationFailed(QStringLiteral("renameFolder"), res.codeStr, res.message);
            showToast(QStringLiteral("重命名文件夹失败：") + res.message, QStringLiteral("error"));
            return;
        }
        showToast(QStringLiteral("已重命名文件夹"), QStringLiteral("ok"));
        refreshAfterMutation(true);
        emit mutationCompleted(QStringLiteral("renameFolder"), 1);
    });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_folder_rename_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), fidUtf8.constData(),
        nameUtf8.constData(), &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) dispatcher.cancelRequest(reqId);
}

void OrganizeController::setFolderColor(const QString& folderId, const QString& color) {
    if (folderId.isEmpty() || !ensureWritable(QStringLiteral("setFolderColor"))) {
        return;
    }
    const QString trimmed = color.trimmed();
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray fidUtf8 = folderId.toUtf8();
    const QByteArray colorUtf8 = trimmed.toUtf8();

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId = dispatcher.registerRequest(this, [this, trimmed](const FfiCallResult& res) {
        if (!res.isOk()) {
            emit mutationFailed(QStringLiteral("setFolderColor"), res.codeStr, res.message);
            showToast(QStringLiteral("设置文件夹颜色失败：") + res.message, QStringLiteral("error"));
            return;
        }
        showToast(trimmed.isEmpty() ? QStringLiteral("已恢复文件夹默认颜色")
                                    : QStringLiteral("已更新文件夹图标颜色"),
                  QStringLiteral("ok"));
        refreshAfterMutation(false);
        emit mutationCompleted(QStringLiteral("setFolderColor"), 1);
    });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_folder_set_color_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), fidUtf8.constData(),
        colorUtf8.isEmpty() ? nullptr : colorUtf8.constData(), &BridgeDispatcher::onAsyncResult,
        &dispatcher));
    if (!submit.isOk()) dispatcher.cancelRequest(reqId);
}

void OrganizeController::moveFolder(const QString& folderId, const QString& newParentId) {
    if (folderId.isEmpty() || !ensureWritable(QStringLiteral("moveFolder"))) {
        return;
    }
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray fidUtf8 = folderId.toUtf8();
    const QByteArray npUtf8 = newParentId.trimmed().toUtf8();

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId = dispatcher.registerRequest(this, [this](const FfiCallResult& res) {
        if (!res.isOk()) {
            emit mutationFailed(QStringLiteral("moveFolder"), res.codeStr, res.message);
            showToast(QStringLiteral("移动文件夹失败：") + res.message, QStringLiteral("error"));
            return;
        }
        refreshAfterMutation(false);
        emit mutationCompleted(QStringLiteral("moveFolder"), 1);
    });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_folder_move_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), fidUtf8.constData(),
        npUtf8.isEmpty() ? nullptr : npUtf8.constData(), &BridgeDispatcher::onAsyncResult,
        &dispatcher));
    if (!submit.isOk()) dispatcher.cancelRequest(reqId);
}

void OrganizeController::deleteFolder(const QString& folderId) {
    if (folderId.isEmpty() || !ensureWritable(QStringLiteral("deleteFolder"))) {
        return;
    }
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray fidUtf8 = folderId.toUtf8();

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId = dispatcher.registerRequest(this, [this, folderId](const FfiCallResult& res) {
        if (!res.isOk()) {
            emit mutationFailed(QStringLiteral("deleteFolder"), res.codeStr, res.message);
            showToast(QStringLiteral("删除文件夹失败：") + res.message, QStringLiteral("error"));
            return;
        }
        if (m_libraryCtrl != nullptr && m_libraryCtrl->activeFolderId() == folderId) {
            m_libraryCtrl->selectSection(QStringLiteral("all"));
        }
        showToast(QStringLiteral("已删除文件夹（素材已保留在全部素材中）"), QStringLiteral("ok"));
        refreshAfterMutation(true);
        emit mutationCompleted(QStringLiteral("deleteFolder"), 1);
    });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_folder_delete_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), fidUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) dispatcher.cancelRequest(reqId);
}

void OrganizeController::requestDissolveFolder(const QString& folderId) {
    if (folderId.isEmpty() || !ensureWritable(QStringLiteral("dissolveFolder"))) {
        return;
    }
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray fidUtf8 = folderId.toUtf8();

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId = dispatcher.registerRequest(this, [this](const FfiCallResult& res) {
        if (!res.isOk()) {
            emit mutationFailed(QStringLiteral("dissolveFolder"), res.codeStr, res.message);
            showToast(QStringLiteral("查询文件夹信息失败：") + res.message, QStringLiteral("error"));
            return;
        }
        const QJsonObject obj = QJsonDocument::fromJson(res.payloadJsonUtf8).object();
        QVariantMap plan{
            {QStringLiteral("folderId"), obj.value(QStringLiteral("folderId")).toString()},
            {QStringLiteral("folderName"), obj.value(QStringLiteral("folderName")).toString()},
            {QStringLiteral("parentId"), obj.value(QStringLiteral("parentId")).toString()},
            {QStringLiteral("parentName"), obj.value(QStringLiteral("parentName")).toString()},
            {QStringLiteral("directChildFolderCount"),
             obj.value(QStringLiteral("directChildFolderCount")).toInt()},
            {QStringLiteral("directAssetCount"),
             obj.value(QStringLiteral("directAssetCount")).toInt()},
            {QStringLiteral("uncategorizedAssetCount"),
             obj.value(QStringLiteral("uncategorizedAssetCount")).toInt()},
        };
        emit folderDissolveConfirmRequested(plan);
    });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_folder_dissolve_plan_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), fidUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) dispatcher.cancelRequest(reqId);
}

void OrganizeController::exportFolder(const QString& folderId, const QString& targetDirOrUrl) {
    if (folderId.isEmpty() || m_engineCtrl == nullptr || !m_engineCtrl->ready() ||
        m_libraryCtrl == nullptr || !m_libraryCtrl->libraryOpen()) {
        return;
    }
    QString localDir = targetDirOrUrl.trimmed();
    if (localDir.startsWith(QStringLiteral("file:"), Qt::CaseInsensitive)) {
        const QUrl url(localDir);
        if (url.isLocalFile()) {
            localDir = url.toLocalFile();
        }
    }
    localDir = QDir::toNativeSeparators(localDir.trimmed());
    if (localDir.isEmpty()) {
        showToast(QStringLiteral("请选择有效的导出目标目录"), QStringLiteral("error"));
        return;
    }

    showToast(QStringLiteral("正在按层级导出文件夹..."), QStringLiteral("info"));
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray fidUtf8 = folderId.toUtf8();
    const QByteArray dirUtf8 = localDir.toUtf8();

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId = dispatcher.registerRequest(this, [this](const FfiCallResult& res) {
        if (!res.isOk()) {
            emit mutationFailed(QStringLiteral("exportFolder"), res.codeStr, res.message);
            showToast(QStringLiteral("导出文件夹失败：") + res.message, QStringLiteral("error"));
            return;
        }
        const QJsonObject obj = QJsonDocument::fromJson(res.payloadJsonUtf8).object();
        const QString fname = obj.value(QStringLiteral("folderName")).toString();
        const QString outPath = obj.value(QStringLiteral("exportRootPath")).toString();
        const int foldersCount = obj.value(QStringLiteral("exportedFolders")).toInt();
        const int filesCount = obj.value(QStringLiteral("exportedFiles")).toInt();
        const int missingCount = obj.value(QStringLiteral("missingFiles")).toInt();
        const int failedCount = obj.value(QStringLiteral("failedFiles")).toInt();

        QString summary = QStringLiteral("已导出「%1」：%2 个文件夹，%3 项素材")
                              .arg(fname)
                              .arg(foldersCount)
                              .arg(filesCount);
        if (missingCount > 0 || failedCount > 0) {
            QStringList extras;
            if (missingCount > 0) extras.append(QStringLiteral("缺失/离线 %1").arg(missingCount));
            if (failedCount > 0) extras.append(QStringLiteral("失败 %1").arg(failedCount));
            summary += QStringLiteral("（%1）").arg(extras.join(QStringLiteral("，")));
        }
        showToast(summary, failedCount > 0 ? QStringLiteral("error") : QStringLiteral("ok"));
        emit folderExportCompleted(outPath, foldersCount, filesCount);
    });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_folder_export_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), fidUtf8.constData(),
        dirUtf8.constData(), &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) dispatcher.cancelRequest(reqId);
}

void OrganizeController::dissolveFolder(const QString& folderId) {
    if (folderId.isEmpty() || !ensureWritable(QStringLiteral("dissolveFolder"))) {
        return;
    }
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray fidUtf8 = folderId.toUtf8();

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId = dispatcher.registerRequest(this, [this, folderId](const FfiCallResult& res) {
        if (!res.isOk()) {
            emit mutationFailed(QStringLiteral("dissolveFolder"), res.codeStr, res.message);
            showToast(QStringLiteral("解散文件夹失败：") + res.message, QStringLiteral("error"));
            return;
        }
        const QJsonObject obj = QJsonDocument::fromJson(res.payloadJsonUtf8).object();
        const QString parentId = obj.value(QStringLiteral("parentId")).toString();
        const int movedChildren = obj.value(QStringLiteral("movedChildren")).toInt();
        const int movedAssets = obj.value(QStringLiteral("movedAssets")).toInt();
        const int uncategorized = obj.value(QStringLiteral("uncategorizedAssets")).toInt();

        if (m_libraryCtrl != nullptr && m_libraryCtrl->activeFolderId() == folderId) {
            if (!parentId.isEmpty()) {
                m_libraryCtrl->selectSection(QStringLiteral("folder"), parentId);
            } else {
                m_libraryCtrl->selectSection(QStringLiteral("all"));
            }
        }
        if (!parentId.isEmpty()) {
            showToast(QStringLiteral("已解散文件夹：上移 %1 个子文件夹、%2 项素材至上一级")
                          .arg(movedChildren)
                          .arg(movedAssets),
                      QStringLiteral("ok"));
        } else if (uncategorized > 0) {
            showToast(QStringLiteral("已解散文件夹：%1 项素材已移至「未分类」").arg(uncategorized),
                      QStringLiteral("ok"));
        } else {
            showToast(QStringLiteral("已解散文件夹"), QStringLiteral("ok"));
        }
        refreshAfterMutation(true);
        emit mutationCompleted(QStringLiteral("dissolveFolder"), 1);
    });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_folder_dissolve_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), fidUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) dispatcher.cancelRequest(reqId);
}

void OrganizeController::requestDeleteFolderWithAssets(const QString& folderId) {
    if (folderId.isEmpty() || !ensureWritable(QStringLiteral("deleteFolderWithAssets"))) {
        return;
    }
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray fidUtf8 = folderId.toUtf8();

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId = dispatcher.registerRequest(this, [this](const FfiCallResult& res) {
        if (!res.isOk()) {
            emit mutationFailed(QStringLiteral("deleteFolderWithAssets"), res.codeStr, res.message);
            showToast(QStringLiteral("查询文件夹素材失败：") + res.message, QStringLiteral("error"));
            return;
        }
        const QJsonObject obj = QJsonDocument::fromJson(res.payloadJsonUtf8).object();
        const QString fid = obj.value(QStringLiteral("folderId")).toString();
        const QString fname = obj.value(QStringLiteral("folderName")).toString();
        const int subfolderCount = obj.value(QStringLiteral("subfolderCount")).toInt();
        const int exclusiveCount = obj.value(QStringLiteral("exclusiveCount")).toInt();
        const int sharedCount = obj.value(QStringLiteral("sharedCount")).toInt();

        QStringList paths;
        const QJsonArray exclArr = obj.value(QStringLiteral("exclusiveAssets")).toArray();
        paths.reserve(exclArr.size());
        for (const QJsonValue& v : exclArr) {
            const QString absPath = v.toObject().value(QStringLiteral("absPath")).toString();
            if (!absPath.isEmpty()) {
                paths.append(absPath);
            }
        }
        m_pendingDeleteFolderId = fid;
        m_pendingDeleteExclusivePaths = paths;

        QVariantMap plan{
            {QStringLiteral("folderId"), fid},
            {QStringLiteral("folderName"), fname},
            {QStringLiteral("subfolderCount"), subfolderCount},
            {QStringLiteral("exclusiveCount"), exclusiveCount},
            {QStringLiteral("sharedCount"), sharedCount},
        };
        emit folderDeleteAssetsConfirmRequested(plan);
    });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_folder_delete_plan_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), fidUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) dispatcher.cancelRequest(reqId);
}

void OrganizeController::confirmDeleteFolderWithAssets(const QString& folderId) {
    if (folderId.isEmpty() || !ensureWritable(QStringLiteral("deleteFolderWithAssets"))) {
        return;
    }

    QStringList pathsToTrash;
    if (m_pendingDeleteFolderId == folderId) {
        pathsToTrash = m_pendingDeleteExclusivePaths;
    }
    m_pendingDeleteFolderId.clear();
    m_pendingDeleteExclusivePaths.clear();

    const QString dbPath = m_libraryCtrl->currentDbPath();
    const QByteArray dbUtf8 = dbPath.toUtf8();
    const QByteArray fidUtf8 = folderId.toUtf8();

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId = dispatcher.registerRequest(
        this, [this, pathsToTrash = std::move(pathsToTrash)](const FfiCallResult& res) mutable {
            if (!res.isOk()) {
                emit mutationFailed(QStringLiteral("deleteFolderWithAssets"), res.codeStr,
                                    res.message);
                showToast(QStringLiteral("删除文件夹失败：") + res.message, QStringLiteral("error"));
                return;
            }
            const QJsonObject obj = QJsonDocument::fromJson(res.payloadJsonUtf8).object();
            const int deletedExcl = obj.value(QStringLiteral("deletedExclusive")).toInt();
            const int preservedShared = obj.value(QStringLiteral("preservedShared")).toInt();

            auto finalizeUi = [this, deletedExcl, preservedShared](int trashedFiles,
                                                                   int trashErrors) {
                if (m_libraryCtrl != nullptr &&
                    m_libraryCtrl->activeSection() == QStringLiteral("folder")) {
                    m_libraryCtrl->selectSection(QStringLiteral("all"));
                }

                QString msg;
                if (deletedExcl > 0 && preservedShared > 0) {
                    msg = QStringLiteral(
                              "已删除文件夹：%1 项独占素材移入系统回收站，%2 项多分组素材已保留")
                              .arg(trashedFiles > 0 ? trashedFiles : deletedExcl)
                              .arg(preservedShared);
                } else if (deletedExcl > 0) {
                    msg = QStringLiteral("已删除文件夹并将 %1 项独占素材移入系统回收站")
                              .arg(trashedFiles > 0 ? trashedFiles : deletedExcl);
                } else if (preservedShared > 0) {
                    msg = QStringLiteral("已删除文件夹，%1 项同时属于其他文件夹的素材已保留")
                              .arg(preservedShared);
                } else {
                    msg = QStringLiteral("已删除文件夹");
                }
                if (trashErrors > 0) {
                    msg += QStringLiteral("（%1 个原文件移入回收站失败）").arg(trashErrors);
                }
                showToast(msg, trashErrors == 0 ? QStringLiteral("ok") : QStringLiteral("error"));
                refreshAfterMutation(true);
                emit mutationCompleted(QStringLiteral("deleteFolderWithAssets"), deletedExcl + 1);
            };

            // 仅在 SQLite 删除事务提交成功后，才将对应独占原文件移入系统回收站，杜绝删盘留库不一致
            if (pathsToTrash.isEmpty()) {
                finalizeUi(0, 0);
                return;
            }

            QPointer<OrganizeController> self(this);
            QThreadPool::globalInstance()->start(QRunnable::create(
                [self, pathsToTrash = std::move(pathsToTrash),
                 finalizeUi = std::move(finalizeUi)]() mutable {
                    int trashedFiles = 0;
                    int trashErrors = 0;
                    for (const QString& absPath : pathsToTrash) {
                        if (!absPath.isEmpty() && QFileInfo::exists(absPath)) {
                            if (QFile::moveToTrash(absPath)) {
                                ++trashedFiles;
                            } else {
                                ++trashErrors;
                            }
                        }
                    }
                    QObject* app = QCoreApplication::instance();
                    if (app == nullptr) {
                        return;
                    }
                    QMetaObject::invokeMethod(
                        app,
                        [self, finalizeUi = std::move(finalizeUi), trashedFiles,
                         trashErrors]() mutable {
                            if (self) {
                                finalizeUi(trashedFiles, trashErrors);
                            }
                        },
                        Qt::QueuedConnection);
                }));
        });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_folder_delete_with_assets_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), fidUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) {
        dispatcher.cancelRequest(reqId);
    }
}

void OrganizeController::executeAssignFoldersDirect(const QStringList& assetIds,
                                                    const QStringList& folderIds,
                                                    const QString& mode) {
    if (assetIds.isEmpty() || !ensureWritable(QStringLiteral("assignFolders"))) {
        return;
    }
    QJsonObject req{
        {QStringLiteral("assetIds"), QJsonArray::fromStringList(assetIds)},
        {QStringLiteral("folderIds"), QJsonArray::fromStringList(folderIds)},
        {QStringLiteral("mode"), mode.isEmpty() ? QStringLiteral("add") : mode},
    };
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray reqUtf8 = QJsonDocument(req).toJson(QJsonDocument::Compact);

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId = dispatcher.registerRequest(this, [this, mode](const FfiCallResult& res) {
        if (!res.isOk()) {
            emit mutationFailed(QStringLiteral("assignFolders"), res.codeStr, res.message);
            showToast(QStringLiteral("分组操作失败：") + res.message, QStringLiteral("error"));
            return;
        }
        const int affected =
            QJsonDocument::fromJson(res.payloadJsonUtf8).object().value(QStringLiteral("affected")).toInt();
        const QString label = (mode == QStringLiteral("remove"))
                                  ? QStringLiteral("已移出分组")
                                  : (mode == QStringLiteral("replace")
                                         ? QStringLiteral("已更新分组归属")
                                         : QStringLiteral("已加入分组（一图多分组）"));
        showToast(label, QStringLiteral("ok"));
        refreshAfterMutation(true);
        emit mutationCompleted(QStringLiteral("assignFolders"), affected);
    });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_assets_assign_folders_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), reqUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) dispatcher.cancelRequest(reqId);
}

void OrganizeController::forceAssignFolders(const QStringList& assetIds,
                                            const QStringList& folderIds, const QString& mode) {
    executeAssignFoldersDirect(assetIds, folderIds, mode);
}

void OrganizeController::assignFolders(const QStringList& assetIds, const QStringList& folderIds,
                                       const QString& mode) {
    if (assetIds.isEmpty() || !ensureWritable(QStringLiteral("assignFolders"))) {
        return;
    }
    const QString normMode = mode.isEmpty() ? QStringLiteral("add") : mode;
    const bool isIndexed = (m_libraryCtrl != nullptr &&
                            m_libraryCtrl->libraryMode() == QStringLiteral("indexed"));

    if (isIndexed && normMode == QStringLiteral("add") && !folderIds.isEmpty()) {
        QJsonObject req{
            {QStringLiteral("assetIds"), QJsonArray::fromStringList(assetIds)},
            {QStringLiteral("folderIds"), QJsonArray::fromStringList(folderIds)},
        };
        const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
        const QByteArray reqUtf8 = QJsonDocument(req).toJson(QJsonDocument::Compact);
        auto& dispatcher = m_engineCtrl->dispatcher();
        const uint64_t reqId =
            dispatcher.registerRequest(this, [this, assetIds, folderIds, normMode](const FfiCallResult& res) {
                if (!res.isOk()) {
                    emit mutationFailed(QStringLiteral("assignFolders"), res.codeStr, res.message);
                    showToast(QStringLiteral("检查索引分组冲突失败，已取消操作：") + res.message,
                              QStringLiteral("error"));
                    return;
                }
                const QJsonObject obj = QJsonDocument::fromJson(res.payloadJsonUtf8).object();
                if (obj.value(QStringLiteral("needsConfirm")).toBool(false)) {
                    QStringList targetNames;
                    for (const QJsonValue& v : obj.value(QStringLiteral("targetFolderNames")).toArray()) {
                        if (v.isString()) targetNames.append(v.toString());
                    }
                    QVariantMap plan{
                        {QStringLiteral("kind"), QStringLiteral("assign")},
                        {QStringLiteral("assetIds"), assetIds},
                        {QStringLiteral("folderIds"), folderIds},
                        {QStringLiteral("conflictCount"), obj.value(QStringLiteral("conflictCount")).toInt()},
                        {QStringLiteral("sampleFileName"), obj.value(QStringLiteral("sampleFileName")).toString()},
                        {QStringLiteral("targetFolderName"), targetNames.join(QStringLiteral("、"))},
                    };
                    emit indexedMultiFolderConfirmRequested(plan);
                    return;
                }
                executeAssignFoldersDirect(assetIds, folderIds, normMode);
            });
        const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_indexed_assign_plan_async(
            m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), reqUtf8.constData(),
            &BridgeDispatcher::onAsyncResult, &dispatcher));
        if (!submit.isOk()) {
            dispatcher.cancelRequest(reqId);
            emit mutationFailed(QStringLiteral("assignFolders"), submit.codeStr, submit.message);
            showToast(QStringLiteral("检查索引分组冲突失败，已取消操作：") + submit.message,
                      QStringLiteral("error"));
        }
        return;
    }

    if (isIndexed && normMode == QStringLiteral("remove") && folderIds.size() == 1) {
        const QString ctxFolderId = folderIds.first();
        QJsonObject req{
            {QStringLiteral("assetIds"), QJsonArray::fromStringList(assetIds)},
            {QStringLiteral("contextFolderId"), ctxFolderId},
        };
        const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
        const QByteArray reqUtf8 = QJsonDocument(req).toJson(QJsonDocument::Compact);
        auto& dispatcher = m_engineCtrl->dispatcher();
        const uint64_t reqId =
            dispatcher.registerRequest(this, [this, assetIds, folderIds, ctxFolderId](const FfiCallResult& res) {
                if (!res.isOk()) {
                    emit mutationFailed(QStringLiteral("assignFolders"), res.codeStr, res.message);
                    showToast(QStringLiteral("检查索引移出安全性失败，已取消操作：") + res.message,
                              QStringLiteral("error"));
                    return;
                }
                const QJsonObject obj = QJsonDocument::fromJson(res.payloadJsonUtf8).object();
                if (obj.value(QStringLiteral("needsConfirm")).toBool(false)) {
                    QVariantList cands;
                    for (const QJsonValue& v : obj.value(QStringLiteral("candidateFolders")).toArray()) {
                        if (v.isObject()) cands.append(v.toObject().toVariantMap());
                    }
                    QVariantMap plan{
                        {QStringLiteral("kind"), QStringLiteral("delete")},
                        {QStringLiteral("actionType"), QStringLiteral("remove_from_folder")},
                        {QStringLiteral("assetIds"), assetIds},
                        {QStringLiteral("folderIds"), folderIds},
                        {QStringLiteral("contextFolderId"), ctxFolderId},
                        {QStringLiteral("affectedCount"), obj.value(QStringLiteral("affectedCount")).toInt()},
                        {QStringLiteral("sampleFileName"), obj.value(QStringLiteral("sampleFileName")).toString()},
                        {QStringLiteral("sourceFolderId"), obj.value(QStringLiteral("sourceFolderId")).toString()},
                        {QStringLiteral("sourceFolderName"), obj.value(QStringLiteral("sourceFolderName")).toString()},
                        {QStringLiteral("candidateFolders"), cands},
                    };
                    emit indexedRealDeleteConfirmRequested(plan);
                    return;
                }
                executeAssignFoldersDirect(assetIds, folderIds, QStringLiteral("remove"));
            });
        const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_indexed_delete_plan_async(
            m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), reqUtf8.constData(),
            &BridgeDispatcher::onAsyncResult, &dispatcher));
        if (!submit.isOk()) {
            dispatcher.cancelRequest(reqId);
            emit mutationFailed(QStringLiteral("assignFolders"), submit.codeStr, submit.message);
            showToast(QStringLiteral("检查索引移出安全性失败，已取消操作：") + submit.message,
                      QStringLiteral("error"));
        }
        return;
    }

    executeAssignFoldersDirect(assetIds, folderIds, normMode);
}

void OrganizeController::confirmIndexedAssign(const QStringList& assetIds,
                                              const QStringList& folderIds,
                                              const QString& strategy) {
    if (assetIds.isEmpty() || folderIds.isEmpty() || !ensureWritable(QStringLiteral("assignFolders"))) {
        return;
    }
    if (strategy != QStringLiteral("copy")) {
        executeAssignFoldersDirect(assetIds, folderIds, QStringLiteral("add"));
        return;
    }
    QJsonObject req{
        {QStringLiteral("assetIds"), QJsonArray::fromStringList(assetIds)},
        {QStringLiteral("folderIds"), QJsonArray::fromStringList(folderIds)},
    };
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray reqUtf8 = QJsonDocument(req).toJson(QJsonDocument::Compact);

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId = dispatcher.registerRequest(this, [this](const FfiCallResult& res) {
        if (!res.isOk()) {
            emit mutationFailed(QStringLiteral("indexedCopy"), res.codeStr, res.message);
            showToast(QStringLiteral("复制到目标文件夹失败：") + res.message, QStringLiteral("error"));
            return;
        }
        const int created =
            QJsonDocument::fromJson(res.payloadJsonUtf8).object().value(QStringLiteral("created")).toInt();
        showToast(QStringLiteral("已为目标文件夹保存 %1 份独立副本").arg(created), QStringLiteral("ok"));
        refreshAfterMutation(true);
        emit mutationCompleted(QStringLiteral("indexedCopy"), created);
    });
    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_indexed_copy_to_folders_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), reqUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) dispatcher.cancelRequest(reqId);
}

void OrganizeController::confirmIndexedRelocateAndDetach(const QStringList& assetIds,
                                                         const QString& targetFolderId,
                                                         const QString& detachFolderId) {
    if (assetIds.isEmpty() || targetFolderId.isEmpty() ||
        !ensureWritable(QStringLiteral("indexedRelocate"))) {
        return;
    }
    QJsonObject req{
        {QStringLiteral("assetIds"), QJsonArray::fromStringList(assetIds)},
        {QStringLiteral("targetFolderId"), targetFolderId},
    };
    if (!detachFolderId.isEmpty()) {
        req.insert(QStringLiteral("detachFolderId"), detachFolderId);
    }
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray reqUtf8 = QJsonDocument(req).toJson(QJsonDocument::Compact);

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId = dispatcher.registerRequest(this, [this](const FfiCallResult& res) {
        if (!res.isOk()) {
            emit mutationFailed(QStringLiteral("indexedRelocate"), res.codeStr, res.message);
            showToast(QStringLiteral("迁移原图失败：") + res.message, QStringLiteral("error"));
            return;
        }
        const int moved =
            QJsonDocument::fromJson(res.payloadJsonUtf8).object().value(QStringLiteral("moved")).toInt();
        showToast(QStringLiteral("已将 %1 项原图移至目标引用文件夹并移除当前项").arg(moved),
                  QStringLiteral("ok"));
        refreshAfterMutation(true);
        emit mutationCompleted(QStringLiteral("indexedRelocate"), moved);
    });
    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_indexed_relocate_and_detach_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), reqUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) dispatcher.cancelRequest(reqId);
}

void OrganizeController::requestRemoveAssets(const QStringList& assetIds, const QString& mode,
                                             const QString& contextFolderId) {
    if (assetIds.isEmpty() || !ensureWritable(QStringLiteral("removeAssets"))) {
        return;
    }
    const QString normMode = mode.isEmpty() ? QStringLiteral("trash") : mode;
    const bool isIndexed = (m_libraryCtrl != nullptr &&
                            m_libraryCtrl->libraryMode() == QStringLiteral("indexed"));
    auto proceedDirectly = [this, assetIds, normMode]() {
        if (normMode == QStringLiteral("system_trash")) {
            emit systemTrashProceedRequested(assetIds);
        } else {
            removeAssets(assetIds, normMode);
        }
    };

    if (!isIndexed || normMode == QStringLiteral("restore")) {
        proceedDirectly();
        return;
    }

    const QString effectiveCtx =
        !contextFolderId.isEmpty()
            ? contextFolderId
            : (m_libraryCtrl->activeSection() == QStringLiteral("folder")
                   ? m_libraryCtrl->activeFolderId()
                   : QString());
    QJsonObject req{
        {QStringLiteral("assetIds"), QJsonArray::fromStringList(assetIds)},
    };
    if (!effectiveCtx.isEmpty()) {
        req.insert(QStringLiteral("contextFolderId"), effectiveCtx);
    }
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray reqUtf8 = QJsonDocument(req).toJson(QJsonDocument::Compact);

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId =
        dispatcher.registerRequest(this, [this, assetIds, normMode, effectiveCtx, proceedDirectly](const FfiCallResult& res) {
            if (!res.isOk()) {
                emit mutationFailed(QStringLiteral("removeAssets"), res.codeStr, res.message);
                showToast(QStringLiteral("检查索引删除安全性失败，已取消操作：") + res.message,
                          QStringLiteral("error"));
                return;
            }
            const QJsonObject obj = QJsonDocument::fromJson(res.payloadJsonUtf8).object();
            if (obj.value(QStringLiteral("needsConfirm")).toBool(false)) {
                QVariantList cands;
                for (const QJsonValue& v : obj.value(QStringLiteral("candidateFolders")).toArray()) {
                    if (v.isObject()) cands.append(v.toObject().toVariantMap());
                }
                QVariantMap plan{
                    {QStringLiteral("kind"), QStringLiteral("delete")},
                    {QStringLiteral("actionType"), normMode},
                    {QStringLiteral("assetIds"), assetIds},
                    {QStringLiteral("contextFolderId"), effectiveCtx},
                    {QStringLiteral("affectedCount"), obj.value(QStringLiteral("affectedCount")).toInt()},
                    {QStringLiteral("sampleFileName"), obj.value(QStringLiteral("sampleFileName")).toString()},
                    {QStringLiteral("sourceFolderId"), obj.value(QStringLiteral("sourceFolderId")).toString()},
                    {QStringLiteral("sourceFolderName"), obj.value(QStringLiteral("sourceFolderName")).toString()},
                    {QStringLiteral("candidateFolders"), cands},
                };
                emit indexedRealDeleteConfirmRequested(plan);
                return;
            }
            proceedDirectly();
        });
    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_indexed_delete_plan_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), reqUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) {
        dispatcher.cancelRequest(reqId);
        emit mutationFailed(QStringLiteral("removeAssets"), submit.codeStr, submit.message);
        showToast(QStringLiteral("检查索引删除安全性失败，已取消操作：") + submit.message,
                  QStringLiteral("error"));
    }
}

void OrganizeController::removeAssets(const QStringList& assetIds, const QString& mode) {
    if (assetIds.isEmpty() || !ensureWritable(QStringLiteral("removeAssets"))) {
        return;
    }
    const QString normMode = mode.isEmpty() ? QStringLiteral("trash") : mode;
    QJsonObject req{
        {QStringLiteral("assetIds"), QJsonArray::fromStringList(assetIds)},
        {QStringLiteral("mode"), normMode},
    };
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray reqUtf8 = QJsonDocument(req).toJson(QJsonDocument::Compact);

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId = dispatcher.registerRequest(this, [this, normMode, assetIds](const FfiCallResult& res) {
        if (!res.isOk()) {
            emit mutationFailed(QStringLiteral("removeAssets"), res.codeStr, res.message);
            showToast(QStringLiteral("操作失败：") + res.message, QStringLiteral("error"));
            return;
        }
        const QJsonObject obj = QJsonDocument::fromJson(res.payloadJsonUtf8).object();
        const int affected = obj.value(QStringLiteral("affected")).toInt();
        if (assetIds.contains(m_activeDetailAssetId) && normMode != QStringLiteral("restore")) {
            clearAssetDetail();
        }
        if (normMode == QStringLiteral("trash")) {
            showToast(QStringLiteral("已移入回收站（%1 项，原文件保留）").arg(affected), QStringLiteral("info"));
        } else if (normMode == QStringLiteral("restore")) {
            showToast(QStringLiteral("已从回收站恢复 %1 项").arg(affected), QStringLiteral("ok"));
        } else if (normMode == QStringLiteral("index_only")) {
            showToast(QStringLiteral("已从索引永久移除 %1 项（原文件保留）").arg(affected), QStringLiteral("ok"));
        } else {
            showToast(QStringLiteral("已彻底删除 %1 项素材及原文件").arg(affected), QStringLiteral("ok"));
        }
        refreshAfterMutation(false);
        emit mutationCompleted(QStringLiteral("removeAssets:") + normMode, affected);
    });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_assets_remove_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), reqUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) dispatcher.cancelRequest(reqId);
}

void OrganizeController::renameTag(const QString& tagId, const QString& newName) {
    const QString trimmed = newName.trimmed();
    if (tagId.isEmpty() || trimmed.isEmpty() || !ensureWritable(QStringLiteral("renameTag"))) {
        return;
    }
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray tidUtf8 = tagId.toUtf8();
    const QByteArray nameUtf8 = trimmed.toUtf8();

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId = dispatcher.registerRequest(this, [this](const FfiCallResult& res) {
        if (!res.isOk()) {
            emit mutationFailed(QStringLiteral("renameTag"), res.codeStr, res.message);
            showToast(QStringLiteral("重命名标签失败：") + res.message, QStringLiteral("error"));
            return;
        }
        showToast(QStringLiteral("已重命名标签并同步 FTS5"), QStringLiteral("ok"));
        refreshAfterMutation(true);
        emit mutationCompleted(QStringLiteral("renameTag"), 1);
    });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_tag_rename_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), tidUtf8.constData(),
        nameUtf8.constData(), &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) dispatcher.cancelRequest(reqId);
}

void OrganizeController::deleteTag(const QString& tagId) {
    if (tagId.isEmpty() || !ensureWritable(QStringLiteral("deleteTag"))) {
        return;
    }
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray tidUtf8 = tagId.toUtf8();

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId = dispatcher.registerRequest(this, [this, tagId](const FfiCallResult& res) {
        if (!res.isOk()) {
            emit mutationFailed(QStringLiteral("deleteTag"), res.codeStr, res.message);
            showToast(QStringLiteral("删除标签失败：") + res.message, QStringLiteral("error"));
            return;
        }
        const int detached =
            QJsonDocument::fromJson(res.payloadJsonUtf8).object().value(QStringLiteral("detached")).toInt();
        showToast(QStringLiteral("已删除标签（从 %1 项素材解除关联）").arg(detached), QStringLiteral("ok"));
        if (m_libraryCtrl != nullptr && m_libraryCtrl->activeTagIds().contains(tagId)) {
            m_libraryCtrl->toggleTagFilter(tagId);
        }
        refreshAfterMutation(true);
        emit mutationCompleted(QStringLiteral("deleteTag"), detached);
    });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_tag_delete_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), tidUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) dispatcher.cancelRequest(reqId);
}

void OrganizeController::beginCardDrag(const QStringList& assetIds, double sceneX, double sceneY) {
    if (assetIds.isEmpty() || m_libraryCtrl == nullptr || m_libraryCtrl->readOnly()) {
        return;
    }
    m_cardDragActive = true;
    m_cardDragAssetIds = assetIds;
    m_cardDragSceneX = sceneX;
    m_cardDragSceneY = sceneY;
    m_hoveredDropFolderId.clear();
    emit cardDragChanged();
}

void OrganizeController::updateCardDrag(double sceneX, double sceneY) {
    if (!m_cardDragActive) return;
    m_cardDragSceneX = sceneX;
    m_cardDragSceneY = sceneY;
    emit cardDragChanged();
}

void OrganizeController::setHoveredDropFolder(const QString& folderId) {
    if (m_hoveredDropFolderId != folderId) {
        m_hoveredDropFolderId = folderId;
        emit cardDragChanged();
    }
}

void OrganizeController::finishCardDrag() {
    if (!m_cardDragActive) return;
    const QString targetFolder = m_hoveredDropFolderId;
    const QStringList ids = m_cardDragAssetIds;
    cancelCardDrag();
    if (!targetFolder.isEmpty() && !ids.isEmpty()) {
        assignFolders(ids, {targetFolder}, QStringLiteral("add"));
    }
}

void OrganizeController::cancelCardDrag() {
    if (!m_cardDragActive && m_hoveredDropFolderId.isEmpty()) return;
    m_cardDragActive = false;
    m_cardDragAssetIds.clear();
    m_hoveredDropFolderId.clear();
    emit cardDragChanged();
}

}  // namespace miaopic
