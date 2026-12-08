#include "controllers/OrganizeController.h"

#include <QClipboard>
#include <QDateTime>
#include <QGuiApplication>
#include <QJSEngine>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>

#include <algorithm>
#include <type_traits>

#include "controllers/AppShellController.h"
#include "controllers/EngineController.h"
#include "controllers/LibraryController.h"
#include "miaopic_ffi.h"

namespace miaopic {

static_assert(!std::is_default_constructible_v<OrganizeController>,
              "QML_SINGLETON 必须不可默认构造，确保 Qt 6 调用 create() 工厂方法");

OrganizeController* OrganizeController::s_instance = nullptr;

OrganizeController::OrganizeController(QObject* parent) : QObject(parent) {}

void OrganizeController::setSingletonInstance(OrganizeController* instance) {
    s_instance = instance;
}

OrganizeController* OrganizeController::create(QQmlEngine* qmlEngine, QJSEngine* jsEngine) {
    Q_UNUSED(qmlEngine);
    Q_UNUSED(jsEngine);
    Q_ASSERT(s_instance != nullptr);
    QJSEngine::setObjectOwnership(s_instance, QJSEngine::CppOwnership);
    return s_instance;
}

void OrganizeController::initialize(EngineController* engineCtrl, LibraryController* libraryCtrl,
                                    AppShellController* shellCtrl) {
    m_engineCtrl = engineCtrl;
    m_libraryCtrl = libraryCtrl;
    m_shellCtrl = shellCtrl;
}

void OrganizeController::loadAssetDetail(const QString& assetId) {
    if (assetId.isEmpty() || m_engineCtrl == nullptr || !m_engineCtrl->engineHandle().isValid() ||
        m_libraryCtrl == nullptr || !m_libraryCtrl->libraryOpen()) {
        clearAssetDetail();
        return;
    }

    const uint64_t seq = ++m_detailSeq;
    m_activeDetailAssetId = assetId;
    m_detailLoading = true;
    m_noteSaveState.clear();
    emit detailChanged();
    emit noteStateChanged();

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId = dispatcher.registerRequest(this, [this, seq, assetId](const FfiCallResult& res) {
        if (seq != m_detailSeq) {
            return;
        }
        m_detailLoading = false;
        if (!res.isOk()) {
            emit detailChanged();
            return;
        }
        const QJsonDocument doc = QJsonDocument::fromJson(res.payloadJsonUtf8);
        if (!doc.isObject()) {
            m_activeDetail.clear();
            emit detailChanged();
            return;
        }
        const QJsonObject o = doc.object();
        QVariantMap map = o.toVariantMap();
        const int w = o.value(QStringLiteral("naturalWidth")).toInt();
        const int h = o.value(QStringLiteral("naturalHeight")).toInt();
        map.insert(QStringLiteral("dimensions"),
                   (w > 0 && h > 0) ? QStringLiteral("%1×%2 px").arg(w).arg(h) : QStringLiteral("—"));
        map.insert(QStringLiteral("fileSizeText"),
                   formatFileSize(o.value(QStringLiteral("fileSize")).toInteger()));
        map.insert(QStringLiteral("importedAtText"),
                   formatTimestamp(o.value(QStringLiteral("importedAt")).toInteger()));
        map.insert(QStringLiteral("mtimeText"),
                   formatTimestamp(o.value(QStringLiteral("mtimeMs")).toInteger()));
        map.insert(QStringLiteral("extUpper"),
                   o.value(QStringLiteral("ext")).toString().toUpper());
        const bool isOffline = o.value(QStringLiteral("isOffline")).toBool();
        map.insert(QStringLiteral("thumbUrl"),
                   isOffline ? QString() : QStringLiteral("image://miaopic-thumb/asset/") + assetId);
        m_activeDetail = std::move(map);
        emit detailChanged();
    });

    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray aidUtf8 = assetId.toUtf8();
    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_asset_detail_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), aidUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) {
        dispatcher.cancelRequest(reqId);
        m_detailLoading = false;
        emit detailChanged();
    }
}

void OrganizeController::clearAssetDetail() {
    ++m_detailSeq;
    ++m_noteSeq;
    m_activeDetailAssetId.clear();
    m_activeDetail.clear();
    m_detailLoading = false;
    m_noteSaving = false;
    m_noteSaveState.clear();
    emit detailChanged();
    emit noteStateChanged();
}

