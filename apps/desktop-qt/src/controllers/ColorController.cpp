#include "controllers/ColorController.h"

#include <QDir>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonObject>
#include <QMutexLocker>

#include <algorithm>

#include "controllers/AppShellController.h"
#include "controllers/LibraryController.h"
#include "controllers/MediaLabController.h"
#include "miaopic_ffi.h"
#include "platform/HdrDisplayMonitor.h"
#include "providers/MediaRegistry.h"

namespace miaopic {

ColorController::ColorController(QObject* parent) : QObject(parent) {}

void ColorController::initialize(HdrDisplayMonitor* hdrMonitor, MediaLabController* mediaLab,
                                 LibraryController* library, AppShellController* shell,
                                 const QString& customConfigDir) {
    m_hdrMonitor = hdrMonitor;
    m_mediaLab = mediaLab;
    m_library = library;
    m_shell = shell;

    m_stateFilePath = AppPaths::resolveConfigFile(
        customConfigDir, QStringLiteral("color-state.json"),
        QStringLiteral("v3-color-state.json"));
    m_userIccDir = QDir(QFileInfo(m_stateFilePath).absolutePath()).filePath(QStringLiteral("icc"));

    loadState();

    const QByteArray dirUtf8 = m_userIccDir.toUtf8();
    const FfiCallResult initRes =
        FfiCallResult::takeRaw(miaopic_color_init_user_dir(dirUtf8.constData()));
    if (initRes.isOk()) {
        applyCmykPayload(JsonUtil::parseObject(initRes.payloadJsonUtf8));
    }

    // 若用户此前显式选择过 CMYK 兜底配置，则在启动时自动恢复
    if (!m_savedCmykId.isEmpty()) {
        const bool isBuiltin = (m_savedCmykSource == QStringLiteral("builtin")) ||
                               (m_savedCmykId == QStringLiteral("builtin:cgats001-micro"));
        const QString target = isBuiltin ? QStringLiteral("builtin:cgats001-micro") : m_savedCmykPath;
        if (!target.isEmpty()) {
            const QByteArray targetUtf8 = target.toUtf8();
            const FfiCallResult setRes = FfiCallResult::takeRaw(miaopic_color_set_cmyk_profile(
                targetUtf8.constData(), m_savedCmykSource == QStringLiteral("user")));
            if (setRes.isOk()) {
                applyCmykPayload(JsonUtil::parseObject(setRes.payloadJsonUtf8));
            }
        }
    }

    if (m_hdrMonitor != nullptr) {
        connect(m_hdrMonitor, &HdrDisplayMonitor::displayStateChanged, this,
                &ColorController::syncFromDisplayMonitor, Qt::UniqueConnection);
    }
    syncFromDisplayMonitor();
}

QString ColorController::activeLutIccPath() const {
    QMutexLocker locker(&m_lutPathMutex);
    return m_activeLutIccPath;
}

bool ColorController::gridLutActive() const noexcept {
    return m_gridLutUserEnabled && !m_displayOsManaged && !m_displayHdrActive && m_displayIccValid &&
           !m_displayIccIsSrgb && !m_displayIccPath.isEmpty();
}

bool ColorController::canvasLutActive() const noexcept {
    return gridLutActive() || (m_softProofEnabled && !m_softProofProfilePath.isEmpty());
}

void ColorController::bumpCanvasLut() {
    ++m_canvasLutRevision;
    emit canvasLutChanged();
}

std::shared_ptr<const Lut3DBuffer> ColorController::buildCanvasLut3D(bool outputLinearScrgb,
                                                                     bool* outActive,
                                                                     QString* outError) const {
    const bool proofOn = m_softProofEnabled && !m_softProofProfilePath.isEmpty();
    const bool screenCalibOn = !outputLinearScrgb && gridLutActive();
    if (!proofOn && !screenCalibOn) {
        if (outActive) *outActive = false;
        return nullptr;
    }

    const QByteArray screenUtf8 = screenCalibOn ? m_displayIccPath.toUtf8() : QByteArray();
    const QByteArray proofUtf8 = proofOn ? m_softProofProfilePath.toUtf8() : QByteArray();
    MiaoFfiLut3DResult res = miaopic_color_build_canvas_lut_3d(
        screenUtf8.isEmpty() ? nullptr : screenUtf8.constData(),
        proofUtf8.isEmpty() ? nullptr : proofUtf8.constData(),
        static_cast<uint8_t>(std::clamp(m_softProofIntent, 0, 1)), outputLinearScrgb);
    if (res.status.code == MiaoFfiErrorCode_Ok && res.data_ptr != nullptr && res.data_len > 0 &&
        res.arc_ctx != nullptr && res.grid_size >= 2) {
        auto buf = std::make_shared<Lut3DBuffer>(res.data_ptr, res.data_len, res.arc_ctx,
                                                 static_cast<int>(res.grid_size));
        res.data_ptr = nullptr;
        res.data_len = 0;
        res.arc_ctx = nullptr;
        miaopic_ffi_lut3d_result_free(res);
        if (outActive) *outActive = true;
        return buf;
    }
    if (outError) {
        *outError = res.status.message ? QString::fromUtf8(res.status.message)
                                       : QStringLiteral("构建 3D LUT 失败");
    }
    miaopic_ffi_lut3d_result_free(res);
    if (outActive) *outActive = false;
    return nullptr;
}

QString ColorController::displayStatusSummary() const {
    if (m_displayHdrActive) {
        return QStringLiteral("HDR 真彩模式运行中 · 缩略图走系统合成，精看视口直出线性 scRGB");
    }
    if (m_displayOsManaged) {
        return QStringLiteral("已由 Windows 自动色彩管理 (ACM) 接管 · 缩略图 3D LUT 自动直通防双重衰减");
    }
    if (!m_displayIccValid || m_displayIccPath.isEmpty()) {
        return QStringLiteral("未检测到自定义显示器 ICC · 默认按标准 sRGB 直通输出");
    }
    if (m_displayIccIsSrgb) {
        return QStringLiteral("标准 sRGB 显示器（%1）· 零计算直通输出").arg(m_displayIccName);
    }
    const QString gamutLabel = m_displayIsWideGamut ? QStringLiteral("广色域显示器")
                                                    : QStringLiteral("已校色显示器");
    if (m_gridLutUserEnabled) {
        return QStringLiteral("%1（%2）· 已开启画廊 3D LUT 自动防过饱和")
            .arg(gamutLabel, m_displayIccName);
    }
    return QStringLiteral("%1（%2）· 软件 3D LUT 校准已手动关闭").arg(gamutLabel, m_displayIccName);
}

void ColorController::setGridLutUserEnabled(bool enabled) {
    if (m_gridLutUserEnabled == enabled) return;
    const bool prevActive = gridLutActive();
    m_gridLutUserEnabled = enabled;
    saveState();

    const bool nextActive = gridLutActive();
    {
        QMutexLocker locker(&m_lutPathMutex);
        m_activeLutIccPath = nextActive ? m_displayIccPath : QString();
    }
    if (prevActive != nextActive) {
        ++m_gridLutRevision;
        bumpCanvasLut();
    }
    emit displayColorChanged();
}

void ColorController::refreshDisplayProfile() {
    if (m_hdrMonitor != nullptr) {
        m_hdrMonitor->refresh();
    }
    syncFromDisplayMonitor();
}

void ColorController::syncFromDisplayMonitor() {
    const QString nextPath = m_hdrMonitor ? m_hdrMonitor->displayIccPath() : QString();
    const bool nextOsManaged = m_hdrMonitor ? m_hdrMonitor->osColorManaged() : false;
    const bool nextHdr = m_hdrMonitor ? m_hdrMonitor->hdrDisplayActive() : false;
    const int nextBpc = m_hdrMonitor ? m_hdrMonitor->bitsPerChannel() : 8;

    const bool prevActive = gridLutActive();
    const QString prevLutPath = activeLutIccPath();

    bool nextValid = false;
    bool nextIsSrgb = true;
    bool nextWide = false;
    QString nextName;
    if (!nextPath.isEmpty()) {
        const QByteArray pUtf8 = nextPath.toUtf8();
        const FfiCallResult probeRes =
            FfiCallResult::takeRaw(miaopic_color_probe_icc_info(pUtf8.constData()));
        if (probeRes.isOk()) {
            const QJsonObject obj = JsonUtil::parseObject(probeRes.payloadJsonUtf8);
            nextValid = obj.value(QStringLiteral("valid")).toBool(false);
            nextName = obj.value(QStringLiteral("name")).toString();
            nextIsSrgb = obj.value(QStringLiteral("isIdentitySrgb")).toBool(true);
            nextWide = obj.value(QStringLiteral("isWideGamut")).toBool(false);
        }
    }

    const bool changed = (m_displayIccPath != nextPath) || (m_displayIccName != nextName) ||
                         (m_displayIccValid != nextValid) || (m_displayIccIsSrgb != nextIsSrgb) ||
                         (m_displayIsWideGamut != nextWide) ||
                         (m_displayOsManaged != nextOsManaged) ||
                         (m_displayHdrActive != nextHdr) || (m_displayBitsPerChannel != nextBpc);

    m_displayIccPath = nextPath;
    m_displayIccName = nextName;
    m_displayIccValid = nextValid;
    m_displayIccIsSrgb = nextIsSrgb;
    m_displayIsWideGamut = nextWide;
    m_displayOsManaged = nextOsManaged;
    m_displayHdrActive = nextHdr;
    m_displayBitsPerChannel = nextBpc;

    const bool nextActive = gridLutActive();
    const QString nextLutPath = nextActive ? m_displayIccPath : QString();
    {
        QMutexLocker locker(&m_lutPathMutex);
        m_activeLutIccPath = nextLutPath;
    }
    if (prevActive != nextActive || prevLutPath != nextLutPath) {
        ++m_gridLutRevision;
        bumpCanvasLut();
        emit displayColorChanged();
    } else if (changed) {
        emit displayColorChanged();
    }
}

void ColorController::refreshCmykProfiles() {
    const QByteArray dirUtf8 = m_userIccDir.toUtf8();
    const FfiCallResult res =
        FfiCallResult::takeRaw(miaopic_color_init_user_dir(dirUtf8.constData()));
    if (res.isOk()) {
        applyCmykPayload(JsonUtil::parseObject(res.payloadJsonUtf8));
    }
}

void ColorController::selectCmykProfile(const QString& id, const QString& path,
                                        const QString& source) {
    const bool isBuiltin =
        (source == QStringLiteral("builtin")) || (id == QStringLiteral("builtin:cgats001-micro"));
    const QString arg = isBuiltin ? QStringLiteral("builtin:cgats001-micro") : path;
    const QByteArray argUtf8 = arg.toUtf8();
    const FfiCallResult res = FfiCallResult::takeRaw(
        miaopic_color_set_cmyk_profile(argUtf8.constData(), source == QStringLiteral("user")));
    if (!res.isOk()) {
        if (m_shell != nullptr) {
            m_shell->showToast(QStringLiteral("切换 CMYK 色彩配置失败：") + res.message,
                               QStringLiteral("error"));
        }
        return;
    }
    applyCmykPayload(JsonUtil::parseObject(res.payloadJsonUtf8));
    m_savedCmykId = id;
    m_savedCmykPath = isBuiltin ? QString() : path;
    m_savedCmykSource = source;
    saveState();
    invalidateThumbsAfterCmykChange();
    if (m_shell != nullptr) {
        m_shell->showToast(
            QStringLiteral("已切换默认 CMYK 配置为「%1」，正在刷新画廊缩略图").arg(m_activeCmykName),
            QStringLiteral("ok"));
    }
}

void ColorController::importCmykIcc(const QString& fileUrl) {
    const QString local = AppPaths::toNativeLocalPath(fileUrl);
    if (local.isEmpty()) return;
    const QByteArray srcUtf8 = local.toUtf8();
    const QByteArray dirUtf8 = m_userIccDir.toUtf8();
    const FfiCallResult res =
        FfiCallResult::takeRaw(miaopic_color_import_cmyk_icc(srcUtf8.constData(), dirUtf8.constData()));
    if (!res.isOk()) {
        if (m_shell != nullptr) {
            m_shell->showToast(QStringLiteral("导入 CMYK ICC 失败：") + res.message,
                               QStringLiteral("error"));
        }
        return;
    }
    const QJsonObject obj = JsonUtil::parseObject(res.payloadJsonUtf8);
    applyCmykPayload(obj);
    const QJsonObject imp = obj.value(QStringLiteral("imported")).toObject();
    m_savedCmykId = imp.value(QStringLiteral("id")).toString();
    m_savedCmykPath = imp.value(QStringLiteral("path")).toString();
    m_savedCmykSource = QStringLiteral("user");
    saveState();
    invalidateThumbsAfterCmykChange();
    if (m_shell != nullptr) {
        m_shell->showToast(
            QStringLiteral("已导入并启用 CMYK ICC：「%1」").arg(m_activeCmykName),
            QStringLiteral("ok"));
    }
}

void ColorController::applyCmykPayload(const QJsonObject& obj) {
    m_activeCmykName = obj.value(QStringLiteral("activeName")).toString();
    m_activeCmykSource = obj.value(QStringLiteral("activeSource")).toString(QStringLiteral("builtin"));
    m_activeCmykPath = obj.value(QStringLiteral("activePath")).toString();
    m_cmykProfiles = JsonUtil::toVariantMapList(obj.value(QStringLiteral("profiles")).toArray());
    emit cmykProfilesChanged();
    refreshDefaultSoftProofTarget();
}

void ColorController::refreshDefaultSoftProofTarget() {
    QString nextPath;
    QString nextName;
    auto pickFromList = [&](const QString& targetPath) -> bool {
        if (targetPath.isEmpty()) return false;
        for (const QVariant& v : m_cmykProfiles) {
            const QVariantMap m = v.toMap();
            if (!m.value(QStringLiteral("canSoftProof")).toBool()) continue;
            const QString p = m.value(QStringLiteral("path")).toString();
            if (p.compare(targetPath, Qt::CaseInsensitive) == 0) {
                nextPath = p;
                nextName = m.value(QStringLiteral("name")).toString();
                return true;
            }
        }
        return false;
    };
    if (!pickFromList(m_savedSoftProofPath) && !pickFromList(m_activeCmykPath)) {
        for (const QVariant& v : m_cmykProfiles) {
            const QVariantMap m = v.toMap();
            if (m.value(QStringLiteral("canSoftProof")).toBool()) {
                nextPath = m.value(QStringLiteral("path")).toString();
                nextName = m.value(QStringLiteral("name")).toString();
                break;
            }
        }
    }
    const bool changed = (m_softProofProfilePath != nextPath) || (m_softProofProfileName != nextName);
    m_softProofProfilePath = nextPath;
    m_softProofProfileName = nextName;
    if (m_softProofProfilePath.isEmpty() && m_softProofEnabled) {
        m_softProofEnabled = false;
    }
    if (changed) {
        emit softProofChanged();
        if (m_softProofEnabled) bumpCanvasLut();
    }
}

void ColorController::setSoftProofEnabled(bool enabled) {
    if (enabled && m_softProofProfilePath.isEmpty()) {
        if (m_shell != nullptr) {
            m_shell->showToast(
                QStringLiteral("无双向 CMYK 软打样配置：请在「偏好设置 → 色彩管理」导入本地印刷 .icc/.icm"),
                QStringLiteral("warn"));
        }
        return;
    }
    if (m_softProofEnabled == enabled) return;
    m_softProofEnabled = enabled;
    emit softProofChanged();
    bumpCanvasLut();
}

void ColorController::toggleSoftProof() { setSoftProofEnabled(!m_softProofEnabled); }

void ColorController::setSoftProofIntent(int intent) {
    const int clamped = (intent == 1) ? 1 : 0;
    if (m_softProofIntent == clamped) return;
    m_softProofIntent = clamped;
    saveState();
    emit softProofChanged();
    if (m_softProofEnabled) bumpCanvasLut();
}

void ColorController::cycleSoftProofIntent() { setSoftProofIntent(m_softProofIntent == 0 ? 1 : 0); }

void ColorController::selectSoftProofProfile(const QString& path, const QString& name) {
    if (path.isEmpty()) return;
    m_savedSoftProofPath = path;
    m_softProofProfilePath = path;
    m_softProofProfileName = name.isEmpty() ? QFileInfo(path).baseName() : name;
    saveState();
    emit softProofChanged();
    if (m_softProofEnabled) bumpCanvasLut();
}

void ColorController::invalidateThumbsAfterCmykChange() {
    if (m_mediaLab != nullptr) {
        if (const QString cacheDir = m_mediaLab->cacheDir(); !cacheDir.isEmpty()) {
            const QByteArray cacheUtf8 = cacheDir.toUtf8();
            (void)FfiCallResult::takeRaw(miaopic_thumb_invalidate_color_pipeline(cacheUtf8.constData()));
        }
        if (MediaRegistry* reg = m_mediaLab->registry()) {
            reg->clearPreviewCache();
        }
    }
    if (m_library != nullptr) {
        m_library->reloadAllThumbnails();
    }
}

void ColorController::loadState() {
    const QJsonObject obj = JsonStore::readObject(m_stateFilePath);
    if (obj.isEmpty()) return;
    m_gridLutUserEnabled = obj.value(QStringLiteral("gridLutUserEnabled")).toBool(true);
    m_savedCmykId = obj.value(QStringLiteral("cmykProfileId")).toString();
    m_savedCmykPath = obj.value(QStringLiteral("cmykProfilePath")).toString();
    m_savedCmykSource = obj.value(QStringLiteral("cmykProfileSource")).toString();
    m_softProofIntent = (obj.value(QStringLiteral("softProofIntent")).toInt(0) == 1) ? 1 : 0;
    m_savedSoftProofPath = obj.value(QStringLiteral("softProofProfilePath")).toString();
}

void ColorController::saveState() const {
    if (m_stateFilePath.isEmpty()) return;
    QJsonObject obj{
        {QStringLiteral("gridLutUserEnabled"), m_gridLutUserEnabled},
        {QStringLiteral("cmykProfileId"), m_savedCmykId},
        {QStringLiteral("cmykProfilePath"), m_savedCmykPath},
        {QStringLiteral("cmykProfileSource"), m_savedCmykSource},
        {QStringLiteral("softProofIntent"), m_softProofIntent},
        {QStringLiteral("softProofProfilePath"), m_savedSoftProofPath},
    };
    JsonStore::writeAtomicJson(m_stateFilePath, obj);
}

}  // namespace miaopic
