#include "controllers/BoardController.h"

#include <QJsonDocument>
#include <QJsonObject>

#include <algorithm>
#include <cmath>
#include <optional>

namespace miaopic {

namespace {

bool isHexDigit(QChar c) {
    const ushort u = c.unicode();
    return (u >= '0' && u <= '9') || (u >= 'a' && u <= 'f') || (u >= 'A' && u <= 'F');
}

/// 校验并规范化 `#RRGGBB` 颜色字符串；空字符串表示恢复主题默认；非法字符串返回 std::nullopt。
std::optional<QString> normalizeHexColor(const QString& raw) {
    QString s = raw.trimmed();
    if (s.isEmpty()) {
        return QString();
    }
    if (s.startsWith(QLatin1Char('#'))) {
        s = s.mid(1);
    }
    if (s.size() == 3) {
        if (!isHexDigit(s[0]) || !isHexDigit(s[1]) || !isHexDigit(s[2])) {
            return std::nullopt;
        }
        QString expanded;
        expanded.reserve(7);
        expanded.append(QLatin1Char('#'));
        for (int i = 0; i < 3; ++i) {
            const QChar ch = s[i].toUpper();
            expanded.append(ch);
            expanded.append(ch);
        }
        return expanded;
    }
    if (s.size() != 6) {
        return std::nullopt;
    }
    for (const QChar ch : s) {
        if (!isHexDigit(ch)) {
            return std::nullopt;
        }
    }
    return QLatin1Char('#') + s.toUpper();
}

}  // namespace

QVariantMap BoardController::nodeById(const QString& nodeId) const {
    if (nodeId.isEmpty()) return {};
    const int idx = findNodeIndex(nodeId);
    if (idx >= 0) {
        return m_nodesModel.rowVariantMap(idx);
    }
    return {};
}

QStringList BoardController::selectedTextNodeIds() const {
    QStringList out;
    for (const QString& id : m_selectedIds) {
        const int idx = findNodeIndex(id);
        if (idx >= 0 && m_nodes[static_cast<size_t>(idx)].nodeType == QStringLiteral("text")) {
            out.append(id);
        }
    }
    return out;
}

bool BoardController::hasSelectedTextNode() const {
    return activeSelectedTextNode() != nullptr;
}

const BoardNodeItemData* BoardController::activeSelectedTextNode() const {
    for (const QString& id : m_selectedIds) {
        const int idx = findNodeIndex(id);
        if (idx >= 0 && m_nodes[static_cast<size_t>(idx)].nodeType == QStringLiteral("text")) {
            return &m_nodes[static_cast<size_t>(idx)];
        }
    }
    return nullptr;
}

QRectF BoardController::selectedTextWorldRect() const {
    bool hasAny = false;
    double minX = 0.0;
    double minY = 0.0;
    double maxX = 0.0;
    double maxY = 0.0;
    for (const QString& id : m_selectedIds) {
        const int idx = findNodeIndex(id);
        if (idx < 0) continue;
        const BoardNodeItemData& n = m_nodes[static_cast<size_t>(idx)];
        if (n.nodeType != QStringLiteral("text")) continue;
        const QPointF wp = computeWorldPos(n.id);
        if (!hasAny) {
            minX = wp.x();
            minY = wp.y();
            maxX = wp.x() + n.width;
            maxY = wp.y() + n.height;
            hasAny = true;
        } else {
            minX = std::min(minX, wp.x());
            minY = std::min(minY, wp.y());
            maxX = std::max(maxX, wp.x() + n.width);
            maxY = std::max(maxY, wp.y() + n.height);
        }
    }
    return hasAny ? QRectF(minX, minY, std::max(1.0, maxX - minX), std::max(1.0, maxY - minY))
                  : QRectF();
}

QString BoardController::activeTextNodeId() const {
    const BoardNodeItemData* n = activeSelectedTextNode();
    return n != nullptr ? n->id : QString();
}

int BoardController::activeTextFontSize() const {
    const BoardNodeItemData* n = activeSelectedTextNode();
    if (n == nullptr) return 14;
    return static_cast<int>(std::round(n->cachedFontSize));
}

bool BoardController::activeTextBold() const {
    const BoardNodeItemData* n = activeSelectedTextNode();
    if (n == nullptr) return false;
    return n->cachedBold || n->cachedFontWeight >= 700;
}

bool BoardController::activeTextItalic() const {
    const BoardNodeItemData* n = activeSelectedTextNode();
    return n != nullptr && n->cachedItalic;
}

bool BoardController::activeTextUnderline() const {
    const BoardNodeItemData* n = activeSelectedTextNode();
    return n != nullptr && n->cachedUnderline;
}

int BoardController::activeTextFontWeight() const {
    const BoardNodeItemData* n = activeSelectedTextNode();
    if (n == nullptr) return 400;
    if (n->cachedFontWeight > 0) return n->cachedFontWeight;
    return n->cachedBold ? 700 : 400;
}

QString BoardController::activeTextColor() const {
    const BoardNodeItemData* n = activeSelectedTextNode();
    return n != nullptr ? n->cachedTextColor : QString();
}

QString BoardController::activeTextBgColor() const {
    const BoardNodeItemData* n = activeSelectedTextNode();
    return n != nullptr ? n->cachedBgColor : QString();
}

int BoardController::activeTextBgOpacityPercent() const {
    const BoardNodeItemData* n = activeSelectedTextNode();
    if (n == nullptr) return 100;
    return static_cast<int>(std::round(n->cachedBgOpacity * 100.0));
}

int BoardController::activeTextBgRadius() const {
    const BoardNodeItemData* n = activeSelectedTextNode();
    if (n == nullptr) return 8;
    return static_cast<int>(std::round(n->cachedBgRadius));
}

bool BoardController::applyTextStylePatchInMemory(const QStringList& nodeIds,
                                                  const QVariantMap& stylePatch) {
    if (!m_boardOpen || nodeIds.isEmpty() || stylePatch.isEmpty()) {
        return false;
    }

    bool anyChanged = false;
    QSet<QString> seen;
    for (const QString& id : nodeIds) {
        if (id.isEmpty() || seen.contains(id)) continue;
        seen.insert(id);

        const int idx = findNodeIndex(id);
        if (idx < 0) continue;
        BoardNodeItemData& n = m_nodes[static_cast<size_t>(idx)];
        if (n.nodeType != QStringLiteral("text")) continue;

        QJsonObject obj = QJsonDocument::fromJson(n.propsJson.toUtf8()).object();

        if (stylePatch.contains(QStringLiteral("fontSize"))) {
            bool ok = false;
            const double val = stylePatch.value(QStringLiteral("fontSize")).toDouble(&ok);
            if (ok && std::isfinite(val)) {
                obj.insert(QStringLiteral("fontSize"), std::round(std::clamp(val, 8.0, 200.0)));
            }
        }
        if (stylePatch.contains(QStringLiteral("bold"))) {
            obj.insert(QStringLiteral("bold"), stylePatch.value(QStringLiteral("bold")).toBool());
        }
        if (stylePatch.contains(QStringLiteral("italic"))) {
            obj.insert(QStringLiteral("italic"), stylePatch.value(QStringLiteral("italic")).toBool());
        }
        if (stylePatch.contains(QStringLiteral("underline"))) {
            obj.insert(QStringLiteral("underline"), stylePatch.value(QStringLiteral("underline")).toBool());
        }
        if (stylePatch.contains(QStringLiteral("fontWeight"))) {
            bool ok = false;
            const int w = stylePatch.value(QStringLiteral("fontWeight")).toInt(&ok);
            if (ok) {
                if (w <= 0) {
                    obj.remove(QStringLiteral("fontWeight"));
                } else {
                    obj.insert(QStringLiteral("fontWeight"), std::clamp(w, 100, 900));
                }
            }
        }
        if (stylePatch.contains(QStringLiteral("textColor"))) {
            const auto norm = normalizeHexColor(stylePatch.value(QStringLiteral("textColor")).toString());
            if (norm.has_value()) {
                if (norm->isEmpty()) {
                    obj.remove(QStringLiteral("textColor"));
                } else {
                    obj.insert(QStringLiteral("textColor"), *norm);
                }
            }
        }
        if (stylePatch.contains(QStringLiteral("bgColor"))) {
            const auto norm = normalizeHexColor(stylePatch.value(QStringLiteral("bgColor")).toString());
            if (norm.has_value()) {
                if (norm->isEmpty()) {
                    obj.remove(QStringLiteral("bgColor"));
                } else {
                    obj.insert(QStringLiteral("bgColor"), *norm);
                }
            }
        }
        if (stylePatch.contains(QStringLiteral("bgOpacity"))) {
            bool ok = false;
            const double op = stylePatch.value(QStringLiteral("bgOpacity")).toDouble(&ok);
            if (ok && std::isfinite(op)) {
                const double rounded = std::round(std::clamp(op, 0.0, 1.0) * 100.0) / 100.0;
                obj.insert(QStringLiteral("bgOpacity"), rounded);
            }
        }
        if (stylePatch.contains(QStringLiteral("bgRadius"))) {
            bool ok = false;
            const double rad = stylePatch.value(QStringLiteral("bgRadius")).toDouble(&ok);
            if (ok && std::isfinite(rad)) {
                obj.insert(QStringLiteral("bgRadius"), std::round(std::clamp(rad, 0.0, 64.0)));
            }
        }

        const QString nextJson = QString::fromUtf8(QJsonDocument(obj).toJson(QJsonDocument::Compact));
        if (nextJson != n.propsJson) {
            n.propsJson = nextJson;
            n.syncPropsCache();
            markDirtyUpsert(n.id);
            anyChanged = true;
        }
    }
    return anyChanged;
}

void BoardController::beginStyleEdit(const QStringList& nodeIds) {
    if (!m_boardOpen || nodeIds.isEmpty() || !ensureWritable(QStringLiteral("beginStyleEdit"))) {
        return;
    }
    if (!m_styleBefore.isEmpty()) {
        commitStyleEdit();
    }
    for (const QString& id : nodeIds) {
        const int idx = findNodeIndex(id);
        if (idx < 0) continue;
        const BoardNodeItemData& n = m_nodes[static_cast<size_t>(idx)];
        if (n.nodeType == QStringLiteral("text")) {
            m_styleBefore.insert(id, n);
        }
    }
}

void BoardController::previewTextStyle(const QStringList& nodeIds, const QVariantMap& stylePatch) {
    if (!m_boardOpen || nodeIds.isEmpty() || !ensureWritable(QStringLiteral("previewTextStyle"))) {
        return;
    }
    if (m_styleBefore.isEmpty()) {
        beginStyleEdit(nodeIds);
    }
    if (applyTextStylePatchInMemory(nodeIds, stylePatch)) {
        QVector<int> affected;
        affected.reserve(nodeIds.size());
        for (const QString& id : nodeIds) {
            const int idx = findNodeIndex(id);
            if (idx >= 0 && !affected.contains(idx)) affected.append(idx);
        }
        patchNodesStyleInPlace(affected);
        scheduleDirtyFlush();
    }
}

void BoardController::commitStyleEdit() {
    if (m_styleBefore.isEmpty()) {
        return;
    }
    BoardUndoEntry u;
    bool anyChanged = false;
    for (auto it = m_styleBefore.cbegin(); it != m_styleBefore.cend(); ++it) {
        const int idx = findNodeIndex(it.key());
        if (idx < 0) continue;
        const BoardNodeItemData& after = m_nodes[static_cast<size_t>(idx)];
        const BoardNodeItemData& before = it.value();
        if (after.propsJson != before.propsJson) {
            u.beforeNodes.insert(it.key(), before);
            u.afterNodes.insert(it.key(), after);
            anyChanged = true;
        }
    }
    m_styleBefore.clear();
    if (anyChanged) {
        pushUndo(std::move(u));
        flushDirtyPatch();
    }
}

void BoardController::updateTextStyle(const QStringList& nodeIds, const QVariantMap& stylePatch) {
    if (!m_boardOpen || nodeIds.isEmpty() || stylePatch.isEmpty() ||
        !ensureWritable(QStringLiteral("updateTextStyle"))) {
        return;
    }
    if (!m_styleBefore.isEmpty()) {
        commitStyleEdit();
    }
    QHash<QString, BoardNodeItemData> beforeMap;
    for (const QString& id : nodeIds) {
        const int idx = findNodeIndex(id);
        if (idx < 0) continue;
        const BoardNodeItemData& n = m_nodes[static_cast<size_t>(idx)];
        if (n.nodeType == QStringLiteral("text")) {
            beforeMap.insert(id, n);
        }
    }
    if (!applyTextStylePatchInMemory(nodeIds, stylePatch)) {
        return;
    }

    QVector<int> affected;
    BoardUndoEntry u;
    for (auto it = beforeMap.cbegin(); it != beforeMap.cend(); ++it) {
        const int idx = findNodeIndex(it.key());
        if (idx < 0) continue;
        const BoardNodeItemData& after = m_nodes[static_cast<size_t>(idx)];
        if (after.propsJson != it.value().propsJson) {
            u.beforeNodes.insert(it.key(), it.value());
            u.afterNodes.insert(it.key(), after);
            affected.append(idx);
        }
    }
    if (!u.afterNodes.isEmpty()) {
        pushUndo(std::move(u));
    }
    patchNodesStyleInPlace(affected);
    flushDirtyPatch();
}

void BoardController::resetTextStyle(const QStringList& nodeIds) {
    if (!m_boardOpen || nodeIds.isEmpty() || !ensureWritable(QStringLiteral("resetTextStyle"))) {
        return;
    }
    if (!m_styleBefore.isEmpty()) {
        commitStyleEdit();
    }

    static const QStringList kStyleKeys = {
        QStringLiteral("fontSize"),   QStringLiteral("bold"),      QStringLiteral("italic"),
        QStringLiteral("underline"),  QStringLiteral("fontWeight"), QStringLiteral("textColor"),
        QStringLiteral("bgColor"),    QStringLiteral("bgOpacity"), QStringLiteral("bgRadius"),
    };

    BoardUndoEntry u;
    QVector<int> affected;
    bool anyChanged = false;
    QSet<QString> seen;
    for (const QString& id : nodeIds) {
        if (id.isEmpty() || seen.contains(id)) continue;
        seen.insert(id);
        const int idx = findNodeIndex(id);
        if (idx < 0) continue;
        BoardNodeItemData& n = m_nodes[static_cast<size_t>(idx)];
        if (n.nodeType != QStringLiteral("text")) continue;

        QJsonObject obj = QJsonDocument::fromJson(n.propsJson.toUtf8()).object();
        for (const QString& key : kStyleKeys) {
            obj.remove(key);
        }
        const QString nextJson = QString::fromUtf8(QJsonDocument(obj).toJson(QJsonDocument::Compact));
        if (nextJson != n.propsJson) {
            u.beforeNodes.insert(n.id, n);
            n.propsJson = nextJson;
            n.syncPropsCache();
            u.afterNodes.insert(n.id, n);
            markDirtyUpsert(n.id);
            affected.append(idx);
            anyChanged = true;
        }
    }

    if (anyChanged) {
        pushUndo(std::move(u));
        patchNodesStyleInPlace(affected);
        flushDirtyPatch();
    }
}

void BoardController::beginSelectedTextStyleEdit() {
    beginStyleEdit(selectedTextNodeIds());
}

void BoardController::setSelectedTextFontSize(int size) {
    const QStringList ids = selectedTextNodeIds();
    if (ids.isEmpty()) return;
    updateTextStyle(ids, QVariantMap{{QStringLiteral("fontSize"), std::clamp(size, 8, 200)}});
}

void BoardController::toggleSelectedTextBold() {
    const QStringList ids = selectedTextNodeIds();
    if (ids.isEmpty()) return;
    if (activeTextBold()) {
        updateTextStyle(ids, QVariantMap{{QStringLiteral("bold"), false},
                                         {QStringLiteral("fontWeight"), 0}});
    } else {
        updateTextStyle(ids, QVariantMap{{QStringLiteral("bold"), true},
                                         {QStringLiteral("fontWeight"), 700}});
    }
}

void BoardController::toggleSelectedTextItalic() {
    const QStringList ids = selectedTextNodeIds();
    if (ids.isEmpty()) return;
    updateTextStyle(ids, QVariantMap{{QStringLiteral("italic"), !activeTextItalic()}});
}

void BoardController::toggleSelectedTextUnderline() {
    const QStringList ids = selectedTextNodeIds();
    if (ids.isEmpty()) return;
    updateTextStyle(ids, QVariantMap{{QStringLiteral("underline"), !activeTextUnderline()}});
}

void BoardController::setSelectedTextFontWeight(int weight, bool previewOnly) {
    const QStringList ids = selectedTextNodeIds();
    if (ids.isEmpty()) return;
    const int clamped = std::clamp(weight, 100, 900);
    const QVariantMap patch{{QStringLiteral("fontWeight"), clamped},
                            {QStringLiteral("bold"), clamped >= 700}};
    if (previewOnly) {
        previewTextStyle(ids, patch);
    } else {
        updateTextStyle(ids, patch);
    }
}

void BoardController::setSelectedTextColor(const QString& hex, bool previewOnly) {
    const QStringList ids = selectedTextNodeIds();
    if (ids.isEmpty()) return;
    const QVariantMap patch{{QStringLiteral("textColor"), hex}};
    if (previewOnly) {
        previewTextStyle(ids, patch);
    } else {
        updateTextStyle(ids, patch);
    }
}

void BoardController::setSelectedTextBgColor(const QString& hex, bool previewOnly) {
    const QStringList ids = selectedTextNodeIds();
    if (ids.isEmpty()) return;
    QVariantMap patch{{QStringLiteral("bgColor"), hex}};
    if (!hex.trimmed().isEmpty() && activeTextBgOpacityPercent() <= 0) {
        patch.insert(QStringLiteral("bgOpacity"), 1.0);
    }
    if (previewOnly) {
        previewTextStyle(ids, patch);
    } else {
        updateTextStyle(ids, patch);
    }
}

void BoardController::setSelectedTextBgOpacity(int percent, bool previewOnly) {
    const QStringList ids = selectedTextNodeIds();
    if (ids.isEmpty()) return;
    const int clamped = std::clamp(percent, 0, 100);
    const QVariantMap patch{{QStringLiteral("bgOpacity"), static_cast<double>(clamped) / 100.0}};
    if (previewOnly) {
        previewTextStyle(ids, patch);
    } else {
        updateTextStyle(ids, patch);
    }
}

void BoardController::setSelectedTextBgRadius(int radius, bool previewOnly) {
    const QStringList ids = selectedTextNodeIds();
    if (ids.isEmpty()) return;
    const int clamped = std::clamp(radius, 0, 64);
    const QVariantMap patch{{QStringLiteral("bgRadius"), static_cast<double>(clamped)}};
    if (previewOnly) {
        previewTextStyle(ids, patch);
    } else {
        updateTextStyle(ids, patch);
    }
}

void BoardController::resetSelectedTextStyle() {
    resetTextStyle(selectedTextNodeIds());
}

}  // namespace miaopic
