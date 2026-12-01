#include "controllers/AppShellController.h"
#include "rendering/TextEngineService.h"

#include <QCoreApplication>
#include <QDir>
#include <QEvent>
#include <QFile>
#include <QFileInfo>
#include <QFont>
#include <QGuiApplication>
#include <QJSEngine>
#include <QJsonDocument>
#include <QJsonObject>
#include <QKeyEvent>
#include <QMouseEvent>
#include <QQuickItem>
#include <QRectF>
#include <QScreen>
#include <QStyleHints>
#include <QVariantMap>

#include <algorithm>
#include <cmath>
#include <type_traits>

namespace miaopic {

static_assert(!std::is_default_constructible_v<AppShellController>,
              "QML_SINGLETON 必须不可默认构造，确保 Qt 6 调用 create() 工厂方法");

namespace {

bool isTextInputItem(const QQuickItem* item) {
    return item != nullptr &&
           (item->inherits("QQuickTextInput") || item->inherits("QQuickTextEdit"));
}

const QQuickItem* findFocusContainer(const QQuickItem* item) {
    const QQuickItem* cursor = item;
    while (cursor != nullptr) {
        if (cursor->property("omniBarFocusContainer").toBool()) {
            return cursor;
        }
        cursor = cursor->parentItem();
    }
    return item;
}

}  // namespace

AppShellController* AppShellController::s_instance = nullptr;

AppShellController::AppShellController(QObject* parent) : QObject(parent), m_frameless(this) {
    connect(&m_frameless, &FramelessWindowHelper::maximizeHoveredChanged, this,
            &AppShellController::maxButtonHoveredChanged);
    connect(&m_frameless, &FramelessWindowHelper::nativeMaximizedChanged, this,
            &AppShellController::windowStateChanged);
    connect(&m_frameless, &FramelessWindowHelper::nonClientMousePressed, this,
            &AppShellController::blurActiveTextInput);
    if (auto* hints = QGuiApplication::styleHints()) {
        connect(hints, &QStyleHints::colorSchemeChanged, this, [this]() {
            if (m_themeMode == QStringLiteral("system")) {
                syncPlatformTheme();
                emit themeChanged();
            }
        });
    }
}

AppShellController::~AppShellController() {
    if (m_window) {
        m_window->removeEventFilter(this);
    }
    m_frameless.detach();
}

void AppShellController::setSingletonInstance(AppShellController* instance) {
    s_instance = instance;
}

AppShellController* AppShellController::create(QQmlEngine* qmlEngine, QJSEngine* jsEngine) {
    Q_UNUSED(qmlEngine);
    Q_UNUSED(jsEngine);
    Q_ASSERT(s_instance != nullptr);
    QJSEngine::setObjectOwnership(s_instance, QJSEngine::CppOwnership);
    return s_instance;
}

void AppShellController::initialize(const QString& customConfigDir) {
    m_configFilePath = resolveConfigFile(customConfigDir);
    loadState();
    syncPlatformTheme();
}

void AppShellController::attachWindow(QQuickWindow* window) {
    if (m_window == window) {
        return;
    }
    if (m_window) {
        m_window->removeEventFilter(this);
        disconnect(m_window, nullptr, this, nullptr);
    }
    m_window = window;
    setAltHeld(false);
    if (m_window) {
        m_window->installEventFilter(this);
        connect(m_window, &QWindow::windowStateChanged, this,
                &AppShellController::windowStateChanged);
        connect(m_window, &QWindow::screenChanged, this, [this](QScreen* scr) {
            emit windowDprChanged();
            if (scr) {
                connect(scr, &QScreen::logicalDotsPerInchChanged, this,
                        &AppShellController::windowDprChanged, Qt::UniqueConnection);
                connect(scr, &QScreen::physicalDotsPerInchChanged, this,
                        &AppShellController::windowDprChanged, Qt::UniqueConnection);
            }
        });
        if (auto* scr = m_window->screen()) {
            connect(scr, &QScreen::logicalDotsPerInchChanged, this,
                    &AppShellController::windowDprChanged, Qt::UniqueConnection);
            connect(scr, &QScreen::physicalDotsPerInchChanged, this,
                    &AppShellController::windowDprChanged, Qt::UniqueConnection);
        }
        m_frameless.setDarkMode(isDarkTheme());
        m_frameless.attach(m_window);
    } else {
        m_frameless.detach();
    }
    emit windowStateChanged();
    emit windowDprChanged();
}

void AppShellController::setFontFamilies(const QString& uiFamily, const QString& monoFamily) {
    if (!uiFamily.isEmpty()) m_uiFontFamily = uiFamily;
    if (!monoFamily.isEmpty()) m_monoFontFamily = monoFamily;
}

void AppShellController::setSidebarWidth(double width) {
    const double clamped = std::round(std::clamp(width, kMinSidebarWidth, kMaxSidebarWidth));
    if (clamped == m_sidebarWidth) return;
    m_sidebarWidth = clamped;
    emit sidebarChanged();
}

void AppShellController::setSidebarCollapsed(bool collapsed) {
    if (m_sidebarCollapsed == collapsed) return;
    m_sidebarCollapsed = collapsed;
    emit sidebarChanged();
    saveState();
}

void AppShellController::setDockPinned(bool pinned) {
    if (m_dockPinned == pinned) return;
    m_dockPinned = pinned;
    emit dockPinnedChanged();
    saveState();
}

void AppShellController::setInspectorOpen(bool open) {
    if (m_inspectorOpen == open) return;
    m_inspectorOpen = open;
    emit inspectorOpenChanged();
}

void AppShellController::setInspectorPinned(bool pinned) {
    if (m_inspectorPinned == pinned) return;
    m_inspectorPinned = pinned;
    emit inspectorPinnedChanged();
    saveState();
}

void AppShellController::setShowCardMeta(bool show) {
    if (m_showCardMeta == show) return;
    m_showCardMeta = show;
    emit showCardMetaChanged();
    saveState();
}

void AppShellController::setHueExplorerOpen(bool open) {
    if (m_hueExplorerOpen == open) return;
    m_hueExplorerOpen = open;
    emit hueExplorerOpenChanged();
}

void AppShellController::setFilterBarOpen(bool open) {
    if (m_filterBarOpen == open) return;
    m_filterBarOpen = open;
    emit filterBarOpenChanged();
}

void AppShellController::setAccentPreset(const QString& preset) {
    QString norm = QStringLiteral("orange");
    if (preset == QStringLiteral("cobalt") || preset == QStringLiteral("emerald") ||
        preset == QStringLiteral("mono")) {
        norm = preset;
    }
    if (m_accentPreset == norm) return;
    m_accentPreset = norm;
    emit accentPresetChanged();
    saveState();
}

void AppShellController::setThemeMode(const QString& mode) {
    QString normalized = QStringLiteral("light");
    if (mode == QStringLiteral("dark") || mode == QStringLiteral("system")) {
        normalized = mode;
    }
    if (m_themeMode == normalized) return;
    m_themeMode = normalized;
    syncPlatformTheme();
    emit themeChanged();
    saveState();
}

bool AppShellController::isDarkTheme() const noexcept {
    if (m_themeMode == QStringLiteral("system")) {
        if (const auto* hints = QGuiApplication::styleHints()) {
            return hints->colorScheme() == Qt::ColorScheme::Dark;
        }
        return false;
    }
    return m_themeMode == QStringLiteral("dark");
}

void AppShellController::syncPlatformTheme() {
    const bool dark = isDarkTheme();
    m_frameless.setDarkMode(dark);
    if (auto* svc = TextEngineService::instance()) {
        svc->setGlobalDarkTheme(dark);
    }
    if (QGuiApplication::instance() != nullptr) {
        QFont appFont = QGuiApplication::font();
        const float targetWght = dark ? 365.0f : 385.0f;
        const QFont::Tag wghtTag("wght");
        if (!qFuzzyCompare(appFont.variableAxisValue(wghtTag), targetWght)) {
            appFont.setVariableAxis(wghtTag, targetWght);
            QGuiApplication::setFont(appFont);
        }
    }
}

void AppShellController::setActivePage(const QString& page) {
    if (page.isEmpty() || m_activePage == page) return;
    m_activePage = page;
    emit activePageChanged();
}

void AppShellController::setActiveViewMode(const QString& mode) {
    QString normalized = QStringLiteral("masonry");
    if (mode == QStringLiteral("grid") || mode == QStringLiteral("adaptive")) {
        normalized = mode;
    }
    if (m_activeViewMode == normalized) return;
    m_activeViewMode = normalized;
    emit activeViewModeChanged();
    saveState();
}

void AppShellController::setGalleryColumns(int cols) {
    const int clamped = std::clamp(cols, kMinGalleryColumns, kMaxGalleryColumns);
    if (m_galleryColumns == clamped) return;
    m_galleryColumns = clamped;
    emit galleryColumnsChanged();
    saveState();
}

void AppShellController::refreshTextEngineSummary() {
    if (auto* svc = TextEngineService::instance(); svc != nullptr && svc->isReady()) {
        const QString vfTag = svc->usingBundledCjk()
                                  ? QStringLiteral("内置VF")
                                  : QStringLiteral("系统回退");
        m_textEngineSummary = QStringLiteral("%1 (%2 · R8 %3px)")
                                  .arg(svc->cjkFamily(), vfTag)
                                  .arg(svc->atlasSize());
        emit textEngineSummaryChanged();
    }
}

void AppShellController::toggleSidebar() { setSidebarCollapsed(!m_sidebarCollapsed); }
void AppShellController::toggleInspector() { setInspectorOpen(!m_inspectorOpen); }
void AppShellController::toggleInspectorPinned() { setInspectorPinned(!m_inspectorPinned); }
void AppShellController::toggleShowCardMeta() { setShowCardMeta(!m_showCardMeta); }
void AppShellController::toggleHueExplorer() { setHueExplorerOpen(!m_hueExplorerOpen); }
void AppShellController::toggleFilterBar() { setFilterBarOpen(!m_filterBarOpen); }
void AppShellController::toggleTheme() {
    setThemeMode(isDarkTheme() ? QStringLiteral("light") : QStringLiteral("dark"));
}
void AppShellController::toggleDockPinned() { setDockPinned(!m_dockPinned); }

void AppShellController::toggleRating(int stars) {
    const int clamped = std::clamp(stars, 0, 5);
    const int next = (m_activeRating == clamped) ? 0 : clamped;
    if (m_activeRating != next) {
        m_activeRating = next;
        emit activeRatingChanged();
    }
}

void AppShellController::showToast(const QString& text, const QString& tone) {
    m_toastText = text;
    m_toastTone = tone;
    ++m_toastSeq;
    emit toastChanged();
}

void AppShellController::requestCanvasFocus() {
    emit canvasFocusRequested();
}

void AppShellController::minimizeWindow() {
    if (m_window) {
        m_window->showMinimized();
    }
}

double AppShellController::windowDpr() const noexcept {
    if (m_window) {
        const qreal dpr = m_window->effectiveDevicePixelRatio();
        if (dpr > 0.25) {
            return static_cast<double>(dpr);
        }
    }
    if (const auto* scr = QGuiApplication::primaryScreen()) {
        const qreal dpr = scr->devicePixelRatio();
        if (dpr > 0.25) {
            return static_cast<double>(dpr);
        }
    }
    return 1.5;
}

QSize AppShellController::computeDefaultWindowSize(const QSize& screenLogicalSize, qreal dpr,
                                                   const QRect& availableGeometry,
                                                   const QSize& minSize) noexcept {
    const qreal safeDpr = dpr > 0.25 ? dpr : 1.0;
    const double physW = std::max(1.0, static_cast<double>(screenLogicalSize.width()) * safeDpr);
    const double physH = std::max(1.0, static_cast<double>(screenLogicalSize.height()) * safeDpr);

    // 4K (3840×2160) 物理分辨率下默认启动尺寸为 2200×1600 物理像素；
    // 其他分辨率按 min(physW / 3840, physH / 2160) 等比例缩放并换算为当前 DPI 下的逻辑像素。
    const double scale = std::min(physW / 3840.0, physH / 2160.0);
    int w = static_cast<int>(std::lround((2200.0 * scale) / safeDpr));
    int h = static_cast<int>(std::lround((1600.0 * scale) / safeDpr));

    const int maxW = (availableGeometry.isValid() && availableGeometry.width() > 0)
                         ? std::max(minSize.width(), availableGeometry.width() - 24)
                         : std::max(minSize.width(), w);
    const int maxH = (availableGeometry.isValid() && availableGeometry.height() > 0)
                         ? std::max(minSize.height(), availableGeometry.height() - 24)
                         : std::max(minSize.height(), h);

    w = std::clamp(w, minSize.width(), maxW);
    h = std::clamp(h, minSize.height(), maxH);
    return QSize(w, h);
}

int AppShellController::defaultWindowWidth() const noexcept {
    if (const auto* scr = QGuiApplication::primaryScreen()) {
        return computeDefaultWindowSize(scr->size(), scr->devicePixelRatio(),
                                        scr->availableGeometry())
            .width();
    }
    return 1467;
}

int AppShellController::defaultWindowHeight() const noexcept {
    if (const auto* scr = QGuiApplication::primaryScreen()) {
        return computeDefaultWindowSize(scr->size(), scr->devicePixelRatio(),
                                        scr->availableGeometry())
            .height();
    }
    return 1067;
}

void AppShellController::toggleMaximizeWindow() {
    if (!m_window) {
        return;
    }
    if (m_frameless.toggleMaximizeNative()) {
        return;
    }
    if (windowMaximized()) {
        m_window->showNormal();
    } else {
        m_window->showMaximized();
    }
}

void AppShellController::closeWindow() {
    if (m_window) {
        m_window->close();
    }
}

void AppShellController::setTitleBarHeight(double logicalHeight) {
    m_frameless.setTitleBarHeight(logicalHeight);
}

void AppShellController::setMaximizeButtonRect(double x, double y, double w, double h) {
    m_frameless.setMaximizeButtonRect(QRectF(x, y, w, h));
}

void AppShellController::setTitleBarInteractiveRects(const QVariantList& rects) {
    QVector<QRectF> parsed;
    parsed.reserve(rects.size());
    for (const QVariant& v : rects) {
        const QVariantMap m = v.toMap();
        const double x = m.value(QStringLiteral("x")).toDouble();
        const double y = m.value(QStringLiteral("y")).toDouble();
        const double w = m.value(QStringLiteral("w")).toDouble();
        const double h = m.value(QStringLiteral("h")).toDouble();
        if (w > 0.0 && h > 0.0) {
            parsed.append(QRectF(x, y, w, h));
        }
    }
    m_frameless.setInteractiveRects(parsed);
}

bool AppShellController::windowMaximized() const noexcept {
    if (m_frameless.isAttached()) {
        return m_frameless.isNativeMaximized();
    }
    return m_window != nullptr &&
           (m_window->windowStates().testFlag(Qt::WindowMaximized) ||
            m_window->visibility() == QWindow::Maximized);
}

bool AppShellController::eventFilter(QObject* watched, QEvent* event) {
    if (watched == m_window && event != nullptr) {
        switch (event->type()) {
            case QEvent::MouseButtonPress: {
                const auto* mouseEvent = static_cast<QMouseEvent*>(event);
                if (mouseEvent->button() == Qt::BackButton) {
                    emit navigationBackRequested();
                    return true;
                }
                if (mouseEvent->button() == Qt::ForwardButton) {
                    emit navigationForwardRequested();
                    return true;
                }
                blurTextInputIfOutside(mouseEvent->scenePosition());
                break;
            }
            case QEvent::KeyPress: {
                const auto* keyEvent = static_cast<QKeyEvent*>(event);
                if (keyEvent->key() == Qt::Key_Alt) {
                    setAltHeld(true);
                }
                break;
            }
            case QEvent::KeyRelease: {
                const auto* keyEvent = static_cast<QKeyEvent*>(event);
                if (keyEvent->key() == Qt::Key_Alt) {
                    setAltHeld(false);
                }
                break;
            }
            case QEvent::FocusOut:
            case QEvent::WindowDeactivate: {
                // 防止 Alt+Tab 切窗后 Alt 状态残留导致底部 Dock 无法自动隐身
                setAltHeld(false);
                break;
            }
            default:
                break;
        }
    }
    return QObject::eventFilter(watched, event);
}

void AppShellController::setAltHeld(bool held) {
    if (m_altHeld != held) {
        m_altHeld = held;
        emit altHeldChanged();
    }
}

void AppShellController::blurActiveTextInput() {
    if (!m_window) {
        return;
    }
    QQuickItem* focused = m_window->activeFocusItem();
    if (isTextInputItem(focused)) {
        focused->setFocus(false);
        emit canvasFocusRequested();
    }
}

void AppShellController::blurTextInputIfOutside(const QPointF& scenePos) {
    if (!m_window) {
        return;
    }
    QQuickItem* focused = m_window->activeFocusItem();
    if (!isTextInputItem(focused)) {
        return;
    }
    const QQuickItem* container = findFocusContainer(focused);
    if (container == nullptr) {
        return;
    }
    const QPointF localPos = container->mapFromScene(scenePos);
    if (!container->contains(localPos)) {
        focused->setFocus(false);
        emit canvasFocusRequested();
    }
}

QString AppShellController::resolveConfigFile(const QString& customConfigDir) const {
    if (!customConfigDir.isEmpty()) return QDir(customConfigDir).filePath(QStringLiteral("ui-state.json"));
    const QString envDir = qEnvironmentVariable("MIAOPIC_CONFIG_DIR");
    if (!envDir.isEmpty()) return QDir(envDir).filePath(QStringLiteral("ui-state.json"));

    QDir probe(QCoreApplication::applicationDirPath());
    for (int depth = 0; depth < 7; ++depth) {
        if (QDir(probe.filePath(QStringLiteral("v3"))).exists()) {
            return probe.filePath(QStringLiteral(".app-config/v3-ui-state.json"));
        }
        if (!probe.cdUp()) break;
    }
    return QDir::temp().filePath(QStringLiteral("miaopic-v3-ui-state.json"));
}

void AppShellController::loadState() {
    if (m_configFilePath.isEmpty()) return;
    QFile f(m_configFilePath);
    if (!f.open(QIODevice::ReadOnly)) return;
    const QJsonDocument doc = QJsonDocument::fromJson(f.readAll());
    if (!doc.isObject()) return;

    const QJsonObject obj = doc.object();
    m_sidebarWidth = std::round(
        std::clamp(obj.value(QStringLiteral("sidebarWidth")).toDouble(kDefaultSidebarWidth),
                   kMinSidebarWidth, kMaxSidebarWidth));
    m_sidebarCollapsed = obj.value(QStringLiteral("sidebarCollapsed")).toBool(false);
    m_dockPinned = obj.value(QStringLiteral("dockPinned")).toBool(true);
    m_inspectorPinned = obj.value(QStringLiteral("inspectorPinned")).toBool(false);
    m_showCardMeta = obj.value(QStringLiteral("showCardMeta")).toBool(true);
    const QString savedTheme = obj.value(QStringLiteral("themeMode")).toString(QStringLiteral("light"));
    m_themeMode = (savedTheme == QStringLiteral("dark") || savedTheme == QStringLiteral("system"))
                      ? savedTheme
                      : QStringLiteral("light");
    m_activeViewMode = obj.value(QStringLiteral("activeViewMode")).toString(QStringLiteral("masonry"));
    if (m_activeViewMode != QStringLiteral("grid") &&
        m_activeViewMode != QStringLiteral("adaptive")) {
        m_activeViewMode = QStringLiteral("masonry");
    }
    m_galleryColumns =
        std::clamp(obj.value(QStringLiteral("galleryColumns")).toInt(5), kMinGalleryColumns,
                   kMaxGalleryColumns);
    const QString savedAccent =
        obj.value(QStringLiteral("accentPreset")).toString(QStringLiteral("orange"));
    m_accentPreset = (savedAccent == QStringLiteral("cobalt") ||
                      savedAccent == QStringLiteral("emerald") ||
                      savedAccent == QStringLiteral("mono"))
                         ? savedAccent
                         : QStringLiteral("orange");
}

void AppShellController::saveState() const {
    if (m_configFilePath.isEmpty()) return;
    QDir().mkpath(QFileInfo(m_configFilePath).absolutePath());
    QJsonObject obj{
        {QStringLiteral("sidebarWidth"), m_sidebarWidth},
        {QStringLiteral("sidebarCollapsed"), m_sidebarCollapsed},
        {QStringLiteral("dockPinned"), m_dockPinned},
        {QStringLiteral("inspectorPinned"), m_inspectorPinned},
        {QStringLiteral("showCardMeta"), m_showCardMeta},
        {QStringLiteral("themeMode"), m_themeMode},
        {QStringLiteral("accentPreset"), m_accentPreset},
        {QStringLiteral("activeViewMode"), m_activeViewMode},
        {QStringLiteral("galleryColumns"), m_galleryColumns},
    };
    QFile f(m_configFilePath);
    if (f.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
        f.write(QJsonDocument(obj).toJson(QJsonDocument::Indented));
    }
}

}  // namespace miaopic
