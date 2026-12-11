#include "controllers/SearchController.h"

#include "controllers/AppShellController.h"
#include "controllers/EngineController.h"
#include "controllers/LibraryController.h"
#include "miaopic_ffi.h"

namespace miaopic {

SearchController::SearchController(QObject* parent)
    : QObject(parent), m_colorPresets(buildColorPresets()) {}

void SearchController::initialize(EngineController* engineCtrl, LibraryController* libraryCtrl,
                                  AppShellController* shellCtrl) {
    m_engineCtrl = engineCtrl;
    m_libraryCtrl = libraryCtrl;
    m_shellCtrl = shellCtrl;
}

QVariantList SearchController::buildColorPresets() {
    struct Preset {
        const char* name;
        const char* hex;
    };
    static constexpr Preset kPresets[] = {
        {"红", "#DC2626"},   {"橙", "#F97316"},   {"琥珀", "#F59E0B"}, {"金", "#D4AF37"},
        {"暖黄", "#F8D25A"}, {"黄", "#FACC15"},   {"米黄", "#F5EBCD"}, {"棕", "#78482A"},
        {"绿", "#22A048"},   {"墨绿", "#164E3E"}, {"青", "#14B8A6"},   {"蓝", "#2350D2"},
        {"天蓝", "#38BDF8"}, {"藏蓝", "#1E3A6E"}, {"紫", "#8B5CF6"},   {"粉", "#F472B6"},
        {"白", "#F6F6F6"},   {"灰", "#808080"},   {"黑", "#121212"},
    };
    QVariantList out;
    out.reserve(static_cast<qsizetype>(std::size(kPresets)));
    for (const auto& p : kPresets) {
        out.append(QVariantMap{
            {QStringLiteral("name"), QString::fromUtf8(p.name)},
            {QStringLiteral("hex"), QString::fromLatin1(p.hex)},
        });
    }
    return out;
}

QVariantMap SearchController::parseQuery(const QString& queryText) const {
    const FfiCallResult res = FfiCallResult::takeRaw(miaopic_search_parse(queryText.toUtf8().constData()));
    if (!res.isOk()) {
        return {
            {QStringLiteral("scope"), QStringLiteral("current")},
            {QStringLiteral("scopeRaw"), QString()},
            {QStringLiteral("scopeLabel"), QStringLiteral("当前文件夹及子文件夹")},
            {QStringLiteral("terms"), QVariantList{}},
            {QStringLiteral("hasOnlyErrors"), false},
        };
    }
    return JsonUtil::parseObject(res.payloadJsonUtf8).toVariantMap();
}

QVariantList SearchController::suggestHints(const QString& pendingToken) const {
    const QString trimmed = pendingToken.trimmed();
    const QString upper = trimmed.toUpper();
    QVariantList out;

    auto push = [&out](const QString& insertText, const QString& badge, const QString& desc,
                       const QString& colorHex = QString()) {
        out.append(QVariantMap{
            {QStringLiteral("insertText"), insertText},
            {QStringLiteral("badge"), badge},
            {QStringLiteral("desc"), desc},
            {QStringLiteral("colorHex"), colorHex},
        });
    };

    // 1) 色彩指令 C= / C! 实时联想预设色卡
    if (upper.startsWith(QStringLiteral("C=")) || upper.startsWith(QStringLiteral("C!"))) {
        const QString op = trimmed.mid(1, 1);
        const QString suffix = trimmed.mid(2).toLower();
        for (const QVariant& v : m_colorPresets) {
            const QVariantMap m = v.toMap();
            const QString cname = m.value(QStringLiteral("name")).toString();
            const QString hex = m.value(QStringLiteral("hex")).toString();
            if (suffix.isEmpty() || cname.toLower().contains(suffix) ||
                hex.toLower().contains(suffix)) {
                push(QStringLiteral("C%1%2").arg(op, cname), QStringLiteral("色彩"),
                     QStringLiteral("主色调 %1 %2 (%3)").arg(op == QStringLiteral("!") ? QStringLiteral("排除") : QStringLiteral("接近"), cname, hex),
                     hex);
                if (out.size() >= 8) break;
            }
        }
        return out;
    }

    // 2) 格式指令 F= / F!
    if (upper.startsWith(QStringLiteral("F=")) || upper.startsWith(QStringLiteral("F!"))) {
        const QString op = trimmed.mid(1, 1);
        const QString suffix = upper.mid(2);
        static const QStringList kFormats = {
            QStringLiteral("PNG"), QStringLiteral("JPG"), QStringLiteral("PSD"), QStringLiteral("PSB"),
            QStringLiteral("WEBP"), QStringLiteral("SVG"), QStringLiteral("GIF"), QStringLiteral("PDF"),
            QStringLiteral("AI"), QStringLiteral("EPS"), QStringLiteral("TIFF"), QStringLiteral("ICO"),
            QStringLiteral("QOI"), QStringLiteral("SKETCH"), QStringLiteral("FIG"), QStringLiteral("BLEND"),
            QStringLiteral("KRA"), QStringLiteral("ORA"), QStringLiteral("PNG,JPG"),
        };
        for (const QString& fmt : kFormats) {
            if (suffix.isEmpty() || fmt.startsWith(suffix)) {
                push(QStringLiteral("F%1%2").arg(op, fmt), QStringLiteral("格式"),
                     QStringLiteral("文件后缀 %1 %2").arg(op, fmt));
            }
        }
        return out;
    }

    // 3) 标签指令 T= / T!：自动补全当前素材库已有标签
    if (upper.startsWith(QStringLiteral("T=")) || upper.startsWith(QStringLiteral("T!"))) {
        const QString op = trimmed.mid(1, 1);
        const QString suffix = trimmed.mid(2).toLower();
        if (m_libraryCtrl != nullptr) {
            for (const QVariant& v : m_libraryCtrl->tags()) {
                const QVariantMap m = v.toMap();
                const QString tname = m.value(QStringLiteral("name")).toString();
                if (suffix.isEmpty() || tname.toLower().contains(suffix)) {
                    push(QStringLiteral("T%1%2").arg(op, tname), QStringLiteral("标签"),
                         QStringLiteral("命中 %1 项素材").arg(m.value(QStringLiteral("assetCount")).toInt()));
                    if (out.size() >= 8) break;
                }
            }
        }
        return out;
    }

    // 4) 通用指令与作用域快速提示
    struct HintDef {
        const char* insertText;
        const char* badge;
        const char* desc;
        const char* colorHex;
    };
    static constexpr HintDef kDefaults[] = {
        {"A/", "域", "在整个素材库中检索（忽略当前文件夹）", ""},
        {"./", "域", "仅在当前文件夹本层检索（不含子目录）", ""},
        {"W+2000", "宽", "宽度大于 2000px（支持 W= / W- / W=1000~2000）", ""},
        {"H+1080", "高", "高度大于 1080px", ""},
        {"R=16:9", "比例", "宽高比 16:9（支持 1:1 / R+1.5 横图 / R-0.8 竖图）", ""},
        {"S+5M", "体积", "文件体积大于 5MB（支持 K/M/G 与区间）", ""},
        {"F=PNG", "格式", "指定格式（逗号分隔 OR，如 F=PNG,PSD）", ""},
        {"T=", "标签", "按标签筛选（继续键入自动联想库内标签）", ""},
        {"*+4", "星标", "星标大于 4（支持 *=5 / *=3~5）", ""},
        {"C=暖黄", "色彩", "CIELAB 主色调匹配（支持预设色名或 #HEX）", "#F8D25A"},
        {"D-7d", "日期", "最近 7 天导入（支持 D-30d / D+20260101）", ""},
    };
    for (const auto& h : kDefaults) {
        const QString ins = QString::fromUtf8(h.insertText);
        if (trimmed.isEmpty() || ins.toUpper().startsWith(upper)) {
            push(ins, QString::fromUtf8(h.badge), QString::fromUtf8(h.desc),
                 QString::fromLatin1(h.colorHex));
            if (out.size() >= 8) break;
        }
    }
    return out;
}

template <typename FfiFn, typename OkFn, typename... Args>
void SearchController::dispatchSmartOp(const QString& action, const QString& errPrefix, FfiFn ffiFn,
                                       OkFn&& onOk, Args&&... args) {
    const uint64_t epoch = m_libraryCtrl->libraryEpoch();
    FfiAsync::dispatchJson(
        m_engineCtrl->engineHandle(), m_engineCtrl->dispatcher(), this, ffiFn,
        [this, epoch]() { return m_libraryCtrl != nullptr && m_libraryCtrl->libraryEpoch() == epoch; },
        std::forward<OkFn>(onOk),
        [this, action, errPrefix](const FfiCallResult& res) {
            emit smartFolderFailed(action, res.codeStr, res.message);
            showToast(errPrefix + res.message, QStringLiteral("error"));
        },
        m_libraryCtrl->currentDbPath().toUtf8().constData(), std::forward<Args>(args)...);
}

void SearchController::createSmartFolder(const QString& name, const QString& queryText) {
    const QString n = name.trimmed();
    const QString q = queryText.trimmed();
    if (n.isEmpty() || q.isEmpty() || !ensureWritable(QStringLiteral("createSmartFolder"))) return;
    dispatchSmartOp(
        QStringLiteral("createSmartFolder"), QStringLiteral("保存智能文件夹失败："),
        miaopic_smart_folder_create_async,
        [this, n](const QJsonObject& obj) {
            const QString id = obj.value(QStringLiteral("id")).toString();
            showToast(QStringLiteral("已保存智能文件夹「%1」").arg(n), QStringLiteral("ok"));
            if (m_libraryCtrl != nullptr) m_libraryCtrl->notifyDataMutated();
            emit smartFolderCreated(id, n);
            emit smartFolderMutated(QStringLiteral("create"));
        },
        n.toUtf8().constData(), q.toUtf8().constData());
}

void SearchController::renameSmartFolder(const QString& id, const QString& newName) {
    const QString nn = newName.trimmed();
    if (id.isEmpty() || nn.isEmpty() || !ensureWritable(QStringLiteral("renameSmartFolder"))) return;
    dispatchSmartOp(
        QStringLiteral("renameSmartFolder"), QStringLiteral("重命名智能文件夹失败："),
        miaopic_smart_folder_rename_async,
        [this, nn](const QJsonObject&) {
            showToast(QStringLiteral("已重命名为「%1」").arg(nn), QStringLiteral("ok"));
            if (m_libraryCtrl != nullptr) m_libraryCtrl->notifyDataMutated();
            emit smartFolderMutated(QStringLiteral("rename"));
        },
        id.toUtf8().constData(), nn.toUtf8().constData());
}

void SearchController::updateSmartFolderQuery(const QString& id, const QString& queryText) {
    const QString q = queryText.trimmed();
    if (id.isEmpty() || q.isEmpty() || !ensureWritable(QStringLiteral("updateSmartFolderQuery"))) {
        return;
    }
    dispatchSmartOp(
        QStringLiteral("updateSmartFolderQuery"), QStringLiteral("更新规则失败："),
        miaopic_smart_folder_update_query_async,
        [this](const QJsonObject&) {
            showToast(QStringLiteral("智能文件夹规则已更新"), QStringLiteral("ok"));
            if (m_libraryCtrl != nullptr) m_libraryCtrl->notifyDataMutated();
            emit smartFolderMutated(QStringLiteral("updateQuery"));
        },
        id.toUtf8().constData(), q.toUtf8().constData());
}

void SearchController::deleteSmartFolder(const QString& id) {
    if (id.isEmpty() || !ensureWritable(QStringLiteral("deleteSmartFolder"))) return;
    dispatchSmartOp(
        QStringLiteral("deleteSmartFolder"), QStringLiteral("删除智能文件夹失败："),
        miaopic_smart_folder_delete_async,
        [this, id](const QJsonObject&) {
            showToast(QStringLiteral("已删除智能文件夹"), QStringLiteral("info"));
            if (m_libraryCtrl != nullptr) {
                if (m_libraryCtrl->activeSmartFolderId() == id) m_libraryCtrl->clearSearchQuery();
                m_libraryCtrl->notifyDataMutated();
            }
            emit smartFolderMutated(QStringLiteral("delete"));
        },
        id.toUtf8().constData());
}

bool SearchController::ensureWritable(const QString& action) {
    if (m_engineCtrl == nullptr || !m_engineCtrl->engineHandle().isValid() ||
        m_libraryCtrl == nullptr || !m_libraryCtrl->libraryOpen()) {
        emit smartFolderFailed(action, QStringLiteral("ERR_INVALID_ARGS"), QStringLiteral("请先打开素材库"));
        return false;
    }
    if (m_libraryCtrl->readOnly()) {
        const QString msg = QStringLiteral("当前素材库处于只读模式，禁止修改智能文件夹");
        showToast(msg, QStringLiteral("error"));
        emit smartFolderFailed(action, QStringLiteral("ERR_DB_LOCKED"), msg);
        return false;
    }
    return true;
}

void SearchController::showToast(const QString& msg, const QString& tone) {
    if (m_shellCtrl != nullptr) {
        m_shellCtrl->showToast(msg, tone);
    }
}

}  // namespace miaopic
