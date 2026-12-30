#include "controllers/ImportController.h"

#include <QDateTime>
#include <QJsonArray>
#include <QJsonObject>

#include <algorithm>

#include "controllers/AppShellController.h"
#include "controllers/EngineController.h"
#include "controllers/LibraryController.h"
#include "miaopic_ffi.h"

namespace miaopic {

ImportController::ImportController(QObject* parent) : QObject(parent) {
    m_progressEventHandle.bind(this);
}

void ImportController::initialize(EngineController* engineCtrl, LibraryController* libraryCtrl,
                                  AppShellController* shellCtrl) {
    m_engineCtrl = engineCtrl;
    m_libraryCtrl = libraryCtrl;
    m_shellCtrl = shellCtrl;
    if (m_libraryCtrl != nullptr) {
        auto syncDefaultMode = [this]() {
            if (!m_libraryCtrl->libraryOpen()) return;
            const QString kind = m_libraryCtrl->libraryKind();
            if (kind.isEmpty()) return;
            const bool isIndexedLike =
                (kind == QStringLiteral("indexed") || kind == QStringLiteral("nas_shared"));
            setImportMode(isIndexedLike ? QStringLiteral("indexed") : QStringLiteral("managed"));
        };
        connect(m_libraryCtrl, &LibraryController::libraryStateChanged, this, syncDefaultMode);
        connect(m_libraryCtrl, &LibraryController::libraryAboutToSwitch, this, [this]() {
            cancelPendingIndexedImport();
            m_checkingDups = false;
            if (!m_ignoredPaths.isEmpty()) {
                m_ignoredPaths.clear();
                emit ignoredPathsChanged();
            }
            if (m_importing) {
                cancelImport();
                m_importing = false;
                m_taskId.clear();
                m_importStatus = QStringLiteral("cancelled");
                m_barVisible = false;
                emit progressChanged();
            }
        });
        syncDefaultMode();
    }
}

void ImportController::setImportMode(const QString& mode) {
    QString norm =
        (mode == QStringLiteral("indexed")) ? QStringLiteral("indexed") : QStringLiteral("managed");
    // 单库模式纯净度：已确定模式的素材库锁定导入模式，防止混建异构根目录；空库允许首次导入决定
    if (m_libraryCtrl != nullptr && m_libraryCtrl->libraryOpen()) {
        const QString kind = m_libraryCtrl->libraryKind();
        if (!kind.isEmpty()) {
            const bool isIndexedLike =
                (kind == QStringLiteral("indexed") || kind == QStringLiteral("nas_shared"));
            norm = isIndexedLike ? QStringLiteral("indexed") : QStringLiteral("managed");
        }
    }
    PropUtil::setAndEmit(m_importMode, norm, this, &ImportController::optionsChanged);
}

void ImportController::setDuplicatePolicy(const QString& policy) {
    const QString norm =
        (policy == QStringLiteral("keep")) ? QStringLiteral("keep") : QStringLiteral("skip");
    PropUtil::setAndEmit(m_duplicatePolicy, norm, this, &ImportController::optionsChanged);
}

double ImportController::progressRatio() const noexcept {
    if (m_totalCount <= 0) return 0.0;
    return qBound(0.0, static_cast<double>(m_doneCount) / static_cast<double>(m_totalCount), 1.0);
}

void ImportController::beginImportProgress(const QString& initialLabel) {
    m_importing = true;
    m_barVisible = true;
    m_importStatus = QStringLiteral("running");
    m_totalCount = 0;
    m_doneCount = 0;
    m_failedCount = 0;
    m_duplicateCount = 0;
    m_currentFile = initialLabel;
    m_lastSummary.clear();
    m_foldersRefreshed = false;
    m_firstBatchRefreshed = false;
    m_lastProgressiveRefreshMs = 0;
    m_progressiveRefreshCount = 0;
    m_lastRefreshedCreated = 0;
    emit progressChanged();
}

void ImportController::failImportTask(const QString& toastPrefix, const FfiCallResult& res) {
    m_importing = false;
    m_taskId.clear();
    m_importStatus = QStringLiteral("failed");
    m_lastSummary = res.message;
    emit progressChanged();
    emit importFailed(res.codeStr, res.message);
    showToast(toastPrefix + res.message, QStringLiteral("error"));
}

template <typename SubmitFn, typename OkFn>
void ImportController::submitImportTask(const QString& initialLabel, const QString& errPrefix,
                                        SubmitFn&& submitFn, OkFn&& onOk) {
    const uint64_t epoch = m_libraryCtrl != nullptr ? m_libraryCtrl->libraryEpoch() : 0;
    beginImportProgress(initialLabel);
    const FfiCallResult submit = FfiAsync::submit(
        m_engineCtrl->dispatcher(), this, std::forward<SubmitFn>(submitFn),
        [this, epoch, errPrefix, ok = std::forward<OkFn>(onOk)](const FfiCallResult& res) mutable {
            if (m_libraryCtrl != nullptr && m_libraryCtrl->libraryEpoch() != epoch) return;
            if (!res.isOk()) {
                failImportTask(errPrefix, res);
                return;
            }
            m_importing = false;
            m_taskId.clear();
            ok(JsonUtil::parseObject(res.payloadJsonUtf8));
        },
        [this, epoch](const FfiCallResult& sub) {
            if (m_libraryCtrl != nullptr && m_libraryCtrl->libraryEpoch() != epoch) return;
            failImportTask({}, sub);
        });
    if (submit.isOk()) {
        m_taskId =
            JsonUtil::parseObject(submit.payloadJsonUtf8).value(QStringLiteral("taskId")).toString();
        emit progressChanged();
    }
}

void ImportController::importEagleLibrary(const QString& eagleDirOrUrl, const QString& displayName,
                                          bool includeDeleted) {
    if (!ensureWritableLibrary()) return;
    const QString dirPath = AppPaths::toNativeLocalPath(eagleDirOrUrl);
    if (dirPath.isEmpty()) {
        showToast(QStringLiteral("请选择有效的 Eagle .library 目录"), QStringLiteral("error"));
        return;
    }

    const uint64_t epoch = m_libraryCtrl->libraryEpoch();
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray dirUtf8 = dirPath.toUtf8();
    const QByteArray nameUtf8 = displayName.trimmed().toUtf8();
    submitImportTask(
        QStringLiteral("正在扫描 Eagle 素材库..."), QStringLiteral("Eagle 导入失败："),
        [&](uint64_t reqId, MiaoFfiAsyncCallback cb, void* tok) {
            return miaopic_import_eagle_async(
                m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), dirUtf8.constData(),
                FfiAsync::cStrOrNull(nameUtf8), includeDeleted,
                &ImportController::onProgressEventStatic, m_progressEventHandle.asUserData(), cb,
                tok);
        },
        [this, epoch](const QJsonObject& obj) {
            const bool cancelled = obj.value(QStringLiteral("cancelled")).toBool();
            const int created = obj.value(QStringLiteral("assetsCreated")).toInt();
            const int folders = obj.value(QStringLiteral("foldersCreated")).toInt();
            const int skippedInvalid = obj.value(QStringLiteral("assetsSkippedInvalid")).toInt();
            m_importStatus = cancelled ? QStringLiteral("cancelled") : QStringLiteral("completed");
            m_lastSummary =
                cancelled
                    ? QStringLiteral("已取消 Eagle 导入（已保留 %1 张素材 / %2 文件夹）")
                          .arg(created)
                          .arg(folders)
                    : QStringLiteral("Eagle 导入完成：%1 张素材 / %2 文件夹（跳过无效 %3）")
                          .arg(created)
                          .arg(folders)
                          .arg(skippedInvalid);
            emit progressChanged();
            emit importCompleted(cancelled, created, skippedInvalid, 0);
            showToast(m_lastSummary, cancelled ? QStringLiteral("info") : QStringLiteral("ok"));
            if (m_libraryCtrl != nullptr && m_libraryCtrl->libraryEpoch() == epoch) {
                m_libraryCtrl->notifyDataMutated();
                m_libraryCtrl->refreshOffline();
            }
        });
}

