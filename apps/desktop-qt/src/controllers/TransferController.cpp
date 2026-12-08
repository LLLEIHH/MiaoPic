#include "controllers/TransferController.h"

#include <QClipboard>
#include <QColorSpace>
#include <QCoreApplication>
#include <QDateTime>
#include <QDesktopServices>
#include <QDir>
#include <QDrag>
#include <QFile>
#include <QFileInfo>
#include <QGuiApplication>
#include <QImage>
#include <QImageReader>
#include <QJSEngine>
#include <QMetaObject>
#include <QMimeData>
#include <QPainter>
#include <QPixmap>
#include <QPointer>
#include <QProcess>
#include <QRunnable>
#include <QVariantMap>

#include <cstring>
#include <type_traits>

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

static_assert(!std::is_default_constructible_v<TransferController>,
              "QML_SINGLETON 必须不可默认构造，确保 Qt 6 调用 create() 工厂方法");

TransferController* TransferController::s_instance = nullptr;

namespace {

bool isQtFastFormat(const QString& extLower) {
    return extLower == QStringLiteral("png") || extLower == QStringLiteral("jpg") ||
           extLower == QStringLiteral("jpeg") || extLower == QStringLiteral("bmp") ||
           extLower == QStringLiteral("gif");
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
    // 深拷贝为 Qt 自有内存 ARGB32，确保写入 Windows 剪贴板跨进程粘贴零悬垂
    QImage owned = img.convertToFormat(QImage::Format_ARGB32);
    owned.setColorSpace(QColorSpace::SRgb);
    return owned;
}

class CopyBitmapTask final : public QRunnable {
public:
    CopyBitmapTask(QPointer<TransferController> owner, uint64_t seq, QString assetId,
                   QString absPath, QString extLower, QString cacheRoot,
                   std::function<void(uint64_t, QString, QImage, QString)> done)
        : m_owner(std::move(owner)),
          m_seq(seq),
          m_assetId(std::move(assetId)),
          m_absPath(std::move(absPath)),
          m_extLower(std::move(extLower)),
          m_cacheRoot(std::move(cacheRoot)),
          m_done(std::move(done)) {
        setAutoDelete(true);
    }

    void run() override {
        QImage img;
        QString err;
        if (isQtFastFormat(m_extLower)) {
            QImageReader reader(m_absPath);
            reader.setAutoTransform(true);
            img = reader.read();
            if (!img.isNull()) {
                img = img.convertToFormat(QImage::Format_ARGB32);
            }
        }
        if (img.isNull()) {
            img = decodeViaRustPreview(m_absPath, m_cacheRoot, &err);
        }
        QObject* dispatcher = QCoreApplication::instance();
        if (dispatcher != nullptr) {
            QPointer<TransferController> target = m_owner;
            QMetaObject::invokeMethod(
                dispatcher,
                [target, cb = std::move(m_done), seq = m_seq, id = m_assetId,
                 image = std::move(img), error = std::move(err)]() mutable {
                    if (target) {
                        cb(seq, id, std::move(image), error);
                    }
                },
                Qt::QueuedConnection);
        }
    }

private:
    QPointer<TransferController> m_owner;
    uint64_t m_seq = 0;
    QString m_assetId;
    QString m_absPath;
    QString m_extLower;
    QString m_cacheRoot;
    std::function<void(uint64_t, QString, QImage, QString)> m_done;
};

bool isRawExtension(const QString& extLower) {
    static const QStringList kRawExts = {
        QStringLiteral("dng"), QStringLiteral("cr2"), QStringLiteral("cr3"), QStringLiteral("crw"),
        QStringLiteral("nef"), QStringLiteral("nrw"), QStringLiteral("arw"), QStringLiteral("srf"),
        QStringLiteral("sr2"), QStringLiteral("raf"), QStringLiteral("orf"), QStringLiteral("rw2"),
        QStringLiteral("pef"), QStringLiteral("srw"), QStringLiteral("3fr"), QStringLiteral("fff"),
        QStringLiteral("iiq"), QStringLiteral("rwl"), QStringLiteral("erf"), QStringLiteral("dcr"),
        QStringLiteral("kdc"), QStringLiteral("mrw"), QStringLiteral("x3f"), QStringLiteral("raw"),
    };
    return kRawExts.contains(extLower);
}

class PreloadSdrLeaderTask final : public QRunnable {
public:
    PreloadSdrLeaderTask(std::shared_ptr<MediaRegistryState> registryState, QString flightKey,
                         QString regKey, QString absPath, QString cacheRoot, QString knownHash,
                         uint64_t taskId, std::shared_ptr<std::atomic_bool> taskCancelled)
        : m_registryState(std::move(registryState)),
          m_flightKey(std::move(flightKey)),
          m_regKey(std::move(regKey)),
          m_absPath(std::move(absPath)),
          m_cacheRoot(std::move(cacheRoot)),
          m_knownHash(std::move(knownHash)),
          m_taskId(taskId),
          m_taskCancelled(std::move(taskCancelled)) {
        setAutoDelete(true);
    }

