#include "controllers/BoardController.h"

#include <QCoreApplication>
#include <QDir>
#include <QElapsedTimer>
#include <QEventLoop>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QThread>
#include <QUrl>

#include <algorithm>

#include "controllers/EngineController.h"
#include "controllers/LibraryController.h"
#include "miaopic_ffi.h"

namespace miaopic {

namespace {
constexpr size_t kMaxUndoDepth = 64;
}  // namespace

void BoardController::flushDirtyPatch() {
    m_dirtyFlushTimer.stop();
    if (!m_boardOpen || m_boardId.isEmpty()) return;
    if (!m_viewportDirty && !m_bgDirty && m_dirtyUpserts.isEmpty() && m_dirtyDeletes.isEmpty()) {
        return;
    }
    if (m_patchInFlight && m_patchBoardId == m_boardId) {
        m_patchPending = true;
        return;
    }
    if (!ensureWritable(QStringLiteral("commitPatch"))) return;

    QJsonObject patch;
    if (m_viewportDirty) {
        patch.insert(QStringLiteral("viewport"),
                     QJsonObject{{QStringLiteral("x"), m_vpX},
                                 {QStringLiteral("y"), m_vpY},
                                 {QStringLiteral("zoom"), m_vpZoom}});
    }
    if (m_bgDirty) {
        patch.insert(QStringLiteral("bgStyle"), m_bgStyle);
    }

    QJsonArray upserts;
    for (const QString& id : m_dirtyUpserts) {
        const int idx = findNodeIndex(id);
        if (idx < 0) continue;
        const BoardNodeItemData& n = m_nodes[static_cast<size_t>(idx)];
        upserts.append(QJsonObject{
            {QStringLiteral("id"), n.id},
            {QStringLiteral("parentId"), n.parentId.isEmpty() ? QJsonValue(QJsonValue::Null) : QJsonValue(n.parentId)},
            {QStringLiteral("nodeType"), n.nodeType},
            {QStringLiteral("assetId"), n.assetId.isEmpty() ? QJsonValue(QJsonValue::Null) : QJsonValue(n.assetId)},
            {QStringLiteral("x"), n.x},
            {QStringLiteral("y"), n.y},
            {QStringLiteral("width"), n.width},
            {QStringLiteral("height"), n.height},
            {QStringLiteral("rotation"), n.rotation},
            {QStringLiteral("zIndex"), n.zIndex},
            {QStringLiteral("propsJson"), n.propsJson},
        });
    }
    patch.insert(QStringLiteral("upserts"), upserts);

    QJsonArray delArr;
    for (const QString& id : m_dirtyDeletes) {
        delArr.append(id);
    }
    patch.insert(QStringLiteral("deleteIds"), delArr);

    const bool hadViewportDirty = m_viewportDirty;
    const bool hadBgDirty = m_bgDirty;
    const bool nodeCountMayChange = m_nodeCountDirty;
    const QSet<QString> sentUpserts = m_dirtyUpserts;
    const QSet<QString> sentDeletes = m_dirtyDeletes;

    m_viewportDirty = false;
    m_bgDirty = false;
    m_nodeCountDirty = false;
    m_dirtyUpserts.clear();
    m_dirtyDeletes.clear();

    const QString bid = m_boardId;
    const uint64_t pseq = ++m_patchSeq;
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray bidUtf8 = bid.toUtf8();
    const QByteArray patchUtf8 = QJsonDocument(patch).toJson(QJsonDocument::Compact);
    auto& dispatcher = m_engineCtrl->dispatcher();

    const uint64_t reqId = dispatcher.registerRequest(
        this, [this, bid, pseq, nodeCountMayChange](const FfiCallResult& res) {
            if (pseq == m_patchSeq) {
                m_patchInFlight = false;
                m_inFlightViewportDirty = false;
                m_inFlightBgDirty = false;
                m_inFlightNodeCountDirty = false;
                m_inFlightUpserts.clear();
                m_inFlightDeletes.clear();
            }
            if (!res.isOk()) {
                showToast(QStringLiteral("保存白板变更失败：") + res.message, QStringLiteral("error"));
                emit patchCommitted(bid, false);
            } else {
                if (nodeCountMayChange && m_libraryCtrl != nullptr) {
                    m_libraryCtrl->notifyDataMutated();
                }
                emit patchCommitted(bid, true);
            }
            if (!m_suppressAutoReflush && m_boardOpen && m_boardId == bid &&
                (m_patchPending || m_viewportDirty || m_bgDirty || !m_dirtyUpserts.isEmpty() ||
                 !m_dirtyDeletes.isEmpty())) {
                m_patchPending = false;
                flushDirtyPatch();
            }
        });

    m_patchInFlight = true;
    m_patchBoardId = bid;
    m_inFlightViewportDirty = hadViewportDirty;
    m_inFlightBgDirty = hadBgDirty;
    m_inFlightNodeCountDirty = nodeCountMayChange;
    m_inFlightUpserts = sentUpserts;
    m_inFlightDeletes = sentDeletes;
    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_board_commit_patch_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), bidUtf8.constData(),
        patchUtf8.constData(), &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) {
        if (pseq == m_patchSeq) {
            m_patchInFlight = false;
            m_inFlightViewportDirty = false;
            m_inFlightBgDirty = false;
            m_inFlightNodeCountDirty = false;
            m_inFlightUpserts.clear();
            m_inFlightDeletes.clear();
        }
        if (m_boardOpen && m_boardId == bid) {
            m_viewportDirty = m_viewportDirty || hadViewportDirty;
            m_bgDirty = m_bgDirty || hadBgDirty;
            m_nodeCountDirty = m_nodeCountDirty || nodeCountMayChange;
            m_dirtyUpserts.unite(sentUpserts);
            m_dirtyDeletes.unite(sentDeletes);
        }
        dispatcher.cancelRequest(reqId);
    }
}

