#include "controllers/BoardController.h"

#include <QJSEngine>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QUrl>
#include <QUuid>

#include <algorithm>
#include <cmath>
#include <type_traits>

#include "controllers/AppShellController.h"
#include "controllers/EngineController.h"
#include "controllers/LibraryController.h"
#include "miaopic_ffi.h"
#include "providers/MediaRegistry.h"

namespace miaopic {

static_assert(!std::is_default_constructible_v<BoardController>,
              "QML_SINGLETON 必须不可默认构造，确保 Qt 6 调用 create() 工厂方法");

void BoardNodeItemData::syncPropsCache() {
    const QJsonObject props = QJsonDocument::fromJson(propsJson.toUtf8()).object();
    cachedTitle = props.value(QStringLiteral("title")).toString();
    cachedText = props.value(QStringLiteral("text")).toString();
    cachedFontSize = std::clamp(props.value(QStringLiteral("fontSize")).toDouble(14.0), 8.0, 200.0);
    cachedBold = props.value(QStringLiteral("bold")).toBool(false);
    cachedItalic = props.value(QStringLiteral("italic")).toBool(false);
    cachedUnderline = props.value(QStringLiteral("underline")).toBool(false);
    const int rawWeight = props.value(QStringLiteral("fontWeight")).toInt(0);
    cachedFontWeight = rawWeight > 0 ? std::clamp(rawWeight, 100, 900) : 0;
    cachedTextColor = props.value(QStringLiteral("textColor")).toString();
    cachedBgColor = props.value(QStringLiteral("bgColor")).toString();
    cachedBgOpacity = std::clamp(props.value(QStringLiteral("bgOpacity")).toDouble(1.0), 0.0, 1.0);
    cachedBgRadius = std::clamp(props.value(QStringLiteral("bgRadius")).toDouble(8.0), 0.0, 64.0);
}

BoardNodesModel::BoardNodesModel(QObject* parent) : QAbstractListModel(parent) {}

int BoardNodesModel::rowCount(const QModelIndex& parent) const {
    return parent.isValid() ? 0 : static_cast<int>(m_items.size());
}

QVariant BoardNodesModel::data(const QModelIndex& index, int role) const {
    if (!index.isValid() || index.row() < 0 || index.row() >= m_items.size()) {
        return {};
    }
    if (role == NodeDataRole) {
        return m_items.at(index.row());
    }
    return {};
}

QHash<int, QByteArray> BoardNodesModel::roleNames() const {
    return {{NodeDataRole, QByteArrayLiteral("nodeData")}};
}

void BoardNodesModel::syncFrom(const QVariantList& nextItems) {
    bool sameStructure = (m_items.size() == nextItems.size());
    if (sameStructure) {
        for (qsizetype i = 0; i < m_items.size(); ++i) {
            const QString oldId = m_items.at(i).toMap().value(QStringLiteral("id")).toString();
            const QString newId = nextItems.at(i).toMap().value(QStringLiteral("id")).toString();
            if (oldId != newId) {
                sameStructure = false;
                break;
            }
        }
    }

    if (!sameStructure) {
        beginResetModel();
        m_items = nextItems;
        endResetModel();
        return;
    }

    int firstChanged = -1;
    int lastChanged = -1;
    for (qsizetype i = 0; i < m_items.size(); ++i) {
        if (m_items.at(i) != nextItems.at(i)) {
            m_items[i] = nextItems.at(i);
            const int row = static_cast<int>(i);
            if (firstChanged < 0) firstChanged = row;
            lastChanged = row;
        }
    }
    if (firstChanged >= 0) {
        emit dataChanged(index(firstChanged, 0), index(lastChanged, 0), {NodeDataRole});
    }
}

BoardController* BoardController::s_instance = nullptr;

BoardController::BoardController(QObject* parent)
    : QObject(parent), m_dirtyFlushTimer(this), m_nodesModel(this) {
    m_dirtyFlushTimer.setSingleShot(true);
    m_dirtyFlushTimer.setInterval(300);
    connect(&m_dirtyFlushTimer, &QTimer::timeout, this, &BoardController::flushDirtyPatch);
    connect(this, &BoardController::nodesChanged, this, &BoardController::activeTextStyleChanged);
    connect(this, &BoardController::selectionChanged, this, &BoardController::activeTextStyleChanged);
}

BoardController::~BoardController() {
    flushDirtyPatchSync();
}

void BoardController::setSingletonInstance(BoardController* instance) {
    s_instance = instance;
}

BoardController* BoardController::create(QQmlEngine* qmlEngine, QJSEngine* jsEngine) {
    Q_UNUSED(qmlEngine);
    Q_UNUSED(jsEngine);
    Q_ASSERT(s_instance != nullptr);
    QJSEngine::setObjectOwnership(s_instance, QJSEngine::CppOwnership);
    return s_instance;
}

void BoardController::initialize(EngineController* engineCtrl, LibraryController* libraryCtrl,
                                 MediaRegistry* mediaRegistry, AppShellController* shellCtrl) {
    m_engineCtrl = engineCtrl;
    m_libraryCtrl = libraryCtrl;
    m_mediaRegistry = mediaRegistry;
    m_shellCtrl = shellCtrl;
}

void BoardController::createBoard(const QString& name, const QString& bgStyle,
                                  bool openAfterCreate) {
    const QString trimmed = name.trimmed();
    if (trimmed.isEmpty() || !ensureWritable(QStringLiteral("createBoard"))) return;

    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray nameUtf8 = trimmed.toUtf8();
    const QByteArray bgUtf8 = bgStyle.toUtf8();
    auto& dispatcher = m_engineCtrl->dispatcher();

    const uint64_t reqId = dispatcher.registerRequest(
        [this, trimmed, openAfterCreate](const FfiCallResult& res) {
            if (!res.isOk()) {
                showToast(QStringLiteral("创建白板失败：") + res.message, QStringLiteral("error"));
                return;
            }
            const QString id = QJsonDocument::fromJson(res.payloadJsonUtf8)
                                   .object()
                                   .value(QStringLiteral("id"))
                                   .toString();
            showToast(QStringLiteral("已创建白板「%1」").arg(trimmed), QStringLiteral("ok"));
            if (m_libraryCtrl != nullptr) {
                m_libraryCtrl->notifyDataMutated();
            }
            emit boardCreated(id, trimmed);
            if (openAfterCreate && !id.isEmpty()) {
                openBoard(id);
            }
        });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_board_create_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), nameUtf8.constData(),
        nullptr, bgUtf8.isEmpty() ? nullptr : bgUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) {
        dispatcher.cancelRequest(reqId);
    }
}