    void run() override {
        if (!m_registryState || !m_registryState->isAlive()) {
            return;
        }
        if (m_taskCancelled && m_taskCancelled->load(std::memory_order_relaxed)) {
            MediaLoadState st;
            st.status = QStringLiteral("cancelled");
            m_registryState->finishSdrPreview(m_flightKey, m_taskId, {}, st,
                                              QStringLiteral("ERR_CANCELLED: 预热已取消"));
            return;
        }
        MediaLoadState state;
        const QImage img =
            decodeRustPreviewToImage(m_absPath, m_cacheRoot, 2560, &state, m_knownHash, m_taskId);
        if (!img.isNull()) {
            m_registryState->storePreviewImage(m_regKey, img);
            m_registryState->updateState(m_regKey, QStringLiteral("preview"), state);
            m_registryState->finishSdrPreview(m_flightKey, m_taskId, img, state, {});
        } else {
            const QString err = state.errorMessage.isEmpty()
                                    ? QStringLiteral("ERR_DECODE_FAILED: 预览预热失败")
                                    : (state.errorCode + QStringLiteral(": ") + state.errorMessage);
            m_registryState->finishSdrPreview(m_flightKey, m_taskId, {}, state, err);
        }
    }

private:
    std::shared_ptr<MediaRegistryState> m_registryState;
    QString m_flightKey;
    QString m_regKey;
    QString m_absPath;
    QString m_cacheRoot;
    QString m_knownHash;
    uint64_t m_taskId = 0;
    std::shared_ptr<std::atomic_bool> m_taskCancelled;
};

class PreloadHdrLeaderTask final : public QRunnable {
public:
    PreloadHdrLeaderTask(std::shared_ptr<MediaRegistryState> registryState, QString hdrKey,
                         QString absPath, uint64_t taskId,
                         std::shared_ptr<std::atomic_bool> taskCancelled)
        : m_registryState(std::move(registryState)),
          m_hdrKey(std::move(hdrKey)),
          m_absPath(std::move(absPath)),
          m_taskId(taskId),
          m_taskCancelled(std::move(taskCancelled)) {
        setAutoDelete(true);
    }