void BoardController::flushDirtyPatchSync() {
    m_dirtyFlushTimer.stop();
    if (!m_boardOpen || m_boardId.isEmpty()) return;

    // 若当前存在在途异步落库，先排空它（最多等 3 秒）防止早先异步提交未落盘就关闭/导出，
    // 或晚到异步提交反覆盖同步提交后的新坐标；若超时则将在途脏集合并入本次同步提交兜底。
    if (m_patchInFlight && m_patchBoardId == m_boardId) {
        const bool prevSuppress = m_suppressAutoReflush;
        m_suppressAutoReflush = true;
        QElapsedTimer waitTimer;
        waitTimer.start();
        while (m_patchInFlight && m_patchBoardId == m_boardId && waitTimer.elapsed() < 3000) {
            QCoreApplication::processEvents(QEventLoop::ExcludeUserInputEvents, 20);
            if (m_patchInFlight && m_patchBoardId == m_boardId) {
                QThread::msleep(1);
            }
        }
        m_suppressAutoReflush = prevSuppress;
        if (m_patchInFlight && m_patchBoardId == m_boardId) {
            m_viewportDirty = m_viewportDirty || m_inFlightViewportDirty;
            m_bgDirty = m_bgDirty || m_inFlightBgDirty;
            m_nodeCountDirty = m_nodeCountDirty || m_inFlightNodeCountDirty;
            m_dirtyUpserts.unite(m_inFlightUpserts);
            m_dirtyDeletes.unite(m_inFlightDeletes);
            ++m_patchSeq;
            m_patchInFlight = false;
            m_inFlightViewportDirty = false;
            m_inFlightBgDirty = false;
            m_inFlightNodeCountDirty = false;
            m_inFlightUpserts.clear();
            m_inFlightDeletes.clear();
        }
    }

    if (!m_viewportDirty && !m_bgDirty && m_dirtyUpserts.isEmpty() && m_dirtyDeletes.isEmpty()) {
        return;
    }
    if (m_libraryCtrl == nullptr || !m_libraryCtrl->libraryOpen() || m_libraryCtrl->readOnly()) {
        return;
    }

    QJsonObject patch;
    if (m_viewportDirty) {
        patch.insert(QStringLiteral("viewport"),
                     QJsonObject{{QStringLiteral("x"), m_vpX},
                                 {QStringLiteral("y"), m_vpY},
                                 {QStringLiteral("zoom"), m_vpZoom}});
    }
    if (m_bgDirty) {
        patch.insert(QStringLiteral("bgStyle"), m_bgStyle);
    }

    QJsonArray upserts;
    for (const QString& id : m_dirtyUpserts) {
        const int idx = findNodeIndex(id);
        if (idx < 0) continue;
        const BoardNodeItemData& n = m_nodes[static_cast<size_t>(idx)];
        upserts.append(QJsonObject{
            {QStringLiteral("id"), n.id},
            {QStringLiteral("parentId"), n.parentId.isEmpty() ? QJsonValue(QJsonValue::Null) : QJsonValue(n.parentId)},
            {QStringLiteral("nodeType"), n.nodeType},
            {QStringLiteral("assetId"), n.assetId.isEmpty() ? QJsonValue(QJsonValue::Null) : QJsonValue(n.assetId)},
            {QStringLiteral("x"), n.x},
            {QStringLiteral("y"), n.y},
            {QStringLiteral("width"), n.width},
            {QStringLiteral("height"), n.height},
            {QStringLiteral("rotation"), n.rotation},
            {QStringLiteral("zIndex"), n.zIndex},
            {QStringLiteral("propsJson"), n.propsJson},
        });
    }
    patch.insert(QStringLiteral("upserts"), upserts);

    QJsonArray delArr;
    for (const QString& id : m_dirtyDeletes) {
        delArr.append(id);
    }
    patch.insert(QStringLiteral("deleteIds"), delArr);

    const bool nodeCountMayChange = m_nodeCountDirty;
    const QString bid = m_boardId;
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray bidUtf8 = bid.toUtf8();
    const QByteArray patchUtf8 = QJsonDocument(patch).toJson(QJsonDocument::Compact);

    const FfiCallResult res = FfiCallResult::takeRaw(miaopic_board_commit_patch_sync(
        dbUtf8.constData(), bidUtf8.constData(), patchUtf8.constData()));
    if (res.isOk()) {
        m_viewportDirty = false;
        m_bgDirty = false;
        m_nodeCountDirty = false;
        m_dirtyUpserts.clear();
        m_dirtyDeletes.clear();
        m_patchPending = false;
        if (nodeCountMayChange && m_libraryCtrl != nullptr) {
            m_libraryCtrl->notifyDataMutated();
        }
    }
}