void ImportController::importPaths(const QStringList& paths, const QString& mode,
                                   const QString& targetFolderId) {
    if (!ensureWritableLibrary()) return;
    QStringList cleanPaths;
    cleanPaths.reserve(paths.size());
    for (const QString& p : paths) {
        if (const QString local = AppPaths::toNativeLocalPath(p); !local.isEmpty()) {
            cleanPaths.append(local);
        }
    }
    if (cleanPaths.isEmpty()) return;

    const QString kind = m_libraryCtrl->libraryKind();
    const bool isIndexedLike =
        (kind == QStringLiteral("indexed") || kind == QStringLiteral("nas_shared"));
    const QString effectiveMode =
        !kind.isEmpty() ? (isIndexedLike ? QStringLiteral("indexed") : QStringLiteral("managed"))
                        : (mode.isEmpty() ? m_importMode : mode);
    const QString effectiveFolder =
        !targetFolderId.isEmpty()
            ? targetFolderId
            : (m_libraryCtrl->activeSection() == QStringLiteral("folder")
                   ? m_libraryCtrl->activeFolderId()
                   : QString());

    if (isIndexedLike && effectiveMode == QStringLiteral("indexed") && !effectiveFolder.isEmpty()) {
        const QJsonObject checkReq{
            {QStringLiteral("paths"), QJsonArray::fromStringList(cleanPaths)},
            {QStringLiteral("targetFolderId"), effectiveFolder},
        };
        const uint64_t epoch = m_libraryCtrl->libraryEpoch();
        m_checkingDups = true;
        FfiAsync::dispatchOrFail(
            m_engineCtrl->engineHandle(), m_engineCtrl->dispatcher(), this,
            miaopic_import_check_indexed_dups_async,
            [this, epoch, cleanPaths, effectiveMode, effectiveFolder](const FfiCallResult& res) {
                if (m_libraryCtrl == nullptr || m_libraryCtrl->libraryEpoch() != epoch) return;
                m_checkingDups = false;
                if (res.isOk()) {
                    const QJsonObject obj = JsonUtil::parseObject(res.payloadJsonUtf8);
                    if (obj.value(QStringLiteral("needsConfirm")).toBool(false)) {
                        m_pendingIndexedPaths = cleanPaths;
                        m_pendingIndexedMode = effectiveMode;
                        m_pendingIndexedFolder = effectiveFolder;
                        m_pendingIndexedPreserveStructure = false;
                        m_pendingIndexedExpandFolder.clear();
                        emit indexedDuplicateImportConfirmRequested(QVariantMap{
                            {QStringLiteral("kind"), QStringLiteral("import_dup")},
                            {QStringLiteral("conflictCount"),
                             obj.value(QStringLiteral("duplicateCount")).toInt()},
                            {QStringLiteral("sampleFileName"),
                             obj.value(QStringLiteral("sampleFileName")).toString()},
                            {QStringLiteral("targetFolderName"),
                             obj.value(QStringLiteral("targetFolderName")).toString()},
                        });
                        return;
                    }
                }
                startBatchImport(cleanPaths, effectiveMode, effectiveFolder, false, {});
            },
            [this, epoch, cleanPaths, effectiveMode, effectiveFolder](const FfiCallResult&) {
                if (m_libraryCtrl == nullptr || m_libraryCtrl->libraryEpoch() != epoch) return;
                m_checkingDups = false;
                startBatchImport(cleanPaths, effectiveMode, effectiveFolder, false, {});
            },
            m_libraryCtrl->currentDbPath().toUtf8().constData(),
            JsonUtil::toCompact(checkReq).constData());
        return;
    }

    startBatchImport(cleanPaths, effectiveMode, effectiveFolder, false, {});
}

