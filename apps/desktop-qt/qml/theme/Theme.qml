// Theme.qml — Atelier 极境画室双主题设计系统（明室画廊 Daylight Gallery / 暗室画廊 Obsidian Darkroom）
pragma Singleton
pragma ComponentBehavior: Bound

import QtQuick
import MiaoPic

QtObject {
    id: theme

    // 主题模式："light"（明室画廊）| "dark"（暗室画廊）| "system"（跟随系统）
    readonly property string themeMode: AppShellController.themeMode
    readonly property bool isDark: AppShellController.isDarkTheme
    readonly property bool windowGlassActive: AppShellController.windowGlassActive
    readonly property bool boardWindowGlassActive: AppShellController.boardWindowGlassActive

    function toggleTheme(): void {
        AppShellController.toggleTheme()
    }

    function setThemeMode(mode: string): void {
        AppShellController.themeMode = mode
    }

    // ═══════════════════════ 1. 建筑级中性表面层级（零偏色，保证摄影/设计审图色准） ═══════════════════════
    // 浅色：画布 #F5F5F7（明润微灰） > 侧栏 #ECECEF（轻退一阶） < 卡片 #FFFFFF（轻浮一阶）
    // 深色：侧栏 #0C0C0E（深沉退后） < 画布 #111113（中性暗房） < 卡片 #18181B（微光浮起）
    readonly property color bgStage:          isDark ? "#08080A" : "#E4E4E8"
    readonly property color bgCanvas:         isDark ? "#111113" : "#F5F5F7"
    readonly property color bgSidebar:        isDark ? "#0C0C0E" : "#ECECEF"
    readonly property color bgRail:           bgSidebar
    readonly property color bgCard:           isDark ? "#18181B" : "#FFFFFF"
    readonly property color bgCardHover:      isDark ? "#1F1F23" : "#FFFFFF"
    readonly property color bgCardMedia:      isDark ? "#141417" : "#EAEAEF"
    readonly property color bgHudSolid:       isDark ? "#16161A" : "#FAFAFC"
    readonly property color bgSurfaceSubtle:  isDark ? "#0BFFFFFF" : "#08121218"

    // ═══════════════════════ 2. 整窗系统级玻璃底色 + 高穿透磨砂着色层 ═══════════════════════
    // 整窗背景在 Windows 系统 Acrylic 高斯模糊（σ≈30px / 核直径≈60px）之上叠加纯净中性着色层：
    // - 主画布：浅色 46% 不透明 (#75F5F5F7，54% 透明) / 深色 42% 不透明 (#6B111113，58% 透明)
    // - 左侧栏 & 顶栏：浅色 52% 不透明 (#85ECECF0 / #85F5F5F7，48% 透明) / 深色 48% 不透明 (#7A0C0C0F / #7A111113，52% 透明)
    readonly property color bgCanvasGlass:    isDark ? "#6B111113" : "#75F5F5F7"
    readonly property color bgSidebarGlass:   isDark ? "#7A0C0C0F" : "#85ECECF0"
    readonly property color bgCanvasSurface:  windowGlassActive ? bgCanvasGlass : bgCanvas
    readonly property color bgSidebarSurface: windowGlassActive ? bgSidebarGlass : bgSidebar
    readonly property color bgBoardDetachedSurface: boardWindowGlassActive ? bgCanvasGlass : bgCanvas

    readonly property color glassHeader:      isDark
        ? (windowGlassActive ? "#7A111113" : "#E8111113")
        : (windowGlassActive ? "#85F5F5F7" : "#EBF5F5F7")
    // 通栏顶栏下方存在文件夹图标/缩略图时的自适应高透着色（浅色纯白 22% / 深色暗黑 22%，避免 50%+ 灰蒙层导致发灰）
    readonly property color glassHeaderContent: isDark
        ? (windowGlassActive ? "#38111113" : "#99111113")
        : (windowGlassActive ? "#38FFFFFF" : "#9EFFFFFF")
    readonly property real glassHeaderContentBackdropOpacity: windowGlassActive ? 0.36 : 1.0
    readonly property color glassDrawer:      isDark
        ? (windowGlassActive ? "#A3131317" : "#F20C0C0E")
        : (windowGlassActive ? "#ADFAFAFC" : "#F5ECECEF")
    readonly property color glassHud:         isDark
        ? (windowGlassActive ? "#A31A1A20" : "#E61A1A1F")
        : (windowGlassActive ? "#ADFFFFFF" : "#F0FFFFFF")
    readonly property color glassModal:       isDark
        ? (windowGlassActive ? "#D6151519" : "#F2151519")
        : (windowGlassActive ? "#D9F9F9FB" : "#F6F9F9FB")
    readonly property color glassPopover:     isDark
        ? (windowGlassActive ? "#DB18181E" : "#F519191E")
        : (windowGlassActive ? "#DEFFFFFF" : "#F7FFFFFF")
    readonly property color glassBadge:       isDark ? "#C80D0D11" : "#E8FFFFFF"

    // ═══════════════════════ 3. 交互状态、输入框与发丝描边 ═══════════════════════
    readonly property color bgInput:          isDark ? "#14FFFFFF" : "#0A121218"
    readonly property color bgInputHover:     isDark ? "#1CFFFFFF" : "#10121218"
    readonly property color bgInputFocus:     isDark ? "#241E1E24" : "#FFFFFF"
    readonly property color bgHover:          isDark ? "#14FFFFFF" : "#0E121218"
    readonly property color bgPressed:        isDark ? "#20FFFFFF" : "#17121218"
    readonly property color bgChip:           isDark ? "#12FFFFFF" : "#0B121218"

    readonly property color borderSubtle:     isDark ? "#12FFFFFF" : "#11121218"
    readonly property color borderSection:    isDark ? "#1AFFFFFF" : "#17121218"
    readonly property color borderHud:        isDark ? "#24FFFFFF" : "#1B121218"
    readonly property color borderCard:       isDark ? "#13FFFFFF" : "#0F121218"
    readonly property color borderStrong:     isDark ? "#33FFFFFF" : "#29121218"
    readonly property color highlightTop:     isDark ? "#2EFFFFFF" : "#F2FFFFFF"
    readonly property color highlightBottom:  isDark ? "#0EFFFFFF" : "#38FFFFFF"
    readonly property color shadowContactColor: isDark ? "#28000000" : "#07101018"
    readonly property color shadowHudColor:   isDark ? "#38000000" : "#0B101018"
    readonly property color shadowCardColor:  isDark ? "#14000000" : "#05101018"
    readonly property color shadowCardHover:  isDark ? "#26000000" : "#0C101018"

    // ═══════════════════════ 4. 四级精密排版对比度层级 ═══════════════════════
    readonly property color textPrimary:      isDark ? "#F5F5F7" : "#121216"
    readonly property color textEmphasis:     isDark ? "#EAEAEF" : "#1C1C22"
    readonly property color textBody:         isDark ? (windowGlassActive ? "#E2E2EA" : "#D4D4DC") : (windowGlassActive ? "#1E1E26" : "#2E2E36")
    readonly property color textSecondary:    isDark ? (windowGlassActive ? "#B8B8C4" : "#9494A0") : (windowGlassActive ? "#3A3A46" : "#63636E")
    readonly property color textMuted:        isDark ? (windowGlassActive ? "#9494A2" : "#6E6E7A") : (windowGlassActive ? "#545462" : "#8A8A96")

    // ═══════════════════════ 5. 主题强调色系统（4 档预设，明暗双态光学平衡） ═══════════════════════
    readonly property string accentPreset:    AppShellController.accentPreset
    readonly property string iconStyle:       AppShellController.iconStyle
    readonly property bool solidColorIcons:   iconStyle === "solid-color"
    readonly property color accent: {
        if (accentPreset === "cobalt")  return isDark ? "#4C8DFF" : "#2563EB"
        if (accentPreset === "emerald") return isDark ? "#22C993" : "#059669"
        if (accentPreset === "mono")    return isDark ? "#EAEAEF" : "#18181D"
        return isDark ? "#FF642B" : "#E04A14"
    }
    readonly property color accentHover: {
        if (accentPreset === "cobalt")  return isDark ? "#69A1FF" : "#1D4ED8"
        if (accentPreset === "emerald") return isDark ? "#3AD6A5" : "#047857"
        if (accentPreset === "mono")    return isDark ? "#FFFFFF" : "#0B0B0E"
        return isDark ? "#FF7B4A" : "#C93D0B"
    }
    readonly property color accentPressed: {
        if (accentPreset === "cobalt")  return isDark ? "#3575E6" : "#1E40AF"
        if (accentPreset === "emerald") return isDark ? "#13B07E" : "#065F46"
        if (accentPreset === "mono")    return isDark ? "#D2D2DC" : "#000000"
        return isDark ? "#E6521C" : "#B23307"
    }
    readonly property color accentSoft: {
        if (accentPreset === "cobalt")  return isDark ? "#264C8DFF" : "#182563EB"
        if (accentPreset === "emerald") return isDark ? "#2622C993" : "#18059669"
        if (accentPreset === "mono")    return isDark ? "#22FFFFFF" : "#12121218"
        return isDark ? "#26FF642B" : "#17E04A14"
    }
    readonly property color accentRing: {
        if (accentPreset === "cobalt")  return isDark ? "#664C8DFF" : "#4D2563EB"
        if (accentPreset === "emerald") return isDark ? "#6622C993" : "#4D059669"
        if (accentPreset === "mono")    return isDark ? "#52FFFFFF" : "#38121218"
        return isDark ? "#66FF642B" : "#4DE04A14"
    }
    readonly property color accentText: {
        if (accentPreset === "cobalt")  return isDark ? "#6BA3FF" : "#1D4ED8"
        if (accentPreset === "emerald") return isDark ? "#38D9A9" : "#047857"
        if (accentPreset === "mono")    return isDark ? "#F5F5F7" : "#121216"
        return isDark ? "#FF8254" : "#C93E0C"
    }
    readonly property color textOnAccent:     (accentPreset === "mono" && isDark) ? "#111114" : "#FFFFFF"
    readonly property color textSelectionBg: {
        if (accentPreset === "cobalt")  return isDark ? "#544C8DFF" : "#382563EB"
        if (accentPreset === "emerald") return isDark ? "#5422C993" : "#38059669"
        if (accentPreset === "mono")    return isDark ? "#45FFFFFF" : "#2E121218"
        return isDark ? "#54FF642B" : "#38E04A14"
    }
    readonly property color textSelectionFg:  textPrimary
    readonly property color statusOk:         isDark ? "#34D399" : "#10B981"
    readonly property color statusBusy:       isDark ? "#F59E0B" : "#D97706"
    readonly property color statusBusySoft:   isDark ? "#22F59E0B" : "#16D97706"
    readonly property color statusBusyRing:   isDark ? "#54F59E0B" : "#45D97706"
    readonly property color statusError:      isDark ? "#F87171" : "#DC2626"
    readonly property color dangerSoft:       isDark ? "#22F87171" : "#14DC2626"
    readonly property color dangerHover:      isDark ? "#36F87171" : "#22DC2626"
    readonly property color dangerRing:       isDark ? "#5CF87171" : "#48DC2626"
    readonly property color starActive:       accent
    readonly property color syntaxText:       isDark ? "#38BDF8" : "#0369A1"

    // 业务语义别名
    readonly property color bgChrome:         bgHudSolid
    readonly property color bgPopover:        isDark ? "#F718181D" : "#FCFFFFFF"
    readonly property color bgElevated:       bgCard
    readonly property color bgActive:         accentSoft
    readonly property color borderDivider:    borderSubtle
    readonly property color selectionFill:    accentSoft
    readonly property color overlayScrim:     isDark ? "#BA050508" : "#66121218"
    readonly property color closeHover:       "#DC2626"

    // 全屏灯箱四态背景与透明棋盘格
    readonly property color lightboxBgDark:   "#0C0C0E"
    readonly property color lightboxBgMid:    "#808080"
    readonly property color lightboxBgLight:  "#F5F5F7"
    readonly property color lightboxCheckerA: isDark ? "#1B1B20" : "#DDDDE2"
    readonly property color lightboxCheckerB: isDark ? "#26262C" : "#ECECF0"

    readonly property var placeholderPalette: isDark
        ? ["#232329", "#2D2D35", "#383842", "#464652", "#565664", "#686878", "#7C7C8E", "#9292A4"]
        : ["#DDDDE2", "#D0D0D8", "#C1C1CC", "#B1B1BE", "#9F9FAE", "#8D8D9E", "#79798A", "#656576"]

    // ═══════════════════════ 6. 字体与精密字阶 ═══════════════════════
    readonly property string fontFamilyUI:    AppShellController.uiFontFamily
    readonly property string fontSans:        fontFamilyUI
    readonly property string fontMono:        AppShellController.monoFontFamily
    readonly property string fontFamily:      fontFamilyUI
    readonly property string monoFamily:      fontMono

    readonly property int fontSizeXs:         12
    readonly property int fontSizeSm:         12
    readonly property int fontSizeMd:         14
    readonly property int fontSizeLg:         16
    readonly property int fontSizeXl:         20

    readonly property int weightRegular:      Font.Normal
    readonly property int weightEmphasis:     Font.DemiBold

    // ═══════════════════════ 7. 统一圆角与建筑网格尺寸 ═══════════════════════
    readonly property int radiusXs:           6
    readonly property int radiusSm:           8
    readonly property int radiusCard:         12
    readonly property int radiusHud:          16
    readonly property int radiusSearch:       17
    readonly property int radiusInspector:    16
    readonly property int radiusDock:         21
    readonly property int radiusMd:           radiusCard
    readonly property int radiusLg:           radiusHud

    // 单侧栏一体化架构（取消 52px 冗余双导轨，将空间完整归还画廊）
    readonly property int railWidth:          0
    readonly property int drawerWidth:        228
    readonly property int topHudHeight:       52
    readonly property int dockHeight:         42
    readonly property int inspectorWidth:     316
    readonly property int galleryTopSafe:     64
    readonly property int galleryBottomSafe:  76

    readonly property int controlHeight:      32
    readonly property int controlHeightSm:    26
    readonly property int spacingMd:          12

    // ═══════════════════════ 8. 磨砂光学与自然动效编排参数 ═══════════════════════
    readonly property int  glassBlurMax:              48
    readonly property real glassBlurStrength:         0.88
    readonly property real glassBlurMultiplier:       0.0
    readonly property real glassCaptureScale:         0.5
    // 通栏顶栏与底部悬浮 Dock 专用高强磨砂参数（满级 5 阶高斯金字塔 + 1.85× 卷积核延展 + 0.35× 预降采样柔化）
    readonly property int  glassChromeBlurMax:        64
    readonly property real glassChromeBlurStrength:   1.0
    readonly property real glassChromeBlurMultiplier: 0.85
    readonly property real glassChromeCaptureScale:   0.35
    readonly property real glassSaturation:           isDark ? 0.24 : 0.34

    readonly property int animInstant:        90
    readonly property int animMicro:          130
    readonly property int animFast:           185
    readonly property int animNormal:         240
    readonly property int animModal:          210
    readonly property int animSlow:           320
}
