#pragma once

#include <QMutex>
#include <QObject>
#include <QQmlEngine>
#include <QString>
#include <QThreadPool>
#include <QVariantList>

#include <cstdint>
#include <memory>

#include "controllers/ControllerCommon.h"

namespace miaopic {

class AppShellController;
class HdrDisplayMonitor;
class LibraryController;
class MediaLabController;
struct Lut3DBuffer;

/// 色彩管理中心（QML 单例）：
/// - 追踪当前显示器 ICC Profile、Windows ACM / HDR 系统托管态与软件 3D LUT 防过饱和开关；
/// - 管理 CMYK 3 层 ICC 兜底（内置 CC0-1.0 / 本机 OS 只读发现 / 用户本地导入 `.icc/.icm`）；
/// - 切换 CMYK ICC 后平滑失效缩略图色彩管线并触发画廊无感刷新。
class ColorController : public QObject {
    Q_OBJECT
    QML_ELEMENT
    QML_SINGLETON

    Q_PROPERTY(QString displayIccPath READ displayIccPath NOTIFY displayColorChanged)
    Q_PROPERTY(bool displayOsManaged READ displayOsManaged NOTIFY displayColorChanged)
    Q_PROPERTY(QString displayStatusSummary READ displayStatusSummary NOTIFY displayColorChanged)
    Q_PROPERTY(bool gridLutUserEnabled READ gridLutUserEnabled WRITE setGridLutUserEnabled NOTIFY displayColorChanged)
    Q_PROPERTY(bool gridLutActive READ gridLutActive NOTIFY displayColorChanged)
    Q_PROPERTY(QString gridLutUrl READ gridLutUrl NOTIFY displayColorChanged)

    Q_PROPERTY(QVariantList cmykProfiles READ cmykProfiles NOTIFY cmykProfilesChanged)
    Q_PROPERTY(QString activeCmykName READ activeCmykName NOTIFY cmykProfilesChanged)
    Q_PROPERTY(QString activeCmykSource READ activeCmykSource NOTIFY cmykProfilesChanged)

    Q_PROPERTY(bool softProofEnabled READ softProofEnabled WRITE setSoftProofEnabled NOTIFY softProofChanged)
    Q_PROPERTY(int softProofIntent READ softProofIntent WRITE setSoftProofIntent NOTIFY softProofChanged)
    Q_PROPERTY(QString softProofProfileName READ softProofProfileName NOTIFY softProofChanged)
    Q_PROPERTY(bool softProofAvailable READ softProofAvailable NOTIFY softProofChanged)

public:
    explicit ColorController(QObject* parent);
    ~ColorController() override = default;

    MIAOPIC_QML_SINGLETON(ColorController);

    void initialize(HdrDisplayMonitor* hdrMonitor, MediaLabController* mediaLab,
                    LibraryController* library, AppShellController* shell,
                    const QString& customConfigDir = QString());

    /// 供 `ColorLutImageProvider` 跨线程安全读取当前应烘培的屏幕 ICC 路径（关闭/旁路时返回空串）。
    [[nodiscard]] QString activeLutIccPath() const;

    /// 供 `HdrImageItem` 按当前屏幕 ICC + 印刷软打样配置零拷贝烘培 `33×33×33` RGBA16F 3D LUT。
    [[nodiscard]] std::shared_ptr<const Lut3DBuffer> buildCanvasLut3D(
        bool outputLinearScrgb, bool* outActive, QString* outError = nullptr) const;

    Q_INVOKABLE void refreshDisplayProfile();
    Q_INVOKABLE void refreshCmykProfiles();
    Q_INVOKABLE void selectCmykProfile(const QString& id, const QString& path, const QString& source);
    Q_INVOKABLE void importCmykIcc(const QString& fileUrl);
    Q_INVOKABLE void toggleSoftProof();
    Q_INVOKABLE void cycleSoftProofIntent();

    [[nodiscard]] QString displayIccPath() const { return m_displayIccPath; }
    [[nodiscard]] bool displayOsManaged() const noexcept { return m_displayOsManaged; }
    [[nodiscard]] QString displayStatusSummary() const;
    [[nodiscard]] bool gridLutUserEnabled() const noexcept { return m_gridLutUserEnabled; }
    void setGridLutUserEnabled(bool enabled);
    [[nodiscard]] bool gridLutActive() const noexcept;
    [[nodiscard]] QString gridLutUrl() const {
        return QStringLiteral("image://miaopic-lut/grid?v=%1").arg(m_gridLutRevision);
    }

