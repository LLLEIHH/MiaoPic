#include "controllers/AssetContextController.h"

#include <QCoreApplication>
#include <QFile>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QMetaObject>
#include <QPair>
#include <QPointer>
#include <QRegularExpression>
#include <QRunnable>
#include <QVector>

#include <algorithm>

#include "bridge/BridgeDispatcher.h"
#include "controllers/AppShellController.h"
#include "controllers/BoardController.h"
#include "controllers/EngineController.h"
#include "controllers/LibraryController.h"
#include "controllers/OrganizeController.h"
#include "miaopic_ffi.h"
#include "providers/MediaRegistry.h"

namespace miaopic {

void AssetContextController::renameSingle(const QString& assetId, const QString& newName) {
    if (m_engine == nullptr || !m_engine->ready() || assetId.isEmpty() || newName.trimmed().isEmpty()) {
        return;
    }
    const QString dbPath = currentDbPath();
    if (dbPath.isEmpty()) return;

    QJsonObject req;
    req.insert(QStringLiteral("assetIds"), QJsonArray{assetId});
    req.insert(QStringLiteral("mode"), QStringLiteral("single"));
    req.insert(QStringLiteral("newName"), newName.trimmed());

    const QByteArray dbUtf8 = dbPath.toUtf8();
    const QByteArray reqUtf8 = QJsonDocument(req).toJson(QJsonDocument::Compact);
    BridgeDispatcher& dispatcher = m_engine->dispatcher();

    const uint64_t reqId = dispatcher.registerRequest(this, [this, assetId](const FfiCallResult& res) {
        if (!res.isOk()) {
            showToast(res.message, QStringLiteral("error"));
            emit renameCompleted(0, res.message);
            return;
        }
        const QJsonObject obj = QJsonDocument::fromJson(res.payloadJsonUtf8).object();
        const int renamed = obj.value(QStringLiteral("renamed")).toInt();
        const QJsonArray errs = obj.value(QStringLiteral("errors")).toArray();
        QString errMsg;
        if (!errs.isEmpty()) errMsg = errs.first().toString();
        if (renamed > 0) {
            showToast(QStringLiteral("已重命名素材"), QStringLiteral("ok"));
            const QJsonArray items = obj.value(QStringLiteral("items")).toArray();
            if (m_library != nullptr && !m_library->patchAssetsRenamed(items)) {
                m_library->notifyDataMutated();
            }
            if (m_organize != nullptr && m_organize->activeDetailAssetId() == assetId) {
                m_organize->loadAssetDetail(assetId);
            }
        } else if (!errMsg.isEmpty()) {
            showToast(errMsg, QStringLiteral("error"));
        }
        emit renameCompleted(renamed, errMsg);
    });

    const FfiCallResult sub = FfiCallResult::takeRaw(miaopic_assets_rename_async(
        m_engine->engineHandle().raw(), reqId, dbUtf8.constData(), reqUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!sub.isOk()) dispatcher.cancelRequest(reqId);
}

void AssetContextController::renameBatch(const QStringList& assetIds, const QString& pattern,
                                         int startIndex) {
    if (m_engine == nullptr || !m_engine->ready() || assetIds.isEmpty()) return;
    const QString dbPath = currentDbPath();
    if (dbPath.isEmpty()) return;

    QJsonObject req;
    req.insert(QStringLiteral("assetIds"), QJsonArray::fromStringList(assetIds));
    req.insert(QStringLiteral("mode"), QStringLiteral("batch"));
    req.insert(QStringLiteral("pattern"), pattern.trimmed());
    req.insert(QStringLiteral("startIndex"), std::max(1, startIndex));

    const QByteArray dbUtf8 = dbPath.toUtf8();
    const QByteArray reqUtf8 = QJsonDocument(req).toJson(QJsonDocument::Compact);
    BridgeDispatcher& dispatcher = m_engine->dispatcher();

    const uint64_t reqId = dispatcher.registerRequest(this, [this](const FfiCallResult& res) {
        if (!res.isOk()) {
            showToast(res.message, QStringLiteral("error"));
            emit renameCompleted(0, res.message);
            return;
        }
        const QJsonObject obj = QJsonDocument::fromJson(res.payloadJsonUtf8).object();
        const int renamed = obj.value(QStringLiteral("renamed")).toInt();
        const QJsonArray errs = obj.value(QStringLiteral("errors")).toArray();
        const QString errMsg = errs.isEmpty() ? QString() : errs.first().toString();
        if (renamed > 0) {
            showToast(QStringLiteral("已批量重命名 %1 项素材").arg(renamed), QStringLiteral("ok"));
            const QJsonArray items = obj.value(QStringLiteral("items")).toArray();
            if (m_library != nullptr && !m_library->patchAssetsRenamed(items)) {
                m_library->notifyDataMutated();
            }
        } else if (!errMsg.isEmpty()) {
            showToast(errMsg, QStringLiteral("error"));
        }
        emit renameCompleted(renamed, errMsg);
    });

    const FfiCallResult sub = FfiCallResult::takeRaw(miaopic_assets_rename_async(
        m_engine->engineHandle().raw(), reqId, dbUtf8.constData(), reqUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!sub.isOk()) dispatcher.cancelRequest(reqId);
}

void AssetContextController::refreshThumbnails(const QStringList& assetIds) {
    if (m_engine == nullptr || !m_engine->ready() || assetIds.isEmpty()) return;
    const QString dbPath = currentDbPath();
    const QString cacheRoot = currentCacheRoot();
    if (dbPath.isEmpty() || cacheRoot.isEmpty()) return;

    setBusy(true);
    QJsonObject req;
    req.insert(QStringLiteral("assetIds"), QJsonArray::fromStringList(assetIds));
    const QByteArray dbUtf8 = dbPath.toUtf8();
    const QByteArray cacheUtf8 = cacheRoot.toUtf8();
    const QByteArray reqUtf8 = QJsonDocument(req).toJson(QJsonDocument::Compact);
    BridgeDispatcher& dispatcher = m_engine->dispatcher();

    QVector<QPair<QString, QString>> targets;
    if (m_library != nullptr && assetIds.size() <= 16) {
        targets.reserve(assetIds.size());
        for (const QString& aid : assetIds) {
            const QString absPath =
                m_library->assetById(aid).value(QStringLiteral("absPath")).toString();
            targets.append({aid, absPath});
        }
    }

    const uint64_t reqId =
        dispatcher.registerRequest(this, [this, targets](const FfiCallResult& res) {
            setBusy(false);
            if (!res.isOk()) {
                showToast(res.message, QStringLiteral("error"));
                return;
            }
            const QJsonObject obj = QJsonDocument::fromJson(res.payloadJsonUtf8).object();
            const int refreshed = obj.value(QStringLiteral("refreshed")).toInt();
            if (m_mediaRegistry != nullptr) {
                if (!targets.isEmpty()) {
                    for (const auto& pair : targets) {
                        m_mediaRegistry->invalidatePreviewForAsset(
                            QStringLiteral("asset/") + pair.first, pair.second);
                    }
                } else {
                    m_mediaRegistry->clearPreviewCache();
                }
            }
            if (m_library != nullptr) {
                m_library->bumpMediaRevisionAndRefresh();
            }
            showToast(QStringLiteral("已强制刷新 %1 项缩略图与元数据").arg(refreshed),
                      QStringLiteral("ok"));
            emit refreshCompleted(refreshed);
        });

    const FfiCallResult sub = FfiCallResult::takeRaw(miaopic_assets_refresh_thumbs_async(
        m_engine->engineHandle().raw(), reqId, dbUtf8.constData(), cacheUtf8.constData(),
        reqUtf8.constData(), &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!sub.isOk()) {
        dispatcher.cancelRequest(reqId);
        setBusy(false);
    }
}

void AssetContextController::findSimilarImages(const QString& assetId, int maxDistance) {
    if (m_engine == nullptr || !m_engine->ready() || assetId.isEmpty()) return;
    const QString dbPath = currentDbPath();
    const QString cacheRoot = currentCacheRoot();
    if (dbPath.isEmpty() || cacheRoot.isEmpty()) return;

    setBusy(true);
    QJsonObject req;
    req.insert(QStringLiteral("assetId"), assetId);
    req.insert(QStringLiteral("maxDistance"), maxDistance);
    req.insert(QStringLiteral("limit"), 80);

    const QByteArray dbUtf8 = dbPath.toUtf8();
    const QByteArray cacheUtf8 = cacheRoot.toUtf8();
    const QByteArray reqUtf8 = QJsonDocument(req).toJson(QJsonDocument::Compact);
    BridgeDispatcher& dispatcher = m_engine->dispatcher();

    const uint64_t reqId = dispatcher.registerRequest(this, [this](const FfiCallResult& res) {
        setBusy(false);
        if (!res.isOk()) {
            showToast(res.message, QStringLiteral("error"));
            emit similarSearchCompleted(0, QString());
            return;
        }
        const QJsonObject obj = QJsonDocument::fromJson(res.payloadJsonUtf8).object();
        const QString targetName = obj.value(QStringLiteral("targetName")).toString();
        const QJsonArray arr = obj.value(QStringLiteral("assetIds")).toArray();
        QStringList ids;
        ids.reserve(arr.size());
        for (const QJsonValue& v : arr) {
            if (v.isString()) ids.append(v.toString());
        }
        if (ids.isEmpty()) {
            showToast(QStringLiteral("未找到相似构图素材"), QStringLiteral("info"));
        } else {
            if (m_shell != nullptr) m_shell->setActivePage(QStringLiteral("gallery"));
            if (m_library != nullptr) {
                m_library->setSimilarFilter(ids, targetName);
            }
            showToast(QStringLiteral("pHash 相似图命中 %1 项").arg(ids.size()), QStringLiteral("ok"));
        }
        emit similarSearchCompleted(static_cast<int>(ids.size()), targetName);
    });

    const FfiCallResult sub = FfiCallResult::takeRaw(miaopic_assets_find_similar_async(
        m_engine->engineHandle().raw(), reqId, dbUtf8.constData(), cacheUtf8.constData(),
        reqUtf8.constData(), &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!sub.isOk()) {
        dispatcher.cancelRequest(reqId);
        setBusy(false);
    }
}

void AssetContextController::fetchPrimaryHexThen(const QString& assetId,
                                                 std::function<void(const QString&)> callback) {
    const QString cached = primaryColorHexForActive(assetId);
    if (!cached.isEmpty()) {
        callback(cached);
        return;
    }
    if (m_engine == nullptr || !m_engine->ready()) {
        callback({});
        return;
    }
    const QString dbPath = currentDbPath();
    if (dbPath.isEmpty()) {
        callback({});
        return;
    }
    const QByteArray dbUtf8 = dbPath.toUtf8();
    const QByteArray aidUtf8 = assetId.toUtf8();
    BridgeDispatcher& dispatcher = m_engine->dispatcher();
    const uint64_t reqId =
        dispatcher.registerRequest([cb = std::move(callback)](const FfiCallResult& res) {
            if (!res.isOk()) {
                cb({});
                return;
            }
            const QJsonObject obj = QJsonDocument::fromJson(res.payloadJsonUtf8).object();
            const QJsonArray pals = obj.value(QStringLiteral("palettes")).toArray();
            const QString hex = pals.isEmpty()
                                    ? QString()
                                    : pals.first().toObject().value(QStringLiteral("hex")).toString();
            cb(hex);
        });
    const FfiCallResult sub = FfiCallResult::takeRaw(miaopic_asset_detail_async(
        m_engine->engineHandle().raw(), reqId, dbUtf8.constData(), aidUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!sub.isOk()) {
        dispatcher.cancelRequest(reqId);
    }
}

void AssetContextController::searchSimilarColor(const QString& assetId, const QString& knownHex) {
    if (assetId.isEmpty() || m_library == nullptr) return;
    auto runSearch = [this](const QString& hex) {
        if (hex.isEmpty()) {
            showToast(QStringLiteral("该素材尚无主色调数据，可先执行“刷新缩略图”提取"),
                      QStringLiteral("info"));
            return;
        }
        if (m_shell != nullptr) m_shell->setActivePage(QStringLiteral("gallery"));
        m_library->setSearchQuery(QStringLiteral("A/C=") + hex);
        showToast(QStringLiteral("已按 CIELAB 主色 %1 检索相近色调").arg(hex), QStringLiteral("ok"));
    };
    if (!knownHex.trimmed().isEmpty()) {
        runSearch(knownHex.trimmed());
    } else {
        fetchPrimaryHexThen(assetId, runSearch);
    }
}

void AssetContextController::copyPrimaryColorHex(const QString& assetId, const QString& knownHex) {
    if (assetId.isEmpty() || m_organize == nullptr) return;
    auto runCopy = [this](const QString& hex) {
        if (hex.isEmpty()) {
            showToast(QStringLiteral("该素材尚无主色调数据"), QStringLiteral("info"));
            return;
        }
        m_organize->copyTextToClipboard(hex, QStringLiteral("主色调 Hex"));
    };
    if (!knownHex.trimmed().isEmpty()) {
        runCopy(knownHex.trimmed());
    } else {
        fetchPrimaryHexThen(assetId, runCopy);
    }
}

void AssetContextController::sendAssetsToBoard(const QString& boardId, const QStringList& assetIds) {
    if (m_engine == nullptr || !m_engine->ready() || boardId.isEmpty() || assetIds.isEmpty()) return;
    const QString dbPath = currentDbPath();
    if (dbPath.isEmpty()) return;

    const QByteArray dbUtf8 = dbPath.toUtf8();
    const QByteArray bidUtf8 = boardId.toUtf8();
    const QByteArray idsUtf8 =
        QJsonDocument(QJsonArray::fromStringList(assetIds)).toJson(QJsonDocument::Compact);
    BridgeDispatcher& dispatcher = m_engine->dispatcher();

    const uint64_t reqId = dispatcher.registerRequest(this, [this, boardId](const FfiCallResult& res) {
        if (!res.isOk()) {
            showToast(res.message, QStringLiteral("error"));
            return;
        }
        const QJsonObject obj = QJsonDocument::fromJson(res.payloadJsonUtf8).object();
        const QString name = obj.value(QStringLiteral("boardName")).toString();
        const int added = obj.value(QStringLiteral("added")).toInt();
        if (m_library != nullptr) m_library->notifyDataMutated();
        if (m_board != nullptr && m_board->boardOpen() && m_board->boardId() == boardId) {
            m_board->openBoard(boardId);
        }
        const QString msg = added > 0
                                ? QStringLiteral("已发送 %1 项到白板「%2」").arg(added).arg(name)
                                : QStringLiteral("所选素材均已在白板「%1」中").arg(name);
        showToast(msg, QStringLiteral("ok"));
        emit boardSentCompleted(boardId, name, added);
    });

    const FfiCallResult sub = FfiCallResult::takeRaw(miaopic_board_append_assets_async(
        m_engine->engineHandle().raw(), reqId, dbUtf8.constData(), bidUtf8.constData(),
        idsUtf8.constData(), &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!sub.isOk()) dispatcher.cancelRequest(reqId);
}

void AssetContextController::createBoardAndSendAssets(const QString& boardName,
                                                      const QStringList& assetIds) {
    if (m_board == nullptr || assetIds.isEmpty()) return;
    const QString clean = boardName.trimmed().isEmpty() ? QStringLiteral("灵感白板") : boardName.trimmed();
    if (m_pendingBoardSendConn) {
        QObject::disconnect(m_pendingBoardSendConn);
    }
    if (m_pendingBoardFailConn) {
        QObject::disconnect(m_pendingBoardFailConn);
    }
    m_pendingBoardSendConn = QObject::connect(
        m_board, &BoardController::boardCreated, this,
        [this, clean, assetIds](const QString& newBoardId, const QString& createdName) {
            if (createdName != clean) {
                return;
            }
            QObject::disconnect(m_pendingBoardSendConn);
            QObject::disconnect(m_pendingBoardFailConn);
            sendAssetsToBoard(newBoardId, assetIds);
        });
    m_pendingBoardFailConn = QObject::connect(
        m_board, &BoardController::boardCreateFailed, this,
        [this, clean](const QString& failedName) {
            if (failedName != clean) {
                return;
            }
            QObject::disconnect(m_pendingBoardSendConn);
            QObject::disconnect(m_pendingBoardFailConn);
        });
    m_board->createBoard(clean, QStringLiteral("dots"), false);
}

void AssetContextController::moveAssetsToSystemTrash(const QStringList& assetIds) {
    if (m_library == nullptr || m_organize == nullptr || assetIds.isEmpty()) return;
    if (m_library->readOnly()) {
        showToast(QStringLiteral("只读模式禁止删除操作"), QStringLiteral("error"));
        return;
    }

    QVector<QPair<QString, QString>> items;
    items.reserve(assetIds.size());
    for (const QString& aid : assetIds) {
        const QString absPath =
            m_library->assetById(aid).value(QStringLiteral("absPath")).toString();
        items.append({aid, absPath});
    }

    setBusy(true);
    QPointer<AssetContextController> self(this);
    QThreadPool* targetPool = m_pool != nullptr ? m_pool : QThreadPool::globalInstance();
    targetPool->start(QRunnable::create([self, items = std::move(items)]() {
        QStringList removableIds;
        removableIds.reserve(items.size());
        int trashed = 0;
        int errs = 0;
        for (const auto& pair : items) {
            const QString& aid = pair.first;
            const QString& absPath = pair.second;
            if (!absPath.isEmpty() && QFileInfo::exists(absPath)) {
                if (QFile::moveToTrash(absPath)) {
                    ++trashed;
                    removableIds.append(aid);
                } else {
                    ++errs;
                }
            } else {
                removableIds.append(aid);
            }
        }
        QObject* dispatcher = QCoreApplication::instance();
        if (dispatcher == nullptr) {
            return;
        }
        QMetaObject::invokeMethod(
            dispatcher,
            [self, removableIds = std::move(removableIds), trashed, errs]() {
                if (!self) return;
                self->setBusy(false);
                if (!removableIds.isEmpty() && self->m_organize != nullptr) {
                    self->m_organize->removeAssets(removableIds, QStringLiteral("index_only"));
                }
                self->showToast(
                    errs == 0
                        ? QStringLiteral("已将 %1 个原文件移入系统回收站并清除索引").arg(trashed)
                        : QStringLiteral("移入系统回收站 %1 项，失败 %2 项（失败项已保留索引）")
                              .arg(trashed)
                              .arg(errs),
                    errs == 0 ? QStringLiteral("ok") : QStringLiteral("error"));
            },
            Qt::QueuedConnection);
    }));
}

QStringList AssetContextController::extensionsForAssetIds(const QStringList& assetIds) const {
    QStringList out;
    if (m_library == nullptr) return out;
    for (const QString& aid : assetIds) {
        const QString ext = m_library->assetById(aid).value(QStringLiteral("ext")).toString().toLower();
        if (!ext.isEmpty() && !out.contains(ext)) out.append(ext);
    }
    return out;
}

QVariantList AssetContextController::recentBoards(int maxCount) const {
    if (m_library == nullptr) return {};
    QVariantList all = m_library->boards();
    std::sort(all.begin(), all.end(), [](const QVariant& a, const QVariant& b) {
        return a.toMap().value(QStringLiteral("updatedAt")).toLongLong() >
               b.toMap().value(QStringLiteral("updatedAt")).toLongLong();
    });
    return (maxCount > 0 && all.size() > maxCount) ? all.mid(0, maxCount) : all;
}

QString AssetContextController::primaryColorHexForActive(const QString& assetId) const {
    if (m_organize == nullptr || assetId.isEmpty() || m_organize->activeDetailAssetId() != assetId) return {};
    const QVariantList pals = m_organize->activeDetail().value(QStringLiteral("palettes")).toList();
    return pals.isEmpty() ? QString() : pals.first().toMap().value(QStringLiteral("hex")).toString();
}

QUrl AssetContextController::parentFolderUrlOfAsset(const QString& assetId) const {
    if (m_library == nullptr || assetId.isEmpty()) return {};
    const QString absPath = m_library->assetById(assetId).value(QStringLiteral("absPath")).toString();
    if (absPath.isEmpty()) return {};
    const QFileInfo fi(absPath);
    return QUrl::fromLocalFile(fi.absolutePath());
}

QUrl AssetContextController::suggestedSaveFileUrl(const QString& assetId,
                                                  const QString& targetExt) const {
    if (m_library == nullptr || assetId.isEmpty()) return {};
    const QVariantMap asset = m_library->assetById(assetId);
    const QString absPath = asset.value(QStringLiteral("absPath")).toString();
    if (absPath.isEmpty()) return {};
    const QFileInfo fi(absPath);
    QString cleanExt = targetExt.trimmed().toLower();
    if (cleanExt.startsWith(QLatin1Char('.'))) cleanExt.remove(0, 1);
    if (cleanExt.isEmpty()) cleanExt = QStringLiteral("webp");

    // 优先使用素材原始文件名（托管库磁盘文件为内容哈希，严禁将哈希作为另存为默认名）
    const QString displayFileName = asset.value(QStringLiteral("fileName")).toString().trimmed();
    QString stem;
    if (!displayFileName.isEmpty()) {
        const qsizetype dot = displayFileName.lastIndexOf(QLatin1Char('.'));
        stem = (dot > 0) ? displayFileName.left(dot) : displayFileName;
        static const QRegularExpression kIllegal(QStringLiteral(R"([\\/:*?"<>|\x00-\x1f])"));
        stem.replace(kIllegal, QStringLiteral("_"));
        while (stem.endsWith(QLatin1Char('.')) || stem.endsWith(QLatin1Char(' '))) {
            stem.chop(1);
        }
        stem = stem.trimmed();
    }
    if (stem.isEmpty()) {
        stem = fi.completeBaseName().isEmpty() ? QStringLiteral("image") : fi.completeBaseName();
    }
    return QUrl::fromLocalFile(fi.absolutePath() + QLatin1Char('/') + stem + QLatin1Char('.') + cleanExt);
}

void AssetContextController::convertAssetsFormat(const QStringList& assetIds,
                                                 const QVariantMap& options) {
    if (m_engine == nullptr || !m_engine->ready() || assetIds.isEmpty()) {
        return;
    }
    const QString dbPath = currentDbPath();
    const QString cacheRoot = currentCacheRoot();
    if (dbPath.isEmpty() || cacheRoot.isEmpty()) {
        showToast(QStringLiteral("当前未打开有效素材库"), QStringLiteral("error"));
        return;
    }

    QVariantMap cleanOpts = options;
    const QString rawOut = cleanOpts.value(QStringLiteral("outputPath")).toString();
    if (!rawOut.trimmed().isEmpty()) {
        cleanOpts.insert(QStringLiteral("outputPath"), normalizePathOrUrl(rawOut));
    }

    QJsonObject req = QJsonObject::fromVariantMap(cleanOpts);
    req.insert(QStringLiteral("assetIds"), QJsonArray::fromStringList(assetIds));

    // 记录待覆盖资产旧路径，便于覆盖成功后即时清理预览缓存
    QVector<QPair<QString, QString>> oldTargets;
    if (m_library != nullptr && assetIds.size() <= 32) {
        oldTargets.reserve(assetIds.size());
        for (const QString& aid : assetIds) {
            const QString absPath =
                m_library->assetById(aid).value(QStringLiteral("absPath")).toString();
            oldTargets.append({aid, absPath});
        }
    }

    setBusy(true);
    const QByteArray dbUtf8 = dbPath.toUtf8();
    const QByteArray cacheUtf8 = cacheRoot.toUtf8();
    const QByteArray reqUtf8 = QJsonDocument(req).toJson(QJsonDocument::Compact);
    BridgeDispatcher& dispatcher = m_engine->dispatcher();

    const uint64_t reqId = dispatcher.registerRequest(
        this, [this, oldTargets](const FfiCallResult& res) {
            setBusy(false);
            if (!res.isOk()) {
                showToast(res.message, QStringLiteral("error"));
                emit formatConvertCompleted(0, 1, res.message);
                return;
            }
            const QJsonObject obj = QJsonDocument::fromJson(res.payloadJsonUtf8).object();
            const int converted = obj.value(QStringLiteral("converted")).toInt();
            const int failed = obj.value(QStringLiteral("failed")).toInt();
            const bool overwritten = obj.value(QStringLiteral("overwritten")).toBool();
            const QString summary = obj.value(QStringLiteral("summary")).toString();

            if (overwritten) {
                if (m_mediaRegistry != nullptr) {
                    if (!oldTargets.isEmpty()) {
                        for (const auto& pair : oldTargets) {
                            m_mediaRegistry->invalidatePreviewForAsset(
                                QStringLiteral("asset/") + pair.first, pair.second);
                        }
                    } else {
                        m_mediaRegistry->clearPreviewCache();
                    }
                }
                if (m_library != nullptr) {
                    m_library->bumpMediaRevisionAndRefresh();
                }
                if (m_organize != nullptr && !m_organize->activeDetailAssetId().isEmpty()) {
                    m_organize->loadAssetDetail(m_organize->activeDetailAssetId());
                }
            }

            if (converted > 0 && failed == 0) {
                showDockNotice(summary);
                showToast(summary, QStringLiteral("ok"));
            } else if (converted > 0) {
                showToast(summary, QStringLiteral("warning"));
            } else {
                showToast(summary.isEmpty() ? QStringLiteral("格式转换失败") : summary,
                          QStringLiteral("error"));
            }
            emit formatConvertCompleted(converted, failed, summary);
        });

    const FfiCallResult sub = FfiCallResult::takeRaw(miaopic_assets_convert_format_async(
        m_engine->engineHandle().raw(), reqId, dbUtf8.constData(), cacheUtf8.constData(),
        reqUtf8.constData(), &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!sub.isOk()) {
        dispatcher.cancelRequest(reqId);
        setBusy(false);
        showToast(sub.message, QStringLiteral("error"));
        emit formatConvertCompleted(0, assetIds.size(), sub.message);
    }
}

}  // namespace miaopic
