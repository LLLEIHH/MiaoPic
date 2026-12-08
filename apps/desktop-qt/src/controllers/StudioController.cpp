#include "controllers/StudioController.h"

#include <QClipboard>
#include <QColor>
#include <QCoreApplication>
#include <QDir>
#include <QFileInfo>
#include <QGuiApplication>
#include <QImageReader>
#include <QJSEngine>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QMetaObject>
#include <QPointer>
#include <QRunnable>
#include <QThreadPool>

#include <algorithm>
#include <cmath>
#include <cstring>
#include <type_traits>

#include "controllers/AppShellController.h"
#include "controllers/EngineController.h"
#include "controllers/LibraryController.h"
#include "miaopic_ffi.h"
#include "providers/MediaRegistry.h"

namespace miaopic {

static_assert(!std::is_default_constructible_v<StudioController>,
              "QML_SINGLETON 必须不可默认构造，确保 Qt 6 调用 create() 工厂方法");

StudioController* StudioController::s_instance = nullptr;

StudioController::StudioController(QObject* parent) : QObject(parent) {}

void StudioController::setSingletonInstance(StudioController* instance) {
    s_instance = instance;
}

StudioController* StudioController::create(QQmlEngine* qmlEngine, QJSEngine* jsEngine) {
    Q_UNUSED(qmlEngine);
    Q_UNUSED(jsEngine);
    Q_ASSERT(s_instance != nullptr);
    QJSEngine::setObjectOwnership(s_instance, QJSEngine::CppOwnership);
    return s_instance;
}

void StudioController::initialize(EngineController* engineCtrl, LibraryController* libraryCtrl,
                                  MediaRegistry* mediaRegistry, AppShellController* shellCtrl) {
    m_engineCtrl = engineCtrl;
    m_libraryCtrl = libraryCtrl;
    m_mediaRegistry = mediaRegistry;
    m_shellCtrl = shellCtrl;
}

QString StudioController::resolveCacheRoot() const {
    if (m_mediaRegistry != nullptr && !m_mediaRegistry->cacheRoot().isEmpty()) {
        return m_mediaRegistry->cacheRoot();
    }
    return QDir::temp().filePath(QStringLiteral("miaopic-v3-cache"));
}

void StudioController::showToast(const QString& text, const QString& tone) {
    if (m_shellCtrl != nullptr) {
        m_shellCtrl->showToast(text, tone);
    }
}

QString StudioController::formatBytes(qint64 bytes) const {
    if (bytes <= 0) return QStringLiteral("0 B");
    if (bytes < 1024) return QStringLiteral("%1 B").arg(bytes);
    if (bytes < 1024LL * 1024) return QStringLiteral("%1 KB").arg(bytes / 1024.0, 0, 'f', 1);
    if (bytes < 1024LL * 1024 * 1024) {
        return QStringLiteral("%1 MB").arg(bytes / (1024.0 * 1024.0), 0, 'f', 2);
    }
    return QStringLiteral("%1 GB").arg(bytes / (1024.0 * 1024.0 * 1024.0), 0, 'f', 2);
}

QString StudioController::urlToLocalPath(const QUrl& url) const {
    return url.isLocalFile() ? QDir::toNativeSeparators(url.toLocalFile()) : url.toString();
}

// ----------------------------------------------------------------------------
// 1. 全库去重与相似聚类
// ----------------------------------------------------------------------------

void StudioController::scanDuplicates(const QString& mode, int maxDistance) {
    if (m_engineCtrl == nullptr || !m_engineCtrl->engineHandle().isValid() ||
        m_libraryCtrl == nullptr || !m_libraryCtrl->libraryOpen()) {
        showToast(QStringLiteral("请先打开素材库"), QStringLiteral("error"));
        return;
    }

    const QString normMode =
        (mode == QStringLiteral("similar")) ? QStringLiteral("similar") : QStringLiteral("exact");
    const int dist = std::clamp(maxDistance, 2, 24);
    const uint64_t seq = ++m_dupSeq;
    m_duplicateScanning = true;
    m_duplicateMode = normMode;
    emit duplicatesChanged();

    QJsonObject req{
        {QStringLiteral("mode"), normMode},
        {QStringLiteral("maxDistance"), dist},
        {QStringLiteral("maxGroups"), 120},
    };
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray cacheUtf8 = resolveCacheRoot().toUtf8();
    const QByteArray reqUtf8 = QJsonDocument(req).toJson(QJsonDocument::Compact);

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId = dispatcher.registerRequest(this, [this, seq](const FfiCallResult& res) {
        if (seq != m_dupSeq) return;
        m_duplicateScanning = false;
        if (!res.isOk()) {
            showToast(QStringLiteral("重复图扫描失败：") + res.message, QStringLiteral("error"));
            emit duplicatesChanged();
            return;
        }
        const QJsonObject obj = QJsonDocument::fromJson(res.payloadJsonUtf8).object();
        m_duplicateGroupCount = obj.value(QStringLiteral("groupCount")).toInt();
        m_duplicateRedundantCount = obj.value(QStringLiteral("redundantCount")).toInt();
        m_duplicateReclaimableText =
            formatBytes(obj.value(QStringLiteral("totalReclaimableBytes")).toInteger());

        QVariantList parsedGroups;
        const QJsonArray arr = obj.value(QStringLiteral("groups")).toArray();
        parsedGroups.reserve(arr.size());
        for (const QJsonValue& gv : arr) {
            if (!gv.isObject()) continue;
            QJsonObject g = gv.toObject();
            QVariantMap gMap = g.toVariantMap();
            gMap.insert(QStringLiteral("reclaimableText"),
                        formatBytes(g.value(QStringLiteral("reclaimableBytes")).toInteger()));
            QVariantList items;
            const QJsonArray iArr = g.value(QStringLiteral("items")).toArray();
            for (const QJsonValue& iv : iArr) {
                if (!iv.isObject()) continue;
                const QJsonObject io = iv.toObject();
                QVariantMap im = io.toVariantMap();
                const QString id = io.value(QStringLiteral("id")).toString();
                const QString absPath = io.value(QStringLiteral("absPath")).toString();
                const QString fileHash = io.value(QStringLiteral("fileHash")).toString();
                if (m_mediaRegistry != nullptr && !id.isEmpty() && !absPath.isEmpty()) {
                    m_mediaRegistry->registerSource(QStringLiteral("asset/") + id, absPath, false,
                                                    fileHash);
                }
                const int w = io.value(QStringLiteral("naturalWidth")).toInt();
                const int h = io.value(QStringLiteral("naturalHeight")).toInt();
                im.insert(QStringLiteral("thumbUrl"),
                          QStringLiteral("image://miaopic-thumb/asset/%1").arg(id));
                im.insert(QStringLiteral("dimensions"),
                          (w > 0 && h > 0) ? QStringLiteral("%1×%2").arg(w).arg(h)
                                           : QStringLiteral("—"));
                im.insert(QStringLiteral("fileSizeText"),
                          formatBytes(io.value(QStringLiteral("fileSize")).toInteger()));
                im.insert(QStringLiteral("extUpper"),
                          io.value(QStringLiteral("ext")).toString().toUpper());
                items.append(im);
            }
            gMap.insert(QStringLiteral("items"), items);
            parsedGroups.append(gMap);
        }
        m_duplicateGroups = std::move(parsedGroups);
        emit duplicatesChanged();
    });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_studio_scan_duplicates_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), cacheUtf8.constData(),
        reqUtf8.constData(), &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) {
        dispatcher.cancelRequest(reqId);
        m_duplicateScanning = false;
        emit duplicatesChanged();
    }
}

