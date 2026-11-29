#include "controllers/OrganizeController.h"

#include <QFile>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>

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
    const uint64_t reqId = dispatcher.registerRequest([this, trimmed](const FfiCallResult& res) {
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
    const uint64_t reqId = dispatcher.registerRequest([this](const FfiCallResult& res) {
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

void OrganizeController::moveFolder(const QString& folderId, const QString& newParentId) {
    if (folderId.isEmpty() || !ensureWritable(QStringLiteral("moveFolder"))) {
        return;
    }
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray fidUtf8 = folderId.toUtf8();
    const QByteArray npUtf8 = newParentId.trimmed().toUtf8();

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId = dispatcher.registerRequest([this](const FfiCallResult& res) {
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
    const uint64_t reqId = dispatcher.registerRequest([this, folderId](const FfiCallResult& res) {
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

void OrganizeController::dissolveFolder(const QString& folderId) {
    if (folderId.isEmpty() || !ensureWritable(QStringLiteral("dissolveFolder"))) {
        return;
    }
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray fidUtf8 = folderId.toUtf8();

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId = dispatcher.registerRequest([this, folderId](const FfiCallResult& res) {
        if (!res.isOk()) {
            emit mutationFailed(QStringLiteral("dissolveFolder"), res.codeStr, res.message);
            showToast(QStringLiteral("解散文件夹失败：") + res.message, QStringLiteral("error"));
            return;
        }
        const QJsonObject obj = QJsonDocument::fromJson(res.payloadJson.toUtf8()).object();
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
    const uint64_t reqId = dispatcher.registerRequest([this](const FfiCallResult& res) {
        if (!res.isOk()) {
            emit mutationFailed(QStringLiteral("deleteFolderWithAssets"), res.codeStr, res.message);
            showToast(QStringLiteral("查询文件夹素材失败：") + res.message, QStringLiteral("error"));
            return;
        }
        const QJsonObject obj = QJsonDocument::fromJson(res.payloadJson.toUtf8()).object();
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

    int trashedFiles = 0;
    int trashErrors = 0;
    if (m_pendingDeleteFolderId == folderId) {
        for (const QString& absPath : std::as_const(m_pendingDeleteExclusivePaths)) {
            if (!absPath.isEmpty() && QFileInfo::exists(absPath)) {
                if (QFile::moveToTrash(absPath)) {
                    ++trashedFiles;
                } else {
                    ++trashErrors;
                }
            }
        }
    }
    m_pendingDeleteFolderId.clear();
    m_pendingDeleteExclusivePaths.clear();

    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray fidUtf8 = folderId.toUtf8();

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId =
        dispatcher.registerRequest([this, folderId, trashedFiles, trashErrors](const FfiCallResult& res) {
            if (!res.isOk()) {
                emit mutationFailed(QStringLiteral("deleteFolderWithAssets"), res.codeStr, res.message);
                showToast(QStringLiteral("删除文件夹失败：") + res.message, QStringLiteral("error"));
                return;
            }
            const QJsonObject obj = QJsonDocument::fromJson(res.payloadJson.toUtf8()).object();
            const int deletedExcl = obj.value(QStringLiteral("deletedExclusive")).toInt();
            const int preservedShared = obj.value(QStringLiteral("preservedShared")).toInt();

            if (m_libraryCtrl != nullptr && m_libraryCtrl->activeSection() == QStringLiteral("folder")) {
                m_libraryCtrl->selectSection(QStringLiteral("all"));
            }

            QString msg;
            if (deletedExcl > 0 && preservedShared > 0) {
                msg = QStringLiteral("已删除文件夹：%1 项独占素材移入系统回收站，%2 项多分组素材已保留")
                          .arg(trashedFiles > 0 ? trashedFiles : deletedExcl)
                          .arg(preservedShared);
            } else if (deletedExcl > 0) {
                msg = QStringLiteral("已删除文件夹并将 %1 项独占素材移入系统回收站")
                          .arg(trashedFiles > 0 ? trashedFiles : deletedExcl);
            } else if (preservedShared > 0) {
                msg = QStringLiteral("已删除文件夹，%1 项同时属于其他文件夹的素材已保留").arg(preservedShared);
            } else {
                msg = QStringLiteral("已删除文件夹");
            }
            if (trashErrors > 0) {
                msg += QStringLiteral("（%1 个原文件移入回收站失败）").arg(trashErrors);
            }
            showToast(msg, trashErrors == 0 ? QStringLiteral("ok") : QStringLiteral("error"));
            refreshAfterMutation(true);
            emit mutationCompleted(QStringLiteral("deleteFolderWithAssets"), deletedExcl + 1);
        });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_folder_delete_with_assets_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), fidUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) dispatcher.cancelRequest(reqId);
}

void OrganizeController::assignFolders(const QStringList& assetIds, const QStringList& folderIds,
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
    const uint64_t reqId = dispatcher.registerRequest([this, mode](const FfiCallResult& res) {
        if (!res.isOk()) {
            emit mutationFailed(QStringLiteral("assignFolders"), res.codeStr, res.message);
            showToast(QStringLiteral("分组操作失败：") + res.message, QStringLiteral("error"));
            return;
        }
        const int affected =
            QJsonDocument::fromJson(res.payloadJson.toUtf8()).object().value(QStringLiteral("affected")).toInt();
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
    const uint64_t reqId = dispatcher.registerRequest([this, normMode, assetIds](const FfiCallResult& res) {
        if (!res.isOk()) {
            emit mutationFailed(QStringLiteral("removeAssets"), res.codeStr, res.message);
            showToast(QStringLiteral("操作失败：") + res.message, QStringLiteral("error"));
            return;
        }
        const QJsonObject obj = QJsonDocument::fromJson(res.payloadJson.toUtf8()).object();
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
    const uint64_t reqId = dispatcher.registerRequest([this](const FfiCallResult& res) {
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
    const uint64_t reqId = dispatcher.registerRequest([this](const FfiCallResult& res) {
        if (!res.isOk()) {
            emit mutationFailed(QStringLiteral("deleteTag"), res.codeStr, res.message);
            showToast(QStringLiteral("删除标签失败：") + res.message, QStringLiteral("error"));
            return;
        }
        const int detached =
            QJsonDocument::fromJson(res.payloadJson.toUtf8()).object().value(QStringLiteral("detached")).toInt();
        showToast(QStringLiteral("已删除标签（从 %1 项素材解除关联）").arg(detached), QStringLiteral("ok"));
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