QJsonObject BoardController::buildGeoNodesPayload(const QString& op, const QString& mode) const {
    QJsonArray arr;
    for (const BoardNodeItemData& n : m_nodes) {
        QJsonObject o{
            {QStringLiteral("id"), n.id},
            {QStringLiteral("parentId"), n.parentId.isEmpty() ? QJsonValue(QJsonValue::Null) : QJsonValue(n.parentId)},
            {QStringLiteral("x"), n.x},
            {QStringLiteral("y"), n.y},
            {QStringLiteral("width"), n.width},
            {QStringLiteral("height"), n.height},
            {QStringLiteral("zIndex"), n.zIndex},
        };
        if (n.naturalWidth > 0.0 && n.naturalHeight > 0.0) {
            o.insert(QStringLiteral("naturalWidth"), n.naturalWidth);
            o.insert(QStringLiteral("naturalHeight"), n.naturalHeight);
        }
        arr.append(o);
    }
    return QJsonObject{
        {QStringLiteral("op"), op},
        {QStringLiteral("mode"), mode},
        {QStringLiteral("selectedIds"), QJsonArray::fromStringList(m_selectedIds)},
        {QStringLiteral("nodes"), arr},
    };
}

void BoardController::alignSelected(const QString& mode) {
    if (!m_boardOpen || m_selectedIds.size() < 2 || !ensureWritable(QStringLiteral("align"))) return;
    const QByteArray reqUtf8 =
        QJsonDocument(buildGeoNodesPayload(QStringLiteral("align"), mode)).toJson(QJsonDocument::Compact);
    const FfiCallResult res = FfiCallResult::takeRaw(miaopic_board_geometry_op(reqUtf8.constData()));
    if (!res.isOk()) {
        showToast(QStringLiteral("对齐失败：") + res.message, QStringLiteral("error"));
        return;
    }
    const QJsonArray updates =
        QJsonDocument::fromJson(res.payloadJsonUtf8).object().value(QStringLiteral("updates")).toArray();
    if (updates.isEmpty()) return;

    BoardUndoEntry u;
    for (const QJsonValue& v : updates) {
        const QJsonObject o = v.toObject();
        const int idx = findNodeIndex(o.value(QStringLiteral("id")).toString());
        if (idx < 0) continue;
        BoardNodeItemData& n = m_nodes[static_cast<size_t>(idx)];
        u.beforeNodes.insert(n.id, n);
        n.x = o.value(QStringLiteral("x")).toDouble(n.x);
        n.y = o.value(QStringLiteral("y")).toDouble(n.y);
        u.afterNodes.insert(n.id, n);
        markDirtyUpsert(n.id);
    }
    pushUndo(std::move(u));
    rebuildNodesVariant();
    flushDirtyPatch();
}

