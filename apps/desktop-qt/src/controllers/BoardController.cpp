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

QVariantMap BoardNodeModelRow::toVariantMap() const {
    return QVariantMap{
        {QStringLiteral("id"), id},
        {QStringLiteral("parentId"), parentId},
        {QStringLiteral("nodeType"), nodeType},
        {QStringLiteral("assetId"), assetId},
        {QStringLiteral("x"), x},
        {QStringLiteral("y"), y},
        {QStringLiteral("wx"), wx},
        {QStringLiteral("wy"), wy},
        {QStringLiteral("width"), width},
        {QStringLiteral("height"), height},
        {QStringLiteral("rotation"), rotation},
        {QStringLiteral("zIndex"), zIndex},
        {QStringLiteral("title"), title},
        {QStringLiteral("text"), text},
        {QStringLiteral("fontSize"), fontSize},
        {QStringLiteral("bold"), bold},
        {QStringLiteral("italic"), italic},
        {QStringLiteral("underline"), underline},
        {QStringLiteral("fontWeight"), fontWeight},
        {QStringLiteral("textColor"), textColor},
        {QStringLiteral("bgColor"), bgColor},
        {QStringLiteral("bgOpacity"), bgOpacity},
        {QStringLiteral("bgRadius"), bgRadius},
        {QStringLiteral("thumbUrl"), thumbUrl},
        {QStringLiteral("previewUrl"), previewUrl},
        {QStringLiteral("fileUrl"), fileUrl},
        {QStringLiteral("ext"), ext},
        {QStringLiteral("naturalWidth"), naturalWidth},
        {QStringLiteral("naturalHeight"), naturalHeight},
        {QStringLiteral("fileName"), fileName},
        {QStringLiteral("isOffline"), isOffline},
        {QStringLiteral("missingAsset"), missingAsset},
    };
}

BoardNodesModel::BoardNodesModel(QObject* parent) : QAbstractListModel(parent) {}

int BoardNodesModel::rowCount(const QModelIndex& parent) const {
    return parent.isValid() ? 0 : static_cast<int>(m_rows.size());
}

QVariant BoardNodesModel::data(const QModelIndex& index, int role) const {
    if (!index.isValid() || index.row() < 0 || index.row() >= m_rows.size()) {
        return {};
    }
    const BoardNodeModelRow& r = m_rows.at(index.row());
    switch (role) {
        case NodeDataRole:
            return r.toVariantMap();
        case NodeIdRole:
            return r.id;
        case ParentIdRole:
            return r.parentId;
        case NodeTypeRole:
            return r.nodeType;
        case AssetIdRole:
            return r.assetId;
        case WxRole:
            return r.wx;
        case WyRole:
            return r.wy;
        case WidthRole:
            return r.width;
        case HeightRole:
            return r.height;
        case RotationRole:
            return r.rotation;
        case ZIndexRole:
            return r.zIndex;
        case TitleRole:
            return r.title;
        case TextRole:
            return r.text;
        case FontSizeRole:
            return r.fontSize;
        case BoldRole:
            return r.bold;
        case ItalicRole:
            return r.italic;
        case UnderlineRole:
            return r.underline;
        case FontWeightRole:
            return r.fontWeight;
        case TextColorRole:
            return r.textColor;
        case BgColorRole:
            return r.bgColor;
        case BgOpacityRole:
            return r.bgOpacity;
        case BgRadiusRole:
            return r.bgRadius;
        case ThumbUrlRole:
            return r.thumbUrl;
        case PreviewUrlRole:
            return r.previewUrl;
        case FileUrlRole:
            return r.fileUrl;
        case ExtRole:
            return r.ext;
        case NaturalWidthRole:
            return r.naturalWidth;
        case NaturalHeightRole:
            return r.naturalHeight;
        case FileNameRole:
            return r.fileName;
        case IsOfflineRole:
            return r.isOffline;
        case MissingAssetRole:
            return r.missingAsset;
        default:
            return {};
    }
}