QStringList StudioController::recommendedRedundantIds() const {
    QStringList out;
    for (const QVariant& gv : m_duplicateGroups) {
        const QVariantList items = gv.toMap().value(QStringLiteral("items")).toList();
        for (const QVariant& iv : items) {
            const QVariantMap m = iv.toMap();
            if (!m.value(QStringLiteral("recommendedKeep")).toBool()) {
                const QString id = m.value(QStringLiteral("id")).toString();
                if (!id.isEmpty()) out.append(id);
            }
        }
    }
    return out;
}

void StudioController::clearDuplicates() {
    ++m_dupSeq;
    m_duplicateScanning = false;
    m_duplicateGroupCount = 0;
    m_duplicateRedundantCount = 0;
    m_duplicateReclaimableText = QStringLiteral("0 B");
    m_duplicateGroups.clear();
    emit duplicatesChanged();
}

// ----------------------------------------------------------------------------
// 2. 素材库洞察仪表盘
// ----------------------------------------------------------------------------

void StudioController::loadInsights() {
    if (m_engineCtrl == nullptr || !m_engineCtrl->engineHandle().isValid() ||
        m_libraryCtrl == nullptr || !m_libraryCtrl->libraryOpen()) {
        return;
    }
    const uint64_t seq = ++m_insightsSeq;
    m_insightsLoading = true;
    emit insightsChanged();

    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId = dispatcher.registerRequest(this, [this, seq](const FfiCallResult& res) {
        if (seq != m_insightsSeq) return;
        m_insightsLoading = false;
        if (!res.isOk()) {
            showToast(QStringLiteral("读取素材库统计失败：") + res.message, QStringLiteral("error"));
            emit insightsChanged();
            return;
        }
        const QJsonObject obj = QJsonDocument::fromJson(res.payloadJsonUtf8).object();
        QVariantMap m = obj.toVariantMap();
        m.insert(QStringLiteral("totalBytesText"),
                 formatBytes(obj.value(QStringLiteral("totalBytes")).toInteger()));
        m.insert(QStringLiteral("duplicateReclaimableText"),
                 formatBytes(obj.value(QStringLiteral("duplicateReclaimableBytes")).toInteger()));
        m_insights = std::move(m);
        emit insightsChanged();
    });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_studio_library_insights_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) {
        dispatcher.cancelRequest(reqId);
        m_insightsLoading = false;
        emit insightsChanged();
    }
}