void BoardController::normalizeSelected(const QString& mode, double targetValue) {
    if (!m_boardOpen || m_selectedIds.isEmpty() || !ensureWritable(QStringLiteral("normalize"))) return;
    QJsonObject req = buildGeoNodesPayload(QStringLiteral("normalize"), mode);
    if (targetValue > 0.0) {
        req.insert(QStringLiteral("targetValue"), targetValue);
    }
    const QByteArray reqUtf8 = QJsonDocument(req).toJson(QJsonDocument::Compact);
    const FfiCallResult res = FfiCallResult::takeRaw(miaopic_board_geometry_op(reqUtf8.constData()));
    if (!res.isOk()) {
        showToast(QStringLiteral("规格化失败：") + res.message, QStringLiteral("error"));
        return;
    }
    const QJsonArray updates =
        QJsonDocument::fromJson(res.payloadJsonUtf8).object().value(QStringLiteral("updates")).toArray();
    if (updates.isEmpty()) return;

    BoardUndoEntry u;
    for (const QJsonValue& v : updates) {
        const QJsonObject o = v.toObject();
        const int idx = findNodeIndex(o.value(QStringLiteral("id")).toString());
        if (idx < 0) continue;
        BoardNodeItemData& n = m_nodes[static_cast<size_t>(idx)];
        u.beforeNodes.insert(n.id, n);
        n.width = std::max(24.0, o.value(QStringLiteral("width")).toDouble(n.width));
        n.height = std::max(24.0, o.value(QStringLiteral("height")).toDouble(n.height));
        u.afterNodes.insert(n.id, n);
        markDirtyUpsert(n.id);
    }
    pushUndo(std::move(u));
    rebuildNodesVariant();
    flushDirtyPatch();
}

void BoardController::reparentNode(const QString& nodeId, const QString& newParentId) {
    if (!m_boardOpen || nodeId.isEmpty() || !ensureWritable(QStringLiteral("reparent"))) return;
    QJsonObject req = buildGeoNodesPayload(QStringLiteral("reparent"), QString());
    req.insert(QStringLiteral("targetId"), nodeId);
    req.insert(QStringLiteral("newParentId"),
               newParentId.isEmpty() ? QJsonValue(QJsonValue::Null) : QJsonValue(newParentId));
    const QByteArray reqUtf8 = QJsonDocument(req).toJson(QJsonDocument::Compact);
    const FfiCallResult res = FfiCallResult::takeRaw(miaopic_board_geometry_op(reqUtf8.constData()));
    if (!res.isOk()) return;

    const QJsonObject o = QJsonDocument::fromJson(res.payloadJsonUtf8).object();
    const int idx = findNodeIndex(nodeId);
    if (idx < 0) return;
    BoardNodeItemData& n = m_nodes[static_cast<size_t>(idx)];
    n.parentId = o.value(QStringLiteral("parentId")).toString();
    n.x = o.value(QStringLiteral("x")).toDouble(n.x);
    n.y = o.value(QStringLiteral("y")).toDouble(n.y);
    markDirtyUpsert(n.id);
    rebuildNodesVariant();
}

