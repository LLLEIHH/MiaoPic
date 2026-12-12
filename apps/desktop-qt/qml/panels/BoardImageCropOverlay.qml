// BoardImageCropOverlay.qml — 白板单图画布内非破坏性裁剪编辑态（仅写入 props_json.crop 归一化坐标）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: cropRoot

    property string nodeId: ""
    property var nodeMeta: ({})
    property real viewportX: 0.0
    property real viewportY: 0.0
    property real canvasZoom: 1.0

    property real cropX: 0.0
    property real cropY: 0.0
    property real cropW: 1.0
    property real cropH: 1.0

    readonly property bool active: nodeId.length > 0
    readonly property real imgX: viewportX + Number(nodeMeta.wx || 0) * canvasZoom
    readonly property real imgY: viewportY + Number(nodeMeta.wy || 0) * canvasZoom
    readonly property real imgW: Math.max(40, Number(nodeMeta.width || 200) * canvasZoom)
    readonly property real imgH: Math.max(40, Number(nodeMeta.height || 200) * canvasZoom)
    readonly property real boxX: cropX * imgW
    readonly property real boxY: cropY * imgH
    readonly property real boxW: cropW * imgW
    readonly property real boxH: cropH * imgH

    signal finished()

    function beginCrop(nid: string): void {
        const m = BoardController.nodeById(nid)
        if (!m || !m.id || String(m.nodeType) !== "image") return
        cropRoot.nodeMeta = m
        cropRoot.cropX = m.hasCrop ? Number(m.cropX) : 0.0
        cropRoot.cropY = m.hasCrop ? Number(m.cropY) : 0.0
        cropRoot.cropW = m.hasCrop ? Number(m.cropW) : 1.0
        cropRoot.cropH = m.hasCrop ? Number(m.cropH) : 1.0
        cropRoot.nodeId = nid
        cropRoot.forceActiveFocus()
    }

    function applyCrop(): void {
        if (!cropRoot.active) return
        const nid = cropRoot.nodeId
        BoardController.setImageCrop(nid, cropRoot.cropX, cropRoot.cropY, cropRoot.cropW, cropRoot.cropH)
        cropRoot.nodeId = ""
        cropRoot.finished()
    }

    function cancelCrop(): void {
        if (!cropRoot.active) return
        cropRoot.nodeId = ""
        cropRoot.finished()
    }

    visible: cropRoot.active
    anchors.fill: parent
    focus: cropRoot.active

    Keys.onReturnPressed: cropRoot.applyCrop()
    Keys.onEnterPressed: cropRoot.applyCrop()
    Keys.onEscapePressed: cropRoot.cancelCrop()

    // 背景点击取消裁剪
    MouseArea {
        anchors.fill: parent
        acceptedButtons: Qt.LeftButton | Qt.RightButton
        onClicked: cropRoot.cancelCrop()
    }

    // 图像编辑容器
    Item {
        id: stage
        x: cropRoot.imgX
        y: cropRoot.imgY
        width: cropRoot.imgW
        height: cropRoot.imgH

        // 完整未裁剪底图参考
        Image {
            anchors.fill: parent
            asynchronous: true
            cache: false
            smooth: true
            fillMode: Image.Stretch
            source: cropRoot.active ? String(cropRoot.nodeMeta.previewUrl || cropRoot.nodeMeta.thumbUrl || "") : ""
            opacity: 0.45
        }

        // 四周暗色遮罩
        Rectangle { x: 0; y: 0; width: stage.width; height: Math.max(0, cropRoot.boxY); color: "#99000000" }
        Rectangle { x: 0; y: cropRoot.boxY + cropRoot.boxH; width: stage.width; height: Math.max(0, stage.height - cropRoot.boxY - cropRoot.boxH); color: "#99000000" }
        Rectangle { x: 0; y: cropRoot.boxY; width: Math.max(0, cropRoot.boxX); height: cropRoot.boxH; color: "#99000000" }
        Rectangle { x: cropRoot.boxX + cropRoot.boxW; y: cropRoot.boxY; width: Math.max(0, stage.width - cropRoot.boxX - cropRoot.boxW); height: cropRoot.boxH; color: "#99000000" }

        // 裁剪亮区框
        Item {
            id: cropBox
            x: cropRoot.boxX
            y: cropRoot.boxY
            width: cropRoot.boxW
            height: cropRoot.boxH
            clip: true

            Image {
                x: -cropBox.x
                y: -cropBox.y
                width: stage.width
                height: stage.height
                asynchronous: true
                cache: false
                smooth: true
                fillMode: Image.Stretch
                source: cropRoot.active ? String(cropRoot.nodeMeta.previewUrl || cropRoot.nodeMeta.thumbUrl || "") : ""
            }

            // 三分构图参考线
            Rectangle { x: parent.width / 3; y: 0; width: 1; height: parent.height; color: "#55FFFFFF" }
            Rectangle { x: parent.width * 2 / 3; y: 0; width: 1; height: parent.height; color: "#55FFFFFF" }
            Rectangle { x: 0; y: parent.height / 3; width: parent.width; height: 1; color: "#55FFFFFF" }
            Rectangle { x: 0; y: parent.height * 2 / 3; width: parent.width; height: 1; color: "#55FFFFFF" }

            Rectangle {
                anchors.fill: parent
                color: "transparent"
                border.width: 2
                border.color: Theme.accent
            }

            // 拖拽移动裁剪框
            MouseArea {
                anchors.fill: parent
                cursorShape: Qt.SizeAllCursor
                property point startG: Qt.point(0, 0)
                property real sX: 0
                property real sY: 0
                onPressed: (m) => { startG = mapToGlobal(m.x, m.y); sX = cropRoot.cropX; sY = cropRoot.cropY }
                onPositionChanged: (m) => {
                    if (!pressed) return
                    const cur = mapToGlobal(m.x, m.y)
                    const dx = (cur.x - startG.x) / Math.max(1, stage.width)
                    const dy = (cur.y - startG.y) / Math.max(1, stage.height)
                    cropRoot.cropX = Math.max(0.0, Math.min(1.0 - cropRoot.cropW, sX + dx))
                    cropRoot.cropY = Math.max(0.0, Math.min(1.0 - cropRoot.cropH, sY + dy))
                }
            }
        }

        // 四角裁剪手柄
        Repeater {
            model: [
                { dir: "nw", cur: Qt.SizeFDiagCursor },
                { dir: "ne", cur: Qt.SizeBDiagCursor },
                { dir: "sw", cur: Qt.SizeBDiagCursor },
                { dir: "se", cur: Qt.SizeFDiagCursor }
            ]
            delegate: Rectangle {
                id: hRect
                required property var modelData
                readonly property string d: String(modelData.dir)
                width: 12
                height: 12
                radius: 2
                color: Theme.accent
                border.width: 1.5
                border.color: Theme.bgCanvas
                x: (d.indexOf("w") >= 0 ? cropBox.x : (cropBox.x + cropBox.width)) - 6
                y: (d.indexOf("n") >= 0 ? cropBox.y : (cropBox.y + cropBox.height)) - 6

                MouseArea {
                    anchors { fill: parent; margins: -4 }
                    cursorShape: hRect.modelData.cur
                    property point startG: Qt.point(0, 0)
                    property real sX: 0; property real sY: 0; property real sW: 1; property real sH: 1
                    onPressed: (m) => {
                        startG = mapToGlobal(m.x, m.y)
                        sX = cropRoot.cropX; sY = cropRoot.cropY; sW = cropRoot.cropW; sH = cropRoot.cropH
                    }
                    onPositionChanged: (m) => {
                        if (!pressed) return
                        const cur = mapToGlobal(m.x, m.y)
                        const dx = (cur.x - startG.x) / Math.max(1, stage.width)
                        const dy = (cur.y - startG.y) / Math.max(1, stage.height)
                        let nx = sX, ny = sY, nw = sW, nh = sH
                        if (hRect.d.indexOf("w") >= 0) {
                            nx = Math.max(0.0, Math.min(sX + sW - 0.08, sX + dx))
                            nw = sX + sW - nx
                        } else {
                            nw = Math.max(0.08, Math.min(1.0 - sX, sW + dx))
                        }
                        if (hRect.d.indexOf("n") >= 0) {
                            ny = Math.max(0.0, Math.min(sY + sH - 0.08, sY + dy))
                            nh = sY + sH - ny
                        } else {
                            nh = Math.max(0.08, Math.min(1.0 - sY, sH + dy))
                        }
                        cropRoot.cropX = nx; cropRoot.cropY = ny; cropRoot.cropW = nw; cropRoot.cropH = nh
                    }
                }
            }
        }
    }

    // 底部确认/重置/取消悬浮胶囊
    Rectangle {
        x: Math.max(12, Math.min(cropRoot.width - width - 12, cropRoot.imgX + (cropRoot.imgW - width) * 0.5))
        y: Math.min(cropRoot.height - height - 16, cropRoot.imgY + cropRoot.imgH + 12)
        implicitWidth: barLayout.implicitWidth + 16
        implicitHeight: 34
        radius: Theme.radiusMd
        color: Theme.bgPopover
        border.width: 1
        border.color: Theme.borderStrong

        RowLayout {
            id: barLayout
            anchors.centerIn: parent
            spacing: 6

            MButton {
                text: "应用裁剪 (Enter)"
                compact: true
                variant: "primary"
                onClicked: cropRoot.applyCrop()
            }
            MButton {
                text: "重置"
                compact: true
                variant: "ghost"
                onClicked: { cropRoot.cropX = 0; cropRoot.cropY = 0; cropRoot.cropW = 1; cropRoot.cropH = 1 }
            }
            MButton {
                text: "取消 (Esc)"
                compact: true
                variant: "ghost"
                onClicked: cropRoot.cancelCrop()
            }
        }
    }
}
