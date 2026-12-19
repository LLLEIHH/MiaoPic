// BottomDock.qml — Monolith Glass 底部 46px 常驻悬浮磨砂 Dock（使用 GlassSurface，距底 14px）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: dockRoot

    property Item backdropSource: null
    property bool scrollThrottled: false
    property int selectedCount: 0
    property var selectedAssetIds: []
    property int currentRating: 0
    property bool sortMenuOpen: false
    readonly property bool popoverOpen: sortMenuOpen
    property int sortGlassEpoch: 0

    signal requestOpenLightbox()

    function openSortMenu(): void {
        sortCloseTimer.stop()
        if (!dockRoot.sortMenuOpen) dockRoot.sortMenuOpen = true
        dockRoot.sortGlassEpoch += 1
    }
    function scheduleSortMenuClose(): void { sortCloseTimer.restart() }
    function closePopovers(): void { sortCloseTimer.stop(); dockRoot.sortMenuOpen = false }

    onVisibleChanged: if (!visible) dockRoot.closePopovers()
    onXChanged: if (dockRoot.sortMenuOpen) dockRoot.sortGlassEpoch += 1
    onYChanged: if (dockRoot.sortMenuOpen) dockRoot.sortGlassEpoch += 1

    Timer {
        id: sortCloseTimer
        interval: 160
        repeat: false
        onTriggered: if (!sortBtnHover.hovered && !sortPopoverHover.hovered) dockRoot.sortMenuOpen = false
    }

    readonly property int displayedRating: (dockRoot.selectedAssetIds && dockRoot.selectedAssetIds.length > 0)
        ? dockRoot.currentRating : AppShellController.activeRating

    implicitWidth: dockRow.implicitWidth + 24
    implicitHeight: Theme.dockHeight
    width: implicitWidth
    height: Theme.dockHeight

    GlassSurface {
        anchors.fill: parent
        backdropSource: dockRoot.backdropSource
        throttleActive: dockRoot.scrollThrottled
        tintColor: Theme.glassHud
        borderColor: Theme.borderHud
        cornerRadius: Theme.radiusDock
        enableShadow: true
    }

    MouseArea {
        anchors.fill: parent
        acceptedButtons: Qt.AllButtons
        onWheel: (w) => { w.accepted = true }
    }

    RowLayout {
        id: dockRow
        anchors.centerIn: parent
        spacing: 8

        // 左段：三态排版引擎切换（瀑布流 / 网格 / 等高行，带平滑滑动胶囊）
        Rectangle {
            id: modeSeg
            property bool pillReady: false
            readonly property int activeModeIndex: AppShellController.activeViewMode === "grid" ? 1
                : (AppShellController.activeViewMode === "adaptive" ? 2 : 0)
            readonly property Item activeModeItem: modeRepeater.count > activeModeIndex ? modeRepeater.itemAt(activeModeIndex) : null

            Component.onCompleted: Qt.callLater(() => { modeSeg.pillReady = true })

            implicitWidth: modeRow.implicitWidth + 6; implicitHeight: 34; radius: Theme.radiusSm
            color: Theme.bgChip; border.width: 1; border.color: Theme.borderSubtle

            // 共享滑动活跃胶囊
            Rectangle {
                id: activeModePill
                visible: modeSeg.activeModeItem !== null && modeSeg.activeModeItem.width > 0
                x: modeSeg.activeModeItem ? (modeRow.x + modeSeg.activeModeItem.x) : 3
                y: 3
                width: modeSeg.activeModeItem ? modeSeg.activeModeItem.width : 58
                height: 28
                radius: Theme.radiusXs
                color: Theme.bgCard
                border.width: 1
                border.color: Theme.borderCard

                Behavior on x { enabled: modeSeg.pillReady; NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }
                Behavior on width { enabled: modeSeg.pillReady; NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }
                Behavior on color { ColorAnimation { duration: Theme.animNormal } }

                Rectangle {
                    anchors { left: parent.left; right: parent.right; top: parent.top; margins: 1 }
                    height: 1; radius: Theme.radiusXs
                    color: Theme.highlightTop
                    opacity: Theme.isDark ? 0.35 : 0.7
                }
            }

            RowLayout {
                id: modeRow
                anchors.centerIn: parent; spacing: 2

                Repeater {
                    id: modeRepeater
                    model: [
                        { id: "masonry", icon: "masonry", label: "瀑布流" },
                        { id: "grid", icon: "all", label: "网格" },
                        { id: "adaptive", icon: "justified", label: "等高行" }
                    ]
                    delegate: Rectangle {
                        id: modeChip
                        required property var modelData
                        readonly property bool active: AppShellController.activeViewMode === String(modeChip.modelData.id)

                        implicitWidth: modeChipRow.implicitWidth + 14; implicitHeight: 28; radius: Theme.radiusXs
                        color: modeChip.active ? "transparent" : (modeHover.pressed ? Theme.bgPressed : (modeHover.containsMouse ? Theme.bgHover : "transparent"))
                        scale: (modeHover.pressed && !modeChip.active) ? 0.96 : 1.0
                        Behavior on color { ColorAnimation { duration: Theme.animMicro } }
                        Behavior on scale { NumberAnimation { duration: 90; easing.type: Easing.OutCubic } }

                        RowLayout {
                            id: modeChipRow
                            anchors { horizontalCenter: parent.horizontalCenter; top: parent.top; bottom: parent.bottom }
                            spacing: 5
                            MIcon { Layout.alignment: Qt.AlignVCenter; name: String(modeChip.modelData.icon); size: 14; color: modeChip.active ? Theme.accentText : (modeHover.containsMouse ? Theme.textPrimary : Theme.textSecondary) }
                            MText { Layout.alignment: Qt.AlignVCenter; text: String(modeChip.modelData.label); color: modeChip.active ? Theme.textPrimary : (modeHover.containsMouse ? Theme.textPrimary : Theme.textSecondary); fontSize: Theme.fontSizeXs; fontWeight: modeChip.active ? Theme.weightEmphasis : Theme.weightRegular }
                        }
                        MouseArea { id: modeHover; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor; onClicked: AppShellController.activeViewMode = String(modeChip.modelData.id) }
                    }
                }
            }
        }

        Rectangle { implicitWidth: 1; implicitHeight: 20; color: Theme.borderSubtle }

        // 缩略图大小缩放滑块（2~12 列，常用 8C–3C 滑轨直调）
        RowLayout {
            spacing: 5

            MIconButton { iconText: "−"; tooltipText: "缩小卡片 (Ctrl+滚轮)"; buttonSize: 24; enabled: AppShellController.galleryColumns < 12; onClicked: AppShellController.galleryColumns = AppShellController.galleryColumns + 1 }

            Item {
                id: colSlider
                implicitWidth: 68; implicitHeight: 24
                readonly property real minC: 3
                readonly property real maxC: 8
                readonly property real norm: Math.max(0, Math.min(1, (maxC - AppShellController.galleryColumns) / (maxC - minC)))

                Rectangle {
                    anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter }
                    height: 3; radius: 2; color: Theme.borderStrong
                    Rectangle { anchors { left: parent.left; top: parent.top; bottom: parent.bottom } width: parent.width * colSlider.norm; radius: 2; color: Theme.accent }
                }
                Rectangle {
                    id: colThumb
                    x: Math.round((colSlider.width - width) * colSlider.norm); anchors.verticalCenter: parent.verticalCenter
                    width: colMouse.pressed ? 14 : (colMouse.containsMouse ? 13 : 12)
                    height: width; radius: width * 0.5
                    color: Theme.isDark ? "#F4F4F7" : "#FFFFFF"
                    border.width: 2; border.color: Theme.accent
                    Behavior on width { NumberAnimation { duration: 100; easing.type: Easing.OutCubic } }

                    Rectangle {
                        anchors { fill: parent; margins: -3 }
                        z: -1; radius: width * 0.5; color: Theme.accentSoft
                        opacity: colMouse.pressed ? 1.0 : 0.0
                        Behavior on opacity { NumberAnimation { duration: Theme.animMicro; easing.type: Easing.OutCubic } }
                    }
                }
                MouseArea {
                    id: colMouse
                    anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor
                    function updateFromX(mx: real): void { AppShellController.galleryColumns = Math.round(colSlider.maxC - Math.max(0, Math.min(1, mx / colSlider.width)) * (colSlider.maxC - colSlider.minC)) }
                    onPressed: (m) => updateFromX(m.x)
                    onPositionChanged: (m) => { if (pressed) updateFromX(m.x) }
                }
            }

            MIconButton { iconText: "+"; tooltipText: "放大卡片 (Ctrl+滚轮)"; buttonSize: 24; enabled: AppShellController.galleryColumns > 2; onClicked: AppShellController.galleryColumns = AppShellController.galleryColumns - 1 }

            Rectangle {
                implicitWidth: colLbl.implicitWidth + 12; implicitHeight: 24; radius: Theme.radiusXs; color: Theme.bgChip
                MText { id: colLbl; anchors.centerIn: parent; text: AppShellController.galleryColumns + "C"; color: Theme.textBody; fontSize: Theme.fontSizeXs }
            }
        }

        Rectangle { implicitWidth: 1; implicitHeight: 20; color: Theme.borderSubtle }

        // 排序图标按钮（悬停向上弹出磨砂排序菜单）+ 随机重洗
        RowLayout {
            spacing: 4

            Rectangle {
                id: sortBtn
                implicitWidth: 28; implicitHeight: 28; radius: Theme.radiusSm
                readonly property bool customActive: LibraryController.sortField !== "random"
                    && (LibraryController.sortField !== "importedAt" || LibraryController.sortOrder !== "desc")
                color: (dockRoot.sortMenuOpen || sortBtn.customActive) ? Theme.accentSoft : (sortBtnHover.hovered ? Theme.bgHover : "transparent")
                border.width: (dockRoot.sortMenuOpen || sortBtn.customActive) ? 1 : 0; border.color: Theme.accentRing
                Behavior on color { ColorAnimation { duration: Theme.animMicro } }
                Behavior on border.color { ColorAnimation { duration: Theme.animMicro } }

                MIcon {
                    anchors.centerIn: parent
                    name: LibraryController.sortOrder === "asc" ? "sort-asc" : "sort-desc"
                    size: 16
                    color: (dockRoot.sortMenuOpen || sortBtn.customActive) ? Theme.accentText : (sortBtnHover.hovered ? Theme.textPrimary : Theme.textSecondary)
                }

                HoverHandler {
                    id: sortBtnHover
                    cursorShape: Qt.PointingHandCursor
                    onHoveredChanged: hovered ? dockRoot.openSortMenu() : dockRoot.scheduleSortMenuClose()
                }

                MouseArea {
                    anchors.fill: parent
                    acceptedButtons: Qt.LeftButton | Qt.RightButton
                    cursorShape: Qt.PointingHandCursor
                    onClicked: (m) => {
                        if (m.button === Qt.RightButton) LibraryController.toggleSortOrder()
                        else if (dockRoot.sortMenuOpen) dockRoot.closePopovers()
                        else dockRoot.openSortMenu()
                    }
                }

                MGlassPopover {
                    id: sortPopover
                    anchors { horizontalCenter: parent.horizontalCenter; bottom: parent.top }
                    z: 20
                    open: dockRoot.sortMenuOpen
                    backdropSource: dockRoot.backdropSource
                    captureEpoch: dockRoot.sortGlassEpoch
                    popoverWidth: 156
                    contentMargins: 6
                    contentSpacing: 2
                    cornerRadius: Theme.radiusSm
                    hoverBridgeHeight: 16

                    HoverHandler {
                        id: sortPopoverHover
                        onHoveredChanged: hovered ? sortCloseTimer.stop() : dockRoot.scheduleSortMenuClose()
                    }

                    Repeater {
                        model: [
                            { id: "importedAt", label: "导入时间" }, { id: "resolution", label: "分辨率" },
                            { id: "size", label: "文件大小" }, { id: "rating", label: "星级评分" },
                            { id: "name", label: "文件名称" }, { id: "random", label: "随机漫游" }
                        ]
                        delegate: Rectangle {
                            id: sortOptRow
                            required property var modelData
                            readonly property string optId: String(sortOptRow.modelData.id)
                            readonly property bool isActive: LibraryController.sortField === sortOptRow.optId

                            Layout.fillWidth: true; implicitHeight: 28; radius: Theme.radiusXs
                            color: sortOptRow.isActive ? Theme.accentSoft : (optMouse.containsMouse ? Theme.bgHover : "transparent")
                            Behavior on color { ColorAnimation { duration: Theme.animFast } }

                            RowLayout {
                                anchors { fill: parent; leftMargin: 8; rightMargin: 8 }
                                spacing: 6
                                Item { Layout.alignment: Qt.AlignVCenter; implicitWidth: 14; implicitHeight: 14; MIcon { anchors.centerIn: parent; visible: sortOptRow.isActive; name: "check"; size: 14; color: Theme.accentText } }
                                MText { Layout.fillWidth: true; Layout.alignment: Qt.AlignVCenter; text: String(sortOptRow.modelData.label); color: sortOptRow.isActive ? Theme.accentText : Theme.textPrimary; fontSize: Theme.fontSizeXs; fontWeight: sortOptRow.isActive ? Theme.weightEmphasis : Theme.weightRegular }
                                MIcon { Layout.alignment: Qt.AlignVCenter; visible: sortOptRow.isActive && sortOptRow.optId === "random"; name: "shuffle"; size: 12; color: Theme.accentText }
                                MText { Layout.alignment: Qt.AlignVCenter; visible: sortOptRow.isActive && sortOptRow.optId !== "random"; text: LibraryController.sortOrder === "asc" ? "↑" : "↓"; color: Theme.accentText; fontSize: Theme.fontSizeXs; fontWeight: Theme.weightEmphasis }
                            }
                            MouseArea {
                                id: optMouse
                                anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor
                                onClicked: {
                                    if (sortOptRow.optId === "random") LibraryController.shuffleGallery()
                                    else if (sortOptRow.isActive) LibraryController.toggleSortOrder()
                                    else LibraryController.setSort(sortOptRow.optId, sortOptRow.optId === "name" ? "asc" : "desc")
                                    dockRoot.closePopovers()
                                }
                            }
                        }
                    }

                    Rectangle { Layout.fillWidth: true; Layout.topMargin: 2; Layout.bottomMargin: 2; implicitHeight: 1; color: Theme.borderSubtle }

                    RowLayout {
                        Layout.fillWidth: true; spacing: 4
                        Repeater {
                            model: [{ id: "desc", label: "↓ 降序" }, { id: "asc", label: "↑ 升序" }]
                            delegate: Rectangle {
                                id: orderBtn
                                required property var modelData
                                readonly property string ordId: String(orderBtn.modelData.id)
                                readonly property bool isActive: LibraryController.sortField !== "random" && LibraryController.sortOrder === orderBtn.ordId

                                Layout.fillWidth: true; implicitHeight: 26; radius: Theme.radiusXs
                                color: orderBtn.isActive ? Theme.accentSoft : (ordMouse.containsMouse ? Theme.bgHover : Theme.bgChip)
                                border.width: orderBtn.isActive ? 1 : 0; border.color: Theme.accentRing
                                Behavior on color { ColorAnimation { duration: Theme.animFast } }

                                MText { anchors.centerIn: parent; text: String(orderBtn.modelData.label); color: orderBtn.isActive ? Theme.accentText : Theme.textSecondary; fontSize: Theme.fontSizeXs; fontWeight: orderBtn.isActive ? Theme.weightEmphasis : Theme.weightRegular }
                                MouseArea {
                                    id: ordMouse
                                    anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor
                                    onClicked: {
                                        LibraryController.setSort(LibraryController.sortField === "random" ? "importedAt" : LibraryController.sortField, orderBtn.ordId)
                                        dockRoot.closePopovers()
                                    }
                                }
                            }
                        }
                    }
                }
            }

            MIconButton {
                iconName: "shuffle"; buttonSize: 28; iconSize: 16
                active: LibraryController.sortField === "random"
                tooltipText: "随机排序"
                onClicked: LibraryController.shuffleGallery()
            }
        }

        Rectangle { implicitWidth: 1; implicitHeight: 20; color: Theme.borderSubtle }

        // 星级评定 + 快速流转入口
        RowLayout {
            spacing: 2

            MStarRatingRow {
                rating: dockRoot.displayedRating
                interactive: !LibraryController.readOnly
                buttonSize: 24; iconSize: 16
                onStarClicked: (stars) => {
                    if (dockRoot.selectedAssetIds && dockRoot.selectedAssetIds.length > 0) {
                        OrganizeController.setRating(dockRoot.selectedAssetIds, stars === dockRoot.currentRating ? 0 : stars)
                    } else {
                        AppShellController.toggleRating(stars)
                    }
                }
            }

            MIconButton { iconName: "maximize"; tooltipText: "大图预览 (Space)"; buttonSize: 28; enabled: dockRoot.selectedAssetIds && dockRoot.selectedAssetIds.length > 0; onClicked: dockRoot.requestOpenLightbox() }
            MIconButton { iconName: "copy"; tooltipText: "复制图片 (Ctrl+C)"; buttonSize: 28; enabled: dockRoot.selectedAssetIds && dockRoot.selectedAssetIds.length > 0 && !TransferController.busyCopy; onClicked: TransferController.copyBitmapToClipboard(dockRoot.selectedAssetIds[0]) }
        }

        Rectangle { implicitWidth: 1; implicitHeight: 20; color: Theme.borderSubtle }

        // 右段：匹配数/总数统计 + 卡片信息密度开关
        RowLayout {
            spacing: 6
            MText { Layout.alignment: Qt.AlignVCenter; text: LibraryController.currentAssetCount + "/" + LibraryController.countAll; color: Theme.textSecondary; fontSize: Theme.fontSizeXs }
            MIconButton {
                Layout.alignment: Qt.AlignVCenter
                iconName: AppShellController.showCardMeta ? "eye" : "eye-off"
                buttonSize: 30; iconSize: 16
                active: AppShellController.showCardMeta
                tooltipText: AppShellController.showCardMeta ? "隐藏卡片信息" : "显示卡片信息"
                onClicked: AppShellController.toggleShowCardMeta()
            }
        }
    }
}