void BoardController::renameBoard(const QString& boardId, const QString& newName) {
    const QString trimmed = newName.trimmed();
    if (boardId.isEmpty() || trimmed.isEmpty() || !ensureWritable(QStringLiteral("renameBoard"))) {
        return;
    }
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray idUtf8 = boardId.toUtf8();
    const QByteArray nameUtf8 = trimmed.toUtf8();
    auto& dispatcher = m_engineCtrl->dispatcher();

    const uint64_t reqId =
        dispatcher.registerRequest([this, boardId, trimmed](const FfiCallResult& res) {
            if (!res.isOk()) {
                showToast(QStringLiteral("重命名白板失败：") + res.message, QStringLiteral("error"));
                return;
            }
            if (m_boardId == boardId) {
                m_boardName = trimmed;
                emit boardStateChanged();
            }
            showToast(QStringLiteral("白板已重命名为「%1」").arg(trimmed), QStringLiteral("ok"));
            if (m_libraryCtrl != nullptr) {
                m_libraryCtrl->notifyDataMutated();
            }
        });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_board_rename_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), idUtf8.constData(),
        nameUtf8.constData(), &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) {
        dispatcher.cancelRequest(reqId);
    }
}

void BoardController::deleteBoard(const QString& boardId) {
    if (boardId.isEmpty() || !ensureWritable(QStringLiteral("deleteBoard"))) return;
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray idUtf8 = boardId.toUtf8();
    auto& dispatcher = m_engineCtrl->dispatcher();

    const uint64_t reqId = dispatcher.registerRequest([this, boardId](const FfiCallResult& res) {
        if (!res.isOk()) {
            showToast(QStringLiteral("删除白板失败：") + res.message, QStringLiteral("error"));
            return;
        }
        if (m_boardId == boardId) {
            closeBoard();
        }
        showToast(QStringLiteral("已删除白板"), QStringLiteral("info"));
        if (m_libraryCtrl != nullptr) {
            m_libraryCtrl->notifyDataMutated();
        }
    });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_board_delete_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), idUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) {
        dispatcher.cancelRequest(reqId);
    }
}

