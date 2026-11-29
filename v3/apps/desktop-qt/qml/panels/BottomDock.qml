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

    signal requestOpenLightbox()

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
                                fontWeight: modeChip.active ? Theme.weightDemibold : Theme.weightRegular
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

        // 列数缩放滑块（支持 2~12 列，常用 3C–8C 滑轨直调，16:9 默认 5C）
        RowLayout {
            spacing: 5

            MIconButton {
                iconText: "−"
                tooltipText: "减少列数 / 放大缩略图 (Ctrl+滚轮上)"
                buttonSize: 24
                enabled: AppShellController.galleryColumns > 2
                onClicked: AppShellController.galleryColumns = AppShellController.galleryColumns - 1
            }

            Item {
                id: colSlider
                implicitWidth: 68
                implicitHeight: 24

                readonly property real minC: 3
                readonly property real maxC: 8
                readonly property real norm: Math.max(0, Math.min(1, (AppShellController.galleryColumns - minC) / (maxC - minC)))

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
                        const c = Math.round(colSlider.minC + r * (colSlider.maxC - colSlider.minC))
                        AppShellController.galleryColumns = c
                    }
                    onPressed: (m) => updateFromX(m.x)
                    onPositionChanged: (m) => { if (pressed) updateFromX(m.x) }
                }
            }

            MIconButton {
                iconText: "+"
                tooltipText: "增加列数 / 缩小缩略图 (Ctrl+滚轮下)"
                buttonSize: 24
                enabled: AppShellController.galleryColumns < 12
                onClicked: AppShellController.galleryColumns = AppShellController.galleryColumns + 1
            }

            Rectangle {
                implicitWidth: colLbl.implicitWidth + 12
                implicitHeight: 24
                radius: Theme.radiusXs
                color: Theme.bgChip

                Text {
                    id: colLbl
                    anchors.centerIn: parent
                    text: AppShellController.galleryColumns + "C"
                    color: Theme.textPrimary
                    font.family: Theme.fontMono
                    font.pixelSize: 11
                    font.weight: Font.Normal
                }
            }
        }

        Rectangle { implicitWidth: 1; implicitHeight: 20; color: Theme.borderSubtle }

        // 排序切换（最新导入 / 分辨率 / 体积 / 评分 / 名称 / 随机灵感）+ 升降序/重洗
        RowLayout {
            spacing: 4

            Rectangle {
                id: sortChip
                implicitWidth: sortLblRow.implicitWidth + 16
                implicitHeight: 28
                radius: Theme.radiusSm
                color: LibraryController.sortField === "random"
                    ? Theme.accentSoft
                    : (sortMouse.containsMouse ? Theme.bgHover : Theme.bgChip)
                border.width: 1
                border.color: LibraryController.sortField === "random" ? Theme.accentRing : Theme.borderSubtle

                readonly property var sortModes: [
                    { id: "importedAt", label: "导入" },
                    { id: "resolution", label: "分辨率" },
                    { id: "size", label: "体积" },
                    { id: "rating", label: "评分" },
                    { id: "name", label: "名称" },
                    { id: "random", label: "随机" }
                ]

                function currentSortLabel(): string {
                    for (let i = 0; i < sortModes.length; ++i) {
                        if (sortModes[i].id === LibraryController.sortField) return sortModes[i].label
                    }
                    return "导入"
                }

                function cycleSortField(): void {
                    let idx = 0
                    for (let i = 0; i < sortModes.length; ++i) {
                        if (sortModes[i].id === LibraryController.sortField) {
                            idx = (i + 1) % sortModes.length
                            break
                        }
                    }
                    const next = sortModes[idx].id
                    LibraryController.setSort(next, next === "name" ? "asc" : "desc")
                }

                Row {
                    id: sortLblRow
                    anchors.centerIn: parent
                    spacing: 4
                    MText {
                        anchors.verticalCenter: parent.verticalCenter
                        text: "排:" + sortChip.currentSortLabel()
                        color: LibraryController.sortField === "random" ? Theme.accentText : Theme.textPrimary
                        fontSize: Theme.fontSizeXs
                        fontWeight: Theme.weightRegular
                    }
                    Text {
                        anchors.verticalCenter: parent.verticalCenter
                        text: LibraryController.sortField === "random"
                            ? "🎲"
                            : (LibraryController.sortOrder === "asc" ? "↑" : "↓")
                        color: Theme.accentText
                        font.family: Theme.fontMono
                        font.pixelSize: 11
                        font.weight: Font.DemiBold
                    }
                }

                MouseArea {
                    id: sortMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    acceptedButtons: Qt.LeftButton | Qt.RightButton
                    cursorShape: Qt.PointingHandCursor
                    onClicked: (m) => {
                        if (m.button === Qt.RightButton) LibraryController.toggleSortOrder()
                        else sortChip.cycleSortField()
                    }
                }
                MTooltip {
                    visible: sortMouse.containsMouse
                    text: "左键切换排序维度（导入/分辨率/体积/评分/名称/随机）· 右键反转升降序"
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

            Text {
                text: LibraryController.currentAssetCount + "/" + LibraryController.countAll
                color: Theme.textSecondary
                font.family: Theme.fontMono
                font.pixelSize: Theme.fontSizeXs
                font.weight: Font.Light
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
