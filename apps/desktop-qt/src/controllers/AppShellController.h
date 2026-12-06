#pragma once

#include <QObject>
#include <QPointer>
#include <QQmlEngine>
#include <QQuickWindow>
#include <QRect>
#include <QScreen>
#include <QSize>
#include <QString>
#include <QStringList>
#include <QVariantList>

#include "platform/DisplayTierProbe.h"
#include "platform/FramelessWindowHelper.h"

namespace miaopic {

/// 主界面外壳状态与持久化控制器（Step 1.1 QML 单例）。
///
/// 负责：
/// - 左侧栏宽度（180~360px）与折叠状态持久化；
/// - 底部悬浮 Dock 钉住状态、Alt 呼出态、右侧检查器开关、视图模式与星标切换；
/// - 全局点击外部自动退出文本编辑态（Omni-Bar 失焦）；
/// - Windows 原生无边框窗口控制与 Snap Layout 热区同步；
/// - Toast 通知与已加载字体族信息暴露。
class AppShellController : public QObject {
    Q_OBJECT
    QML_ELEMENT
    QML_SINGLETON

    Q_PROPERTY(double sidebarWidth READ sidebarWidth WRITE setSidebarWidth NOTIFY sidebarChanged)
    Q_PROPERTY(bool sidebarCollapsed READ sidebarCollapsed WRITE setSidebarCollapsed NOTIFY sidebarChanged)
    Q_PROPERTY(bool dockPinned READ dockPinned WRITE setDockPinned NOTIFY dockPinnedChanged)
    Q_PROPERTY(bool altHeld READ altHeld NOTIFY altHeldChanged)
    Q_PROPERTY(bool inspectorOpen READ inspectorOpen WRITE setInspectorOpen NOTIFY inspectorOpenChanged)
    Q_PROPERTY(bool inspectorPinned READ inspectorPinned WRITE setInspectorPinned NOTIFY inspectorPinnedChanged)
    Q_PROPERTY(bool showCardMeta READ showCardMeta WRITE setShowCardMeta NOTIFY showCardMetaChanged)
    Q_PROPERTY(bool showSubfolderContents READ showSubfolderContents WRITE setShowSubfolderContents NOTIFY showSubfolderContentsChanged)
    Q_PROPERTY(bool hueExplorerOpen READ hueExplorerOpen WRITE setHueExplorerOpen NOTIFY hueExplorerOpenChanged)
    Q_PROPERTY(bool filterBarOpen READ filterBarOpen WRITE setFilterBarOpen NOTIFY filterBarOpenChanged)
    Q_PROPERTY(QString accentPreset READ accentPreset WRITE setAccentPreset NOTIFY accentPresetChanged)
    Q_PROPERTY(bool glassBlurEnabled READ glassBlurEnabled WRITE setGlassBlurEnabled NOTIFY glassBlurEnabledChanged)
    Q_PROPERTY(QString lightboxDefaultBg READ lightboxDefaultBg WRITE setLightboxDefaultBg NOTIFY lightboxDefaultBgChanged)
    Q_PROPERTY(int slideshowIntervalSec READ slideshowIntervalSec WRITE setSlideshowIntervalSec NOTIFY slideshowIntervalSecChanged)
    Q_PROPERTY(QString thumbMode READ thumbMode WRITE setThumbMode NOTIFY thumbConfigChanged)
    Q_PROPERTY(QString thumbGenMode READ thumbGenMode WRITE setThumbGenMode NOTIFY thumbConfigChanged)
    Q_PROPERTY(QString displayTier READ displayTier NOTIFY displayProfileChanged)
    Q_PROPERTY(int displayTierCode READ displayTierCode NOTIFY displayProfileChanged)
    Q_PROPERTY(QString displayProbeSummary READ displayProbeSummary NOTIFY displayProfileChanged)
    Q_PROPERTY(int recommendedThumbBucket READ recommendedThumbBucket NOTIFY thumbConfigChanged)
    Q_PROPERTY(int thumbDiskQuotaMb READ thumbDiskQuotaMb WRITE setThumbDiskQuotaMb NOTIFY thumbConfigChanged)
    Q_PROPERTY(bool syncThumbsToLibrary READ syncThumbsToLibrary WRITE setSyncThumbsToLibrary NOTIFY thumbConfigChanged)
    Q_PROPERTY(QString themeMode READ themeMode WRITE setThemeMode NOTIFY themeChanged)
    Q_PROPERTY(bool isDarkTheme READ isDarkTheme NOTIFY themeChanged)
    Q_PROPERTY(QString activePage READ activePage WRITE setActivePage NOTIFY activePageChanged)
    Q_PROPERTY(QString activeViewMode READ activeViewMode WRITE setActiveViewMode NOTIFY activeViewModeChanged)
    Q_PROPERTY(int galleryColumns READ galleryColumns WRITE setGalleryColumns NOTIFY galleryColumnsChanged)
    Q_PROPERTY(int activeRating READ activeRating NOTIFY activeRatingChanged)
    Q_PROPERTY(bool windowMaximized READ windowMaximized NOTIFY windowStateChanged)
    Q_PROPERTY(double windowDpr READ windowDpr NOTIFY windowDprChanged)
    Q_PROPERTY(int defaultWindowWidth READ defaultWindowWidth CONSTANT)
    Q_PROPERTY(int defaultWindowHeight READ defaultWindowHeight CONSTANT)
    Q_PROPERTY(bool maxButtonHovered READ maxButtonHovered NOTIFY maxButtonHoveredChanged)
    Q_PROPERTY(QString uiFontFamily READ uiFontFamily CONSTANT)
    Q_PROPERTY(QString monoFontFamily READ monoFontFamily CONSTANT)
    Q_PROPERTY(QString textEngineSummary READ textEngineSummary NOTIFY textEngineSummaryChanged)
    Q_PROPERTY(QString toastText READ toastText NOTIFY toastChanged)
    Q_PROPERTY(QString toastTone READ toastTone NOTIFY toastChanged)
    Q_PROPERTY(int toastSeq READ toastSeq NOTIFY toastChanged)
    Q_PROPERTY(QString dockNoticeText READ dockNoticeText NOTIFY dockNoticeChanged)
    Q_PROPERTY(int dockNoticeSeq READ dockNoticeSeq NOTIFY dockNoticeChanged)
    Q_PROPERTY(bool galleryFastScrolling READ galleryFastScrolling WRITE setGalleryFastScrolling NOTIFY galleryFastScrollingChanged)

public:
    static constexpr double kMinSidebarWidth = 168.0;
    static constexpr double kMaxSidebarWidth = 360.0;
    static constexpr double kDefaultSidebarWidth = 216.0;
    static constexpr int kMinGalleryColumns = 2;
    static constexpr int kMaxGalleryColumns = 12;