void BoardController::openBoard(const QString& boardId) {
    if (boardId.isEmpty() || m_engineCtrl == nullptr || !m_engineCtrl->engineHandle().isValid() ||
        m_libraryCtrl == nullptr || !m_libraryCtrl->libraryOpen()) {
        return;
    }
    if (m_boardOpen && m_boardId != boardId) {
        flushDirtyPatchSync();
    }
    m_patchPending = false;

    const uint64_t seq = ++m_loadSeq;
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray idUtf8 = boardId.toUtf8();
    auto& dispatcher = m_engineCtrl->dispatcher();

    const uint64_t reqId = dispatcher.registerRequest([this, seq, boardId](const FfiCallResult& res) {
        if (seq != m_loadSeq) return;
        if (!res.isOk()) {
            showToast(QStringLiteral("加载白板失败：") + res.message, QStringLiteral("error"));
            return;
        }
        const QJsonObject root = QJsonDocument::fromJson(res.payloadJsonUtf8).object();
        const QJsonObject b = root.value(QStringLiteral("board")).toObject();
        const QJsonObject vp = b.value(QStringLiteral("viewport")).toObject();

        m_boardOpen = true;
        m_boardId = b.value(QStringLiteral("id")).toString(boardId);
        m_boardName = b.value(QStringLiteral("name")).toString();
        m_bgStyle = b.value(QStringLiteral("bgStyle")).toString(QStringLiteral("dots"));
        m_vpX = vp.value(QStringLiteral("x")).toDouble(0.0);
        m_vpY = vp.value(QStringLiteral("y")).toDouble(0.0);
        m_vpZoom = std::clamp(vp.value(QStringLiteral("zoom")).toDouble(1.0), 0.1, 8.0);

        m_nodes.clear();
        const QJsonArray arr = root.value(QStringLiteral("nodes")).toArray();
        m_nodes.reserve(static_cast<size_t>(arr.size()));
        for (const QJsonValue& v : arr) {
            const QJsonObject o = v.toObject();
            BoardNodeItemData item;
            item.id = o.value(QStringLiteral("id")).toString();
            item.parentId = o.value(QStringLiteral("parentId")).toString();
            item.nodeType = o.value(QStringLiteral("nodeType")).toString();
            item.assetId = o.value(QStringLiteral("assetId")).toString();
            item.x = o.value(QStringLiteral("x")).toDouble();
            item.y = o.value(QStringLiteral("y")).toDouble();
            item.width = std::max(24.0, o.value(QStringLiteral("width")).toDouble(200.0));
            item.height = std::max(24.0, o.value(QStringLiteral("height")).toDouble(200.0));
            item.rotation = o.value(QStringLiteral("rotation")).toDouble();
            item.zIndex = o.value(QStringLiteral("zIndex")).toString();
            item.propsJson = o.value(QStringLiteral("propsJson")).toString(QStringLiteral("{}"));
            item.syncPropsCache();
            if (o.value(QStringLiteral("asset")).isObject()) {
                const QJsonObject a = o.value(QStringLiteral("asset")).toObject();
                item.assetFileName = a.value(QStringLiteral("fileName")).toString();
                item.assetExt = a.value(QStringLiteral("ext")).toString();
                item.assetAbsPath = a.value(QStringLiteral("absPath")).toString();
                item.assetFileHash = a.value(QStringLiteral("fileHash")).toString();
                item.naturalWidth = a.value(QStringLiteral("naturalWidth")).toDouble();
                item.naturalHeight = a.value(QStringLiteral("naturalHeight")).toDouble();
                item.assetOffline = a.value(QStringLiteral("isOffline")).toBool();
                item.assetTrashed = a.value(QStringLiteral("isTrashed")).toBool();
            }
            m_nodes.push_back(std::move(item));
        }

        m_selectedIds.clear();
        m_dirtyUpserts.clear();
        m_dirtyDeletes.clear();
        m_transformBefore.clear();
        m_styleBefore.clear();
        m_viewportDirty = false;
        m_bgDirty = false;
        m_nodeCountDirty = false;
        m_undoStack.clear();
        m_redoStack.clear();
        rebuildNodeIndex();
        registerNodeAssets();
        rebuildNodesVariant();
        emit boardStateChanged();
        emit viewportChanged();
        emit selectionChanged();
        emit historyChanged();
        emit boardLoaded(m_boardId);
    });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_board_load_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), idUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) {
        dispatcher.cancelRequest(reqId);
    }
}