void OrganizeController::setRating(const QStringList& assetIds, int rating) {
    if (assetIds.isEmpty() || !ensureWritable(QStringLiteral("setRating"))) {
        return;
    }
    const int clamped = std::clamp(rating, 0, 5);
    QJsonObject req{
        {QStringLiteral("assetIds"), QJsonArray::fromStringList(assetIds)},
        {QStringLiteral("rating"), clamped},
    };
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray reqUtf8 = QJsonDocument(req).toJson(QJsonDocument::Compact);

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId =
        dispatcher.registerRequest(this, [this, assetIds, clamped](const FfiCallResult& res) {
            if (!res.isOk()) {
                emit mutationFailed(QStringLiteral("setRating"), res.codeStr, res.message);
                showToast(QStringLiteral("设置星标失败：") + res.message, QStringLiteral("error"));
                return;
            }
            const int updated = QJsonDocument::fromJson(res.payloadJsonUtf8)
                                    .object()
                                    .value(QStringLiteral("updated"))
                                    .toInt();
            showToast(clamped == 0 ? QStringLiteral("已清除 %1 项星标").arg(updated)
                                   : QStringLiteral("已将 %1 项设为 %2 星").arg(updated).arg(clamped),
                      QStringLiteral("ok"));
            const bool patched =
                (m_libraryCtrl != nullptr) && m_libraryCtrl->patchAssetsRating(assetIds, clamped);
            if (patched) {
                if (!m_activeDetailAssetId.isEmpty() && assetIds.contains(m_activeDetailAssetId)) {
                    m_activeDetail.insert(QStringLiteral("rating"), clamped);
                    emit detailChanged();
                }
            } else {
                refreshAfterMutation(true);
            }
            emit mutationCompleted(QStringLiteral("setRating"), updated);
        });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_asset_update_meta_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), reqUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) {
        dispatcher.cancelRequest(reqId);
    }
}

void OrganizeController::updateNote(const QString& assetId, const QString& note) {
    if (assetId.isEmpty() || !ensureWritable(QStringLiteral("updateNote"))) {
        return;
    }
    const uint64_t noteSeq = ++m_noteSeq;
    m_noteSaving = true;
    m_noteSaveState = QStringLiteral("保存中...");
    emit noteStateChanged();

    QJsonObject req{
        {QStringLiteral("assetIds"), QJsonArray{assetId}},
        {QStringLiteral("note"), note},
    };
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray reqUtf8 = QJsonDocument(req).toJson(QJsonDocument::Compact);

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId =
        dispatcher.registerRequest(this, [this, noteSeq, assetId, note](const FfiCallResult& res) {
            if (noteSeq != m_noteSeq) {
                return;
            }
            m_noteSaving = false;
            if (!res.isOk()) {
                m_noteSaveState = QStringLiteral("保存失败");
                emit noteStateChanged();
                emit mutationFailed(QStringLiteral("updateNote"), res.codeStr, res.message);
                showToast(QStringLiteral("保存备注失败：") + res.message, QStringLiteral("error"));
                return;
            }
            if (m_activeDetailAssetId == assetId) {
                m_activeDetail.insert(QStringLiteral("note"), note);
                emit detailChanged();
            }
            m_noteSaveState = QStringLiteral("已同步 FTS5");
            emit noteStateChanged();
            if (m_libraryCtrl != nullptr && !m_libraryCtrl->patchAssetNote(assetId, note)) {
                m_libraryCtrl->notifyDataMutated();
            }
            emit mutationCompleted(QStringLiteral("updateNote"), 1);
        });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_asset_update_meta_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), reqUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) {
        dispatcher.cancelRequest(reqId);
        m_noteSaving = false;
        m_noteSaveState.clear();
        emit noteStateChanged();
    }
}

void OrganizeController::updateSourceUrl(const QString& assetId, const QString& sourceUrl) {
    if (assetId.isEmpty() || !ensureWritable(QStringLiteral("updateSourceUrl"))) {
        return;
    }
    const QString trimmed = sourceUrl.trimmed();
    QJsonObject req{
        {QStringLiteral("assetIds"), QJsonArray{assetId}},
        {QStringLiteral("sourceUrl"), trimmed},
    };
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray reqUtf8 = QJsonDocument(req).toJson(QJsonDocument::Compact);

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId = dispatcher.registerRequest(this, [this, assetId, trimmed](const FfiCallResult& res) {
        if (!res.isOk()) {
            emit mutationFailed(QStringLiteral("updateSourceUrl"), res.codeStr, res.message);
            showToast(QStringLiteral("保存来源链接失败：") + res.message, QStringLiteral("error"));
            return;
        }
        if (m_activeDetailAssetId == assetId) {
            m_activeDetail.insert(QStringLiteral("sourceUrl"), trimmed);
            emit detailChanged();
        }
        showToast(trimmed.isEmpty() ? QStringLiteral("已清空来源链接") : QStringLiteral("已更新来源链接"),
                  QStringLiteral("ok"));
        if (m_libraryCtrl == nullptr || !m_libraryCtrl->patchAssetSourceUrl(assetId, trimmed)) {
            refreshAfterMutation(false);
        }
        emit mutationCompleted(QStringLiteral("updateSourceUrl"), 1);
    });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_asset_update_meta_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), reqUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) {
        dispatcher.cancelRequest(reqId);
    }
}