    // 禁止默认构造，强制 Qt 6 QML_SINGLETON 始终走 `create()` 工厂方法
    explicit AppShellController(QObject* parent);
    ~AppShellController() override;

    static void setSingletonInstance(AppShellController* instance);
    static AppShellController* create(QQmlEngine* qmlEngine, QJSEngine* jsEngine);

    /// 初始化配置目录并恢复持久化 UI 状态。
    void initialize(const QString& customConfigDir = QString());

    /// 绑定顶层窗口并启用 Windows 原生无边框 + DWM 阴影 + Snap Layout。
    void attachWindow(QQuickWindow* window);

    void setFontFamilies(const QString& uiFamily, const QString& monoFamily,
                         bool usingBundledFont = false,
                         const QString& bundledFontFile = QString());

    void setSidebarWidth(double width);
    void setSidebarCollapsed(bool collapsed);
    void setDockPinned(bool pinned);
    void setInspectorOpen(bool open);
    void setInspectorPinned(bool pinned);
    void setShowCardMeta(bool show);
    void setShowSubfolderContents(bool show);
    void setHueExplorerOpen(bool open);
    void setFilterBarOpen(bool open);
    void setAccentPreset(const QString& preset);
    void setGlassBlurEnabled(bool enabled);
    void setGalleryFastScrolling(bool fast);
    void setLightboxDefaultBg(const QString& bg);
    void setSlideshowIntervalSec(int seconds);
    void setThumbMode(const QString& mode);
    void setThumbGenMode(const QString& mode);
    void setThumbDiskQuotaMb(int quotaMb);
    void setSyncThumbsToLibrary(bool enabled);
    void refreshDisplayProfile();
    void setThemeMode(const QString& mode);
    void setActivePage(const QString& page);
    void setActiveViewMode(const QString& mode);
    void setGalleryColumns(int cols);
    void refreshTextEngineSummary();

    /// 立即落盘当前 UI 状态（供侧栏拖拽松手或测试调用）。
    Q_INVOKABLE void saveState() const;
    /// 一键恢复外观与浏览偏好为默认配置并落盘。
    Q_INVOKABLE void resetUiDefaults();