void BoardController::closeBoard() {
    ++m_loadSeq;
    if (m_boardOpen) {
        flushDirtyPatchSync();
    }
    m_dirtyFlushTimer.stop();
    m_patchPending = false;
    m_viewportDirty = false;
    m_bgDirty = false;
    m_nodeCountDirty = false;
    m_dirtyUpserts.clear();
    m_dirtyDeletes.clear();
    m_boardOpen = false;
    m_boardId.clear();
    m_boardName.clear();
    m_nodes.clear();
    m_nodeIndexById.clear();
    m_nodesVariant.clear();
    m_nodesModel.syncFrom(m_nodesVariant);
    m_selectedIds.clear();
    m_transformBefore.clear();
    m_styleBefore.clear();
    m_undoStack.clear();
    m_redoStack.clear();
    emit boardStateChanged();
    emit nodesChanged();
    emit selectionChanged();
    emit historyChanged();
}

void BoardController::rebuildNodeIndex() {
    m_nodeIndexById.clear();
    m_nodeIndexById.reserve(static_cast<qsizetype>(m_nodes.size()));
    for (size_t i = 0; i < m_nodes.size(); ++i) {
        m_nodeIndexById.insert(m_nodes[i].id, static_cast<int>(i));
    }
}

void BoardController::rebuildNodesVariant() {
    std::sort(m_nodes.begin(), m_nodes.end(), [](const BoardNodeItemData& a, const BoardNodeItemData& b) {
        // Frame 默认渲染在同层非 Frame 之下，其余严格按 zIndex 升序
        const bool af = (a.nodeType == QStringLiteral("frame"));
        const bool bf = (b.nodeType == QStringLiteral("frame"));
        if (af != bf) return af;
        if (a.zIndex != b.zIndex) return a.zIndex < b.zIndex;
        return a.id < b.id;
    });
    rebuildNodeIndex();

    QVariantList out;
    out.reserve(static_cast<qsizetype>(m_nodes.size()));
    for (const BoardNodeItemData& n : m_nodes) {
        const QPointF wpos = computeWorldPos(n.id);
        const bool isMissing = (n.nodeType == QStringLiteral("image") && n.assetId.isEmpty());
        const bool hasValidAsset = (!isMissing && !n.assetOffline && !n.assetId.isEmpty());
        const QString thumb = hasValidAsset
                                  ? QStringLiteral("image://miaopic-thumb/asset/") + n.assetId
                                  : QString();
        const QString preview = hasValidAsset
                                    ? QStringLiteral("image://miaopic-preview/asset/") + n.assetId
                                    : QString();
        const QString fileUrl = (hasValidAsset && !n.assetAbsPath.isEmpty())
                                    ? QUrl::fromLocalFile(n.assetAbsPath).toString()
                                    : QString();
        out.append(QVariantMap{
            {QStringLiteral("id"), n.id},
            {QStringLiteral("parentId"), n.parentId},
            {QStringLiteral("nodeType"), n.nodeType},
            {QStringLiteral("assetId"), n.assetId},
            {QStringLiteral("x"), n.x},
            {QStringLiteral("y"), n.y},
            {QStringLiteral("wx"), wpos.x()},
            {QStringLiteral("wy"), wpos.y()},
            {QStringLiteral("width"), n.width},
            {QStringLiteral("height"), n.height},
            {QStringLiteral("rotation"), n.rotation},
            {QStringLiteral("zIndex"), n.zIndex},
            {QStringLiteral("title"), n.cachedTitle},
            {QStringLiteral("text"), n.cachedText},
            {QStringLiteral("fontSize"), n.cachedFontSize},
            {QStringLiteral("bold"), n.cachedBold},
            {QStringLiteral("italic"), n.cachedItalic},
            {QStringLiteral("underline"), n.cachedUnderline},
            {QStringLiteral("fontWeight"), n.cachedFontWeight},
            {QStringLiteral("textColor"), n.cachedTextColor},
            {QStringLiteral("bgColor"), n.cachedBgColor},
            {QStringLiteral("bgOpacity"), n.cachedBgOpacity},
            {QStringLiteral("bgRadius"), n.cachedBgRadius},
            {QStringLiteral("thumbUrl"), thumb},
            {QStringLiteral("previewUrl"), preview},
            {QStringLiteral("fileUrl"), fileUrl},
            {QStringLiteral("ext"), n.assetExt.toLower()},
            {QStringLiteral("naturalWidth"), n.naturalWidth},
            {QStringLiteral("naturalHeight"), n.naturalHeight},
            {QStringLiteral("fileName"), n.assetFileName},
            {QStringLiteral("isOffline"), n.assetOffline},
            {QStringLiteral("missingAsset"), isMissing},
        });
    }
    m_nodesVariant = std::move(out);
    m_nodesModel.syncFrom(m_nodesVariant);
    emit nodesChanged();
}