void OrganizeController::addTags(const QStringList& assetIds, const QStringList& tagNames) {
    if (assetIds.isEmpty() || tagNames.isEmpty() || !ensureWritable(QStringLiteral("addTags"))) {
        return;
    }
    QJsonObject req{
        {QStringLiteral("assetIds"), QJsonArray::fromStringList(assetIds)},
        {QStringLiteral("addTags"), QJsonArray::fromStringList(tagNames)},
    };
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray reqUtf8 = QJsonDocument(req).toJson(QJsonDocument::Compact);

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId = dispatcher.registerRequest(this, [this](const FfiCallResult& res) {
        if (!res.isOk()) {
            emit mutationFailed(QStringLiteral("addTags"), res.codeStr, res.message);
            showToast(QStringLiteral("添加标签失败：") + res.message, QStringLiteral("error"));
            return;
        }
        const int updated =
            QJsonDocument::fromJson(res.payloadJsonUtf8).object().value(QStringLiteral("updated")).toInt();
        refreshAfterMutation(true);
        emit mutationCompleted(QStringLiteral("addTags"), updated);
    });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_asset_update_meta_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), reqUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) {
        dispatcher.cancelRequest(reqId);
    }
}

void OrganizeController::removeTags(const QStringList& assetIds, const QStringList& tagNames) {
    if (assetIds.isEmpty() || tagNames.isEmpty() || !ensureWritable(QStringLiteral("removeTags"))) {
        return;
    }
    QJsonObject req{
        {QStringLiteral("assetIds"), QJsonArray::fromStringList(assetIds)},
        {QStringLiteral("removeTags"), QJsonArray::fromStringList(tagNames)},
    };
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray reqUtf8 = QJsonDocument(req).toJson(QJsonDocument::Compact);

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId = dispatcher.registerRequest(this, [this](const FfiCallResult& res) {
        if (!res.isOk()) {
            emit mutationFailed(QStringLiteral("removeTags"), res.codeStr, res.message);
            showToast(QStringLiteral("移除标签失败：") + res.message, QStringLiteral("error"));
            return;
        }
        const int updated =
            QJsonDocument::fromJson(res.payloadJsonUtf8).object().value(QStringLiteral("updated")).toInt();
        refreshAfterMutation(true);
        emit mutationCompleted(QStringLiteral("removeTags"), updated);
    });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_asset_update_meta_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), reqUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) {
        dispatcher.cancelRequest(reqId);
    }
}

void OrganizeController::copyTextToClipboard(const QString& text, const QString& label) {
    if (text.isEmpty()) {
        return;
    }
    if (QClipboard* cb = QGuiApplication::clipboard(); cb != nullptr) {
        cb->setText(text);
        showToast(label.isEmpty() ? QStringLiteral("已复制：%1").arg(text)
                                  : QStringLiteral("已复制 %1：%2").arg(label, text),
                  QStringLiteral("ok"));
    }
}

bool OrganizeController::ensureWritable(const QString& action) {
    if (m_engineCtrl == nullptr || !m_engineCtrl->engineHandle().isValid() ||
        m_libraryCtrl == nullptr || !m_libraryCtrl->libraryOpen()) {
        emit mutationFailed(action, QStringLiteral("ERR_INVALID_ARGS"), QStringLiteral("请先打开素材库"));
        return false;
    }
    if (m_libraryCtrl->readOnly()) {
        const QString msg = QStringLiteral("当前素材库处于只读模式，禁止修改");
        showToast(msg, QStringLiteral("error"));
        emit mutationFailed(action, QStringLiteral("ERR_DB_LOCKED"), msg);
        return false;
    }
    return true;
}

void OrganizeController::refreshAfterMutation(bool reloadDetail) {
    if (m_libraryCtrl != nullptr) {
        m_libraryCtrl->notifyDataMutated();
    }
    if (reloadDetail && !m_activeDetailAssetId.isEmpty()) {
        loadAssetDetail(m_activeDetailAssetId);
    }
}

void OrganizeController::showToast(const QString& msg, const QString& tone) {
    if (m_shellCtrl != nullptr) {
        m_shellCtrl->showToast(msg, tone);
    }
}

QString OrganizeController::formatFileSize(qint64 bytes) {
    if (bytes <= 0) return QStringLiteral("0 B");
    if (bytes < 1024) return QStringLiteral("%1 B").arg(bytes);
    if (bytes < 1024 * 1024) return QStringLiteral("%1 KB").arg(bytes / 1024.0, 0, 'f', 1);
    return QStringLiteral("%1 MB").arg(bytes / (1024.0 * 1024.0), 0, 'f', 2);
}

QString OrganizeController::formatTimestamp(qint64 ms) {
    if (ms <= 0) return QStringLiteral("—");
    return QDateTime::fromMSecsSinceEpoch(ms).toString(QStringLiteral("yyyy-MM-dd HH:mm"));
}

}  // namespace miaopic
