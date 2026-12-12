pragma ComponentBehavior: Bound

import QtQuick
import MiaoPic

/// 统一规范的 24×24 像素网格矢量 SVG 图标组件（16px 逻辑尺寸在 4K 150% 缩放下精准 1:1 映射 24×24 物理像素，杜绝模糊发虚）。
Item {
    id: iconRoot

    property string name: ""
    property int size: 16
    property color color: Theme.textSecondary
    readonly property real effectiveDpr: AppShellController.windowDpr > 0.25 ? AppShellController.windowDpr : 1.5

    implicitWidth: size
    implicitHeight: size
    width: size
    height: size

    function svgBody(iconName: string): string {
        const col = "#FFFFFF"
        const s = "fill='none' stroke='#FFFFFF' stroke-width='1.85' stroke-linecap='round' stroke-linejoin='round'"
        switch (iconName) {
        case "all":
            return "<rect x='3.5' y='3.5' width='7' height='7' rx='1.5' " + s + "/>"
                + "<rect x='13.5' y='3.5' width='7' height='7' rx='1.5' " + s + "/>"
                + "<rect x='3.5' y='13.5' width='7' height='7' rx='1.5' " + s + "/>"
                + "<rect x='13.5' y='13.5' width='7' height='7' rx='1.5' " + s + "/>"
        case "orphans":
            return "<path d='M5 4.2H19L21 13.2V17.8A2 2 0 0 1 19 19.8H5A2 2 0 0 1 3 17.8V13.2Z' " + s + "/>"
                + "<path d='M3.2 13.2H8.5L10 16.2H14L15.5 13.2H20.8' " + s + "/>"
        case "tag":
        case "untagged":
            return "<path d='M3.5 12.2V5.2A1.7 1.7 0 0 1 5.2 3.5H12.2L20.2 11.5A1.7 1.7 0 0 1 20.2 13.9L13.9 20.2A1.7 1.7 0 0 1 11.5 20.2Z' " + s + "/>"
                + "<circle cx='8.3' cy='8.3' r='1.35' fill='" + col + "'/>"
        case "trash":
            return "<path d='M4 6.5H20' " + s + "/>"
                + "<path d='M9 6.5V4.5A1.2 1.2 0 0 1 10.2 3.3H13.8A1.2 1.2 0 0 1 15 4.5V6.5' " + s + "/>"
                + "<path d='M6 6.5L7 19A1.8 1.8 0 0 0 8.8 20.7H15.2A1.8 1.8 0 0 0 17 19L18 6.5' " + s + "/>"
                + "<path d='M10 10.5V16.5M14 10.5V16.5' " + s + "/>"
        case "board":
            return "<rect x='3' y='4' width='18' height='16' rx='2.2' " + s + "/>"
                + "<rect x='6.2' y='7' width='4.8' height='6.5' rx='0.9' " + s + "/>"
                + "<rect x='13.5' y='7' width='4.3' height='3.8' rx='0.9' " + s + "/>"
                + "<rect x='13.5' y='13.2' width='4.3' height='3.8' rx='0.9' " + s + "/>"
        case "board-item":
            return "<rect x='3' y='5' width='18' height='14' rx='2.6' " + s + "/>"
        case "folder":
            return "<path d='M3 6.5A1.8 1.8 0 0 1 4.8 4.7H9.4L11.4 7H19.2A1.8 1.8 0 0 1 21 8.8V17.7A1.8 1.8 0 0 1 19.2 19.5H4.8A1.8 1.8 0 0 1 3 17.7Z' " + s + "/>"
        case "folder-open":
            return "<path d='M3 6.5A1.8 1.8 0 0 1 4.8 4.7H9.2L11.2 6.9H18.7A1.6 1.6 0 0 1 20.3 8.5V10.3H5.7L3.3 18.4Z' " + s + "/>"
                + "<path d='M3.3 18.5L5.6 10.3H21L18.9 18.5A1.5 1.5 0 0 1 17.4 19.6H4.7A1.4 1.4 0 0 1 3.3 18.5Z' " + s + "/>"
        case "chevron-right":
            return "<path d='M9 6L15 12L9 18' fill='none' stroke='" + col + "' stroke-width='2.25' stroke-linecap='round' stroke-linejoin='round'/>"
        case "chevron-down":
            return "<path d='M6 9L12 15L18 9' fill='none' stroke='" + col + "' stroke-width='2.25' stroke-linecap='round' stroke-linejoin='round'/>"
        case "chevron-up":
            return "<path d='M6 15L12 9L18 15' fill='none' stroke='" + col + "' stroke-width='2.25' stroke-linecap='round' stroke-linejoin='round'/>"
        case "smart":
            return "<path d='M12 3L14.4 9.6L21 12L14.4 14.4L12 21L9.6 14.4L3 12L9.6 9.6Z' " + s + "/>"
        case "palette":
            return "<circle cx='12' cy='12' r='8.5' " + s + "/>"
                + "<circle cx='9' cy='9.5' r='1.25' fill='" + col + "'/>"
                + "<circle cx='14.6' cy='8.8' r='1.25' fill='" + col + "'/>"
                + "<circle cx='16' cy='13.5' r='1.25' fill='" + col + "'/>"
                + "<circle cx='9.3' cy='15.2' r='1.25' fill='" + col + "'/>"
        case "sun":
            return "<circle cx='12' cy='12' r='4.2' " + s + "/>"
                + "<path d='M12 2.8V5M12 19V21.2M2.8 12H5M19 12H21.2M5.5 5.5L7.1 7.1M16.9 16.9L18.5 18.5M18.5 5.5L16.9 7.1M7.1 16.9L5.5 18.5' " + s + "/>"
        case "moon":
            return "<path d='M19.2 14.4A7.6 7.6 0 1 1 9.6 4.8A6 6 0 0 0 19.2 14.4Z' " + s + "/>"
        case "sidebar":
            return "<rect x='3' y='4' width='18' height='16' rx='2.4' " + s + "/>"
                + "<path d='M9 4V20' " + s + "/>"
        case "inspector":
            return "<rect x='3' y='4' width='18' height='16' rx='2.4' " + s + "/>"
                + "<path d='M15 4V20' " + s + "/>"
        case "eye":
            return "<path d='M2.8 12C5 7.7 8.2 5.8 12 5.8C15.8 5.8 19 7.7 21.2 12C19 16.3 15.8 18.2 12 18.2C8.2 18.2 5 16.3 2.8 12Z' " + s + "/>"
                + "<circle cx='12' cy='12' r='2.8' " + s + "/>"
        case "eye-off":
            return "<path d='M3.5 3.5L20.5 20.5' " + s + "/>"
                + "<path d='M9.6 6.2A9.8 9.8 0 0 1 12 5.8C15.8 5.8 19 7.7 21.2 12A12 12 0 0 1 17.6 16.4' " + s + "/>"
                + "<path d='M6.3 7.8A12 12 0 0 0 2.8 12C5 16.3 8.2 18.2 12 18.2A9.6 9.6 0 0 0 14.4 17.9' " + s + "/>"
        case "star":
            return "<path d='M12 3.5L14.7 9L20.8 9.9L16.4 14.2L17.4 20.3L12 17.4L6.6 20.3L7.6 14.2L3.2 9.9L9.3 9Z' " + s + "/>"
        case "star-filled":
            return "<path d='M12 3.5L14.7 9L20.8 9.9L16.4 14.2L17.4 20.3L12 17.4L6.6 20.3L7.6 14.2L3.2 9.9L9.3 9Z' fill='" + col + "' stroke='" + col + "' stroke-width='1.3' stroke-linejoin='round'/>"
        case "pin":
            return "<path d='M8 4.5H16L14.7 10.8L18 14H6L9.3 10.8Z' " + s + "/>"
                + "<path d='M12 14V20.5' " + s + "/>"
        case "sync":
            return "<path d='M7.2 5V17.6M7.2 5L4 8.2M7.2 5L10.4 8.2' " + s + "/>"
                + "<path d='M16.8 19V6.4M16.8 19L13.6 15.8M16.8 19L20 15.8' " + s + "/>"
        case "swap":
            return "<path d='M4.5 9H19.5M16 5.5L19.5 9L16 12.5' " + s + "/>"
                + "<path d='M19.5 15H4.5M8 11.5L4.5 15L8 18.5' " + s + "/>"
        case "refresh":
            return "<path d='M20 12A8 8 0 1 1 17.6 6.3M20 4.5V8.5H16' " + s + "/>"
        case "plugins":
        case "puzzle":
            return "<path d='M4.6 7 H8 V5.2 A2 2 0 0 1 12 5.2 V7 H15.4 A1.6 1.6 0 0 1 17 8.6 V12 H18.8 A2 2 0 0 1 18.8 16 H17 V19.4 A1.6 1.6 0 0 1 15.4 21 H12 V19.2 A2 2 0 0 0 8 19.2 V21 H4.6 A1.6 1.6 0 0 1 3 19.4 V16 H4.8 A2 2 0 0 0 4.8 12 H3 V8.6 A1.6 1.6 0 0 1 4.6 7 Z' " + s + "/>"
        case "list":
            return "<path d='M8.5 6.5H20M8.5 12H20M8.5 17.5H20' " + s + "/>"
                + "<circle cx='4.5' cy='6.5' r='1.15' fill='" + col + "'/>"
                + "<circle cx='4.5' cy='12' r='1.15' fill='" + col + "'/>"
                + "<circle cx='4.5' cy='17.5' r='1.15' fill='" + col + "'/>"
        case "code":
            return "<path d='M8.5 8L4.2 12L8.5 16M15.5 8L19.8 12L15.5 16M13.4 5.5L10.6 18.5' " + s + "/>"
        case "cpu":
            return "<rect x='7' y='7' width='10' height='10' rx='1.8' " + s + "/>"
                + "<rect x='10' y='10' width='4' height='4' rx='0.6' " + s + "/>"
                + "<path d='M9.5 3.5V7M14.5 3.5V7M9.5 17V20.5M14.5 17V20.5M3.5 9.5H7M3.5 14.5H7M17 9.5H20.5M17 14.5H20.5' " + s + "/>"
        case "settings":
            return "<path d='M12.22 2.4h-.44a1.9 1.9 0 0 0-1.9 1.9v.16a1.9 1.9 0 0 1-.95 1.65l-.4.24a1.9 1.9 0 0 1-1.9 0l-.15-.08a1.9 1.9 0 0 0-2.6.7l-.2.36a1.9 1.9 0 0 0 .7 2.6l.14.09a1.9 1.9 0 0 1 .95 1.64v.48a1.9 1.9 0 0 1-.95 1.65l-.14.09a1.9 1.9 0 0 0-.7 2.6l.2.36a1.9 1.9 0 0 0 2.6.7l.15-.08a1.9 1.9 0 0 1 1.9 0l.4.24a1.9 1.9 0 0 1 .95 1.65v.16a1.9 1.9 0 0 0 1.9 1.9h.44a1.9 1.9 0 0 0 1.9-1.9v-.16a1.9 1.9 0 0 1 .95-1.65l.4-.24a1.9 1.9 0 0 1 1.9 0l.15.08a1.9 1.9 0 0 0 2.6-.7l.2-.36a1.9 1.9 0 0 0-.7-2.6l-.14-.08a1.9 1.9 0 0 1-.95-1.65v-.48a1.9 1.9 0 0 1 .95-1.65l.14-.09a1.9 1.9 0 0 0 .7-2.6l-.2-.36a1.9 1.9 0 0 0-2.6-.7l-.15.08a1.9 1.9 0 0 1-1.9 0l-.4-.24a1.9 1.9 0 0 1-.95-1.65v-.16a1.9 1.9 0 0 0-1.9-1.9Z' " + s + "/>"
                + "<circle cx='12' cy='12' r='3' " + s + "/>"
        case "masonry":
            return "<rect x='3.5' y='3.5' width='7.2' height='9.8' rx='1.4' " + s + "/>"
                + "<rect x='13.3' y='3.5' width='7.2' height='6.5' rx='1.4' " + s + "/>"
                + "<rect x='3.5' y='15.8' width='7.2' height='4.7' rx='1.4' " + s + "/>"
                + "<rect x='13.3' y='12.5' width='7.2' height='8' rx='1.4' " + s + "/>"
        case "justified":
            return "<rect x='3.5' y='3.8' width='9.8' height='7' rx='1.4' " + s + "/>"
                + "<rect x='15.5' y='3.8' width='5' height='7' rx='1.4' " + s + "/>"
                + "<rect x='3.5' y='13.2' width='6' height='7' rx='1.4' " + s + "/>"
                + "<rect x='11.8' y='13.2' width='8.7' height='7' rx='1.4' " + s + "/>"
        case "search":
            return "<circle cx='10.6' cy='10.6' r='6.5' " + s + "/>"
                + "<path d='M15.5 15.5L20.2 20.2' " + s + "/>"
        case "filter":
            return "<path d='M3.5 4.2H20.5L14 11.8V18.1L10 19.8V11.8Z' " + s + "/>"
        case "arrow-left":
            return "<path d='M15.5 5L8.5 12L15.5 19' " + s + "/>"
        case "arrow-right":
            return "<path d='M8.5 5L15.5 12L8.5 19' " + s + "/>"
        case "command":
            return "<rect x='3.2' y='4.2' width='17.6' height='15.6' rx='3.2' " + s + "/>"
                + "<path d='M7.5 9.2L10.8 12L7.5 14.8' " + s + "/>"
                + "<path d='M12.6 14.8H16.5' " + s + "/>"
        case "keyboard":
            return "<rect x='2.8' y='5.2' width='18.4' height='13.6' rx='2.8' " + s + "/>"
                + "<path d='M6.5 9.5H7.5M10.5 9.5H11.5M14.5 9.5H15.5M17.5 9.5H18' " + s + "/>"
                + "<path d='M6.5 12.5H7.5M10.5 12.5H11.5M14.5 12.5H17.5' " + s + "/>"
                + "<path d='M8 15.5H16' " + s + "/>"
        case "duplicates":
            return "<rect x='3.5' y='7.3' width='11' height='13' rx='2' " + s + "/>"
                + "<path d='M8.8 7.3V5.5A1.8 1.8 0 0 1 10.6 3.7H18.7A1.8 1.8 0 0 1 20.5 5.5V15.5A1.8 1.8 0 0 1 18.7 17.3H14.5' " + s + "/>"
        case "chart":
            return "<path d='M4.5 19.5V12.5M9.5 19.5V6.5M14.5 19.5V10M19.5 19.5V4.5' " + s + "/>"
        case "shuffle":
            return "<path d='M3.5 7H7.8L15.8 17H20.5M17.2 14L20.5 17L17.2 20' " + s + "/>"
                + "<path d='M3.5 17H7.8L10.2 14M13.5 10L15.8 7H20.5M17.2 4L20.5 7L17.2 10' " + s + "/>"
        case "sort-desc":
            return "<path d='M3.5 6.5H12.5M3.5 12H10.5M3.5 17.5H8.5' " + s + "/>"
                + "<path d='M17.5 5.5V18.5M14.5 15.5L17.5 18.5L20.5 15.5' " + s + "/>"
        case "sort-asc":
            return "<path d='M3.5 6.5H8.5M3.5 12H10.5M3.5 17.5H12.5' " + s + "/>"
                + "<path d='M17.5 18.5V5.5M14.5 8.5L17.5 5.5L20.5 8.5' " + s + "/>"
        case "export":
            return "<path d='M12 3.8V14.5M7.8 8L12 3.8L16.2 8' " + s + "/>"
                + "<path d='M4 14.8V18.5A1.8 1.8 0 0 0 5.8 20.3H18.2A1.8 1.8 0 0 0 20 18.5V14.8' " + s + "/>"
        case "import":
            return "<path d='M12 14.5V3.8M7.8 10.3L12 14.5L16.2 10.3' " + s + "/>"
                + "<path d='M4 14.8V18.5A1.8 1.8 0 0 0 5.8 20.3H18.2A1.8 1.8 0 0 0 20 18.5V14.8' " + s + "/>"
        case "package":
            return "<path d='M12 3.2L20 7.6V16.4L12 20.8L4 16.4V7.6Z' " + s + "/>"
                + "<path d='M4 7.6L12 12L20 7.6M12 12V20.8' " + s + "/>"
        case "plus":
            return "<path d='M12 5V19M5 12H19' fill='none' stroke='" + col + "' stroke-width='2.0' stroke-linecap='round'/>"
        case "minus":
            return "<path d='M5 12H19' fill='none' stroke='" + col + "' stroke-width='2.0' stroke-linecap='round'/>"
        case "close":
            return "<path d='M5.5 5.5L18.5 18.5M18.5 5.5L5.5 18.5' " + s + "/>"
        case "edit":
            return "<path d='M16.2 4L20 7.8L8.4 19.4H4.6V15.6Z' " + s + "/>"
                + "<path d='M13.8 6.4L17.6 10.2' " + s + "/>"
        case "external":
            return "<path d='M14 4.5H19.5V10M19.5 4.5L11.2 12.8' " + s + "/>"
                + "<path d='M17.5 13.5V18.2A1.8 1.8 0 0 1 15.7 20H5.8A1.8 1.8 0 0 1 4 18.2V8.3A1.8 1.8 0 0 1 5.8 6.5H10.5' " + s + "/>"
        case "win-min":
            return "<path d='M5 12H19' fill='none' stroke='" + col + "' stroke-width='1.8' stroke-linecap='round'/>"
        case "win-max":
            return "<rect x='5' y='5' width='14' height='14' rx='2' fill='none' stroke='" + col + "' stroke-width='1.8'/>"
        case "win-restore":
            return "<rect x='4.5' y='7.5' width='12' height='12' rx='1.8' fill='none' stroke='" + col + "' stroke-width='1.8'/>"
                + "<path d='M8.5 7.5V5.8A1.8 1.8 0 0 1 10.3 4H18.2A1.8 1.8 0 0 1 20 5.8V13.7A1.8 1.8 0 0 1 18.2 15.5H16.5' fill='none' stroke='" + col + "' stroke-width='1.8' stroke-linecap='round'/>"
        case "check":
            return "<path d='M5 12.5L9.8 17.2L19 7' fill='none' stroke='" + col + "' stroke-width='2.3' stroke-linecap='round' stroke-linejoin='round'/>"
        case "layer-top":
            return "<path d='M5 5H19' " + s + "/>"
                + "<path d='M12 19V9M8 13L12 9L16 13' " + s + "/>"
        case "layer-up":
            return "<path d='M12 18V6M7.5 10.5L12 6L16.5 10.5' " + s + "/>"
        case "layer-down":
            return "<path d='M12 6V18M7.5 13.5L12 18L16.5 13.5' " + s + "/>"
        case "layer-bottom":
            return "<path d='M5 19H19' " + s + "/>"
                + "<path d='M12 5V15M8 11L12 15L16 11' " + s + "/>"
        case "align-left":
            return "<path d='M4.5 4V20' " + s + "/>"
                + "<rect x='7.5' y='6.5' width='12' height='4' rx='1' " + s + "/>"
                + "<rect x='7.5' y='13.5' width='8' height='4' rx='1' " + s + "/>"
        case "align-center-h":
            return "<path d='M12 3.5V20.5' " + s + "/>"
                + "<rect x='5.5' y='6.5' width='13' height='4' rx='1' " + s + "/>"
                + "<rect x='7.5' y='13.5' width='9' height='4' rx='1' " + s + "/>"
        case "align-right":
            return "<path d='M19.5 4V20' " + s + "/>"
                + "<rect x='4.5' y='6.5' width='12' height='4' rx='1' " + s + "/>"
                + "<rect x='8.5' y='13.5' width='8' height='4' rx='1' " + s + "/>"
        case "align-top":
            return "<path d='M4 4.5H20' " + s + "/>"
                + "<rect x='6.5' y='7.5' width='4' height='12' rx='1' " + s + "/>"
                + "<rect x='13.5' y='7.5' width='4' height='8' rx='1' " + s + "/>"
        case "align-center-v":
            return "<path d='M3.5 12H20.5' " + s + "/>"
                + "<rect x='6.5' y='5.5' width='4' height='13' rx='1' " + s + "/>"
                + "<rect x='13.5' y='7.5' width='4' height='9' rx='1' " + s + "/>"
        case "align-bottom":
            return "<path d='M4 19.5H20' " + s + "/>"
                + "<rect x='6.5' y='4.5' width='4' height='12' rx='1' " + s + "/>"
                + "<rect x='13.5' y='8.5' width='4' height='8' rx='1' " + s + "/>"
        case "distribute-h":
            return "<path d='M4.5 4.5V19.5M19.5 4.5V19.5' " + s + "/>"
                + "<rect x='9.5' y='7' width='5' height='10' rx='1' " + s + "/>"
        case "distribute-v":
            return "<path d='M4.5 4.5H19.5M4.5 19.5H19.5' " + s + "/>"
                + "<rect x='7' y='9.5' width='10' height='5' rx='1' " + s + "/>"
        case "lock":
            return "<rect x='5.5' y='11' width='13' height='9' rx='2' " + s + "/>"
                + "<path d='M8.5 11V8A3.5 3.5 0 0 1 15.5 8V11' " + s + "/>"
        case "unlock":
            return "<rect x='5.5' y='11' width='13' height='9' rx='2' " + s + "/>"
                + "<path d='M8.5 11V8A3.5 3.5 0 0 1 15.2 6.8' " + s + "/>"
        case "crop":
            return "<path d='M7 3.5V17H20.5' " + s + "/>"
                + "<path d='M3.5 7H17V20.5' " + s + "/>"
        case "undo":
            return "<path d='M8.5 5L4.5 9L8.5 13' " + s + "/>"
                + "<path d='M4.5 9H14.5A5 5 0 0 1 14.5 19H9.5' " + s + "/>"
        case "redo":
            return "<path d='M15.5 5L19.5 9L15.5 13' " + s + "/>"
                + "<path d='M19.5 9H9.5A5 5 0 0 0 9.5 19H14.5' " + s + "/>"
        default:
            return ""
        }
    }

    // 静态纯白 SVG 模板纹理（按图标名+物理像素尺寸全局复用 1 份缓存，开启平滑双线性采样杜绝斜线锯齿断点，通过 0-FBO ShaderEffect 实时着色）
    Image {
        id: maskImg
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
        sourceSize.width: Math.max(8, Math.round(iconRoot.size * iconRoot.effectiveDpr))
        sourceSize.height: Math.max(8, Math.round(iconRoot.size * iconRoot.effectiveDpr))
        source: {
            const body = iconRoot.svgBody(iconRoot.name)
            if (body.length === 0) return ""
            return "data:image/svg+xml;utf8,<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24'>" + body + "</svg>"
        }
    }

    ShaderEffect {
        anchors.fill: parent
        visible: maskImg.status === Image.Ready
        smooth: true
        property var source: maskImg
        property color tintColor: iconRoot.color
        fragmentShader: "qrc:/qt/qml/MiaoPic/shaders/icon_tint.frag.qsb"
    }
}