QHash<int, QByteArray> BoardNodesModel::roleNames() const {
    return {
        {NodeDataRole, QByteArrayLiteral("nodeData")},
        {NodeIdRole, QByteArrayLiteral("nodeId")},
        {ParentIdRole, QByteArrayLiteral("parentId")},
        {NodeTypeRole, QByteArrayLiteral("nodeType")},
        {AssetIdRole, QByteArrayLiteral("assetId")},
        {WxRole, QByteArrayLiteral("wx")},
        {WyRole, QByteArrayLiteral("wy")},
        {WidthRole, QByteArrayLiteral("nodeWidth")},
        {HeightRole, QByteArrayLiteral("nodeHeight")},
        {RotationRole, QByteArrayLiteral("nodeRotation")},
        {ZIndexRole, QByteArrayLiteral("zIndex")},
        {TitleRole, QByteArrayLiteral("title")},
        {TextRole, QByteArrayLiteral("nodeText")},
        {FontSizeRole, QByteArrayLiteral("fontSize")},
        {BoldRole, QByteArrayLiteral("bold")},
        {ItalicRole, QByteArrayLiteral("italic")},
        {UnderlineRole, QByteArrayLiteral("underline")},
        {FontWeightRole, QByteArrayLiteral("fontWeight")},
        {TextColorRole, QByteArrayLiteral("textColor")},
        {BgColorRole, QByteArrayLiteral("bgColor")},
        {BgOpacityRole, QByteArrayLiteral("bgOpacity")},
        {BgRadiusRole, QByteArrayLiteral("bgRadius")},
        {ThumbUrlRole, QByteArrayLiteral("thumbUrl")},
        {PreviewUrlRole, QByteArrayLiteral("previewUrl")},
        {FileUrlRole, QByteArrayLiteral("fileUrl")},
        {ExtRole, QByteArrayLiteral("assetExt")},
        {NaturalWidthRole, QByteArrayLiteral("naturalWidth")},
        {NaturalHeightRole, QByteArrayLiteral("naturalHeight")},
        {FileNameRole, QByteArrayLiteral("fileName")},
        {IsOfflineRole, QByteArrayLiteral("isOffline")},
        {MissingAssetRole, QByteArrayLiteral("missingAsset")},
    };
}

void BoardNodesModel::syncFrom(QVector<BoardNodeModelRow> nextRows) {
    bool sameStructure = (m_rows.size() == nextRows.size());
    if (sameStructure) {
        for (qsizetype i = 0; i < m_rows.size(); ++i) {
            if (m_rows.at(i).id != nextRows.at(i).id) {
                sameStructure = false;
                break;
            }
        }
    }

    if (!sameStructure) {
        beginResetModel();
        m_rows = std::move(nextRows);
        endResetModel();
        return;
    }

    for (qsizetype i = 0; i < m_rows.size(); ++i) {
        const BoardNodeModelRow& oldRow = m_rows.at(i);
        const BoardNodeModelRow& newRow = nextRows.at(i);
        if (oldRow == newRow) {
            continue;
        }
        QList<int> roles;
        roles.reserve(12);
        roles.append(NodeDataRole);
        if (oldRow.parentId != newRow.parentId) roles.append(ParentIdRole);
        if (oldRow.nodeType != newRow.nodeType) roles.append(NodeTypeRole);
        if (oldRow.assetId != newRow.assetId) roles.append(AssetIdRole);
        if (oldRow.wx != newRow.wx) roles.append(WxRole);
        if (oldRow.wy != newRow.wy) roles.append(WyRole);
        if (oldRow.width != newRow.width) roles.append(WidthRole);
        if (oldRow.height != newRow.height) roles.append(HeightRole);
        if (oldRow.rotation != newRow.rotation) roles.append(RotationRole);
        if (oldRow.zIndex != newRow.zIndex) roles.append(ZIndexRole);
        if (oldRow.title != newRow.title) roles.append(TitleRole);
        if (oldRow.text != newRow.text) roles.append(TextRole);
        if (oldRow.fontSize != newRow.fontSize) roles.append(FontSizeRole);
        if (oldRow.bold != newRow.bold) roles.append(BoldRole);
        if (oldRow.italic != newRow.italic) roles.append(ItalicRole);
        if (oldRow.underline != newRow.underline) roles.append(UnderlineRole);
        if (oldRow.fontWeight != newRow.fontWeight) roles.append(FontWeightRole);
        if (oldRow.textColor != newRow.textColor) roles.append(TextColorRole);
        if (oldRow.bgColor != newRow.bgColor) roles.append(BgColorRole);
        if (oldRow.bgOpacity != newRow.bgOpacity) roles.append(BgOpacityRole);
        if (oldRow.bgRadius != newRow.bgRadius) roles.append(BgRadiusRole);
        if (oldRow.thumbUrl != newRow.thumbUrl) roles.append(ThumbUrlRole);
        if (oldRow.previewUrl != newRow.previewUrl) roles.append(PreviewUrlRole);
        if (oldRow.fileUrl != newRow.fileUrl) roles.append(FileUrlRole);
        if (oldRow.ext != newRow.ext) roles.append(ExtRole);
        if (oldRow.naturalWidth != newRow.naturalWidth) roles.append(NaturalWidthRole);
        if (oldRow.naturalHeight != newRow.naturalHeight) roles.append(NaturalHeightRole);
        if (oldRow.fileName != newRow.fileName) roles.append(FileNameRole);
        if (oldRow.isOffline != newRow.isOffline) roles.append(IsOfflineRole);
        if (oldRow.missingAsset != newRow.missingAsset) roles.append(MissingAssetRole);

        m_rows[i] = newRow;
        const QModelIndex idx = index(static_cast<int>(i), 0);
        emit dataChanged(idx, idx, roles);
    }
}