    void run() override {
        if (!m_registryState || !m_registryState->isAlive()) {
            return;
        }
        if (m_taskCancelled && m_taskCancelled->load(std::memory_order_relaxed)) {
            m_registryState->finishHdrPreview(m_hdrKey, m_taskId, false, {},
                                              QStringLiteral("ERR_CANCELLED: HDR 预热已取消"));
            return;
        }
        const QByteArray pathUtf8 = m_absPath.toUtf8();
        MiaoFfiHdrImageResult res =
            miaopic_media_resolve_hdr_preview_cancellable(m_taskId, pathUtf8.constData(), 2560, false);
        bool ok = false;
        HdrPreviewEntry entry;
        QString err;
        if (res.status.code == MiaoFfiErrorCode_Ok && res.rgba16f_ptr != nullptr &&
            res.width > 0 && res.height > 0 && res.rgba16f_len > 0) {
            entry.size = QSize(static_cast<int>(res.width), static_cast<int>(res.height));
            entry.hdrKind =
                res.hdr_kind != nullptr ? QString::fromUtf8(res.hdr_kind) : QStringLiteral("none");
            entry.profileLabel =
                res.profile_label != nullptr ? QString::fromUtf8(res.profile_label) : QString();
            entry.maxNits = res.max_nits;
            entry.bitDepth = static_cast<int>(res.bit_depth);
            entry.isHdr = res.is_hdr;
            entry.rgba16fBytes =
                std::make_shared<HdrPixelBuffer>(res.rgba16f_ptr, res.rgba16f_len);
            res.rgba16f_ptr = nullptr;
            res.rgba16f_len = 0;
            m_registryState->storeHdrPreview(m_hdrKey, entry);
            ok = true;
        } else {
            err = res.status.message != nullptr ? QString::fromUtf8(res.status.message)
                                                : QStringLiteral("HDR 预热失败");
        }
        miaopic_ffi_hdr_image_result_free(res);
        m_registryState->finishHdrPreview(m_hdrKey, m_taskId, ok, entry, err);
    }

private:
    std::shared_ptr<MediaRegistryState> m_registryState;
    QString m_hdrKey;
    QString m_absPath;
    uint64_t m_taskId = 0;
    std::shared_ptr<std::atomic_bool> m_taskCancelled;
};

QString sanitizeDragFileName(const QString& rawName, const QString& fallbackExt,
                             const QString& fallbackFileName) {
    QString base = QFileInfo(rawName.trimmed()).fileName();
    for (QChar& ch : base) {
        const ushort code = ch.unicode();
        if (code < 0x20 || ch == u'<' || ch == u'>' || ch == u':' || ch == u'"' || ch == u'/' ||
            ch == u'\\' || ch == u'|' || ch == u'?' || ch == u'*') {
            ch = u'_';
        }
    }
    while (!base.isEmpty() && (base.endsWith(u' ') || base.endsWith(u'.'))) {
        base.chop(1);
    }
    base = base.trimmed();
    if (base.isEmpty()) {
        return fallbackFileName;
    }
    if (QFileInfo(base).suffix().isEmpty() && !fallbackExt.isEmpty()) {
        base += QLatin1Char('.') + fallbackExt;
    }
    return base;
}

void cleanupOldDragSessions(const QString& dragRootDir, qint64 maxAgeSecs = 1800) {
    QDir root(dragRootDir);
    if (!root.exists()) {
        return;
    }
    const QDateTime cutoff = QDateTime::currentDateTimeUtc().addSecs(-maxAgeSecs);
    const QFileInfoList entries = root.entryInfoList(QDir::Dirs | QDir::NoDotAndDotDot);
    for (const QFileInfo& info : entries) {
        if (info.lastModified().toUTC() < cutoff) {
            QDir(info.absoluteFilePath()).removeRecursively();
        }
    }
}

QString uniqueTargetPath(const QDir& sessionDir, const QString& fileName) {
    const QString direct = sessionDir.filePath(fileName);
    if (!QFileInfo::exists(direct)) {
        return direct;
    }
    const QFileInfo fi(fileName);
    const QString stem = fi.completeBaseName();
    const QString suffix = fi.suffix();
    for (int i = 1; i < 10000; ++i) {
        const QString candName = suffix.isEmpty()
                                     ? QStringLiteral("%1 (%2)").arg(stem).arg(i)
                                     : QStringLiteral("%1 (%2).%3").arg(stem).arg(i).arg(suffix);
        const QString candPath = sessionDir.filePath(candName);
        if (!QFileInfo::exists(candPath)) {
            return candPath;
        }
    }
    return direct;
}

QPixmap makeDragBadgePixmap(int count, const QString& firstName) {
    const int w = 180;
    const int h = 34;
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
        if (m_registry != nullptr) {
            m_registry->clearPreviewCache();
        }
    });
}

void TransferController::scheduleLightboxCacheTrim() {
    cancelPendingPreloads();
    m_lightboxTrimTimer.start();
}

TransferController::~TransferController() {
    if (m_preloadGen) {
        m_preloadGen->fetch_add(1, std::memory_order_relaxed);
    }
    cancelPendingPreloads();
}