void BoardController::bringSelectedToFront() {
    if (!m_boardOpen || m_selectedIds.isEmpty() || !ensureWritable(QStringLiteral("zorder"))) return;
    QJsonObject req = buildGeoNodesPayload(QStringLiteral("zorder"), QStringLiteral("front"));
    req.insert(QStringLiteral("targetId"), m_selectedIds.last());
    const QByteArray reqUtf8 = QJsonDocument(req).toJson(QJsonDocument::Compact);
    const FfiCallResult res = FfiCallResult::takeRaw(miaopic_board_geometry_op(reqUtf8.constData()));
    if (!res.isOk()) return;

    BoardUndoEntry u;
    for (const QJsonValue& v :
         QJsonDocument::fromJson(res.payloadJsonUtf8).object().value(QStringLiteral("updates")).toArray()) {
        const QJsonObject o = v.toObject();
        const int idx = findNodeIndex(o.value(QStringLiteral("id")).toString());
        if (idx < 0) continue;
        BoardNodeItemData& n = m_nodes[static_cast<size_t>(idx)];
        u.beforeNodes.insert(n.id, n);
        n.zIndex = o.value(QStringLiteral("zIndex")).toString(n.zIndex);
        u.afterNodes.insert(n.id, n);
        markDirtyUpsert(n.id);
    }
    pushUndo(std::move(u));
    rebuildNodesVariant();
    flushDirtyPatch();
}

void BoardController::sendSelectedToBack() {
    if (!m_boardOpen || m_selectedIds.isEmpty() || !ensureWritable(QStringLiteral("zorder"))) return;
    QJsonObject req = buildGeoNodesPayload(QStringLiteral("zorder"), QStringLiteral("back"));
    req.insert(QStringLiteral("targetId"), m_selectedIds.first());
    const QByteArray reqUtf8 = QJsonDocument(req).toJson(QJsonDocument::Compact);
    const FfiCallResult res = FfiCallResult::takeRaw(miaopic_board_geometry_op(reqUtf8.constData()));
    if (!res.isOk()) return;

    BoardUndoEntry u;
    for (const QJsonValue& v :
         QJsonDocument::fromJson(res.payloadJsonUtf8).object().value(QStringLiteral("updates")).toArray()) {
        const QJsonObject o = v.toObject();
        const int idx = findNodeIndex(o.value(QStringLiteral("id")).toString());
        if (idx < 0) continue;
        BoardNodeItemData& n = m_nodes[static_cast<size_t>(idx)];
        u.beforeNodes.insert(n.id, n);
        n.zIndex = o.value(QStringLiteral("zIndex")).toString(n.zIndex);
        u.afterNodes.insert(n.id, n);
        markDirtyUpsert(n.id);
    }
    pushUndo(std::move(u));
    rebuildNodesVariant();
    flushDirtyPatch();
}

void BoardController::pushUndo(BoardUndoEntry entry) {
    m_undoStack.push_back(std::move(entry));
    if (m_undoStack.size() > kMaxUndoDepth) {
        m_undoStack.erase(m_undoStack.begin());
    }
    m_redoStack.clear();
    emit historyChanged();
}

void BoardController::applyUndoEntry(const BoardUndoEntry& entry, bool isUndo) {
    const QStringList& toDelete = isUndo ? entry.addedIds : entry.deletedIds;
    const QHash<QString, BoardNodeItemData>& toRestore = isUndo ? entry.beforeNodes : entry.afterNodes;

    QSet<QString> delSet(toDelete.begin(), toDelete.end());
    const size_t prevCount = m_nodes.size();
    m_nodes.erase(std::remove_if(m_nodes.begin(), m_nodes.end(),
                                 [&](const BoardNodeItemData& n) { return delSet.contains(n.id); }),
                  m_nodes.end());
    if (m_nodes.size() != prevCount) {
        m_nodeCountDirty = true;
    }
    rebuildNodeIndex();
    for (const QString& id : toDelete) {
        m_dirtyUpserts.remove(id);
        m_dirtyDeletes.insert(id);
    }
    for (auto it = toRestore.cbegin(); it != toRestore.cend(); ++it) {
        const int idx = findNodeIndex(it.key());
        if (idx >= 0) {
            m_nodes[static_cast<size_t>(idx)] = it.value();
        } else {
            m_nodeIndexById.insert(it.key(), static_cast<int>(m_nodes.size()));
            m_nodes.push_back(it.value());
            m_nodeCountDirty = true;
        }
        markDirtyUpsert(it.key());
    }
    if (!delSet.isEmpty() && !m_selectedIds.isEmpty()) {
        const qsizetype oldSelCount = m_selectedIds.size();
        m_selectedIds.erase(
            std::remove_if(m_selectedIds.begin(), m_selectedIds.end(),
                           [&](const QString& id) { return delSet.contains(id); }),
            m_selectedIds.end());
        if (m_selectedIds.size() != oldSelCount) {
            emit selectionChanged();
        }
    }
    rebuildNodesVariant();
    flushDirtyPatch();
}