// ----------------------------------------------------------------------------
// 3. 图像空间图钉批注
// ----------------------------------------------------------------------------

void StudioController::loadAnnotations(const QString& assetId) {
    if (assetId.isEmpty() || m_engineCtrl == nullptr || !m_engineCtrl->engineHandle().isValid() ||
        m_libraryCtrl == nullptr || !m_libraryCtrl->libraryOpen()) {
        clearAnnotations();
        return;
    }
    const uint64_t seq = ++m_annotSeq;
    m_annotationsAssetId = assetId;
    m_annotationsLoading = true;
    emit annotationsChanged();

    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray aidUtf8 = assetId.toUtf8();
    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId = dispatcher.registerRequest(this, [this, seq](const FfiCallResult& res) {
        if (seq != m_annotSeq) return;
        m_annotationsLoading = false;
        if (!res.isOk()) {
            m_annotations.clear();
            emit annotationsChanged();
            return;
        }
        const QJsonDocument doc = QJsonDocument::fromJson(res.payloadJsonUtf8);
        QVariantList list;
        if (doc.isArray()) {
            for (const QJsonValue& v : doc.array()) {
                if (v.isObject()) list.append(v.toObject().toVariantMap());
            }
        }
        m_annotations = std::move(list);
        emit annotationsChanged();
    });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_studio_annotations_list_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), aidUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) {
        dispatcher.cancelRequest(reqId);
        m_annotationsLoading = false;
        emit annotationsChanged();
    }
}

void StudioController::clearAnnotations() {
    ++m_annotSeq;
    m_annotationsLoading = false;
    m_annotationsAssetId.clear();
    m_annotations.clear();
    emit annotationsChanged();
}

