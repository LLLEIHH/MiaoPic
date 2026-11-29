#include "controllers/TransferController.h"

#include <QClipboard>
#include <QColorSpace>
#include <QDesktopServices>
#include <QDir>
#include <QDrag>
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
        if (m_owner) {
            QPointer<TransferController> target = m_owner;
            QMetaObject::invokeMethod(
                target,
                [cb = std::move(m_done), seq = m_seq, id = m_assetId, image = std::move(img),
                 error = std::move(err)]() mutable { cb(seq, id, std::move(image), error); },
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

class PreloadPreviewTask final : public QRunnable {
public:
    PreloadPreviewTask(QPointer<TransferController> owner, MediaRegistry* registry,
                       std::shared_ptr<std::atomic<uint64_t>> genRef, uint64_t myGen,
                       QString assetId, QString absPath, QString cacheRoot, bool useHdrPipeline)
        : m_owner(std::move(owner)),
          m_registry(registry),
          m_genRef(std::move(genRef)),
          m_myGen(myGen),
          m_assetId(std::move(assetId)),
          m_absPath(std::move(absPath)),
          m_cacheRoot(std::move(cacheRoot)),
          m_useHdrPipeline(useHdrPipeline) {
        setAutoDelete(true);
    }

    void run() override {
        if (!m_genRef || m_genRef->load(std::memory_order_relaxed) != m_myGen) {
            return;
        }
        bool ok = false;
        if (m_useHdrPipeline) {
            const QString hdrKey = MediaRegistry::hdrCacheKey(m_absPath, 2560, false);
            if (m_registry != nullptr && m_registry->hasHdrPreview(hdrKey)) {
                ok = true;
            } else {
                const QByteArray pathUtf8 = m_absPath.toUtf8();
                MiaoFfiHdrImageResult res =
                    miaopic_media_resolve_hdr_preview(pathUtf8.constData(), 2560, false);
                if (res.status.code == MiaoFfiErrorCode_Ok && res.rgba16f_ptr != nullptr &&
                    res.width > 0 && res.height > 0 && res.rgba16f_len > 0) {
                    HdrPreviewEntry entry;
                    entry.size = QSize(static_cast<int>(res.width), static_cast<int>(res.height));
                    entry.hdrKind = res.hdr_kind != nullptr ? QString::fromUtf8(res.hdr_kind)
                                                            : QStringLiteral("none");
                    entry.profileLabel = res.profile_label != nullptr
                                             ? QString::fromUtf8(res.profile_label)
                                             : QString();
                    entry.maxNits = res.max_nits;
                    entry.bitDepth = static_cast<int>(res.bit_depth);
                    entry.isHdr = res.is_hdr;
                    const qsizetype byteLen =
                        static_cast<qsizetype>(res.rgba16f_len * sizeof(uint16_t));
                    auto buf = std::make_shared<QByteArray>(byteLen, Qt::Uninitialized);
                    std::memcpy(buf->data(), res.rgba16f_ptr, static_cast<size_t>(byteLen));
                    entry.rgba16fBytes = std::move(buf);
                    if (m_registry != nullptr) {
                        m_registry->storeHdrPreview(hdrKey, entry);
                    }
                    ok = true;
                }
                miaopic_ffi_hdr_image_result_free(res);
            }
        } else {
            const QString regKey = QStringLiteral("asset/") + m_assetId;
            if (m_registry != nullptr && m_registry->hasPreviewImage(regKey)) {
                ok = true;
            } else {
                MediaLoadState state;
                const QImage img = decodeRustPreviewToImage(m_absPath, m_cacheRoot, 2560, &state);
                ok = !img.isNull();
                if (ok && m_registry != nullptr) {
                    m_registry->storePreviewImage(regKey, img);
                    m_registry->updateState(regKey, QStringLiteral("preview"), state);
                }
            }
        }

        if (m_owner && m_genRef->load(std::memory_order_relaxed) == m_myGen) {
            QPointer<TransferController> target = m_owner;
            QMetaObject::invokeMethod(
                target,
                [target, id = m_assetId, ok]() {
                    if (target) {
                        emit target->preloadCompleted(id, ok);
                    }
                },
                Qt::QueuedConnection);
        }
    }

private:
    QPointer<TransferController> m_owner;
    MediaRegistry* m_registry = nullptr;
    std::shared_ptr<std::atomic<uint64_t>> m_genRef;
    uint64_t m_myGen = 0;
    QString m_assetId;
    QString m_absPath;
    QString m_cacheRoot;
    bool m_useHdrPipeline = false;
};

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
    : QObject(parent), m_preloadGen(std::make_shared<std::atomic<uint64_t>>(0)) {}

TransferController::~TransferController() {
    if (m_preloadGen) {
        m_preloadGen->fetch_add(1, std::memory_order_relaxed);
    }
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
                                           QString* outErr) const {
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
    if (absPath.isEmpty() || !QFileInfo::exists(absPath)) {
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
            if (cbSeq == m_copySeq) {
                m_busyCopy = false;
                emit busyChanged();
            }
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
    QList<QUrl> urls;
    urls.reserve(assetIds.size());
    for (const QString& id : assetIds) {
        QString absPath;
        if (resolveOnlinePath(id, &absPath, nullptr, nullptr, nullptr)) {
            urls.append(QUrl::fromLocalFile(QDir::cleanPath(absPath)));
        }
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
    auto* drag = new QDrag(dragParent);
    auto* mime = new QMimeData();
    mime->setUrls(urls);
    mime->setText(QDir::toNativeSeparators(urls.first().toLocalFile()));
    drag->setMimeData(mime);

    const QString firstName = QFileInfo(urls.first().toLocalFile()).fileName();
    drag->setPixmap(makeDragBadgePixmap(static_cast<int>(urls.size()), firstName));
    drag->setHotSpot(QPoint(14, 17));
    drag->exec(Qt::CopyAction);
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
    if (m_registry == nullptr || m_registry->cacheRoot().isEmpty()) {
        return;
    }
    const uint64_t nextGen = m_preloadGen->fetch_add(1, std::memory_order_relaxed) + 1;
    QThreadPool* targetPool = m_pool != nullptr ? m_pool : QThreadPool::globalInstance();
    const QString cacheRoot = m_registry->cacheRoot();

    for (const QString& id : assetIds) {
        QString absPath;
        QString extLower;
        if (resolveOnlinePath(id, &absPath, &extLower, nullptr, nullptr)) {
            bool useHdr = isRawExtension(extLower);
            if (!useHdr && m_libraryCtrl != nullptr) {
                const QVariantMap meta = m_libraryCtrl->assetById(id);
                useHdr = meta.value(QStringLiteral("isHdr")).toBool();
            }
            auto* task = new PreloadPreviewTask(this, m_registry, m_preloadGen, nextGen, id,
                                                absPath, cacheRoot, useHdr);
            targetPool->start(task, -1);  // 低优先级后台预热，绝不抢占当前大图解码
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
    if (resolveOnlinePath(assetId, &absPath, nullptr, nullptr, nullptr)) {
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
