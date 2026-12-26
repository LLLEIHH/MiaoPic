pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: barRoot

    property Item backdropSource: null
    property bool throttleActive: false
    property bool drawerOpen: false
    property bool inDetachedWindow: false
    property real canvasZoom: 1.0
    property int glassEpoch: 0

    signal addFrameRequested()
    signal addTextRequested()
    signal toggleDrawerRequested()
    signal resetViewportRequested()
    signal detachWindowRequested()
    signal exportRequested()

    property string openMenu: ""  // "" | "align" | "normalize"

    onVisibleChanged: if (visible) barRoot.glassEpoch += 1
    onOpenMenuChanged: if (openMenu.length > 0) barRoot.glassEpoch += 1
    onWidthChanged: if (visible) barRoot.glassEpoch += 1

    Connections {
        target: AppShellController
        function onThemeChanged(): void { if (barRoot.visible) barRoot.glassEpoch += 1 }
        function onAccentPresetChanged(): void { if (barRoot.visible) barRoot.glassEpoch += 1 }
    }

    function bgLabel(): string {
        if (BoardController.bgStyle === "grid") return "网格"
        if (BoardController.bgStyle === "plain") return "纯色"
        return "点阵"
    }

    implicitWidth: Math.min(1100, mainCapsule.implicitWidth)
    implicitHeight: mainCapsule.implicitHeight + (openMenu.length > 0 ? 44 : 0)

    // 主悬浮磨砂胶囊工具条（42px 全圆角胶囊，与 BottomDock / LightboxBottomBar 统一）
    Item {
        id: mainCapsule
        anchors.top: parent.top
        anchors.horizontalCenter: parent.horizontalCenter
        implicitWidth: barRow.implicitWidth + 22
        implicitHeight: Theme.dockHeight
        width: implicitWidth
        height: implicitHeight

        GlassSurface {
            objectName: "boardToolbarGlass"
            anchors.fill: parent
            backdropSource: barRoot.backdropSource
            enableBackdropBlur: barRoot.backdropSource !== null
            liveBackdrop: true
            throttleActive: barRoot.throttleActive
            captureEpoch: barRoot.glassEpoch
            tintColor: Theme.glassHud
            borderColor: Theme.borderHud
            cornerRadius: Theme.radiusDock
            enableShadow: true
            enableHighlight: true
            shadowOffsetY: Theme.isDark ? 8.0 : 5.0
            shadowBlur: Theme.isDark ? 18.0 : 14.0
            blurMax: Theme.glassChromeBlurMax
            blurStrength: Theme.glassChromeBlurStrength
            blurMultiplier: Theme.glassChromeBlurMultiplier
            backdropCaptureScale: Theme.glassChromeCaptureScale
        }

        MouseArea {
            anchors.fill: parent
            acceptedButtons: Qt.AllButtons
        }

        RowLayout {
            id: barRow
            anchors.centerIn: parent
            spacing: 4

            MButton {
                text: "小画板"
                compact: true
                pill: true
                variant: "ghost"
                enabled: !LibraryController.readOnly
                onClicked: barRoot.addFrameRequested()
            }

            MButton {
                text: "文字"
                compact: true
                pill: true
                variant: "ghost"
                enabled: !LibraryController.readOnly
                onClicked: barRoot.addTextRequested()
            }

            MButton {
                text: barRoot.drawerOpen ? "收起素材" : "素材库"
                compact: true
                pill: true
                variant: "ghost"
                active: barRoot.drawerOpen
                enabled: !LibraryController.readOnly
                onClicked: barRoot.toggleDrawerRequested()
            }

            Rectangle { implicitWidth: 1; implicitHeight: 16; color: Theme.borderSubtle }

            MButton {
                text: "对齐 ▾"
                compact: true
                pill: true
                variant: "ghost"
                active: barRoot.openMenu === "align"
                enabled: BoardController.selectedCount >= 2 && !LibraryController.readOnly
                onClicked: barRoot.openMenu = (barRoot.openMenu === "align" ? "" : "align")
            }

            MButton {
                text: "规格化 ▾"
                compact: true
                pill: true
                variant: "ghost"
                active: barRoot.openMenu === "normalize"
                enabled: BoardController.selectedCount >= 1 && !LibraryController.readOnly
                onClicked: barRoot.openMenu = (barRoot.openMenu === "normalize" ? "" : "normalize")
            }

            MIconButton {
                iconName: "layer-top"
                tooltipText: "置顶图层（上移一层：" + ShortcutRegistry.formatDisplay(ShortcutRegistry.seqBoardLayerUp) + "）"
                buttonSize: 28
                iconSize: 15
                circular: true
                enabled: BoardController.selectedCount >= 1 && !LibraryController.readOnly
                onClicked: BoardController.bringSelectedToFront()
            }

            MIconButton {
                iconName: "layer-bottom"
                tooltipText: "置底图层（下移一层：" + ShortcutRegistry.formatDisplay(ShortcutRegistry.seqBoardLayerDown) + "）"
                buttonSize: 28
                iconSize: 15
                circular: true
                enabled: BoardController.selectedCount >= 1 && !LibraryController.readOnly
                onClicked: BoardController.sendSelectedToBack()
            }

            MIconButton {
                iconName: "trash"
                danger: true
                tooltipText: "删除 (" + ShortcutRegistry.formatDisplay(ShortcutRegistry.seqDelete) + ")"
                buttonSize: 28
                iconSize: 15
                circular: true
                enabled: BoardController.selectedCount >= 1 && !LibraryController.readOnly
                onClicked: BoardController.deleteSelectedNodes()
            }

            Rectangle { implicitWidth: 1; implicitHeight: 16; color: Theme.borderSubtle }

            MIconButton {
                iconName: "undo"
                tooltipText: "撤销 (" + ShortcutRegistry.formatDisplay(ShortcutRegistry.seqBoardUndo) + ")"
                buttonSize: 28
                iconSize: 15
                circular: true
                enabled: BoardController.canUndo && !LibraryController.readOnly
                onClicked: BoardController.undo()
            }

            MIconButton {
                iconName: "redo"
                tooltipText: "重做 (" + ShortcutRegistry.formatDisplay(ShortcutRegistry.seqBoardRedo) + ")"
                buttonSize: 28
                iconSize: 15
                circular: true
                enabled: BoardController.canRedo && !LibraryController.readOnly
                onClicked: BoardController.redo()
            }

            MButton {
                text: barRoot.bgLabel()
                compact: true
                pill: true
                variant: "ghost"
                enabled: !LibraryController.readOnly
                onClicked: BoardController.cycleBgStyle()
            }

            MButton {
                id: zoomResetBtn
                text: Math.round(barRoot.canvasZoom * 100) + "%"
                compact: true
                pill: true
                variant: "ghost"
                onClicked: barRoot.resetViewportRequested()
                MTooltip { visible: zoomResetBtn.hovered; text: "重置白板视图与缩放 (100%)" }
            }

            MIconButton {
                visible: !barRoot.inDetachedWindow
                iconName: "external"
                tooltipText: "独立窗口"
                buttonSize: 28
                iconSize: 14
                circular: true
                onClicked: barRoot.detachWindowRequested()
            }

            MButton {
                text: "导出"
                compact: true
                pill: true
                variant: "primary"
                onClicked: barRoot.exportRequested()
            }
        }
    }

    // 二级子菜单磨砂胶囊（对齐 / 规格化，丝滑展开）
    Item {
        id: subCapsule
        readonly property bool menuOpen: barRoot.openMenu.length > 0
        readonly property bool transformSettled: menuOpen && scale >= 0.999 && Math.abs(subTranslate.y) < 0.5
        visible: menuOpen || opacity > 0.01
        enabled: menuOpen
        opacity: menuOpen ? 1.0 : 0.0
        scale: menuOpen ? 1.0 : 0.96
        transform: Translate {
            id: subTranslate
            y: subCapsule.menuOpen ? 0 : -6
            Behavior on y { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutQuart } }
        }
        Behavior on opacity { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }
        Behavior on scale { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutQuart } }

        anchors.top: mainCapsule.bottom
        anchors.topMargin: 6
        anchors.horizontalCenter: parent.horizontalCenter
        implicitWidth: subRow.implicitWidth + 18
        implicitHeight: 36
        width: implicitWidth
        height: implicitHeight

        GlassSurface {
            objectName: "boardToolbarSubGlass"
            anchors.fill: parent
            backdropSource: barRoot.backdropSource
            enableBackdropBlur: barRoot.backdropSource !== null
            liveBackdrop: true
            throttleActive: barRoot.throttleActive
            captureEpoch: barRoot.glassEpoch + (subCapsule.transformSettled ? 1 : 0)
            tintColor: Theme.glassPopover
            luminosityOpacity: Theme.glassPopoverLuminosity
            borderColor: Theme.borderHud
            cornerRadius: 18
            enableShadow: true
            enableHighlight: true
            shadowOffsetY: Theme.isDark ? 6.0 : 4.0
            shadowBlur: Theme.isDark ? 16.0 : 12.0
        }

        MouseArea {
            anchors.fill: parent
            enabled: subCapsule.menuOpen
            acceptedButtons: Qt.AllButtons
        }

        RowLayout {
            id: subRow
            anchors.centerIn: parent
            spacing: 3

            Repeater {
                model: barRoot.openMenu === "align"
                    ? [
                        { op: "left", label: "左对齐" },
                        { op: "centerX", label: "水平居中" },
                        { op: "right", label: "右对齐" },
                        { op: "top", label: "顶对齐" },
                        { op: "centerY", label: "垂直居中" },
                        { op: "bottom", label: "底对齐" },
                        { op: "distributeH", label: "水平等距" },
                        { op: "distributeV", label: "垂直等距" }
                    ]
                    : [
                        { op: "same_width", label: "统一宽度" },
                        { op: "same_height", label: "统一高度" },
                        { op: "same_area", label: "统一面积" },
                        { op: "same_scale", label: "统一比例" }
                    ]
                delegate: MButton {
                    id: subBtn
                    required property var modelData
                    text: String(subBtn.modelData.label)
                    compact: true
                    pill: true
                    variant: "ghost"
                    onClicked: {
                        if (barRoot.openMenu === "align") {
                            BoardController.alignSelected(String(subBtn.modelData.op))
                        } else {
                            BoardController.normalizeSelected(String(subBtn.modelData.op), 0)
                        }
                        barRoot.openMenu = ""
                    }
                }
            }
        }
    }
}
