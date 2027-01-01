pragma ComponentBehavior: Bound

import QtQuick
import MiaoPic

/// 统一规范的 24×24 像素网格矢量 SVG 图标组件：
/// 1) 光学笔划归一化：跨 10px–32px 逻辑尺寸自动补偿 SVG stroke-width，保持全软件视觉粗细高度一致；
/// 2) 物理像素严格对齐：ShaderEffect 尺寸精确取整至 physSize/dpr，配合 icon_tint.vert 原点锚定对齐物理像素网格，消除半像素双线性发虚；
/// 3) 感知对比度校准：icon_tint.frag 复用与 CrispTextItem 同源的线性光 Gamma + 浅色背景笔划增益，明暗双主题锐利通透。
Item {
    id: iconRoot

    property string name: ""
    property int size: 16
    property color color: Theme.textSecondary
    property bool forceMonochrome: false
    property string styleOverride: ""
    property string solidTint: ""
    readonly property string effectiveStyle: iconRoot.styleOverride.length > 0 ? iconRoot.styleOverride : Theme.iconStyle
    readonly property bool useSolidColor: !iconRoot.forceMonochrome && iconRoot.effectiveStyle === "solid-color"
    readonly property string solidSvgBody: iconRoot.useSolidColor
        ? SolidIconCatalog.svgBody(iconRoot.name, Theme.isDark, iconRoot.solidTint)
        : ""
    readonly property bool renderingSolidColor: iconRoot.useSolidColor && iconRoot.solidSvgBody.length > 0
    readonly property var hostWindow: iconRoot.Window.window
    // 优先取当前宿主窗口的真实 DPR，修复多屏混合缩放下独立白板窗/置顶预览窗图标发虚
    readonly property real effectiveDpr: (hostWindow && hostWindow.devicePixelRatio > 0.25)
        ? hostWindow.devicePixelRatio
        : (AppShellController.windowDpr > 0.25 ? AppShellController.windowDpr : 1.5)
    readonly property int physSize: Math.max(8, Math.round(Math.max(8, iconRoot.size) * iconRoot.effectiveDpr))
    readonly property real snappedLogicalSize: iconRoot.physSize / iconRoot.effectiveDpr

    // 光学笔划补偿：以 16dp → 1.27dp 逻辑粗细（24×24 网格 1.90u，150% DPI 下恰好 1.9px 不溢出第三像素）为基准，
    // 小图标略微补强避免发细发断，大图标温和收敛避免过粗笨重。
    readonly property string opticalStrokeWidth: {
        const sz = Math.max(8, iconRoot.size)
        const targetDp = Math.max(1.12, Math.min(1.65, 1.27 + (sz - 16) * 0.025))
        return (targetDp * 24.0 / sz).toFixed(2)
    }

    readonly property real vpHalfW: hostWindow ? (Math.round(hostWindow.width * iconRoot.effectiveDpr) * 0.5) : 0
    readonly property real vpHalfH: hostWindow ? (Math.round(hostWindow.height * iconRoot.effectiveDpr) * 0.5) : 0
    readonly property real stemBoost: iconRoot.effectiveDpr <= 1.05 ? 0.20 : (iconRoot.effectiveDpr < 1.95 ? 0.14 : 0.08)

    implicitWidth: size
    implicitHeight: size
    width: size
    height: size

    function svgBody(iconName: string, sw: string): string {
        const col = "#FFFFFF"
        const s = "fill='none' stroke='#FFFFFF' stroke-width='" + sw + "' stroke-linecap='round' stroke-linejoin='round'"
        switch (iconName) {
        case "all":
            return "<rect x='4' y='4' width='6' height='6' rx='1.5' " + s + "/>"
                + "<rect x='14' y='4' width='6' height='6' rx='1.5' " + s + "/>"
                + "<rect x='4' y='14' width='6' height='6' rx='1.5' " + s + "/>"
                + "<rect x='14' y='14' width='6' height='6' rx='1.5' " + s + "/>"
        case "orphans":
            return "<path d='M5 4H19L21 13V18A2 2 0 0 1 19 20H5A2 2 0 0 1 3 18V13Z' " + s + "/>"
                + "<path d='M3 13H8.5L10 16H14L15.5 13H21' " + s + "/>"
        case "tag":
        case "untagged":
            return "<path d='M4 12V6A2 2 0 0 1 6 4H12L20 12A1.8 1.8 0 0 1 20 14.5L14.5 20A1.8 1.8 0 0 1 12 20Z' " + s + "/>"
                + "<circle cx='8.5' cy='8.5' r='1.3' fill='" + col + "'/>"
        case "trash":
            return "<path d='M4 6H20' " + s + "/>"
                + "<path d='M9 6V4A1 1 0 0 1 10 3H14A1 1 0 0 1 15 4V6' " + s + "/>"
                + "<path d='M6 6L7 19A2 2 0 0 0 9 21H15A2 2 0 0 0 17 19L18 6' " + s + "/>"
                + "<path d='M10 11V16M14 11V16' " + s + "/>"
        case "board":
            return "<rect x='3' y='4' width='18' height='16' rx='2' " + s + "/>"
                + "<rect x='6' y='7' width='5' height='7' rx='1' " + s + "/>"
                + "<rect x='14' y='7' width='4' height='4' rx='1' " + s + "/>"
                + "<rect x='14' y='13' width='4' height='4' rx='1' " + s + "/>"
        case "board-item":
            return "<rect x='3' y='5' width='18' height='14' rx='2.5' " + s + "/>"
        case "folder":
            return "<path d='M3 6A2 2 0 0 1 5 4H9.5L11.5 7H19A2 2 0 0 1 21 9V18A2 2 0 0 1 19 20H5A2 2 0 0 1 3 18Z' " + s + "/>"
        case "folder-open":
            return "<path d='M3 6A2 2 0 0 1 5 4H9.5L11.5 7H19A1.5 1.5 0 0 1 20.5 8.5V10H5.5L3 18Z' " + s + "/>"
                + "<path d='M3 18L5.5 10H21L18.8 18.5A1.8 1.8 0 0 1 17 20H4.8A1.8 1.8 0 0 1 3 18Z' " + s + "/>"
        case "folder-plus":
            return "<path d='M12 20H5A2 2 0 0 1 3 18V6A2 2 0 0 1 5 4H9.5L11.5 7H19A2 2 0 0 1 21 9V11.5' " + s + "/>"
                + "<path d='M17.5 14V20M14.5 17H20.5' " + s + "/>"
        case "folder-minus":
            return "<path d='M12 20H5A2 2 0 0 1 3 18V6A2 2 0 0 1 5 4H9.5L11.5 7H19A2 2 0 0 1 21 9V11.5' " + s + "/>"
                + "<path d='M15 14.5L20 19.5M20 14.5L15 19.5' " + s + "/>"
        case "chevron-left":
            return "<path d='M15 6L9 12L15 18' " + s + "/>"
        case "chevron-right":
            return "<path d='M9 6L15 12L9 18' " + s + "/>"
        case "chevron-down":
            return "<path d='M6 9L12 15L18 9' " + s + "/>"
        case "smart":
            return "<path d='M12 3L14.3 9.7L21 12L14.3 14.3L12 21L9.7 14.3L3 12L9.7 9.7Z' " + s + "/>"
        case "palette":
            return "<circle cx='12' cy='12' r='8.5' " + s + "/>"
                + "<circle cx='9' cy='9.5' r='1.2' fill='" + col + "'/>"
                + "<circle cx='14.5' cy='8.8' r='1.2' fill='" + col + "'/>"
                + "<circle cx='15.8' cy='13.5' r='1.2' fill='" + col + "'/>"
                + "<circle cx='9.3' cy='15.2' r='1.2' fill='" + col + "'/>"
        case "sun":
            return "<circle cx='12' cy='12' r='4' " + s + "/>"
                + "<path d='M12 3V5M12 19V21M3 12H5M19 12H21M5.6 5.6L7 7M17 17L18.4 18.4M18.4 5.6L17 7M7 17L5.6 18.4' " + s + "/>"
        case "moon":
            return "<path d='M19.2 14.4A7.6 7.6 0 1 1 9.6 4.8A6 6 0 0 0 19.2 14.4Z' " + s + "/>"
        case "sidebar":
            return "<rect x='3' y='4' width='18' height='16' rx='2' " + s + "/>"
                + "<path d='M9 4V20' " + s + "/>"
        case "inspector":
            return "<rect x='3' y='4' width='18' height='16' rx='2' " + s + "/>"
                + "<path d='M15 4V20' " + s + "/>"
        case "eye":
            return "<path d='M3 12C5.2 7.8 8.3 6 12 6C15.7 6 18.8 7.8 21 12C18.8 16.2 15.7 18 12 18C8.3 18 5.2 16.2 3 12Z' " + s + "/>"
                + "<circle cx='12' cy='12' r='3' " + s + "/>"
        case "eye-off":
            return "<path d='M4 4L20 20' " + s + "/>"
                + "<path d='M9.5 6.3A9.5 9.5 0 0 1 12 6C15.7 6 18.8 7.8 21 12A11.8 11.8 0 0 1 17.6 16.3' " + s + "/>"
                + "<path d='M6.4 7.7A11.8 11.8 0 0 0 3 12C5.2 16.2 8.3 18 12 18A9.5 9.5 0 0 0 14.5 17.7' " + s + "/>"
        case "star":
            return "<path d='M12 3.5L14.7 9L20.8 9.9L16.4 14.2L17.4 20.3L12 17.4L6.6 20.3L7.6 14.2L3.2 9.9L9.3 9Z' " + s + "/>"
        case "star-filled":
            return "<path d='M12 3.5L14.7 9L20.8 9.9L16.4 14.2L17.4 20.3L12 17.4L6.6 20.3L7.6 14.2L3.2 9.9L9.3 9Z' fill='" + col + "' stroke='" + col + "' stroke-width='1.2' stroke-linejoin='round'/>"
        case "pin":
            return "<path d='M8 4H16L15 10L18 14H6L9 10Z' " + s + "/>"
                + "<path d='M12 14V21' " + s + "/>"
        case "sync":
            return "<path d='M7 5V18M7 5L4 8M7 5L10 8' " + s + "/>"
                + "<path d='M17 19V6M17 19L14 16M17 19L20 16' " + s + "/>"
        case "swap":
            return "<path d='M4 9H20M16 5L20 9L16 13' " + s + "/>"
                + "<path d='M20 15H4M8 11L4 15L8 19' " + s + "/>"
        case "refresh":
            return "<path d='M20 12A8 8 0 1 1 17.5 6.2M20 4V9H15' " + s + "/>"
        case "rotate-cw":
            return "<path d='M20 12A8 8 0 1 1 17.5 6.2M20 4V9H15' " + s + "/>"
        case "rotate-ccw":
            return "<path d='M4 12A8 8 0 1 0 6.5 6.2M4 4V9H9' " + s + "/>"
        case "flip-h":
            return "<path d='M12 4V20' " + s + "/>"
                + "<path d='M8 7L4 12L8 17Z' " + s + "/>"
                + "<path d='M16 7L20 12L16 17Z' " + s + "/>"
        case "flip-v":
            return "<path d='M4 12H20' " + s + "/>"
                + "<path d='M7 8L12 4L17 8Z' " + s + "/>"
                + "<path d='M7 16L12 20L17 16Z' " + s + "/>"
        case "grayscale":
            return "<circle cx='12' cy='12' r='8.5' " + s + "/>"
                + "<path d='M12 3.5A8.5 8.5 0 0 1 12 20.5Z' fill='#FFFFFF'/>"
        case "play":
            return "<path d='M7 5L19 12L7 19Z' " + s + "/>"
        case "pause":
            return "<path d='M8 5V19M16 5V19' " + s + "/>"
        case "step-back":
            return "<path d='M6 5V19' " + s + "/>"
                + "<path d='M18 5L9.5 12L18 19Z' " + s + "/>"
        case "step-forward":
            return "<path d='M6 5L14.5 12L6 19Z' " + s + "/>"
                + "<path d='M18 5V19' " + s + "/>"
        case "volume":
            return "<path d='M4 9.5H8L13 5.5V18.5L8 14.5H4Z' " + s + "/>"
                + "<path d='M16.5 9A4.2 4.2 0 0 1 16.5 15' " + s + "/>"
                + "<path d='M19 6.8A7.2 7.2 0 0 1 19 17.2' " + s + "/>"
        case "volume-mute":
            return "<path d='M4 9.5H8L13 5.5V18.5L8 14.5H4Z' " + s + "/>"
                + "<path d='M16.5 9.5L21 14.5M21 9.5L16.5 14.5' " + s + "/>"
        case "repeat":
            return "<path d='M17 3.5L20 6.5L17 9.5' " + s + "/>"
                + "<path d='M4 11V9.5A3 3 0 0 1 7 6.5H20' " + s + "/>"
                + "<path d='M7 20.5L4 17.5L7 14.5' " + s + "/>"
                + "<path d='M20 13V14.5A3 3 0 0 1 17 17.5H4' " + s + "/>"
        case "camera":
            return "<path d='M4 8.5A2 2 0 0 1 6 6.5H8.5L10 4.5H14L15.5 6.5H18A2 2 0 0 1 20 8.5V17.5A2 2 0 0 1 18 19.5H6A2 2 0 0 1 4 17.5Z' " + s + "/>"
                + "<circle cx='12' cy='13' r='3.2' " + s + "/>"
        case "video":
            return "<rect x='3' y='5.5' width='13.5' height='13' rx='2' " + s + "/>"
                + "<path d='M16.5 10L21 7.5V16.5L16.5 14Z' " + s + "/>"
        case "filmstrip":
            return "<rect x='3' y='5' width='18' height='14' rx='2' " + s + "/>"
                + "<path d='M3 14H21M9 14V19M15 14V19' " + s + "/>"
        case "info":
            return "<circle cx='12' cy='12' r='9' " + s + "/>"
                + "<path d='M12 11V16' " + s + "/>"
                + "<circle cx='12' cy='8' r='1.1' fill='" + col + "'/>"
        case "maximize":
            return "<path d='M4 9V5A1 1 0 0 1 5 4H9M15 4H19A1 1 0 0 1 20 5V9M20 15V19A1 1 0 0 1 19 20H15M9 20H5A1 1 0 0 1 4 19V15' " + s + "/>"
        case "copy":
            return "<rect x='9' y='9' width='11' height='11' rx='2' " + s + "/>"
                + "<path d='M5 15H4A1 1 0 0 1 3 14V5A2 2 0 0 1 5 3H14A1 1 0 0 1 15 4V5' " + s + "/>"
        case "download":
            return "<path d='M12 4V15M7 10L12 15L17 10' " + s + "/>"
                + "<path d='M5 20H19' " + s + "/>"
        case "circle-dot":
            return "<circle cx='12' cy='12' r='8' " + s + "/>"
                + "<circle cx='12' cy='12' r='3' fill='" + col + "'/>"
        case "circle":
            return "<circle cx='12' cy='12' r='8' " + s + "/>"
        case "plugins":
        case "puzzle":
            return "<path d='M5 7H8V5A2 2 0 0 1 12 5V7H15A2 2 0 0 1 17 9V12H19A2 2 0 0 1 19 16H17V19A2 2 0 0 1 15 21H12V19A2 2 0 0 0 8 19V21H5A2 2 0 0 1 3 19V16H5A2 2 0 0 0 5 12H3V9A2 2 0 0 1 5 7Z' " + s + "/>"
        case "list":
            return "<path d='M9 6H20M9 12H20M9 18H20' " + s + "/>"
                + "<circle cx='4.5' cy='6' r='1.15' fill='" + col + "'/>"
                + "<circle cx='4.5' cy='12' r='1.15' fill='" + col + "'/>"
                + "<circle cx='4.5' cy='18' r='1.15' fill='" + col + "'/>"
        case "code":
            return "<path d='M8 8L4 12L8 16M16 8L20 12L16 16M13.5 5L10.5 19' " + s + "/>"
        case "cpu":
            return "<rect x='7' y='7' width='10' height='10' rx='2' " + s + "/>"
                + "<rect x='10' y='10' width='4' height='4' rx='0.6' " + s + "/>"
                + "<path d='M10 3V7M14 3V7M10 17V21M14 17V21M3 10H7M3 14H7M17 10H21M17 14H21' " + s + "/>"
        case "settings":
            return "<path d='M12.22 2.4h-.44a1.9 1.9 0 0 0-1.9 1.9v.16a1.9 1.9 0 0 1-.95 1.65l-.4.24a1.9 1.9 0 0 1-1.9 0l-.15-.08a1.9 1.9 0 0 0-2.6.7l-.2.36a1.9 1.9 0 0 0 .7 2.6l.14.09a1.9 1.9 0 0 1 .95 1.64v.48a1.9 1.9 0 0 1-.95 1.65l-.14.09a1.9 1.9 0 0 0-.7 2.6l.2.36a1.9 1.9 0 0 0 2.6.7l.15-.08a1.9 1.9 0 0 1 1.9 0l.4.24a1.9 1.9 0 0 1 .95 1.65v.16a1.9 1.9 0 0 0 1.9 1.9h.44a1.9 1.9 0 0 0 1.9-1.9v-.16a1.9 1.9 0 0 1 .95-1.65l.4-.24a1.9 1.9 0 0 1 1.9 0l.15.08a1.9 1.9 0 0 0 2.6-.7l.2-.36a1.9 1.9 0 0 0-.7-2.6l-.14-.08a1.9 1.9 0 0 1-.95-1.65v-.48a1.9 1.9 0 0 1 .95-1.65l.14-.09a1.9 1.9 0 0 0 .7-2.6l-.2-.36a1.9 1.9 0 0 0-2.6-.7l-.15.08a1.9 1.9 0 0 1-1.9 0l-.4-.24a1.9 1.9 0 0 1-.95-1.65v-.16a1.9 1.9 0 0 0-1.9-1.9Z' " + s + "/>"
                + "<circle cx='12' cy='12' r='3' " + s + "/>"
        case "masonry":
            return "<rect x='4' y='4' width='6' height='9' rx='1.5' " + s + "/>"
                + "<rect x='14' y='4' width='6' height='6' rx='1.5' " + s + "/>"
                + "<rect x='4' y='16' width='6' height='4' rx='1.5' " + s + "/>"
                + "<rect x='14' y='13' width='6' height='7' rx='1.5' " + s + "/>"
        case "justified":
            return "<rect x='4' y='4' width='9' height='6' rx='1.5' " + s + "/>"
                + "<rect x='16' y='4' width='4' height='6' rx='1.5' " + s + "/>"
                + "<rect x='4' y='14' width='5' height='6' rx='1.5' " + s + "/>"
                + "<rect x='12' y='14' width='8' height='6' rx='1.5' " + s + "/>"
        case "search":
            return "<circle cx='11' cy='11' r='6.5' " + s + "/>"
                + "<path d='M16 16L20 20' " + s + "/>"
        case "image-search":
            return "<rect x='3' y='4' width='14' height='13' rx='2' " + s + "/>"
                + "<circle cx='7.5' cy='8.5' r='1.1' fill='" + col + "'/>"
                + "<path d='M3.5 14L7.5 10.5L10.5 13L13 10.8' " + s + "/>"
                + "<circle cx='16.5' cy='16.5' r='3.5' " + s + "/>"
                + "<path d='M19.2 19.2L21.5 21.5' " + s + "/>"
        case "pinterest":
            return "<circle cx='12' cy='12' r='9' " + s + "/>"
                + "<path d='M9.5 18L11.2 11.2M10.4 13.8C11.1 14.4 12.1 14.7 13.1 14.5C15.1 14.1 16.3 12.2 16 10.1C15.7 8.1 13.9 6.8 11.7 7C9.6 7.2 8.2 8.7 8.2 10.6C8.2 11.3 8.5 12 9 12.4' " + s + "/>"
        case "filter":
            return "<path d='M4 4H20L14 12V18L10 20V12Z' " + s + "/>"
        case "arrow-left":
            return "<path d='M15 5L8 12L15 19' " + s + "/>"
        case "arrow-right":
            return "<path d='M9 5L16 12L9 19' " + s + "/>"
        case "command":
            return "<rect x='3' y='4' width='18' height='16' rx='3' " + s + "/>"
                + "<path d='M7 9L11 12L7 15' " + s + "/>"
                + "<path d='M13 15H17' " + s + "/>"
        case "keyboard":
            return "<rect x='3' y='5' width='18' height='14' rx='2.5' " + s + "/>"
                + "<path d='M7 9H8M11 9H12M15 9H17' " + s + "/>"
                + "<path d='M7 12H8M11 12H12M15 12H17' " + s + "/>"
                + "<path d='M8 15H16' " + s + "/>"
        case "duplicates":
            return "<rect x='4' y='8' width='10' height='12' rx='2' " + s + "/>"
                + "<path d='M9 8V6A2 2 0 0 1 11 4H18A2 2 0 0 1 20 6V16A2 2 0 0 1 18 18H14' " + s + "/>"
        case "chart":
            return "<path d='M5 19V13M10 19V7M15 19V11M20 19V5' " + s + "/>"
        case "shuffle":
            return "<path d='M4 7H8L16 17H20M17 14L20 17L17 20' " + s + "/>"
                + "<path d='M4 17H8L10 14M14 10L16 7H20M17 4L20 7L17 10' " + s + "/>"
        case "sort-desc":
            return "<path d='M4 6H12M4 12H10M4 18H8' " + s + "/>"
                + "<path d='M17 5V19M14 16L17 19L20 16' " + s + "/>"
        case "sort-asc":
            return "<path d='M4 6H8M4 12H10M4 18H12' " + s + "/>"
                + "<path d='M17 19V5M14 8L17 5L20 8' " + s + "/>"
        case "export":
            return "<path d='M12 4V15M8 8L12 4L16 8' " + s + "/>"
                + "<path d='M4 15V18A2 2 0 0 0 6 20H18A2 2 0 0 0 20 18V15' " + s + "/>"
        case "import":
            return "<path d='M12 15V4M8 11L12 15L16 11' " + s + "/>"
                + "<path d='M4 15V18A2 2 0 0 0 6 20H18A2 2 0 0 0 20 18V15' " + s + "/>"
        case "package":
            return "<path d='M12 3L20 7.5V16.5L12 21L4 16.5V7.5Z' " + s + "/>"
                + "<path d='M4 7.5L12 12L20 7.5M12 12V21' " + s + "/>"
        case "plus":
            return "<path d='M12 5V19M5 12H19' " + s + "/>"
        case "minus":
            return "<path d='M5 12H19' " + s + "/>"
        case "close":
            return "<path d='M6 6L18 18M18 6L6 18' " + s + "/>"
        case "edit":
            return "<path d='M16 4L20 8L8 20H4V16Z' " + s + "/>"
                + "<path d='M13.5 6.5L17.5 10.5' " + s + "/>"
        case "external":
            return "<path d='M14 4H20V10M20 4L11 13' " + s + "/>"
                + "<path d='M18 14V18A2 2 0 0 1 16 20H6A2 2 0 0 1 4 18V8A2 2 0 0 1 6 6H10' " + s + "/>"
        case "globe":
            return "<circle cx='12' cy='12' r='9' " + s + "/>"
                + "<ellipse cx='12' cy='12' rx='3.8' ry='9' " + s + "/>"
                + "<path d='M3 12H21' " + s + "/>"
        case "dock-in":
            return "<path d='M10 14H4V8M4 14L13 5' " + s + "/>"
                + "<path d='M18 14V18A2 2 0 0 1 16 20H6A2 2 0 0 1 4 18V16M16 4H18A2 2 0 0 1 20 6V10' " + s + "/>"
        case "win-min":
            return "<path d='M5 12H19' " + s + "/>"
        case "win-max":
            return "<rect x='5' y='5' width='14' height='14' rx='2' " + s + "/>"
        case "win-restore":
            return "<rect x='4' y='8' width='12' height='12' rx='2' " + s + "/>"
                + "<path d='M8 8V6A2 2 0 0 1 10 4H18A2 2 0 0 1 20 6V14A2 2 0 0 1 18 16H16' " + s + "/>"
        case "check":
            return "<path d='M5 12L10 17L19 7' " + s + "/>"
        case "layer-top":
            return "<path d='M5 5H19' " + s + "/>"
                + "<path d='M12 19V9M8 13L12 9L16 13' " + s + "/>"
        case "layer-up":
            return "<path d='M12 18V6M8 10L12 6L16 10' " + s + "/>"
        case "layer-down":
            return "<path d='M12 6V18M8 14L12 18L16 14' " + s + "/>"
        case "layer-bottom":
            return "<path d='M5 19H19' " + s + "/>"
                + "<path d='M12 5V15M8 11L12 15L16 11' " + s + "/>"
        case "layers":
            return "<path d='M12 4L20 8.5L12 13L4 8.5Z' " + s + "/>"
                + "<path d='M4 12.5L12 17L20 12.5' " + s + "/>"
                + "<path d='M4 16.5L12 21L20 16.5' " + s + "/>"
        case "align-left":
            return "<path d='M4 4V20' " + s + "/>"
                + "<rect x='8' y='6' width='12' height='4' rx='1' " + s + "/>"
                + "<rect x='8' y='14' width='8' height='4' rx='1' " + s + "/>"
        case "align-center-h":
            return "<path d='M12 4V20' " + s + "/>"
                + "<rect x='5' y='6' width='14' height='4' rx='1' " + s + "/>"
                + "<rect x='7' y='14' width='10' height='4' rx='1' " + s + "/>"
        case "align-right":
            return "<path d='M20 4V20' " + s + "/>"
                + "<rect x='4' y='6' width='12' height='4' rx='1' " + s + "/>"
                + "<rect x='8' y='14' width='8' height='4' rx='1' " + s + "/>"
        case "align-top":
            return "<path d='M4 4H20' " + s + "/>"
                + "<rect x='6' y='8' width='4' height='12' rx='1' " + s + "/>"
                + "<rect x='14' y='8' width='4' height='8' rx='1' " + s + "/>"
        case "align-center-v":
            return "<path d='M4 12H20' " + s + "/>"
                + "<rect x='6' y='5' width='4' height='14' rx='1' " + s + "/>"
                + "<rect x='14' y='7' width='4' height='10' rx='1' " + s + "/>"
        case "align-bottom":
            return "<path d='M4 20H20' " + s + "/>"
                + "<rect x='6' y='4' width='4' height='12' rx='1' " + s + "/>"
                + "<rect x='14' y='8' width='4' height='8' rx='1' " + s + "/>"
        case "distribute-h":
            return "<path d='M4 4V20M20 4V20' " + s + "/>"
                + "<rect x='9' y='7' width='6' height='10' rx='1' " + s + "/>"
        case "distribute-v":
            return "<path d='M4 4H20M4 20H20' " + s + "/>"
                + "<rect x='7' y='9' width='10' height='6' rx='1' " + s + "/>"
        case "lock":
            return "<rect x='5' y='11' width='14' height='9' rx='2' " + s + "/>"
                + "<path d='M8 11V8A4 4 0 0 1 16 8V11' " + s + "/>"
        case "unlock":
            return "<rect x='5' y='11' width='14' height='9' rx='2' " + s + "/>"
                + "<path d='M8 11V8A4 4 0 0 1 15.6 6.4' " + s + "/>"
        case "crop":
            return "<path d='M7 4V17H20' " + s + "/>"
                + "<path d='M4 7H17V20' " + s + "/>"
        case "crop-off":
            return "<path d='M4 4L20 20' " + s + "/>"
                + "<path d='M7 10V17H14' " + s + "/>"
                + "<path d='M10 7H17V14' " + s + "/>"
        case "size-1to1":
            return "<path d='M5 9L7.5 6.5V17.5' " + s + "/>"
                + "<circle cx='12' cy='9.5' r='1.15' fill='" + col + "'/>"
                + "<circle cx='12' cy='14.5' r='1.15' fill='" + col + "'/>"
                + "<path d='M16.5 9L19 6.5V17.5' " + s + "/>"
        case "undo":
            return "<path d='M9 5L5 9L9 13' " + s + "/>"
                + "<path d='M5 9H15A5 5 0 0 1 15 19H10' " + s + "/>"
        case "redo":
            return "<path d='M15 5L19 9L15 13' " + s + "/>"
                + "<path d='M19 9H9A5 5 0 0 0 9 19H14' " + s + "/>"
        case "zap":
            return "<path d='M13 3L4.5 13.5H12L11 21L19.5 10.5H12Z' " + s + "/>"
        case "more-horizontal":
            return "<circle cx='6' cy='12' r='1.5' fill='" + col + "'/>"
                + "<circle cx='12' cy='12' r='1.5' fill='" + col + "'/>"
                + "<circle cx='18' cy='12' r='1.5' fill='" + col + "'/>"
        case "clipboard":
            return "<rect x='8' y='3' width='8' height='4' rx='1' " + s + "/>"
                + "<path d='M16 5H18A2 2 0 0 1 20 7V19A2 2 0 0 1 18 21H6A2 2 0 0 1 4 19V7A2 2 0 0 1 6 5H8' " + s + "/>"
        case "type":
            return "<path d='M5 6V5H19V6' " + s + "/>"
                + "<path d='M12 5V19' " + s + "/>"
                + "<path d='M9 19H15' " + s + "/>"
        case "ungroup":
            return "<rect x='4' y='4' width='7' height='7' rx='1.5' " + s + "/>"
                + "<rect x='13' y='13' width='7' height='7' rx='1.5' " + s + "/>"
                + "<path d='M14 5H18A1 1 0 0 1 19 6V10M10 19H6A1 1 0 0 1 5 18V14' " + s + "/>"
        case "locate":
            return "<circle cx='12' cy='12' r='6.5' " + s + "/>"
                + "<circle cx='12' cy='12' r='1.8' fill='" + col + "'/>"
                + "<path d='M12 3V5.5M12 18.5V21M3 12H5.5M18.5 12H21' " + s + "/>"
        case "select-all":
            return "<path d='M4 8V5A1 1 0 0 1 5 4H8M16 4H19A1 1 0 0 1 20 5V8M20 16V19A1 1 0 0 1 19 20H16M8 20H5A1 1 0 0 1 4 19V16' " + s + "/>"
                + "<rect x='8' y='8' width='8' height='8' rx='1' " + s + "/>"
        default:
            return ""
        }
    }

    // 静态纯白 SVG 模板纹理（按图标名+笔划+物理像素尺寸全局复用 1 份缓存，0-FBO 像素对齐着色器实时上色）
    Image {
        id: maskImg
        objectName: "iconMaskImage"
        x: 0
        y: 0
        width: 1
        height: 1
        opacity: 0.001
        visible: status === Image.Ready
        asynchronous: false
        cache: true
        smooth: true
        mipmap: false
        sourceSize.width: iconRoot.physSize
        sourceSize.height: iconRoot.physSize
        source: {
            const body = iconRoot.renderingSolidColor
                ? iconRoot.solidSvgBody
                : iconRoot.svgBody(iconRoot.name, iconRoot.opticalStrokeWidth)
            if (body.length === 0) return ""
            return "data:image/svg+xml;utf8,<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24'>" + body + "</svg>"
        }
    }

    ShaderEffect {
        anchors.centerIn: parent
        width: iconRoot.snappedLogicalSize
        height: iconRoot.snappedLogicalSize
        visible: maskImg.status === Image.Ready
        smooth: true
        property var source: maskImg
        property color tintColor: iconRoot.color
        property vector4d snapViewport: Qt.vector4d(iconRoot.vpHalfW, iconRoot.vpHalfH, 1.0, iconRoot.effectiveDpr)
        property vector4d crispParams: Qt.vector4d(1.38, iconRoot.stemBoost, 0.0, 0.0)
        vertexShader: "qrc:/qt/qml/MiaoPic/shaders/icon_tint.vert.qsb"
        fragmentShader: iconRoot.renderingSolidColor
            ? "qrc:/qt/qml/MiaoPic/shaders/icon_color.frag.qsb"
            : "qrc:/qt/qml/MiaoPic/shaders/icon_tint.frag.qsb"
    }
}
