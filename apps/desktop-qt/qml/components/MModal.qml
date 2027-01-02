// MModal.qml — Atelier 居中模态弹窗（流畅微抬+缩放动效 + 清晰标题分隔层级）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: modal

    property bool open: false
    property bool _appeared: false
    readonly property bool visualOpen: modal.open && modal._appeared
    property Item backdropSource: null
    property Item autoBackdropSource: null
    property bool enableBackdropBlur: true
    property int glassEpoch: 0
    property string title: ""
    property int dialogWidth: 448
    property int dialogHeight: 0
    property bool resizable: false
    property bool draggable: false
    property int minDialogWidth: 420
    property int minDialogHeight: 320
    property real cardOffsetX: 0
    property real cardOffsetY: 0
    property real _resizedWidth: 0
    property real _resizedHeight: 0
    property bool resizing: false
    property bool dragging: false
    property real _dragStartMouseX: 0
    property real _dragStartMouseY: 0
    property real _dragStartCardX: 0
    property real _dragStartCardY: 0
    property bool _dragMoved: false
    readonly property bool _allowCardOffset: modal.resizable || modal.draggable
    readonly property real effectiveDialogWidth: modal._resizedWidth > 0 ? modal._resizedWidth : modal.dialogWidth
    readonly property real effectiveDialogHeight: modal._resizedHeight > 0 ? modal._resizedHeight : modal.dialogHeight
    property int topPadding: 14
    property int bottomPadding: 18
    property int sidePadding: 20
    property int headerDividerGap: 10
    property int bodyTopGap: 12
    default property alias bodyContent: bodyContainer.data
    property alias headerActions: headerActionSlot.data

    signal closed()
    signal resized(int width, int height)
    signal moved(int offsetX, int offsetY)

    function beginCardDrag(mx: real, my: real): void {
        if (!modal.draggable || !modal.open || modal.resizing) return
        modal._dragStartMouseX = mx
        modal._dragStartMouseY = my
        modal._dragStartCardX = modalCard.x
        modal._dragStartCardY = modalCard.y
        modal._dragMoved = false
    }

    function updateCardDrag(mx: real, my: real): void {
        if (!modal.draggable || !modal.open || modal.resizing) return
        const dx = mx - modal._dragStartMouseX
        const dy = my - modal._dragStartMouseY
        if (!modal._dragMoved) {
            if (Math.abs(dx) < 2 && Math.abs(dy) < 2) return
            modal._dragMoved = true
            modal.dragging = true
        }
        const availW = modal.width - modalCard.width
        const availH = modal.height - modalCard.height
        const centerX = availW * 0.5
        const centerY = availH * 0.5
        const targetX = availW <= 36
            ? Math.round(centerX)
            : Math.max(18, Math.min(modal.width - modalCard.width - 18, modal._dragStartCardX + dx))
        const targetY = availH <= 48
            ? Math.round(centerY)
            : Math.max(24, Math.min(modal.height - modalCard.height - 24, modal._dragStartCardY + dy))
        modal.cardOffsetX = targetX - centerX
        modal.cardOffsetY = targetY - centerY
    }

    function endCardDrag(): void {
        if (!modal._dragMoved && !modal.dragging) return
        modal.dragging = false
        modal._dragMoved = false
        modal.moved(Math.round(modal.cardOffsetX), Math.round(modal.cardOffsetY))
        modal.bumpGlassCapture()
    }

    function applyResize(newWidth: int, newHeight: int): void {
        if (!modal.resizable) return
        const maxW = Math.max(modal.minDialogWidth, modal.width - 36)
        const maxH = Math.max(modal.minDialogHeight, modal.height - 48)
        modal._resizedWidth = Math.max(modal.minDialogWidth, Math.min(maxW, newWidth))
        modal._resizedHeight = Math.max(modal.minDialogHeight, Math.min(maxH, newHeight))
        modal.resized(Math.round(modal._resizedWidth), Math.round(modal._resizedHeight))
        modal.bumpGlassCapture()
    }

    function resolveWorkspaceBackdrop(): Item {
        if (modal.backdropSource !== null) return modal.backdropSource
        const win = modalCard.Window.window
        const content = win ? win.contentItem : null
        if (!content) return null
        const topKids = content.children
        for (let i = 0; i < topKids.length; ++i) {
            const c = topKids[i]
            if (!c) continue
            if (c.objectName === "workspaceBackdropRoot") return c
            if (c.objectName === "shellBackdropRoot") {
                const subKids = c.children
                for (let j = 0; j < subKids.length; ++j) {
                    if (subKids[j] && subKids[j].objectName === "workspaceBackdropRoot") {
                        return subKids[j]
                    }
                }
            }
        }
        return null
    }

    function bumpGlassCapture(): void {
        if (!modal.open) return
        if (modal.backdropSource === null && modal.autoBackdropSource === null) {
            modal.autoBackdropSource = modal.resolveWorkspaceBackdrop()
        }
        modal.glassEpoch += 1
    }

    Component.onCompleted: {
        Qt.callLater(() => { modal._appeared = true })
        modal.bumpGlassCapture()
        if (modal.open) openSettleTimer.restart()
    }
    onOpenChanged: {
        modal.bumpGlassCapture()
        if (modal.open) openSettleTimer.restart()
        else {
            openSettleTimer.stop()
            modal.resizing = false
            modal.dragging = false
            modal._dragMoved = false
        }
    }
    onWidthChanged: modal.bumpGlassCapture()
    onHeightChanged: modal.bumpGlassCapture()

    Timer {
        id: openSettleTimer
        interval: Theme.animModal + 30
        repeat: false
        onTriggered: if (modal.open) modal.bumpGlassCapture()
    }

    Connections {
        target: AppShellController
        function onThemeChanged(): void { modal.bumpGlassCapture() }
        function onAccentPresetChanged(): void { modal.bumpGlassCapture() }
    }

    anchors.fill: parent
    visible: modal.open || scrimRect.opacity > 0.01
    enabled: modal.open
    z: 80

    Accessible.role: Accessible.Dialog
    Accessible.name: modal.title

    Keys.onEscapePressed: (ev) => {
        if (modal.open) {
            modal.closed()
            ev.accepted = true
        }
    }

    Rectangle {
        id: scrimRect
        anchors.fill: parent
        color: Theme.overlayScrim
        opacity: modal.visualOpen ? 1.0 : 0.0
        Behavior on opacity { NumberAnimation { duration: modal.visualOpen ? Theme.animFast : Theme.animExit; easing.type: Easing.OutCubic } }

        MouseArea {
            anchors.fill: parent
            enabled: modal.open
            hoverEnabled: true
            onClicked: modal.closed()
            onWheel: (wheel) => { wheel.accepted = true }
        }
    }

    Item {
        id: modalCard
        objectName: "modalCardItem"
        readonly property real maxAvailW: Math.max(240, parent.width - 36)
        readonly property real maxAvailH: Math.max(200, parent.height - 48)
        width: modal.resizable
            ? Math.min(Math.max(modal.minDialogWidth, modal.effectiveDialogWidth), maxAvailW)
            : Math.min(modal.dialogWidth, parent.width - 36)
        height: modal.effectiveDialogHeight > 0
            ? Math.min(Math.max(modal.resizable ? modal.minDialogHeight : 0, modal.effectiveDialogHeight), maxAvailH)
            : Math.min(dialogCol.implicitHeight + modal.topPadding + modal.bottomPadding, parent.height - 48)
        x: modal._allowCardOffset
            ? ((parent.width - width) <= 36
                ? Math.round((parent.width - width) * 0.5)
                : Math.max(18, Math.min(parent.width - width - 18, Math.round((parent.width - width) * 0.5 + modal.cardOffsetX))))
            : Math.round((parent.width - width) * 0.5)
        y: modal._allowCardOffset
            ? ((parent.height - height) <= 48
                ? Math.round((parent.height - height) * 0.5)
                : Math.max(24, Math.min(parent.height - height - 24, Math.round((parent.height - height) * 0.5 + modal.cardOffsetY))))
            : Math.round((parent.height - height) * 0.5)
        opacity: modal.visualOpen ? 1.0 : 0.0
        scale: modal.visualOpen ? 1.0 : 0.965
        transform: Translate {
            y: modal.visualOpen ? 0 : 10
            Behavior on y { NumberAnimation { duration: modal.visualOpen ? Theme.animModal : Theme.animExit; easing.type: Easing.OutQuart } }
        }
        Behavior on opacity { NumberAnimation { duration: modal.visualOpen ? Theme.animFast : Theme.animExit; easing.type: Easing.OutCubic } }
        Behavior on scale { NumberAnimation { duration: modal.visualOpen ? Theme.animModal : Theme.animExit; easing.type: Easing.OutQuart } }

        GlassSurface {
            id: modalGlass
            anchors.fill: parent
            readonly property Item resolvedBackdrop: modal.backdropSource !== null ? modal.backdropSource : modal.autoBackdropSource
            backdropSource: resolvedBackdrop
            enableBackdropBlur: modal.enableBackdropBlur && resolvedBackdrop !== null
            liveBackdrop: modal.resizing || modal.dragging
            captureEpoch: modal.glassEpoch
            tintColor: (modal.enableBackdropBlur && resolvedBackdrop !== null) ? Theme.glassModal : Theme.bgPopover
            luminosityOpacity: Theme.glassModalLuminosity
            borderColor: Theme.borderHud
            cornerRadius: Theme.radiusInspector
            enableShadow: true
            enableHighlight: true
            shadowOffsetY: Theme.isDark ? 12.0 : 9.0
            shadowBlur: Theme.isDark ? 24.0 : 20.0
        }

        MouseArea {
            id: cardDragArea
            objectName: "modalDragArea"
            anchors.fill: parent
            enabled: modal.open
            hoverEnabled: true
            acceptedButtons: Qt.LeftButton
            preventStealing: modal.draggable
            cursorShape: (modal.draggable && modal.dragging) ? Qt.ClosedHandCursor : Qt.ArrowCursor
            onWheel: (wheel) => { wheel.accepted = true }
            onPressed: (mouse) => {
                if (modal.draggable) {
                    modal.forceActiveFocus()
                    const p = cardDragArea.mapToItem(modal, mouse.x, mouse.y)
                    modal.beginCardDrag(p.x, p.y)
                }
                mouse.accepted = true
            }
            onPositionChanged: (mouse) => {
                if (!pressed || !modal.draggable) return
                const p = cardDragArea.mapToItem(modal, mouse.x, mouse.y)
                modal.updateCardDrag(p.x, p.y)
            }
            onReleased: if (modal.draggable) modal.endCardDrag()
            onCanceled: if (modal.draggable) modal.endCardDrag()
        }

        ColumnLayout {
            id: dialogCol
            anchors {
                fill: parent
                topMargin: modal.topPadding
                bottomMargin: modal.bottomPadding
                leftMargin: modal.sidePadding
                rightMargin: modal.sidePadding
            }
            spacing: 0

            RowLayout {
                id: headerRow
                objectName: "modalHeaderRow"
                Layout.fillWidth: true
                Layout.fillHeight: false
                Layout.preferredHeight: 26
                Layout.maximumHeight: 26
                spacing: 8

                MText {
                    objectName: "modalTitleText"
                    Layout.fillWidth: true
                    Layout.alignment: Qt.AlignVCenter
                    text: modal.title
                    color: Theme.textPrimary
                    fontSize: Theme.fontSizeLg
                    fontWeight: Theme.weightEmphasis
                    elideRight: true
                }

                RowLayout {
                    id: headerActionSlot
                    Layout.alignment: Qt.AlignVCenter
                    spacing: 4
                    visible: children.length > 0
                }

                MIconButton {
                    Layout.alignment: Qt.AlignVCenter
                    iconName: "close"
                    circular: true
                    tooltipText: "关闭 (Esc)"
                    buttonSize: 26
                    iconSize: 13
                    onClicked: modal.closed()
                }
            }

            Rectangle {
                objectName: "modalHeaderDivider"
                Layout.fillWidth: true
                Layout.topMargin: modal.headerDividerGap
                Layout.bottomMargin: modal.bodyTopGap
                implicitHeight: 1
                color: Theme.borderDivider
            }

            ColumnLayout {
                id: bodyContainer
                Layout.fillWidth: true
                Layout.fillHeight: true
                spacing: 12
            }
        }

        // 右下角极简斜线缩放提示（仅可缩放弹窗展示，零视觉噪音）
        Item {
            visible: modal.resizable && modal.open
            anchors { right: parent.right; bottom: parent.bottom; rightMargin: 6; bottomMargin: 6 }
            width: 10; height: 10; z: 19
            opacity: modal.resizing ? 0.85 : 0.42
            Behavior on opacity { NumberAnimation { duration: Theme.animMicro } }

            Rectangle {
                width: 9; height: 1.2; radius: 0.6
                color: Theme.textMuted
                anchors.centerIn: parent
                rotation: -45
                antialiasing: true
            }
            Rectangle {
                width: 4.5; height: 1.2; radius: 0.6
                color: Theme.textMuted
                x: 4.5; y: 6.5
                rotation: -45
                antialiasing: true
            }
        }

        // 可缩放弹窗八向边缘与四角拖拽热区（仅当 resizable: true 时挂载）
        Repeater {
            model: modal.resizable ? [
                { l: true,  r: false, t: false, b: false, cur: Qt.SizeHorCursor },
                { l: false, r: true,  t: false, b: false, cur: Qt.SizeHorCursor },
                { l: false, r: false, t: true,  b: false, cur: Qt.SizeVerCursor },
                { l: false, r: false, t: false, b: true,  cur: Qt.SizeVerCursor },
                { l: true,  r: false, t: true,  b: false, cur: Qt.SizeFDiagCursor },
                { l: false, r: true,  t: true,  b: false, cur: Qt.SizeBDiagCursor },
                { l: true,  r: false, t: false, b: true,  cur: Qt.SizeBDiagCursor },
                { l: false, r: true,  t: false, b: true,  cur: Qt.SizeFDiagCursor }
            ] : []
            delegate: MouseArea {
                id: edgeZone
                required property var modelData
                readonly property bool isCorner: (edgeZone.modelData.l || edgeZone.modelData.r) && (edgeZone.modelData.t || edgeZone.modelData.b)
                readonly property int edgeSize: isCorner ? 12 : 7
                property real startMouseX: 0
                property real startMouseY: 0
                property real startCardX: 0
                property real startCardY: 0
                property real startCardW: 0
                property real startCardH: 0

                objectName: "modalResizeEdge_"
                    + (edgeZone.modelData.t ? "t" : (edgeZone.modelData.b ? "b" : ""))
                    + (edgeZone.modelData.l ? "l" : (edgeZone.modelData.r ? "r" : ""))
                visible: modal.open && modal.resizable
                enabled: modal.open && modal.resizable
                hoverEnabled: true
                preventStealing: true
                x: edgeZone.modelData.l ? -2 : (edgeZone.modelData.r ? modalCard.width - edgeSize + 2 : 10)
                y: edgeZone.modelData.t ? -2 : (edgeZone.modelData.b ? modalCard.height - edgeSize + 2 : 10)
                width: (edgeZone.modelData.l || edgeZone.modelData.r) ? edgeSize : Math.max(0, modalCard.width - 20)
                height: (edgeZone.modelData.t || edgeZone.modelData.b) ? edgeSize : Math.max(0, modalCard.height - 20)
                z: isCorner ? 22 : 20
                cursorShape: edgeZone.modelData.cur

                onPressed: (mouse) => {
                    const p = edgeZone.mapToItem(modal, mouse.x, mouse.y)
                    edgeZone.startMouseX = p.x
                    edgeZone.startMouseY = p.y
                    edgeZone.startCardX = modalCard.x
                    edgeZone.startCardY = modalCard.y
                    edgeZone.startCardW = modalCard.width
                    edgeZone.startCardH = modalCard.height
                    modal.resizing = true
                    mouse.accepted = true
                }
                onPositionChanged: (mouse) => {
                    if (!pressed) return
                    const p = edgeZone.mapToItem(modal, mouse.x, mouse.y)
                    const dx = p.x - edgeZone.startMouseX
                    const dy = p.y - edgeZone.startMouseY
                    const marginX = 18
                    const marginY = 24
                    const maxRight = Math.max(marginX + 240, modal.width - marginX)
                    const maxBottom = Math.max(marginY + 200, modal.height - marginY)
                    const minW = Math.min(modal.minDialogWidth, maxRight - marginX)
                    const minH = Math.min(modal.minDialogHeight, maxBottom - marginY)

                    let newX = edgeZone.startCardX
                    let newY = edgeZone.startCardY
                    let newW = edgeZone.startCardW
                    let newH = edgeZone.startCardH

                    if (edgeZone.modelData.r) {
                        newW = Math.max(minW, Math.min(maxRight - edgeZone.startCardX, edgeZone.startCardW + dx))
                    } else if (edgeZone.modelData.l) {
                        const fixedRight = edgeZone.startCardX + edgeZone.startCardW
                        newW = Math.max(minW, Math.min(fixedRight - marginX, edgeZone.startCardW - dx))
                        newX = fixedRight - newW
                    }

                    if (edgeZone.modelData.b) {
                        newH = Math.max(minH, Math.min(maxBottom - edgeZone.startCardY, edgeZone.startCardH + dy))
                    } else if (edgeZone.modelData.t) {
                        const fixedBottom = edgeZone.startCardY + edgeZone.startCardH
                        newH = Math.max(minH, Math.min(fixedBottom - marginY, edgeZone.startCardH - dy))
                        newY = fixedBottom - newH
                    }

                    modal._resizedWidth = Math.round(newW)
                    modal._resizedHeight = Math.round(newH)
                    modal.cardOffsetX = (newX + newW * 0.5) - modal.width * 0.5
                    modal.cardOffsetY = (newY + newH * 0.5) - modal.height * 0.5
                }
                onReleased: {
                    modal.resizing = false
                    if (modal._resizedWidth > 0 && modal._resizedHeight > 0) {
                        modal.resized(Math.round(modal._resizedWidth), Math.round(modal._resizedHeight))
                    }
                    modal.moved(Math.round(modal.cardOffsetX), Math.round(modal.cardOffsetY))
                    modal.bumpGlassCapture()
                }
                onCanceled: {
                    modal.resizing = false
                    modal.bumpGlassCapture()
                }
            }
        }
    }
}