void ImportController::confirmPendingIndexedImport(const QString& strategy) {
    if (m_pendingIndexedPaths.isEmpty()) return;
    const QStringList paths = m_pendingIndexedPaths;
    const QString mode = m_pendingIndexedMode;
    const QString folder = m_pendingIndexedFolder;
    const bool preserveStructure = m_pendingIndexedPreserveStructure;
    const QString expandAfter = m_pendingIndexedExpandFolder;
    cancelPendingIndexedImport();
    if (!ensureWritableLibrary()) return;
    startBatchImport(paths, mode, folder, preserveStructure, expandAfter,
                     strategy == QStringLiteral("copy") ? QStringLiteral("keep")
                                                        : QStringLiteral("skip"));
}

void ImportController::cancelPendingIndexedImport() {
    m_pendingIndexedPaths.clear();
    m_pendingIndexedMode.clear();
    m_pendingIndexedFolder.clear();
    m_pendingIndexedPreserveStructure = false;
    m_pendingIndexedExpandFolder.clear();
}

void ImportController::rescanIndexedLibrary(bool silent) {
    if (!ensureWritableLibrary()) return;
    const QString kind = m_libraryCtrl->libraryKind();
    if (kind != QStringLiteral("indexed") && kind != QStringLiteral("nas_shared")) {
        if (!silent) showToast(QStringLiteral("当前素材库不是索引库，无需扫描磁盘"), QStringLiteral("info"));
        return;
    }
    const uint64_t epoch = m_libraryCtrl->libraryEpoch();
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    submitImportTask(
        QStringLiteral("正在扫描索引库磁盘变更..."), QStringLiteral("磁盘扫描失败："),
        [&](uint64_t reqId, MiaoFfiAsyncCallback cb, void* tok) {
            return miaopic_indexed_rescan_async(
                m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(),
                &ImportController::onProgressEventStatic, m_progressEventHandle.asUserData(), cb,
                tok);
        },
        [this, epoch, silent](const QJsonObject& obj) {
            const bool cancelled = obj.value(QStringLiteral("cancelled")).toBool();
            const int added = obj.value(QStringLiteral("assetsAdded")).toInt();
            const int updated = obj.value(QStringLiteral("assetsUpdated")).toInt();
            const int restored = obj.value(QStringLiteral("assetsRestored")).toInt();
            const int relocated = obj.value(QStringLiteral("assetsRelocated")).toInt();
            const int offline = obj.value(QStringLiteral("assetsMarkedOffline")).toInt();
            const int foldersAdded = obj.value(QStringLiteral("foldersAdded")).toInt();
            const int foldersRemoved = obj.value(QStringLiteral("foldersRemoved")).toInt();
            const QStringList updatedIds =
                JsonUtil::toStringList(obj.value(QStringLiteral("updatedAssetIds")).toArray());
            const bool hasChanges = (added + updated + restored + relocated + offline +
                                     foldersAdded + foldersRemoved) > 0;

            m_importStatus = cancelled ? QStringLiteral("cancelled") : QStringLiteral("completed");
            if (cancelled) {
                m_lastSummary = QStringLiteral("已取消磁盘扫描（已处理新增 %1 / 迁移 %2）")
                                    .arg(added)
                                    .arg(relocated);
            } else if (!hasChanges) {
                m_lastSummary = QStringLiteral("磁盘扫描完成：目录与图库完全一致");
            } else {
                QStringList parts;
                if (added > 0) parts.append(QStringLiteral("新增 %1").arg(added));
                if (relocated > 0) parts.append(QStringLiteral("无损迁移 %1").arg(relocated));
                if (updated > 0) parts.append(QStringLiteral("更新 %1").arg(updated));
                if (restored > 0) parts.append(QStringLiteral("恢复 %1").arg(restored));
                if (offline > 0) parts.append(QStringLiteral("离线 %1").arg(offline));
                if (foldersAdded > 0) parts.append(QStringLiteral("新目录 %1").arg(foldersAdded));
                if (foldersRemoved > 0) parts.append(QStringLiteral("清理空目录 %1").arg(foldersRemoved));
                m_lastSummary = QStringLiteral("磁盘扫描完成：") + parts.join(QStringLiteral("，"));
            }
            if (silent && !hasChanges) m_barVisible = false;
            emit progressChanged();
            emit importCompleted(cancelled, added, 0, 0);
            if (!silent || hasChanges || cancelled) {
                showToast(m_lastSummary, cancelled ? QStringLiteral("info") : QStringLiteral("ok"));
            }
            if (m_libraryCtrl != nullptr && m_libraryCtrl->libraryEpoch() == epoch && hasChanges) {
                if (!updatedIds.isEmpty()) m_libraryCtrl->reloadAllThumbnails();
                m_libraryCtrl->notifyDataMutated();
                m_libraryCtrl->refreshOffline();
            }
        });
}