void TransferController::cancelPendingPreloads() {
    if (m_registry != nullptr) {
        for (const auto& item : m_activePreloadSdr) {
            m_registry->cancelSdrPreviewWaiter(item.first, item.second);
        }
        for (const auto& item : m_activePreloadHdr) {
            m_registry->cancelHdrPreviewWaiter(item.first, item.second);
        }
    } else {
        for (const auto& item : m_activePreloadSdr) {
            if (item.second) item.second->store(true, std::memory_order_relaxed);
        }
        for (const auto& item : m_activePreloadHdr) {
            if (item.second) item.second->store(true, std::memory_order_relaxed);
        }
    }
    m_activePreloadSdr.clear();
    m_activePreloadHdr.clear();
}

void TransferController::setSingletonInstance(TransferController* instance) {
    s_instance = instance;
}

TransferController* TransferController::create(QQmlEngine* qmlEngine, QJSEngine* jsEngine) {
    Q_UNUSED(qmlEngine);
    Q_UNUSED(jsEngine);
    Q_ASSERT(s_instance != nullptr);
    QJSEngine::setObjectOwnership(s_instance, QJSEngine::CppOwnership);
    return s_instance;
}

void TransferController::initialize(LibraryController* libraryCtrl, MediaRegistry* registry,
                                    QThreadPool* decodePool, AppShellController* shellCtrl) {
    m_libraryCtrl = libraryCtrl;
    m_registry = registry;
    m_pool = decodePool;
    m_shellCtrl = shellCtrl;
}

