#include "controllers/AiMcpController.h"

#include <QJsonArray>
#include <QJsonObject>

#include "controllers/AppShellController.h"
#include "controllers/EngineController.h"
#include "controllers/LibraryController.h"
#include "controllers/OrganizeController.h"
#include "miaopic_ffi.h"
#include "providers/MediaRegistry.h"

namespace miaopic {

void AiMcpController::openStackDrawer(const QString& stackId) {
    if (stackId.trimmed().isEmpty() || !m_engine || !m_engine->engineHandle().isValid() ||
        !m_library || !m_library->libraryOpen()) {
        return;
    }
    const uint64_t seq = ++m_stackDrawerSeq;
    const QByteArray dbUtf8 = m_library->currentDbPath().toUtf8();
    const QByteArray sidUtf8 = stackId.trimmed().toUtf8();
    dispatchForLibrary(
        m_engine->engineHandle(), m_engine->dispatcher(), this, miaopic_stack_get_detail_async,
        [this, seq](const FfiCallResult& res) {
            if (seq != m_stackDrawerSeq) return;
            if (!res.isOk()) {
                showToast(QStringLiteral("读取素材叠失败：") + res.message, QStringLiteral("error"));
                return;
            }
            const QJsonObject obj = JsonUtil::parseObject(res.payloadJsonUtf8);
            const QJsonValue detailVal = obj.value(QStringLiteral("stackDetail"));
            if (!detailVal.isObject()) {
                showToast(QStringLiteral("该素材叠已解散或不存在"), QStringLiteral("info"));
                m_stackDrawerOpen = false;
                m_activeStackDetail.clear();
                emit stackDrawerChanged();
                return;
            }
            const QJsonObject detailObj = detailVal.toObject();
            const QJsonArray itemsArr = detailObj.value(QStringLiteral("items")).toArray();

            MediaRegistry* reg = m_mediaRegistry ? m_mediaRegistry : MediaRegistry::globalInstance();
            QVector<QPair<QString, MediaSourceEntry>> mediaEntries;
            mediaEntries.reserve(itemsArr.size());

            QVariantList enrichedItems;
            enrichedItems.reserve(itemsArr.size());
            for (const QJsonValue& iv : itemsArr) {
                if (!iv.isObject()) continue;
                const QJsonObject io = iv.toObject();
                QVariantMap im = io.toVariantMap();
                const QString id = io.value(QStringLiteral("id")).toString();
                const QString absPath = io.value(QStringLiteral("absPath")).toString();
                const bool isOffline = io.value(QStringLiteral("isOffline")).toBool(false);
                const QString fileHash = io.value(QStringLiteral("fileHash")).toString();
                if (!id.isEmpty() && !absPath.isEmpty()) {
                    mediaEntries.append(
                        {QStringLiteral("asset/") + id, MediaSourceEntry{absPath, isOffline, fileHash}});
                }

                const int nw = io.value(QStringLiteral("naturalWidth")).toInt();
                const int nh = io.value(QStringLiteral("naturalHeight")).toInt();
                const QString extUp = io.value(QStringLiteral("ext")).toString().toUpper();
                const QString hdrType = io.value(QStringLiteral("hdrType")).toString();
                const QString mediaKind = io.value(QStringLiteral("mediaKind")).toString();
                im.insert(QStringLiteral("ext"), extUp);
                im.insert(QStringLiteral("dimensions"),
                          (nw > 0 && nh > 0) ? QStringLiteral("%1×%2 px").arg(nw).arg(nh)
                                             : QStringLiteral("—"));
                im.insert(QStringLiteral("isHdr"),
                          io.value(QStringLiteral("isHdr")).toBool(false) ||
                              (!hdrType.isEmpty() && hdrType != QStringLiteral("none")));
                im.insert(QStringLiteral("isVideo"), mediaKind == QStringLiteral("video"));
                im.insert(QStringLiteral("thumbUrl"),
                          (isOffline || id.isEmpty())
                              ? QString()
                              : QStringLiteral("image://miaopic-thumb/asset/%1").arg(id));
                im.insert(QStringLiteral("previewUrl"),
                          (isOffline || id.isEmpty())
                              ? QString()
                              : QStringLiteral("image://miaopic-preview/asset/%1").arg(id));
                enrichedItems.append(std::move(im));
            }
            if (reg != nullptr && !mediaEntries.isEmpty()) {
                reg->upsertSources(mediaEntries);
            }

            QVariantMap detailMap = detailObj.toVariantMap();
            detailMap.insert(QStringLiteral("items"), enrichedItems);
            m_activeStackDetail = std::move(detailMap);
            m_stackDrawerOpen = true;
            emit stackDrawerChanged();
        },
        dbUtf8.constData(), sidUtf8.constData(), "");
}

void AiMcpController::closeStackDrawer() {
    ++m_stackDrawerSeq;
    if (!m_stackDrawerOpen) return;
    m_stackDrawerOpen = false;
    emit stackDrawerChanged();
}

void AiMcpController::createStack(const QStringList& assetIds, const QString& title) {
    if (assetIds.size() < 2) {
        showToast(QStringLiteral("请至少选择 2 张素材以创建素材叠"), QStringLiteral("info"));
        return;
    }
    if (!m_engine || !m_engine->engineHandle().isValid() || !m_library || !m_library->libraryOpen()) {
        return;
    }
    if (m_library->readOnly()) {
        showToast(QStringLiteral("只读素材库禁止创建素材叠"), QStringLiteral("error"));
        return;
    }
    const QJsonObject payload{
        {QStringLiteral("action"), QStringLiteral("create")},
        {QStringLiteral("kind"), QStringLiteral("manual")},
        {QStringLiteral("title"), title.trimmed()},
        {QStringLiteral("assetIds"), QJsonArray::fromStringList(assetIds)},
    };
    const QByteArray dbUtf8 = m_library->currentDbPath().toUtf8();
    const QByteArray body = JsonUtil::toCompact(payload);
    dispatchForLibrary(
        m_engine->engineHandle(), m_engine->dispatcher(), this, miaopic_stack_mutate_async,
        [this, count = assetIds.size()](const FfiCallResult& res) {
            if (!res.isOk()) {
                showToast(QStringLiteral("创建素材叠失败：") + res.message, QStringLiteral("error"));
                return;
            }
            showToast(QStringLiteral("已将 %1 项素材合成为素材叠").arg(count), QStringLiteral("ok"));
            if (m_library) {
                if (!m_library->collapseStacks()) m_library->setCollapseStacks(true);
                m_library->notifyDataMutated();
            }
        },
        dbUtf8.constData(), m_library->readOnly(), body.constData());
}

void AiMcpController::dissolveStack(const QString& stackId) {
    if (stackId.trimmed().isEmpty() || !m_engine || !m_engine->engineHandle().isValid() ||
        !m_library || !m_library->libraryOpen()) {
        return;
    }
    const QJsonObject payload{
        {QStringLiteral("action"), QStringLiteral("dissolve")},
        {QStringLiteral("stackId"), stackId.trimmed()},
    };
    const QByteArray dbUtf8 = m_library->currentDbPath().toUtf8();
    const QByteArray body = JsonUtil::toCompact(payload);
    dispatchForLibrary(
        m_engine->engineHandle(), m_engine->dispatcher(), this, miaopic_stack_mutate_async,
        [this, sid = stackId.trimmed()](const FfiCallResult& res) {
            if (!res.isOk()) {
                showToast(QStringLiteral("解散素材叠失败：") + res.message, QStringLiteral("error"));
                return;
            }
            m_stackDrawerOpen = false;
            m_activeStackDetail.clear();
            emit stackDrawerChanged();
            showToast(QStringLiteral("已解散素材叠（原素材全部保留）"), QStringLiteral("ok"));
            if (m_library) {
                m_library->clearStackInlineOverride(sid);
                m_library->notifyDataMutated();
            }
        },
        dbUtf8.constData(), m_library->readOnly(), body.constData());
}

void AiMcpController::setStackCover(const QString& stackId, const QString& coverAssetId) {
    if (stackId.trimmed().isEmpty() || coverAssetId.trimmed().isEmpty() || !m_engine ||
        !m_engine->engineHandle().isValid() || !m_library || !m_library->libraryOpen()) {
        return;
    }
    const QJsonObject payload{
        {QStringLiteral("action"), QStringLiteral("set_cover")},
        {QStringLiteral("stackId"), stackId.trimmed()},
        {QStringLiteral("coverAssetId"), coverAssetId.trimmed()},
    };
    const QByteArray dbUtf8 = m_library->currentDbPath().toUtf8();
    const QByteArray body = JsonUtil::toCompact(payload);
    dispatchForLibrary(
        m_engine->engineHandle(), m_engine->dispatcher(), this, miaopic_stack_mutate_async,
        [this, sid = stackId.trimmed()](const FfiCallResult& res) {
            if (!res.isOk()) {
                showToast(QStringLiteral("切换叠封面失败：") + res.message, QStringLiteral("error"));
                return;
            }
            showToast(QStringLiteral("已更新素材叠封面"), QStringLiteral("ok"));
            if (m_library) m_library->notifyDataMutated();
            if (m_stackDrawerOpen) openStackDrawer(sid);
        },
        dbUtf8.constData(), m_library->readOnly(), body.constData());
}

void AiMcpController::renameStack(const QString& stackId, const QString& title) {
    const QString sid = stackId.trimmed();
    if (sid.isEmpty() || !m_engine || !m_engine->engineHandle().isValid() || !m_library ||
        !m_library->libraryOpen()) {
        return;
    }
    if (m_library->readOnly()) {
        showToast(QStringLiteral("只读素材库禁止重命名堆叠素材"), QStringLiteral("error"));
        return;
    }
    const QString cleanTitle = title.trimmed();
    const QJsonObject payload{
        {QStringLiteral("action"), QStringLiteral("rename")},
        {QStringLiteral("stackId"), sid},
        {QStringLiteral("title"), cleanTitle},
    };
    const QByteArray dbUtf8 = m_library->currentDbPath().toUtf8();
    const QByteArray body = JsonUtil::toCompact(payload);
    const QString curStackId = m_activeStackDetail.value(QStringLiteral("stack"))
                                   .toMap()
                                   .value(QStringLiteral("id"))
                                   .toString();
    dispatchForLibrary(
        m_engine->engineHandle(), m_engine->dispatcher(), this, miaopic_stack_mutate_async,
        [this, sid, curStackId, cleanTitle](const FfiCallResult& res) {
            if (!res.isOk()) {
                showToast(QStringLiteral("重命名堆叠素材失败：") + res.message,
                          QStringLiteral("error"));
                return;
            }
            showToast(cleanTitle.isEmpty() ? QStringLiteral("已清除堆叠素材名称")
                                           : QStringLiteral("已命名堆叠素材：%1").arg(cleanTitle),
                      QStringLiteral("ok"));
            if (m_library) m_library->notifyDataMutated();
            if (m_organize && !m_organize->activeDetailAssetId().isEmpty()) {
                m_organize->loadAssetDetail(m_organize->activeDetailAssetId());
            }
            if (m_stackDrawerOpen && curStackId == sid) openStackDrawer(sid);
        },
        dbUtf8.constData(), m_library->readOnly(), body.constData());
}

void AiMcpController::removeAssetsFromStacks(const QStringList& assetIds) {
    if (assetIds.isEmpty() || !m_engine || !m_engine->engineHandle().isValid() || !m_library ||
        !m_library->libraryOpen()) {
        return;
    }
    const QJsonObject payload{
        {QStringLiteral("action"), QStringLiteral("remove")},
        {QStringLiteral("assetIds"), QJsonArray::fromStringList(assetIds)},
    };
    const QByteArray dbUtf8 = m_library->currentDbPath().toUtf8();
    const QByteArray body = JsonUtil::toCompact(payload);
    const QString curStackId = m_activeStackDetail.value(QStringLiteral("stack"))
                                   .toMap()
                                   .value(QStringLiteral("id"))
                                   .toString();
    dispatchForLibrary(
        m_engine->engineHandle(), m_engine->dispatcher(), this, miaopic_stack_mutate_async,
        [this, curStackId](const FfiCallResult& res) {
            if (!res.isOk()) {
                showToast(QStringLiteral("移出素材叠失败：") + res.message, QStringLiteral("error"));
                return;
            }
            showToast(QStringLiteral("已移出素材叠"), QStringLiteral("ok"));
            if (m_library) m_library->notifyDataMutated();
            if (m_stackDrawerOpen && !curStackId.isEmpty()) openStackDrawer(curStackId);
        },
        dbUtf8.constData(), m_library->readOnly(), body.constData());
}

void AiMcpController::setAssetProvenance(const QString& assetId, const QString& provenanceType) {
    if (assetId.trimmed().isEmpty() || !m_engine || !m_engine->engineHandle().isValid() ||
        !m_library || !m_library->libraryOpen()) {
        return;
    }
    if (m_library->readOnly()) {
        showToast(QStringLiteral("只读素材库禁止修改版权来源"), QStringLiteral("error"));
        return;
    }
    const QByteArray dbUtf8 = m_library->currentDbPath().toUtf8();
    const QByteArray aidUtf8 = assetId.trimmed().toUtf8();
    const QByteArray provUtf8 = provenanceType.trimmed().toUtf8();
    dispatchForLibrary(
        m_engine->engineHandle(), m_engine->dispatcher(), this, miaopic_ai_set_provenance_async,
        [this, aid = assetId.trimmed()](const FfiCallResult& res) {
            if (!res.isOk()) {
                showToast(QStringLiteral("设置版权来源失败：") + res.message, QStringLiteral("error"));
                return;
            }
            showToast(QStringLiteral("已更新版权/来源标识"), QStringLiteral("ok"));
            if (m_organize) m_organize->loadAssetDetail(aid);
            if (m_library) m_library->notifyDataMutated();
        },
        dbUtf8.constData(), m_library->readOnly(), aidUtf8.constData(), provUtf8.constData());
}

void AiMcpController::rescanAiMetadata(const QStringList& assetIds) {
    if (!m_engine || !m_engine->engineHandle().isValid() || !m_library || !m_library->libraryOpen()) {
        return;
    }
    if (m_library->readOnly()) {
        showToast(QStringLiteral("只读素材库禁止补扫写入 AI 元数据"), QStringLiteral("error"));
        return;
    }
    if (m_aiMetaRescanning) return;
    m_aiMetaRescanning = true;
    emit aiMetaRescanChanged();

    const QByteArray dbUtf8 = m_library->currentDbPath().toUtf8();
    const QByteArray idsJson = assetIds.isEmpty()
                                   ? QByteArray()
                                   : JsonUtil::toCompact(QJsonArray::fromStringList(assetIds));
    const QStringList requestedIds = assetIds;
    dispatchForLibrary(
        m_engine->engineHandle(), m_engine->dispatcher(), this, miaopic_ai_meta_rescan_async,
        [this, requestedIds](const FfiCallResult& res) {
            m_aiMetaRescanning = false;
            emit aiMetaRescanChanged();
            if (!res.isOk()) {
                showToast(QStringLiteral("EXIF / AI 参数解析失败：") + res.message,
                          QStringLiteral("error"));
                return;
            }
            const QJsonObject obj = JsonUtil::parseObject(res.payloadJsonUtf8);
            const int scanned = obj.value(QStringLiteral("scanned")).toInt();
            const int withExif = obj.value(QStringLiteral("withExifData")).toInt();
            const int withAi = obj.value(QStringLiteral("withAiData")).toInt();
            const int withC2pa = obj.value(QStringLiteral("withC2pa")).toInt();
            showToast(QStringLiteral("扫描 %1 项：识别 %2 项 EXIF / %3 项 AI 参数 / %4 项 C2PA 凭证")
                          .arg(scanned)
                          .arg(withExif)
                          .arg(withAi)
                          .arg(withC2pa),
                      (withExif > 0 || withAi > 0 || withC2pa > 0) ? QStringLiteral("ok")
                                                                   : QStringLiteral("info"));
            if (m_organize && !m_organize->activeDetailAssetId().isEmpty()) {
                const QString activeId = m_organize->activeDetailAssetId();
                if (requestedIds.isEmpty() || requestedIds.contains(activeId)) {
                    m_organize->loadAssetDetail(activeId);
                }
            }
            if (m_library && (withExif > 0 || withAi > 0 || withC2pa > 0)) {
                m_library->notifyDataMutated();
            }
        },
        dbUtf8.constData(), m_library->readOnly(), idsJson.constData(), static_cast<uint32_t>(5000));
}

}  // namespace miaopic