void ImportController::refreshIgnoredPaths() {
    if (m_engineCtrl == nullptr || !m_engineCtrl->ready() || m_libraryCtrl == nullptr ||
        !m_libraryCtrl->libraryOpen()) {
        if (!m_ignoredPaths.isEmpty()) {
            m_ignoredPaths.clear();
            emit ignoredPathsChanged();
        }
        return;
    }
    const uint64_t epoch = m_libraryCtrl->libraryEpoch();
    FfiAsync::dispatchOrFail(
        m_engineCtrl->engineHandle(), m_engineCtrl->dispatcher(), this,
        miaopic_indexed_ignored_list_async,
        [this, epoch](const FfiCallResult& res) {
            if (m_libraryCtrl == nullptr || m_libraryCtrl->libraryEpoch() != epoch) return;
            if (!res.isOk()) return;
            const QJsonObject obj = JsonUtil::parseObject(res.payloadJsonUtf8);
            m_ignoredPaths = JsonUtil::toVariantMapList(obj.value(QStringLiteral("items")).toArray());
            emit ignoredPathsChanged();
        },
        [](const FfiCallResult&) {}, m_libraryCtrl->currentDbPath().toUtf8().constData());
}

void ImportController::restoreIgnoredPaths(const QStringList& relKeys) {
    if (!ensureWritableLibrary()) return;
    const uint64_t epoch = m_libraryCtrl->libraryEpoch();
    const QJsonObject req{{QStringLiteral("relKeys"), QJsonArray::fromStringList(relKeys)}};
    FfiAsync::dispatchOrFail(
        m_engineCtrl->engineHandle(), m_engineCtrl->dispatcher(), this,
        miaopic_indexed_ignored_restore_async,
        [this, epoch](const FfiCallResult& res) {
            if (m_libraryCtrl == nullptr || m_libraryCtrl->libraryEpoch() != epoch) return;
            if (!res.isOk()) {
                showToast(QStringLiteral("恢复忽略路径失败：") + res.message, QStringLiteral("error"));
                return;
            }
            const int restored =
                JsonUtil::parseObject(res.payloadJsonUtf8).value(QStringLiteral("restored")).toInt();
            refreshIgnoredPaths();
            if (restored > 0) {
                showToast(QStringLiteral("已移出忽略名单 %1 项，正在重新扫描…").arg(restored),
                          QStringLiteral("ok"));
                rescanIndexedLibrary(false);
            }
        },
        [this](const FfiCallResult& sub) {
            showToast(QStringLiteral("恢复忽略路径失败：") + sub.message, QStringLiteral("error"));
        },
        m_libraryCtrl->currentDbPath().toUtf8().constData(), JsonUtil::toCompact(req).constData());
}