    Q_INVOKABLE void toggleSidebar();
    Q_INVOKABLE void toggleInspector();
    Q_INVOKABLE void toggleInspectorPinned();
    Q_INVOKABLE void toggleShowCardMeta();
    Q_INVOKABLE void toggleShowSubfolderContents();
    Q_INVOKABLE void toggleHueExplorer();
    Q_INVOKABLE void toggleFilterBar();
    Q_INVOKABLE void toggleTheme();
    Q_INVOKABLE void toggleDockPinned();
    /// 星标切换语义：再点同一颗星清零（与 v1 / Lightbox 0 键一致）。
    Q_INVOKABLE void toggleRating(int stars);
    Q_INVOKABLE void showToast(const QString& text, const QString& tone = QStringLiteral("info"));
    Q_INVOKABLE void showDockNotice(const QString& text);
    /// 将键盘焦点交还给主画布根容器，确保退出 Omni-Bar 后全局单键快捷键立即可用。
    Q_INVOKABLE void requestCanvasFocus();

    // Windows 无边框窗口操作与热区同步
    Q_INVOKABLE void minimizeWindow();
    Q_INVOKABLE void toggleMaximizeWindow();
    Q_INVOKABLE void closeWindow();
    Q_INVOKABLE void setTitleBarHeight(double logicalHeight);
    Q_INVOKABLE void setMaximizeButtonRect(double x, double y, double w, double h);
    Q_INVOKABLE void setTitleBarInteractiveRects(const QVariantList& rects);

    [[nodiscard]] double sidebarWidth() const noexcept { return m_sidebarWidth; }
    [[nodiscard]] bool sidebarCollapsed() const noexcept { return m_sidebarCollapsed; }
    [[nodiscard]] bool dockPinned() const noexcept { return m_dockPinned; }
    [[nodiscard]] bool altHeld() const noexcept { return m_altHeld; }
    [[nodiscard]] bool inspectorOpen() const noexcept { return m_inspectorOpen; }
    [[nodiscard]] bool inspectorPinned() const noexcept { return m_inspectorPinned; }
    [[nodiscard]] bool showCardMeta() const noexcept { return m_showCardMeta; }
    [[nodiscard]] bool showSubfolderContents() const noexcept { return m_showSubfolderContents; }
    [[nodiscard]] bool hueExplorerOpen() const noexcept { return m_hueExplorerOpen; }
    [[nodiscard]] bool filterBarOpen() const noexcept { return m_filterBarOpen; }
    [[nodiscard]] QString accentPreset() const { return m_accentPreset; }
    [[nodiscard]] bool glassBlurEnabled() const noexcept { return m_glassBlurEnabled; }
    [[nodiscard]] QString lightboxDefaultBg() const { return m_lightboxDefaultBg; }
    [[nodiscard]] int slideshowIntervalSec() const noexcept { return m_slideshowIntervalSec; }
    [[nodiscard]] QString thumbMode() const { return m_thumbMode; }
    [[nodiscard]] QString thumbGenMode() const { return m_thumbGenMode; }
    [[nodiscard]] QString displayTier() const { return m_displayProfile.tierName; }
    [[nodiscard]] int displayTierCode() const noexcept {
        return static_cast<int>(m_displayProfile.tierCode);
    }
    [[nodiscard]] QString displayProbeSummary() const { return m_displayProfile.summary; }
    [[nodiscard]] int recommendedThumbBucket() const noexcept {
        return recommendedBucketForMode(m_displayProfile, m_thumbMode);
    }
    [[nodiscard]] int thumbDiskQuotaMb() const noexcept { return m_thumbDiskQuotaMb; }
    [[nodiscard]] bool syncThumbsToLibrary() const noexcept { return m_syncThumbsToLibrary; }
    [[nodiscard]] QString themeMode() const { return m_themeMode; }
    [[nodiscard]] bool isDarkTheme() const noexcept;
    [[nodiscard]] QString activePage() const { return m_activePage; }
    [[nodiscard]] QString activeViewMode() const { return m_activeViewMode; }
    [[nodiscard]] int galleryColumns() const noexcept { return m_galleryColumns; }
    [[nodiscard]] int activeRating() const noexcept { return m_activeRating; }
    [[nodiscard]] bool windowMaximized() const noexcept;
    [[nodiscard]] double windowDpr() const noexcept;
    [[nodiscard]] int defaultWindowWidth() const noexcept;
    [[nodiscard]] int defaultWindowHeight() const noexcept;
    [[nodiscard]] static QSize computeDefaultWindowSize(const QSize& screenLogicalSize, qreal dpr,
                                                        const QRect& availableGeometry,
                                                        const QSize& minSize = QSize(900, 540)) noexcept;
    [[nodiscard]] bool maxButtonHovered() const noexcept { return m_frameless.isMaximizeHovered(); }
    [[nodiscard]] QString uiFontFamily() const { return m_uiFontFamily; }
    [[nodiscard]] QString monoFontFamily() const { return m_monoFontFamily; }
    [[nodiscard]] QString textEngineSummary() const { return m_textEngineSummary; }
    [[nodiscard]] QString toastText() const { return m_toastText; }
    [[nodiscard]] QString toastTone() const { return m_toastTone; }
    [[nodiscard]] int toastSeq() const noexcept { return m_toastSeq; }
    [[nodiscard]] QString dockNoticeText() const { return m_dockNoticeText; }
    [[nodiscard]] int dockNoticeSeq() const noexcept { return m_dockNoticeSeq; }
    [[nodiscard]] bool galleryFastScrolling() const noexcept { return m_galleryFastScrolling; }

signals:
    void sidebarChanged();
    void dockPinnedChanged();
    void altHeldChanged();
    void inspectorOpenChanged();
    void inspectorPinnedChanged();
    void showCardMetaChanged();
    void showSubfolderContentsChanged();
    void hueExplorerOpenChanged();
    void filterBarOpenChanged();
    void accentPresetChanged();
    void glassBlurEnabledChanged();
    void galleryFastScrollingChanged();
    void lightboxDefaultBgChanged();
    void slideshowIntervalSecChanged();
    void thumbConfigChanged();
    void displayProfileChanged();
    void navigationBackRequested();
    void navigationForwardRequested();
    void themeChanged();
    void activePageChanged();
    void activeViewModeChanged();
    void galleryColumnsChanged();
    void activeRatingChanged();
    void windowStateChanged();
    void windowDprChanged();
    void maxButtonHoveredChanged();
    void textEngineSummaryChanged();
    void toastChanged();
    void dockNoticeChanged();
    void canvasFocusRequested();

protected:
    bool eventFilter(QObject* watched, QEvent* event) override;

private:
    QString resolveConfigFile(const QString& customConfigDir) const;
    void loadState();
    void syncPlatformTheme();
    void setAltHeld(bool held);
    void blurActiveTextInput();
    void blurTextInputIfOutside(const QPointF& scenePos);