bool TransferController::resolveOnlinePath(const QString& assetId, QString* outPath,
                                           QString* outExt, QString* outName,
                                           QString* outErr, bool checkDiskExists) const {
    if (assetId.isEmpty()) {
        if (outErr != nullptr) *outErr = QStringLiteral("未选中素材");
        return false;
    }
    QString absPath;
    QString ext;
    QString name;
    bool offline = false;

    if (m_libraryCtrl != nullptr) {
        const QVariantMap meta = m_libraryCtrl->assetById(assetId);
        if (!meta.isEmpty()) {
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
    QString extLower;
    QString name;
    QString err;
    if (!resolveOnlinePath(assetId, &absPath, &extLower, &name, &err)) {
        showToast(QStringLiteral("复制位图失败：") + err, QStringLiteral("error"));
        emit copyBitmapCompleted(assetId, false, err);
        return;
    }

    const uint64_t seq = ++m_copySeq;
    m_busyCopy = true;
    emit busyChanged();

    const QString cacheRoot = m_registry != nullptr ? m_registry->cacheRoot() : QString();
    auto* task = new CopyBitmapTask(
        this, seq, assetId, absPath, extLower, cacheRoot,
        [this, name](uint64_t cbSeq, const QString& id, QImage img, const QString& decodeErr) {
            if (cbSeq != m_copySeq) {
                return;
            }
            m_busyCopy = false;
            emit busyChanged();
            if (img.isNull()) {
                const QString msg = decodeErr.isEmpty() ? QStringLiteral("位图解码失败") : decodeErr;
                showToast(QStringLiteral("复制位图失败：") + msg, QStringLiteral("error"));
                emit copyBitmapCompleted(id, false, msg);
                return;
            }
            if (QClipboard* cb = QGuiApplication::clipboard(); cb != nullptr) {
                cb->setImage(img);
            }
            const QString okMsg = QStringLiteral("已复制位图到剪贴板（%1×%2）")
                                      .arg(img.width())
                                      .arg(img.height());
            showToast(okMsg, QStringLiteral("ok"));
            emit copyBitmapCompleted(id, true, okMsg);
        });

    QThreadPool* targetPool = m_pool != nullptr ? m_pool : QThreadPool::globalInstance();
    targetPool->start(task, 2);
}

QList<QUrl> TransferController::buildDragUrls(const QStringList& assetIds) const {
    static std::atomic<uint64_t> s_dragSessionSeq{0};

    QList<QUrl> urls;
    urls.reserve(assetIds.size());

    QString sessionDirPath;
    bool sessionReady = false;
    auto ensureSessionDir = [&]() -> bool {
        if (sessionReady) {
            return true;
        }
        const QString baseRoot =
            (m_registry != nullptr && !m_registry->cacheRoot().isEmpty())
                ? QDir(m_registry->cacheRoot()).filePath(QStringLiteral("drag-out"))
                : QDir::temp().filePath(QStringLiteral("MiaoPic-DragOut"));
        const uint64_t seq = s_dragSessionSeq.fetch_add(1, std::memory_order_relaxed) + 1;
        const QString subName = QStringLiteral("%1-%2")
                                    .arg(QDateTime::currentMSecsSinceEpoch())
                                    .arg(seq);
        sessionDirPath = QDir(baseRoot).filePath(subName);
        sessionReady = QDir().mkpath(sessionDirPath);
        // 清理过期暂存会话异步移交后台线程，绝不阻塞拖拽起手帧
        QThreadPool* targetPool = m_pool != nullptr ? m_pool : QThreadPool::globalInstance();
        if (targetPool != nullptr) {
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
        if (!resolveOnlinePath(id, &absPath, &extLower, &origName, nullptr)) {
            continue;
        }
        const QString cleanAbs = QDir::cleanPath(absPath);
        const QFileInfo srcFi(cleanAbs);
        const QString diskName = srcFi.fileName();
        const QString desiredName = sanitizeDragFileName(origName, extLower, diskName);

        // 若磁盘原文件已直接使用原名（如索引模式未改名），零复制直出；
        // 若磁盘为托管哈希/UUID 命名或库内已重命名，同卷优先 0 字节 NTFS 硬链接；
        // 跨卷时仅对小文件回退复制，大文件直出原路径避免阻塞 GUI 拖拽起手帧。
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
                    syncFallbackCopiedBytes + sz <= kMaxSyncFallbackCopyTotalBytes) {
                    staged = QFile::copy(cleanAbs, stagedPath);
                    if (staged) {
                        syncFallbackCopiedBytes += sz;
                    }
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

bool TransferController::startExternalFileDrag(const QStringList& assetIds,
                                               QObject* sourceObject) {
    const QList<QUrl> urls = buildDragUrls(assetIds);
    if (urls.isEmpty()) {
        showToast(QStringLiteral("所选素材均处于离线或不可访问状态，无法拖出原图"),
                  QStringLiteral("error"));
        return false;
    }
    QObject* dragParent = sourceObject != nullptr ? sourceObject : static_cast<QObject*>(this);
    QDrag drag(dragParent);
    auto* mime = new QMimeData();
    mime->setUrls(urls);
    mime->setText(QDir::toNativeSeparators(urls.first().toLocalFile()));
    drag.setMimeData(mime);

    const QString firstName = QFileInfo(urls.first().toLocalFile()).fileName();
    drag.setPixmap(makeDragBadgePixmap(static_cast<int>(urls.size()), firstName));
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
    const QString nativePath = QDir::toNativeSeparators(absPath);
#ifdef Q_OS_WIN
    const bool ok =
        QProcess::startDetached(QStringLiteral("explorer.exe"), {QStringLiteral("/select,"), nativePath});
#else
    const bool ok = QDesktopServices::openUrl(QUrl::fromLocalFile(QFileInfo(absPath).absolutePath()));
#endif
    if (!ok) {
        showToast(QStringLiteral("无法启动资源管理器定位该文件"), QStringLiteral("error"));
    }
    return ok;
}

void TransferController::preloadPreviewNeighbors(const QStringList& assetIds) {
    m_lightboxTrimTimer.stop();
    if (m_registry == nullptr || m_registry->cacheRoot().isEmpty()) {
        return;
    }
    const uint64_t nextGen = m_preloadGen->fetch_add(1, std::memory_order_relaxed) + 1;
    cancelPendingPreloads();

    QThreadPool* targetPool = m_pool != nullptr ? m_pool : QThreadPool::globalInstance();
    const QString cacheRoot = m_registry->cacheRoot();
    QPointer<TransferController> self(this);
    auto genRef = m_preloadGen;

    auto notifyDone = [self, genRef, nextGen](const QString& assetId, bool ok) {
        if (!genRef || genRef->load(std::memory_order_relaxed) != nextGen) {
            return;
        }
        QObject* dispatcher = QCoreApplication::instance();
        if (dispatcher == nullptr) {
            return;
        }
        QMetaObject::invokeMethod(
            dispatcher,
            [self, assetId, ok]() {
                if (self) {
                    emit self->preloadCompleted(assetId, ok);
                }
            },
            Qt::QueuedConnection);
    };

    for (const QString& id : assetIds) {
        QString absPath;
        QString extLower;
        if (!resolveOnlinePath(id, &absPath, &extLower, nullptr, nullptr, false)) {
            continue;
        }
        bool useHdr = isRawExtension(extLower);
        if (!useHdr && m_libraryCtrl != nullptr) {
            const QVariantMap meta = m_libraryCtrl->assetById(id);
            useHdr = meta.value(QStringLiteral("isHdr")).toBool();
        }

        if (useHdr) {
            const QString hdrKey = MediaRegistry::hdrCacheKey(absPath, 2560, false);
            if (m_registry->hasHdrPreview(hdrKey)) {
                notifyDone(id, true);
                continue;
            }
            auto waiterCancel = std::make_shared<std::atomic_bool>(false);
            m_activePreloadHdr.emplace_back(hdrKey, waiterCancel);

            MediaRegistry::HdrPreviewWaiter waiter;
            waiter.cancelled = waiterCancel;
            waiter.onDone = [notifyDone, id](bool ok, const HdrPreviewEntry&, const QString&) {
                notifyDone(id, ok);
            };
            uint64_t taskId = 0;
            std::shared_ptr<std::atomic_bool> taskCancelled;
            if (m_registry->joinOrStartHdrPreview(hdrKey, std::move(waiter), &taskId,
                                                  &taskCancelled)) {
                auto* task = new PreloadHdrLeaderTask(m_registry->sharedState(), hdrKey, absPath,
                                                      taskId, std::move(taskCancelled));
                targetPool->start(task, -1);  // 低优先级后台预热，绝不抢占当前大图解码
            }
        } else {
            const QString regKey = QStringLiteral("asset/") + id;
            if (m_registry->hasPreviewImage(regKey)) {
                notifyDone(id, true);
                continue;
            }
            QString knownHash;
            MediaSourceEntry srcEntry;
            if (m_registry->lookupSource(regKey, &srcEntry)) {
                knownHash = srcEntry.fileHash;
            }

            const QString flightKey = makeSdrPreviewFlightKey(regKey, 2560);
            auto waiterCancel = std::make_shared<std::atomic_bool>(false);
            m_activePreloadSdr.emplace_back(flightKey, waiterCancel);

            MediaRegistry::SdrPreviewWaiter waiter;
            waiter.cancelled = waiterCancel;
            waiter.onDone = [notifyDone, id](const QImage& img, const MediaLoadState&,
                                             const QString&) { notifyDone(id, !img.isNull()); };
            uint64_t taskId = 0;
            std::shared_ptr<std::atomic_bool> taskCancelled;
            if (m_registry->joinOrStartSdrPreview(flightKey, std::move(waiter), &taskId,
                                                  &taskCancelled)) {
                auto* task = new PreloadSdrLeaderTask(m_registry->sharedState(), flightKey, regKey,
                                                      absPath, cacheRoot, knownHash, taskId,
                                                      std::move(taskCancelled));
                targetPool->start(task, -1);
            }
        }
    }
}

bool TransferController::hasCachedPreview(const QString& assetId) const {
    if (m_registry == nullptr || assetId.isEmpty()) {
        return false;
    }
    if (m_registry->hasPreviewImage(QStringLiteral("asset/") + assetId)) {
        return true;
    }
    QString absPath;
    if (resolveOnlinePath(assetId, &absPath, nullptr, nullptr, nullptr, false)) {
        return m_registry->hasHdrPreview(MediaRegistry::hdrCacheKey(absPath, 2560, false));
    }
    return false;
}

void TransferController::showToast(const QString& msg, const QString& tone) {
    if (m_shellCtrl != nullptr) {
        m_shellCtrl->showToast(msg, tone);
    }
}

}  // namespace miaopic