void BoardController::undo() {
    if (m_undoStack.empty() || !ensureWritable(QStringLiteral("undo"))) return;
    BoardUndoEntry entry = std::move(m_undoStack.back());
    m_undoStack.pop_back();
    applyUndoEntry(entry, true);
    m_redoStack.push_back(std::move(entry));
    emit historyChanged();
}

void BoardController::redo() {
    if (m_redoStack.empty() || !ensureWritable(QStringLiteral("redo"))) return;
    BoardUndoEntry entry = std::move(m_redoStack.back());
    m_redoStack.pop_back();
    applyUndoEntry(entry, false);
    m_undoStack.push_back(std::move(entry));
    emit historyChanged();
}

void BoardController::exportMboard(const QString& outputPathOrUrl, bool includeOriginals) {
    if (!m_boardOpen || m_engineCtrl == nullptr || !m_engineCtrl->engineHandle().isValid() ||
        m_libraryCtrl == nullptr) {
        return;
    }
    flushDirtyPatchSync();
    QUrl url(outputPathOrUrl);
    QString localPath = url.isLocalFile() ? url.toLocalFile() : outputPathOrUrl.trimmed();
    if (localPath.isEmpty()) return;
    if (!localPath.endsWith(QStringLiteral(".mboard"), Qt::CaseInsensitive)) {
        localPath += QStringLiteral(".mboard");
    }

    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray bidUtf8 = m_boardId.toUtf8();
    const QByteArray outUtf8 = QDir::cleanPath(localPath).toUtf8();
    auto& dispatcher = m_engineCtrl->dispatcher();

    const uint64_t reqId = dispatcher.registerRequest(this, [this, localPath](const FfiCallResult& res) {
        if (!res.isOk()) {
            showToast(QStringLiteral("导出 .mboard 失败：") + res.message, QStringLiteral("error"));
            emit exportCompleted(false, localPath, res.message);
            return;
        }
        const QJsonObject o = QJsonDocument::fromJson(res.payloadJsonUtf8).object();
        const QString msg = QStringLiteral("已导出 .mboard（%1 节点，打包 %2 张原图）")
                                .arg(o.value(QStringLiteral("nodeCount")).toInt())
                                .arg(o.value(QStringLiteral("bundledAssets")).toInt());
        showToast(msg, QStringLiteral("ok"));
        emit exportCompleted(true, o.value(QStringLiteral("outputPath")).toString(localPath), msg);
    });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_board_export_mboard_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), bidUtf8.constData(),
        outUtf8.constData(), includeOriginals, &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) {
        dispatcher.cancelRequest(reqId);
    }
}

void BoardController::checkAssetBoardReferences(const QStringList& assetIds) {
    m_reverseRefBoards.clear();
    emit reverseRefChanged();
    if (assetIds.isEmpty() || m_engineCtrl == nullptr || !m_engineCtrl->engineHandle().isValid() ||
        m_libraryCtrl == nullptr || !m_libraryCtrl->libraryOpen()) {
        return;
    }

    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray idsUtf8 =
        QJsonDocument(QJsonArray::fromStringList(assetIds)).toJson(QJsonDocument::Compact);
    auto& dispatcher = m_engineCtrl->dispatcher();

    const uint64_t reqId = dispatcher.registerRequest(this, [this](const FfiCallResult& res) {
        if (!res.isOk()) return;
        const QJsonArray arr =
            QJsonDocument::fromJson(res.payloadJsonUtf8).object().value(QStringLiteral("boards")).toArray();
        QVariantList out;
        out.reserve(arr.size());
        for (const QJsonValue& v : arr) {
            if (v.isObject()) out.append(v.toObject().toVariantMap());
        }
        m_reverseRefBoards = std::move(out);
        emit reverseRefChanged();
    });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_board_referenced_for_assets_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), idsUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) {
        dispatcher.cancelRequest(reqId);
    }
}

void BoardController::clearReverseRefBoards() {
    if (m_reverseRefBoards.isEmpty()) return;
    m_reverseRefBoards.clear();
    emit reverseRefChanged();
}

}  // namespace miaopic
