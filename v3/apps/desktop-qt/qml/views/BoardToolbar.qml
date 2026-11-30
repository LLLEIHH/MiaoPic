pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: barRoot

    property bool drawerOpen: false
    property real canvasZoom: 1.0

    signal backToGallery()
    signal addFrameRequested()
    signal addTextRequested()
    signal toggleDrawerRequested()
    signal resetViewportRequested()
    signal exportRequested()

    property string openMenu: ""  // "" | "align" | "normalize"

    function bgLabel(): string {
        if (BoardController.bgStyle === "grid") return "网格"
        if (BoardController.bgStyle === "plain") return "纯色"
        return "点阵"
    }

    implicitWidth: Math.min(1100, mainCapsule.implicitWidth)
    implicitHeight: mainCapsule.implicitHeight + (openMenu.length > 0 ? 42 : 0)

    // 主悬浮胶囊工具条
    Rectangle {
        id: mainCapsule
        anchors.top: parent.top
        anchors.horizontalCenter: parent.horizontalCenter
        implicitWidth: barRow.implicitWidth + 20
        implicitHeight: 38
        radius: Theme.radiusLg
        color: Theme.bgChrome
        border.width: 1
        border.color: Theme.borderSubtle

        RowLayout {
            id: barRow
            anchors.centerIn: parent
            spacing: 6

            MButton {
                text: "← 画廊"
                compact: true
                variant: "ghost"
                onClicked: barRoot.backToGallery()
            }

            MText {
                Layout.maximumWidth: 140
                text: BoardController.boardName
                color: Theme.textPrimary
                fontSize: Theme.fontSizeSm
                fontWeight: Theme.weightTitle
                elideRight: true
            }

            Rectangle { implicitWidth: 1; implicitHeight: 16; color: Theme.borderSubtle }

            MButton {
                text: "+ 小画板"
                compact: true
                enabled: !LibraryController.readOnly
                onClicked: barRoot.addFrameRequested()
            }

            MButton {
                text: "+ 文字"
                compact: true
                enabled: !LibraryController.readOnly
                onClicked: barRoot.addTextRequested()
            }

            MButton {
                text: barRoot.drawerOpen ? "收起素材" : "+ 从库加图"
                compact: true
                active: barRoot.drawerOpen
                enabled: !LibraryController.readOnly
                onClicked: barRoot.toggleDrawerRequested()
            }

            Rectangle { implicitWidth: 1; implicitHeight: 16; color: Theme.borderSubtle }

            // 跨小画板对齐 / PureRef 四种规格化 / Fractional Z-Order
            MButton {
                text: "对齐 ▾"
                compact: true
                variant: "ghost"
                active: barRoot.openMenu === "align"
                enabled: BoardController.selectedCount >= 2 && !LibraryController.readOnly
                onClicked: barRoot.openMenu = (barRoot.openMenu === "align" ? "" : "align")
            }

            MButton {
                text: "规格化 ▾"
                compact: true
                variant: "ghost"
                active: barRoot.openMenu === "normalize"
                enabled: BoardController.selectedCount >= 1 && !LibraryController.readOnly
                onClicked: barRoot.openMenu = (barRoot.openMenu === "normalize" ? "" : "normalize")
            }

            MIconButton {
                iconText: "⤒"
                tooltipText: "置顶图层 (Fractional Indexing)"
                buttonSize: 24
                enabled: BoardController.selectedCount >= 1 && !LibraryController.readOnly
                onClicked: BoardController.bringSelectedToFront()
            }

            MIconButton {
                iconText: "⤓"
                tooltipText: "置底图层"
                buttonSize: 24
                enabled: BoardController.selectedCount >= 1 && !LibraryController.readOnly
                onClicked: BoardController.sendSelectedToBack()
            }

            MIconButton {
                iconText: "⌫"
                tooltipText: "删除选中节点 (Delete)"
                buttonSize: 24
                enabled: BoardController.selectedCount >= 1 && !LibraryController.readOnly
                onClicked: BoardController.deleteSelectedNodes()
            }

            Rectangle { implicitWidth: 1; implicitHeight: 16; color: Theme.borderSubtle }

            MIconButton {
                iconText: "↶"
                tooltipText: "撤销 (Ctrl+Z)"
                buttonSize: 24
                enabled: BoardController.canUndo && !LibraryController.readOnly
                onClicked: BoardController.undo()
            }

            MIconButton {
                iconText: "↷"
                tooltipText: "重做 (Ctrl+Shift+Z)"
                buttonSize: 24
                enabled: BoardController.canRedo && !LibraryController.readOnly
                onClicked: BoardController.redo()
            }

            MButton {
                text: "底:" + barRoot.bgLabel()
                compact: true
                variant: "ghost"
                enabled: !LibraryController.readOnly
                onClicked: BoardController.cycleBgStyle()
            }

            MButton {
                text: Math.round(barRoot.canvasZoom * 100) + "%"
                compact: true
                variant: "ghost"
                onClicked: barRoot.resetViewportRequested()
            }

            MButton {
                text: "导出 .mboard"
                compact: true
                variant: "primary"
                onClicked: barRoot.exportRequested()
            }
        }
    }

    // 二级子菜单胶囊（对齐 / PureRef 四种规格化）
    Rectangle {
        visible: barRoot.openMenu.length > 0
        anchors.top: mainCapsule.bottom
        anchors.topMargin: 6
        anchors.horizontalCenter: parent.horizontalCenter
        implicitWidth: subRow.implicitWidth + 18
        implicitHeight: 34
        radius: Theme.radiusMd
        color: Theme.bgPopover
        border.width: 1
        border.color: Theme.borderStrong

        RowLayout {
            id: subRow
            anchors.centerIn: parent
            spacing: 4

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
                        { op: "same_area", label: "统一面积 (PureRef)" },
                        { op: "same_scale", label: "统一原图比例" }
                    ]
                delegate: MButton {
                    id: subBtn
                    required property var modelData
                    text: String(subBtn.modelData.label)
                    compact: true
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
