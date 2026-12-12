// BoardMultiMenu.qml — 白板多图与混合多选右键菜单（PureRef 规格化 / 自动排列 / 跨组对齐分布 / 拼图导出）
pragma ComponentBehavior: Bound

import QtQuick
import MiaoPic

MContextMenu {
    id: multiMenu

    property var summary: ({})
    property bool canWrite: true

    readonly property bool isPureImages: String(summary.mode || "") === "multi_image"
    readonly property int selCount: Number(summary.count || 0)
    readonly property bool allInFrame: Boolean(summary.allInFrame)
    readonly property bool anyUnlocked: Boolean(summary.anyUnlocked)
    readonly property bool canDistribute: Boolean(summary.canDistribute)
    readonly property var imageAssetIds: summary.imageAssetIds || []
    readonly property var selectedIds: summary.selectedIds || []

    signal requestCompare(var assetIds)
    signal requestExportCollage(var nodeIds)

    implicitWidth: 264

    // ═══ 一、规格化与自动排版 ═══
    MContextMenu {
        id: normSub
        title: "规格化"
        menuVisible: multiMenu.isPureImages
        enabled: multiMenu.canWrite
        autoFitWidth: true
        implicitWidth: 196

        MContextMenuItem {
            text: "统一宽度"
            onTriggered: BoardController.normalizeSelected("same_width", 0)
        }
        MContextMenuItem {
            text: "统一高度"
            onTriggered: BoardController.normalizeSelected("same_height", 0)
        }
        MContextMenuItem {
            text: "统一面积"
            onTriggered: BoardController.normalizeSelected("same_area", 0)
        }
        MContextMenuItem {
            text: "统一缩放 (1:1 比例)"
            onTriggered: BoardController.normalizeSelected("same_scale", 1.0)
        }
    }
    MContextMenu {
        id: arrangeSub
        title: "自动排列"
        enabled: multiMenu.canWrite
        autoFitWidth: true
        implicitWidth: 196

        MContextMenuItem {
            text: "紧凑拼贴"
            shortcutHint: "Ctrl+P"
            onTriggered: BoardController.autoArrangeSelected("compact", 12)
        }
        MContextMenuItem {
            text: "网格排列"
            onTriggered: BoardController.autoArrangeSelected("grid", 16)
        }
        MContextMenuItem {
            text: "单行横排"
            onTriggered: BoardController.autoArrangeSelected("row", 16)
        }
        MContextMenuItem {
            text: "单列竖排"
            onTriggered: BoardController.autoArrangeSelected("column", 16)
        }
    }

    MContextSeparator {}

    // ═══ 二、跨小画板对齐与分布（行内图标栏） ═══
    BoardMenuIconBar {
        menuInnerWidth: multiMenu.implicitWidth - 8
        label: "对齐"
        barEnabled: multiMenu.canWrite && multiMenu.selCount >= 2
        buttons: [
            { op: "left", icon: "align-left", tip: "左对齐" },
            { op: "centerX", icon: "align-center-h", tip: "水平居中" },
            { op: "right", icon: "align-right", tip: "右对齐" },
            { op: "top", icon: "align-top", tip: "顶对齐" },
            { op: "centerY", icon: "align-center-v", tip: "垂直居中" },
            { op: "bottom", icon: "align-bottom", tip: "底对齐" }
        ]
        onActionTriggered: (op) => {
            BoardController.alignSelected(op)
            multiMenu.close()
        }
    }
    BoardMenuIconBar {
        menuInnerWidth: multiMenu.implicitWidth - 8
        label: "分布"
        barEnabled: multiMenu.canWrite && multiMenu.canDistribute
        buttons: [
            { op: "distributeH", icon: "distribute-h", tip: "水平等距分布（≥ 3 项）" },
            { op: "distributeV", icon: "distribute-v", tip: "垂直等距分布（≥ 3 项）" }
        ]
        onActionTriggered: (op) => {
            BoardController.alignSelected(op)
            multiMenu.close()
        }
    }

    MContextSeparator {}

    // ═══ 三、分组与层级 ═══
    MContextMenuItem {
        enabled: multiMenu.canWrite
        text: "框选为小画板（Frame）"
        shortcutHint: "Ctrl+G"
        onTriggered: BoardController.wrapSelectedInFrame("小画板", 24.0)
    }
    MContextMenuItem {
        visible: multiMenu.allInFrame
        enabled: multiMenu.canWrite
        text: "移出当前小画板"
        onTriggered: BoardController.detachSelectedFromFrame()
    }
    MContextMenu {
        id: multiLayerSub
        title: "排列层级"
        enabled: multiMenu.canWrite
        autoFitWidth: true
        implicitWidth: 168

        MContextMenuItem {
            text: "整体置顶"
            onTriggered: BoardController.bringSelectedToFront()
        }
        MContextMenuItem {
            text: "整体置底"
            onTriggered: BoardController.sendSelectedToBack()
        }
    }
    MContextMenuItem {
        enabled: multiMenu.canWrite
        text: multiMenu.anyUnlocked ? "批量锁定" : "批量解锁"
        shortcutHint: "Ctrl+L"
        onTriggered: BoardController.toggleLockSelected()
    }

    MContextSeparator {}

    // ═══ 四、流转与移除 ═══
    MContextMenuItem {
        visible: multiMenu.isPureImages
        enabled: multiMenu.imageAssetIds.length >= 2
        text: "并排对比 (" + Math.min(4, multiMenu.imageAssetIds.length) + " 张)"
        onTriggered: multiMenu.requestCompare(multiMenu.imageAssetIds)
    }
    MContextMenuItem {
        text: "将所选区域导出为拼图..."
        onTriggered: multiMenu.requestExportCollage(multiMenu.selectedIds)
    }
    MContextMenuItem {
        danger: true
        enabled: multiMenu.canWrite
        text: "全部移出白板"
        shortcutHint: "Del"
        onTriggered: BoardController.deleteSelectedNodes()
    }
}