void BoardNodesModel::updateRowGeometry(int row, double x, double y, double wx, double wy, double w,
                                        double h) {
    if (row < 0 || row >= m_rows.size()) {
        return;
    }
    BoardNodeModelRow& r = m_rows[row];
    QList<int> roles;
    roles.reserve(5);
    if (r.x != x) r.x = x;
    if (r.y != y) r.y = y;
    if (r.wx != wx) {
        r.wx = wx;
        roles.append(WxRole);
    }
    if (r.wy != wy) {
        r.wy = wy;
        roles.append(WyRole);
    }
    if (r.width != w) {
        r.width = w;
        roles.append(WidthRole);
    }
    if (r.height != h) {
        r.height = h;
        roles.append(HeightRole);
    }
    if (!roles.isEmpty()) {
        const QModelIndex idx = index(row, 0);
        emit dataChanged(idx, idx, roles);
    }
}

void BoardNodesModel::updateRowStyle(int row, const BoardNodeItemData& n) {
    if (row < 0 || row >= m_rows.size()) {
        return;
    }
    BoardNodeModelRow& r = m_rows[row];
    QList<int> roles;
    roles.reserve(10);
    if (r.fontSize != n.cachedFontSize) {
        r.fontSize = n.cachedFontSize;
        roles.append(FontSizeRole);
    }
    if (r.bold != n.cachedBold) {
        r.bold = n.cachedBold;
        roles.append(BoldRole);
    }
    if (r.italic != n.cachedItalic) {
        r.italic = n.cachedItalic;
        roles.append(ItalicRole);
    }
    if (r.underline != n.cachedUnderline) {
        r.underline = n.cachedUnderline;
        roles.append(UnderlineRole);
    }
    if (r.fontWeight != n.cachedFontWeight) {
        r.fontWeight = n.cachedFontWeight;
        roles.append(FontWeightRole);
    }
    if (r.textColor != n.cachedTextColor) {
        r.textColor = n.cachedTextColor;
        roles.append(TextColorRole);
    }
    if (r.bgColor != n.cachedBgColor) {
        r.bgColor = n.cachedBgColor;
        roles.append(BgColorRole);
    }
    if (r.bgOpacity != n.cachedBgOpacity) {
        r.bgOpacity = n.cachedBgOpacity;
        roles.append(BgOpacityRole);
    }
    if (r.bgRadius != n.cachedBgRadius) {
        r.bgRadius = n.cachedBgRadius;
        roles.append(BgRadiusRole);
    }
    if (!roles.isEmpty()) {
        const QModelIndex idx = index(row, 0);
        emit dataChanged(idx, idx, roles);
    }
}

void BoardNodesModel::updateRowText(int row, const QString& title, const QString& text) {
    if (row < 0 || row >= m_rows.size()) {
        return;
    }
    BoardNodeModelRow& r = m_rows[row];
    QList<int> roles;
    if (r.title != title) {
        r.title = title;
        roles.append(TitleRole);
    }
    if (r.text != text) {
        r.text = text;
        roles.append(TextRole);
    }
    if (!roles.isEmpty()) {
        const QModelIndex idx = index(row, 0);
        emit dataChanged(idx, idx, roles);
    }
}

QVariantList BoardNodesModel::toVariantList() const {
    QVariantList out;
    out.reserve(m_rows.size());
    for (const BoardNodeModelRow& r : m_rows) {
        out.append(r.toVariantMap());
    }
    return out;
}