void ImportController::importFolderAt(const QString& dirOrUrl, const QString& parentFolderId,
                                      const QString& mode) {
    if (!ensureWritableLibrary()) return;
    const QString localDir = AppPaths::toNativeLocalPath(dirOrUrl);
    if (localDir.isEmpty()) return;
    const QString cleanParent = parentFolderId.trimmed();
    const QString kind = m_libraryCtrl->libraryKind();
    const bool isIndexedLike =
        (kind == QStringLiteral("indexed") || kind == QStringLiteral("nas_shared"));
    const QString lockedMode =
        !kind.isEmpty() ? (isIndexedLike ? QStringLiteral("indexed") : QStringLiteral("managed"))
                        : (mode.isEmpty() ? m_importMode : mode);
    if (isIndexedLike && lockedMode == QStringLiteral("indexed")) {
        QJsonObject checkReq{{QStringLiteral("paths"), QJsonArray{localDir}}};
        if (!cleanParent.isEmpty()) checkReq.insert(QStringLiteral("targetFolderId"), cleanParent);
        const uint64_t epoch = m_libraryCtrl->libraryEpoch();
        m_checkingDups = true;
        FfiAsync::dispatchOrFail(
            m_engineCtrl->engineHandle(), m_engineCtrl->dispatcher(), this,
            miaopic_import_check_indexed_dups_async,
            [this, epoch, localDir, lockedMode, cleanParent](const FfiCallResult& res) {
                if (m_libraryCtrl == nullptr || m_libraryCtrl->libraryEpoch() != epoch) return;
                m_checkingDups = false;
                if (res.isOk()) {
                    const QJsonObject obj = JsonUtil::parseObject(res.payloadJsonUtf8);
                    if (obj.value(QStringLiteral("needsConfirm")).toBool(false)) {
                        m_pendingIndexedPaths = {localDir};
                        m_pendingIndexedMode = lockedMode;
                        m_pendingIndexedFolder = cleanParent;
                        m_pendingIndexedPreserveStructure = true;
                        m_pendingIndexedExpandFolder = cleanParent;
                        emit indexedDuplicateImportConfirmRequested(QVariantMap{
                            {QStringLiteral("kind"), QStringLiteral("import_dup")},
                            {QStringLiteral("conflictCount"),
                             obj.value(QStringLiteral("duplicateCount")).toInt()},
                            {QStringLiteral("sampleFileName"),
                             obj.value(QStringLiteral("sampleFileName")).toString()},
                            {QStringLiteral("targetFolderName"),
                             obj.value(QStringLiteral("targetFolderName")).toString()},
                        });
                        return;
                    }
                }
                startBatchImport({localDir}, lockedMode, cleanParent, true, cleanParent);
            },
            [this, epoch, localDir, lockedMode, cleanParent](const FfiCallResult&) {
                if (m_libraryCtrl == nullptr || m_libraryCtrl->libraryEpoch() != epoch) return;
                m_checkingDups = false;
                startBatchImport({localDir}, lockedMode, cleanParent, true, cleanParent);
            },
            m_libraryCtrl->currentDbPath().toUtf8().constData(),
            JsonUtil::toCompact(checkReq).constData());
        return;
    }
    startBatchImport({localDir}, lockedMode, cleanParent, true, cleanParent);
}

