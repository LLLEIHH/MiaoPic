// LightboxCreativeOverlay.qml — MiaoPic v3 灯箱创意工具层（构图参考线 / 空间图钉批注 / 实时像素吸管）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: creativeRoot

    property string assetId: ""
    property string absPath: ""
    property int gridMode: 0 // 0=关, 1=三分线, 2=黄金分割, 3=中心十字+对角, 4=4×4网格
    property bool pinsVisible: true
    property bool annotateMode: false
    property bool eyedropperMode: false
    property bool readOnly: false

    // 待落点的新建图钉坐标
    property bool draftOpen: false
    property real draftXNorm: 0.5
    property real draftYNorm: 0.5
    property string draftColor: "#FF5A1F"
    property string selectedPinId: ""

    // 实时像素吸管采样结果
    property var sampledColor: ({})
    property real cursorX: 0
    property real cursorY: 0
    property bool cursorInside: false

    readonly property var guideRatios: {
        if (creativeRoot.gridMode === 1) return [1.0 / 3.0, 2.0 / 3.0]
        if (creativeRoot.gridMode === 2) return [0.381966, 0.618034]
        if (creativeRoot.gridMode === 3) return [0.5]
        if (creativeRoot.gridMode === 4) return [0.25, 0.5, 0.75]
        return []
    }

    onAssetIdChanged: {
        creativeRoot.draftOpen = false
        creativeRoot.selectedPinId = ""
        creativeRoot.sampledColor = ({})
        if (creativeRoot.eyedropperMode && creativeRoot.absPath.length > 0) {
            StudioController.prepareSampleImage(creativeRoot.absPath, creativeRoot.assetId)
        }
    }

    onAbsPathChanged: {
        if (creativeRoot.eyedropperMode && creativeRoot.absPath.length > 0) {
            StudioController.prepareSampleImage(creativeRoot.absPath, creativeRoot.assetId)
        }
    }

    onEyedropperModeChanged: {
        if (creativeRoot.eyedropperMode && creativeRoot.absPath.length > 0) {
            StudioController.prepareSampleImage(creativeRoot.absPath, creativeRoot.assetId)
        }
    }

    Connections {
        target: StudioController
        function onSampleImageReady(readyPath) {
            if (creativeRoot.eyedropperMode && creativeRoot.cursorInside &&
                    readyPath === creativeRoot.absPath &&
                    creativeRoot.width > 1 && creativeRoot.height > 1) {
                creativeRoot.sampledColor = StudioController.samplePixel(
                    creativeRoot.absPath,
                    creativeRoot.cursorX / creativeRoot.width,
                    creativeRoot.cursorY / creativeRoot.height
                )
            }
        }
    }

    // 1. 构图辅助参考线（零 FBO 轻量 Rectangle 矢量线，任意缩放倍数恒定 0 显存开销，彻底杜绝 Canvas FBO OOM）
    Item {
        id: guideLayer
        anchors.fill: parent
        visible: creativeRoot.gridMode > 0 && width > 2 && height > 2
        clip: true
        z: 2

        Repeater {
            model: creativeRoot.guideRatios
            delegate: Item {
                id: vGuide
                required property real modelData
                x: Math.round(guideLayer.width * vGuide.modelData) - 1
                y: 0
                width: 2
                height: guideLayer.height
                Rectangle { anchors.fill: parent; color: Qt.rgba(0, 0, 0, 0.38) }
                Rectangle { x: 0.5; y: 0; width: 1; height: parent.height; color: Qt.rgba(1, 1, 1, 0.82) }
            }
        }

        Repeater {
            model: creativeRoot.guideRatios
            delegate: Item {
                id: hGuide
                required property real modelData
                x: 0
                y: Math.round(guideLayer.height * hGuide.modelData) - 1
                width: guideLayer.width
                height: 2
                Rectangle { anchors.fill: parent; color: Qt.rgba(0, 0, 0, 0.38) }
                Rectangle { x: 0; y: 0.5; width: parent.width; height: 1; color: Qt.rgba(1, 1, 1, 0.82) }
            }
        }

        // 模式 3 对角线（旋转细矩形，零 FBO）
        Item {
            visible: creativeRoot.gridMode === 3
            anchors.centerIn: parent
            width: Math.hypot(guideLayer.width, guideLayer.height)
            height: 2
            rotation: Math.atan2(guideLayer.height, guideLayer.width) * 180.0 / Math.PI
            Rectangle { anchors.fill: parent; color: Qt.rgba(0, 0, 0, 0.38) }
            Rectangle { x: 0; y: 0.5; width: parent.width; height: 1; color: Qt.rgba(1, 1, 1, 0.82) }
        }

        Item {
            visible: creativeRoot.gridMode === 3
            anchors.centerIn: parent
            width: Math.hypot(guideLayer.width, guideLayer.height)
            height: 2
            rotation: -Math.atan2(guideLayer.height, guideLayer.width) * 180.0 / Math.PI
            Rectangle { anchors.fill: parent; color: Qt.rgba(0, 0, 0, 0.38) }
            Rectangle { x: 0; y: 0.5; width: parent.width; height: 1; color: Qt.rgba(1, 1, 1, 0.82) }
        }
    }

    // 2. 像素吸管 / 批注落点交互捕获层
    MouseArea {
        anchors.fill: parent
        visible: creativeRoot.eyedropperMode || creativeRoot.annotateMode
        z: 5
        hoverEnabled: true
        cursorShape: Qt.CrossCursor
        acceptedButtons: Qt.LeftButton

        onPositionChanged: (m) => {
            creativeRoot.cursorX = m.x
            creativeRoot.cursorY = m.y
            creativeRoot.cursorInside = true
            if (creativeRoot.eyedropperMode && creativeRoot.absPath.length > 0 && width > 1 && height > 1) {
                creativeRoot.sampledColor = StudioController.samplePixel(
                    creativeRoot.absPath,
                    m.x / width,
                    m.y / height
                )
            }
        }
        onExited: creativeRoot.cursorInside = false
        onClicked: (m) => {
            if (creativeRoot.eyedropperMode) {
                const s = StudioController.samplePixel(creativeRoot.absPath, m.x / width, m.y / height)
                creativeRoot.sampledColor = s
                if (s && s.hex) {
                    OrganizeController.copyTextToClipboard(String(s.hex), "吸管色值")
                }
                return
            }
            if (creativeRoot.annotateMode && !creativeRoot.readOnly && width > 1 && height > 1) {
                creativeRoot.draftXNorm = Math.max(0.02, Math.min(0.98, m.x / width))
                creativeRoot.draftYNorm = Math.max(0.02, Math.min(0.98, m.y / height))
                creativeRoot.selectedPinId = ""
                creativeRoot.draftOpen = true
                draftInput.text = ""
                draftInput.forceActiveFocus()
            }
        }
    }

    // 3. 已保存的空间图钉批注列表
    Repeater {
        model: creativeRoot.pinsVisible ? StudioController.annotations : []
        delegate: Item {
            id: pinItem
            required property int index
            required property var modelData
            readonly property string pid: String(pinItem.modelData.id)
            readonly property bool expanded: creativeRoot.selectedPinId === pid || pinMouse.containsMouse

            x: Number(pinItem.modelData.xNorm) * creativeRoot.width
            y: Number(pinItem.modelData.yNorm) * creativeRoot.height
            z: expanded ? 18 : 10

            // 图钉编号圆标
            Rectangle {
                id: pinDot
                x: -11
                y: -11
                width: 22
                height: 22
                radius: 11
                color: String(pinItem.modelData.color || "#FF5A1F")
                border.width: 2
                border.color: "#FFFFFF"

                MText {
                    anchors.centerIn: parent
                    text: String(pinItem.index + 1)
                    color: "#FFFFFF"
                    fontSize: Theme.fontSizeXs
                    fontWeight: Theme.weightEmphasis
                }

                MouseArea {
                    id: pinMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: {
                        creativeRoot.draftOpen = false
                        creativeRoot.selectedPinId = (creativeRoot.selectedPinId === pinItem.pid) ? "" : pinItem.pid
                    }
                }
            }

            // 批注内容悬浮气泡
            Rectangle {
                visible: pinItem.expanded
                x: (pinItem.x + 210 > creativeRoot.width) ? -216 : 16
                y: -14
                width: 200
                height: bubbleCol.implicitHeight + 16
                radius: Theme.radiusSm
                color: Theme.bgPopover
                border.width: 1
                border.color: String(pinItem.modelData.color || Theme.accent)

                ColumnLayout {
                    id: bubbleCol
                    anchors.fill: parent
                    anchors.margins: 8
                    spacing: 6

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: 4
                        MText {
                            Layout.fillWidth: true
                            text: "批注 #" + (pinItem.index + 1)
                            color: Theme.textEmphasis
                            fontSize: Theme.fontSizeXs
                            fontWeight: Theme.weightEmphasis
                        }
                        MButton {
                            visible: !creativeRoot.readOnly
                            text: "删除"
                            compact: true
                            variant: "danger"
                            onClicked: {
                                creativeRoot.selectedPinId = ""
                                StudioController.deleteAnnotation(pinItem.pid)
                            }
                        }
                    }

                    MText {
                        Layout.fillWidth: true
                        text: String(pinItem.modelData.content || "")
                        color: Theme.textBody
                        fontSize: Theme.fontSizeXs
                        fontWeight: Theme.weightRegular
                        wrap: true
                    }
                }
            }
        }
    }

    // 4. 新建图钉批注内联输入浮窗
    Rectangle {
        visible: creativeRoot.draftOpen
        z: 25
        x: Math.max(8, Math.min(creativeRoot.width - width - 8, creativeRoot.draftXNorm * creativeRoot.width + 14))
        y: Math.max(8, Math.min(creativeRoot.height - height - 8, creativeRoot.draftYNorm * creativeRoot.height - 14))
        width: 244
        height: draftCol.implicitHeight + 18
        radius: Theme.radiusSearch
        color: Theme.bgPopover
        border.width: 1
        border.color: Theme.accentRing

        MouseArea { anchors.fill: parent }

        ColumnLayout {
            id: draftCol
            anchors.fill: parent
            anchors.margins: 9
            spacing: 7

            RowLayout {
                Layout.fillWidth: true
                spacing: 5
                MText {
                    Layout.fillWidth: true
                    text: "添加空间图钉批注"
                    color: Theme.textEmphasis
                    fontSize: Theme.fontSizeXs
                    fontWeight: Theme.weightEmphasis
                }
                Repeater {
                    model: ["#FF5A1F", "#38BDF8", "#10B981", "#F59E0B", "#A855F7"]
                    delegate: Rectangle {
                        id: swatchDot
                        required property string modelData
                        width: 13
                        height: 13
                        radius: 7
                        color: swatchDot.modelData
                        border.width: creativeRoot.draftColor === swatchDot.modelData ? 2 : 0
                        border.color: Theme.textPrimary
                        MouseArea {
                            anchors.fill: parent
                            cursorShape: Qt.PointingHandCursor
                            onClicked: creativeRoot.draftColor = swatchDot.modelData
                        }
                    }
                }
            }

            Rectangle {
                Layout.fillWidth: true
                implicitHeight: 30
                radius: Theme.radiusXs
                color: Theme.bgInputFocus
                border.width: 1
                border.color: Theme.borderStrong

                TextInput {
                    id: draftInput
                    anchors.fill: parent
                    anchors.leftMargin: 7
                    anchors.rightMargin: 7
                    verticalAlignment: TextInput.AlignVCenter
                    selectByMouse: true
                    color: Theme.textBody
                    selectionColor: Theme.textSelectionBg
                    selectedTextColor: Theme.textSelectionFg
                    font.family: Theme.fontSans
                    font.pixelSize: Theme.fontSizeXs
                    font.variableAxes: Theme.fontAxesRegular
                    clip: true
                    onAccepted: {
                        if (text.trim().length > 0) {
                            StudioController.addAnnotation(
                                creativeRoot.assetId,
                                creativeRoot.draftXNorm,
                                creativeRoot.draftYNorm,
                                text.trim(),
                                creativeRoot.draftColor
                            )
                            creativeRoot.draftOpen = false
                        }
                    }
                    Keys.onEscapePressed: creativeRoot.draftOpen = false
                }
            }

            RowLayout {
                Layout.fillWidth: true
                spacing: 6
                Item { Layout.fillWidth: true }
                MButton {
                    text: "取消"
                    compact: true
                    variant: "ghost"
                    onClicked: creativeRoot.draftOpen = false
                }
                MButton {
                    text: "放置图钉"
                    compact: true
                    variant: "primary"
                    onClicked: {
                        if (draftInput.text.trim().length > 0) {
                            StudioController.addAnnotation(
                                creativeRoot.assetId,
                                creativeRoot.draftXNorm,
                                creativeRoot.draftYNorm,
                                draftInput.text.trim(),
                                creativeRoot.draftColor
                            )
                            creativeRoot.draftOpen = false
                        }
                    }
                }
            }
        }
    }

    // 5. 像素吸管实时悬浮取色气泡
    Rectangle {
        visible: creativeRoot.eyedropperMode && creativeRoot.cursorInside && creativeRoot.sampledColor && creativeRoot.sampledColor.hex
        z: 30
        x: Math.max(8, Math.min(creativeRoot.width - width - 8, creativeRoot.cursorX + 18))
        y: Math.max(8, Math.min(creativeRoot.height - height - 8, creativeRoot.cursorY - 52))
        width: eyeRow.implicitWidth + 18
        height: 44
        radius: Theme.radiusSm
        color: Theme.bgPopover
        border.width: 1
        border.color: Theme.borderHud

        RowLayout {
            id: eyeRow
            anchors.centerIn: parent
            spacing: 8

            Rectangle {
                implicitWidth: 26
                implicitHeight: 26
                radius: Theme.radiusXs
                color: creativeRoot.sampledColor.hex ? String(creativeRoot.sampledColor.hex) : "#000000"
                border.width: 1
                border.color: Theme.borderStrong
            }

            Column {
                spacing: 1
                MText {
                    text: (creativeRoot.sampledColor.hex ? String(creativeRoot.sampledColor.hex) : "")
                        + " · (" + (creativeRoot.sampledColor.px || 0) + "," + (creativeRoot.sampledColor.py || 0) + ")"
                    color: Theme.textPrimary
                    fontSize: Theme.fontSizeXs
                    fontWeight: Theme.weightEmphasis
                }
                MText {
                    text: "RGB(" + (creativeRoot.sampledColor.r || 0) + "," + (creativeRoot.sampledColor.g || 0) + "," + (creativeRoot.sampledColor.b || 0) + ")"
                        + " · HSL(" + (creativeRoot.sampledColor.h || 0) + "°," + (creativeRoot.sampledColor.s || 0) + "%," + (creativeRoot.sampledColor.l || 0) + "%)"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    fontWeight: Theme.weightRegular
                }
            }
        }
    }
}