void StudioController::addAnnotation(const QString& assetId, double xNorm, double yNorm,
                                     const QString& content, const QString& color) {
    if (assetId.isEmpty() || content.trimmed().isEmpty() || m_engineCtrl == nullptr ||
        !m_engineCtrl->engineHandle().isValid() || m_libraryCtrl == nullptr ||
        !m_libraryCtrl->libraryOpen() || m_libraryCtrl->readOnly()) {
        return;
    }
    QJsonObject req{
        {QStringLiteral("assetId"), assetId},
        {QStringLiteral("xNorm"), std::clamp(xNorm, 0.0, 1.0)},
        {QStringLiteral("yNorm"), std::clamp(yNorm, 0.0, 1.0)},
        {QStringLiteral("content"), content.trimmed()},
        {QStringLiteral("color"), color.isEmpty() ? QStringLiteral("#FF5A1F") : color},
    };
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray reqUtf8 = QJsonDocument(req).toJson(QJsonDocument::Compact);

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId = dispatcher.registerRequest(this, [this, assetId](const FfiCallResult& res) {
        if (!res.isOk()) {
            showToast(QStringLiteral("添加图钉批注失败：") + res.message, QStringLiteral("error"));
            return;
        }
        showToast(QStringLiteral("已添加空间图钉批注"), QStringLiteral("ok"));
        if (m_annotationsAssetId == assetId) {
            loadAnnotations(assetId);
        }
    });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_studio_annotation_add_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), reqUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) dispatcher.cancelRequest(reqId);
}

void StudioController::updateAnnotation(const QString& id, const QString& content,
                                        const QString& color) {
    if (id.isEmpty() || m_engineCtrl == nullptr || !m_engineCtrl->engineHandle().isValid() ||
        m_libraryCtrl == nullptr || !m_libraryCtrl->libraryOpen() || m_libraryCtrl->readOnly()) {
        return;
    }
    QJsonObject req{{QStringLiteral("id"), id}};
    if (!content.trimmed().isEmpty()) req.insert(QStringLiteral("content"), content.trimmed());
    if (!color.trimmed().isEmpty()) req.insert(QStringLiteral("color"), color.trimmed());

    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray reqUtf8 = QJsonDocument(req).toJson(QJsonDocument::Compact);
    const QString aid = m_annotationsAssetId;

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId = dispatcher.registerRequest(this, [this, aid](const FfiCallResult& res) {
        if (!res.isOk()) {
            showToast(QStringLiteral("更新批注失败：") + res.message, QStringLiteral("error"));
            return;
        }
        if (!aid.isEmpty() && m_annotationsAssetId == aid) loadAnnotations(aid);
    });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_studio_annotation_update_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), reqUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) dispatcher.cancelRequest(reqId);
}

void StudioController::deleteAnnotation(const QString& id) {
    if (id.isEmpty() || m_engineCtrl == nullptr || !m_engineCtrl->engineHandle().isValid() ||
        m_libraryCtrl == nullptr || !m_libraryCtrl->libraryOpen() || m_libraryCtrl->readOnly()) {
        return;
    }
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray idUtf8 = id.toUtf8();
    const QString aid = m_annotationsAssetId;

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId = dispatcher.registerRequest(this, [this, aid](const FfiCallResult& res) {
        if (!res.isOk()) {
            showToast(QStringLiteral("删除批注失败：") + res.message, QStringLiteral("error"));
            return;
        }
        showToast(QStringLiteral("已删除图钉批注"), QStringLiteral("info"));
        if (!aid.isEmpty() && m_annotationsAssetId == aid) loadAnnotations(aid);
    });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_studio_annotation_delete_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), idUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) dispatcher.cancelRequest(reqId);
}

// ----------------------------------------------------------------------------
// 4. 批量转码 / 缩放 / 模板重命名导出
// ----------------------------------------------------------------------------

