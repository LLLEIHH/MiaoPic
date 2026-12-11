#include "controllers/AppShellController.h"

#include <QCoreApplication>
#include <QEvent>
#include <QFont>
#include <QGuiApplication>
#include <QJsonObject>
#include <QKeyCombination>
#include <QKeyEvent>
#include <QKeySequence>
#include <QMouseEvent>
#include <QQuickItem>
#include <QRectF>
#include <QScreen>
#include <QStyleHints>
#include <QVariantMap>

#include <algorithm>
#include <cmath>

namespace miaopic {

namespace {

bool isTextInputItem(const QQuickItem* item) {
    return item != nullptr &&
           (item->inherits("QQuickTextInput") || item->inherits("QQuickTextEdit"));
}

const QQuickItem* findFocusContainer(const QQuickItem* item) {
    for (const QQuickItem* cur = item; cur != nullptr; cur = cur->parentItem()) {
        if (cur->property("omniBarFocusContainer").toBool()) return cur;
    }
    return item;
}

QSize defaultPrimaryWindowSize() noexcept {
    if (const auto* scr = QGuiApplication::primaryScreen()) {
        return AppShellController::computeDefaultWindowSize(scr->size(), scr->devicePixelRatio(),
                                                            scr->availableGeometry());
    }
    return QSize(1467, 1067);
}

}  // namespace

AppShellController::AppShellController(QObject* parent)
    : QObject(parent), m_frameless(this), m_saveDebounceTimer(this) {
    m_saveDebounceTimer.setSingleShot(true);
    m_saveDebounceTimer.setInterval(450);
    connect(&m_saveDebounceTimer, &QTimer::timeout, this, [this]() {
        if (m_saveDirty) {
            saveState();
        }
    });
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
    if (auto* guiApp = qobject_cast<QGuiApplication*>(QCoreApplication::instance())) {
        auto watchScreen = [this](QScreen* scr) {
            if (scr == nullptr) return;
            connect(scr, &QScreen::logicalDotsPerInchChanged, this,
                    &AppShellController::refreshDisplayProfile, Qt::UniqueConnection);
            connect(scr, &QScreen::physicalDotsPerInchChanged, this,
                    &AppShellController::refreshDisplayProfile, Qt::UniqueConnection);
            connect(scr, &QScreen::geometryChanged, this,
                    &AppShellController::refreshDisplayProfile, Qt::UniqueConnection);
        };
        for (QScreen* scr : QGuiApplication::screens()) {
            watchScreen(scr);
        }
        connect(guiApp, &QGuiApplication::screenAdded, this, [this, watchScreen](QScreen* scr) {
            watchScreen(scr);
            refreshDisplayProfile();
        });
        connect(guiApp, &QGuiApplication::screenRemoved, this,
                &AppShellController::refreshDisplayProfile);
    }
    refreshDisplayProfile();
}

AppShellController::~AppShellController() {
    m_saveDebounceTimer.stop();
    if (m_saveDirty) {
        saveState();
    }
    if (m_window) {
        m_window->removeEventFilter(this);
    }
    m_frameless.detach();
}

void AppShellController::initialize(const QString& customConfigDir) {
    m_configFilePath = AppPaths::resolveConfigFile(
        customConfigDir, QStringLiteral("ui-state.json"), QStringLiteral("v3-ui-state.json"));
    loadState();
    syncPlatformTheme();
}

void AppShellController::attachWindow(QQuickWindow* window) {
    if (m_window == window) {
        return;
    }
    auto unbindScreenDpr = [this]() {
        if (m_connectedScreen) {
            // 仅解绑 windowDprChanged，保留构造函数绑定的 refreshDisplayProfile，避免切屏后显示档位探测失灵
            disconnect(m_connectedScreen, &QScreen::logicalDotsPerInchChanged, this,
                       &AppShellController::windowDprChanged);
            disconnect(m_connectedScreen, &QScreen::physicalDotsPerInchChanged, this,
                       &AppShellController::windowDprChanged);
            m_connectedScreen.clear();
        }
    };
    unbindScreenDpr();
    if (m_window) {
        m_window->removeEventFilter(this);
        disconnect(m_window, nullptr, this, nullptr);
    }
    m_window = window;
    setAltHeld(false);
    auto bindScreen = [this, unbindScreenDpr](QScreen* scr) {
        if (m_connectedScreen == scr) {
            return;
        }
        unbindScreenDpr();
        m_connectedScreen = scr;
        if (m_connectedScreen) {
            connect(m_connectedScreen, &QScreen::logicalDotsPerInchChanged, this,
                    &AppShellController::windowDprChanged, Qt::UniqueConnection);
            connect(m_connectedScreen, &QScreen::physicalDotsPerInchChanged, this,
                    &AppShellController::windowDprChanged, Qt::UniqueConnection);
        }
    };
    if (m_window) {
        m_window->installEventFilter(this);
        connect(m_window, &QWindow::windowStateChanged, this,
                &AppShellController::windowStateChanged);
        connect(m_window, &QWindow::screenChanged, this, [this, bindScreen](QScreen* scr) {
            bindScreen(scr);
            emit windowDprChanged();
        });
        bindScreen(m_window->screen());
        m_frameless.setDarkMode(isDarkTheme());
        m_frameless.attach(m_window);
    } else {
        m_frameless.detach();
    }
    emit windowStateChanged();
    emit windowDprChanged();
}

void AppShellController::setFontFamilies(const QString& uiFamily, const QString& monoFamily,
                                         bool usingBundledFont, const QString& bundledFontFile) {
    Q_UNUSED(bundledFontFile);
    if (!uiFamily.isEmpty()) m_uiFontFamily = uiFamily;
    if (!monoFamily.isEmpty()) m_monoFontFamily = monoFamily;
    m_usingBundledFont = usingBundledFont;
}

void AppShellController::setSidebarWidth(double width) {
    PropUtil::setAndEmit(m_sidebarWidth,
                         std::round(std::clamp(width, kMinSidebarWidth, kMaxSidebarWidth)), this,
                         &AppShellController::sidebarChanged);
}
void AppShellController::setAccentPreset(const QString& preset) {
    setPersisted(m_accentPreset,
                 PropUtil::normalizeChoice(preset, {"cobalt", "emerald", "mono"},
                                           QStringLiteral("orange")),
                 &AppShellController::accentPresetChanged);
}
void AppShellController::setLightboxDefaultBg(const QString& bg) {
    setPersisted(m_lightboxDefaultBg,
                 PropUtil::normalizeChoice(bg, {"dark", "mid", "light", "checker"},
                                           QStringLiteral("auto")),
                 &AppShellController::lightboxDefaultBgChanged);
}
void AppShellController::setThumbMode(const QString& mode) {
    setPersisted(m_thumbMode,
                 (mode.trimmed().toLower() == QStringLiteral("speed")) ? QStringLiteral("speed")
                                                                       : QStringLiteral("quality"),
                 &AppShellController::thumbConfigChanged);
}
void AppShellController::setThumbGenMode(const QString& mode) {
    setPersisted(m_thumbGenMode,
                 (mode.trimmed().toLower() == QStringLiteral("on_demand"))
                     ? QStringLiteral("on_demand")
                     : QStringLiteral("background"),
                 &AppShellController::thumbConfigChanged);
}

void AppShellController::refreshDisplayProfile() {
    const DisplayTierProfile next = probeCurrentDisplayTier();
    const bool changed = (next.tierCode != m_displayProfile.tierCode ||
                          next.maxPhysicalWidth != m_displayProfile.maxPhysicalWidth ||
                          next.qualityBucket != m_displayProfile.qualityBucket ||
                          next.summary != m_displayProfile.summary);
    m_displayProfile = next;
    if (changed) {
        emit displayProfileChanged();
        emit thumbConfigChanged();
    }
}

void AppShellController::resetUiDefaults() {
    m_suppressSave = true;
    setThemeMode(QStringLiteral("light"));
    setAccentPreset(QStringLiteral("orange"));
    setGlassBlurEnabled(true);
    setSidebarCollapsed(false);
    setSidebarWidth(kDefaultSidebarWidth);
    setInspectorPinned(false);
    setActiveViewMode(QStringLiteral("masonry"));
    setGalleryColumns(5);
    setShowCardMeta(true);
    setShowSubfolderContents(true);
    setLightboxDefaultBg(QStringLiteral("auto"));
    setSlideshowIntervalSec(3);
    setThumbMode(QStringLiteral("quality"));
    setThumbGenMode(QStringLiteral("background"));
    setThumbDiskQuotaMb(4096);
    setSyncThumbsToLibrary(false);
    if (!m_shortcutOverrides.isEmpty()) {
        m_shortcutOverrides.clear();
        ++m_shortcutRevision;
        emit shortcutOverridesChanged();
    }
    m_suppressSave = false;
    saveState();
    showToast(QStringLiteral("已恢复默认界面与浏览设置"), QStringLiteral("ok"));
}

void AppShellController::setShortcutRecording(bool v) {
    if (PropUtil::setAndEmit(m_shortcutRecording, v, this,
                             &AppShellController::shortcutRecordingChanged)) {
        if (v) setAltHeld(false);
    }
}

void AppShellController::setShortcutOverride(const QString& actionId, const QString& sequence) {
    const QString id = actionId.trimmed();
    if (id.isEmpty()) return;
    const QString trimmed = sequence.trimmed();
    const QString canonical = trimmed.isEmpty()
        ? QString()
        : QKeySequence::fromString(trimmed, QKeySequence::PortableText)
              .toString(QKeySequence::PortableText);
    if (canonical.isEmpty()) {
        resetShortcutOverride(id);
        return;
    }
    if (m_shortcutOverrides.value(id).toString() == canonical) return;
    m_shortcutOverrides.insert(id, canonical);
    ++m_shortcutRevision;
    emit shortcutOverridesChanged();
    scheduleSaveState();
}

void AppShellController::resetShortcutOverride(const QString& actionId) {
    const QString id = actionId.trimmed();
    if (id.isEmpty() || !m_shortcutOverrides.contains(id)) return;
    m_shortcutOverrides.remove(id);
    ++m_shortcutRevision;
    emit shortcutOverridesChanged();
    scheduleSaveState();
}

void AppShellController::resetAllShortcuts() {
    if (m_shortcutOverrides.isEmpty()) return;
    m_shortcutOverrides.clear();
    ++m_shortcutRevision;
    emit shortcutOverridesChanged();
    saveState();
    showToast(QStringLiteral("已恢复全部默认快捷键"), QStringLiteral("ok"));
}

QString AppShellController::resolveShortcut(const QString& actionId, const QString& fallback,
                                            int revision) const {
    Q_UNUSED(revision);
    const auto it = m_shortcutOverrides.constFind(actionId);
    if (it != m_shortcutOverrides.constEnd()) {
        const QString v = it.value().toString().trimmed();
        if (!v.isEmpty()) return v;
    }
    return fallback;
}

QString AppShellController::formatKeyEventSequence(int key, int modifiers) const {
    if (key == 0 || key == Qt::Key_unknown || key == Qt::Key_Control || key == Qt::Key_Shift ||
        key == Qt::Key_Alt || key == Qt::Key_Meta || key == Qt::Key_AltGr ||
        key == Qt::Key_CapsLock || key == Qt::Key_NumLock || key == Qt::Key_ScrollLock) {
        return QString();
    }

    Qt::KeyboardModifiers mods = Qt::KeyboardModifiers(modifiers) &
        (Qt::ControlModifier | Qt::ShiftModifier | Qt::AltModifier | Qt::MetaModifier);

    int normalizedKey = key;
    if (normalizedKey == Qt::Key_Backtab) {
        normalizedKey = Qt::Key_Tab;
        mods |= Qt::ShiftModifier;
    }

    const bool isAsciiAlpha = (normalizedKey >= Qt::Key_A && normalizedKey <= Qt::Key_Z);
    const bool isAsciiDigit = (normalizedKey >= Qt::Key_0 && normalizedKey <= Qt::Key_9);
    const bool isAsciiPunct =
        (normalizedKey >= 0x21 && normalizedKey <= 0x7E && !isAsciiAlpha && !isAsciiDigit);
    if (isAsciiPunct && mods == Qt::ShiftModifier) {
        mods &= ~Qt::ShiftModifier;
    }

    const QKeySequence seq(QKeyCombination(mods, Qt::Key(normalizedKey)));
    return seq.toString(QKeySequence::PortableText);
}

void AppShellController::setThemeMode(const QString& mode) {
    const QString normalized =
        PropUtil::normalizeChoice(mode, {"dark", "system"}, QStringLiteral("light"));
    if (m_themeMode == normalized) return;
    m_themeMode = normalized;
    syncPlatformTheme();
    emit themeChanged();
    scheduleSaveState();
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
    if (QGuiApplication::instance() != nullptr) {
        QFont appFont = QGuiApplication::font();
        const float targetWght = dark ? 405.0f : 465.0f;
        const QFont::Tag wghtTag("wght");
        const bool needHinting = appFont.hintingPreference() != QFont::PreferNoHinting;
        const bool needGray = (appFont.styleStrategy() & QFont::NoSubpixelAntialias) == 0;
        if (needHinting || needGray || !qFuzzyCompare(appFont.variableAxisValue(wghtTag), targetWght)) {
            appFont.setHintingPreference(QFont::PreferNoHinting);
            appFont.setStyleStrategy(QFont::NoSubpixelAntialias);
            appFont.setVariableAxis(wghtTag, targetWght);
            QGuiApplication::setFont(appFont);
        }
    }
}

void AppShellController::setActivePage(const QString& page) {
    if (page.isEmpty() || m_activePage == page) return;
    m_activePage = page;
    emit activePageChanged();
    if (m_activePage == QStringLiteral("board") && m_inspectorOpen) {
        setInspectorOpen(false);
    }
}

void AppShellController::setActiveViewMode(const QString& mode) {
    setPersisted(m_activeViewMode,
                 PropUtil::normalizeChoice(mode, {"grid", "adaptive"}, QStringLiteral("masonry")),
                 &AppShellController::activeViewModeChanged);
}

void AppShellController::refreshTextEngineSummary() {
    m_textEngineSummary =
        (m_usingBundledFont ? QStringLiteral("%1 VF (SIL OFL 1.1 · Mac 线性光 R8 图集)")
                            : QStringLiteral("%1 (系统回退 · Mac 线性光 R8 图集)"))
            .arg(m_uiFontFamily);
    emit textEngineSummaryChanged();
}

void AppShellController::toggleRating(int stars) {
    const int clamped = std::clamp(stars, 0, 5);
    PropUtil::setAndEmit(m_activeRating, (m_activeRating == clamped) ? 0 : clamped, this,
                         &AppShellController::activeRatingChanged);
}

void AppShellController::showToast(const QString& text, const QString& tone) {
    m_toastText = text;
    m_toastTone = tone;
    ++m_toastSeq;
    emit toastChanged();
}

void AppShellController::showDockNotice(const QString& text) {
    if (text.isEmpty()) return;
    m_dockNoticeText = text;
    ++m_dockNoticeSeq;
    emit dockNoticeChanged();
}

double AppShellController::windowDpr() const noexcept {
    if (m_window && m_window->effectiveDevicePixelRatio() > 0.25) {
        return static_cast<double>(m_window->effectiveDevicePixelRatio());
    }
    if (const auto* scr = QGuiApplication::primaryScreen(); scr && scr->devicePixelRatio() > 0.25) {
        return static_cast<double>(scr->devicePixelRatio());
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

int AppShellController::defaultWindowWidth() const noexcept { return defaultPrimaryWindowSize().width(); }
int AppShellController::defaultWindowHeight() const noexcept { return defaultPrimaryWindowSize().height(); }

void AppShellController::toggleMaximizeWindow() {
    if (!m_window || m_frameless.toggleMaximizeNative()) return;
    if (windowMaximized()) {
        m_window->showNormal();
    } else {
        m_window->showMaximized();
    }
}

void AppShellController::setTitleBarInteractiveRects(const QVariantList& rects) {
    QVector<QRectF> parsed;
    parsed.reserve(rects.size());
    for (const QVariant& v : rects) {
        const QVariantMap m = v.toMap();
        const double w = m.value(QStringLiteral("w")).toDouble();
        const double h = m.value(QStringLiteral("h")).toDouble();
        if (w > 0.0 && h > 0.0) {
            parsed.append(QRectF(m.value(QStringLiteral("x")).toDouble(),
                                 m.value(QStringLiteral("y")).toDouble(), w, h));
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
                if (m_shortcutRecording) {
                    if (keyEvent->isAutoRepeat()) return true;
                    const Qt::KeyboardModifiers mods = keyEvent->modifiers() &
                        (Qt::ControlModifier | Qt::ShiftModifier | Qt::AltModifier | Qt::MetaModifier);
                    if (keyEvent->key() == Qt::Key_Escape && mods == Qt::NoModifier) {
                        emit shortcutRecordCancelled();
                        return true;
                    }
                    const QString seq =
                        formatKeyEventSequence(keyEvent->key(), static_cast<int>(keyEvent->modifiers()));
                    if (!seq.isEmpty()) {
                        emit shortcutKeyCaptured(seq);
                    }
                    return true;
                }
                if (keyEvent->key() == Qt::Key_Alt) {
                    setAltHeld(true);
                }
                break;
            }
            case QEvent::KeyRelease: {
                const auto* keyEvent = static_cast<QKeyEvent*>(event);
                if (m_shortcutRecording) {
                    return true;
                }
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
    PropUtil::setAndEmit(m_altHeld, held, this, &AppShellController::altHeldChanged);
}

void AppShellController::blurActiveTextInput() {
    if (!m_window) return;
    if (QQuickItem* focused = m_window->activeFocusItem(); isTextInputItem(focused)) {
        focused->setFocus(false);
        emit canvasFocusRequested();
    }
}

void AppShellController::blurTextInputIfOutside(const QPointF& scenePos) {
    if (!m_window) return;
    QQuickItem* focused = m_window->activeFocusItem();
    const QQuickItem* container = isTextInputItem(focused) ? findFocusContainer(focused) : nullptr;
    if (container != nullptr && !container->contains(container->mapFromScene(scenePos))) {
        focused->setFocus(false);
        emit canvasFocusRequested();
    }
}

void AppShellController::loadState() {
    const QJsonObject obj = JsonStore::readObject(m_configFilePath);
    if (obj.isEmpty()) return;
    auto bVal = [&](const char* k, bool def) { return obj.value(QLatin1String(k)).toBool(def); };
    auto iVal = [&](const char* k, int def, int lo, int hi) {
        return std::clamp(obj.value(QLatin1String(k)).toInt(def), lo, hi);
    };
    auto choice = [&](const char* k, std::initializer_list<const char*> opts, const char* def) {
        return PropUtil::normalizeChoice(obj.value(QLatin1String(k)).toString(), opts,
                                         QString::fromLatin1(def));
    };

    m_sidebarWidth = std::round(std::clamp(
        obj.value(QStringLiteral("sidebarWidth")).toDouble(kDefaultSidebarWidth), kMinSidebarWidth,
        kMaxSidebarWidth));
    m_sidebarCollapsed = bVal("sidebarCollapsed", false);
    m_dockPinned = bVal("dockPinned", true);
    m_inspectorPinned = bVal("inspectorPinned", false);
    m_showCardMeta = bVal("showCardMeta", true);
    m_showSubfolderContents = bVal("showSubfolderContents", true);
    m_themeMode = choice("themeMode", {"dark", "system"}, "light");
    m_activeViewMode = choice("activeViewMode", {"grid", "adaptive"}, "masonry");
    m_galleryColumns = iVal("galleryColumns", 5, kMinGalleryColumns, kMaxGalleryColumns);
    m_accentPreset = choice("accentPreset", {"cobalt", "emerald", "mono"}, "orange");
    m_glassBlurEnabled = bVal("glassBlurEnabled", true);
    m_lightboxDefaultBg = choice("lightboxDefaultBg", {"dark", "mid", "light", "checker"}, "auto");
    m_slideshowIntervalSec = iVal("slideshowIntervalSec", 3, 2, 30);
    m_thumbMode = choice("thumbMode", {"speed"}, "quality");
    m_thumbGenMode = choice("thumbGenMode", {"on_demand"}, "background");
    m_thumbDiskQuotaMb = iVal("thumbDiskQuotaMb", 4096, 512, 65536);
    m_syncThumbsToLibrary = bVal("syncThumbsToLibrary", false);
    m_shortcutOverrides.clear();
    const QJsonObject scObj = obj.value(QStringLiteral("shortcutOverrides")).toObject();
    for (auto it = scObj.constBegin(); it != scObj.constEnd(); ++it) {
        const QString k = it.key().trimmed();
        const QString v = QKeySequence::fromString(it.value().toString().trimmed(),
                                                   QKeySequence::PortableText)
                              .toString(QKeySequence::PortableText);
        if (!k.isEmpty() && !v.isEmpty()) {
            m_shortcutOverrides.insert(k, v);
        }
    }
}

void AppShellController::scheduleSaveState() {
    if (m_suppressSave || m_configFilePath.isEmpty()) return;
    m_saveDirty = true;
    m_saveDebounceTimer.start();
}

void AppShellController::saveState() const {
    if (m_suppressSave || m_configFilePath.isEmpty()) return;
    m_saveDirty = false;
    QJsonObject scObj;
    for (auto it = m_shortcutOverrides.constBegin(); it != m_shortcutOverrides.constEnd(); ++it) {
        const QString v = it.value().toString().trimmed();
        if (!it.key().isEmpty() && !v.isEmpty()) {
            scObj.insert(it.key(), v);
        }
    }
    JsonStore::writeAtomicJson(
        m_configFilePath,
        QJsonObject{
            {QStringLiteral("sidebarWidth"), m_sidebarWidth},
            {QStringLiteral("sidebarCollapsed"), m_sidebarCollapsed},
            {QStringLiteral("dockPinned"), m_dockPinned},
            {QStringLiteral("inspectorPinned"), m_inspectorPinned},
            {QStringLiteral("showCardMeta"), m_showCardMeta},
            {QStringLiteral("showSubfolderContents"), m_showSubfolderContents},
            {QStringLiteral("themeMode"), m_themeMode},
            {QStringLiteral("accentPreset"), m_accentPreset},
            {QStringLiteral("glassBlurEnabled"), m_glassBlurEnabled},
            {QStringLiteral("lightboxDefaultBg"), m_lightboxDefaultBg},
            {QStringLiteral("slideshowIntervalSec"), m_slideshowIntervalSec},
            {QStringLiteral("thumbMode"), m_thumbMode},
            {QStringLiteral("thumbGenMode"), m_thumbGenMode},
            {QStringLiteral("thumbDiskQuotaMb"), m_thumbDiskQuotaMb},
            {QStringLiteral("syncThumbsToLibrary"), m_syncThumbsToLibrary},
            {QStringLiteral("activeViewMode"), m_activeViewMode},
            {QStringLiteral("galleryColumns"), m_galleryColumns},
            {QStringLiteral("shortcutOverrides"), scObj},
        });
}

}  // namespace miaopic
