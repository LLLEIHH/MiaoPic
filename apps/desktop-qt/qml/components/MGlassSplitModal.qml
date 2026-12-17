// MGlassSplitModal.qml — Monolith Glass 统一磨砂弹窗基座（遮罩 + 滚轮拦截 + 静态抓拍 GlassSurface + 可选 196px 左右分栏）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: modal

    property bool open: false
    property Item backdropSource: null
    property bool splitLayout: true
    property real maxModalWidth: 820
    property real maxModalHeight: 584
    property real horizontalMargin: 48
    property real verticalMargin: 56
    // < 0 表示垂直居中；>= 0 表示距顶部固定偏移（如命令面板）
    property real topOffset: -1
    // > 0 时使用显式卡片高度（仍受 maxModalHeight 上限约束）
    property real explicitHeight: -1
    property real sidebarWidth: 196
    property string sidebarIcon: ""
    property string sidebarTitle: ""
    property color fallbackTintColor: Theme.isDark ? "#F0121216" : "#F5F4F4F7"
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

    Component.onCompleted: modal.bumpGlassCapture()
    onOpenChanged: modal.bumpGlassCapture()
    onWidthChanged: modal.bumpGlassCapture()
    onHeightChanged: modal.bumpGlassCapture()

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

    // 背景半透明遮罩（点击关闭 + 拦截滚轮防穿透；关闭动效期立即放行底层事件）
    Rectangle {
        id: scrimRect
        anchors.fill: parent
        color: Theme.overlayScrim
        opacity: modal.open ? 1.0 : 0.0
        Behavior on opacity { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }

        MouseArea {
            anchors.fill: parent
            enabled: modal.open
            hoverEnabled: true
            onClicked: if (modal.closeOnBackdrop) modal.closed()
            onWheel: (wheel) => { wheel.accepted = true }
        }
    }

    // 居中或顶偏磨砂主卡片
    Item {
        id: shellFrame
        x: Math.round((parent.width - width) * 0.5)
        y: modal.topOffset >= 0 ? modal.topOffset : Math.round((parent.height - height) * 0.5)
        width: Math.min(modal.maxModalWidth, Math.max(240, parent.width - modal.horizontalMargin))
        height: modal.explicitHeight > 0
            ? Math.min(modal.maxModalHeight, modal.explicitHeight)
            : Math.min(modal.maxModalHeight, Math.max(200, parent.height - modal.verticalMargin))
        opacity: modal.open ? 1.0 : 0.0
        scale: modal.open ? 1.0 : 0.97
        Behavior on opacity { NumberAnimation { duration: Theme.animModal; easing.type: Easing.OutCubic } }
        Behavior on scale { NumberAnimation { duration: Theme.animModal; easing.type: Easing.OutCubic } }

        onWidthChanged: modal.bumpGlassCapture()
        onHeightChanged: modal.bumpGlassCapture()

        GlassSurface {
            id: modalGlass
            anchors.fill: parent
            backdropSource: modal.backdropSource
            enableBackdropBlur: modal.backdropSource !== null
            liveBackdrop: false
            captureEpoch: modal.glassEpoch
            tintColor: modal.backdropSource !== null
                ? (Theme.isDark ? "#B5121217" : "#CCF4F4F8")
                : modal.fallbackTintColor
            borderColor: Theme.borderHud
            cornerRadius: Theme.radiusInspector
            enableShadow: true
            enableHighlight: true
            shadowOffsetY: Theme.isDark ? 9.0 : 7.0
            shadowBlur: Theme.isDark ? 20.0 : 16.0
        }

        // 拦截点击、悬停与滚轮事件，防止穿透至底层画廊/白板
        MouseArea {
            anchors.fill: parent
            enabled: modal.open
            hoverEnabled: true
            onWheel: (wheel) => { wheel.accepted = true }
        }

        // 内层圆角内容容器（内缩 1px，严格位于 GlassSurface 连续圆角外描边内侧）
        Item {
            anchors.fill: parent
            anchors.margins: 1

            RowLayout {
                anchors.fill: parent
                spacing: 0

                // 可选 196px 左侧导航分栏
                Rectangle {
                    visible: modal.splitLayout
                    Layout.fillHeight: true
                    Layout.preferredWidth: modal.sidebarWidth
                    topLeftRadius: Theme.radiusInspector - 1
                    bottomLeftRadius: Theme.radiusInspector - 1
                    topRightRadius: 0
                    bottomRightRadius: 0
                    antialiasing: true
                    color: Theme.isDark ? "#2B0C0C0E" : "#33E6E6EA"
                    Behavior on color { ColorAnimation { duration: Theme.animNormal } }

                    ColumnLayout {
                        anchors.fill: parent
                        spacing: 0

                        // 左上标题区（与右侧顶栏 52px 等高对齐）
                        Item {
                            visible: modal.sidebarTitle.length > 0 || modal.sidebarIcon.length > 0
                            Layout.fillWidth: true
                            implicitHeight: 52

                            RowLayout {
                                anchors { fill: parent; leftMargin: 16; rightMargin: 12 }
                                spacing: 8

                                Rectangle {
                                    visible: modal.sidebarIcon.length > 0
                                    Layout.alignment: Qt.AlignVCenter
                                    implicitWidth: 26
                                    implicitHeight: 26
                                    radius: 7
                                    color: Theme.accentSoft
                                    border.width: 1
                                    border.color: Theme.accentRing
                                    MIcon {
                                        anchors.centerIn: parent
                                        name: modal.sidebarIcon
                                        size: 14
                                        color: Theme.accentText
                                    }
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

                // 中间 1px 竖分割线
                Rectangle {
                    visible: modal.splitLayout
                    Layout.fillHeight: true
                    implicitWidth: 1
                    color: Theme.borderSubtle
                }

                // 右侧 / 全宽主内容槽
                Item {
                    id: mainSlot
                    Layout.fillWidth: true
                    Layout.fillHeight: true
                    Layout.minimumWidth: 0
                }
            }

            // 内框顶层覆盖槽（如拖入导入提示遮罩）
            Item {
                id: overlaySlot
                anchors.fill: parent
                visible: children.length > 0
            }
        }
    }
}
