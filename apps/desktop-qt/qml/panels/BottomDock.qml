// BottomDock.qml — Monolith Glass 底部 46px 常驻悬浮磨砂 Dock（使用 GlassSurface，距底 14px）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: dockRoot

    property Item backdropSource: null
    property int selectedCount: 0
    property var selectedAssetIds: []
    property int currentRating: 0
    property bool sortMenuOpen: false
    readonly property bool popoverOpen: sortMenuOpen
    property int sortGlassEpoch: 0

    signal requestOpenLightbox()

    function openSortMenu(): void {
        sortCloseTimer.stop()
        if (!dockRoot.sortMenuOpen) {
            dockRoot.sortMenuOpen = true
        }
        dockRoot.sortGlassEpoch += 1
    }

    function scheduleSortMenuClose(): void {
        sortCloseTimer.restart()
    }

    function closePopovers(): void {
        sortCloseTimer.stop()
        dockRoot.sortMenuOpen = false
    }

    onVisibleChanged: if (!visible) dockRoot.closePopovers()
    onXChanged: if (dockRoot.sortMenuOpen) dockRoot.sortGlassEpoch += 1
    onYChanged: if (dockRoot.sortMenuOpen) dockRoot.sortGlassEpoch += 1

    Timer {
        id: sortCloseTimer
        interval: 160
        repeat: false
        onTriggered: {
            if (!sortBtnHover.hovered && !sortPopoverHover.hovered) {
                dockRoot.sortMenuOpen = false
            }
        }
    }

    readonly property int displayedRating: (dockRoot.selectedAssetIds && dockRoot.selectedAssetIds.length > 0)
        ? dockRoot.currentRating
        : AppShellController.activeRating

    implicitWidth: dockRow.implicitWidth + 24
    implicitHeight: Theme.dockHeight
    width: implicitWidth
    height: Theme.dockHeight

    GlassSurface {
        anchors.fill: parent
        backdropSource: dockRoot.backdropSource
        tintColor: Theme.glassHud
        borderColor: Theme.borderHud
        cornerRadius: Theme.radiusDock
        enableShadow: true
    }

    RowLayout {
        id: dockRow
        anchors.centerIn: parent
        spacing: 8

        // 左段：三态排版引擎切换（瀑布流 / 网格 / 等高行）
        Rectangle {
            implicitWidth: modeRow.implicitWidth + 6
            implicitHeight: 34
            radius: Theme.radiusSm
            color: Theme.bgChip
            border.width: 1
            border.color: Theme.borderSubtle

            RowLayout {
                id: modeRow
                anchors.centerIn: parent
                spacing: 2

                Repeater {
                    model: [
                        { id: "masonry", icon: "masonry", label: "瀑布流" },
                        { id: "grid", icon: "all", label: "网格" },
                        { id: "adaptive", icon: "justified", label: "等高行" }
                    ]
                    delegate: Rectangle {
                        id: modeChip
                        required property var modelData
                        readonly property bool active: AppShellController.activeViewMode === String(modeChip.modelData.id)

                        implicitWidth: modeChipRow.implicitWidth + 14
                        implicitHeight: 28
                        radius: Theme.radiusXs
                        color: modeChip.active ? Theme.bgCard : (modeHover.containsMouse ? Theme.bgHover : "transparent")
                        border.width: modeChip.active ? 1 : 0
                        border.color: Theme.borderCard

                        Behavior on color { ColorAnimation { duration: Theme.animFast } }

                        Row {
                            id: modeChipRow
                            anchors.centerIn: parent
                            spacing: 5

                            MIcon {
                                anchors.verticalCenter: parent.verticalCenter
                                name: String(modeChip.modelData.icon)
                                size: 14
                                color: modeChip.active ? Theme.accentText : Theme.textSecondary
                            }
                            MText {
                                anchors.verticalCenter: parent.verticalCenter
                                text: String(modeChip.modelData.label)
                                color: modeChip.active ? Theme.textPrimary : Theme.textSecondary
                                fontSize: Theme.fontSizeXs
                                fontWeight: modeChip.active ? Theme.weightEmphasis : Theme.weightRegular
                            }
                        }

                        MouseArea {
                            id: modeHover
                            anchors.fill: parent
                            hoverEnabled: true
                            cursorShape: Qt.PointingHandCursor
                            onClicked: AppShellController.activeViewMode = String(modeChip.modelData.id)
                        }
                    }
                }
            }
        }

        Rectangle { implicitWidth: 1; implicitHeight: 20; color: Theme.borderSubtle }

        // 缩略图大小缩放滑块（往左缩小缩略图/增列，往右放大缩略图/减列；支持 2~12 列，常用 8C–3C 滑轨直调）
        RowLayout {
            spacing: 5

            MIconButton {
                iconText: "−"
                tooltipText: "缩小缩略图 / 增加列数 (Ctrl+滚轮下)"
                buttonSize: 24
                enabled: AppShellController.galleryColumns < 12
                onClicked: AppShellController.galleryColumns = AppShellController.galleryColumns + 1
            }

            Item {
                id: colSlider
                implicitWidth: 68
                implicitHeight: 24

                readonly property real minC: 3
                readonly property real maxC: 8
                readonly property real norm: Math.max(0, Math.min(1, (maxC - AppShellController.galleryColumns) / (maxC - minC)))

                // 轨道背景
                Rectangle {
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.verticalCenter: parent.verticalCenter
                    height: 3
                    radius: 2
                    color: Theme.borderStrong

                    // 焦橙已填充轨道
                    Rectangle {
                        anchors.left: parent.left
                        anchors.top: parent.top
                        anchors.bottom: parent.bottom
                        width: parent.width * colSlider.norm
                        radius: 2
                        color: Theme.accent
                    }
                }

                // 焦橙滑块柄
                Rectangle {
                    x: Math.round((colSlider.width - width) * colSlider.norm)
                    anchors.verticalCenter: parent.verticalCenter
                    width: 12
                    height: 12
                    radius: 6
                    color: Theme.accent
                    border.width: 2
                    border.color: Theme.bgCard
                }

                MouseArea {
                    anchors.fill: parent
                    cursorShape: Qt.PointingHandCursor
                    function updateFromX(mx: real): void {
                        const r = Math.max(0, Math.min(1, mx / colSlider.width))
                        const c = Math.round(colSlider.maxC - r * (colSlider.maxC - colSlider.minC))
                        AppShellController.galleryColumns = c
                    }
                    onPressed: (m) => updateFromX(m.x)
                    onPositionChanged: (m) => { if (pressed) updateFromX(m.x) }
                }
            }

            MIconButton {
                iconText: "+"
                tooltipText: "放大缩略图 / 减少列数 (Ctrl+滚轮上)"
                buttonSize: 24
                enabled: AppShellController.galleryColumns > 2
                onClicked: AppShellController.galleryColumns = AppShellController.galleryColumns - 1
            }

            Rectangle {
                implicitWidth: colLbl.implicitWidth + 12
                implicitHeight: 24
                radius: Theme.radiusXs
                color: Theme.bgChip

                MText {
                    id: colLbl
                    anchors.centerIn: parent
                    text: AppShellController.galleryColumns + "C"
                    color: Theme.textBody
                    fontSize: Theme.fontSizeXs
                    fontWeight: Theme.weightRegular
                }
            }
        }

        Rectangle { implicitWidth: 1; implicitHeight: 20; color: Theme.borderSubtle }

        // 排序图标按钮（悬停向上弹出磨砂排序菜单，点击选择）+ 随机重洗
        RowLayout {
            spacing: 4

            Rectangle {
                id: sortBtn
                implicitWidth: 28
                implicitHeight: 28
                radius: Theme.radiusSm
                readonly property bool customActive: LibraryController.sortField !== "random"
                    && (LibraryController.sortField !== "importedAt" || LibraryController.sortOrder !== "desc")
                color: (dockRoot.sortMenuOpen || sortBtn.customActive)
                    ? Theme.accentSoft
                    : (sortBtnHover.hovered ? Theme.bgHover : "transparent")
                border.width: (dockRoot.sortMenuOpen || sortBtn.customActive) ? 1 : 0
                border.color: Theme.accentRing

                readonly property var sortModes: [
                    { id: "importedAt", label: "导入时间" },
                    { id: "resolution", label: "分辨率" },
                    { id: "size", label: "文件大小" },
                    { id: "rating", label: "星级评分" },
                    { id: "name", label: "文件名称" },
                    { id: "random", label: "随机漫游" }
                ]

                Behavior on color { ColorAnimation { duration: Theme.animFast } }

                MIcon {
                    anchors.centerIn: parent
                    name: LibraryController.sortOrder === "asc" ? "sort-asc" : "sort-desc"
                    size: 16
                    color: (dockRoot.sortMenuOpen || sortBtn.customActive)
                        ? Theme.accentText
                        : (sortBtnHover.hovered ? Theme.textPrimary : Theme.textSecondary)
                }

                HoverHandler {
                    id: sortBtnHover
                    cursorShape: Qt.PointingHandCursor
                    onHoveredChanged: {
                        if (hovered) dockRoot.openSortMenu()
                        else dockRoot.scheduleSortMenuClose()
                    }
                }

                MouseArea {
                    anchors.fill: parent
                    acceptedButtons: Qt.LeftButton | Qt.RightButton
                    cursorShape: Qt.PointingHandCursor
                    onClicked: (m) => {
                        if (m.button === Qt.RightButton) {
                            LibraryController.toggleSortOrder()
                        } else if (dockRoot.sortMenuOpen) {
                            dockRoot.closePopovers()
                        } else {
                            dockRoot.openSortMenu()
                        }
                    }
                }

                // 向上弹出的磨砂排序选项面板（含底部悬停过渡桥，防止移入菜单时闪退）
                Item {
                    id: sortPopoverHost
                    anchors.horizontalCenter: parent.horizontalCenter
                    anchors.bottom: parent.top
                    width: sortCard.implicitWidth
                    height: sortCard.implicitHeight + 16
                    visible: dockRoot.sortMenuOpen || sortCard.opacity > 0.01
                    z: 20

                    HoverHandler {
                        id: sortPopoverHover
                        onHoveredChanged: {
                            if (hovered) sortCloseTimer.stop()
                            else dockRoot.scheduleSortMenuClose()
                        }
                    }

                    Item {
                        id: sortCard
                        anchors.horizontalCenter: parent.horizontalCenter
                        y: dockRoot.sortMenuOpen ? 0 : 8
                        opacity: dockRoot.sortMenuOpen ? 1 : 0
                        enabled: dockRoot.sortMenuOpen
                        implicitWidth: 156
                        implicitHeight: sortMenuCol.implicitHeight + 12
                        width: implicitWidth
                        height: implicitHeight

                        Behavior on y { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }
                        Behavior on opacity { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }

                        GlassSurface {
                            anchors.fill: parent
                            backdropSource: dockRoot.backdropSource
                            captureEpoch: dockRoot.sortGlassEpoch
                            tintColor: Theme.glassHud
                            borderColor: Theme.borderHud
                            cornerRadius: Theme.radiusSm
                            enableShadow: true
                            enableHighlight: true
                        }

                        MouseArea {
                            anchors.fill: parent
                            acceptedButtons: Qt.AllButtons
                        }

                        ColumnLayout {
                            id: sortMenuCol
                            anchors.fill: parent
                            anchors.margins: 6
                            spacing: 2

                            Repeater {
                                model: sortBtn.sortModes
                                delegate: Rectangle {
                                    id: sortOptRow
                                    required property var modelData
                                    readonly property string optId: String(sortOptRow.modelData.id)
                                    readonly property bool isActive: LibraryController.sortField === sortOptRow.optId

                                    Layout.fillWidth: true
                                    implicitHeight: 28
                                    radius: Theme.radiusXs
                                    color: sortOptRow.isActive
                                        ? Theme.accentSoft
                                        : (optMouse.containsMouse ? Theme.bgHover : "transparent")

                                    Behavior on color { ColorAnimation { duration: Theme.animFast } }

                                    RowLayout {
                                        anchors.fill: parent
                                        anchors.leftMargin: 8
                                        anchors.rightMargin: 8
                                        spacing: 6

                                        Item {
                                            implicitWidth: 14
                                            implicitHeight: 14
                                            MIcon {
                                                anchors.centerIn: parent
                                                visible: sortOptRow.isActive
                                                name: "check"
                                                size: 13
                                                color: Theme.accentText
                                            }
                                        }

                                        MText {
                                            Layout.fillWidth: true
                                            text: String(sortOptRow.modelData.label)
                                            color: sortOptRow.isActive ? Theme.accentText : Theme.textPrimary
                                            fontSize: Theme.fontSizeXs
                                            fontWeight: sortOptRow.isActive ? Theme.weightEmphasis : Theme.weightRegular
                                        }

                                        MIcon {
                                            visible: sortOptRow.isActive && sortOptRow.optId === "random"
                                            name: "shuffle"
                                            size: 12
                                            color: Theme.accentText
                                        }

                                        MText {
                                            visible: sortOptRow.isActive && sortOptRow.optId !== "random"
                                            text: LibraryController.sortOrder === "asc" ? "↑" : "↓"
                                            color: Theme.accentText
                                            fontSize: Theme.fontSizeXs
                                            fontWeight: Theme.weightEmphasis
                                        }
                                    }

                                    MouseArea {
                                        id: optMouse
                                        anchors.fill: parent
                                        hoverEnabled: true
                                        cursorShape: Qt.PointingHandCursor
                                        onClicked: {
                                            if (sortOptRow.optId === "random") {
                                                LibraryController.shuffleGallery()
                                            } else if (sortOptRow.isActive) {
                                                LibraryController.toggleSortOrder()
                                            } else {
                                                LibraryController.setSort(sortOptRow.optId, sortOptRow.optId === "name" ? "asc" : "desc")
                                            }
                                            dockRoot.closePopovers()
                                        }
                                    }
                                }
                            }

                            Rectangle {
                                Layout.fillWidth: true
                                Layout.topMargin: 2
                                Layout.bottomMargin: 2
                                implicitHeight: 1
                                color: Theme.borderSubtle
                            }

                            RowLayout {
                                Layout.fillWidth: true
                                spacing: 4

                                Repeater {
                                    model: [
                                        { id: "desc", label: "↓ 降序" },
                                        { id: "asc", label: "↑ 升序" }
                                    ]
                                    delegate: Rectangle {
                                        id: orderBtn
                                        required property var modelData
                                        readonly property string ordId: String(orderBtn.modelData.id)
                                        readonly property bool isActive: LibraryController.sortField !== "random"
                                            && LibraryController.sortOrder === orderBtn.ordId

                                        Layout.fillWidth: true
                                        implicitHeight: 26
                                        radius: Theme.radiusXs
                                        color: orderBtn.isActive
                                            ? Theme.accentSoft
                                            : (ordMouse.containsMouse ? Theme.bgHover : Theme.bgChip)
                                        border.width: orderBtn.isActive ? 1 : 0
                                        border.color: Theme.accentRing

                                        Behavior on color { ColorAnimation { duration: Theme.animFast } }

                                        MText {
                                            anchors.centerIn: parent
                                            text: String(orderBtn.modelData.label)
                                            color: orderBtn.isActive ? Theme.accentText : Theme.textSecondary
                                            fontSize: Theme.fontSizeXs
                                            fontWeight: orderBtn.isActive ? Theme.weightEmphasis : Theme.weightRegular
                                        }

                                        MouseArea {
                                            id: ordMouse
                                            anchors.fill: parent
                                            hoverEnabled: true
                                            cursorShape: Qt.PointingHandCursor
                                            onClicked: {
                                                const targetField = LibraryController.sortField === "random"
                                                    ? "importedAt"
                                                    : LibraryController.sortField
                                                LibraryController.setSort(targetField, orderBtn.ordId)
                                                dockRoot.closePopovers()
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            Rectangle {
                implicitWidth: 28
                implicitHeight: 28
                radius: Theme.radiusSm
                color: LibraryController.sortField === "random"
                    ? Theme.accentSoft
                    : (shufMouse.containsMouse ? Theme.bgHover : "transparent")
                border.width: LibraryController.sortField === "random" ? 1 : 0
                border.color: Theme.accentRing

                MIcon {
                    anchors.centerIn: parent
                    name: "shuffle"
                    size: 15
                    color: LibraryController.sortField === "random" ? Theme.accentText : Theme.textSecondary
                }
                MouseArea {
                    id: shufMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: LibraryController.shuffleGallery()
                }
                MTooltip {
                    visible: shufMouse.containsMouse
                    text: "随机漫游重排（激发创作灵感）"
                }
            }
        }

        Rectangle { implicitWidth: 1; implicitHeight: 20; color: Theme.borderSubtle }

        // 星级评定（直连数据库）+ 快速流转入口
        RowLayout {
            spacing: 2

            Repeater {
                model: 5
                delegate: MIconButton {
                    id: starBtn
                    required property int index
                    readonly property int starValue: index + 1
                    readonly property bool lit: starValue <= dockRoot.displayedRating
                    iconName: lit ? "star-filled" : "star"
                    tooltipText: starValue + " 星（再点清零）"
                    buttonSize: 24
                    iconSize: 15
                    enabled: !LibraryController.readOnly
                    onClicked: {
                        if (dockRoot.selectedAssetIds && dockRoot.selectedAssetIds.length > 0) {
                            const next = (starValue === dockRoot.currentRating) ? 0 : starValue
                            OrganizeController.setRating(dockRoot.selectedAssetIds, next)
                        } else {
                            AppShellController.toggleRating(starValue)
                        }
                    }
                    contentItem: Item {
                        MIcon {
                            anchors.centerIn: parent
                            name: starBtn.lit ? "star-filled" : "star"
                            size: 15
                            color: starBtn.lit ? Theme.starActive : (starBtn.hovered ? Theme.textPrimary : Theme.textMuted)
                        }
                    }
                }
            }

            MIconButton {
                iconText: "⛶"
                tooltipText: "大图灯箱预览 (Space)"
                buttonSize: 28
                enabled: dockRoot.selectedAssetIds && dockRoot.selectedAssetIds.length > 0
                onClicked: dockRoot.requestOpenLightbox()
            }

            MIconButton {
                iconText: "⧉"
                tooltipText: "复制位图到剪贴板 (Ctrl+C)"
                buttonSize: 28
                enabled: dockRoot.selectedAssetIds && dockRoot.selectedAssetIds.length > 0 && !TransferController.busyCopy
                onClicked: TransferController.copyBitmapToClipboard(dockRoot.selectedAssetIds[0])
            }
        }

        Rectangle { implicitWidth: 1; implicitHeight: 20; color: Theme.borderSubtle }

        // 右段：匹配数/总数统计 + 卡片信息密度开关（眼睛图标）
        RowLayout {
            spacing: 6

            MText {
                text: LibraryController.currentAssetCount + "/" + LibraryController.countAll
                color: Theme.textSecondary
                fontSize: Theme.fontSizeXs
                fontWeight: Theme.weightRegular
            }

            Rectangle {
                implicitWidth: 30
                implicitHeight: 30
                radius: Theme.radiusSm
                color: AppShellController.showCardMeta
                    ? Theme.accentSoft
                    : (eyeMouse.containsMouse ? Theme.bgHover : "transparent")
                border.width: AppShellController.showCardMeta ? 1 : 0
                border.color: Theme.accentRing

                MIcon {
                    anchors.centerIn: parent
                    name: AppShellController.showCardMeta ? "eye" : "eye-off"
                    size: 16
                    color: AppShellController.showCardMeta ? Theme.accentText : Theme.textSecondary
                }

                MouseArea {
                    id: eyeMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: AppShellController.toggleShowCardMeta()
                }
                MTooltip {
                    visible: eyeMouse.containsMouse
                    text: AppShellController.showCardMeta ? "隐藏卡片标题与尺寸信息" : "显示卡片标题与尺寸信息"
                }
            }
        }
    }
}
