#include "controllers/BoardController.h"

#include <QJsonArray>
#include <QJsonObject>
#include <QUrl>
#include <QUuid>

#include <algorithm>
#include <cmath>

#include "controllers/AppShellController.h"
#include "controllers/EngineController.h"
#include "controllers/LibraryController.h"
#include "miaopic_ffi.h"
#include "providers/MediaRegistry.h"

namespace miaopic {

#define BOARD_NODE_ROLES(X)                                          \
    X(NodeIdRole, id, "nodeId", "id")                                \
    X(ParentIdRole, parentId, "parentId", "parentId")                \
    X(NodeTypeRole, nodeType, "nodeType", "nodeType")                \
    X(AssetIdRole, assetId, "assetId", "assetId")                    \
    X(WxRole, wx, "wx", "wx")                                        \
    X(WyRole, wy, "wy", "wy")                                        \
    X(WidthRole, width, "nodeWidth", "width")                        \
    X(HeightRole, height, "nodeHeight", "height")                    \
    X(RotationRole, rotation, "nodeRotation", "rotation")            \
    X(ZIndexRole, zIndex, "zIndex", "zIndex")                        \
    X(TitleRole, title, "title", "title")                            \
    X(TextRole, text, "nodeText", "text")                            \
    X(FontSizeRole, fontSize, "fontSize", "fontSize")                \
    X(BoldRole, bold, "bold", "bold")                                \
    X(ItalicRole, italic, "italic", "italic")                        \
    X(UnderlineRole, underline, "underline", "underline")            \
    X(FontWeightRole, fontWeight, "fontWeight", "fontWeight")        \
    X(TextColorRole, textColor, "textColor", "textColor")            \
    X(BgColorRole, bgColor, "bgColor", "bgColor")                    \
    X(BgOpacityRole, bgOpacity, "bgOpacity", "bgOpacity")            \
    X(BgRadiusRole, bgRadius, "bgRadius", "bgRadius")                \
    X(TextVariantRole, textVariant, "textVariant", "textVariant")    \
    X(TextAlignRole, textAlign, "textAlign", "textAlign")            \
    X(BorderColorRole, borderColor, "borderColor", "borderColor")    \
    X(LockedRole, locked, "locked", "locked")                        \
    X(FlipHRole, flipH, "flipH", "flipH")                            \
    X(FlipVRole, flipV, "flipV", "flipV")                            \
    X(GrayscaleRole, grayscale, "grayscale", "grayscale")            \
    X(CropXRole, cropX, "cropX", "cropX")                            \
    X(CropYRole, cropY, "cropY", "cropY")                            \
    X(CropWRole, cropW, "cropW", "cropW")                            \
    X(CropHRole, cropH, "cropH", "cropH")                            \
    X(HasCropRole, hasCrop, "hasCrop", "hasCrop")                    \
    X(ThumbUrlRole, thumbUrl, "thumbUrl", "thumbUrl")                \
    X(PreviewUrlRole, previewUrl, "previewUrl", "previewUrl")        \
    X(FileUrlRole, fileUrl, "fileUrl", "fileUrl")                    \
    X(ExtRole, ext, "assetExt", "ext")                               \
    X(NaturalWidthRole, naturalWidth, "naturalWidth", "naturalWidth") \
    X(NaturalHeightRole, naturalHeight, "naturalHeight", "naturalHeight") \
    X(FileNameRole, fileName, "fileName", "fileName")                \
    X(IsOfflineRole, isOffline, "isOffline", "isOffline")            \
    X(MissingAssetRole, missingAsset, "missingAsset", "missingAsset")

void BoardNodeItemData::syncPropsCache() {
    const QJsonObject props = JsonUtil::parseObject(propsJson);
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
    const QString rawVariant = props.value(QStringLiteral("variant")).toString();
    if (rawVariant == QStringLiteral("plain") || rawVariant == QStringLiteral("sticky")) {
        cachedTextVariant = rawVariant;
    } else {
        cachedTextVariant = (cachedBgOpacity <= 0.01) ? QStringLiteral("plain") : QStringLiteral("sticky");
    }
    const QString rawAlign = props.value(QStringLiteral("textAlign")).toString();
    cachedTextAlign = (rawAlign == QStringLiteral("center") || rawAlign == QStringLiteral("right"))
                          ? rawAlign
                          : QStringLiteral("left");
    cachedBorderColor = props.value(QStringLiteral("borderColor")).toString();
    cachedLocked = props.value(QStringLiteral("locked")).toBool(false);
    cachedFlipH = props.value(QStringLiteral("flipH")).toBool(false);
    cachedFlipV = props.value(QStringLiteral("flipV")).toBool(false);
    cachedGrayscale = props.value(QStringLiteral("grayscale")).toBool(false);
    cachedCropX = 0.0;
    cachedCropY = 0.0;
    cachedCropW = 1.0;
    cachedCropH = 1.0;
    cachedHasCrop = false;
    if (const QJsonArray crop = props.value(QStringLiteral("crop")).toArray(); crop.size() == 4) {
        const double cx = std::clamp(crop.at(0).toDouble(0.0), 0.0, 0.95);
        const double cy = std::clamp(crop.at(1).toDouble(0.0), 0.0, 0.95);
        const double cw = std::clamp(crop.at(2).toDouble(1.0), 0.05, 1.0 - cx);
        const double ch = std::clamp(crop.at(3).toDouble(1.0), 0.05, 1.0 - cy);
        if (cx > 1e-4 || cy > 1e-4 || cw < 1.0 - 1e-4 || ch < 1.0 - 1e-4) {
            cachedCropX = cx;
            cachedCropY = cy;
            cachedCropW = cw;
            cachedCropH = ch;
            cachedHasCrop = true;
        }
    }
}

QVariantMap BoardNodeModelRow::toVariantMap() const {
    return {
        {QStringLiteral("x"), x},
        {QStringLiteral("y"), y},
#define MAP_FIELD(Role, Field, RoleName, MapKey) {QStringLiteral(MapKey), Field},
        BOARD_NODE_ROLES(MAP_FIELD)
#undef MAP_FIELD
    };
}

BoardNodesModel::BoardNodesModel(QObject* parent) : QAbstractListModel(parent) {}

int BoardNodesModel::rowCount(const QModelIndex& parent) const {
    return parent.isValid() ? 0 : static_cast<int>(m_rows.size());
}

QVariant BoardNodesModel::data(const QModelIndex& index, int role) const {
    if (!index.isValid() || index.row() < 0 || index.row() >= m_rows.size()) return {};
    const BoardNodeModelRow& r = m_rows.at(index.row());
    switch (role) {
        case NodeDataRole:
            return r.toVariantMap();
#define CASE_ROLE(Role, Field, RoleName, MapKey) \
    case Role:                                   \
        return r.Field;
            BOARD_NODE_ROLES(CASE_ROLE)
#undef CASE_ROLE
        default:
            return {};
    }
}

QHash<int, QByteArray> BoardNodesModel::roleNames() const {
    return {
        {NodeDataRole, QByteArrayLiteral("nodeData")},
#define NAME_ROLE(Role, Field, RoleName, MapKey) {Role, QByteArrayLiteral(RoleName)},
        BOARD_NODE_ROLES(NAME_ROLE)
#undef NAME_ROLE
    };
}

void BoardNodesModel::syncFrom(QVector<BoardNodeModelRow> nextRows) {
    auto emitRowDiff = [this](qsizetype rowIdx, const BoardNodeModelRow& newRow) {
        const BoardNodeModelRow& oldRow = m_rows.at(rowIdx);
        if (oldRow == newRow) return;
        QList<int> roles{NodeDataRole};
        roles.reserve(12);
#define DIFF_ROLE(Role, Field, RoleName, MapKey) \
    if (oldRow.Field != newRow.Field) roles.append(Role);
        BOARD_NODE_ROLES(DIFF_ROLE)
#undef DIFF_ROLE
        m_rows[rowIdx] = newRow;
        const QModelIndex idx = index(static_cast<int>(rowIdx), 0);
        emit dataChanged(idx, idx, roles);
    };

    const qsizetype oldN = m_rows.size();
    const qsizetype newN = nextRows.size();

    // 1) 同长度同序快速原地 diff
    if (oldN == newN && std::equal(m_rows.cbegin(), m_rows.cend(), nextRows.cbegin(),
                                   [](const BoardNodeModelRow& a, const BoardNodeModelRow& b) {
                                       return a.id == b.id;
                                   })) {
        for (qsizetype i = 0; i < oldN; ++i) emitRowDiff(i, nextRows.at(i));
        return;
    }

    // 2) 纯增量插入（旧行序列是新行序列的保序子序列）：保留全部已有节点 Delegate 与 GPU 纹理不销毁重建
    if (oldN > 0 && newN > oldN) {
        qsizetype oi = 0;
        for (qsizetype ni = 0; ni < newN && oi < oldN; ++ni) {
            if (m_rows.at(oi).id == nextRows.at(ni).id) ++oi;
        }
        if (oi == oldN) {
            qsizetype cur = 0;
            while (cur < newN) {
                if (cur < m_rows.size() && m_rows.at(cur).id == nextRows.at(cur).id) {
                    emitRowDiff(cur, nextRows.at(cur));
                    ++cur;
                } else {
                    qsizetype endRun = cur + 1;
                    while (endRun < newN &&
                           (cur >= m_rows.size() || m_rows.at(cur).id != nextRows.at(endRun).id)) {
                        ++endRun;
                    }
                    beginInsertRows(QModelIndex(), static_cast<int>(cur),
                                    static_cast<int>(endRun - 1));
                    for (qsizetype k = cur; k < endRun; ++k) m_rows.insert(k, nextRows.at(k));
                    endInsertRows();
                    cur = endRun;
                }
            }
            return;
        }
    }

    // 3) 纯增量删除（新行序列是旧行序列的保序子序列）：精准移除被删行，其余节点零闪烁重建
    if (newN > 0 && newN < oldN) {
        qsizetype ni = 0;
        for (qsizetype oi = 0; oi < oldN && ni < newN; ++oi) {
            if (m_rows.at(oi).id == nextRows.at(ni).id) ++ni;
        }
        if (ni == newN) {
            qsizetype cur = 0;
            while (cur < m_rows.size()) {
                if (cur < newN && m_rows.at(cur).id == nextRows.at(cur).id) {
                    emitRowDiff(cur, nextRows.at(cur));
                    ++cur;
                } else {
                    qsizetype endRun = cur + 1;
                    while (endRun < m_rows.size() &&
                           (cur >= newN || m_rows.at(endRun).id != nextRows.at(cur).id)) {
                        ++endRun;
                    }
                    beginRemoveRows(QModelIndex(), static_cast<int>(cur),
                                    static_cast<int>(endRun - 1));
                    m_rows.remove(cur, endRun - cur);
                    endRemoveRows();
                }
            }
            return;
        }
    }

    // 4) 切换白板或跨节点重排 Z-order：安全回退全量重置
    beginResetModel();
    m_rows = std::move(nextRows);
    endResetModel();
}

template <typename Fn>
void BoardNodesModel::editRowRoles(int row, int reserveCap, Fn&& fn) {
    if (row < 0 || row >= m_rows.size()) return;
    QList<int> roles;
    roles.reserve(reserveCap);
    auto update = [&roles](auto& dst, const auto& val, int role) {
        if (dst != val) {
            dst = val;
            roles.append(role);
        }
    };
    fn(m_rows[row], update);
    if (!roles.isEmpty()) {
        const QModelIndex idx = index(row, 0);
        emit dataChanged(idx, idx, roles);
    }
}

void BoardNodesModel::updateRowGeometry(int row, double x, double y, double wx, double wy, double w,
                                        double h) {
    editRowRoles(row, 5, [&](BoardNodeModelRow& r, auto& update) {
        r.x = x;
        r.y = y;
        update(r.wx, wx, WxRole);
        update(r.wy, wy, WyRole);
        update(r.width, w, WidthRole);
        update(r.height, h, HeightRole);
    });
}

void BoardNodesModel::updateRowStyle(int row, const BoardNodeItemData& n) {
    editRowRoles(row, 13, [&](BoardNodeModelRow& r, auto& update) {
        update(r.fontSize, n.cachedFontSize, FontSizeRole);
        update(r.bold, n.cachedBold, BoldRole);
        update(r.italic, n.cachedItalic, ItalicRole);
        update(r.underline, n.cachedUnderline, UnderlineRole);
        update(r.fontWeight, n.cachedFontWeight, FontWeightRole);
        update(r.textColor, n.cachedTextColor, TextColorRole);
        update(r.bgColor, n.cachedBgColor, BgColorRole);
        update(r.bgOpacity, n.cachedBgOpacity, BgOpacityRole);
        update(r.bgRadius, n.cachedBgRadius, BgRadiusRole);
        update(r.textVariant, n.cachedTextVariant, TextVariantRole);
        update(r.textAlign, n.cachedTextAlign, TextAlignRole);
        update(r.borderColor, n.cachedBorderColor, BorderColorRole);
    });
}

void BoardNodesModel::updateRowVisualProps(int row, const BoardNodeItemData& n,
                                           bool effectiveLocked) {
    editRowRoles(row, 14, [&](BoardNodeModelRow& r, auto& update) {
        update(r.rotation, n.rotation, RotationRole);
        update(r.bgColor, n.cachedBgColor, BgColorRole);
        update(r.bgOpacity, n.cachedBgOpacity, BgOpacityRole);
        update(r.textVariant, n.cachedTextVariant, TextVariantRole);
        update(r.textAlign, n.cachedTextAlign, TextAlignRole);
        update(r.borderColor, n.cachedBorderColor, BorderColorRole);
        update(r.locked, effectiveLocked, LockedRole);
        update(r.flipH, n.cachedFlipH, FlipHRole);
        update(r.flipV, n.cachedFlipV, FlipVRole);
        update(r.grayscale, n.cachedGrayscale, GrayscaleRole);
        update(r.cropX, n.cachedCropX, CropXRole);
        update(r.cropY, n.cachedCropY, CropYRole);
        update(r.cropW, n.cachedCropW, CropWRole);
        update(r.cropH, n.cachedCropH, CropHRole);
        update(r.hasCrop, n.cachedHasCrop, HasCropRole);
    });
}

void BoardNodesModel::updateRowText(int row, const QString& title, const QString& text) {
    editRowRoles(row, 2, [&](BoardNodeModelRow& r, auto& update) {
        update(r.title, title, TitleRole);
        update(r.text, text, TextRole);
    });
}

QVariantList BoardNodesModel::toVariantList() const {
    QVariantList out;
    out.reserve(m_rows.size());
    for (const BoardNodeModelRow& r : m_rows) out.append(r.toVariantMap());
    return out;
}

QVariantMap BoardNodesModel::rowVariantMap(int row) const {
    return (row >= 0 && row < m_rows.size()) ? m_rows.at(row).toVariantMap() : QVariantMap{};
}

#undef BOARD_NODE_ROLES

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

void BoardController::initialize(EngineController* engineCtrl, LibraryController* libraryCtrl,
                                 MediaRegistry* mediaRegistry, AppShellController* shellCtrl) {
    m_engineCtrl = engineCtrl;
    m_libraryCtrl = libraryCtrl;
    m_mediaRegistry = mediaRegistry;
    m_shellCtrl = shellCtrl;
    if (m_libraryCtrl != nullptr) {
        connect(m_libraryCtrl, &LibraryController::libraryAboutToSwitch, this, [this]() {
            if (m_boardOpen) {
                closeBoard();
            } else {
                ++m_loadSeq;
            }
            ++m_reverseRefSeq;
            clearReverseRefBoards();
        });
    }
}

void BoardController::createBoard(const QString& name, const QString& bgStyle,
                                  bool openAfterCreate) {
    const QString trimmed = name.trimmed();
    if (trimmed.isEmpty() || !ensureWritable(QStringLiteral("createBoard"))) {
        emit boardCreateFailed(trimmed);
        return;
    }
    const uint64_t epoch = m_libraryCtrl->libraryEpoch();
    FfiAsync::dispatchOrFail(
        m_engineCtrl->engineHandle(), m_engineCtrl->dispatcher(), this, miaopic_board_create_async,
        [this, epoch, trimmed, openAfterCreate](const FfiCallResult& res) {
            if (m_libraryCtrl == nullptr || m_libraryCtrl->libraryEpoch() != epoch) return;
            if (!res.isOk()) {
                showToast(QStringLiteral("创建白板失败：") + res.message, QStringLiteral("error"));
                emit boardCreateFailed(trimmed);
                return;
            }
            const QString id = JsonUtil::parseObject(res.payloadJsonUtf8)
                                   .value(QStringLiteral("id"))
                                   .toString();
            showToast(QStringLiteral("已创建白板「%1」").arg(trimmed), QStringLiteral("ok"));
            m_libraryCtrl->notifyDataMutated();
            emit boardCreated(id, trimmed);
            if (openAfterCreate && !id.isEmpty()) openBoard(id);
        },
        [this, trimmed](const FfiCallResult&) { emit boardCreateFailed(trimmed); },
        m_libraryCtrl->currentDbPath().toUtf8().constData(), trimmed.toUtf8().constData(), nullptr,
        FfiAsync::cStrOrNull(bgStyle.toUtf8()));
}

void BoardController::renameBoard(const QString& boardId, const QString& newName) {
    const QString trimmed = newName.trimmed();
    if (boardId.isEmpty() || trimmed.isEmpty() || !ensureWritable(QStringLiteral("renameBoard"))) {
        return;
    }
    const uint64_t epoch = m_libraryCtrl->libraryEpoch();
    FfiAsync::dispatchJson(
        m_engineCtrl->engineHandle(), m_engineCtrl->dispatcher(), this, miaopic_board_rename_async,
        [this, epoch]() { return m_libraryCtrl != nullptr && m_libraryCtrl->libraryEpoch() == epoch; },
        [this, boardId, trimmed](const QJsonObject&) {
            if (m_boardId == boardId) {
                m_boardName = trimmed;
                emit boardStateChanged();
            }
            showToast(QStringLiteral("白板已重命名为「%1」").arg(trimmed), QStringLiteral("ok"));
            m_libraryCtrl->notifyDataMutated();
        },
        [this](const FfiCallResult& res) {
            showToast(QStringLiteral("重命名白板失败：") + res.message, QStringLiteral("error"));
        },
        m_libraryCtrl->currentDbPath().toUtf8().constData(), boardId.toUtf8().constData(),
        trimmed.toUtf8().constData());
}

void BoardController::deleteBoard(const QString& boardId) {
    if (boardId.isEmpty() || !ensureWritable(QStringLiteral("deleteBoard"))) return;
    const uint64_t epoch = m_libraryCtrl->libraryEpoch();
    FfiAsync::dispatchJson(
        m_engineCtrl->engineHandle(), m_engineCtrl->dispatcher(), this, miaopic_board_delete_async,
        [this, epoch]() { return m_libraryCtrl != nullptr && m_libraryCtrl->libraryEpoch() == epoch; },
        [this, boardId](const QJsonObject&) {
            if (m_boardId == boardId) closeBoard();
            showToast(QStringLiteral("已删除白板"), QStringLiteral("info"));
            m_libraryCtrl->notifyDataMutated();
        },
        [this](const FfiCallResult& res) {
            showToast(QStringLiteral("删除白板失败：") + res.message, QStringLiteral("error"));
        },
        m_libraryCtrl->currentDbPath().toUtf8().constData(), boardId.toUtf8().constData());
}

void BoardController::openBoard(const QString& boardId) {
    if (boardId.isEmpty() || m_engineCtrl == nullptr || !m_engineCtrl->engineHandle().isValid() ||
        m_libraryCtrl == nullptr || !m_libraryCtrl->libraryOpen()) {
        return;
    }
    if (m_boardOpen && m_boardId != boardId) flushDirtyPatchSync();
    m_patchPending = false;

    const uint64_t seq = ++m_loadSeq;
    const uint64_t epoch = m_libraryCtrl->libraryEpoch();
    const QString targetDbPath = m_libraryCtrl->currentDbPath();

    FfiAsync::dispatchJson(
        m_engineCtrl->engineHandle(), m_engineCtrl->dispatcher(), this, miaopic_board_load_async,
        [this, seq, epoch]() {
            return seq == m_loadSeq && m_libraryCtrl != nullptr &&
                   m_libraryCtrl->libraryEpoch() == epoch;
        },
        [this, epoch, targetDbPath, boardId](const QJsonObject& root) {
            const QJsonObject b = root.value(QStringLiteral("board")).toObject();
            const QJsonObject vp = b.value(QStringLiteral("viewport")).toObject();

            m_boardOpen = true;
            m_boardId = b.value(QStringLiteral("id")).toString(boardId);
            m_boardDbPath = targetDbPath;
            m_boardLibraryEpoch = epoch;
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

            resetSessionTracking();
            rebuildNodeIndex();
            registerNodeAssets();
            rebuildNodesVariant();
            emit boardStateChanged();
            emit viewportChanged();
            emit selectionChanged();
            emit historyChanged();
            emit boardLoaded(m_boardId);
        },
        [this](const FfiCallResult& res) {
            showToast(QStringLiteral("加载白板失败：") + res.message, QStringLiteral("error"));
        },
        targetDbPath.toUtf8().constData(), boardId.toUtf8().constData());
}

void BoardController::resetSessionTracking() {
    m_selectedIds.clear();
    m_dirty.clear();
    m_transformBefore.clear();
    m_styleBefore.clear();
    m_undoStack.clear();
    m_redoStack.clear();
}

void BoardController::closeBoard() {
    ++m_loadSeq;
    if (m_boardOpen) flushDirtyPatchSync();
    m_dirtyFlushTimer.stop();
    m_patchPending = false;
    m_boardOpen = false;
    m_boardId.clear();
    m_boardDbPath.clear();
    m_boardLibraryEpoch = 0;
    m_boardName.clear();
    m_nodes.clear();
    m_nodeIndexById.clear();
    m_nodesVariant.clear();
    m_nodesVariantDirty = false;
    m_nodesModel.syncFrom({});
    resetSessionTracking();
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
    return BoardNodeModelRow{
        n.id,
        n.parentId,
        n.nodeType,
        n.assetId,
        n.x,
        n.y,
        wpos.x(),
        wpos.y(),
        n.width,
        n.height,
        n.rotation,
        n.zIndex,
        n.cachedTitle,
        n.cachedText,
        n.cachedFontSize,
        n.cachedBold,
        n.cachedItalic,
        n.cachedUnderline,
        n.cachedFontWeight,
        n.cachedTextColor,
        n.cachedBgColor,
        n.cachedBgOpacity,
        n.cachedBgRadius,
        n.cachedTextVariant,
        n.cachedTextAlign,
        n.cachedBorderColor,
        isNodeEffectivelyLocked(n.id),
        n.cachedFlipH,
        n.cachedFlipV,
        n.cachedGrayscale,
        n.cachedCropX,
        n.cachedCropY,
        n.cachedCropW,
        n.cachedCropH,
        n.cachedHasCrop,
        hasValidAsset ? QStringLiteral("image://miaopic-thumb/asset/") + n.assetId : QString(),
        hasValidAsset ? QStringLiteral("image://miaopic-preview/asset/") + n.assetId : QString(),
        (hasValidAsset && !n.assetAbsPath.isEmpty()) ? QUrl::fromLocalFile(n.assetAbsPath).toString()
                                                     : QString(),
        n.assetExt.toLower(),
        n.naturalWidth,
        n.naturalHeight,
        n.assetFileName,
        n.assetOffline,
        isMissing,
    };
}

void BoardController::rebuildNodesVariant() {
    std::sort(m_nodes.begin(), m_nodes.end(),
              [](const BoardNodeItemData& a, const BoardNodeItemData& b) {
                  const bool af = (a.nodeType == QStringLiteral("frame"));
                  const bool bf = (b.nodeType == QStringLiteral("frame"));
                  if (af != bf) return af;
                  return a.zIndex != b.zIndex ? a.zIndex < b.zIndex : a.id < b.id;
              });
    rebuildNodeIndex();

    QVector<BoardNodeModelRow> rows;
    rows.reserve(static_cast<qsizetype>(m_nodes.size()));
    for (const BoardNodeItemData& n : m_nodes) rows.append(makeModelRow(n));
    m_nodesModel.syncFrom(std::move(rows));
    m_nodesVariantDirty = true;
    emit nodesChanged();
}

void BoardController::patchNodesGeometryInPlace(const QVector<int>& rows) {
    if (rows.isEmpty()) return;
    bool affectsSelectedText = false;
    for (const int row : rows) {
        if (row < 0 || static_cast<size_t>(row) >= m_nodes.size()) continue;
        const BoardNodeItemData& n = m_nodes[static_cast<size_t>(row)];
        const QPointF wpos = computeWorldPos(n.id);
        m_nodesModel.updateRowGeometry(row, n.x, n.y, wpos.x(), wpos.y(), n.width, n.height);
        if (n.nodeType == QStringLiteral("text") && m_selectedIds.contains(n.id)) {
            affectsSelectedText = true;
        }
    }
    m_nodesVariantDirty = true;
    if (affectsSelectedText) emit activeTextStyleChanged();
}

void BoardController::patchNodesStyleInPlace(const QVector<int>& rows) {
    if (rows.isEmpty()) return;
    for (const int row : rows) {
        if (row >= 0 && static_cast<size_t>(row) < m_nodes.size()) {
            m_nodesModel.updateRowStyle(row, m_nodes[static_cast<size_t>(row)]);
        }
    }
    m_nodesVariantDirty = true;
    emit activeTextStyleChanged();
}

void BoardController::patchNodesVisualPropsInPlace(const QVector<int>& rows) {
    if (rows.isEmpty()) return;
    for (const int row : rows) {
        if (row >= 0 && static_cast<size_t>(row) < m_nodes.size()) {
            const BoardNodeItemData& n = m_nodes[static_cast<size_t>(row)];
            m_nodesModel.updateRowVisualProps(row, n, isNodeEffectivelyLocked(n.id));
        }
    }
    m_nodesVariantDirty = true;
    emit activeTextStyleChanged();
}

void BoardController::patchNodeTextInPlace(int row) {
    if (row < 0 || static_cast<size_t>(row) >= m_nodes.size()) return;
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
    for (QString cur = nodeId; !cur.isEmpty() && !visited.contains(cur);) {
        visited.insert(cur);
        const int idx = findNodeIndex(cur);
        if (idx < 0) break;
        const BoardNodeItemData& n = m_nodes[static_cast<size_t>(idx)];
        wx += n.x;
        wy += n.y;
        cur = n.parentId;
    }
    return QPointF(wx, wy);
}

int BoardController::findNodeIndex(const QString& nodeId) const {
    if (const auto it = m_nodeIndexById.constFind(nodeId); it != m_nodeIndexById.constEnd()) {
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

bool BoardController::canEditInMemory() const {
    return m_boardOpen && m_libraryCtrl != nullptr && m_libraryCtrl->libraryOpen() &&
           !m_libraryCtrl->readOnly();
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
    if (m_shellCtrl != nullptr) m_shellCtrl->showToast(msg, tone);
}

}  // namespace miaopic