    [[nodiscard]] QVariantList cmykProfiles() const { return m_cmykProfiles; }
    [[nodiscard]] QString activeCmykName() const { return m_activeCmykName; }
    [[nodiscard]] QString activeCmykSource() const { return m_activeCmykSource; }

    [[nodiscard]] bool softProofEnabled() const noexcept { return m_softProofEnabled; }
    void setSoftProofEnabled(bool enabled);
    [[nodiscard]] int softProofIntent() const noexcept { return m_softProofIntent; }
    void setSoftProofIntent(int intent);
    [[nodiscard]] QString softProofProfileName() const { return m_softProofProfileName; }
    [[nodiscard]] bool softProofAvailable() const noexcept { return !m_softProofProfilePath.isEmpty(); }

signals:
    void displayColorChanged();
    void cmykProfilesChanged();
    void softProofChanged();
    void canvasLutChanged();

private:
    struct CanvasLutSpec {
        bool active = false;
        QString screenPath;
        QString proofPath;
        int intent = 0;
        bool outputLinearScrgb = false;

        bool operator==(const CanvasLutSpec&) const = default;
    };

    [[nodiscard]] QThreadPool* workerPool() const noexcept;
    [[nodiscard]] CanvasLutSpec currentCanvasLutSpec(bool outputLinearScrgb) const;
    [[nodiscard]] static std::shared_ptr<const Lut3DBuffer> bakeCanvasLut3DSync(
        const CanvasLutSpec& spec, QString* outError = nullptr);
    void syncFromDisplayMonitor();
    void syncFromDisplayMonitorInternal(bool forceReprobe);
    void applyDisplayProbeResult(const QString& probedPath, bool valid, const QString& name,
                                 bool isSrgb, bool isWide, bool forceRebuildLut);
    void applyCmykPayload(const QJsonObject& obj);
    void refreshDefaultSoftProofTarget();
    void bumpCanvasLut();
    void invalidateThumbsAfterCmykChange();
    void loadState();
    void saveState() const;

    HdrDisplayMonitor* m_hdrMonitor = nullptr;
    MediaLabController* m_mediaLab = nullptr;
    LibraryController* m_library = nullptr;
    AppShellController* m_shell = nullptr;

    QString m_stateFilePath;
    QString m_userIccDir;

    mutable QMutex m_lutPathMutex;
    QString m_activeLutIccPath;

    mutable QMutex m_canvasLutMutex;
    CanvasLutSpec m_cachedSdrLutSpec;
    std::shared_ptr<const Lut3DBuffer> m_cachedSdrLut;
    QString m_cachedSdrLutError;
    CanvasLutSpec m_cachedHdrLutSpec;
    std::shared_ptr<const Lut3DBuffer> m_cachedHdrLut;
    QString m_cachedHdrLutError;

    uint64_t m_cmykSeq = 0;
    uint64_t m_displayProbeSeq = 0;
    uint64_t m_canvasLutSeq = 0;
    uint64_t m_thumbInvalidateSeq = 0;
    bool m_displayIccProbed = false;
    bool m_syncHandledInRefresh = false;

    QString m_displayIccPath;
    QString m_displayIccName;
    bool m_displayIccValid = false;
    bool m_displayIccIsSrgb = true;
    bool m_displayIsWideGamut = false;
    bool m_displayOsManaged = false;
    bool m_displayHdrActive = false;
    bool m_gridLutUserEnabled = true;
    int m_gridLutRevision = 1;

    QVariantList m_cmykProfiles;
    QString m_activeCmykName;
    QString m_activeCmykSource = QStringLiteral("builtin");
    QString m_activeCmykPath;
    QString m_savedCmykId;
    QString m_savedCmykPath;
    QString m_savedCmykSource;

    bool m_softProofEnabled = false;
    int m_softProofIntent = 0;  // 0 = Perceptual, 1 = RelativeColorimetric
    QString m_softProofProfilePath;
    QString m_softProofProfileName;
    QString m_savedSoftProofPath;
};

}  // namespace miaopic