void BoardController::registerNodeAssets() {
    if (m_mediaRegistry == nullptr) return;
    for (const BoardNodeItemData& n : m_nodes) {
        if (!n.assetId.isEmpty() && !n.assetAbsPath.isEmpty()) {
            m_mediaRegistry->registerSource(QStringLiteral("asset/") + n.assetId, n.assetAbsPath,
                                            n.assetOffline, n.assetFileHash);
        }
    }
}

QPointF BoardController::computeWorldPos(const QString& nodeId) const {
    double wx = 0.0;
    double wy = 0.0;
    QSet<QString> visited;
    QString cur = nodeId;
    while (!cur.isEmpty() && !visited.contains(cur)) {
        visited.insert(cur);
        const int idx = findNodeIndex(cur);
        if (idx < 0) break;
        wx += m_nodes[static_cast<size_t>(idx)].x;
        wy += m_nodes[static_cast<size_t>(idx)].y;
        cur = m_nodes[static_cast<size_t>(idx)].parentId;
    }
    return QPointF(wx, wy);
}

int BoardController::findNodeIndex(const QString& nodeId) const {
    const auto it = m_nodeIndexById.constFind(nodeId);
    if (it != m_nodeIndexById.constEnd()) {
        const int idx = it.value();
        if (idx >= 0 && static_cast<size_t>(idx) < m_nodes.size() &&
            m_nodes[static_cast<size_t>(idx)].id == nodeId) {
            return idx;
        }
    }
    for (size_t i = 0; i < m_nodes.size(); ++i) {
        if (m_nodes[i].id == nodeId) return static_cast<int>(i);
    }
    return -1;
}

QString BoardController::makeNodeId() {
    return QStringLiteral("bn_") + QUuid::createUuid().toString(QUuid::WithoutBraces).left(12);
}

QString BoardController::extractPropsString(const QString& propsJson, const QString& key) {
    const QJsonDocument doc = QJsonDocument::fromJson(propsJson.toUtf8());
    return doc.isObject() ? doc.object().value(key).toString() : QString();
}

bool BoardController::ensureWritable(const QString& action) {
    Q_UNUSED(action);
    if (m_engineCtrl == nullptr || !m_engineCtrl->engineHandle().isValid() ||
        m_libraryCtrl == nullptr || !m_libraryCtrl->libraryOpen()) {
        return false;
    }
    if (m_libraryCtrl->readOnly()) {
        showToast(QStringLiteral("当前素材库处于只读模式，禁止修改白板"), QStringLiteral("error"));
        return false;
    }
    return true;
}

void BoardController::showToast(const QString& msg, const QString& tone) {
    if (m_shellCtrl != nullptr) {
        m_shellCtrl->showToast(msg, tone);
    }
}

void BoardController::markDirtyUpsert(const QString& nodeId) {
    m_dirtyDeletes.remove(nodeId);
    m_dirtyUpserts.insert(nodeId);
}

void BoardController::scheduleDirtyFlush() {
    m_dirtyFlushTimer.start();
}

}  // namespace miaopic