void ImportController::importMiaoPack(const QString& packFileOrUrl, const QString& parentFolderId) {
    if (!ensureWritableLibrary()) return;
    const QString localPack = AppPaths::toNativeLocalPath(packFileOrUrl);
    if (localPack.isEmpty()) {
        showToast(QStringLiteral("请选择有效的 .miaopack 素材包文件"), QStringLiteral("error"));
        return;
    }
    const uint64_t epoch = m_libraryCtrl->libraryEpoch();
    const QString cleanParent = parentFolderId.trimmed();
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray packUtf8 = localPack.toUtf8();
    const QByteArray parentUtf8 = cleanParent.toUtf8();
    submitImportTask(
        QStringLiteral("正在解析并导入素材包..."), QStringLiteral("导入素材包失败："),
        [&](uint64_t reqId, MiaoFfiAsyncCallback cb, void* tok) {
            return miaopic_pack_import_async(
                m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), packUtf8.constData(),
                FfiAsync::cStrOrNull(parentUtf8), &ImportController::onProgressEventStatic,
                m_progressEventHandle.asUserData(), cb, tok);
        },
        [this, epoch, cleanParent](const QJsonObject& obj) {
            const bool cancelled = obj.value(QStringLiteral("cancelled")).toBool();
            const QString rootFolderId = obj.value(QStringLiteral("rootFolderId")).toString();
            const QString rootFolderName = obj.value(QStringLiteral("rootFolderName")).toString();
            const int foldersCreated = obj.value(QStringLiteral("foldersCreated")).toInt();
            const int assetsCreated = obj.value(QStringLiteral("assetsCreated")).toInt();
            const int dupsLinked = obj.value(QStringLiteral("duplicatesLinked")).toInt();
            const int failed = obj.value(QStringLiteral("assetsFailed")).toInt();
            m_importStatus = cancelled ? QStringLiteral("cancelled") : QStringLiteral("completed");
            if (cancelled) {
                m_lastSummary = QStringLiteral("已取消导入素材包「%1」（已入库 %2，关联已有 %3）")
                                    .arg(rootFolderName)
                                    .arg(assetsCreated)
                                    .arg(dupsLinked);
            } else {
                QString summary = QStringLiteral("已导入素材包「%1」：新增 %2 项，%3 个文件夹")
                                      .arg(rootFolderName)
                                      .arg(assetsCreated)
                                      .arg(foldersCreated);
                QStringList extras;
                if (dupsLinked > 0) extras.append(QStringLiteral("关联已有 %1").arg(dupsLinked));
                if (failed > 0) extras.append(QStringLiteral("失败 %1").arg(failed));
                if (!extras.isEmpty()) summary += QStringLiteral("（%1）").arg(extras.join(QStringLiteral("，")));
                m_lastSummary = summary;
            }
            emit progressChanged();
            emit importCompleted(cancelled, assetsCreated, failed, dupsLinked);
            emit packImportCompleted(rootFolderId, rootFolderName, foldersCreated, assetsCreated,
                                     dupsLinked);
            showToast(m_lastSummary,
                      cancelled ? QStringLiteral("info")
                                : (failed > 0 ? QStringLiteral("error") : QStringLiteral("ok")));
            if (m_libraryCtrl != nullptr && m_libraryCtrl->libraryEpoch() == epoch) {
                if (!cleanParent.isEmpty()) m_libraryCtrl->setFolderExpanded(cleanParent, true);
                if (!rootFolderId.isEmpty() && foldersCreated > 1) {
                    m_libraryCtrl->setFolderExpanded(rootFolderId, true);
                }
                m_libraryCtrl->notifyDataMutated();
            }
        });
}

void ImportController::importUrlsForBoard(const QList<QUrl>& urls, const QString& boardId,
                                          double worldX, double worldY) {
    if (boardId.isEmpty() || urls.isEmpty() || !ensureWritableLibrary()) return;
    QStringList cleanPaths;
    cleanPaths.reserve(urls.size());
    for (const QUrl& u : urls) {
        const QString raw = u.isLocalFile() ? u.toLocalFile() : u.toString();
        if (const QString local = AppPaths::toNativeLocalPath(raw); !local.isEmpty()) {
            cleanPaths.append(local);
        }
    }
    if (cleanPaths.isEmpty()) {
        showToast(QStringLiteral("未检测到有效的本地图片文件"), QStringLiteral("error"));
        return;
    }
    PendingBoardDrop drop;
    drop.active = true;
    drop.boardId = boardId;
    drop.worldX = worldX;
    drop.worldY = worldY;
    startBatchImport(cleanPaths, m_importMode, QString(), false, QString(), QString(), drop);
}

