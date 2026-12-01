pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import MiaoPic

Item {
    id: root

    property bool autoScrolling: false
    property int scrollDirection: 1
    property double lastDriftPx: 0.0
    property bool driftChecked: false
    property int labCount: 100000
    property int labColumns: 5

    function triggerLabLayout(immediate: bool): void {
        if (!root.visible || viewport.width <= 100) {
            recomputeTimer.stop()
            return
        }
        if (immediate) {
            recomputeTimer.stop()
            MasonryLabController.recompute(viewport.width, root.labCount, root.labColumns, "masonry")
        } else {
            recomputeTimer.restart()
        }
    }

    Component.onCompleted: {
        root.triggerLabLayout(true)
    }
    onVisibleChanged: {
        if (root.visible) {
            root.triggerLabLayout(true)
        } else {
            recomputeTimer.stop()
        }
    }

    Timer {
        id: recomputeTimer
        interval: 60
        repeat: false
        onTriggered: root.triggerLabLayout(true)
    }

    Timer {
        id: memTimer
        interval: 1000
        repeat: true
        running: root.visible
        onTriggered: MasonryLabController.refreshMemoryUsage()
    }

    // 实时帧率采样 + 自动连续滚动压测驱动
    FrameAnimation {
        id: fpsMeter
        running: root.visible
        property double smoothedMs: 16.6
        property double fps: 60.0
        onTriggered: {
            const ms = frameTime * 1000.0
            if (ms > 0.1 && ms < 250.0) {
                smoothedMs = smoothedMs * 0.88 + ms * 0.12
                fps = 1000.0 / Math.max(0.5, smoothedMs)
            }
            if (root.autoScrolling && viewport.maxScrollY > 0) {
                const step = Math.max(18.0, frameTime * 4200.0) * root.scrollDirection
                const nextY = viewport.scrollY + step
                if (nextY >= viewport.maxScrollY) {
                    viewport.scrollY = viewport.maxScrollY
                    root.scrollDirection = -1
                } else if (nextY <= 0) {
                    viewport.scrollY = 0
                    root.scrollDirection = 1
                } else {
                    viewport.scrollY = nextY
                }
            }
        }
    }

    Component {
        id: cardDelegateComp
        MasonryCardItem {}
    }

    ColumnLayout {
        anchors.fill: parent
        spacing: Theme.spacingSm

        // 顶部控制条
        Rectangle {
            Layout.fillWidth: true
            implicitHeight: ctrlRow.implicitHeight + 18
            radius: Theme.radiusMd
            color: Theme.bgSurface
            border.width: 1
            border.color: Theme.borderSubtle

            RowLayout {
                id: ctrlRow
                anchors.fill: parent
                anchors.margins: 9
                spacing: Theme.spacingSm

                // 规模切换：1万 / 5万 / 10万
                Repeater {
                    model: [
                        { label: "1 万卡", count: 10000 },
                        { label: "5 万卡", count: 50000 },
                        { label: "10 万卡", count: 100000 }
                    ]
                    delegate: Button {
                        id: scaleBtn
                        required property var modelData
                        readonly property bool active: root.labCount === modelData.count
                        text: modelData.label
                        onClicked: {
                            root.labCount = modelData.count
                            root.triggerLabLayout(true)
                        }
                        contentItem: Text {
                            text: scaleBtn.text
                            color: scaleBtn.active ? Theme.textOnAccent : Theme.textSecondary
                            font.pixelSize: Theme.fontSizeXs
                            font.variableAxes: scaleBtn.active ? Theme.fontAxesEmphasis : Theme.fontAxesRegular
                            horizontalAlignment: Text.AlignHCenter
                            verticalAlignment: Text.AlignVCenter
                        }
                        background: Rectangle {
                            implicitWidth: 66
                            implicitHeight: 28
                            radius: Theme.radiusSm
                            color: scaleBtn.active ? Theme.accent : (scaleBtn.hovered ? Theme.bgHover : Theme.bgElevated)
                            border.width: 1
                            border.color: scaleBtn.active ? Theme.accent : Theme.borderSubtle
                        }
                    }
                }

                Rectangle { implicitWidth: 1; implicitHeight: 20; color: Theme.borderSubtle }

                // 列数切换
                Repeater {
                    model: [4, 5, 6]
                    delegate: Button {
                        id: colBtn
                        required property int modelData
                        readonly property bool active: root.labColumns === modelData
                        text: modelData + " 列"
                        onClicked: {
                            root.labColumns = modelData
                            root.triggerLabLayout(true)
                        }
                        contentItem: Text {
                            text: colBtn.text
                            color: colBtn.active ? Theme.textOnAccent : Theme.textSecondary
                            font.pixelSize: Theme.fontSizeSm
                            horizontalAlignment: Text.AlignHCenter
                            verticalAlignment: Text.AlignVCenter
                        }
                        background: Rectangle {
                            implicitWidth: 46
                            implicitHeight: 28
                            radius: Theme.radiusSm
                            color: colBtn.active ? Theme.accent : (colBtn.hovered ? Theme.bgHover : Theme.bgElevated)
                            border.width: 1
                            border.color: colBtn.active ? Theme.accent : Theme.borderSubtle
                        }
                    }
                }

                Rectangle { implicitWidth: 1; implicitHeight: 20; color: Theme.borderSubtle }

                Button {
                    id: thumbToggleBtn
                    text: MasonryLabController.realThumbnails ? "真实缩略图: 开" : "真实缩略图: 关"
                    onClicked: MasonryLabController.realThumbnails = !MasonryLabController.realThumbnails
                    contentItem: Text {
                        text: thumbToggleBtn.text
                        color: MasonryLabController.realThumbnails ? Theme.statusOk : Theme.textSecondary
                        font.pixelSize: Theme.fontSizeSm
                        horizontalAlignment: Text.AlignHCenter
                        verticalAlignment: Text.AlignVCenter
                    }
                    background: Rectangle {
                        implicitWidth: 112
                        implicitHeight: 28
                        radius: Theme.radiusSm
                        color: thumbToggleBtn.hovered ? Theme.bgHover : Theme.bgElevated
                        border.width: 1
                        border.color: Theme.borderSubtle
                    }
                }

                Button {
                    id: autoBtn
                    text: root.autoScrolling ? "停止自动滚动" : "自动滚动压测"
                    onClicked: root.autoScrolling = !root.autoScrolling
                    contentItem: Text {
                        text: autoBtn.text
                        color: root.autoScrolling ? Theme.textOnAccent : Theme.textBody
                        font.pixelSize: Theme.fontSizeXs
                        font.variableAxes: root.autoScrolling ? Theme.fontAxesEmphasis : Theme.fontAxesRegular
                        horizontalAlignment: Text.AlignHCenter
                        verticalAlignment: Text.AlignVCenter
                    }
                    background: Rectangle {
                        implicitWidth: 108
                        implicitHeight: 28
                        radius: Theme.radiusSm
                        color: root.autoScrolling ? Theme.statusBusy : (autoBtn.hovered ? Theme.bgHover : Theme.bgElevated)
                        border.width: 1
                        border.color: root.autoScrolling ? Theme.statusBusy : Theme.borderSubtle
                    }
                }

                Button {
                    id: driftBtn
                    text: "往返漂移校验"
                    onClicked: {
                        const anchor = Math.floor(viewport.totalCount / 2)
                        root.lastDriftPx = viewport.runRoundTripDriftCheck(anchor)
                        root.driftChecked = true
                        MasonryLabController.refreshMemoryUsage()
                    }
                    contentItem: Text {
                        text: driftBtn.text
                        color: Theme.textBody
                        font.pixelSize: Theme.fontSizeXs
                        horizontalAlignment: Text.AlignHCenter
                        verticalAlignment: Text.AlignVCenter
                    }
                    background: Rectangle {
                        implicitWidth: 102
                        implicitHeight: 28
                        radius: Theme.radiusSm
                        color: driftBtn.hovered ? Theme.bgHover : Theme.bgElevated
                        border.width: 1
                        border.color: Theme.borderSubtle
                    }
                }

                Item { Layout.fillWidth: true }

                Text {
                    text: fpsMeter.fps.toFixed(0) + " FPS (" + fpsMeter.smoothedMs.toFixed(1) + "ms)"
                    color: fpsMeter.fps >= 55 ? Theme.statusOk : Theme.statusBusy
                    font.pixelSize: Theme.fontSizeMd
                    font.variableAxes: Theme.fontAxesEmphasis
                }
            }
        }

        // 基线遥测信息条
        Rectangle {
            Layout.fillWidth: true
            implicitHeight: 30
            radius: Theme.radiusSm
            color: Theme.bgSurface
            border.width: 1
            border.color: Theme.borderSubtle

            RowLayout {
                anchors.fill: parent
                anchors.leftMargin: 12
                anchors.rightMargin: 12
                spacing: 14

                Text {
                    text: "Rust 排版 " + MasonryLabController.rustComputeMs.toFixed(2) + "ms"
                    color: Theme.textSecondary
                    font.pixelSize: Theme.fontSizeXs
                }
                Text {
                    text: "索引 " + MasonryLabController.indexBuildMs.toFixed(2) + "ms"
                    color: Theme.textSecondary
                    font.pixelSize: Theme.fontSizeXs
                }
                Text {
                    text: "视口查询 " + viewport.lastQueryUs.toFixed(1) + "μs"
                    color: Theme.textBody
                    font.pixelSize: Theme.fontSizeXs
                }
                Text {
                    text: "可见 " + viewport.visibleCount + " / 池 " + viewport.poolSize + " / 总 " + viewport.totalCount
                    color: Theme.textBody
                    font.pixelSize: Theme.fontSizeXs
                }
                Text {
                    text: "逻辑高 " + Math.round(viewport.logicalHeight) + "px"
                    color: Theme.textSecondary
                    font.pixelSize: Theme.fontSizeXs
                }
                Text {
                    text: "冷启 " + MasonryLabController.coldStartMs.toFixed(0) + "ms"
                    color: Theme.textSecondary
                    font.pixelSize: Theme.fontSizeXs
                }
                Text {
                    text: "内存 " + MasonryLabController.processMemoryMb.toFixed(1) + "MB"
                    color: Theme.textBody
                    font.pixelSize: Theme.fontSizeXs
                }
                Text {
                    visible: root.driftChecked
                    text: "往返漂移 " + root.lastDriftPx.toFixed(3) + "px"
                    color: root.lastDriftPx === 0.0 ? Theme.statusOk : Theme.statusError
                    font.pixelSize: Theme.fontSizeXs
                    font.variableAxes: Theme.fontAxesRegular
                }
                Item { Layout.fillWidth: true }
                Text {
                    text: viewport.hoveredIndex >= 0 ? ("悬停 #" + viewport.hoveredIndex) : "滚轮或拖动右侧滑块压测"
                    color: Theme.textMuted
                    font.pixelSize: Theme.fontSizeXs
                }
            }
        }

        // 主瀑布流画布 + 原生 0 漂移拖拽滚动条
        RowLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            spacing: 8

            Rectangle {
                Layout.fillWidth: true
                Layout.fillHeight: true
                radius: Theme.radiusMd
                color: Theme.bgCanvas
                border.width: 1
                border.color: Theme.borderSubtle
                clip: true

                MasonryViewportItem {
                    id: viewport
                    anchors.fill: parent
                    anchors.margins: 10
                    controller: MasonryLabController
                    cardDelegate: cardDelegateComp
                    overscan: 480

                    onWidthChanged: {
                        if (!root.visible || viewport.width <= 100) {
                            return
                        }
                        root.triggerLabLayout(MasonryLabController.totalCount === 0)
                    }
                }
            }

            // 精确比例拖拽滚动条（直接操作 IEEE-754 double scrollY，彻底无 16.77M 截断）
            Rectangle {
                id: scrollTrack
                Layout.fillHeight: true
                implicitWidth: 14
                radius: 7
                color: Theme.bgSurface
                border.width: 1
                border.color: Theme.borderSubtle

                readonly property real thumbMinHeight: 36
                readonly property real thumbH: viewport.logicalHeight > 0
                    ? Math.max(thumbMinHeight, Math.min(height, height * (viewport.height / viewport.logicalHeight)))
                    : height
                readonly property real maxThumbY: Math.max(1, height - thumbH)
                readonly property real ratio: viewport.maxScrollY > 0 ? (viewport.scrollY / viewport.maxScrollY) : 0

                Rectangle {
                    id: scrollThumb
                    x: 2
                    width: parent.width - 4
                    height: scrollTrack.thumbH
                    y: scrollTrack.ratio * scrollTrack.maxThumbY
                    radius: 5
                    color: trackDrag.pressed ? Theme.accent : (trackDrag.containsMouse ? Theme.borderStrong : Theme.textMuted)
                }

                MouseArea {
                    id: trackDrag
                    anchors.fill: parent
                    hoverEnabled: true
                    function jumpToY(mouseY: real): void {
                        const centered = mouseY - scrollTrack.thumbH * 0.5
                        const r = Math.max(0, Math.min(1, centered / scrollTrack.maxThumbY))
                        viewport.scrollToRatio(r)
                    }
                    onPressed: (mouse) => {
                        root.autoScrolling = false
                        jumpToY(mouse.y)
                    }
                    onPositionChanged: (mouse) => {
                        if (pressed) {
                            jumpToY(mouse.y)
                        }
                    }
                }
            }
        }
    }
}
