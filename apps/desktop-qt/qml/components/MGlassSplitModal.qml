// MGlassSplitModal.qml — Atelier 统一磨砂分栏弹窗基座（流畅升起+缩放进场 + 静态背景模糊 + 建筑感分栏）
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
    property bool splitLayout: true
    property real maxModalWidth: 880
    property real maxModalHeight: 640
    property real horizontalMargin: 48
    property real verticalMargin: 56
    // < 0 表示垂直居中；>= 0 表示距顶部固定偏移（如命令面板）
    property real topOffset: -1
    // > 0 时使用显式卡片高度（仍受 maxModalHeight 上限约束）
    property real explicitHeight: -1
    property real sidebarWidth: 204
    property string sidebarIcon: ""
    property string sidebarTitle: ""
    property color fallbackTintColor: Theme.bgModalFallback
    property bool closeOnBackdrop: true
    property bool closeOnEscape: true
    property int glassEpoch: 0

    property alias sidebarContent: sidebarSlot.data
    default property alias mainContent: mainSlot.data
    property alias frameOverlay: overlaySlot.data

    signal closed()

    function bumpGlassCapture(): void {
        if (modal.open) modal.glassEpoch += 1
    }

    anchors.fill: parent
    visible: modal.open || scrimRect.opacity > 0.01
    enabled: modal.open
    z: 80

    Accessible.role: Accessible.Dialog
    Accessible.name: modal.sidebarTitle

    Component.onCompleted: {
        Qt.callLater(() => { modal._appeared = true })
        modal.bumpGlassCapture()
        if (modal.open) openSettleTimer.restart()
    }
    onOpenChanged: {
        modal.bumpGlassCapture()
        if (modal.open) openSettleTimer.restart()
        else openSettleTimer.stop()
    }
    onWidthChanged: modal.bumpGlassCapture()
    onHeightChanged: modal.bumpGlassCapture()

    // 进场微抬与缩放动画落定后补抓一次精确像素对齐背景，避免 10px 垂直偏移残影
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

    Keys.onEscapePressed: (ev) => {
        if (modal.closeOnEscape && modal.open) {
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
            onClicked: if (modal.closeOnBackdrop) modal.closed()
            onWheel: (wheel) => { wheel.accepted = true }
        }
    }

    Item {
        id: shellFrame
        x: Math.round((parent.width - width) * 0.5)
        y: modal.topOffset >= 0 ? modal.topOffset : Math.round((parent.height - height) * 0.5)
        width: Math.min(modal.maxModalWidth, Math.max(240, parent.width - modal.horizontalMargin))
        height: modal.explicitHeight > 0
            ? Math.min(modal.maxModalHeight, modal.explicitHeight)
            : Math.min(modal.maxModalHeight, Math.max(200, parent.height - modal.verticalMargin))
        opacity: modal.visualOpen ? 1.0 : 0.0
        scale: modal.visualOpen ? 1.0 : 0.97
        transform: Translate {
            y: modal.visualOpen ? 0 : (modal.topOffset >= 0 ? -10 : 10)
            Behavior on y { NumberAnimation { duration: modal.visualOpen ? Theme.animModal : Theme.animExit; easing.type: Easing.OutQuart } }
        }
        Behavior on opacity { NumberAnimation { duration: modal.visualOpen ? Theme.animFast : Theme.animExit; easing.type: Easing.OutCubic } }
        Behavior on scale { NumberAnimation { duration: modal.visualOpen ? Theme.animModal : Theme.animExit; easing.type: Easing.OutQuart } }

        onWidthChanged: modal.bumpGlassCapture()
        onHeightChanged: modal.bumpGlassCapture()

        GlassSurface {
            id: modalGlass
            objectName: "splitModalGlass"
            anchors.fill: parent
            backdropSource: modal.backdropSource
            enableBackdropBlur: modal.backdropSource !== null
            liveBackdrop: false
            captureEpoch: modal.glassEpoch
            tintColor: modal.backdropSource !== null
                ? Theme.glassModal
                : modal.fallbackTintColor
            luminosityOpacity: Theme.glassModalLuminosity
            borderColor: Theme.borderHud
            cornerRadius: Theme.radiusInspector
            enableShadow: true
            enableHighlight: true
            shadowOffsetY: Theme.isDark ? 12.0 : 9.0
            shadowBlur: Theme.isDark ? 24.0 : 20.0
        }

        MouseArea {
            anchors.fill: parent
            enabled: modal.open
            hoverEnabled: true
            onWheel: (wheel) => { wheel.accepted = true }
        }

        Item {
            anchors.fill: parent
            anchors.margins: 1

            RowLayout {
                anchors.fill: parent
                spacing: 0

                Rectangle {
                    visible: modal.splitLayout
                    Layout.fillHeight: true
                    Layout.preferredWidth: modal.sidebarWidth
                    topLeftRadius: Theme.radiusInspector - 1
                    bottomLeftRadius: Theme.radiusInspector - 1
                    topRightRadius: 0
                    bottomRightRadius: 0
                    antialiasing: true
                    color: Theme.bgModalSidebar
                    Behavior on color { ColorAnimation { duration: Theme.animNormal } }

                    ColumnLayout {
                        anchors.fill: parent
                        spacing: 0

                        Item {
                            visible: modal.sidebarTitle.length > 0 || modal.sidebarIcon.length > 0
                            Layout.fillWidth: true
                            implicitHeight: 54

                            RowLayout {
                                anchors { fill: parent; leftMargin: 18; rightMargin: 12 }
                                spacing: 9

                                MIcon {
                                    visible: modal.sidebarIcon.length > 0
                                    Layout.alignment: Qt.AlignVCenter
                                    name: modal.sidebarIcon
                                    size: 16
                                    color: Theme.accentText
                                }

                                MText {
                                    Layout.fillWidth: true
                                    Layout.alignment: Qt.AlignVCenter
                                    text: modal.sidebarTitle
                                    color: Theme.textPrimary
                                    fontSize: Theme.fontSizeMd
                                    fontWeight: Theme.weightEmphasis
                                    elideRight: true
                                }
                            }
                        }

                        Rectangle {
                            visible: modal.sidebarTitle.length > 0 || modal.sidebarIcon.length > 0
                            Layout.fillWidth: true
                            implicitHeight: 1
                            color: Theme.borderSubtle
                        }

                        ColumnLayout {
                            id: sidebarSlot
                            Layout.fillWidth: true
                            Layout.fillHeight: true
                            spacing: 0
                        }
                    }
                }

                Rectangle {
                    visible: modal.splitLayout
                    Layout.fillHeight: true
                    implicitWidth: 1
                    color: Theme.borderSubtle
                }

                Item {
                    id: mainSlot
                    Layout.fillWidth: true
                    Layout.fillHeight: true
                    Layout.minimumWidth: 0
                }
            }

            Item {
                id: overlaySlot
                anchors.fill: parent
                visible: children.length > 0
            }
        }
    }
}
