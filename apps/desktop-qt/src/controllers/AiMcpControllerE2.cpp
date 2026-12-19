#include "controllers/AiMcpController.h"

#include <QJsonArray>
#include <QJsonObject>

#include "controllers/AppShellController.h"
#include "controllers/EngineController.h"
#include "controllers/LibraryController.h"
#include "miaopic_ffi.h"

namespace miaopic {

void AiMcpController::applyE2StatusObject(const QJsonObject& obj) {
    if (obj.contains(QStringLiteral("localAi"))) {
        const QJsonObject localObj = obj.value(QStringLiteral("localAi")).toObject();
        m_localAiConfig = localObj.toVariantMap();
        if (!m_rawConfig.isEmpty()) {
            m_rawConfig.insert(QStringLiteral("localAi"), localObj);
        }
    }
    if (obj.contains(QStringLiteral("hardware"))) {
        m_hardwareProfile = obj.value(QStringLiteral("hardware")).toObject().toVariantMap();
    }
    if (obj.contains(QStringLiteral("guardDecision"))) {
        m_vramGuardDecision = obj.value(QStringLiteral("guardDecision")).toObject().toVariantMap();
    }
    if (obj.contains(QStringLiteral("worker"))) {
        m_localWorkerStatus = obj.value(QStringLiteral("worker")).toObject().toVariantMap();
    }
    if (obj.contains(QStringLiteral("modelPacks"))) {
        m_modelPacks = JsonUtil::toVariantMapList(obj.value(QStringLiteral("modelPacks")).toArray());
    }
    if (obj.contains(QStringLiteral("vectorStats")) &&
        obj.value(QStringLiteral("vectorStats")).isObject()) {
        m_vectorStats = obj.value(QStringLiteral("vectorStats")).toObject().toVariantMap();
    }
    emit localAiStateChanged();
}

void AiMcpController::refreshLocalAiStatus() {
    if (!m_engine || !m_engine->engineHandle().isValid() || m_configDir.isEmpty()) return;
    const QByteArray dirUtf8 = m_configDir.toUtf8();
    const QByteArray dbUtf8 = (m_library && m_library->libraryOpen())
                                  ? m_library->currentDbPath().toUtf8()
                                  : QByteArray();
    FfiAsync::dispatch(
        m_engine->engineHandle(), m_engine->dispatcher(), this, miaopic_e2_status_async,
        [this](const FfiCallResult& res) {
            if (!res.isOk()) return;
            applyE2StatusObject(JsonUtil::parseObject(res.payloadJsonUtf8));
        },
        dirUtf8.constData(), FfiAsync::cStrOrNull(dbUtf8));
}

void AiMcpController::saveLocalAiConfig(const QVariantMap& patch) {
    if (!m_engine || !m_engine->engineHandle().isValid() || m_configDir.isEmpty()) return;
    QVariantMap merged = m_localAiConfig;
    for (auto it = patch.cbegin(); it != patch.cend(); ++it) {
        merged.insert(it.key(), it.value());
    }
    const QJsonObject obj = QJsonObject::fromVariantMap(merged);
    const QByteArray dirUtf8 = m_configDir.toUtf8();
    const QByteArray body = JsonUtil::toCompact(obj);
    FfiAsync::dispatch(
        m_engine->engineHandle(), m_engine->dispatcher(), this, miaopic_e2_save_local_config_async,
        [this](const FfiCallResult& res) {
            if (!res.isOk()) {
                showToast(QStringLiteral("保存本地推理配置失败：%1").arg(res.message),
                          QStringLiteral("error"));
                return;
            }
            applyE2StatusObject(JsonUtil::parseObject(res.payloadJsonUtf8));
            showToast(QStringLiteral("本地多模态与显存礼仪设置已保存"), QStringLiteral("ok"));
            refreshLocalAiStatus();
        },
        dirUtf8.constData(), body.constData());
}

void AiMcpController::setLocalModelTier(const QString& tier) {
    if (!m_engine || !m_engine->engineHandle().isValid() || m_configDir.isEmpty()) return;
    const QJsonObject payload{
        {QStringLiteral("action"), QStringLiteral("set_tier")},
        {QStringLiteral("tier"), tier.trimmed().toLower()},
    };
    const QByteArray dirUtf8 = m_configDir.toUtf8();
    const QByteArray body = JsonUtil::toCompact(payload);
    FfiAsync::dispatch(
        m_engine->engineHandle(), m_engine->dispatcher(), this, miaopic_e2_manage_model_pack_async,
        [this, t = tier.trimmed().toLower()](const FfiCallResult& res) {
            if (!res.isOk()) {
                showToast(QStringLiteral("切换模型档位失败：%1").arg(res.message),
                          QStringLiteral("error"));
                return;
            }
            applyE2StatusObject(JsonUtil::parseObject(res.payloadJsonUtf8));
            const QString label = t == QStringLiteral("pro")
                                      ? QStringLiteral("高精度多语档 Pro")
                                      : (t == QStringLiteral("lite")
                                             ? QStringLiteral("轻量流畅档 Lite")
                                             : QStringLiteral("自动硬件推荐"));
            showToast(QStringLiteral("本地模型档位已切换为：%1").arg(label), QStringLiteral("ok"));
            refreshLocalAiStatus();
        },
        dirUtf8.constData(), body.constData());
}

void AiMcpController::downloadModelPack(const QString& tier) {
    if (m_aiTaskRunning) {
        showToast(QStringLiteral("已有后台 AI 任务正在执行，请稍候"), QStringLiteral("info"));
        return;
    }
    if (!m_engine || !m_engine->engineHandle().isValid() || m_configDir.isEmpty()) return;
    const QString norm = tier.trimmed().toLower() == QStringLiteral("pro")
                             ? QStringLiteral("pro")
                             : QStringLiteral("lite");
    m_aiTaskRunning = true;
    m_aiTaskLabel = norm == QStringLiteral("pro")
                        ? QStringLiteral("下载高精度多语档模型包 (Pro)")
                        : QStringLiteral("下载轻量流畅档模型包 (Lite)");
    m_aiTaskDone = 0;
    m_aiTaskTotal = 5;
    m_aiTaskCurrentItem.clear();
    emit aiTaskChanged();

    const QJsonObject payload{
        {QStringLiteral("action"), QStringLiteral("download")},
        {QStringLiteral("tier"), norm},
    };
    const QByteArray dirUtf8 = m_configDir.toUtf8();
    const QByteArray body = JsonUtil::toCompact(payload);
    FfiAsync::dispatch(
        m_engine->engineHandle(), m_engine->dispatcher(), this, miaopic_e2_manage_model_pack_async,
        [this, norm](const FfiCallResult& res) {
            m_aiTaskRunning = false;
            emit aiTaskChanged();
            if (!res.isOk()) {
                showToast(QStringLiteral("模型包下载失败：%1").arg(res.message),
                          QStringLiteral("error"));
                refreshLocalAiStatus();
                return;
            }
            showToast(QStringLiteral("%1 模型包下载校验完成").arg(norm.toUpper()),
                      QStringLiteral("ok"));
            refreshLocalAiStatus();
        },
        dirUtf8.constData(), body.constData());
}

void AiMcpController::importLocalModelDir(const QString& tier, const QString& srcDir) {
    if (!m_engine || !m_engine->engineHandle().isValid() || m_configDir.isEmpty() ||
        srcDir.trimmed().isEmpty()) {
        return;
    }
    const QJsonObject payload{
        {QStringLiteral("action"), QStringLiteral("import_dir")},
        {QStringLiteral("tier"), tier.trimmed().toLower()},
        {QStringLiteral("srcDir"), srcDir.trimmed()},
    };
    const QByteArray dirUtf8 = m_configDir.toUtf8();
    const QByteArray body = JsonUtil::toCompact(payload);
    FfiAsync::dispatch(
        m_engine->engineHandle(), m_engine->dispatcher(), this, miaopic_e2_manage_model_pack_async,
        [this](const FfiCallResult& res) {
            if (!res.isOk()) {
                showToast(QStringLiteral("导入本地模型目录失败：%1").arg(res.message),
                          QStringLiteral("error"));
                return;
            }
            const int cnt =
                JsonUtil::parseObject(res.payloadJsonUtf8).value(QStringLiteral("copiedFiles")).toInt();
            showToast(QStringLiteral("已导入 %1 个本地模型/运行时文件").arg(cnt),
                      QStringLiteral("ok"));
            refreshLocalAiStatus();
        },
        dirUtf8.constData(), body.constData());
}

void AiMcpController::uninstallModelPack(const QString& tier) {
    if (!m_engine || !m_engine->engineHandle().isValid() || m_configDir.isEmpty()) return;
    const QJsonObject payload{
        {QStringLiteral("action"), QStringLiteral("uninstall")},
        {QStringLiteral("tier"), tier.trimmed().toLower()},
    };
    const QByteArray dirUtf8 = m_configDir.toUtf8();
    const QByteArray body = JsonUtil::toCompact(payload);
    FfiAsync::dispatch(
        m_engine->engineHandle(), m_engine->dispatcher(), this, miaopic_e2_manage_model_pack_async,
        [this, t = tier.trimmed().toUpper()](const FfiCallResult& res) {
            if (!res.isOk()) {
                showToast(QStringLiteral("卸载模型包失败：%1").arg(res.message),
                          QStringLiteral("error"));
                return;
            }
            applyE2StatusObject(JsonUtil::parseObject(res.payloadJsonUtf8));
            showToast(QStringLiteral("已卸载 %1 模型包并释放磁盘空间").arg(t),
                      QStringLiteral("ok"));
            refreshLocalAiStatus();
        },
        dirUtf8.constData(), body.constData());
}

void AiMcpController::stopLocalWorker() {
    if (!m_engine || !m_engine->engineHandle().isValid()) return;
    FfiAsync::dispatch(
        m_engine->engineHandle(), m_engine->dispatcher(), this, miaopic_e2_stop_worker_async,
        [this](const FfiCallResult& res) {
            if (!res.isOk()) return;
            const bool stopped =
                JsonUtil::parseObject(res.payloadJsonUtf8).value(QStringLiteral("stopped")).toBool();
            showToast(stopped ? QStringLiteral("本地推理子进程已退出，显存已 100% 释放")
                              : QStringLiteral("当前本地推理子进程处于休眠态（0 显存占用）"),
                      QStringLiteral("ok"));
            refreshLocalAiStatus();
        });
}

void AiMcpController::buildVisualIndex(const QStringList& assetIds) {
    if (m_aiTaskRunning) {
        showToast(QStringLiteral("已有后台 AI 任务正在执行"), QStringLiteral("info"));
        return;
    }
    if (!m_engine || !m_engine->engineHandle().isValid() || !m_library || !m_library->libraryOpen()) {
        return;
    }
    if (m_library->readOnly()) {
        showToast(QStringLiteral("只读素材库禁止写入视觉向量索引"), QStringLiteral("error"));
        return;
    }

    m_aiTaskRunning = true;
    m_aiTaskLabel = QStringLiteral("构建本地视觉向量索引");
    m_aiTaskDone = 0;
    m_aiTaskTotal = assetIds.size();
    m_aiTaskCurrentItem.clear();
    emit aiTaskChanged();

    const QByteArray dirUtf8 = m_configDir.toUtf8();
    const QByteArray dbUtf8 = m_library->currentDbPath().toUtf8();
    const QByteArray idsUtf8 =
        assetIds.isEmpty() ? QByteArray() : JsonUtil::toCompact(QJsonArray::fromStringList(assetIds));
    const bool ro = m_library->readOnly();

    FfiAsync::dispatch(
        m_engine->engineHandle(), m_engine->dispatcher(), this, miaopic_e2_build_visual_index_async,
        [this](const FfiCallResult& res) {
            m_aiTaskRunning = false;
            emit aiTaskChanged();
            if (!res.isOk()) {
                showToast(QStringLiteral("构建本地视觉索引失败：%1").arg(res.message),
                          QStringLiteral("error"));
                refreshLocalAiStatus();
                return;
            }
            const QJsonObject obj = JsonUtil::parseObject(res.payloadJsonUtf8);
            const int indexed = obj.value(QStringLiteral("indexed")).toInt(0);
            const int failed = obj.value(QStringLiteral("failed")).toInt(0);
            const bool paused = obj.value(QStringLiteral("pausedByVramGuard")).toBool(false);
            const QString notice = obj.value(QStringLiteral("guardNotice")).toString();
            if (paused) {
                showToast(QStringLiteral("显存礼仪自动让步：%1（已完成 %2 项）")
                              .arg(notice)
                              .arg(indexed),
                          QStringLiteral("warn"));
            } else {
                showToast(QStringLiteral("本地视觉索引已更新：%1 项已向量化%2")
                              .arg(indexed)
                              .arg(failed > 0 ? QStringLiteral("，失败 %1 项").arg(failed)
                                              : QString()),
                          failed > 0 ? QStringLiteral("warn") : QStringLiteral("ok"));
            }
            refreshSemanticStats();
            refreshLocalAiStatus();
        },
        dirUtf8.constData(), dbUtf8.constData(), ro, FfiAsync::cStrOrNull(idsUtf8));
}

void AiMcpController::runLocalOcr(const QStringList& assetIds) {
    if (m_aiTaskRunning) {
        showToast(QStringLiteral("已有后台 AI 任务正在执行"), QStringLiteral("info"));
        return;
    }
    if (!m_engine || !m_engine->engineHandle().isValid() || !m_library || !m_library->libraryOpen()) {
        return;
    }
    if (m_library->readOnly()) {
        showToast(QStringLiteral("只读素材库禁止写入 OCR 结果"), QStringLiteral("error"));
        return;
    }

    m_aiTaskRunning = true;
    m_aiTaskLabel = QStringLiteral("本地离线 OCR 识别");
    m_aiTaskDone = 0;
    m_aiTaskTotal = assetIds.size();
    m_aiTaskCurrentItem.clear();
    emit aiTaskChanged();

    const QByteArray dirUtf8 = m_configDir.toUtf8();
    const QByteArray dbUtf8 = m_library->currentDbPath().toUtf8();
    const QByteArray idsUtf8 =
        assetIds.isEmpty() ? QByteArray() : JsonUtil::toCompact(QJsonArray::fromStringList(assetIds));
    const bool ro = m_library->readOnly();

    FfiAsync::dispatch(
        m_engine->engineHandle(), m_engine->dispatcher(), this, miaopic_e2_run_local_ocr_async,
        [this](const FfiCallResult& res) {
            m_aiTaskRunning = false;
            emit aiTaskChanged();
            if (!res.isOk()) {
                showToast(QStringLiteral("本地 OCR 执行失败：%1").arg(res.message),
                          QStringLiteral("error"));
                return;
            }
            const QJsonObject obj = JsonUtil::parseObject(res.payloadJsonUtf8);
            const int updated = obj.value(QStringLiteral("updated")).toInt(0);
            const QString notice = obj.value(QStringLiteral("notice")).toString();
            if (!notice.isEmpty() && updated == 0) {
                showToast(notice, QStringLiteral("info"));
            } else {
                showToast(QStringLiteral("本地 OCR 完成：已写入 %1 项画面文字索引").arg(updated),
                          QStringLiteral("ok"));
            }
            refreshLocalAiStatus();
        },
        dirUtf8.constData(), dbUtf8.constData(), ro, FfiAsync::cStrOrNull(idsUtf8));
}

void AiMcpController::runCropVisualSearch(const QString& assetId, double xNorm, double yNorm,
                                          double wNorm, double hNorm, const QString& omniQuery) {
    if (assetId.trimmed().isEmpty() || !m_engine || !m_engine->engineHandle().isValid() ||
        !m_library || !m_library->libraryOpen()) {
        return;
    }
    m_cropSearching = true;
    emit cropSearchChanged();

    const QByteArray dirUtf8 = m_configDir.toUtf8();
    const QByteArray dbUtf8 = m_library->currentDbPath().toUtf8();
    const QByteArray aidUtf8 = assetId.trimmed().toUtf8();
    const QByteArray omniUtf8 = omniQuery.trimmed().toUtf8();
    const QByteArray fidUtf8 = m_library->activeFolderId().toUtf8();

    FfiAsync::dispatch(
        m_engine->engineHandle(), m_engine->dispatcher(), this,
        miaopic_e2_crop_visual_search_async,
        [this](const FfiCallResult& res) {
            m_cropSearching = false;
            if (!res.isOk()) {
                emit cropSearchChanged();
                showToast(QStringLiteral("局部视觉搜图失败：%1").arg(res.message),
                          QStringLiteral("error"));
                return;
            }
            const QJsonObject obj = JsonUtil::parseObject(res.payloadJsonUtf8);
            m_cropSearchEngine = obj.value(QStringLiteral("engine")).toString();
            m_cropSearchTotalIndexed = obj.value(QStringLiteral("totalIndexedVisual")).toInt(0);
            m_cropSearchHits =
                JsonUtil::toVariantMapList(obj.value(QStringLiteral("hits")).toArray());
            emit cropSearchChanged();
            if (m_cropSearchTotalIndexed == 0) {
                showToast(QStringLiteral("素材库尚未构建视觉向量索引，请先点击「构建本地视觉索引」"),
                          QStringLiteral("info"));
            } else {
                showToast(QStringLiteral("局部视觉匹配完成：命中 %1 项相似素材")
                              .arg(m_cropSearchHits.size()),
                          QStringLiteral("ok"));
            }
            refreshLocalAiStatus();
        },
        dirUtf8.constData(), dbUtf8.constData(), aidUtf8.constData(), static_cast<float>(xNorm),
        static_cast<float>(yNorm), static_cast<float>(wNorm), static_cast<float>(hNorm),
        FfiAsync::cStrOrNull(omniUtf8), FfiAsync::cStrOrNull(fidUtf8), static_cast<uint32_t>(24));
}

void AiMcpController::clearCropSearchResults() {
    m_cropSearching = false;
    m_cropSearchHits.clear();
    emit cropSearchChanged();
}

}  // namespace miaopic