void StudioController::runBatchExport(const QStringList& assetIds, const QString& destDirOrUrl,
                                      const QString& format, int quality, int maxEdge,
                                      const QString& renamePattern) {
    if (assetIds.isEmpty() || m_engineCtrl == nullptr || !m_engineCtrl->engineHandle().isValid() ||
        m_libraryCtrl == nullptr || !m_libraryCtrl->libraryOpen()) {
        return;
    }
    QString destDir = destDirOrUrl.trimmed();
    if (destDir.startsWith(QStringLiteral("file:"), Qt::CaseInsensitive)) {
        destDir = QDir::toNativeSeparators(QUrl(destDir).toLocalFile());
    }
    if (destDir.isEmpty()) {
        showToast(QStringLiteral("请选择导出目录"), QStringLiteral("error"));
        return;
    }

    m_exportRunning = true;
    m_lastExportSummary = QStringLiteral("正在导出 %1 项...").arg(assetIds.size());
    emit exportStateChanged();

    QJsonObject req{
        {QStringLiteral("assetIds"), QJsonArray::fromStringList(assetIds)},
        {QStringLiteral("destDir"), destDir},
        {QStringLiteral("format"), format.isEmpty() ? QStringLiteral("original") : format},
        {QStringLiteral("quality"), std::clamp(quality, 50, 100)},
        {QStringLiteral("maxEdge"), std::max(0, maxEdge)},
        {QStringLiteral("renamePattern"),
         renamePattern.trimmed().isEmpty() ? QStringLiteral("{name}") : renamePattern.trimmed()},
    };
    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray reqUtf8 = QJsonDocument(req).toJson(QJsonDocument::Compact);

    QString firstExportLabel;
    if (!assetIds.isEmpty()) {
        const QVariantMap firstMeta = m_libraryCtrl->assetById(assetIds.first());
        const QString origName = firstMeta.value(QStringLiteral("fileName")).toString().trimmed();
        if (!origName.isEmpty()) {
            const QString normFmt = format.trimmed().toLower();
            if (normFmt.isEmpty() || normFmt == QStringLiteral("original")) {
                firstExportLabel = origName;
            } else {
                const QString outExt =
                    (normFmt == QStringLiteral("jpeg")) ? QStringLiteral("jpg") : normFmt;
                const QString stem = QFileInfo(origName).completeBaseName();
                firstExportLabel = stem.isEmpty() ? origName : (stem + QLatin1Char('.') + outExt);
            }
        }
    }

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId =
        dispatcher.registerRequest(this, [this, firstExportLabel](const FfiCallResult& res) {
            m_exportRunning = false;
            if (!res.isOk()) {
                m_lastExportSummary = QStringLiteral("导出失败：") + res.message;
                emit exportStateChanged();
                showToast(m_lastExportSummary, QStringLiteral("error"));
                emit batchExportFinished(false, m_lastExportSummary);
                return;
            }
            const QJsonObject obj = QJsonDocument::fromJson(res.payloadJsonUtf8).object();
            const int exported = obj.value(QStringLiteral("exported")).toInt();
            const int failed = obj.value(QStringLiteral("failed")).toInt();
            m_lastExportSummary =
                failed > 0 ? QStringLiteral("成功导出 %1 项，失败 %2 项").arg(exported).arg(failed)
                           : QStringLiteral("已高速导出 %1 项素材").arg(exported);
            emit exportStateChanged();
            if (exported > 0 && m_shellCtrl != nullptr) {
                QString notice;
                if (exported == 1 && !firstExportLabel.isEmpty()) {
                    notice = failed == 0
                                 ? QStringLiteral("已成功导出 %1").arg(firstExportLabel)
                                 : QStringLiteral("已成功导出 %1（失败 %2 张）")
                                       .arg(firstExportLabel)
                                       .arg(failed);
                } else if (!firstExportLabel.isEmpty()) {
                    notice = failed == 0
                                 ? QStringLiteral("已成功导出 %1 等 %2 张图片")
                                       .arg(firstExportLabel)
                                       .arg(exported)
                                 : QStringLiteral("已成功导出 %1 等 %2 张图片（失败 %3 张）")
                                       .arg(firstExportLabel)
                                       .arg(exported)
                                       .arg(failed);
                } else {
                    notice = QStringLiteral("已成功导出 %1 张图片").arg(exported);
                }
                m_shellCtrl->showDockNotice(notice);
            } else {
                showToast(m_lastExportSummary, QStringLiteral("error"));
            }
            emit batchExportFinished(failed == 0, m_lastExportSummary);
        });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_studio_batch_export_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), reqUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) {
        dispatcher.cancelRequest(reqId);
        m_exportRunning = false;
        m_lastExportSummary = submit.message;
        emit exportStateChanged();
    }
}

// ----------------------------------------------------------------------------
// 5. Lightbox 实时像素吸管
// ----------------------------------------------------------------------------

