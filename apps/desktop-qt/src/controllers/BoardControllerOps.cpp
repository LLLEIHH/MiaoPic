#include "controllers/BoardController.h"

#include <QDir>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QUrl>

#include <algorithm>

#include "controllers/EngineController.h"
#include "controllers/LibraryController.h"
#include "miaopic_ffi.h"

namespace miaopic {

QString BoardController::nextLocalTopZ() const {
    QString maxZ;
    for (const BoardNodeItemData& n : m_nodes) {
        if (n.zIndex > maxZ) {
            maxZ = n.zIndex;
        }
    }
    const QJsonObject req{
        {QStringLiteral("op"), QStringLiteral("next_top_z")},
        {QStringLiteral("mode"), maxZ},
    };
    const QByteArray reqUtf8 = QJsonDocument(req).toJson(QJsonDocument::Compact);
    const FfiCallResult res =
        FfiCallResult::takeRaw(miaopic_board_geometry_op(reqUtf8.constData()));
    if (res.isOk()) {
        const QString z = QJsonDocument::fromJson(res.payloadJsonUtf8)
                              .object()
                              .value(QStringLiteral("zIndex"))
                              .toString();
        if (!z.isEmpty()) {
            return z;
        }
    }
    return maxZ.isEmpty() ? QStringLiteral("a0") : (maxZ + QStringLiteral("V"));
}

QString BoardController::addFrameNode(const QString& title, double worldX, double worldY,
                                      double width, double height) {
    if (!m_boardOpen || !ensureWritable(QStringLiteral("addFrame"))) return {};
    BoardNodeItemData n;
    n.id = makeNodeId();
    n.nodeType = QStringLiteral("frame");
    n.x = worldX;
    n.y = worldY;
    n.width = std::max(120.0, width);
    n.height = std::max(100.0, height);
    n.zIndex = nextLocalTopZ();
    n.propsJson = QString::fromUtf8(
        QJsonDocument(QJsonObject{{QStringLiteral("title"), title.trimmed().isEmpty() ? QStringLiteral("小画板") : title.trimmed()}})
            .toJson(QJsonDocument::Compact));
    n.syncPropsCache();

    BoardUndoEntry u;
    u.addedIds.append(n.id);
    u.afterNodes.insert(n.id, n);
    m_nodeIndexById.insert(n.id, static_cast<int>(m_nodes.size()));
    m_nodes.push_back(n);
    m_nodeCountDirty = true;
    markDirtyUpsert(n.id);
    pushUndo(std::move(u));
    m_selectedIds = {n.id};
    rebuildNodesVariant();
    emit selectionChanged();
    flushDirtyPatch();
    return n.id;
}

void BoardController::addImageNodes(const QStringList& assetIds, double worldX, double worldY) {
    if (!m_boardOpen || assetIds.isEmpty() || !ensureWritable(QStringLiteral("addImages"))) return;
    BoardUndoEntry u;
    QStringList created;
    int col = 0;
    for (const QString& aid : assetIds) {
        const QVariantMap meta = m_libraryCtrl != nullptr ? m_libraryCtrl->assetById(aid) : QVariantMap{};
        const double nw = meta.value(QStringLiteral("naturalWidth")).toDouble();
        const double nh = meta.value(QStringLiteral("naturalHeight")).toDouble();
        const double aspect = (nw > 0.0 && nh > 0.0) ? (nw / nh) : 1.0;

        BoardNodeItemData n;
        n.id = makeNodeId();
        n.nodeType = QStringLiteral("image");
        n.assetId = aid;
        n.x = worldX + (col % 4) * 260.0;
        n.y = worldY + (col / 4) * 240.0;
        double initW = 240.0;
        double initH = initW / aspect;
        if (initH > 520.0) {
            initH = 520.0;
            initW = std::max(40.0, initH * aspect);
        } else if (initH < 64.0) {
            initH = 64.0;
            initW = std::min(640.0, initH * aspect);
        }
        n.width = initW;
        n.height = initH;
        n.zIndex = nextLocalTopZ();
        n.assetFileName = meta.value(QStringLiteral("fileName")).toString();
        n.assetExt = meta.value(QStringLiteral("ext")).toString();
        n.assetAbsPath = meta.value(QStringLiteral("absPath")).toString();
        n.assetFileHash = meta.value(QStringLiteral("fileHash")).toString();
        n.naturalWidth = nw;
        n.naturalHeight = nh;
        n.assetOffline = meta.value(QStringLiteral("isOffline")).toBool();

        m_nodeIndexById.insert(n.id, static_cast<int>(m_nodes.size()));
        m_nodes.push_back(n);
        m_nodeCountDirty = true;
        markDirtyUpsert(n.id);
        u.addedIds.append(n.id);
        u.afterNodes.insert(n.id, n);
        created.append(n.id);
        ++col;
    }
    pushUndo(std::move(u));
    m_selectedIds = created;
    registerNodeAssets();
    rebuildNodesVariant();
    emit selectionChanged();
    flushDirtyPatch();
}

QString BoardController::addTextNode(const QString& text, double worldX, double worldY,
                                     double width, double height) {
    if (!m_boardOpen || !ensureWritable(QStringLiteral("addText"))) return {};
    BoardNodeItemData n;
    n.id = makeNodeId();
    n.nodeType = QStringLiteral("text");
    n.x = worldX;
    n.y = worldY;
    n.width = std::max(120.0, width);
    n.height = std::max(60.0, height);
    n.zIndex = nextLocalTopZ();
    n.propsJson = QString::fromUtf8(
        QJsonDocument(QJsonObject{{QStringLiteral("text"), text.isEmpty() ? QStringLiteral("双击编辑文字注释...") : text}})
            .toJson(QJsonDocument::Compact));
    n.syncPropsCache();

    BoardUndoEntry u;
    u.addedIds.append(n.id);
    u.afterNodes.insert(n.id, n);
    m_nodeIndexById.insert(n.id, static_cast<int>(m_nodes.size()));
    m_nodes.push_back(n);
    m_nodeCountDirty = true;
    markDirtyUpsert(n.id);
    pushUndo(std::move(u));
    m_selectedIds = {n.id};
    rebuildNodesVariant();
    emit selectionChanged();
    flushDirtyPatch();
    return n.id;
}

void BoardController::updateNodeText(const QString& nodeId, const QString& textOrTitle) {
    if (!m_boardOpen || !ensureWritable(QStringLiteral("updateText"))) return;
    const int idx = findNodeIndex(nodeId);
    if (idx < 0) return;

    BoardUndoEntry u;
    BoardNodeItemData& n = m_nodes[static_cast<size_t>(idx)];
    u.beforeNodes.insert(n.id, n);
    QJsonObject obj = QJsonDocument::fromJson(n.propsJson.toUtf8()).object();
    const QString key = (n.nodeType == QStringLiteral("frame")) ? QStringLiteral("title") : QStringLiteral("text");
    obj.insert(key, textOrTitle);
    n.propsJson = QString::fromUtf8(QJsonDocument(obj).toJson(QJsonDocument::Compact));
    n.syncPropsCache();
    u.afterNodes.insert(n.id, n);

    markDirtyUpsert(n.id);
    pushUndo(std::move(u));
    patchNodeTextInPlace(idx);
    flushDirtyPatch();
}

void BoardController::deleteSelectedNodes() {
    if (!m_boardOpen || m_selectedIds.isEmpty() || !ensureWritable(QStringLiteral("deleteNodes"))) {
        return;
    }
    QSet<QString> toRemove(m_selectedIds.begin(), m_selectedIds.end());
    BoardUndoEntry u;
    for (const BoardNodeItemData& n : m_nodes) {
        if (toRemove.contains(n.id)) {
            u.beforeNodes.insert(n.id, n);
            u.deletedIds.append(n.id);
        }
    }
    // 被删 Frame 的直接子节点保持世界位置并提升回根画布
    for (BoardNodeItemData& n : m_nodes) {
        if (!toRemove.contains(n.id) && !n.parentId.isEmpty() && toRemove.contains(n.parentId)) {
            u.beforeNodes.insert(n.id, n);
            const QPointF w = computeWorldPos(n.id);
            n.parentId.clear();
            n.x = w.x();
            n.y = w.y();
            u.afterNodes.insert(n.id, n);
            markDirtyUpsert(n.id);
        }
    }
    m_nodes.erase(std::remove_if(m_nodes.begin(), m_nodes.end(),
                                 [&](const BoardNodeItemData& n) { return toRemove.contains(n.id); }),
                  m_nodes.end());
    rebuildNodeIndex();
    for (const QString& id : u.deletedIds) {
        m_dirtyUpserts.remove(id);
        m_dirtyDeletes.insert(id);
    }
    if (!u.deletedIds.isEmpty()) {
        m_nodeCountDirty = true;
    }
    pushUndo(std::move(u));
    m_selectedIds.clear();
    rebuildNodesVariant();
    emit selectionChanged();
    flushDirtyPatch();
}

void BoardController::beginTransform(const QStringList& nodeIds) {
    m_transformBefore.clear();
    for (const QString& id : nodeIds) {
        const int idx = findNodeIndex(id);
        if (idx >= 0) {
            m_transformBefore.insert(id, m_nodes[static_cast<size_t>(idx)]);
        }
    }
}

void BoardController::moveNodesInMemory(const QStringList& nodeIds, double dxWorld, double dyWorld) {
    if (!m_boardOpen || nodeIds.isEmpty() || m_libraryCtrl == nullptr ||
        !m_libraryCtrl->libraryOpen() || m_libraryCtrl->readOnly()) {
        return;
    }
    const QSet<QString> moving(nodeIds.begin(), nodeIds.end());
    QSet<QString> movedFrames;
    QVector<int> affectedRows;
    affectedRows.reserve(static_cast<qsizetype>(nodeIds.size()));
    for (size_t i = 0; i < m_nodes.size(); ++i) {
        BoardNodeItemData& n = m_nodes[i];
        if (!moving.contains(n.id)) continue;
        // 若父小画板也在本次移动集中，不重复叠加子节点局部坐标
        if (!n.parentId.isEmpty() && moving.contains(n.parentId)) continue;
        n.x += dxWorld;
        n.y += dyWorld;
        markDirtyUpsert(n.id);
        affectedRows.append(static_cast<int>(i));
        if (n.nodeType == QStringLiteral("frame")) {
            movedFrames.insert(n.id);
        }
    }
    // 父小画板移动时，其所有后代节点的世界坐标 (wx, wy) 同步原地更新
    if (!movedFrames.isEmpty()) {
        for (size_t i = 0; i < m_nodes.size(); ++i) {
            const BoardNodeItemData& n = m_nodes[i];
            if (n.parentId.isEmpty()) continue;
            QString ancestor = n.parentId;
            QSet<QString> visited;
            while (!ancestor.isEmpty() && !visited.contains(ancestor)) {
                if (movedFrames.contains(ancestor)) {
                    const int row = static_cast<int>(i);
                    if (!affectedRows.contains(row)) {
                        affectedRows.append(row);
                    }
                    break;
                }
                visited.insert(ancestor);
                const int pIdx = findNodeIndex(ancestor);
                if (pIdx < 0) break;
                ancestor = m_nodes[static_cast<size_t>(pIdx)].parentId;
            }
        }
    }
    patchNodesGeometryInPlace(affectedRows);
    scheduleDirtyFlush();
}

void BoardController::resizeNodeInMemory(const QString& nodeId, double newW, double newH) {
    if (!m_boardOpen || m_libraryCtrl == nullptr || !m_libraryCtrl->libraryOpen() ||
        m_libraryCtrl->readOnly()) {
        return;
    }
    const int idx = findNodeIndex(nodeId);
    if (idx < 0) return;
    BoardNodeItemData& n = m_nodes[static_cast<size_t>(idx)];
    n.width = std::max(40.0, newW);
    n.height = std::max(40.0, newH);
    markDirtyUpsert(n.id);
    patchNodesGeometryInPlace({idx});
    scheduleDirtyFlush();
}

void BoardController::setNodeRectInMemory(const QString& nodeId, double newWx, double newWy,
                                          double newW, double newH) {
    if (!m_boardOpen || m_libraryCtrl == nullptr || !m_libraryCtrl->libraryOpen() ||
        m_libraryCtrl->readOnly()) {
        return;
    }
    const int idx = findNodeIndex(nodeId);
    if (idx < 0) return;
    BoardNodeItemData& n = m_nodes[static_cast<size_t>(idx)];
    const QPointF parentW = n.parentId.isEmpty() ? QPointF(0.0, 0.0) : computeWorldPos(n.parentId);
    n.x = newWx - parentW.x();
    n.y = newWy - parentW.y();
    n.width = std::max(40.0, newW);
    n.height = std::max(40.0, newH);
    markDirtyUpsert(n.id);
    QVector<int> affectedRows{idx};
    if (n.nodeType == QStringLiteral("frame")) {
        for (size_t i = 0; i < m_nodes.size(); ++i) {
            if (m_nodes[i].parentId == n.id) {
                affectedRows.append(static_cast<int>(i));
            }
        }
    }
    patchNodesGeometryInPlace(affectedRows);
    scheduleDirtyFlush();
}

void BoardController::finishTransform(bool tryAutoReparent) {
    if (m_transformBefore.isEmpty()) {
        flushDirtyPatch();
        return;
    }
    // 拖拽结束后自动检测非 Frame 节点是否拖入/拖出小画板（保持世界坐标不变）
    if (tryAutoReparent) {
        const QList<QString> movedIds = m_transformBefore.keys();
        for (const QString& id : movedIds) {
            const int idx = findNodeIndex(id);
            if (idx < 0) continue;
            const BoardNodeItemData& n = m_nodes[static_cast<size_t>(idx)];
            if (n.nodeType == QStringLiteral("frame")) continue;
            const QPointF w = computeWorldPos(id);
            const QPointF center(w.x() + n.width * 0.5, w.y() + n.height * 0.5);
            QString hitFrameId;
            for (const BoardNodeItemData& cand : m_nodes) {
                if (cand.nodeType != QStringLiteral("frame") || cand.id == id) continue;
                const QPointF fw = computeWorldPos(cand.id);
                if (center.x() >= fw.x() && center.x() <= fw.x() + cand.width &&
                    center.y() >= fw.y() && center.y() <= fw.y() + cand.height) {
                    hitFrameId = cand.id;
                }
            }
            if (hitFrameId != n.parentId) {
                reparentNode(id, hitFrameId);
            }
        }
    }

    BoardUndoEntry u;
    bool anyChanged = false;
    for (auto it = m_transformBefore.cbegin(); it != m_transformBefore.cend(); ++it) {
        const int idx = findNodeIndex(it.key());
        if (idx < 0) continue;
        const BoardNodeItemData& after = m_nodes[static_cast<size_t>(idx)];
        const BoardNodeItemData& before = it.value();
        if (std::abs(after.x - before.x) > 1e-4 || std::abs(after.y - before.y) > 1e-4 ||
            std::abs(after.width - before.width) > 1e-4 || std::abs(after.height - before.height) > 1e-4 ||
            after.parentId != before.parentId) {
            u.beforeNodes.insert(it.key(), before);
            u.afterNodes.insert(it.key(), after);
            anyChanged = true;
        }
    }
    m_transformBefore.clear();
    if (anyChanged) {
        pushUndo(std::move(u));
    }
    flushDirtyPatch();
}

void BoardController::selectNode(const QString& nodeId, bool additive) {
    if (nodeId.isEmpty()) {
        clearSelection();
        return;
    }
    if (additive) {
        if (m_selectedIds.contains(nodeId)) {
            m_selectedIds.removeAll(nodeId);
        } else {
            m_selectedIds.append(nodeId);
        }
    } else {
        m_selectedIds = {nodeId};
    }
    emit selectionChanged();
}

void BoardController::selectNodesInWorldRect(double wx, double wy, double ww, double wh,
                                             bool additive, const QString& excludeFrameId) {
    QStringList next = additive ? m_selectedIds : QStringList{};
    const double rx2 = wx + ww;
    const double ry2 = wy + wh;
    for (const BoardNodeItemData& n : m_nodes) {
        if (!excludeFrameId.isEmpty() && n.id == excludeFrameId) {
            continue;
        }
        const QPointF w = computeWorldPos(n.id);
        if (n.nodeType == QStringLiteral("frame")) {
            // 若框选矩形完全位于某个小画板内部，仅框选内部素材，不反向选中该小画板自身
            const bool marqueeInsideFrame =
                (wx >= w.x() && rx2 <= w.x() + n.width && wy >= w.y() && ry2 <= w.y() + n.height);
            if (marqueeInsideFrame) {
                continue;
            }
        }
        const bool overlaps =
            (w.x() < rx2 && w.x() + n.width > wx && w.y() < ry2 && w.y() + n.height > wy);
        if (overlaps && !next.contains(n.id)) {
            next.append(n.id);
        }
    }
    m_selectedIds = std::move(next);
    emit selectionChanged();
}

void BoardController::setViewportInMemory(double vpX, double vpY, double zoom, bool commitSoon) {
    const double clamped = std::clamp(zoom, 0.1, 8.0);
    if (std::abs(m_vpX - vpX) < 1e-5 && std::abs(m_vpY - vpY) < 1e-5 &&
        std::abs(m_vpZoom - clamped) < 1e-5) {
        return;
    }
    m_vpX = vpX;
    m_vpY = vpY;
    m_vpZoom = clamped;
    m_viewportDirty = true;
    emit viewportChanged();
    if (commitSoon) {
        scheduleDirtyFlush();
    }
}

void BoardController::setBgStyle(const QString& style) {
    if (!m_boardOpen || m_bgStyle == style || !ensureWritable(QStringLiteral("setBgStyle"))) return;
    if (style != QStringLiteral("plain") && style != QStringLiteral("dots") &&
        style != QStringLiteral("grid")) {
        return;
    }
    m_bgStyle = style;
    m_bgDirty = true;
    emit boardStateChanged();
    flushDirtyPatch();
}

void BoardController::cycleBgStyle() {
    if (m_bgStyle == QStringLiteral("dots")) {
        setBgStyle(QStringLiteral("grid"));
    } else if (m_bgStyle == QStringLiteral("grid")) {
        setBgStyle(QStringLiteral("plain"));
    } else {
        setBgStyle(QStringLiteral("dots"));
    }
}

void BoardController::clearSelection() {
    if (m_selectedIds.isEmpty()) return;
    m_selectedIds.clear();
    emit selectionChanged();
}

}  // namespace miaopic
