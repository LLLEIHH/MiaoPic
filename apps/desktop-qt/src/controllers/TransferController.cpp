#include "controllers/TransferController.h"

#include <QClipboard>
#include <QColorSpace>
#include <QDateTime>
#include <QDesktopServices>
#include <QDir>
#include <QDrag>
#include <QFile>
#include <QFileInfo>
#include <QGuiApplication>
#include <QImage>
#include <QMimeData>
#include <QPainter>
#include <QPixmap>
#include <QProcess>
#include <QVariantMap>

#ifdef Q_OS_WIN
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#endif

#include "controllers/AppShellController.h"
#include "controllers/LibraryController.h"
#include "miaopic_ffi.h"
#include "providers/MediaImageProvider.h"
#include "providers/MediaRegistry.h"

namespace miaopic {

namespace {

bool isExtInList(const QString& extLower, std::initializer_list<const char*> exts) {
    return std::any_of(exts.begin(), exts.end(),
                       [&](const char* e) { return extLower == QLatin1String(e); });
}

bool isRawExtension(const QString& extLower) {
    return isExtInList(extLower, {"dng", "cr2", "cr3", "crw", "nef", "nrw", "arw", "srf",
                                  "sr2", "raf", "orf", "rw2", "pef", "srw", "3fr", "fff",
                                  "iiq", "rwl", "erf", "dcr", "kdc", "mrw", "x3f", "raw"});
}

QImage decodeViaRustPreview(const QString& absPath, const QString& cacheRoot, QString* outErr) {
    MediaLoadState st;
    const QImage img = decodeRustPreviewToImage(absPath, cacheRoot, 2560, &st);
    if (img.isNull()) {
        if (outErr != nullptr) {
            *outErr = st.errorMessage.isEmpty() ? QStringLiteral("Rust 预览解码失败") : st.errorMessage;
        }
        return {};
    }
    QImage owned = img.convertToFormat(QImage::Format_ARGB32);
    owned.setColorSpace(QColorSpace::SRgb);
    return owned;
}

void cleanupOldDragSessions(const QString& dragRootDir, qint64 maxAgeSecs = 1800) {
    QDir root(dragRootDir);
    if (!root.exists()) return;
    const QDateTime cutoff = QDateTime::currentDateTimeUtc().addSecs(-maxAgeSecs);
    for (const QFileInfo& info : root.entryInfoList(QDir::Dirs | QDir::NoDotAndDotDot)) {
        if (info.lastModified().toUTC() < cutoff) {
            QDir(info.absoluteFilePath()).removeRecursively();
        }
    }
}

QString uniqueTargetPath(const QDir& sessionDir, const QString& fileName) {
    const QString direct = sessionDir.filePath(fileName);
    if (!QFileInfo::exists(direct)) return direct;
    const QFileInfo fi(fileName);
    const QString stem = fi.completeBaseName();
    const QString suffix = fi.suffix();
    for (int i = 1; i < 10000; ++i) {
        const QString cand = sessionDir.filePath(
            suffix.isEmpty() ? QStringLiteral("%1 (%2)").arg(stem).arg(i)
                             : QStringLiteral("%1 (%2).%3").arg(stem).arg(i).arg(suffix));
        if (!QFileInfo::exists(cand)) return cand;
    }
    return direct;
}

QPixmap makeDragBadgePixmap(int count, const QString& firstName) {
    constexpr int w = 180;
    constexpr int h = 34;
    QPixmap pm(w, h);
    pm.fill(Qt::transparent);
    QPainter p(&pm);
    p.setRenderHint(QPainter::Antialiasing, true);
    p.setBrush(QColor(0x20, 0x20, 0x20, 235));
    p.setPen(QColor(0x3B, 0x82, 0xF6));
    p.drawRoundedRect(QRectF(0.5, 0.5, w - 1.0, h - 1.0), 8.0, 8.0);
    p.setPen(QColor(0xED, 0xED, 0xED));
    const QString label = count > 1 ? QStringLiteral("拖出 %1 项原图").arg(count)
                                    : (QStringLiteral("↗ ") + firstName.left(18));
    p.drawText(QRect(10, 0, w - 20, h), Qt::AlignVCenter | Qt::AlignLeft, label);
    return pm;
}

}  // namespace

TransferController::TransferController(QObject* parent)
    : QObject(parent),
      m_lightboxTrimTimer(this),
      m_preloadGen(std::make_shared<std::atomic<uint64_t>>(0)) {
    m_lightboxTrimTimer.setSingleShot(true);
    m_lightboxTrimTimer.setInterval(5000);
    connect(&m_lightboxTrimTimer, &QTimer::timeout, this, [this]() {
        if (m_registry != nullptr) m_registry->clearPreviewCache();
    });
}

void TransferController::scheduleLightboxCacheTrim() {
    cancelPendingPreloads();
    m_lightboxTrimTimer.start();
}

TransferController::~TransferController() {
    if (m_preloadGen) m_preloadGen->fetch_add(1, std::memory_order_relaxed);
    cancelPendingPreloads();
}

void TransferController::cancelPendingPreloads() {
    if (m_registry != nullptr) {
        for (const auto& [k, c] : m_activePreloadSdr) m_registry->cancelSdrPreviewWaiter(k, c);
        for (const auto& [k, c] : m_activePreloadHdr) m_registry->cancelHdrPreviewWaiter(k, c);
    } else {
        for (const auto& [k, c] : m_activePreloadSdr) {
            if (c) c->store(true, std::memory_order_relaxed);
        }
        for (const auto& [k, c] : m_activePreloadHdr) {
            if (c) c->store(true, std::memory_order_relaxed);
        }
    }
    m_activePreloadSdr.clear();
    m_activePreloadHdr.clear();
}

void TransferController::initialize(LibraryController* libraryCtrl, MediaRegistry* registry,
                                    QThreadPool* decodePool, AppShellController* shellCtrl) {
    m_libraryCtrl = libraryCtrl;
    m_registry = registry;
    m_pool = decodePool;
    m_shellCtrl = shellCtrl;
}

bool TransferController::resolveOnlinePath(const QString& assetId, QString* outPath,
                                           QString* outExt, QString* outName, QString* outErr,
                                           bool checkDiskExists) const {
    if (assetId.isEmpty()) {
        if (outErr != nullptr) *outErr = QStringLiteral("未选中素材");
        return false;
    }
    QString absPath;
    QString ext;
    QString name;
    bool offline = false;

    if (m_libraryCtrl != nullptr) {
        if (const QVariantMap meta = m_libraryCtrl->assetById(assetId); !meta.isEmpty()) {
            absPath = meta.value(QStringLiteral("absPath")).toString();
            ext = meta.value(QStringLiteral("ext")).toString().toLower();
            name = meta.value(QStringLiteral("fileName")).toString();
            offline = meta.value(QStringLiteral("isOffline")).toBool();
        }
    }
    if (absPath.isEmpty() && m_registry != nullptr) {
        MediaSourceEntry entry;
        if (m_registry->lookupSource(QStringLiteral("asset/") + assetId, &entry)) {
            absPath = entry.sourcePath;
            offline = entry.forceOffline;
            const QFileInfo fi(absPath);
            ext = fi.suffix().toLower();
            name = fi.fileName();
        }
    }
    if (offline) {
        if (outErr != nullptr) *outErr = QStringLiteral("素材所在磁盘卷已离线，无法读取原图");
        return false;
    }
    if (absPath.isEmpty() || (checkDiskExists && !QFileInfo::exists(absPath))) {
        if (outErr != nullptr) *outErr = QStringLiteral("原图文件不存在或路径已失效");
        return false;
    }
    if (outPath != nullptr) *outPath = absPath;
    if (outExt != nullptr) *outExt = ext;
    if (outName != nullptr) *outName = name;
    return true;
}

void TransferController::copyBitmapToClipboard(const QString& assetId) {
    QString absPath;
    QString err;
    if (!resolveOnlinePath(assetId, &absPath, nullptr, nullptr, &err)) {
        showToast(QStringLiteral("复制位图失败：") + err, QStringLiteral("error"));
        emit copyBitmapCompleted(assetId, false, err);
        return;
    }

    const uint64_t seq = ++m_copySeq;
    m_busyCopy = true;
    emit busyChanged();
    const QString cacheRoot = m_registry != nullptr ? m_registry->cacheRoot() : QString();

    UiAsync::runOnPool(
        m_pool, this,
        [absPath, cacheRoot]() {
            QString decodeErr;
            QImage img = decodeViaRustPreview(absPath, cacheRoot, &decodeErr);
            return std::pair<QImage, QString>{std::move(img), std::move(decodeErr)};
        },
        [this, seq, assetId](std::pair<QImage, QString> res) {
            if (seq != m_copySeq) return;
            m_busyCopy = false;
            emit busyChanged();
            auto& [img, decodeErr] = res;
            if (img.isNull()) {
                const QString msg = decodeErr.isEmpty() ? QStringLiteral("位图解码失败") : decodeErr;
                showToast(QStringLiteral("复制位图失败：") + msg, QStringLiteral("error"));
                emit copyBitmapCompleted(assetId, false, msg);
                return;
            }
            if (QClipboard* cb = QGuiApplication::clipboard(); cb != nullptr) cb->setImage(img);
            const QString okMsg =
                QStringLiteral("已复制位图到剪贴板（%1×%2）").arg(img.width()).arg(img.height());
            showToast(okMsg, QStringLiteral("ok"));
            emit copyBitmapCompleted(assetId, true, okMsg);
        },
        2);
}

QList<QUrl> TransferController::buildDragUrls(const QStringList& assetIds) const {
    static std::atomic<uint64_t> s_dragSessionSeq{0};
    QList<QUrl> urls;
    urls.reserve(assetIds.size());

    QString sessionDirPath;
    bool sessionReady = false;
    auto ensureSessionDir = [&]() -> bool {
        if (sessionReady) return true;
        const QString baseRoot =
            (m_registry != nullptr && !m_registry->cacheRoot().isEmpty())
                ? QDir(m_registry->cacheRoot()).filePath(QStringLiteral("drag-out"))
                : QDir::temp().filePath(QStringLiteral("MiaoPic-DragOut"));
        const uint64_t seq = s_dragSessionSeq.fetch_add(1, std::memory_order_relaxed) + 1;
        sessionDirPath = QDir(baseRoot).filePath(
            QStringLiteral("%1-%2").arg(QDateTime::currentMSecsSinceEpoch()).arg(seq));
        sessionReady = QDir().mkpath(sessionDirPath);
        if (QThreadPool* targetPool = m_pool != nullptr ? m_pool : QThreadPool::globalInstance();
            targetPool != nullptr) {
            targetPool->start(QRunnable::create([baseRoot]() { cleanupOldDragSessions(baseRoot); }));
        }
        return sessionReady;
    };

    constexpr qint64 kMaxSyncFallbackCopySingleBytes = 8LL * 1024 * 1024;
    constexpr qint64 kMaxSyncFallbackCopyTotalBytes = 16LL * 1024 * 1024;
    qint64 syncFallbackCopiedBytes = 0;

    for (const QString& id : assetIds) {
        QString absPath;
        QString extLower;
        QString origName;
        if (!resolveOnlinePath(id, &absPath, &extLower, &origName, nullptr)) continue;
        const QString cleanAbs = QDir::cleanPath(absPath);
        const QFileInfo srcFi(cleanAbs);
        const QString diskName = srcFi.fileName();
        const QString desiredName = AppPaths::sanitizeFileName(origName, extLower, diskName, false);
        if (diskName == desiredName) {
            urls.append(QUrl::fromLocalFile(cleanAbs));
            continue;
        }
        if (ensureSessionDir()) {
            const QString stagedPath = uniqueTargetPath(QDir(sessionDirPath), desiredName);
            bool staged = false;
#ifdef Q_OS_WIN
            const std::wstring wDst = QDir::toNativeSeparators(stagedPath).toStdWString();
            const std::wstring wSrc = QDir::toNativeSeparators(cleanAbs).toStdWString();
            staged = (CreateHardLinkW(wDst.c_str(), wSrc.c_str(), nullptr) != FALSE);
#endif
            if (!staged) {
                const qint64 sz = srcFi.size();
                if (sz >= 0 && sz <= kMaxSyncFallbackCopySingleBytes &&
                    syncFallbackCopiedBytes + sz <= kMaxSyncFallbackCopyTotalBytes &&
                    QFile::copy(cleanAbs, stagedPath)) {
                    staged = true;
                    syncFallbackCopiedBytes += sz;
                }
            }
            if (staged) {
                urls.append(QUrl::fromLocalFile(QDir::cleanPath(stagedPath)));
                continue;
            }
        }
        urls.append(QUrl::fromLocalFile(cleanAbs));
    }
    return urls;
}

bool TransferController::startExternalFileDrag(const QStringList& assetIds, QObject* sourceObject) {
    const QList<QUrl> urls = buildDragUrls(assetIds);
    if (urls.isEmpty()) {
        showToast(QStringLiteral("所选素材均处于离线或不可访问状态，无法拖出原图"),
                  QStringLiteral("error"));
        return false;
    }
    QDrag drag(sourceObject != nullptr ? sourceObject : static_cast<QObject*>(this));
    auto* mime = new QMimeData();
    mime->setUrls(urls);
    mime->setText(QDir::toNativeSeparators(urls.first().toLocalFile()));
    drag.setMimeData(mime);
    drag.setPixmap(makeDragBadgePixmap(static_cast<int>(urls.size()),
                                       QFileInfo(urls.first().toLocalFile()).fileName()));
    drag.setHotSpot(QPoint(14, 17));
    drag.exec(Qt::CopyAction);
    return true;
}

bool TransferController::openWithDefaultApp(const QString& assetId) {
    QString absPath;
    QString err;
    if (!resolveOnlinePath(assetId, &absPath, nullptr, nullptr, &err)) {
        showToast(QStringLiteral("打开原图失败：") + err, QStringLiteral("error"));
        return false;
    }
    if (!QDesktopServices::openUrl(QUrl::fromLocalFile(absPath))) {
        showToast(QStringLiteral("系统无法调用默认程序打开该文件"), QStringLiteral("error"));
        return false;
    }
    return true;
}

bool TransferController::revealInExplorer(const QString& assetId) {
    QString absPath;
    QString err;
    if (!resolveOnlinePath(assetId, &absPath, nullptr, nullptr, &err)) {
        showToast(QStringLiteral("定位原图失败：") + err, QStringLiteral("error"));
        return false;
    }
#ifdef Q_OS_WIN
    const bool ok = QProcess::startDetached(
        QStringLiteral("explorer.exe"),
        {QStringLiteral("/select,"), QDir::toNativeSeparators(absPath)});
#else
    const bool ok = QDesktopServices::openUrl(QUrl::fromLocalFile(QFileInfo(absPath).absolutePath()));
#endif
    if (!ok) showToast(QStringLiteral("无法启动资源管理器定位该文件"), QStringLiteral("error"));
    return ok;
}

void TransferController::preloadPreviewNeighbors(const QStringList& assetIds) {
    m_lightboxTrimTimer.stop();
    if (m_registry == nullptr || m_registry->cacheRoot().isEmpty()) return;
    const uint64_t nextGen = m_preloadGen->fetch_add(1, std::memory_order_relaxed) + 1;
    cancelPendingPreloads();

    QThreadPool* targetPool = m_pool != nullptr ? m_pool : QThreadPool::globalInstance();
    const QString cacheRoot = m_registry->cacheRoot();
    QPointer<TransferController> self(this);
    auto genRef = m_preloadGen;

    auto notifyDone = [self, genRef, nextGen](const QString& assetId, bool ok) {
        if (!genRef || genRef->load(std::memory_order_relaxed) != nextGen) return;
        UiAsync::postToGui(self, [self, assetId, ok]() { emit self->preloadCompleted(assetId, ok); });
    };

    for (const QString& id : assetIds) {
        QString absPath;
        QString extLower;
        if (!resolveOnlinePath(id, &absPath, &extLower, nullptr, nullptr, false)) continue;
        bool useHdr = isRawExtension(extLower);
        if (!useHdr && m_libraryCtrl != nullptr) {
            useHdr = m_libraryCtrl->assetById(id).value(QStringLiteral("isHdr")).toBool();
        }

        if (useHdr) {
            const QString hdrKey = MediaRegistry::hdrCacheKey(absPath, 2560, false);
            if (m_registry->hasHdrPreview(hdrKey)) {
                notifyDone(id, true);
                continue;
            }
            auto waiterCancel = std::make_shared<std::atomic_bool>(false);
            m_activePreloadHdr.emplace_back(hdrKey, waiterCancel);
            MediaRegistry::HdrPreviewWaiter waiter{
                waiterCancel,
                [notifyDone, id](bool ok, const HdrPreviewEntry&, const QString&) {
                    notifyDone(id, ok);
                }};
            uint64_t taskId = 0;
            std::shared_ptr<std::atomic_bool> taskCancelled;
            if (m_registry->joinOrStartHdrPreview(hdrKey, std::move(waiter), &taskId,
                                                  &taskCancelled)) {
                auto regState = m_registry->sharedState();
                targetPool->start(
                    QRunnable::create([regState, hdrKey, absPath, taskId, taskCancelled]() {
                        if (!regState || !regState->isAlive()) return;
                        if (taskCancelled && taskCancelled->load(std::memory_order_relaxed)) {
                            regState->finishHdrPreview(
                                hdrKey, taskId, false, {},
                                QStringLiteral("ERR_CANCELLED: HDR 预热已取消"));
                            return;
                        }
                        MiaoFfiHdrImageResult res = miaopic_media_resolve_hdr_preview_cancellable(
                            taskId, absPath.toUtf8().constData(), 2560, false);
                        bool ok = false;
                        HdrPreviewEntry entry;
                        QString err;
                        if (res.status.code == MiaoFfiErrorCode_Ok && res.rgba16f_ptr != nullptr &&
                            res.width > 0 && res.height > 0 && res.rgba16f_len > 0) {
                            entry.size = QSize(static_cast<int>(res.width),
                                               static_cast<int>(res.height));
                            entry.hdrKind = res.hdr_kind != nullptr ? QString::fromUtf8(res.hdr_kind)
                                                                    : QStringLiteral("none");
                            entry.profileLabel = res.profile_label != nullptr
                                                     ? QString::fromUtf8(res.profile_label)
                                                     : QString();
                            entry.maxNits = res.max_nits;
                            entry.bitDepth = static_cast<int>(res.bit_depth);
                            entry.isHdr = res.is_hdr;
                            entry.rgba16fBytes = std::make_shared<HdrPixelBuffer>(
                                res.rgba16f_ptr, res.rgba16f_len, res.rgba16f_cap);
                            res.rgba16f_ptr = nullptr;
                            res.rgba16f_len = 0;
                            res.rgba16f_cap = 0;
                            regState->storeHdrPreview(hdrKey, entry);
                            ok = true;
                        } else {
                            err = res.status.message != nullptr ? QString::fromUtf8(res.status.message)
                                                                : QStringLiteral("HDR 预热失败");
                        }
                        miaopic_ffi_hdr_image_result_free(res);
                        regState->finishHdrPreview(hdrKey, taskId, ok, entry, err);
                    }),
                    -1);
            }
        } else {
            const QString regKey = QStringLiteral("asset/") + id;
            if (m_registry->hasPreviewImage(regKey)) {
                notifyDone(id, true);
                continue;
            }
            MediaSourceEntry srcEntry;
            const QString knownHash =
                m_registry->lookupSource(regKey, &srcEntry) ? srcEntry.fileHash : QString();
            const QString flightKey = makeSdrPreviewFlightKey(regKey, 2560);
            auto waiterCancel = std::make_shared<std::atomic_bool>(false);
            m_activePreloadSdr.emplace_back(flightKey, waiterCancel);
            MediaRegistry::SdrPreviewWaiter waiter{
                waiterCancel,
                [notifyDone, id](const QImage& img, const MediaLoadState&, const QString&) {
                    notifyDone(id, !img.isNull());
                }};
            uint64_t taskId = 0;
            std::shared_ptr<std::atomic_bool> taskCancelled;
            if (m_registry->joinOrStartSdrPreview(flightKey, std::move(waiter), &taskId,
                                                  &taskCancelled)) {
                auto regState = m_registry->sharedState();
                targetPool->start(
                    QRunnable::create([regState, flightKey, regKey, absPath, cacheRoot, knownHash,
                                       taskId, taskCancelled]() {
                        if (!regState || !regState->isAlive()) return;
                        if (taskCancelled && taskCancelled->load(std::memory_order_relaxed)) {
                            MediaLoadState st;
                            st.status = QStringLiteral("cancelled");
                            regState->finishSdrPreview(
                                flightKey, taskId, {}, st,
                                QStringLiteral("ERR_CANCELLED: 预热已取消"));
                            return;
                        }
                        MediaLoadState state;
                        const QImage img = decodeRustPreviewToImage(absPath, cacheRoot, 2560, &state,
                                                                    knownHash, taskId);
                        if (!img.isNull()) {
                            regState->storePreviewImage(regKey, img);
                            regState->updateState(regKey, QStringLiteral("preview"), state);
                            regState->finishSdrPreview(flightKey, taskId, img, state, {});
                        } else {
                            const QString err =
                                state.errorMessage.isEmpty()
                                    ? QStringLiteral("ERR_DECODE_FAILED: 预览预热失败")
                                    : (state.errorCode + QStringLiteral(": ") + state.errorMessage);
                            regState->finishSdrPreview(flightKey, taskId, {}, state, err);
                        }
                    }),
                    -1);
            }
        }
    }
}

bool TransferController::hasCachedPreview(const QString& assetId) const {
    if (m_registry == nullptr || assetId.isEmpty()) return false;
    if (m_registry->hasPreviewImage(QStringLiteral("asset/") + assetId)) return true;
    QString absPath;
    return resolveOnlinePath(assetId, &absPath, nullptr, nullptr, nullptr, false) &&
           m_registry->hasHdrPreview(MediaRegistry::hdrCacheKey(absPath, 2560, false));
}

void TransferController::showToast(const QString& msg, const QString& tone) {
    if (m_shellCtrl != nullptr) m_shellCtrl->showToast(msg, tone);
}

}  // namespace miaopic