void StudioController::prepareSampleImage(const QString& absPath, const QString& assetId) {
    if (absPath.isEmpty()) {
        return;
    }
    if (m_cachedSamplePath == absPath && !m_cachedSampleImage.isNull()) {
        return;
    }
    // 1) 0ms 优先复用 MediaRegistry 中 Lightbox 已驻留的高清预览 QImage
    if (m_mediaRegistry != nullptr && !assetId.isEmpty()) {
        QImage cachedPreview;
        if (m_mediaRegistry->lookupPreviewImage(QStringLiteral("asset/") + assetId,
                                                &cachedPreview) &&
            !cachedPreview.isNull()) {
            m_cachedSamplePath = absPath;
            m_sampleLoadingPath.clear();
            m_cachedSampleImage = cachedPreview.convertToFormat(QImage::Format_RGBA8888);
            emit sampleImageReady(absPath);
            return;
        }
    }
    if (m_sampleLoadingPath == absPath) {
        return;
    }

    const uint64_t seq = ++m_sampleSeq;
    m_sampleLoadingPath = absPath;
    const QString cacheRoot = resolveCacheRoot();
    QPointer<StudioController> self(this);
    QThreadPool* targetPool = (m_mediaRegistry != nullptr && m_mediaRegistry->decodePool() != nullptr)
                                  ? m_mediaRegistry->decodePool()
                                  : QThreadPool::globalInstance();

    targetPool->start(QRunnable::create([self, seq, absPath, cacheRoot]() {
        QImage decoded;
        {
            QImageReader reader(absPath);
            reader.setAutoTransform(true);
            const QSize origSz = reader.size();
            constexpr int kMaxSampleEdge = 2560;
            if (origSz.isValid() &&
                (origSz.width() > kMaxSampleEdge || origSz.height() > kMaxSampleEdge)) {
                reader.setScaledSize(
                    origSz.scaled(kMaxSampleEdge, kMaxSampleEdge, Qt::KeepAspectRatio));
            }
            QImage img = reader.read();
            if (!img.isNull()) {
                decoded = img.convertToFormat(QImage::Format_RGBA8888);
            }
        }
        // 非 Qt 原生格式（PSD/RAW/HDR/AVIF/EXR 等）在后台线程经 Rust 解码并缓存为 RGBA8888
        if (decoded.isNull()) {
            const QByteArray srcUtf8 = absPath.toUtf8();
            const QByteArray cacheUtf8 = cacheRoot.toUtf8();
            MiaoFfiImageResult ffiRes = miaopic_media_resolve_preview_fast(
                0, srcUtf8.constData(), cacheUtf8.constData(), nullptr, 2560);
            const uint64_t expectedBytes =
                static_cast<uint64_t>(ffiRes.width) * static_cast<uint64_t>(ffiRes.height) * 4ULL;
            if (ffiRes.status.code == MiaoFfiErrorCode_Ok && ffiRes.rgba_ptr != nullptr &&
                ffiRes.width > 0 && ffiRes.height > 0 &&
                static_cast<uint64_t>(ffiRes.rgba_len) >= expectedBytes) {
                const QImage::Format fmt = ffiRes.premultiplied
                                               ? QImage::Format_RGBA8888_Premultiplied
                                               : QImage::Format_RGBA8888;
                QImage view(static_cast<const uchar*>(ffiRes.rgba_ptr),
                            static_cast<int>(ffiRes.width), static_cast<int>(ffiRes.height),
                            static_cast<qsizetype>(ffiRes.width) * 4, fmt);
                decoded = view.convertToFormat(QImage::Format_RGBA8888);
            }
            miaopic_ffi_image_result_free(ffiRes);
        }

        if (QObject* app = QCoreApplication::instance(); app != nullptr) {
            QMetaObject::invokeMethod(
                app,
                [self, seq, absPath, img = std::move(decoded)]() mutable {
                    if (!self || seq != self->m_sampleSeq) {
                        return;
                    }
                    self->m_sampleLoadingPath.clear();
                    if (!img.isNull()) {
                        self->m_cachedSamplePath = absPath;
                        self->m_cachedSampleImage = std::move(img);
                        emit self->sampleImageReady(absPath);
                    }
                },
                Qt::QueuedConnection);
        }
    }));
}

