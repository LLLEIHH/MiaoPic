// Theme.qml — Monolith Glass（亮室浮境 Daylight Studio / 暗房浮境 Darkroom）双主题语义令牌单例
pragma Singleton
pragma ComponentBehavior: Bound

import QtQuick
import MiaoPic

QtObject {
    id: theme

    // 主题模式："light"（亮室默认）| "dark"（暗房专业）| "system"（跟随系统）
    readonly property string themeMode: AppShellController.themeMode
    readonly property bool isDark: AppShellController.isDarkTheme

    function toggleTheme(): void {
        AppShellController.toggleTheme()
    }

    function setThemeMode(mode: string): void {
        AppShellController.themeMode = mode
    }

    // 1. 中性画布与实体表面（浅色画布绝不用纯白，深色画布锁死中性暗房灰黑）
    readonly property color bgStage:          isDark ? "#050507" : "#DCDCE3"
    readonly property color bgCanvas:         isDark ? "#0B0B0E" : "#EEEEF2"
    readonly property color bgRail:           isDark ? "#101014" : "#E5E5EA"
    readonly property color bgCard:           isDark ? "#16161B" : "#FFFFFF"
    readonly property color bgCardHover:      isDark ? "#1B1B21" : "#FFFFFF"
    readonly property color bgCardMedia:      isDark ? "#0D0D11" : "#E8E8EE"
    readonly property color bgHudSolid:       isDark ? "#141419" : "#F8F8FB"
    readonly property color bgSurfaceSubtle:  isDark ? "#0AFFFFFF" : "#070F1118"

    // 2. 高穿透磨砂玻璃着色层（搭配 GlassSurface.qml 的 MultiEffect + SDF 阴影/内高光使用）
    readonly property color glassDrawer:      isDark ? "#CC121217" : "#D4F4F4F8" // 80% / 83%
    readonly property color glassHud:         isDark ? "#C717171E" : "#DCFFFFFF" // 78% / 86%
    readonly property color glassPopover:     isDark ? "#E317171E" : "#EBFFFFFF" // 89% / 92%
    readonly property color glassBadge:       isDark ? "#BD0D0D12" : "#D6FFFFFF" // 74% / 84%
    readonly property color bgBadge:          glassBadge

    // 3. 输入、交互底色与结构描边
    readonly property color bgInput:          isDark ? "#4D000000" : "#090F1118"
    readonly property color bgInputHover:     isDark ? "#61000000" : "#0F0F1118"
    readonly property color bgInputFocus:     isDark ? "#87000000" : "#F5FFFFFF"
    readonly property color bgHover:          isDark ? "#12FFFFFF" : "#0D0F1118"
    readonly property color bgPressed:        isDark ? "#1CFFFFFF" : "#160F1118"
    readonly property color bgChip:           isDark ? "#0DFFFFFF" : "#090F1118"

    readonly property color borderSubtle:     isDark ? "#14FFFFFF" : "#120F1118" // 8% / 7% 精致发丝边
    readonly property color borderHud:        isDark ? "#26FFFFFF" : "#1A0F1118" // 15% / 10% 细腻玻璃描边
    readonly property color borderCard:       isDark ? "#14FFFFFF" : "#100F1118" // 8% / 6.3% 卡片界线
    readonly property color borderStrong:     isDark ? "#2CFFFFFF" : "#260F1118" // 17% / 15% 悬停/强调描边
    readonly property color highlightTop:     isDark ? "#33FFFFFF" : "#EBFFFFFF" // 顶部柔和圆角镜面内高光
    readonly property color highlightBottom:  isDark ? "#10FFFFFF" : "#33FFFFFF" // 底部极淡玻璃反光
    readonly property color highlightHud:     highlightTop
    readonly property color shadowContactColor: isDark ? "#3D000000" : "#0D0F1118" // 轻柔贴边接触影
    readonly property color shadowHudColor:   isDark ? "#4D000000" : "#120F1118" // 轻盈透气悬浮环境影
    readonly property color shadowCardColor:  isDark ? "#1F000000" : "#0A0F1118" // 卡片轻柔环境影
    readonly property color shadowCardHover:  isDark ? "#40000000" : "#170F1118"

    // 4. 四级文字明度层级与自适应对比度强调色（搭配两级字重与偶数逻辑字号）：
    // L1 主标题：100%（textPrimary）  | L2 局部强调：95%（textEmphasis）
    // L3 常规内容：90%（textBody）    | L4 次要信息：65% / 58%（textSecondary / textMuted）
    readonly property color textPrimary:      isDark ? "#F4F4F7" : "#141419"       // 100%（L1 主标题 / 高亮态）
    readonly property color textEmphasis:     isDark ? "#F2F4F4F7" : "#F2141419"   // 95%（L2 局部强调）
    readonly property color textBody:         isDark ? "#E6F4F4F7" : "#E6141419"   // 90%（L3 常规内容）
    readonly property color textSecondary:    isDark ? "#A6F4F4F7" : "#A6141419"   // 65%（L4 次要元数据）
    readonly property color textMuted:        isDark ? "#94F4F4F7" : "#94141419"   // 58%（L4 快捷键 / 占位符 / 禁用项）

    readonly property string accentPreset:    AppShellController.accentPreset
    readonly property color accent: {
        if (accentPreset === "cobalt")  return isDark ? "#3B82F6" : "#2563EB"
        if (accentPreset === "emerald") return isDark ? "#10B981" : "#059669"
        if (accentPreset === "mono")    return isDark ? "#E4E4EA" : "#24242B"
        return isDark ? "#FF5A1F" : "#E84B12"
    }
    readonly property color accentHover: {
        if (accentPreset === "cobalt")  return isDark ? "#60A5FA" : "#1D4ED8"
        if (accentPreset === "emerald") return isDark ? "#34D399" : "#047857"
        if (accentPreset === "mono")    return isDark ? "#FFFFFF" : "#141418"
        return isDark ? "#FF6E3A" : "#D13E0A"
    }
    readonly property color accentPressed: {
        if (accentPreset === "cobalt")  return isDark ? "#2563EB" : "#1E40AF"
        if (accentPreset === "emerald") return isDark ? "#059669" : "#065F46"
        if (accentPreset === "mono")    return isDark ? "#D4D4DC" : "#09090D"
        return isDark ? "#E64E17" : "#B83407"
    }
    readonly property color accentSoft: {
        if (accentPreset === "cobalt")  return isDark ? "#293B82F6" : "#1A2563EB"
        if (accentPreset === "emerald") return isDark ? "#2910B981" : "#1A059669"
        if (accentPreset === "mono")    return isDark ? "#24FFFFFF" : "#14000000"
        return isDark ? "#29FF5A1F" : "#1AE84B12"
    }
    readonly property color accentRing: {
        if (accentPreset === "cobalt")  return isDark ? "#6B3B82F6" : "#592563EB"
        if (accentPreset === "emerald") return isDark ? "#6B10B981" : "#59059669"
        if (accentPreset === "mono")    return isDark ? "#59FFFFFF" : "#40000000"
        return isDark ? "#6BFF5A1F" : "#59E84B12"
    }
    readonly property color accentText: {
        if (accentPreset === "cobalt")  return isDark ? "#60A5FA" : "#1D4ED8"
        if (accentPreset === "emerald") return isDark ? "#34D399" : "#047857"
        if (accentPreset === "mono")    return isDark ? "#F2F2F5" : "#141418"
        return isDark ? "#FF7D4D" : "#C93D0B"
    }
    readonly property color textOnAccent:     (accentPreset === "mono" && isDark) ? "#111114" : "#FFFFFF"
    readonly property color textSelectionBg: {
        if (accentPreset === "cobalt")  return isDark ? "#593B82F6" : "#402563EB"
        if (accentPreset === "emerald") return isDark ? "#5910B981" : "#40059669"
        if (accentPreset === "mono")    return isDark ? "#4DFFFFFF" : "#33141418"
        return isDark ? "#59FF5A1F" : "#40E84B12"
    }
    readonly property color textSelectionFg:  textPrimary
    readonly property color statusOk:         isDark ? "#34D399" : "#10B981"
    readonly property color statusOkSoft:     isDark ? "#2434D399" : "#1610B981"
    readonly property color statusBusy:       isDark ? "#F59E0B" : "#D97706"
    readonly property color statusBusySoft:   isDark ? "#24F59E0B" : "#16D97706"
    readonly property color statusBusyRing:   isDark ? "#59F59E0B" : "#47D97706"
    readonly property color statusError:      isDark ? "#F87171" : "#DC2626"
    readonly property color dangerSoft:       isDark ? "#24F87171" : "#14DC2626"
    readonly property color dangerHover:      isDark ? "#38F87171" : "#22DC2626"
    readonly property color dangerRing:       isDark ? "#61F87171" : "#4DDC2626"
    readonly property color starActive:       accent
    readonly property color syntaxText:       isDark ? "#38BDF8" : "#0369A1"

    // 现有业务组件语义别名（自动随双主题热切换，保持零硬编码）
    readonly property color bgChrome:         bgHudSolid
    readonly property color bgSurface:        bgHudSolid
    readonly property color bgPopover:        isDark ? "#EB18181E" : "#F5FFFFFF"
    readonly property color bgElevated:       bgCard
    readonly property color bgActive:         accentSoft
    readonly property color borderDivider:    borderSubtle
    readonly property color selectionFill:    accentSoft
    readonly property color overlayScrim:     isDark ? "#B8050507" : "#66141418"
    readonly property color previewScrim:     isDark ? "#E80C0C0E" : "#EB141418"
    readonly property color badgeScrim:       glassBadge
    readonly property color closeHover:       "#DC2626"

    // 全屏灯箱三档背景（画廊白 / 中性灰 50% / 暗房黑）与透明棋盘格
    readonly property color lightboxBgDark:   "#0E0E11"
    readonly property color lightboxBgMid:    "#808080"
    readonly property color lightboxBgLight:  "#F5F5F7"
    readonly property color lightboxCheckerA: isDark ? "#1C1C22" : "#DCDCE2"
    readonly property color lightboxCheckerB: isDark ? "#282830" : "#ECECF0"

    readonly property var placeholderPalette: isDark
        ? ["#24242A", "#2E2E36", "#3A3A44", "#484854", "#585866", "#6A6A7A", "#7E7E90", "#9494A6"]
        : ["#DCDCE2", "#CFCFD8", "#C0C0CC", "#B0B0BE", "#9E9EAE", "#8C8C9E", "#78788A", "#646476"]

    // 5. 字体系统（思源黑体可变字体 Noto Sans SC VF，SIL OFL 1.1）
    readonly property string fontFamilyUI:    AppShellController.uiFontFamily
    readonly property string fontSans:        fontFamilyUI
    readonly property string fontMono:        AppShellController.monoFontFamily
    readonly property string fontFamily:      fontFamilyUI
    readonly property string monoFamily:      fontMono

    // 6. 统一圆角与 16:9 宽屏关键尺寸（双主题严格共享，切主题零抖动）
    readonly property int radiusXs:           6
    readonly property int radiusSm:           8
    readonly property int radiusCard:         10
    readonly property int radiusHud:          14
    readonly property int radiusSearch:       radiusHud
    readonly property int radiusInspector:    radiusHud
    readonly property int radiusDock:         radiusHud
    readonly property int radiusMd:           radiusCard
    readonly property int radiusLg:           radiusHud

    readonly property int railWidth:          52
    readonly property int drawerWidth:        212
    readonly property int topHudHeight:       48
    readonly property int titleBarHeight:     topHudHeight
    readonly property int dockHeight:         50
    readonly property int inspectorWidth:     312
    readonly property int galleryTopSafe:     72
    readonly property int galleryBottomSafe:  94

    readonly property int controlHeight:      30
    readonly property int controlHeightSm:    26
    readonly property int spacingXs:          4
    readonly property int spacingSm:          8
    readonly property int spacingMd:          12
    readonly property int spacingLg:          18

    // 桌面偶数逻辑字阶（适配 150% DPI 严格整数物理像素：12→18px / 14→21px / 16→24px / 20→30px）
    readonly property int fontSizeXs:         12   // L4 次要信息 / 紧凑 L2 & L3
    readonly property int fontSizeSm:         12   // 紧凑正文（偶数对齐，淘汰 13px 奇数逻辑字号）
    readonly property int fontSizeMd:         14   // L3 常规内容 / L2 局部强调
    readonly property int fontSizeLg:         16   // L1 主标题（弹窗标题、视图顶栏主名称）
    readonly property int fontSizeXl:         20   // 展示级大号核心数值

    // 思源黑体 VF（Noto Sans SC）两级字重与类 macOS 线性光光学补偿体系：
    // 配合 CrispTextItem Unhinted R8 图集 + 线性光感知 Gamma 校正（γ=1.45）实现深浅主题等视觉灰度：
    // 基础级（L3 常规内容 / L4 次要信息）：深色 405（线性光下通透不发胖）/ 浅色 465（饱满锐利）
    // 强调级（L1 主标题 / L2 局部强调）：深色 565 / 浅色 600，配合四级明度与偶数逻辑字号（12/14/16px）
    readonly property int weightRegular:      isDark ? 405 : 465
    readonly property int weightEmphasis:     isDark ? 565 : 600

    // Qt 原生 Text / 输入框同步使用的 Noto Sans SC VF 连续 wght 轴
    readonly property var fontAxesRegular:    ({ "wght": weightRegular })
    readonly property var fontAxesEmphasis:   ({ "wght": weightEmphasis })

    // 7. 磨砂与微交互节奏参数（浅色适度提高饱和度，避免发灰发脏）
    readonly property real glassBlurMax:      48
    readonly property real glassBlurStrength: 0.85
    readonly property real glassSaturation:   isDark ? 0.22 : 0.36
    readonly property int animMicro:          110
    readonly property int animFast:           150
    readonly property int animNormal:         200
    readonly property int animModal:          165
}
