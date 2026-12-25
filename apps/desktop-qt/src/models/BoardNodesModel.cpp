#include "models/BoardNodesModel.h"

#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>

#include <algorithm>
#include <utility>

namespace miaopic {

#define BOARD_NODE_ROLES(X)                                              \
    X(NodeIdRole, id, "nodeId", "id")                                    \
    X(ParentIdRole, parentId, "parentId", "parentId")                    \
    X(NodeTypeRole, nodeType, "nodeType", "nodeType")                    \
    X(AssetIdRole, assetId, "assetId", "assetId")                        \
    X(WxRole, wx, "wx", "wx")                                            \
    X(WyRole, wy, "wy", "wy")                                            \
    X(WidthRole, width, "nodeWidth", "width")                            \
    X(HeightRole, height, "nodeHeight", "height")                        \
    X(RotationRole, rotation, "nodeRotation", "rotation")                \
    X(ZIndexRole, zIndex, "zIndex", "zIndex")                            \
    X(TitleRole, title, "title", "title")                                \
    X(TextRole, text, "nodeText", "text")                                \
    X(FontSizeRole, fontSize, "fontSize", "fontSize")                    \
    X(BoldRole, bold, "bold", "bold")                                    \
    X(ItalicRole, italic, "italic", "italic")                            \
    X(UnderlineRole, underline, "underline", "underline")                \
    X(FontWeightRole, fontWeight, "fontWeight", "fontWeight")            \
    X(TextColorRole, textColor, "textColor", "textColor")                \
    X(BgColorRole, bgColor, "bgColor", "bgColor")                        \
    X(BgOpacityRole, bgOpacity, "bgOpacity", "bgOpacity")                \
    X(BgRadiusRole, bgRadius, "bgRadius", "bgRadius")                    \
    X(TextVariantRole, textVariant, "textVariant", "textVariant")        \
    X(TextAlignRole, textAlign, "textAlign", "textAlign")                \
    X(BorderColorRole, borderColor, "borderColor", "borderColor")        \
    X(LockedRole, locked, "locked", "locked")                            \
    X(FlipHRole, flipH, "flipH", "flipH")                                \
    X(FlipVRole, flipV, "flipV", "flipV")                                \
    X(GrayscaleRole, grayscale, "grayscale", "grayscale")                \
    X(CropXRole, cropX, "cropX", "cropX")                                \
    X(CropYRole, cropY, "cropY", "cropY")                                \
    X(CropWRole, cropW, "cropW", "cropW")                                \
    X(CropHRole, cropH, "cropH", "cropH")                                \
    X(HasCropRole, hasCrop, "hasCrop", "hasCrop")                        \
    X(ThumbUrlRole, thumbUrl, "thumbUrl", "thumbUrl")                    \
    X(PreviewUrlRole, previewUrl, "previewUrl", "previewUrl")            \
    X(FileUrlRole, fileUrl, "fileUrl", "fileUrl")                        \
    X(ExtRole, ext, "assetExt", "ext")                                   \
    X(NaturalWidthRole, naturalWidth, "naturalWidth", "naturalWidth")    \
    X(NaturalHeightRole, naturalHeight, "naturalHeight", "naturalHeight") \
    X(FileNameRole, fileName, "fileName", "fileName")                    \
    X(IsOfflineRole, isOffline, "isOffline", "isOffline")                \
    X(MissingAssetRole, missingAsset, "missingAsset", "missingAsset")    \
    X(IsSelectedRole, isSelected, "isSelected", "isSelected")

void BoardNodeItemData::syncPropsCache() {
    const QJsonDocument doc = QJsonDocument::fromJson(propsJson.toUtf8());
    const QJsonObject props = doc.isObject() ? doc.object() : QJsonObject{};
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
        cachedTextVariant =
            (cachedBgOpacity <= 0.01) ? QStringLiteral("plain") : QStringLiteral("sticky");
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
    static const QHash<int, QByteArray> kRoles = {
#define NAME_ROLE(Role, Field, RoleName, MapKey) {Role, QByteArrayLiteral(RoleName)},
        BOARD_NODE_ROLES(NAME_ROLE)
#undef NAME_ROLE
    };
    return kRoles;
}

void BoardNodesModel::setSelectedNodeIds(const QSet<QString>& selectedIds) {
    if (m_selectedIds == selectedIds) return;
    m_selectedIds = selectedIds;
    for (qsizetype i = 0; i < m_rows.size(); ++i) {
        const bool nextSel = m_selectedIds.contains(m_rows.at(i).id);
        if (m_rows.at(i).isSelected != nextSel) {
            m_rows[i].isSelected = nextSel;
            const QModelIndex idx = index(static_cast<int>(i), 0);
            emit dataChanged(idx, idx, {IsSelectedRole});
        }
    }
}

void BoardNodesModel::syncFrom(QVector<BoardNodeModelRow> nextRows) {
    if (nextRows.isEmpty()) {
        m_selectedIds.clear();
    } else {
        for (BoardNodeModelRow& row : nextRows) {
            row.isSelected = m_selectedIds.contains(row.id);
        }
    }

    auto emitRowDiff = [this](qsizetype rowIdx, const BoardNodeModelRow& newRow) {
        const BoardNodeModelRow& oldRow = m_rows.at(rowIdx);
        if (oldRow == newRow) return;
        QList<int> roles;
        roles.reserve(12);
#define DIFF_ROLE(Role, Field, RoleName, MapKey) \
    if (oldRow.Field != newRow.Field) roles.append(Role);
        BOARD_NODE_ROLES(DIFF_ROLE)
#undef DIFF_ROLE
        m_rows[rowIdx] = newRow;
        if (!roles.isEmpty()) {
            const QModelIndex idx = index(static_cast<int>(rowIdx), 0);
            emit dataChanged(idx, idx, roles);
        }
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

    // 2) 同节点集 Z-order 重排（置顶/置底/上移/下移/多选批量重排）：走增量 beginMoveRows 零 delegate 销毁闪烁
    if (oldN > 0 && oldN == newN) {
        QSet<QString> oldIdSet;
        oldIdSet.reserve(oldN);
        bool uniqueOld = true;
        for (const BoardNodeModelRow& r : m_rows) {
            if (oldIdSet.contains(r.id)) {
                uniqueOld = false;
                break;
            }
            oldIdSet.insert(r.id);
        }
        bool sameIdSet = uniqueOld;
        if (sameIdSet) {
            QSet<QString> seenNew;
            seenNew.reserve(newN);
            for (const BoardNodeModelRow& r : nextRows) {
                if (!oldIdSet.contains(r.id) || seenNew.contains(r.id)) {
                    sameIdSet = false;
                    break;
                }
                seenNew.insert(r.id);
            }
        }
        if (sameIdSet) {
            qsizetype lo = 0;
            while (lo < newN && m_rows.at(lo).id == nextRows.at(lo).id) ++lo;
            qsizetype hi = newN - 1;
            while (hi > lo && m_rows.at(hi).id == nextRows.at(hi).id) --hi;

            auto idsMatchRange = [this, &nextRows](qsizetype oldStart, qsizetype newStart,
                                                   qsizetype len) {
                for (qsizetype k = 0; k < len; ++k) {
                    if (m_rows.at(oldStart + k).id != nextRows.at(newStart + k).id) return false;
                }
                return true;
            };

            if (lo < hi && m_rows.at(lo).id == nextRows.at(hi).id &&
                idsMatchRange(lo + 1, lo, hi - lo)) {
                // 单节点向后移动（置顶 / 上移一层）
                beginMoveRows(QModelIndex(), static_cast<int>(lo), static_cast<int>(lo),
                              QModelIndex(), static_cast<int>(hi + 1));
                std::rotate(m_rows.begin() + lo, m_rows.begin() + lo + 1, m_rows.begin() + hi + 1);
                endMoveRows();
            } else if (lo < hi && m_rows.at(hi).id == nextRows.at(lo).id &&
                       idsMatchRange(lo, lo + 1, hi - lo)) {
                // 单节点向前移动（置底 / 下移一层）
                beginMoveRows(QModelIndex(), static_cast<int>(hi), static_cast<int>(hi),
                              QModelIndex(), static_cast<int>(lo));
                std::rotate(m_rows.begin() + lo, m_rows.begin() + hi, m_rows.begin() + hi + 1);
                endMoveRows();
            } else {
                // 多节点 Z-order 批量重排：按连续块向前归位（destinationChild 恒 < sourceFirst）
                qsizetype target = lo;
                while (target <= hi) {
                    if (m_rows.at(target).id == nextRows.at(target).id) {
                        ++target;
                        continue;
                    }
                    qsizetype cur = target + 1;
                    while (cur <= hi && m_rows.at(cur).id != nextRows.at(target).id) ++cur;
                    if (cur > hi) break;
                    qsizetype runLen = 1;
                    while (cur + runLen <= hi && target + runLen <= hi &&
                           m_rows.at(cur + runLen).id == nextRows.at(target + runLen).id) {
                        ++runLen;
                    }
                    beginMoveRows(QModelIndex(), static_cast<int>(cur),
                                  static_cast<int>(cur + runLen - 1), QModelIndex(),
                                  static_cast<int>(target));
                    std::rotate(m_rows.begin() + target, m_rows.begin() + cur,
                                m_rows.begin() + cur + runLen);
                    endMoveRows();
                    target += runLen;
                }
            }
            for (qsizetype i = 0; i < newN; ++i) emitRowDiff(i, nextRows.at(i));
            return;
        }
    }

    // 3) 纯增量插入（旧行序列是新行序列的保序子序列）：O(N) 拼接并保留全部已有节点 Delegate 与 GPU 纹理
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
                    const qsizetype runLen = endRun - cur;
                    beginInsertRows(QModelIndex(), static_cast<int>(cur),
                                    static_cast<int>(endRun - 1));
                    if (cur == m_rows.size()) {
                        m_rows.reserve(m_rows.size() + runLen);
                        for (qsizetype k = cur; k < endRun; ++k) m_rows.append(nextRows.at(k));
                    } else {
                        QVector<BoardNodeModelRow> updated;
                        updated.reserve(m_rows.size() + runLen);
                        for (qsizetype k = 0; k < cur; ++k) updated.append(std::move(m_rows[k]));
                        for (qsizetype k = cur; k < endRun; ++k) updated.append(nextRows.at(k));
                        for (qsizetype k = cur; k < m_rows.size(); ++k) {
                            updated.append(std::move(m_rows[k]));
                        }
                        m_rows = std::move(updated);
                    }
                    endInsertRows();
                    cur = endRun;
                }
            }
            return;
        }
    }

    // 4) 纯增量删除（新行序列是旧行序列的保序子序列）：精准移除被删行，其余节点零闪烁重建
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

    // 5) 切换白板或跨节点混合增删重排：安全回退全量重置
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
    editRowRoles(row, 15, [&](BoardNodeModelRow& r, auto& update) {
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

}  // namespace miaopic