QVariantMap StudioController::samplePixel(const QString& absPath, double normX, double normY) {
    if (absPath.isEmpty()) return {};
    const double cx = std::clamp(normX, 0.0, 1.0);
    const double cy = std::clamp(normY, 0.0, 1.0);

    if (m_cachedSamplePath != absPath || m_cachedSampleImage.isNull()) {
        prepareSampleImage(absPath);
        return QVariantMap{{QStringLiteral("loading"), true}};
    }

    if (m_cachedSampleImage.width() > 0 && m_cachedSampleImage.height() > 0) {
        const int px =
            std::clamp(static_cast<int>(std::lround(cx * (m_cachedSampleImage.width() - 1))), 0,
                       m_cachedSampleImage.width() - 1);
        const int py =
            std::clamp(static_cast<int>(std::lround(cy * (m_cachedSampleImage.height() - 1))), 0,
                       m_cachedSampleImage.height() - 1);
        const QColor col = m_cachedSampleImage.pixelColor(px, py);
        const QString hex = col.name(QColor::HexRgb).toUpper();
        const int h = std::max(0, col.hslHue());
        const int s = static_cast<int>(std::lround(col.hslSaturationF() * 100.0));
        const int l = static_cast<int>(std::lround(col.lightnessF() * 100.0));
        return QVariantMap{
            {QStringLiteral("hex"), hex},
            {QStringLiteral("r"), col.red()},
            {QStringLiteral("g"), col.green()},
            {QStringLiteral("b"), col.blue()},
            {QStringLiteral("h"), h},
            {QStringLiteral("s"), s},
            {QStringLiteral("l"), l},
            {QStringLiteral("px"), px},
            {QStringLiteral("py"), py},
            {QStringLiteral("width"), m_cachedSampleImage.width()},
            {QStringLiteral("height"), m_cachedSampleImage.height()},
        };
    }

    return {};
}

void StudioController::clearSampleCache() {
    ++m_sampleSeq;
    m_cachedSamplePath.clear();
    m_sampleLoadingPath.clear();
    m_cachedSampleImage = QImage();
}

// ----------------------------------------------------------------------------
// 6. 多格式色板导出
// ----------------------------------------------------------------------------

void StudioController::copyPaletteAs(const QVariantList& palettes, const QString& format) {
    QStringList hexes;
    for (const QVariant& v : palettes) {
        const QString h = v.toMap().value(QStringLiteral("hex")).toString().trimmed().toUpper();
        if (!h.isEmpty()) hexes.append(h);
    }
    if (hexes.isEmpty()) {
        showToast(QStringLiteral("当前素材暂无主色调数据"), QStringLiteral("info"));
        return;
    }

    QString out;
    QString label;
    if (format == QStringLiteral("css")) {
        QStringList lines{QStringLiteral(":root {")};
        for (int i = 0; i < hexes.size(); ++i) {
            lines.append(QStringLiteral("  --palette-%1: %2;").arg(i + 1).arg(hexes[i]));
        }
        lines.append(QStringLiteral("}"));
        out = lines.join(QStringLiteral("\n"));
        label = QStringLiteral("CSS 变量色板");
    } else if (format == QStringLiteral("json")) {
        out = QString::fromUtf8(
            QJsonDocument(QJsonArray::fromStringList(hexes)).toJson(QJsonDocument::Indented));
        label = QStringLiteral("JSON 色板");
    } else if (format == QStringLiteral("tailwind")) {
        QStringList lines{QStringLiteral("colors: {")};
        for (int i = 0; i < hexes.size(); ++i) {
            lines.append(QStringLiteral("  '%1': '%2',").arg((i + 1) * 100).arg(hexes[i]));
        }
        lines.append(QStringLiteral("}"));
        out = lines.join(QStringLiteral("\n"));
        label = QStringLiteral("Tailwind 色板");
    } else {
        out = hexes.join(QStringLiteral(", "));
        label = QStringLiteral("HEX 色板");
    }

    if (QClipboard* cb = QGuiApplication::clipboard(); cb != nullptr) {
        cb->setText(out);
        showToast(QStringLiteral("已复制 %1（%2 色）").arg(label).arg(hexes.size()),
                  QStringLiteral("ok"));
    }
}

}  // namespace miaopic
