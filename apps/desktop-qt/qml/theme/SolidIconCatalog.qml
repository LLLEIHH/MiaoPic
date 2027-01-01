// SolidIconCatalog.qml — Atelier 实心彩色图标目录（测试方向 · 独立可回退模块）
// 覆盖全软件 104 个图标的 24×24 实心多色矢量形态，内置明暗双主题光学色板与自定义文件夹动态双色衍生。
pragma Singleton
pragma ComponentBehavior: Bound

import QtQuick

QtObject {
    id: catalog

    function normalizeHex(raw: string): string {
        if (!raw) return ""
        const s = String(raw).trim()
        if (/^#[0-9a-fA-F]{6}$/.test(s)) return s.toUpperCase()
        if (/^#[0-9a-fA-F]{3}$/.test(s)) {
            return ("#" + s[1] + s[1] + s[2] + s[2] + s[3] + s[3]).toUpperCase()
        }
        return ""
    }

    // amount > 0 向白色提亮；amount < 0 向深色压暗
    function shadeHex(hex: string, amount: real): string {
        const h = normalizeHex(hex)
        if (h.length !== 7) return "#F59E0B"
        const r = parseInt(h.slice(1, 3), 16)
        const g = parseInt(h.slice(3, 5), 16)
        const b = parseInt(h.slice(5, 7), 16)
        const mix = (c) => {
            const v = amount >= 0 ? Math.round(c + (255 - c) * amount) : Math.round(c * (1 + amount))
            return Math.max(0, Math.min(255, v)).toString(16).padStart(2, "0")
        }
        return ("#" + mix(r) + mix(g) + mix(b)).toUpperCase()
    }

    function allIconNames(): var {
        return [
            "all", "orphans", "tag", "untagged", "trash", "board", "board-item",
            "folder", "folder-open", "folder-plus", "folder-minus",
            "chevron-left", "chevron-right", "chevron-down",
            "smart", "palette", "sun", "moon", "sidebar", "inspector",
            "eye", "eye-off", "star", "star-filled", "pin",
            "sync", "swap", "refresh", "rotate-cw", "rotate-ccw",
            "flip-h", "flip-v", "grayscale", "play", "pause", "filmstrip",
            "step-back", "step-forward", "volume", "volume-mute", "repeat", "camera", "video",
            "info", "maximize", "copy", "download", "circle-dot", "circle",
            "plugins", "puzzle", "list", "code", "cpu", "settings",
            "masonry", "justified", "search", "image-search", "pinterest", "filter",
            "arrow-left", "arrow-right", "command", "keyboard", "duplicates",
            "chart", "shuffle", "sort-desc", "sort-asc", "export", "import", "package",
            "plus", "minus", "close", "edit", "external", "globe", "dock-in",
            "win-min", "win-max", "win-restore", "check",
            "layer-top", "layer-up", "layer-down", "layer-bottom", "layers",
            "align-left", "align-center-h", "align-right",
            "align-top", "align-center-v", "align-bottom",
            "distribute-h", "distribute-v",
            "lock", "unlock", "crop", "crop-off", "size-1to1",
            "undo", "redo", "zap", "more-horizontal", "clipboard",
            "type", "ungroup", "locate", "select-all"
        ]
    }

    function svgBody(iconName: string, isDark: bool, solidTint: string): string {
        // 明暗双主题平衡色板：浅色底稳重饱和，深色底通透提亮
        const blue    = isDark ? "#4C8DFF" : "#2563EB"
        const blueL   = isDark ? "#93C5FD" : "#60A5FA"
        const blueD   = isDark ? "#2563EB" : "#1D4ED8"
        const blueS   = isDark ? "#1E3A66" : "#DBEAFE"

        const amber   = isDark ? "#FBBF24" : "#F59E0B"
        const amberL  = isDark ? "#FDE68A" : "#FCD34D"
        const amberD  = isDark ? "#D97706" : "#D97706"
        const amberS  = isDark ? "#5C3D0E" : "#FEF3C7"

        const orange  = isDark ? "#FB923C" : "#F97316"
        const orangeL = isDark ? "#FED7AA" : "#FDBA74"
        const orangeD = isDark ? "#EA580C" : "#EA580C"

        const red     = isDark ? "#F87171" : "#EF4444"
        const redL    = isDark ? "#FECACA" : "#FCA5A5"
        const redD    = isDark ? "#DC2626" : "#DC2626"

        const green   = isDark ? "#34D399" : "#10B981"
        const greenL  = isDark ? "#A7F3D0" : "#6EE7B7"
        const greenD  = isDark ? "#059669" : "#059669"

        const violet  = isDark ? "#A78BFA" : "#8B5CF6"
        const violetL = isDark ? "#DDD6FE" : "#C4B5FD"
        const violetD = isDark ? "#7C3AED" : "#7C3AED"

        const cyan    = isDark ? "#22D3EE" : "#06B6D4"
        const cyanL   = isDark ? "#A5F3FC" : "#67E8F9"
        const cyanD   = isDark ? "#0891B2" : "#0891B2"

        const indigo  = isDark ? "#818CF8" : "#6366F1"
        const indigoL = isDark ? "#C7D2FE" : "#A5B4FC"
        const indigoD = isDark ? "#4F46E5" : "#4F46E5"

        const pink    = isDark ? "#F472B6" : "#EC4899"
        const pinkL   = isDark ? "#FBCFE8" : "#F9A8D4"

        const slate   = isDark ? "#94A3B8" : "#64748B"
        const slateL  = isDark ? "#CBD5E1" : "#94A3B8"
        const slateD  = isDark ? "#475569" : "#475569"
        const slateS  = isDark ? "#334155" : "#E2E8F0"
        const ink     = isDark ? "#0F172A" : "#1E293B"
        const hi      = "#FFFFFF"

        // 文件夹支持自定义用户颜色动态衍生双色实心质感
        const customHex = normalizeHex(solidTint)
        const fMain  = customHex.length > 0 ? customHex : amber
        const fBack  = customHex.length > 0 ? shadeHex(customHex, -0.22) : amberD
        const fSheen = customHex.length > 0 ? shadeHex(customHex, 0.38) : amberL

        switch (iconName) {
        // ═══════════════════════ 1. 导航与集合 ═══════════════════════
        case "all":
            return "<rect x='3.5' y='3.5' width='7.5' height='7.5' rx='2.2' fill='" + blue + "'/>"
                + "<rect x='13' y='3.5' width='7.5' height='7.5' rx='2.2' fill='" + amber + "'/>"
                + "<rect x='3.5' y='13' width='7.5' height='7.5' rx='2.2' fill='" + green + "'/>"
                + "<rect x='13' y='13' width='7.5' height='7.5' rx='2.2' fill='" + violet + "'/>"

        case "orphans":
            return "<path d='M5.5 3.5H18.5A1.5 1.5 0 0 1 20 4.7L21.5 12.5H2.5L4 4.7A1.5 1.5 0 0 1 5.5 3.5Z' fill='" + blueL + "'/>"
                + "<rect x='7' y='6' width='10' height='2.2' rx='1.1' fill='" + hi + "' fill-opacity='0.85'/>"
                + "<rect x='8.5' y='9.4' width='7' height='2' rx='1' fill='" + amber + "'/>"
                + "<path d='M2.5 12.5H8.2L9.8 15.6H14.2L15.8 12.5H21.5V18A2.5 2.5 0 0 1 19 20.5H5A2.5 2.5 0 0 1 2.5 18Z' fill='" + blue + "'/>"

        case "tag":
            return "<path d='M3.5 11.4V5.8A2.3 2.3 0 0 1 5.8 3.5H11.4A2.2 2.2 0 0 1 13 4.15L20.1 11.25A2 2 0 0 1 20.1 14.08L14.08 20.1A2 2 0 0 1 11.25 20.1L4.15 13A2.2 2.2 0 0 1 3.5 11.4Z' fill='" + cyan + "'/>"
                + "<path d='M12.4 4.4L19.6 11.6A1.6 1.6 0 0 1 19.6 13.86L17.4 16.06L8.2 6.86L10.4 4.66A1.5 1.5 0 0 1 12.4 4.4Z' fill='" + cyanL + "' fill-opacity='0.42'/>"
                + "<circle cx='8.4' cy='8.4' r='1.8' fill='" + hi + "'/>"

        case "untagged":
            return "<path d='M3.5 11.4V5.8A2.3 2.3 0 0 1 5.8 3.5H11.4A2.2 2.2 0 0 1 13 4.15L20.1 11.25A2 2 0 0 1 20.1 14.08L14.08 20.1A2 2 0 0 1 11.25 20.1L4.15 13A2.2 2.2 0 0 1 3.5 11.4Z' fill='" + slate + "'/>"
                + "<circle cx='8.4' cy='8.4' r='1.7' fill='" + hi + "'/>"
                + "<circle cx='17.5' cy='17.5' r='3.6' fill='" + orange + "'/>"
                + "<rect x='15.6' y='16.7' width='3.8' height='1.6' rx='0.8' fill='" + hi + "'/>"

        case "trash":
            return "<path d='M8.6 5.2V4A1.5 1.5 0 0 1 10.1 2.5H13.9A1.5 1.5 0 0 1 15.4 4V5.2Z' fill='" + redD + "'/>"
                + "<rect x='3.2' y='4.6' width='17.6' height='2.8' rx='1.4' fill='" + redD + "'/>"
                + "<path d='M5.4 7.4H18.6L17.5 19.2A2.4 2.4 0 0 1 15.1 21.4H8.9A2.4 2.4 0 0 1 6.5 19.2Z' fill='" + red + "'/>"
                + "<rect x='9.2' y='10.2' width='1.7' height='7.6' rx='0.85' fill='" + redL + "'/>"
                + "<rect x='13.1' y='10.2' width='1.7' height='7.6' rx='0.85' fill='" + redL + "'/>"

        case "board":
            return "<rect x='2.5' y='3.5' width='19' height='17' rx='3' fill='" + indigo + "'/>"
                + "<rect x='5' y='6' width='6.5' height='11.5' rx='1.6' fill='" + orange + "'/>"
                + "<rect x='13' y='6' width='6' height='5.2' rx='1.5' fill='" + amberL + "'/>"
                + "<rect x='13' y='12.5' width='6' height='5' rx='1.5' fill='" + cyanL + "'/>"

        case "board-item":
            return "<rect x='2.5' y='4.5' width='19' height='15' rx='3' fill='" + blue + "'/>"
                + "<rect x='5' y='7.2' width='7.5' height='9.6' rx='1.6' fill='" + hi + "' fill-opacity='0.9'/>"
                + "<rect x='14' y='7.2' width='5' height='4.3' rx='1.2' fill='" + orange + "'/>"
                + "<rect x='14' y='12.7' width='5' height='4.1' rx='1.2' fill='" + amberL + "'/>"

        case "folder":
            return "<path d='M2.5 6.4A2.4 2.4 0 0 1 4.9 4H9.2A2 2 0 0 1 10.8 4.8L12.3 6.8H19.1A2.4 2.4 0 0 1 21.5 9.2V11.2H2.5Z' fill='" + fBack + "'/>"
                + "<rect x='2.5' y='7.8' width='19' height='12.7' rx='2.6' fill='" + fMain + "'/>"
                + "<rect x='4.6' y='9.4' width='14.8' height='1.4' rx='0.7' fill='" + fSheen + "' fill-opacity='0.65'/>"

        case "folder-open":
            return "<path d='M2.5 6.2A2.3 2.3 0 0 1 4.8 3.9H9.1A1.9 1.9 0 0 1 10.6 4.7L12 6.5H18.4A2.2 2.2 0 0 1 20.6 8.7V11.2H2.5Z' fill='" + fBack + "'/>"
                + "<rect x='5.2' y='7.6' width='13.2' height='3.4' rx='1.1' fill='" + hi + "' fill-opacity='0.85'/>"
                + "<path d='M4.8 9.8H20.3A1.4 1.4 0 0 1 21.65 11.55L19.65 18.6A2.3 2.3 0 0 1 17.45 20.3H4.6A2.1 2.1 0 0 1 2.55 17.75L4.1 10.8A1.2 1.2 0 0 1 4.8 9.8Z' fill='" + fMain + "'/>"
                + "<path d='M5.8 11.3H19.5' stroke='" + fSheen + "' stroke-width='1.3' stroke-linecap='round' stroke-opacity='0.7'/>"

        case "folder-plus":
            return "<path d='M2.5 6.2A2.3 2.3 0 0 1 4.8 3.9H9A2 2 0 0 1 10.6 4.7L12 6.6H18.8A2.3 2.3 0 0 1 21.1 8.9V11H2.5Z' fill='" + amberD + "'/>"
                + "<rect x='2.5' y='7.6' width='18.6' height='12.2' rx='2.4' fill='" + amber + "'/>"
                + "<circle cx='17.6' cy='16.8' r='4.6' fill='" + green + "'/>"
                + "<rect x='16.75' y='14.2' width='1.7' height='5.2' rx='0.85' fill='" + hi + "'/>"
                + "<rect x='15' y='15.95' width='5.2' height='1.7' rx='0.85' fill='" + hi + "'/>"

        case "folder-minus":
            return "<path d='M2.5 6.2A2.3 2.3 0 0 1 4.8 3.9H9A2 2 0 0 1 10.6 4.7L12 6.6H18.8A2.3 2.3 0 0 1 21.1 8.9V11H2.5Z' fill='" + amberD + "'/>"
                + "<rect x='2.5' y='7.6' width='18.6' height='12.2' rx='2.4' fill='" + amber + "'/>"
                + "<circle cx='17.6' cy='16.8' r='4.6' fill='" + red + "'/>"
                + "<path d='M15.7 14.9L19.5 18.7M19.5 14.9L15.7 18.7' stroke='" + hi + "' stroke-width='1.85' stroke-linecap='round'/>"

        case "smart":
            return "<path d='M11.2 2.4L13.7 8.9L20.2 11.4L13.7 13.9L11.2 20.4L8.7 13.9L2.2 11.4L8.7 8.9Z' fill='" + violet + "'/>"
                + "<path d='M11.2 4.8L12.7 9.9L17.8 11.4L12.7 12.9L11.2 18L9.7 12.9L4.6 11.4L9.7 9.9Z' fill='" + violetL + "' fill-opacity='0.45'/>"
                + "<path d='M18.6 3L19.5 5.4L21.9 6.3L19.5 7.2L18.6 9.6L17.7 7.2L15.3 6.3L17.7 5.4Z' fill='" + amber + "'/>"

        // ═══════════════════════ 2. 主题、色彩与视觉 ═══════════════════════
        case "palette":
            return "<path d='M12 2.8C6.9 2.8 2.8 6.8 2.8 11.9C2.8 17 6.9 21.1 12.2 21.1C13.7 21.1 14.8 20.1 14.8 18.7C14.8 18.1 14.5 17.6 14.2 17.2C13.9 16.8 13.7 16.4 13.7 15.9C13.7 14.9 14.5 14.1 15.6 14.1H17.5C19.8 14.1 21.3 12.5 21.3 10.3C21.3 6 17.2 2.8 12 2.8Z' fill='" + indigoL + "'/>"
                + "<circle cx='7.5' cy='10.5' r='1.7' fill='" + red + "'/>"
                + "<circle cx='10.6' cy='6.8' r='1.7' fill='" + amber + "'/>"
                + "<circle cx='15.2' cy='7.4' r='1.7' fill='" + green + "'/>"
                + "<circle cx='17.4' cy='10.8' r='1.6' fill='" + blue + "'/>"
                + "<circle cx='9.3' cy='16.1' r='1.9' fill='" + pink + "'/>"

        case "sun":
            return "<circle cx='12' cy='12' r='5.2' fill='" + amber + "'/>"
                + "<circle cx='11.2' cy='11.2' r='2.5' fill='" + amberL + "' fill-opacity='0.7'/>"
                + "<rect x='10.9' y='2' width='2.2' height='3.4' rx='1.1' fill='" + orange + "'/>"
                + "<rect x='10.9' y='18.6' width='2.2' height='3.4' rx='1.1' fill='" + orange + "'/>"
                + "<rect x='2' y='10.9' width='3.4' height='2.2' rx='1.1' fill='" + orange + "'/>"
                + "<rect x='18.6' y='10.9' width='3.4' height='2.2' rx='1.1' fill='" + orange + "'/>"
                + "<path d='M4.9 4.9L7.1 7.1M16.9 16.9L19.1 19.1M19.1 4.9L16.9 7.1M7.1 16.9L4.9 19.1' stroke='" + amber + "' stroke-width='2.3' stroke-linecap='round'/>"

        case "moon":
            return "<path d='M19.8 14.2A8.1 8.1 0 1 1 9.8 4.2A6.6 6.6 0 0 0 19.8 14.2Z' fill='" + indigo + "'/>"
                + "<path d='M17.2 15.8A6.7 6.7 0 0 1 7.8 9.2A7.4 7.4 0 0 0 17.2 15.8Z' fill='" + indigoL + "' fill-opacity='0.45'/>"
                + "<circle cx='17.6' cy='6.4' r='1.45' fill='" + amber + "'/>"
                + "<circle cx='14.6' cy='4.2' r='0.95' fill='" + amberL + "'/>"

        case "grayscale":
            return "<circle cx='12' cy='12' r='9.2' fill='" + slateL + "'/>"
                + "<path d='M12 2.8A9.2 9.2 0 0 1 12 21.2Z' fill='" + ink + "'/>"
                + "<circle cx='12' cy='12' r='8.4' fill='none' stroke='" + indigo + "' stroke-width='1.5'/>"

        case "eye":
            return "<path d='M2.2 12C4.7 7.4 8.1 5.3 12 5.3C15.9 5.3 19.3 7.4 21.8 12C19.3 16.6 15.9 18.7 12 18.7C8.1 18.7 4.7 16.6 2.2 12Z' fill='" + blueL + "'/>"
                + "<circle cx='12' cy='12' r='4.2' fill='" + blueD + "'/>"
                + "<circle cx='12' cy='12' r='2' fill='" + ink + "'/>"
                + "<circle cx='13.3' cy='10.6' r='1.1' fill='" + hi + "'/>"

        case "eye-off":
            return "<path d='M2.4 12C4.8 7.6 8.1 5.6 12 5.6C15.9 5.6 19.2 7.6 21.6 12C19.2 16.4 15.9 18.4 12 18.4C8.1 18.4 4.8 16.4 2.4 12Z' fill='" + slate + "'/>"
                + "<circle cx='12' cy='12' r='3.5' fill='" + slateD + "'/>"
                + "<path d='M4 4L20 20' stroke='" + red + "' stroke-width='2.6' stroke-linecap='round'/>"

        case "star":
            return "<path d='M12 2.6L14.95 8.55L21.5 9.5L16.75 14.1L17.85 20.6L12 17.55L6.15 20.6L7.25 14.1L2.5 9.5L9.05 8.55Z' fill='" + amber + "'/>"
                + "<path d='M12 2.6L14.95 8.55L21.5 9.5L16.75 14.1L12 11.9Z' fill='" + amberL + "' fill-opacity='0.45'/>"

        case "star-filled":
            return "<path d='M12 2.6L14.95 8.55L21.5 9.5L16.75 14.1L17.85 20.6L12 17.55L6.15 20.6L7.25 14.1L2.5 9.5L9.05 8.55Z' fill='" + amber + "'/>"
                + "<path d='M12 11.9L16.75 14.1L17.85 20.6L12 17.55Z' fill='" + orange + "' fill-opacity='0.55'/>"
                + "<path d='M12 2.6L14.95 8.55L12 11.9L9.05 8.55Z' fill='" + amberL + "' fill-opacity='0.55'/>"

        // ═══════════════════════ 3. 布局、面板与窗口 ═══════════════════════
        case "sidebar":
            return "<rect x='2.5' y='3.5' width='19' height='17' rx='2.8' fill='" + slateS + "'/>"
                + "<path d='M5.3 3.5H9.6V20.5H5.3A2.8 2.8 0 0 1 2.5 17.7V6.3A2.8 2.8 0 0 1 5.3 3.5Z' fill='" + blue + "'/>"
                + "<rect x='4.3' y='6.8' width='3.5' height='1.6' rx='0.8' fill='" + hi + "'/>"
                + "<rect x='4.3' y='10.2' width='3.5' height='1.6' rx='0.8' fill='" + blueL + "'/>"
                + "<rect x='4.3' y='13.6' width='2.6' height='1.6' rx='0.8' fill='" + blueL + "'/>"
                + "<rect x='11.6' y='6.8' width='7.6' height='10.4' rx='1.4' fill='" + slate + "' fill-opacity='0.28'/>"

        case "inspector":
            return "<rect x='2.5' y='3.5' width='19' height='17' rx='2.8' fill='" + slateS + "'/>"
                + "<path d='M14.4 3.5H18.7A2.8 2.8 0 0 1 21.5 6.3V17.7A2.8 2.8 0 0 1 18.7 20.5H14.4Z' fill='" + indigo + "'/>"
                + "<rect x='16.2' y='6.8' width='3.5' height='1.6' rx='0.8' fill='" + hi + "'/>"
                + "<rect x='16.2' y='10.2' width='3.5' height='1.6' rx='0.8' fill='" + indigoL + "'/>"
                + "<rect x='16.2' y='13.6' width='2.6' height='1.6' rx='0.8' fill='" + indigoL + "'/>"
                + "<rect x='4.8' y='6.8' width='7.6' height='10.4' rx='1.4' fill='" + slate + "' fill-opacity='0.28'/>"

        case "masonry":
            return "<rect x='3.5' y='3.5' width='7.5' height='10' rx='2' fill='" + blue + "'/>"
                + "<rect x='13' y='3.5' width='7.5' height='6.5' rx='2' fill='" + orange + "'/>"
                + "<rect x='3.5' y='15.3' width='7.5' height='5.2' rx='2' fill='" + amber + "'/>"
                + "<rect x='13' y='11.8' width='7.5' height='8.7' rx='2' fill='" + green + "'/>"

        case "justified":
            return "<rect x='3.5' y='3.8' width='10.5' height='7.2' rx='2' fill='" + blue + "'/>"
                + "<rect x='15.8' y='3.8' width='4.7' height='7.2' rx='2' fill='" + violet + "'/>"
                + "<rect x='3.5' y='13' width='5.7' height='7.2' rx='2' fill='" + green + "'/>"
                + "<rect x='11' y='13' width='9.5' height='7.2' rx='2' fill='" + amber + "'/>"

        case "win-min":
            return "<rect x='4.5' y='10.4' width='15' height='3.2' rx='1.6' fill='" + amber + "'/>"

        case "win-max":
            return "<rect x='4.5' y='4.5' width='15' height='15' rx='3.2' fill='" + green + "'/>"
                + "<rect x='7.8' y='8.2' width='8.4' height='8' rx='1.4' fill='" + hi + "' fill-opacity='0.82'/>"

        case "win-restore":
            return "<rect x='7.5' y='3.8' width='12.7' height='12.7' rx='2.8' fill='" + blue + "'/>"
                + "<rect x='3.8' y='7.5' width='12.7' height='12.7' rx='2.8' fill='" + green + "'/>"
                + "<rect x='6.4' y='10.4' width='7.5' height='7.2' rx='1.3' fill='" + hi + "' fill-opacity='0.82'/>"

        case "dock-in":
            return "<rect x='3' y='3.5' width='18' height='17' rx='3' fill='" + indigoL + "' fill-opacity='0.55'/>"
                + "<rect x='3' y='11.5' width='9.5' height='9' rx='2.2' fill='" + indigo + "'/>"
                + "<path d='M19.5 4.5L13.5 10.5' stroke='" + green + "' stroke-width='2.6' stroke-linecap='round'/>"
                + "<polygon points='11.6,12.4 12.2,6.8 17.2,11.8' fill='" + green + "'/>"

        case "maximize":
            return "<rect x='7.5' y='7.5' width='9' height='9' rx='2' fill='" + blueL + "' fill-opacity='0.55'/>"
                + "<path d='M4 9.5V5.6A1.6 1.6 0 0 1 5.6 4H9.5M14.5 4H18.4A1.6 1.6 0 0 1 20 5.6V9.5M20 14.5V18.4A1.6 1.6 0 0 1 18.4 20H14.5M9.5 20H5.6A1.6 1.6 0 0 1 4 18.4V14.5' fill='none' stroke='" + blue + "' stroke-width='2.6' stroke-linecap='round' stroke-linejoin='round'/>"

        case "external":
            return "<rect x='3.2' y='6.2' width='14.4' height='14.6' rx='3' fill='" + blue + "'/>"
                + "<rect x='5.8' y='9' width='9.2' height='9.2' rx='1.6' fill='" + blueL + "' fill-opacity='0.45'/>"
                + "<path d='M11.6 12.4L19.4 4.6' stroke='" + orange + "' stroke-width='2.7' stroke-linecap='round'/>"
                + "<polygon points='21,3 14.4,3.4 20.6,9.6' fill='" + orange + "'/>"

        // ═══════════════════════ 4. 方向与基础控件 ═══════════════════════
        case "chevron-left":
            return "<path d='M15.4 5.2A1.4 1.4 0 0 1 16.4 7.6L11.8 12L16.4 16.4A1.4 1.4 0 0 1 14.4 18.4L8.6 13A1.4 1.4 0 0 1 8.6 11L14.4 5.6A1.4 1.4 0 0 1 15.4 5.2Z' fill='" + blue + "'/>"

        case "chevron-right":
            return "<path d='M8.6 5.2A1.4 1.4 0 0 1 9.6 5.6L15.4 11A1.4 1.4 0 0 1 15.4 13L9.6 18.4A1.4 1.4 0 0 1 7.6 16.4L12.2 12L7.6 7.6A1.4 1.4 0 0 1 8.6 5.2Z' fill='" + blue + "'/>"

        case "chevron-down":
            return "<path d='M5.6 8.6A1.4 1.4 0 0 1 7.6 7.6L12 12.2L16.4 7.6A1.4 1.4 0 0 1 18.4 9.6L13 15.4A1.4 1.4 0 0 1 11 15.4L5.6 9.6A1.4 1.4 0 0 1 5.6 8.6Z' fill='" + blue + "'/>"

        case "arrow-left":
            return "<rect x='9.5' y='10.3' width='11' height='3.4' rx='1.7' fill='" + blueL + "'/>"
                + "<path d='M12.2 5.4A1.3 1.3 0 0 1 13.8 6.4V17.6A1.3 1.3 0 0 1 11.6 18.5L4.4 13A1.3 1.3 0 0 1 4.4 11L11.6 5.5A1.3 1.3 0 0 1 12.2 5.4Z' fill='" + blue + "'/>"

        case "arrow-right":
            return "<rect x='3.5' y='10.3' width='11' height='3.4' rx='1.7' fill='" + blueL + "'/>"
                + "<path d='M11.8 5.4A1.3 1.3 0 0 1 12.4 5.5L19.6 11A1.3 1.3 0 0 1 19.6 13L12.4 18.5A1.3 1.3 0 0 1 10.2 17.6V6.4A1.3 1.3 0 0 1 11.8 5.4Z' fill='" + blue + "'/>"

        case "plus":
            return "<rect x='10.3' y='4' width='3.4' height='16' rx='1.7' fill='" + green + "'/>"
                + "<rect x='4' y='10.3' width='16' height='3.4' rx='1.7' fill='" + green + "'/>"
                + "<rect x='10.3' y='10.3' width='3.4' height='3.4' rx='0.8' fill='" + greenL + "' fill-opacity='0.55'/>"

        case "minus":
            return "<rect x='4' y='10.3' width='16' height='3.4' rx='1.7' fill='" + orange + "'/>"

        case "close":
            return "<path d='M6 6L18 18M18 6L6 18' stroke='" + red + "' stroke-width='3.2' stroke-linecap='round'/>"

        case "check":
            return "<path d='M4.8 12.3L9.8 17.3L19.2 6.8' fill='none' stroke='" + green + "' stroke-width='3.2' stroke-linecap='round' stroke-linejoin='round'/>"

        case "circle":
            return "<circle cx='12' cy='12' r='8.2' fill='" + indigoL + "' fill-opacity='0.35' stroke='" + indigo + "' stroke-width='2.6'/>"

        case "circle-dot":
            return "<circle cx='12' cy='12' r='8.2' fill='" + blueS + "' stroke='" + blue + "' stroke-width='2.4'/>"
                + "<circle cx='12' cy='12' r='3.6' fill='" + blue + "'/>"

        case "more-horizontal":
            return "<circle cx='5.6' cy='12' r='2.3' fill='" + blue + "'/>"
                + "<circle cx='12' cy='12' r='2.3' fill='" + indigo + "'/>"
                + "<circle cx='18.4' cy='12' r='2.3' fill='" + violet + "'/>"

        // ═══════════════════════ 5. 搜索、筛选与排序 ═══════════════════════
        case "search":
            return "<path d='M15.4 15.4L20.4 20.4' stroke='" + blueD + "' stroke-width='3.2' stroke-linecap='round'/>"
                + "<circle cx='10.6' cy='10.6' r='7.4' fill='" + cyan + "'/>"
                + "<circle cx='10.6' cy='10.6' r='4.7' fill='" + cyanL + "'/>"
                + "<path d='M8.1 9.5A3.2 3.2 0 0 1 11.4 7.4' fill='none' stroke='" + hi + "' stroke-width='1.5' stroke-linecap='round'/>"

        case "image-search":
            return "<rect x='2.5' y='3.5' width='14.5' height='13.5' rx='2.6' fill='" + blue + "'/>"
                + "<circle cx='7.2' cy='7.8' r='1.7' fill='" + amberL + "'/>"
                + "<path d='M3.8 15.4L8.2 10.6L11.4 13.5L13.8 11L16 15.4Z' fill='" + green + "'/>"
                + "<path d='M18.6 18.6L21.5 21.5' stroke='" + violetD + "' stroke-width='2.6' stroke-linecap='round'/>"
                + "<circle cx='16.3' cy='16.3' r='4.1' fill='" + violet + "'/>"
                + "<circle cx='16.3' cy='16.3' r='2.2' fill='" + violetL + "'/>"

        case "pinterest":
            return "<circle cx='12' cy='12' r='9.6' fill='" + (isDark ? "#F43F5E" : "#E60023") + "'/>"
                + "<path d='M12.3 6.2C9.2 6.2 7.4 8.2 7.4 10.6C7.4 11.8 8 12.8 8.9 13.2C9.1 13.3 9.3 13.2 9.4 12.9L9.6 12.1C9.7 11.8 9.6 11.7 9.4 11.5C9.1 11.1 8.9 10.6 8.9 9.9C8.9 8.3 10.2 7.2 12.1 7.2C13.8 7.2 14.8 8.2 14.8 9.7C14.8 11.6 13.8 13.1 12.5 13.1C11.8 13.1 11.3 12.5 11.5 11.8L12.1 9.5C12.2 9 12 8.6 11.5 8.6C10.9 8.6 10.4 9.2 10.4 10C10.4 10.5 10.6 10.9 10.6 10.9L9.4 16.1C9.2 17 9.3 18 9.4 18.4C9.4 18.5 9.6 18.5 9.7 18.4C9.9 18.1 10.6 17.1 10.9 16.1L11.4 14.2C11.8 14.7 12.5 15 13.2 15C15.5 15 17 12.9 17 10.1C17 7.8 15.1 6.2 12.3 6.2Z' fill='" + hi + "'/>"

        case "filter":
            return "<path d='M3.2 4.6A1.3 1.3 0 0 1 4.4 3.4H19.6A1.3 1.3 0 0 1 20.6 5.5L14.5 12.8V18.4A1.2 1.2 0 0 1 13.8 19.5L10.7 21A1 1 0 0 1 9.5 20.1V12.8L3.4 5.5A1.3 1.3 0 0 1 3.2 4.6Z' fill='" + violet + "'/>"
                + "<rect x='4.4' y='3.6' width='15.2' height='2.2' rx='1.1' fill='" + violetL + "'/>"

        case "sort-desc":
            return "<rect x='3.2' y='4.5' width='10' height='2.8' rx='1.4' fill='" + blue + "'/>"
                + "<rect x='3.2' y='10.6' width='7.6' height='2.8' rx='1.4' fill='" + blueL + "'/>"
                + "<rect x='3.2' y='16.7' width='5.2' height='2.8' rx='1.4' fill='" + cyan + "'/>"
                + "<rect x='15.7' y='4.4' width='2.8' height='11' rx='1.4' fill='" + orange + "'/>"
                + "<polygon points='17.1,20.4 12.8,14.8 21.4,14.8' fill='" + orange + "'/>"

        case "sort-asc":
            return "<rect x='3.2' y='4.5' width='5.2' height='2.8' rx='1.4' fill='" + cyan + "'/>"
                + "<rect x='3.2' y='10.6' width='7.6' height='2.8' rx='1.4' fill='" + blueL + "'/>"
                + "<rect x='3.2' y='16.7' width='10' height='2.8' rx='1.4' fill='" + blue + "'/>"
                + "<rect x='15.7' y='8.6' width='2.8' height='11' rx='1.4' fill='" + green + "'/>"
                + "<polygon points='17.1,3.6 12.8,9.2 21.4,9.2' fill='" + green + "'/>"

        case "shuffle":
            return "<path d='M3.5 17H7.8L15.4 7H18.2' fill='none' stroke='" + cyan + "' stroke-width='2.6' stroke-linecap='round' stroke-linejoin='round'/>"
                + "<polygon points='21.4,7 16.8,3.6 16.8,10.4' fill='" + cyan + "'/>"
                + "<path d='M3.5 7H7.8L15.4 17H18.2' fill='none' stroke='" + violet + "' stroke-width='2.6' stroke-linecap='round' stroke-linejoin='round'/>"
                + "<polygon points='21.4,17 16.8,13.6 16.8,20.4' fill='" + violet + "'/>"

        case "locate":
            return "<rect x='10.9' y='2' width='2.2' height='4.2' rx='1.1' fill='" + cyanD + "'/>"
                + "<rect x='10.9' y='17.8' width='2.2' height='4.2' rx='1.1' fill='" + cyanD + "'/>"
                + "<rect x='2' y='10.9' width='4.2' height='2.2' rx='1.1' fill='" + cyanD + "'/>"
                + "<rect x='17.8' y='10.9' width='4.2' height='2.2' rx='1.1' fill='" + cyanD + "'/>"
                + "<circle cx='12' cy='12' r='6.5' fill='" + cyan + "'/>"
                + "<circle cx='12' cy='12' r='4' fill='" + hi + "'/>"
                + "<circle cx='12' cy='12' r='2.3' fill='" + orange + "'/>"

        case "duplicates":
            return "<rect x='8.5' y='3.2' width='12' height='14.4' rx='2.6' fill='" + violet + "'/>"
                + "<rect x='3.5' y='6.4' width='12' height='14.4' rx='2.6' fill='" + pink + "'/>"
                + "<rect x='6.1' y='10' width='6.8' height='2' rx='1' fill='" + hi + "' fill-opacity='0.88'/>"
                + "<rect x='6.1' y='13.8' width='4.8' height='2' rx='1' fill='" + pinkL + "'/>"

        // ═══════════════════════ 6. 编辑、变换与操作 ═══════════════════════
        case "edit":
            return "<path d='M14.7 4.1L19.9 9.3L9.3 19.9L4.1 14.7Z' fill='" + amber + "'/>"
                + "<path d='M16.1 2.7A1.8 1.8 0 0 1 18.6 2.7L21.3 5.4A1.8 1.8 0 0 1 21.3 7.9L19.6 9.6L14.4 4.4Z' fill='" + pink + "'/>"
                + "<path d='M13.5 5.3L18.7 10.5L17.4 11.8L12.2 6.6Z' fill='" + slateL + "'/>"
                + "<path d='M4.1 14.7L9.3 19.9L3.5 21.3A0.7 0.7 0 0 1 2.7 20.5Z' fill='" + slateD + "'/>"

        case "copy":
            return "<rect x='3.2' y='3.2' width='11.8' height='13.2' rx='2.4' fill='" + indigo + "'/>"
                + "<rect x='8.8' y='7.6' width='12' height='13.2' rx='2.4' fill='" + blue + "'/>"
                + "<rect x='11.4' y='11.2' width='6.8' height='1.8' rx='0.9' fill='" + hi + "' fill-opacity='0.9'/>"
                + "<rect x='11.4' y='14.8' width='5' height='1.8' rx='0.9' fill='" + blueL + "'/>"

        case "clipboard":
            return "<rect x='4' y='4.6' width='16' height='16.8' rx='2.8' fill='" + amber + "'/>"
                + "<rect x='6.3' y='7.4' width='11.4' height='11.6' rx='1.5' fill='" + hi + "'/>"
                + "<rect x='8.2' y='2.4' width='7.6' height='4.4' rx='1.5' fill='" + slate + "'/>"
                + "<rect x='8.4' y='10.6' width='7.2' height='1.7' rx='0.85' fill='" + blue + "'/>"
                + "<rect x='8.4' y='14' width='5.2' height='1.7' rx='0.85' fill='" + slateL + "'/>"

        case "download":
            return "<rect x='10.4' y='3' width='3.2' height='9.8' rx='1.6' fill='" + green + "'/>"
                + "<polygon points='12,16.4 6.4,10.6 17.6,10.6' fill='" + green + "'/>"
                + "<rect x='3.5' y='17.8' width='17' height='3.2' rx='1.6' fill='" + blue + "'/>"

        case "import":
            return "<path d='M3.2 13.8H6.8V17.4H17.2V13.8H20.8V18.2A2.6 2.6 0 0 1 18.2 20.8H5.8A2.6 2.6 0 0 1 3.2 18.2Z' fill='" + blue + "'/>"
                + "<rect x='10.4' y='3' width='3.2' height='8.8' rx='1.6' fill='" + green + "'/>"
                + "<polygon points='12,15.6 6.8,10.2 17.2,10.2' fill='" + green + "'/>"

        case "export":
            return "<path d='M3.2 13.8H6.8V17.4H17.2V13.8H20.8V18.2A2.6 2.6 0 0 1 18.2 20.8H5.8A2.6 2.6 0 0 1 3.2 18.2Z' fill='" + blue + "'/>"
                + "<rect x='10.4' y='7.4' width='3.2' height='8.4' rx='1.6' fill='" + orange + "'/>"
                + "<polygon points='12,3.2 6.8,8.8 17.2,8.8' fill='" + orange + "'/>"

        case "package":
            return "<polygon points='12,2.6 20.6,7.4 12,12.2 3.4,7.4' fill='" + amberL + "'/>"
                + "<polygon points='3.4,7.4 12,12.2 12,21.4 3.4,16.6' fill='" + amber + "'/>"
                + "<polygon points='20.6,7.4 12,12.2 12,21.4 20.6,16.6' fill='" + orange + "'/>"
                + "<polygon points='7.4,5.1 16,9.9 14.3,10.9 5.7,6.1' fill='" + cyan + "'/>"

        case "sync":
            return "<rect x='5.8' y='7.6' width='2.8' height='12.2' rx='1.4' fill='" + green + "'/>"
                + "<polygon points='7.2,3.4 2.8,8.8 11.6,8.8' fill='" + green + "'/>"
                + "<rect x='15.4' y='4.2' width='2.8' height='12.2' rx='1.4' fill='" + blue + "'/>"
                + "<polygon points='16.8,20.6 12.4,15.2 21.2,15.2' fill='" + blue + "'/>"

        case "swap":
            return "<rect x='3.4' y='6.4' width='12.4' height='2.8' rx='1.4' fill='" + blue + "'/>"
                + "<polygon points='20.6,7.8 15,3.4 15,12.2' fill='" + blue + "'/>"
                + "<rect x='8.2' y='14.8' width='12.4' height='2.8' rx='1.4' fill='" + orange + "'/>"
                + "<polygon points='3.4,16.2 9,11.8 9,20.6' fill='" + orange + "'/>"

        case "refresh":
            return "<path d='M19.8 12A7.8 7.8 0 1 1 17.1 6.1' fill='none' stroke='" + cyan + "' stroke-width='2.9' stroke-linecap='round'/>"
                + "<polygon points='20.8,9.8 14.2,9.4 20.4,3.4' fill='" + cyanD + "'/>"

        case "rotate-cw":
            return "<path d='M19.8 12A7.8 7.8 0 1 1 17.1 6.1' fill='none' stroke='" + blue + "' stroke-width='2.9' stroke-linecap='round'/>"
                + "<polygon points='20.8,9.8 14.2,9.4 20.4,3.4' fill='" + blueD + "'/>"

        case "rotate-ccw":
            return "<path d='M4.2 12A7.8 7.8 0 1 0 6.9 6.1' fill='none' stroke='" + indigo + "' stroke-width='2.9' stroke-linecap='round'/>"
                + "<polygon points='3.2,9.8 9.8,9.4 3.6,3.4' fill='" + indigoD + "'/>"

        case "flip-h":
            return "<rect x='11' y='3' width='2' height='18' rx='1' fill='" + slate + "'/>"
                + "<polygon points='9.2,5.6 2.8,12 9.2,18.4' fill='" + blue + "'/>"
                + "<polygon points='14.8,5.6 21.2,12 14.8,18.4' fill='" + orange + "'/>"

        case "flip-v":
            return "<rect x='3' y='11' width='18' height='2' rx='1' fill='" + slate + "'/>"
                + "<polygon points='5.6,9.2 12,2.8 18.4,9.2' fill='" + blue + "'/>"
                + "<polygon points='5.6,14.8 12,21.2 18.4,14.8' fill='" + orange + "'/>"

        case "crop":
            return "<rect x='7' y='7' width='10' height='10' rx='1.5' fill='" + amberL + "' fill-opacity='0.35'/>"
                + "<path d='M7 3.2V17H20.8' fill='none' stroke='" + blue + "' stroke-width='2.7' stroke-linecap='round' stroke-linejoin='round'/>"
                + "<path d='M3.2 7H17V20.8' fill='none' stroke='" + amber + "' stroke-width='2.7' stroke-linecap='round' stroke-linejoin='round'/>"

        case "crop-off":
            return "<path d='M7 9.5V17H14.5' fill='none' stroke='" + slate + "' stroke-width='2.5' stroke-linecap='round' stroke-linejoin='round'/>"
                + "<path d='M9.5 7H17V14.5' fill='none' stroke='" + slateL + "' stroke-width='2.5' stroke-linecap='round' stroke-linejoin='round'/>"
                + "<path d='M3.8 3.8L20.2 20.2' stroke='" + red + "' stroke-width='2.7' stroke-linecap='round'/>"

        case "size-1to1":
            return "<rect x='2.5' y='4.2' width='19' height='15.6' rx='3.2' fill='" + indigo + "'/>"
                + "<path d='M5.6 9.4L7.7 7.4V16.6' fill='none' stroke='" + hi + "' stroke-width='2.1' stroke-linecap='round' stroke-linejoin='round'/>"
                + "<circle cx='12' cy='9.8' r='1.25' fill='" + amberL + "'/>"
                + "<circle cx='12' cy='14.2' r='1.25' fill='" + amberL + "'/>"
                + "<path d='M15.8 9.4L17.9 7.4V16.6' fill='none' stroke='" + hi + "' stroke-width='2.1' stroke-linecap='round' stroke-linejoin='round'/>"

        case "undo":
            return "<path d='M7.5 9H14.8A5.2 5.2 0 0 1 14.8 19.4H9.6' fill='none' stroke='" + orange + "' stroke-width='2.8' stroke-linecap='round'/>"
                + "<polygon points='3.4,9 9.8,4.2 9.8,13.8' fill='" + orangeD + "'/>"

        case "redo":
            return "<path d='M16.5 9H9.2A5.2 5.2 0 0 0 9.2 19.4H14.4' fill='none' stroke='" + blue + "' stroke-width='2.8' stroke-linecap='round'/>"
                + "<polygon points='20.6,9 14.2,4.2 14.2,13.8' fill='" + blueD + "'/>"

        case "pin":
            return "<rect x='11' y='13.6' width='2' height='7.6' rx='1' fill='" + slate + "'/>"
                + "<path d='M7.4 3.4H16.6A1.4 1.4 0 0 1 18 4.8V5.6A1.4 1.4 0 0 1 16.6 7H15.6L16.2 10.6L18.8 13A1.2 1.2 0 0 1 18 15H6A1.2 1.2 0 0 1 5.2 13L7.8 10.6L8.4 7H7.4A1.4 1.4 0 0 1 6 5.6V4.8A1.4 1.4 0 0 1 7.4 3.4Z' fill='" + red + "'/>"
                + "<rect x='8.4' y='5.1' width='7.2' height='1.6' rx='0.8' fill='" + redL + "' fill-opacity='0.65'/>"

        case "lock":
            return "<path d='M8 11.2V8A4 4 0 0 1 16 8V11.2' fill='none' stroke='" + slate + "' stroke-width='2.6' stroke-linecap='round'/>"
                + "<rect x='4.4' y='10.2' width='15.2' height='10.8' rx='2.8' fill='" + amber + "'/>"
                + "<circle cx='12' cy='14.6' r='1.7' fill='" + amberD + "'/>"
                + "<rect x='11.2' y='15.4' width='1.6' height='3' rx='0.8' fill='" + amberD + "'/>"

        case "unlock":
            return "<path d='M8 11.2V7.8A4 4 0 0 1 15.6 6.1' fill='none' stroke='" + slate + "' stroke-width='2.6' stroke-linecap='round'/>"
                + "<rect x='4.4' y='10.2' width='15.2' height='10.8' rx='2.8' fill='" + green + "'/>"
                + "<circle cx='12' cy='14.6' r='1.7' fill='" + hi + "'/>"
                + "<rect x='11.2' y='15.4' width='1.6' height='3' rx='0.8' fill='" + hi + "'/>"

        case "select-all":
            return "<path d='M4 8.2V5.4A1.4 1.4 0 0 1 5.4 4H8.2M15.8 4H18.6A1.4 1.4 0 0 1 20 5.4V8.2M20 15.8V18.6A1.4 1.4 0 0 1 18.6 20H15.8M8.2 20H5.4A1.4 1.4 0 0 1 4 18.6V15.8' fill='none' stroke='" + blue + "' stroke-width='2.5' stroke-linecap='round'/>"
                + "<rect x='7.5' y='7.5' width='9' height='9' rx='2' fill='" + indigo + "'/>"
                + "<rect x='9.8' y='9.8' width='4.4' height='4.4' rx='1' fill='" + cyanL + "'/>"

        case "ungroup":
            return "<rect x='3.2' y='3.2' width='8.6' height='8.6' rx='2.2' fill='" + blue + "'/>"
                + "<rect x='12.2' y='12.2' width='8.6' height='8.6' rx='2.2' fill='" + orange + "'/>"
                + "<path d='M14.5 4.8H18.2A1.2 1.2 0 0 1 19.4 6V9.7M9.5 19.2H5.8A1.2 1.2 0 0 1 4.6 18V14.3' fill='none' stroke='" + slate + "' stroke-width='2.2' stroke-linecap='round'/>"

        case "type":
            return "<rect x='3.6' y='4' width='16.8' height='3.8' rx='1.8' fill='" + blue + "'/>"
                + "<rect x='10.1' y='6.4' width='3.8' height='12.4' rx='1.2' fill='" + indigo + "'/>"
                + "<rect x='7.8' y='17.2' width='8.4' height='3' rx='1.5' fill='" + indigoD + "'/>"

        // ═══════════════════════ 7. 媒体、播放与信息 ═══════════════════════
        case "play":
            return "<path d='M6.4 4.8A1.6 1.6 0 0 1 8.8 3.4L19.6 10.6A1.6 1.6 0 0 1 19.6 13.4L8.8 20.6A1.6 1.6 0 0 1 6.4 19.2Z' fill='" + green + "'/>"
                + "<path d='M8.4 6.6L16.8 12L8.4 12Z' fill='" + greenL + "' fill-opacity='0.45'/>"

        case "pause":
            return "<rect x='5.5' y='4' width='5' height='16' rx='2' fill='" + orange + "'/>"
                + "<rect x='13.5' y='4' width='5' height='16' rx='2' fill='" + amber + "'/>"

        case "step-back":
            return "<rect x='4.8' y='4.6' width='3' height='14.8' rx='1.5' fill='" + blueD + "'/>"
                + "<path d='M19.2 5.4A1.4 1.4 0 0 0 17 4.2L9.2 10.6A1.7 1.7 0 0 0 9.2 13.4L17 19.8A1.4 1.4 0 0 0 19.2 18.6Z' fill='" + blue + "'/>"

        case "step-forward":
            return "<path d='M4.8 5.4A1.4 1.4 0 0 1 7 4.2L14.8 10.6A1.7 1.7 0 0 1 14.8 13.4L7 19.8A1.4 1.4 0 0 1 4.8 18.6Z' fill='" + blue + "'/>"
                + "<rect x='16.2' y='4.6' width='3' height='14.8' rx='1.5' fill='" + blueD + "'/>"

        case "volume":
            return "<path d='M3.8 9.2H7.8L12.8 5.2A1.2 1.2 0 0 1 14.7 6.1V17.9A1.2 1.2 0 0 1 12.8 18.8L7.8 14.8H3.8A1.3 1.3 0 0 1 2.5 13.5V10.5A1.3 1.3 0 0 1 3.8 9.2Z' fill='" + cyan + "'/>"
                + "<path d='M16.8 8.8A4.4 4.4 0 0 1 16.8 15.2' fill='none' stroke='" + blue + "' stroke-width='2.3' stroke-linecap='round'/>"
                + "<path d='M19.4 6.4A7.6 7.6 0 0 1 19.4 17.6' fill='none' stroke='" + blueL + "' stroke-width='2.3' stroke-linecap='round'/>"

        case "volume-mute":
            return "<path d='M3.8 9.2H7.8L12.8 5.2A1.2 1.2 0 0 1 14.7 6.1V17.9A1.2 1.2 0 0 1 12.8 18.8L7.8 14.8H3.8A1.3 1.3 0 0 1 2.5 13.5V10.5A1.3 1.3 0 0 1 3.8 9.2Z' fill='" + slate + "'/>"
                + "<path d='M16.4 9.2L21.2 14.8M21.2 9.2L16.4 14.8' stroke='" + red + "' stroke-width='2.5' stroke-linecap='round'/>"

        case "repeat":
            return "<path d='M4 11.2V9.4A3.2 3.2 0 0 1 7.2 6.2H18.4' fill='none' stroke='" + green + "' stroke-width='2.6' stroke-linecap='round'/>"
                + "<polygon points='21.4,6.2 16.6,2.8 16.6,9.6' fill='" + green + "'/>"
                + "<path d='M20 12.8V14.6A3.2 3.2 0 0 1 16.8 17.8H5.6' fill='none' stroke='" + cyan + "' stroke-width='2.6' stroke-linecap='round'/>"
                + "<polygon points='2.6,17.8 7.4,14.4 7.4,21.2' fill='" + cyan + "'/>"

        case "camera":
            return "<path d='M4.8 6.8H8.2L9.7 4.4A1.5 1.5 0 0 1 11 3.7H13A1.5 1.5 0 0 1 14.3 4.4L15.8 6.8H19.2A2.3 2.3 0 0 1 21.5 9.1V17.4A2.3 2.3 0 0 1 19.2 19.7H4.8A2.3 2.3 0 0 1 2.5 17.4V9.1A2.3 2.3 0 0 1 4.8 6.8Z' fill='" + indigo + "'/>"
                + "<circle cx='12' cy='13.1' r='4.2' fill='" + hi + "' fill-opacity='0.9'/>"
                + "<circle cx='12' cy='13.1' r='2.4' fill='" + cyan + "'/>"
                + "<circle cx='17.8' cy='9.6' r='1.1' fill='" + amber + "'/>"

        case "video":
            return "<rect x='2.5' y='5' width='14' height='14' rx='3' fill='" + indigo + "'/>"
                + "<path d='M16.5 9.6L20.6 7.1A1.1 1.1 0 0 1 22.2 8V16A1.1 1.1 0 0 1 20.6 16.9L16.5 14.4Z' fill='" + blue + "'/>"
                + "<polygon points='8,9.2 13,12 8,14.8' fill='" + hi + "'/>"

        case "filmstrip":
            return "<rect x='2.5' y='4.2' width='19' height='15.6' rx='2.8' fill='" + indigo + "'/>"
                + "<rect x='4.6' y='6.2' width='14.8' height='6.6' rx='1.4' fill='" + blueL + "'/>"
                + "<rect x='4.6' y='14.2' width='4.2' height='3.6' rx='1' fill='" + amber + "'/>"
                + "<rect x='9.9' y='14.2' width='4.2' height='3.6' rx='1' fill='" + orange + "'/>"
                + "<rect x='15.2' y='14.2' width='4.2' height='3.6' rx='1' fill='" + green + "'/>"

        case "info":
            return "<circle cx='12' cy='12' r='9.4' fill='" + blue + "'/>"
                + "<circle cx='12' cy='7.8' r='1.5' fill='" + hi + "'/>"
                + "<rect x='10.75' y='10.7' width='2.5' height='6.4' rx='1.25' fill='" + hi + "'/>"

        case "chart":
            return "<rect x='3.2' y='12.6' width='3.6' height='7.8' rx='1.4' fill='" + cyan + "'/>"
                + "<rect x='8.2' y='7.4' width='3.6' height='13' rx='1.4' fill='" + blue + "'/>"
                + "<rect x='13.2' y='10.4' width='3.6' height='10' rx='1.4' fill='" + green + "'/>"
                + "<rect x='18.2' y='4' width='3.6' height='16.4' rx='1.4' fill='" + amber + "'/>"

        case "zap":
            return "<path d='M13.6 2.4L4.2 13.6H11.4L10.2 21.6L19.8 10.4H12.6Z' fill='" + amber + "'/>"
                + "<path d='M12.6 10.4H19.8L10.2 21.6L11.4 13.6Z' fill='" + orange + "' fill-opacity='0.6'/>"

        // ═══════════════════════ 8. 图层、对齐与白板工具 ═══════════════════════
        case "layers":
            return "<path d='M3.4 16.4L12 21L20.6 16.4L18.2 15L12 18.3L5.8 15Z' fill='" + indigo + "'/>"
                + "<path d='M3.4 12.2L12 16.8L20.6 12.2L18.2 10.8L12 14.1L5.8 10.8Z' fill='" + blue + "'/>"
                + "<polygon points='12,3 20.6,7.8 12,12.6 3.4,7.8' fill='" + cyan + "'/>"

        case "layer-top":
            return "<rect x='4' y='3.6' width='16' height='3' rx='1.5' fill='" + orange + "'/>"
                + "<rect x='10.5' y='11.8' width='3' height='8.6' rx='1.5' fill='" + blue + "'/>"
                + "<polygon points='12,7.6 6.8,13.4 17.2,13.4' fill='" + blue + "'/>"

        case "layer-up":
            return "<rect x='10.3' y='10.2' width='3.4' height='10' rx='1.7' fill='" + blueL + "'/>"
                + "<polygon points='12,3.8 5.6,11.6 18.4,11.6' fill='" + blue + "'/>"

        case "layer-down":
            return "<rect x='10.3' y='3.8' width='3.4' height='10' rx='1.7' fill='" + indigoL + "'/>"
                + "<polygon points='12,20.2 5.6,12.4 18.4,12.4' fill='" + indigo + "'/>"

        case "layer-bottom":
            return "<rect x='4' y='17.4' width='16' height='3' rx='1.5' fill='" + orange + "'/>"
                + "<rect x='10.5' y='3.6' width='3' height='8.6' rx='1.5' fill='" + indigo + "'/>"
                + "<polygon points='12,16.4 6.8,10.6 17.2,10.6' fill='" + indigo + "'/>"

        case "align-left":
            return "<rect x='3.2' y='3.5' width='2.6' height='17' rx='1.3' fill='" + orange + "'/>"
                + "<rect x='7.8' y='5.6' width='13' height='5' rx='1.6' fill='" + blue + "'/>"
                + "<rect x='7.8' y='13.4' width='8.8' height='5' rx='1.6' fill='" + cyan + "'/>"

        case "align-center-h":
            return "<rect x='10.7' y='3' width='2.6' height='18' rx='1.3' fill='" + orange + "'/>"
                + "<rect x='4' y='5.6' width='16' height='5' rx='1.6' fill='" + blue + "'/>"
                + "<rect x='6.5' y='13.4' width='11' height='5' rx='1.6' fill='" + cyan + "'/>"

        case "align-right":
            return "<rect x='18.2' y='3.5' width='2.6' height='17' rx='1.3' fill='" + orange + "'/>"
                + "<rect x='3.2' y='5.6' width='13' height='5' rx='1.6' fill='" + blue + "'/>"
                + "<rect x='7.4' y='13.4' width='8.8' height='5' rx='1.6' fill='" + cyan + "'/>"

        case "align-top":
            return "<rect x='3.5' y='3.2' width='17' height='2.6' rx='1.3' fill='" + orange + "'/>"
                + "<rect x='5.6' y='7.8' width='5' height='13' rx='1.6' fill='" + blue + "'/>"
                + "<rect x='13.4' y='7.8' width='5' height='8.8' rx='1.6' fill='" + cyan + "'/>"

        case "align-center-v":
            return "<rect x='3' y='10.7' width='18' height='2.6' rx='1.3' fill='" + orange + "'/>"
                + "<rect x='5.6' y='4' width='5' height='16' rx='1.6' fill='" + blue + "'/>"
                + "<rect x='13.4' y='6.5' width='5' height='11' rx='1.6' fill='" + cyan + "'/>"

        case "align-bottom":
            return "<rect x='3.5' y='18.2' width='17' height='2.6' rx='1.3' fill='" + orange + "'/>"
                + "<rect x='5.6' y='3.2' width='5' height='13' rx='1.6' fill='" + blue + "'/>"
                + "<rect x='13.4' y='7.4' width='5' height='8.8' rx='1.6' fill='" + cyan + "'/>"

        case "distribute-h":
            return "<rect x='3' y='3.5' width='2.6' height='17' rx='1.3' fill='" + orange + "'/>"
                + "<rect x='18.4' y='3.5' width='2.6' height='17' rx='1.3' fill='" + orange + "'/>"
                + "<rect x='8.4' y='6.2' width='7.2' height='11.6' rx='2' fill='" + blue + "'/>"

        case "distribute-v":
            return "<rect x='3.5' y='3' width='17' height='2.6' rx='1.3' fill='" + orange + "'/>"
                + "<rect x='3.5' y='18.4' width='17' height='2.6' rx='1.3' fill='" + orange + "'/>"
                + "<rect x='6.2' y='8.4' width='11.6' height='7.2' rx='2' fill='" + blue + "'/>"

        // ═══════════════════════ 9. 系统、插件与设置 ═══════════════════════
        case "settings":
            return "<path d='M10.1 2.5H13.9A1.5 1.5 0 0 1 15.4 3.8L15.7 5.4C16.3 5.7 16.9 6 17.4 6.4L19 5.9A1.5 1.5 0 0 1 20.8 6.6L22.1 8.8A1.5 1.5 0 0 1 21.7 10.7L20.4 11.7C20.5 12 20.5 12.3 20.4 12.6L21.7 13.6A1.5 1.5 0 0 1 22.1 15.5L20.8 17.7A1.5 1.5 0 0 1 19 18.4L17.4 17.9C16.9 18.3 16.3 18.6 15.7 18.9L15.4 20.5A1.5 1.5 0 0 1 13.9 21.8H10.1A1.5 1.5 0 0 1 8.6 20.5L8.3 18.9C7.7 18.6 7.1 18.3 6.6 17.9L5 18.4A1.5 1.5 0 0 1 3.2 17.7L1.9 15.5A1.5 1.5 0 0 1 2.3 13.6L3.6 12.6C3.5 12.3 3.5 12 3.6 11.7L2.3 10.7A1.5 1.5 0 0 1 1.9 8.8L3.2 6.6A1.5 1.5 0 0 1 5 5.9L6.6 6.4C7.1 6 7.7 5.7 8.3 5.4L8.6 3.8A1.5 1.5 0 0 1 10.1 2.5Z' fill='" + slate + "'/>"
                + "<circle cx='12' cy='12.1' r='4.7' fill='" + hi + "'/>"
                + "<circle cx='12' cy='12.1' r='2.8' fill='" + blue + "'/>"

        case "plugins":
            return "<path d='M4.8 7H8.2V5.2A2.2 2.2 0 0 1 12.6 5.2V7H15.6A2 2 0 0 1 17.6 9V11.8H19.4A2.2 2.2 0 0 1 19.4 16.2H17.6V19A2 2 0 0 1 15.6 21H12.4V19.3A2 2 0 0 0 8.4 19.3V21H4.8A2 2 0 0 1 2.8 19V16H4.5A2 2 0 0 0 4.5 12H2.8V9A2 2 0 0 1 4.8 7Z' fill='" + violet + "'/>"
                + "<circle cx='10.4' cy='5.2' r='1.3' fill='" + violetL + "'/>"
                + "<circle cx='19.3' cy='14' r='1.3' fill='" + cyanL + "'/>"

        case "puzzle":
            return "<path d='M4.8 7H8.2V5.2A2.2 2.2 0 0 1 12.6 5.2V7H15.6A2 2 0 0 1 17.6 9V11.8H19.4A2.2 2.2 0 0 1 19.4 16.2H17.6V19A2 2 0 0 1 15.6 21H12.4V19.3A2 2 0 0 0 8.4 19.3V21H4.8A2 2 0 0 1 2.8 19V16H4.5A2 2 0 0 0 4.5 12H2.8V9A2 2 0 0 1 4.8 7Z' fill='" + indigo + "'/>"
                + "<rect x='7.8' y='11.2' width='5.2' height='5.2' rx='1.5' fill='" + indigoL + "' fill-opacity='0.45'/>"

        case "cpu":
            return "<rect x='9' y='2.4' width='2' height='4' rx='1' fill='" + amber + "'/>"
                + "<rect x='13' y='2.4' width='2' height='4' rx='1' fill='" + amber + "'/>"
                + "<rect x='9' y='17.6' width='2' height='4' rx='1' fill='" + amber + "'/>"
                + "<rect x='13' y='17.6' width='2' height='4' rx='1' fill='" + amber + "'/>"
                + "<rect x='2.4' y='9' width='4' height='2' rx='1' fill='" + amber + "'/>"
                + "<rect x='2.4' y='13' width='4' height='2' rx='1' fill='" + amber + "'/>"
                + "<rect x='17.6' y='9' width='4' height='2' rx='1' fill='" + amber + "'/>"
                + "<rect x='17.6' y='13' width='4' height='2' rx='1' fill='" + amber + "'/>"
                + "<rect x='5.8' y='5.8' width='12.4' height='12.4' rx='2.6' fill='" + indigo + "'/>"
                + "<rect x='9' y='9' width='6' height='6' rx='1.3' fill='" + cyan + "'/>"

        case "code":
            return "<path d='M8.4 7.4L3.4 12L8.4 16.6' fill='none' stroke='" + blue + "' stroke-width='2.7' stroke-linecap='round' stroke-linejoin='round'/>"
                + "<path d='M15.6 7.4L20.6 12L15.6 16.6' fill='none' stroke='" + green + "' stroke-width='2.7' stroke-linecap='round' stroke-linejoin='round'/>"
                + "<path d='M13.8 4.8L10.2 19.2' stroke='" + orange + "' stroke-width='2.6' stroke-linecap='round'/>"

        case "command":
            return "<rect x='2.5' y='3.5' width='19' height='17' rx='3.2' fill='" + (isDark ? "#334155" : "#1E293B") + "'/>"
                + "<path d='M6.6 8.8L10.8 12L6.6 15.2' fill='none' stroke='" + green + "' stroke-width='2.5' stroke-linecap='round' stroke-linejoin='round'/>"
                + "<rect x='12.5' y='14' width='5.2' height='2.3' rx='1.15' fill='" + cyan + "'/>"

        case "keyboard":
            return "<rect x='2.5' y='5' width='19' height='14' rx='3' fill='" + slate + "'/>"
                + "<rect x='5.2' y='7.8' width='2.4' height='2.2' rx='0.7' fill='" + hi + "'/>"
                + "<rect x='8.9' y='7.8' width='2.4' height='2.2' rx='0.7' fill='" + hi + "'/>"
                + "<rect x='12.7' y='7.8' width='2.4' height='2.2' rx='0.7' fill='" + hi + "'/>"
                + "<rect x='16.4' y='7.8' width='2.4' height='2.2' rx='0.7' fill='" + amberL + "'/>"
                + "<rect x='5.2' y='11.2' width='2.4' height='2.2' rx='0.7' fill='" + hi + "'/>"
                + "<rect x='8.9' y='11.2' width='2.4' height='2.2' rx='0.7' fill='" + hi + "'/>"
                + "<rect x='12.7' y='11.2' width='2.4' height='2.2' rx='0.7' fill='" + hi + "'/>"
                + "<rect x='16.4' y='11.2' width='2.4' height='2.2' rx='0.7' fill='" + hi + "'/>"
                + "<rect x='7.2' y='14.6' width='9.6' height='2.2' rx='1' fill='" + blueL + "'/>"

        case "list":
            return "<circle cx='4.8' cy='6' r='2' fill='" + orange + "'/>"
                + "<circle cx='4.8' cy='12' r='2' fill='" + amber + "'/>"
                + "<circle cx='4.8' cy='18' r='2' fill='" + green + "'/>"
                + "<rect x='9.2' y='4.7' width='11.5' height='2.6' rx='1.3' fill='" + blue + "'/>"
                + "<rect x='9.2' y='10.7' width='11.5' height='2.6' rx='1.3' fill='" + blueL + "'/>"
                + "<rect x='9.2' y='16.7' width='11.5' height='2.6' rx='1.3' fill='" + indigo + "'/>"

        case "globe":
            return "<circle cx='12' cy='12' r='9.4' fill='" + blue + "'/>"
                + "<path d='M6.4 6.2C8.4 5.2 10.6 5.6 11.4 7.1C12 8.2 10.9 9.7 9.8 10.4C8.9 11 9.6 12.6 8.3 13.4C7.2 14.1 5.6 13.3 4.8 11.8C4 10.2 4.6 7.2 6.4 6.2Z' fill='" + green + "'/>"
                + "<path d='M13.6 7.6C15.4 6.8 17.8 7.8 18.8 9.8C19.6 11.4 18.8 13.9 17.2 15.2C15.8 16.4 14 16.1 13.4 14.6C12.9 13.2 14.2 11.9 13.8 10.5C13.4 9.3 12.5 8.1 13.6 7.6Z' fill='" + green + "'/>"
                + "<path d='M10.2 15.8C11.4 15.4 12.8 16.2 13 17.4C13.2 18.4 12.2 19.6 10.8 19.8C9.6 19.9 8.7 19 8.8 17.8C8.9 16.8 9.4 16.1 10.2 15.8Z' fill='" + greenL + "'/>"
                + "<ellipse cx='12' cy='12' rx='9.2' ry='3.3' fill='none' stroke='" + blueL + "' stroke-width='1.1' stroke-opacity='0.45'/>"

        default:
            return ""
        }
    }
}