void ImportController::startBatchImport(const QStringList& cleanPaths, const QString& effectiveMode,
                                        const QString& effectiveFolder,
                                        bool preserveFolderStructure,
                                        const QString& expandFolderAfter,
                                        const QString& duplicatePolicyOverride,
                                        const PendingBoardDrop& boardDrop) {
    QJsonObject reqObj{
        {QStringLiteral("paths"), QJsonArray::fromStringList(cleanPaths)},
        {QStringLiteral("mode"), effectiveMode},
        {QStringLiteral("duplicatePolicy"),
         duplicatePolicyOverride.isEmpty() ? m_duplicatePolicy : duplicatePolicyOverride},
        {QStringLiteral("preserveFolderStructure"), preserveFolderStructure},
    };
    if (!effectiveFolder.isEmpty()) reqObj.insert(QStringLiteral("targetFolderId"), effectiveFolder);

    const uint64_t epoch = m_libraryCtrl->libraryEpoch();
    const bool isIndexedImport = (effectiveMode == QStringLiteral("indexed"));
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray reqUtf8 = JsonUtil::toCompact(reqObj);
    submitImportTask(
        preserveFolderStructure ? QStringLiteral("正在扫描文件夹层级...")
                                : QStringLiteral("正在扫描待导入文件..."),
        QStringLiteral("导入失败："),
        [&](uint64_t reqId, MiaoFfiAsyncCallback cb, void* tok) {
            return miaopic_import_paths_async(
                m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), reqUtf8.constData(),
                &ImportController::onProgressEventStatic, m_progressEventHandle.asUserData(), cb,
                tok);
        },
        [this, epoch, expandFolderAfter, isIndexedImport, boardDrop](const QJsonObject& obj) {
            const bool cancelled = obj.value(QStringLiteral("cancelled")).toBool();
            const int created = obj.value(QStringLiteral("created")).toInt();
            const int failed = obj.value(QStringLiteral("failed")).toInt();
            const int duplicates = obj.value(QStringLiteral("duplicates")).toInt();
            const int skippedInPlan = obj.value(QStringLiteral("skippedInPlan")).toInt();
            m_importStatus = cancelled ? QStringLiteral("cancelled") : QStringLiteral("completed");
            m_lastSummary =
                cancelled
                    ? QStringLiteral("已取消导入（保留已入库 %1 张，重复 %2，失败 %3）")
                          .arg(created)
                          .arg(duplicates)
                          .arg(failed)
                    : QStringLiteral("导入完成：新增 %1 张，重复 %2，失败 %3")
                          .arg(created)
                          .arg(duplicates)
                          .arg(failed);
            emit progressChanged();
            emit importCompleted(cancelled, created, failed, duplicates);
            const bool epochValid =
                m_libraryCtrl != nullptr && m_libraryCtrl->libraryEpoch() == epoch;
            const QVariantList resolvedAssets =
                obj.value(QStringLiteral("resolvedAssets")).toArray().toVariantList();
            if (boardDrop.active && !cancelled && epochValid) {
                if (!resolvedAssets.isEmpty()) {
                    emit boardImportDropReady(boardDrop.boardId, boardDrop.worldX, boardDrop.worldY,
                                              resolvedAssets);
                } else {
                    const QString errMsg =
                        (skippedInPlan > 0 || failed > 0)
                            ? QStringLiteral("拖入白板的外部文件均无效或导入失败")
                            : QStringLiteral("未能解析拖入白板的素材信息");
                    showToast(errMsg, QStringLiteral("error"));
                }
            } else {
                showToast(m_lastSummary, cancelled ? QStringLiteral("info") : QStringLiteral("ok"));
            }
            if (epochValid) {
                if (!expandFolderAfter.isEmpty()) {
                    m_libraryCtrl->setFolderExpanded(expandFolderAfter, true);
                }
                m_libraryCtrl->notifyDataMutated();
                if (isIndexedImport && created > 0) m_libraryCtrl->refreshOffline();
            }
        });
}

