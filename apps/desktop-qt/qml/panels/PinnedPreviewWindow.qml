pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Window {
    id: pinWin

    property string assetId: ""
    property real imgZoom: 1.0
    property real winOpacity: 1.0
    property var cachedMeta: ({})
    property bool maximizedState: false
    property var normalGeometry: null

    readonly property var meta: pinWin.cachedMeta

    function toggleMaximize(): void {
        if (!pinWin.maximizedState) {
            pinWin.normalGeometry = { x: pinWin.x, y: pinWin.y, width: pinWin.width, height: pinWin.height }
            const avail = AppShellController.windowAvailableGeometry(pinWin)
            if (avail && Number(avail.width) >= pinWin.minimumWidth && Number(avail.height) >= pinWin.minimumHeight) {
                pinWin.x = Number(avail.x)
                pinWin.y = Number(avail.y)
                pinWin.width = Number(avail.width)
                pinWin.height = Number(avail.height)
                pinWin.maximizedState = true
                return
            }
            pinWin.showMaximized()
            pinWin.maximizedState = true
            return
        }
        pinWin.maximizedState = false
        if (pinWin.visibility === Window.Maximized) {
            pinWin.showNormal()
        }
        if (pinWin.normalGeometry) {
            pinWin.x = Number(pinWin.normalGeometry.x)
            pinWin.y = Number(pinWin.normalGeometry.y)
            pinWin.width = Number(pinWin.normalGeometry.width)
            pinWin.height = Number(pinWin.normalGeometry.height)
        }
    }

    function resolveAssetMeta(id: string): var {
        if (!id || id.length === 0) return ({})
        const live = LibraryController.assetById(id)
        if (live && live.id) return live
        if (pinWin.cachedMeta && String(pinWin.cachedMeta.id || "") === id) return pinWin.cachedMeta
        return {
            id: id,
            fileName: "置顶参考",
            previewUrl: "image://miaopic-preview/asset/" + id
        }
    }

    onClosing: {
        pinWin.maximizedState = false
        pinWin.normalGeometry = null
        pinWin.assetId = ""
        pinWin.cachedMeta = ({})
    }

    Connections {
        target: LibraryController
        function onSnapshotChanged(): void {
            if (!pinWin.visible || pinWin.assetId.length === 0) return
            const live = LibraryController.assetById(pinWin.assetId)
            if (live && live.id) pinWin.cachedMeta = live
        }
        function onLibraryAboutToSwitch(): void {
            if (pinWin.visible) pinWin.close()
        }
    }

    Connections {
        target: OrganizeController
        function onAssetsRemoved(removedIds: var, mode: string): void {
            if (!pinWin.visible || mode === "restore" || pinWin.assetId.length === 0 || !removedIds) return
            if (removedIds.indexOf(pinWin.assetId) >= 0) pinWin.close()
        }
    }

    function openAsset(id: string): void {
        if (!id || id.length === 0) return
        pinWin.assetId = id
        pinWin.cachedMeta = pinWin.resolveAssetMeta(id)
        pinWin.imgZoom = 1.0
        pinWin.winOpacity = 1.0
        pinWin.show()
        pinWin.raise()
    }

    width: 460; height: 460
    minimumWidth: 220; minimumHeight: 220
    visible: false
    opacity: pinWin.winOpacity
    color: Theme.bgCanvas
    flags: Qt.Window | Qt.WindowStaysOnTopHint | Qt.FramelessWindowHint
    title: "置顶参考图"

    Shortcut {
        sequences: [StandardKey.Cancel]
        onActivated: pinWin.close()
    }
    Shortcut {
        sequence: ShortcutRegistry.seqToggleMaximize
        context: Qt.WindowShortcut
        enabled: !AppShellController.shortcutRecording
        onActivated: pinWin.toggleMaximize()
    }

    Rectangle {
        id: frame
        anchors.fill: parent
        color: Theme.bgCanvas
        border.width: pinWin.maximizedState ? 0 : 1
        border.color: Theme.borderStrong

        ColumnLayout {
            anchors.fill: parent
            spacing: 0

            // 极简拖拽标题栏（支持双击最大化/还原与最大化态拖拽还原）
            Rectangle {
                Layout.fillWidth: true
                implicitHeight: 32
                color: Theme.bgChrome

                MouseArea {
                    anchors.fill: parent
                    property real pressX: 0
                    property real pressY: 0
                    property bool dragStarted: false
                    onPressed: (m) => {
                        if (m.button !== Qt.LeftButton) return
                        pressX = m.x
                        pressY = m.y
                        dragStarted = false
                    }
                    onPositionChanged: (m) => {
                        if (!pressed || dragStarted) return
                        if (Math.abs(m.x - pressX) >= 4 || Math.abs(m.y - pressY) >= 4) {
                            dragStarted = true
                            if (pinWin.maximizedState && pinWin.normalGeometry) {
                                const ratioX = pinWin.width > 0 ? Math.max(0.1, Math.min(0.9, pressX / pinWin.width)) : 0.5
                                const nw = Number(pinWin.normalGeometry.width)
                                const nh = Number(pinWin.normalGeometry.height)
                                const gx = pinWin.x + m.x
                                const gy = pinWin.y + m.y
                                pinWin.maximizedState = false
                                pinWin.width = nw
                                pinWin.height = nh
                                pinWin.x = Math.round(gx - nw * ratioX)
                                pinWin.y = Math.round(gy - pressY)
                            }
                            pinWin.startSystemMove()
                        }
                    }
                    onDoubleClicked: (m) => {
                        if (m.button === Qt.LeftButton) pinWin.toggleMaximize()
                    }
                }

                RowLayout {
                    anchors { fill: parent; leftMargin: 8; rightMargin: 6 }
                    spacing: 6

                    MIcon {
                        Layout.alignment: Qt.AlignVCenter
                        name: "pin"
                        size: 13
                        color: Theme.accentText
                    }
                    MText {
                        Layout.fillWidth: true
                        text: pinWin.meta && pinWin.meta.fileName ? String(pinWin.meta.fileName) : "置顶参考"
                        color: Theme.textPrimary; fontSize: Theme.fontSizeXs; fontWeight: Theme.weightEmphasis; elideRight: true
                    }
                    MButton {
                        id: opacityToggleBtn
                        text: Math.round(pinWin.winOpacity * 100) + "%"
                        compact: true; pill: true; variant: "ghost"
                        onClicked: pinWin.winOpacity = pinWin.winOpacity > 0.9 ? 0.72 : (pinWin.winOpacity > 0.6 ? 0.45 : 1.0)
                        MTooltip { visible: opacityToggleBtn.hovered; text: "循环切换窗口透明度 (100% / 72% / 45%)" }
                    }
                    MIconButton {
                        objectName: "pinnedPreviewMaxBtn"
                        iconName: pinWin.maximizedState ? "win-restore" : "win-max"
                        iconSize: 12
                        circular: true
                        active: pinWin.maximizedState
                        tooltipText: (pinWin.maximizedState ? "还原窗口 (" : "最大化窗口 (")
                            + ShortcutRegistry.formatDisplay(ShortcutRegistry.seqToggleMaximize) + ")"
                        buttonSize: 24
                        onClicked: pinWin.toggleMaximize()
                    }
                    MIconButton { iconName: "close"; iconSize: 12; circular: true; tooltipText: "关闭置顶窗口 (Esc)"; buttonSize: 24; onClicked: pinWin.close() }
                }
            }

            Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderDivider }

            Item {
                Layout.fillWidth: true; Layout.fillHeight: true; clip: true

                Image {
                    anchors.centerIn: parent
                    width: parent.width * pinWin.imgZoom
                    height: parent.height * pinWin.imgZoom
                    asynchronous: true; cache: false; smooth: true
                    fillMode: Image.PreserveAspectFit
                    sourceSize: Qt.size(2560, 2560)
                    source: (pinWin.visible && pinWin.meta && pinWin.meta.previewUrl) ? String(pinWin.meta.previewUrl) : ""
                }

                MouseArea {
                    anchors.fill: parent
                    onPressed: if (!pinWin.maximizedState) pinWin.startSystemMove()
                    onDoubleClicked: pinWin.imgZoom = 1.0
                    onWheel: (w) => {
                        const f = w.angleDelta.y > 0 ? 1.15 : (1.0 / 1.15)
                        pinWin.imgZoom = Math.max(0.5, Math.min(8.0, pinWin.imgZoom * f))
                    }
                }
            }
        }

        // 无边框置顶窗口八向边缘缩放热区（避免 `Qt.FramelessWindowHint` 下无法拉伸窗口；最大化时自动停用）
        Repeater {
            model: [
                { l: true,  r: false, t: false, b: false, cur: Qt.SizeHorCursor,   edges: Qt.LeftEdge },
                { l: false, r: true,  t: false, b: false, cur: Qt.SizeHorCursor,   edges: Qt.RightEdge },
                { l: false, r: false, t: true,  b: false, cur: Qt.SizeVerCursor,   edges: Qt.TopEdge },
                { l: false, r: false, t: false, b: true,  cur: Qt.SizeVerCursor,   edges: Qt.BottomEdge },
                { l: true,  r: false, t: true,  b: false, cur: Qt.SizeFDiagCursor, edges: Qt.LeftEdge | Qt.TopEdge },
                { l: false, r: true,  t: true,  b: false, cur: Qt.SizeBDiagCursor, edges: Qt.RightEdge | Qt.TopEdge },
                { l: true,  r: false, t: false, b: true,  cur: Qt.SizeBDiagCursor, edges: Qt.LeftEdge | Qt.BottomEdge },
                { l: false, r: true,  t: false, b: true,  cur: Qt.SizeFDiagCursor, edges: Qt.RightEdge | Qt.BottomEdge }
            ]
            delegate: MouseArea {
                id: edgeZone
                required property var modelData
                readonly property bool isCorner: (edgeZone.modelData.l || edgeZone.modelData.r) && (edgeZone.modelData.t || edgeZone.modelData.b)
                readonly property int edgeSize: isCorner ? 8 : 6

                visible: !pinWin.maximizedState
                enabled: !pinWin.maximizedState
                x: edgeZone.modelData.l ? 0 : (edgeZone.modelData.r ? frame.width - edgeSize : 8)
                y: edgeZone.modelData.t ? 0 : (edgeZone.modelData.b ? frame.height - edgeSize : 8)
                width: (edgeZone.modelData.l || edgeZone.modelData.r) ? edgeSize : Math.max(0, frame.width - 16)
                height: (edgeZone.modelData.t || edgeZone.modelData.b) ? edgeSize : Math.max(0, frame.height - 16)
                z: isCorner ? 21 : 20
                cursorShape: edgeZone.modelData.cur
                onPressed: pinWin.startSystemResize(edgeZone.modelData.edges)
            }
        }
    }
}