QVariantMap BoardNodesModel::rowVariantMap(int row) const {
    if (row < 0 || row >= m_rows.size()) {
        return {};
    }
    return m_rows.at(row).toVariantMap();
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
    if (trimmed.isEmpty() || !ensureWritable(QStringLiteral("createBoard"))) {
        emit boardCreateFailed(trimmed);
        return;
    }

    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray nameUtf8 = trimmed.toUtf8();
    const QByteArray bgUtf8 = bgStyle.toUtf8();
    auto& dispatcher = m_engineCtrl->dispatcher();

    const uint64_t reqId = dispatcher.registerRequest(
        this, [this, trimmed, openAfterCreate](const FfiCallResult& res) {
            if (!res.isOk()) {
                showToast(QStringLiteral("创建白板失败：") + res.message, QStringLiteral("error"));
                emit boardCreateFailed(trimmed);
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
        emit boardCreateFailed(trimmed);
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
        dispatcher.registerRequest(this, [this, boardId, trimmed](const FfiCallResult& res) {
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

    const uint64_t reqId = dispatcher.registerRequest(this, [this, boardId](const FfiCallResult& res) {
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

    const uint64_t reqId = dispatcher.registerRequest(this, [this, seq, boardId](const FfiCallResult& res) {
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
    m_nodesVariantDirty = false;
    m_nodesModel.syncFrom({});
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

QVariantList BoardController::nodes() const {
    if (m_nodesVariantDirty) {
        m_nodesVariant = m_nodesModel.toVariantList();
        m_nodesVariantDirty = false;
    }
    return m_nodesVariant;
}

BoardNodeModelRow BoardController::makeModelRow(const BoardNodeItemData& n) const {
    const QPointF wpos = computeWorldPos(n.id);
    const bool isMissing = (n.nodeType == QStringLiteral("image") && n.assetId.isEmpty());
    const bool hasValidAsset = (!isMissing && !n.assetOffline && !n.assetId.isEmpty());
    const QString thumb =
        hasValidAsset ? QStringLiteral("image://miaopic-thumb/asset/") + n.assetId : QString();
    const QString preview =
        hasValidAsset ? QStringLiteral("image://miaopic-preview/asset/") + n.assetId : QString();
    const QString fileUrl = (hasValidAsset && !n.assetAbsPath.isEmpty())
                                ? QUrl::fromLocalFile(n.assetAbsPath).toString()
                                : QString();
    BoardNodeModelRow row;
    row.id = n.id;
    row.parentId = n.parentId;
    row.nodeType = n.nodeType;
    row.assetId = n.assetId;
    row.x = n.x;
    row.y = n.y;
    row.wx = wpos.x();
    row.wy = wpos.y();
    row.width = n.width;
    row.height = n.height;
    row.rotation = n.rotation;
    row.zIndex = n.zIndex;
    row.title = n.cachedTitle;
    row.text = n.cachedText;
    row.fontSize = n.cachedFontSize;
    row.bold = n.cachedBold;
    row.italic = n.cachedItalic;
    row.underline = n.cachedUnderline;
    row.fontWeight = n.cachedFontWeight;
    row.textColor = n.cachedTextColor;
    row.bgColor = n.cachedBgColor;
    row.bgOpacity = n.cachedBgOpacity;
    row.bgRadius = n.cachedBgRadius;
    row.thumbUrl = thumb;
    row.previewUrl = preview;
    row.fileUrl = fileUrl;
    row.ext = n.assetExt.toLower();
    row.naturalWidth = n.naturalWidth;
    row.naturalHeight = n.naturalHeight;
    row.fileName = n.assetFileName;
    row.isOffline = n.assetOffline;
    row.missingAsset = isMissing;
    return row;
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

    QVector<BoardNodeModelRow> rows;
    rows.reserve(static_cast<qsizetype>(m_nodes.size()));
    for (const BoardNodeItemData& n : m_nodes) {
        rows.append(makeModelRow(n));
    }
    m_nodesModel.syncFrom(std::move(rows));
    m_nodesVariantDirty = true;
    emit nodesChanged();
}

void BoardController::patchNodesGeometryInPlace(const QVector<int>& rows) {
    if (rows.isEmpty()) {
        return;
    }
    bool affectsSelectedText = false;
    for (const int row : rows) {
        if (row < 0 || static_cast<size_t>(row) >= m_nodes.size()) {
            continue;
        }
        const BoardNodeItemData& n = m_nodes[static_cast<size_t>(row)];
        const QPointF wpos = computeWorldPos(n.id);
        m_nodesModel.updateRowGeometry(row, n.x, n.y, wpos.x(), wpos.y(), n.width, n.height);
        if (n.nodeType == QStringLiteral("text") && m_selectedIds.contains(n.id)) {
            affectsSelectedText = true;
        }
    }
    m_nodesVariantDirty = true;
    if (affectsSelectedText) {
        emit activeTextStyleChanged();
    }
}

void BoardController::patchNodesStyleInPlace(const QVector<int>& rows) {
    if (rows.isEmpty()) {
        return;
    }
    for (const int row : rows) {
        if (row < 0 || static_cast<size_t>(row) >= m_nodes.size()) {
            continue;
        }
        m_nodesModel.updateRowStyle(row, m_nodes[static_cast<size_t>(row)]);
    }
    m_nodesVariantDirty = true;
    emit activeTextStyleChanged();
}

void BoardController::patchNodeTextInPlace(int row) {
    if (row < 0 || static_cast<size_t>(row) >= m_nodes.size()) {
        return;
    }
    const BoardNodeItemData& n = m_nodes[static_cast<size_t>(row)];
    m_nodesModel.updateRowText(row, n.cachedTitle, n.cachedText);
    m_nodesVariantDirty = true;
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
