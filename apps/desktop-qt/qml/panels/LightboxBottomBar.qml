pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import MiaoPic

Item {
    id: barRoot

    property bool visibleBar: true
    property int currentIndex: 0
    property int totalCount: 0
    property string assetId: ""
    property string assetExt: ""
    property string fileName: ""
    property string dimensions: "—"
    property int zoomPercent: 100
    property bool isFitMode: true
    property bool lockZoom: false
    property int bgMode: 0
    property bool mirrorX: false
    property bool grayscaleMode: false
    property int gridMode: 0
    property bool eyedropperMode: false
    property bool annotateMode: false
    property bool cropSearchMode: false
    property int pinCount: 0
    property bool slideshowActive: false
    property bool filmstripOpen: false
    property bool isOffline: false

    readonly property bool popupOpen: previewPluginPopup.opened || previewPluginPopup.visible
    readonly property bool hovered: barHover.hovered || barRoot.popupOpen
    readonly property var pluginActions: {
        const _dep = PluginController.plugins
        return PluginController.previewBarActionsFor(barRoot.assetExt)
    }

    signal prevClicked()
    signal nextClicked()
    signal fitClicked()
    signal actualSizeClicked()
    signal toggleLockZoom()
    signal cycleBg()
    signal toggleMirror()
    signal rotateCwClicked()
    signal toggleGrayscale()
    signal cycleGrid()
    signal toggleEyedropper()
    signal toggleAnnotate()
    signal toggleCropSearch()
    signal toggleSlideshow()
    signal toggleFilmstrip()
    signal closeClicked()

    readonly property var gridLabels: ["构图", "三分", "黄金", "对角", "4×4"]
    readonly property var bgLabels: ["深黑", "中灰", "浅白", "透明"]
    function gridLabel(mode: int): string { return gridLabels[mode] || "构图" }
    function bgLabel(mode: int): string { return bgLabels[mode] || "深黑" }

    implicitWidth: capsule.implicitWidth
    implicitHeight: capsule.implicitHeight
    opacity: barRoot.visibleBar ? 1.0 : 0.0
    transform: Translate {
        y: barRoot.visibleBar ? 0 : 12
        Behavior on y { NumberAnimation { duration: 170; easing.type: Easing.OutCubic } }
    }
    Behavior on opacity { NumberAnimation { duration: 160; easing.type: Easing.OutCubic } }

    Item {
        id: capsule
        visible: barRoot.opacity > 0.01
        enabled: barRoot.visibleBar
        implicitWidth: Math.min(1320, barRow.implicitWidth + 24)
        implicitHeight: Theme.dockHeight

        GlassSurface {
            anchors.fill: parent
            enableBackdropBlur: false
            tintColor: Theme.glassHud
            borderColor: Theme.borderHud
            cornerRadius: Theme.radiusDock
            enableShadow: true
            enableHighlight: true
        }

        HoverHandler { id: barHover }

        RowLayout {
            id: barRow
            anchors.centerIn: parent
            spacing: 8

            // 左段：进度、文件名与缩放比例
            RowLayout {
                spacing: 6
                MPill { label: (barRoot.totalCount > 0 ? (barRoot.currentIndex + 1) : 0) + " / " + barRoot.totalCount; active: true }
                MText { Layout.maximumWidth: 160; text: barRoot.fileName; color: Theme.textBody; fontSize: Theme.fontSizeXs; elideRight: true }
                MText { text: barRoot.dimensions; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
                MPill { label: barRoot.isFitMode ? ("适应 " + barRoot.zoomPercent + "%") : (barRoot.zoomPercent + "%"); active: !barRoot.isFitMode }
            }

            Rectangle { implicitWidth: 1; implicitHeight: 18; color: Theme.borderSubtle }

            // 中段：翻图、缩放控制、4 态底色、镜像与胶片条
            RowLayout {
                spacing: 3

                MIconButton { iconName: "chevron-left"; tooltipText: "上一张 (←)"; buttonSize: 26; enabled: barRoot.currentIndex > 0; onClicked: barRoot.prevClicked() }
                MIconButton { iconName: "chevron-right"; tooltipText: "下一张 (→)"; buttonSize: 26; enabled: barRoot.currentIndex + 1 < barRoot.totalCount; onClicked: barRoot.nextClicked() }
                MButton { text: "适应"; compact: true; variant: "ghost"; active: barRoot.isFitMode; onClicked: barRoot.fitClicked() }
                MButton { text: "100%"; compact: true; variant: "ghost"; active: !barRoot.isFitMode; onClicked: barRoot.actualSizeClicked() }
                MIconButton { iconName: "lock"; tooltipText: "锁定缩放比例 (L)"; buttonSize: 26; active: barRoot.lockZoom; onClicked: barRoot.toggleLockZoom() }
                MButton { text: "底:" + barRoot.bgLabel(barRoot.bgMode); compact: true; variant: "ghost"; onClicked: barRoot.cycleBg() }
                MIconButton { iconName: "flip-h"; tooltipText: "水平翻转 (H)"; buttonSize: 26; active: barRoot.mirrorX; onClicked: barRoot.toggleMirror() }
                MIconButton { iconName: "rotate-cw"; tooltipText: "旋转 90° (R)"; buttonSize: 26; onClicked: barRoot.rotateCwClicked() }
                MButton { text: "灰阶"; compact: true; variant: "ghost"; active: barRoot.grayscaleMode; onClicked: barRoot.toggleGrayscale() }
                MButton { text: barRoot.gridLabel(barRoot.gridMode); compact: true; variant: "ghost"; active: barRoot.gridMode > 0; onClicked: barRoot.cycleGrid() }
                MButton { text: "吸管"; compact: true; variant: "ghost"; active: barRoot.eyedropperMode; onClicked: barRoot.toggleEyedropper() }
                MButton { text: barRoot.pinCount > 0 ? ("图钉 " + barRoot.pinCount) : "图钉"; compact: true; variant: "ghost"; active: barRoot.annotateMode; onClicked: barRoot.toggleAnnotate() }
                MButton { text: "局部搜图"; compact: true; variant: "ghost"; active: barRoot.cropSearchMode; enabled: !barRoot.isOffline; onClicked: barRoot.toggleCropSearch() }
                MIconButton { iconName: barRoot.slideshowActive ? "pause" : "play"; tooltipText: "幻灯片播放 (P)"; buttonSize: 26; active: barRoot.slideshowActive; onClicked: barRoot.toggleSlideshow() }
                MIconButton { iconName: "filmstrip"; tooltipText: "底片条 (F)"; buttonSize: 26; active: barRoot.filmstripOpen; onClicked: barRoot.toggleFilmstrip() }
            }

            Rectangle { implicitWidth: 1; implicitHeight: 18; color: Theme.borderSubtle }

            // 右段：桌面流转（复制位图 / 拖出原图 / 资源管理器定位 / 系统默认打开）+ 检查器 + 关闭
            RowLayout {
                spacing: 4

                MIconButton {
                    iconName: "copy"; tooltipText: "复制图片 (Ctrl+C)"; buttonSize: 26
                    enabled: !barRoot.isOffline && barRoot.assetId.length > 0 && !TransferController.busyCopy
                    onClicked: TransferController.copyBitmapToClipboard(barRoot.assetId)
                }

                // 原生 QDrag 拖出真实原图手柄（按住拖向 Photoshop / Figma / 浏览器 / 微信）
                Rectangle {
                    id: dragOutPill
                    implicitWidth: dragLbl.implicitWidth + 14; implicitHeight: 24; radius: Theme.radiusSm
                    color: dragMouse.pressed ? Theme.bgPressed : (dragMouse.containsMouse ? Theme.bgHover : Theme.bgChip)
                    border.width: 1; border.color: dragMouse.containsMouse ? Theme.borderStrong : Theme.borderSubtle
                    opacity: barRoot.isOffline ? 0.45 : 1.0
                    scale: (dragMouse.pressed && !barRoot.isOffline) ? 0.97 : 1.0
                    Behavior on color { ColorAnimation { duration: Theme.animMicro } }
                    Behavior on border.color { ColorAnimation { duration: Theme.animMicro } }
                    Behavior on scale { NumberAnimation { duration: 95; easing.type: Easing.OutCubic } }

                    MText { id: dragLbl; anchors.centerIn: parent; text: "↗ 拖出原图"; color: dragMouse.containsMouse ? Theme.textPrimary : Theme.textBody; fontSize: Theme.fontSizeXs }

                    MouseArea {
                        id: dragMouse
                        anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.OpenHandCursor
                        enabled: !barRoot.isOffline && barRoot.assetId.length > 0
                        property real startX: 0; property real startY: 0; property bool dragged: false
                        onPressed: (m) => { startX = m.x; startY = m.y; dragged = false }
                        onPositionChanged: (m) => {
                            if (!pressed || dragged) return
                            if (Math.abs(m.x - startX) >= 4 || Math.abs(m.y - startY) >= 4) {
                                dragged = true
                                TransferController.startExternalFileDrag([barRoot.assetId], dragOutPill)
                            }
                        }
                        onClicked: AppShellController.showToast("按住“↗ 拖出原图”可直接拖到其他软件", "info")
                    }
                }

                MIconButton {
                    iconName: "folder"; iconSize: 14; tooltipText: "在文件夹中显示"; buttonSize: 26
                    enabled: !barRoot.isOffline && barRoot.assetId.length > 0
                    onClicked: TransferController.revealInExplorer(barRoot.assetId)
                }
                MIconButton {
                    iconName: "external"; tooltipText: "用默认应用打开"; buttonSize: 26
                    enabled: !barRoot.isOffline && barRoot.assetId.length > 0
                    onClicked: TransferController.openWithDefaultApp(barRoot.assetId)
                }

                MButton {
                    id: previewPluginBtn
                    visible: barRoot.pluginActions.length > 0
                    text: PluginController.running ? "插件中..." : "⚡ 插件"
                    compact: true; variant: "ghost"; active: previewPluginPopup.opened
                    enabled: !barRoot.isOffline && barRoot.assetId.length > 0 && !PluginController.running
                    onClicked: {
                        if (barRoot.pluginActions.length === 1) {
                            const act = barRoot.pluginActions[0]
                            PluginController.runAction(String(act.pluginId), String(act.id), [barRoot.assetId], ({}), "previewBar")
                        } else {
                            previewPluginPopup.opened ? previewPluginPopup.close() : previewPluginPopup.open()
                        }
                    }

                    Popup {
                        id: previewPluginPopup
                        x: Math.round((previewPluginBtn.width - width) * 0.5)
                        y: -implicitHeight - 10
                        width: 210; padding: 4; modal: false; focus: true; popupType: Popup.Item
                        closePolicy: Popup.CloseOnEscape | Popup.CloseOnPressOutsideParent

                        background: GlassSurface {
                            enableBackdropBlur: false
                            tintColor: Theme.bgPopover; borderColor: Theme.borderHud
                            cornerRadius: Theme.radiusSm; enableShadow: true; enableHighlight: true
                        }

                        contentItem: ColumnLayout {
                            spacing: 2
                            Repeater {
                                model: barRoot.pluginActions
                                delegate: Rectangle {
                                    id: pActRow
                                    required property var modelData
                                    Layout.fillWidth: true; implicitHeight: 28; radius: Theme.radiusXs
                                    color: pActMouse.pressed ? Theme.bgPressed : (pActMouse.containsMouse ? Theme.bgHover : "transparent")
                                    Behavior on color { ColorAnimation { duration: Theme.animMicro } }

                                    MText {
                                        anchors { verticalCenter: parent.verticalCenter; left: parent.left; right: parent.right; leftMargin: 8; rightMargin: 8 }
                                        text: "⚡ " + String(pActRow.modelData.title)
                                        color: Theme.textBody; fontSize: Theme.fontSizeXs; elideRight: true
                                    }
                                    MouseArea {
                                        id: pActMouse
                                        anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor
                                        onClicked: {
                                            previewPluginPopup.close()
                                            PluginController.runAction(String(pActRow.modelData.pluginId), String(pActRow.modelData.id), [barRoot.assetId], ({}), "previewBar")
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                MIconButton {
                    iconName: "info"; tooltipText: "属性检查器 (I)"; buttonSize: 26
                    active: AppShellController.inspectorOpen
                    onClicked: AppShellController.toggleInspector()
                }
                MIconButton {
                    iconName: "close"; tooltipText: "关闭预览 (Space / Esc)"; buttonSize: 26
                    onClicked: barRoot.closeClicked()
                }
            }
        }
    }
}
