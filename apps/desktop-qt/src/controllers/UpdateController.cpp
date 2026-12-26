#include "controllers/UpdateController.h"

#include <QCoreApplication>
#include <QDateTime>
#include <QDesktopServices>
#include <QDir>
#include <QFileInfo>
#include <QProcess>
#include <QStandardPaths>
#include <QSysInfo>
#include <QUrl>

#include <cmath>

#include "bridge/EngineHandle.h"
#include "controllers/AppShellController.h"
#include "controllers/EngineController.h"
#include "miaopic_ffi.h"

namespace miaopic {

namespace {
constexpr const char* kGithubRepoSlug = "LLLEIHH/MiaoPic";
}

UpdateController::UpdateController(QObject* parent) : QObject(parent), m_startupTimer(this) {
    m_startupTimer.setSingleShot(true);
    m_startupTimer.setInterval(5000);
    connect(&m_startupTimer, &QTimer::timeout, this, [this]() {
        if (m_shuttingDown || !m_autoCheckEnabled || m_checking || m_downloading) return;
        if (!canAutoCheckToday()) {
            return;
        }
        checkForUpdates(false);
    });
}

UpdateController::~UpdateController() {
    shutdown();
}

void UpdateController::initialize(EngineController* engineCtrl, AppShellController* shellCtrl,
                                  const QString& customConfigDir) {
    m_engine = engineCtrl;
    m_shell = shellCtrl;
    m_shuttingDown = false;
    m_configFilePath = AppPaths::resolveConfigFile(
        customConfigDir, QStringLiteral("update-state.json"), QStringLiteral("update-state.json"));
    loadState();
    miaopic_update_register_progress_listener(&UpdateController::onFfiEvent, this);
}

void UpdateController::scheduleStartupCheck() {
    if (m_shuttingDown || !m_autoCheckEnabled) return;
    if (!m_startupTimer.isActive()) {
        m_startupTimer.start();
    }
}

void UpdateController::shutdown() {
    if (m_shuttingDown) return;
    m_shuttingDown = true;
    m_startupTimer.stop();
    miaopic_update_cancel_download();
    miaopic_update_register_progress_listener(nullptr, nullptr);
}

void UpdateController::setAutoCheckEnabled(bool enabled) {
    if (!PropUtil::setAndEmit(m_autoCheckEnabled, enabled, this,
                              &UpdateController::autoCheckEnabledChanged)) {
        return;
    }
    if (!m_autoCheckEnabled) {
        m_startupTimer.stop();
    }
    saveState();
}

void UpdateController::setUpdateSource(const QString& source) {
    const QString low = source.trimmed().toLower();
    const QString norm = (low == QStringLiteral("mirror") || low == QStringLiteral("official"))
                             ? low
                             : QStringLiteral("auto");
    if (!PropUtil::setAndEmit(m_updateSource, norm, this,
                              &UpdateController::updateSourceChanged)) {
        return;
    }
    saveState();
}

bool UpdateController::canAutoCheckToday(const QDateTime& now) const {
    if (!m_autoCheckEnabled) return false;
    const QDate today = now.toLocalTime().date();
    if (!m_lastAutoCheckDate.isEmpty() && m_lastAutoCheckDate == today.toString(Qt::ISODate)) {
        return false;
    }
    if (m_lastCheckMs > 0) {
        const QDate lastDate = QDateTime::fromMSecsSinceEpoch(m_lastCheckMs).toLocalTime().date();
        if (lastDate == today) {
            return false;
        }
    }
    return true;
}

void UpdateController::recordAutoCheckDateForTest(const QString& isoDate) {
    m_lastAutoCheckDate = isoDate.trimmed();
    saveState();
}

QString UpdateController::appVersion() const {
    const QString v = QCoreApplication::applicationVersion().trimmed();
    return v.isEmpty() ? EngineHandle::ffiVersion() : v;
}

QString UpdateController::ffiVersion() const {
    return EngineHandle::ffiVersion();
}

QString UpdateController::qtVersion() const {
    return QString::fromLatin1(qVersion());
}

QString UpdateController::platformSummary() const {
    const QString arch = QSysInfo::currentCpuArchitecture();
#ifdef Q_OS_WIN
    const QString os = QStringLiteral("Windows");
#elif defined(Q_OS_MACOS)
    const QString os = QStringLiteral("macOS");
#else
    const QString os = QStringLiteral("Linux");
#endif
    const QString archLabel = (arch == QStringLiteral("x86_64")) ? QStringLiteral("x64") : arch;
    return QStringLiteral("%1 %2 · Qt %3 + Rust").arg(os, archLabel, qtVersion());
}

QString UpdateController::lastCheckedLabel() const {
    if (m_lastCheckMs <= 0) return QStringLiteral("尚未检查");
    const qint64 diffSec = (QDateTime::currentMSecsSinceEpoch() - m_lastCheckMs) / 1000;
    if (diffSec < 60) return QStringLiteral("刚刚");
    if (diffSec < 3600) return QStringLiteral("%1 分钟前").arg(diffSec / 60);
    return QDateTime::fromMSecsSinceEpoch(m_lastCheckMs)
        .toLocalTime()
        .toString(QStringLiteral("yyyy-MM-dd HH:mm"));
}

QString UpdateController::assetSizeText() const {
    return m_assetSize > 0 ? AppPaths::formatBytes(m_assetSize) : QString();
}

double UpdateController::downloadProgress() const noexcept {
    if (!m_downloading) {
        return m_status == QStringLiteral("downloaded") ? 1.0 : 0.0;
    }
    if (m_downloadTotalBytes <= 0) return -1.0;
    return std::clamp(static_cast<double>(m_downloadedBytes) /
                          static_cast<double>(m_downloadTotalBytes),
                      0.0, 1.0);
}

QString UpdateController::downloadProgressText() const {
    if (!m_downloading) return QString();
    if (m_downloadTotalBytes > 0) {
        const int pct = static_cast<int>(std::round(downloadProgress() * 100.0));
        return QStringLiteral("%1 / %2 (%3%)")
            .arg(AppPaths::formatBytes(m_downloadedBytes),
                 AppPaths::formatBytes(m_downloadTotalBytes))
            .arg(pct);
    }
    return QStringLiteral("已下载 %1").arg(AppPaths::formatBytes(m_downloadedBytes));
}

void UpdateController::checkForUpdates(bool manual) {
    if (m_shuttingDown || m_checking || m_downloading) return;
    if (m_engine == nullptr || !m_engine->engineHandle().isValid()) {
        if (manual) {
            m_status = QStringLiteral("error");
            m_errorMessage = QStringLiteral("引擎尚未就绪，请稍后重试");
            emit stateChanged();
            showToast(m_errorMessage, QStringLiteral("warn"));
        }
        return;
    }

    m_checking = true;
    m_status = QStringLiteral("checking");
    m_errorMessage.clear();
    if (!manual) {
        // 每天最多自动检查一次：发起静默检查即记录当日日期，避免离线环境下反复重试
        m_lastAutoCheckDate = QDate::currentDate().toString(Qt::ISODate);
        saveState();
    }
    emit stateChanged();

    const QByteArray curUtf8 = appVersion().toUtf8();
    const QByteArray repoUtf8(kGithubRepoSlug);
    const QByteArray sourceUtf8 = m_updateSource.toUtf8();

    FfiAsync::dispatchJson(
        m_engine->engineHandle(), m_engine->dispatcher(), this, miaopic_update_check_async,
        [this]() { return !m_shuttingDown; },
        [this, manual](const QJsonObject& obj) {
            m_checking = false;
            m_lastCheckMs = QDateTime::currentMSecsSinceEpoch();
            m_lastAutoCheckDate = QDate::currentDate().toString(Qt::ISODate);
            saveState();

            m_latestVersion = obj.value(QStringLiteral("latestVersion")).toString();
            m_tagName = obj.value(QStringLiteral("tagName")).toString();
            m_releaseName = obj.value(QStringLiteral("releaseName")).toString();
            m_releaseNotes = obj.value(QStringLiteral("releaseNotes")).toString();
            m_releaseUrl = obj.value(QStringLiteral("releaseUrl")).toString();
            m_publishedAt = formatPublishedDate(obj.value(QStringLiteral("publishedAt")).toString());
            m_hasRelease = obj.value(QStringLiteral("hasRelease")).toBool(false);
            m_updateAvailable = obj.value(QStringLiteral("updateAvailable")).toBool(false);
            m_lastUsedSource = obj.value(QStringLiteral("usedSource")).toString();

            const QString nextAssetName = obj.value(QStringLiteral("assetName")).toString();
            const qint64 nextAssetSize = obj.value(QStringLiteral("assetSize")).toInteger(0);
            if (nextAssetName != m_assetName || nextAssetSize != m_assetSize) {
                m_downloadedFilePath.clear();
            }
            m_assetName = nextAssetName;
            m_assetDownloadUrl = obj.value(QStringLiteral("assetDownloadUrl")).toString();
            m_assetSize = nextAssetSize;
            m_assetIsInstaller = obj.value(QStringLiteral("assetIsInstaller")).toBool(false);
            m_errorMessage.clear();

            if (!m_downloadedFilePath.isEmpty()) {
                const QFileInfo fi(m_downloadedFilePath);
                if (!fi.exists() || (m_assetSize > 0 && fi.size() != m_assetSize)) {
                    m_downloadedFilePath.clear();
                }
            }

            if (m_updateAvailable) {
                m_status = m_downloadedFilePath.isEmpty() ? QStringLiteral("available")
                                                          : QStringLiteral("downloaded");
            } else {
                m_status = QStringLiteral("up_to_date");
            }
            emit stateChanged();

            if (m_updateAvailable) {
                if (manual) {
                    showToast(QStringLiteral("发现新版本 v%1").arg(m_latestVersion),
                              QStringLiteral("ok"));
                } else {
                    showToast(
                        QStringLiteral("发现新版本 v%1，可在「设置 → 关于」中更新")
                            .arg(m_latestVersion),
                        QStringLiteral("info"));
                }
            } else if (manual) {
                showToast(QStringLiteral("当前已是最新版本 v%1").arg(appVersion()),
                          QStringLiteral("ok"));
            }
        },
        [this, manual](const FfiCallResult& res) {
            m_checking = false;
            if (manual) {
                m_status = QStringLiteral("error");
                m_errorMessage = res.message.isEmpty() ? QStringLiteral("检查更新失败") : res.message;
                emit stateChanged();
                showToast(m_errorMessage, QStringLiteral("warn"));
            } else {
                m_status = m_updateAvailable ? QStringLiteral("available") : QStringLiteral("idle");
                emit stateChanged();
            }
        },
        curUtf8.constData(), repoUtf8.constData(), sourceUtf8.constData());
}

void UpdateController::downloadUpdate() {
    if (m_shuttingDown || m_downloading || !m_updateAvailable) return;
    if (m_assetDownloadUrl.isEmpty()) {
        openReleasePage();
        showToast(QStringLiteral("该版本未附带安装包，已打开 GitHub 发布页"), QStringLiteral("info"));
        return;
    }
    if (!m_downloadedFilePath.isEmpty() && QFileInfo::exists(m_downloadedFilePath)) {
        m_status = QStringLiteral("downloaded");
        emit stateChanged();
        return;
    }
    if (m_engine == nullptr || !m_engine->engineHandle().isValid()) {
        showToast(QStringLiteral("引擎尚未就绪，请稍后重试"), QStringLiteral("warn"));
        return;
    }

    const QString updateDir =
        QDir(QStandardPaths::writableLocation(QStandardPaths::TempLocation))
            .filePath(QStringLiteral("MiaoPic-Update"));
    QDir().mkpath(updateDir);
    const QString safeName =
        AppPaths::sanitizeFileName(m_assetName, QString(), QStringLiteral("MiaoPic-Setup-win-x64.exe"));
    const QString destPath = QDir(updateDir).filePath(safeName);

    m_downloading = true;
    m_cancelRequested = false;
    m_status = QStringLiteral("downloading");
    m_downloadedBytes = 0;
    m_downloadTotalBytes = m_assetSize;
    m_errorMessage.clear();
    emit stateChanged();
    emit progressChanged();

    const QByteArray urlUtf8 = m_assetDownloadUrl.toUtf8();
    const QByteArray sourceUtf8 = m_updateSource.toUtf8();
    const QByteArray destUtf8 = destPath.toUtf8();

    FfiAsync::dispatchJson(
        m_engine->engineHandle(), m_engine->dispatcher(), this, miaopic_update_download_async,
        [this]() { return !m_shuttingDown; },
        [this](const QJsonObject& obj) {
            m_downloading = false;
            m_cancelRequested = false;
            m_downloadedFilePath = obj.value(QStringLiteral("savedPath")).toString();
            const QString used = obj.value(QStringLiteral("usedSource")).toString();
            if (!used.isEmpty()) m_lastUsedSource = used;
            const qint64 bytes = obj.value(QStringLiteral("bytes")).toInteger(0);
            if (bytes > 0) {
                m_downloadedBytes = bytes;
                if (m_downloadTotalBytes <= 0) m_downloadTotalBytes = bytes;
            }
            m_status = QStringLiteral("downloaded");
            emit stateChanged();
            emit progressChanged();
            showToast(QStringLiteral("更新包下载完成，点击「立即安装」开始更新"),
                      QStringLiteral("ok"));
        },
        [this](const FfiCallResult& res) {
            m_downloading = false;
            const bool cancelled =
                m_cancelRequested || res.codeStr == QStringLiteral("ERR_CANCELLED");
            m_cancelRequested = false;
            if (cancelled) {
                m_status = m_updateAvailable ? QStringLiteral("available") : QStringLiteral("idle");
                m_errorMessage.clear();
                emit stateChanged();
                emit progressChanged();
                showToast(QStringLiteral("已取消更新包下载"), QStringLiteral("info"));
            } else {
                m_status = QStringLiteral("error");
                m_errorMessage = res.message.isEmpty() ? QStringLiteral("下载更新包失败") : res.message;
                emit stateChanged();
                emit progressChanged();
                showToast(QStringLiteral("下载失败：") + m_errorMessage, QStringLiteral("error"));
            }
        },
        urlUtf8.constData(), sourceUtf8.constData(), destUtf8.constData());
}

void UpdateController::cancelDownload() {
    if (!m_downloading) return;
    m_cancelRequested = true;
    miaopic_update_cancel_download();
}

void UpdateController::installDownloadedUpdate() {
    if (m_downloadedFilePath.isEmpty() || !QFileInfo::exists(m_downloadedFilePath)) {
        m_downloadedFilePath.clear();
        m_status = m_updateAvailable ? QStringLiteral("available") : QStringLiteral("idle");
        emit stateChanged();
        showToast(QStringLiteral("未找到已下载的更新文件，请重新下载"), QStringLiteral("warn"));
        return;
    }

    const QString lower = m_downloadedFilePath.toLower();
    if (m_assetIsInstaller && (lower.endsWith(QStringLiteral(".exe")) || lower.endsWith(QStringLiteral(".msi")))) {
        bool started = false;
        if (lower.endsWith(QStringLiteral(".exe"))) {
            started = QProcess::startDetached(m_downloadedFilePath, QStringList{});
        } else {
            started = QDesktopServices::openUrl(QUrl::fromLocalFile(m_downloadedFilePath));
        }
        if (started) {
            showToast(QStringLiteral("正在启动安装程序并退出 MiaoPic…"), QStringLiteral("info"));
            if (m_shell != nullptr) {
                QTimer::singleShot(180, m_shell, &AppShellController::quitApplication);
            }
        } else {
            QDesktopServices::openUrl(QUrl::fromLocalFile(QFileInfo(m_downloadedFilePath).absolutePath()));
            showToast(QStringLiteral("无法直接启动安装程序，已打开所在目录"), QStringLiteral("warn"));
        }
        return;
    }

    QDesktopServices::openUrl(QUrl::fromLocalFile(QFileInfo(m_downloadedFilePath).absolutePath()));
    showToast(QStringLiteral("已打开更新包所在目录，请解压替换"), QStringLiteral("info"));
}

void UpdateController::openReleasePage() const {
    QDesktopServices::openUrl(QUrl(releaseUrl()));
}

void UpdateController::openRepoUrl() const {
    QDesktopServices::openUrl(QUrl(repoUrl()));
}

void UpdateController::openReleasesUrl() const {
    QDesktopServices::openUrl(QUrl(releasesUrl()));
}

void UpdateController::openIssuesUrl() const {
    QDesktopServices::openUrl(QUrl(issuesUrl()));
}

void UpdateController::openLicenseFile() const {
    const QString local = findLocalDocFile({QStringLiteral("LICENSE"), QStringLiteral("COPYING")});
    if (!local.isEmpty()) {
        QDesktopServices::openUrl(QUrl::fromLocalFile(local));
        return;
    }
    QDesktopServices::openUrl(QUrl(licenseUrl()));
}

void UpdateController::openThirdPartyNotices() const {
    const QString local = findLocalDocFile(
        {QStringLiteral("THIRD_PARTY_NOTICES.md"), QStringLiteral("v3/THIRD_PARTY_NOTICES.md")});
    if (!local.isEmpty()) {
        QDesktopServices::openUrl(QUrl::fromLocalFile(local));
        return;
    }
    QDesktopServices::openUrl(
        QUrl(QStringLiteral("https://github.com/LLLEIHH/MiaoPic/blob/main/v3/THIRD_PARTY_NOTICES.md")));
}

void UpdateController::copyDiagnostics() const {
    if (m_shell == nullptr) return;
    const QString summary =
        QStringLiteral("MiaoPic v%1\nFFI 引擎: v%2\n运行环境: %3\n系统版本: %4\n开源协议: %5\n仓库地址: %6")
            .arg(appVersion(), ffiVersion(), platformSummary(), QSysInfo::prettyProductName(),
                 licenseName(), repoUrl());
    m_shell->copyText(summary, QStringLiteral("已复制软件版本与环境信息"));
}

void UpdateController::onFfiEvent(const char* eventType, const char* payloadJson, void* userData) {
    if (eventType == nullptr || payloadJson == nullptr || userData == nullptr) return;
    auto* self = static_cast<UpdateController*>(userData);
    QString ev = QString::fromUtf8(eventType);
    QByteArray payload(payloadJson);
    QPointer<UpdateController> guard(self);
    QMetaObject::invokeMethod(
        self,
        [guard, ev = std::move(ev), payload = std::move(payload)]() {
            if (guard && !guard->m_shuttingDown) {
                guard->handleProgressEvent(ev, payload);
            }
        },
        Qt::QueuedConnection);
}

void UpdateController::handleProgressEvent(const QString& eventType, const QByteArray& payloadUtf8) {
    if (eventType != QStringLiteral("update.download_progress") || !m_downloading) return;
    const QJsonObject obj = JsonUtil::parseObject(payloadUtf8);
    m_downloadedBytes = obj.value(QStringLiteral("downloadedBytes")).toInteger(m_downloadedBytes);
    const qint64 total = obj.value(QStringLiteral("totalBytes")).toInteger(0);
    if (total > 0) {
        m_downloadTotalBytes = total;
    }
    emit progressChanged();
}

void UpdateController::loadState() {
    const QJsonObject obj = JsonStore::readObject(m_configFilePath);
    if (obj.isEmpty()) return;
    m_autoCheckEnabled = obj.value(QStringLiteral("autoCheckEnabled")).toBool(true);
    const QString src = obj.value(QStringLiteral("updateSource")).toString().trimmed().toLower();
    m_updateSource = (src == QStringLiteral("mirror") || src == QStringLiteral("official"))
                         ? src
                         : QStringLiteral("auto");
    m_lastCheckMs = obj.value(QStringLiteral("lastCheckMs")).toInteger(0);
    m_lastAutoCheckDate = obj.value(QStringLiteral("lastAutoCheckDate")).toString().trimmed();
    if (m_lastAutoCheckDate.isEmpty() && m_lastCheckMs > 0) {
        m_lastAutoCheckDate =
            QDateTime::fromMSecsSinceEpoch(m_lastCheckMs).toLocalTime().date().toString(Qt::ISODate);
    }
}

void UpdateController::saveState() const {
    if (m_configFilePath.isEmpty()) return;
    JsonStore::writeAtomicJson(
        m_configFilePath,
        QJsonObject{
            {QStringLiteral("autoCheckEnabled"), m_autoCheckEnabled},
            {QStringLiteral("updateSource"), m_updateSource},
            {QStringLiteral("lastCheckMs"), m_lastCheckMs},
            {QStringLiteral("lastAutoCheckDate"), m_lastAutoCheckDate},
        });
}

QString UpdateController::findLocalDocFile(const QStringList& relativeCandidates) const {
    QDir probe(QCoreApplication::applicationDirPath());
    for (int depth = 0; depth < 7; ++depth) {
        for (const QString& rel : relativeCandidates) {
            const QString cand = probe.filePath(rel);
            if (QFileInfo::exists(cand) && QFileInfo(cand).isFile()) {
                return cand;
            }
        }
        if (!probe.cdUp()) break;
    }
    return {};
}

void UpdateController::showToast(const QString& text, const QString& tone) const {
    if (m_shell != nullptr && !text.isEmpty()) {
        m_shell->showToast(text, tone);
    }
}

QString UpdateController::formatPublishedDate(const QString& isoStr) {
    const QString trimmed = isoStr.trimmed();
    if (trimmed.isEmpty()) return QString();
    const QDateTime dt = QDateTime::fromString(trimmed, Qt::ISODate);
    if (!dt.isValid()) return trimmed.left(10);
    return dt.toLocalTime().toString(QStringLiteral("yyyy-MM-dd"));
}

}  // namespace miaopic