    FramelessWindowHelper m_frameless;
    QPointer<QQuickWindow> m_window;
    QPointer<QScreen> m_connectedScreen;
    QString m_configFilePath;
    bool m_suppressSave = false;

    double m_sidebarWidth = kDefaultSidebarWidth;
    bool m_sidebarCollapsed = false;
    bool m_dockPinned = true;
    bool m_altHeld = false;
    bool m_inspectorOpen = false;
    bool m_inspectorPinned = false;
    bool m_showCardMeta = true;
    bool m_showSubfolderContents = true;
    bool m_hueExplorerOpen = false;
    bool m_filterBarOpen = false;
    QString m_accentPreset = QStringLiteral("orange");
    bool m_glassBlurEnabled = true;
    bool m_galleryFastScrolling = false;
    QString m_lightboxDefaultBg = QStringLiteral("auto");
    int m_slideshowIntervalSec = 3;
    QString m_thumbMode = QStringLiteral("quality");
    QString m_thumbGenMode = QStringLiteral("background");
    DisplayTierProfile m_displayProfile;
    int m_thumbDiskQuotaMb = 4096;
    bool m_syncThumbsToLibrary = false;
    QString m_themeMode = QStringLiteral("light");
    QString m_activePage = QStringLiteral("gallery");
    QString m_activeViewMode = QStringLiteral("masonry");
    int m_galleryColumns = 5;
    int m_activeRating = 0;

    QString m_uiFontFamily = QStringLiteral("Noto Sans SC");
    QString m_monoFontFamily = QStringLiteral("Noto Sans SC");
    bool m_usingBundledFont = false;
    QString m_bundledFontFile;
    QString m_textEngineSummary = QStringLiteral("Noto Sans SC (SIL OFL 1.1 · FreeType)");
    QString m_toastText;
    QString m_toastTone = QStringLiteral("info");
    int m_toastSeq = 0;
    QString m_dockNoticeText;
    int m_dockNoticeSeq = 0;

    static AppShellController* s_instance;
};

}  // namespace miaopic