void ImportController::cancelImport() {
    if (!m_importing || m_taskId.isEmpty() || m_engineCtrl == nullptr ||
        !m_engineCtrl->engineHandle().isValid()) {
        return;
    }
    (void)FfiCallResult::takeRaw(
        miaopic_import_cancel(m_engineCtrl->engineHandle().raw(), m_taskId.toUtf8().constData()));
    m_currentFile = QStringLiteral("正在取消，已提交批次将保留...");
    emit progressChanged();
}

void ImportController::dismissBar() {
    if (!m_importing && m_barVisible) {
        m_barVisible = false;
        emit progressChanged();
    }
}

void ImportController::onProgressEventStatic(const char* eventType, const char* payloadJson,
                                             void* userData) noexcept {
    try {
        if (eventType == nullptr || payloadJson == nullptr || userData == nullptr) return;
        if (QString::fromUtf8(eventType) != QStringLiteral("import:progress")) return;
        const QByteArray payload(payloadJson);
        SafeEventHandle::postToGui<ImportController>(
            userData, [payload](ImportController* self) { self->handleProgressOnGui(payload); });
    } catch (...) {
        // 严禁 C++ 异常跨越 extern "C" 回调边界
    }
}

void ImportController::handleProgressOnGui(const QByteArray& payloadJsonUtf8) {
    if (!m_importing) return;
    const QJsonObject obj = JsonUtil::parseObject(payloadJsonUtf8);
    const QString evTaskId = obj.value(QStringLiteral("taskId")).toString();
    if (!evTaskId.isEmpty() && !m_taskId.isEmpty() && evTaskId != m_taskId) return;
    m_totalCount = obj.value(QStringLiteral("total")).toInt();
    m_doneCount = obj.value(QStringLiteral("done")).toInt();
    m_failedCount = obj.value(QStringLiteral("failed")).toInt();
    m_duplicateCount = obj.value(QStringLiteral("duplicates")).toInt();
    m_currentFile = obj.value(QStringLiteral("currentFile")).toString();
    m_importStatus = obj.value(QStringLiteral("status")).toString(m_importStatus);
    const int created = obj.value(QStringLiteral("created")).toInt(0);
    const bool foldersReady = obj.value(QStringLiteral("foldersReady")).toBool(false);
    emit progressChanged();

    // 三阶段节流渐进式刷新：目录就绪立刻出树 -> 首批提交立刻出占位卡 -> 后续按 1s/2s/4s 退避平滑增量刷新
    if (!m_importing || m_libraryCtrl == nullptr || !m_libraryCtrl->libraryOpen()) return;
    bool shouldRefresh = false;
    if (foldersReady && !m_foldersRefreshed) {
        m_foldersRefreshed = true;
        shouldRefresh = true;
    }
    if (created > 0 && !m_firstBatchRefreshed) {
        m_firstBatchRefreshed = true;
        shouldRefresh = true;
    } else if (!shouldRefresh && created > m_lastRefreshedCreated) {
        const qint64 nowMs = QDateTime::currentMSecsSinceEpoch();
        const qint64 intervalMs =
            (m_progressiveRefreshCount < 2) ? 1000 : ((m_progressiveRefreshCount < 4) ? 2000 : 4000);
        if (m_lastProgressiveRefreshMs == 0 || (nowMs - m_lastProgressiveRefreshMs) >= intervalMs) {
            shouldRefresh = true;
        }
    }
    if (shouldRefresh) {
        m_lastProgressiveRefreshMs = QDateTime::currentMSecsSinceEpoch();
        ++m_progressiveRefreshCount;
        m_lastRefreshedCreated = std::max(m_lastRefreshedCreated, created);
        m_libraryCtrl->refreshSnapshot();
    }
}

bool ImportController::ensureWritableLibrary() {
    if (m_engineCtrl == nullptr || !m_engineCtrl->engineHandle().isValid() ||
        m_libraryCtrl == nullptr || !m_libraryCtrl->libraryOpen()) {
        showToast(QStringLiteral("请先打开或创建一个素材库"), QStringLiteral("error"));
        return false;
    }
    if (m_libraryCtrl->readOnly()) {
        showToast(QStringLiteral("当前素材库处于只读模式，禁止导入写入"), QStringLiteral("error"));
        return false;
    }
    if (m_importing || m_checkingDups) {
        showToast(QStringLiteral("当前已有导入任务正在执行"), QStringLiteral("info"));
        return false;
    }
    return true;
}

void ImportController::showToast(const QString& msg, const QString& tone) {
    if (m_shellCtrl != nullptr) m_shellCtrl->showToast(msg, tone);
}

}  // namespace miaopic
