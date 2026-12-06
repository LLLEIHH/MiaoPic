// ShortcutsModal.qml — Monolith Glass 分类偏好设置中心（外观 / 画廊与灯箱 / 性能设置 / 导入与编辑器 / 快捷键）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Dialogs
import QtQuick.Layouts
import MiaoPic

MModal {
    id: helpModal

    property string activeTab: "appearance"

    title: "偏好设置"
    dialogWidth: 672

    Component.onCompleted: {
        if (visible && activeTab === "performance") {
            MediaLabController.refreshThumbCacheStats()
        }
    }
    onVisibleChanged: {
        if (visible && activeTab === "performance") {
            MediaLabController.refreshThumbCacheStats()
        }
    }
    onActiveTabChanged: {
        if (visible && activeTab === "performance") {
            MediaLabController.refreshThumbCacheStats()
        }
    }

    FileDialog {
        id: addEditorPicker
        title: "选择常用外部编辑器（如 Photoshop.exe）"
        nameFilters: ["应用程序 (*.exe)", "所有文件 (*)"]
        onAccepted: {
            const p = AssetContextController.normalizePathOrUrl(selectedFile.toString())
            if (p.length > 0) {
                AssetContextController.addExternalEditor("", p)
                AppShellController.showToast("已添加外部编辑器", "ok")
            }
        }
    }

    // 顶部分段标签导航条
    Rectangle {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        implicitHeight: 36
        radius: Theme.radiusSm
        color: Theme.bgInput
        border.width: 1
        border.color: Theme.borderSubtle

        RowLayout {
            anchors.fill: parent
            anchors.margins: 3
            spacing: 4

            Repeater {
                model: [
                    { id: "appearance", label: "外观与界面" },
                    { id: "browse", label: "画廊与灯箱" },
                    { id: "performance", label: "性能设置" },
                    { id: "workflow", label: "导入与编辑器" },
                    { id: "shortcuts", label: "快捷键" }
                ]
                delegate: Rectangle {
                    id: tabItem
                    required property var modelData
                    readonly property bool isCurrent: helpModal.activeTab === String(tabItem.modelData.id)

                    Layout.fillWidth: true
                    Layout.fillHeight: true
                    Layout.minimumWidth: 0
                    radius: Theme.radiusXs
                    color: tabItem.isCurrent
                        ? Theme.accentSoft
                        : (tabMouse.containsMouse ? Theme.bgHover : "transparent")
                    border.width: tabItem.isCurrent ? 1 : 0
                    border.color: Theme.accentRing

                    Behavior on color { ColorAnimation { duration: Theme.animFast } }

                    MText {
                        anchors.centerIn: parent
                        width: Math.min(implicitWidth, Math.max(0, parent.width - 8))
                        text: String(tabItem.modelData.label)
                        color: tabItem.isCurrent
                            ? Theme.accentText
                            : (tabMouse.containsMouse ? Theme.textPrimary : Theme.textSecondary)
                        fontSize: Theme.fontSizeXs
                        fontWeight: tabItem.isCurrent ? Theme.weightEmphasis : Theme.weightRegular
                        horizontalAlignment: Qt.AlignHCenter
                        elideRight: true
                    }

                    MouseArea {
                        id: tabMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: helpModal.activeTab = String(tabItem.modelData.id)
                    }
                }
            }
        }
    }

    // 固定高度内容视口（切换标签页零抖动，内容超出时平滑滚动）
    Flickable {
        id: settingsFlick
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        implicitHeight: 376
        contentWidth: width
        contentHeight: tabContentCol.implicitHeight + 4
        clip: true
        boundsBehavior: Flickable.StopAtBounds
        ScrollBar.vertical: MScrollBar { id: settingsVBar }

        ColumnLayout {
            id: tabContentCol
            width: settingsFlick.width - (settingsVBar.visible ? 10 : 0)
            spacing: 10

            // ═════════ Tab 1: 外观与界面 ═════════
            ColumnLayout {
                visible: helpModal.activeTab === "appearance"
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                spacing: 8

                // 1. 主题模式
                Rectangle {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    implicitHeight: themeRow.implicitHeight + 18
                    radius: Theme.radiusSm
                    color: Theme.bgInput
                    border.width: 1
                    border.color: Theme.borderSubtle

                    RowLayout {
                        id: themeRow
                        anchors.fill: parent
                        anchors.leftMargin: 12
                        anchors.rightMargin: 12
                        spacing: 10

                        ColumnLayout {
                            Layout.fillWidth: true
                            Layout.minimumWidth: 0
                            spacing: 2

                            MText {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                text: "界面主题 (T)"
                                color: Theme.textBody
                                fontSize: Theme.fontSizeMd
                                fontWeight: Theme.weightRegular
                                elideRight: true
                            }
                            MText {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                text: "亮室浅色与暗房深色双中性灰画布，切换零布局抖动"
                                color: Theme.textMuted
                                fontSize: Theme.fontSizeXs
                                elideRight: true
                            }
                        }

                        Repeater {
                            model: [
                                { id: "light", label: "亮室浅色" },
                                { id: "dark", label: "暗房深色" },
                                { id: "system", label: "跟随系统" }
                            ]
                            delegate: MButton {
                                id: themeBtn
                                required property var modelData
                                text: String(themeBtn.modelData.label)
                                compact: true
                                active: Theme.themeMode === String(themeBtn.modelData.id)
                                onClicked: Theme.setThemeMode(String(themeBtn.modelData.id))
                            }
                        }
                    }
                }

                // 2. 主题强调色（带真实色点预览）
                Rectangle {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    implicitHeight: accentRow.implicitHeight + 18
                    radius: Theme.radiusSm
                    color: Theme.bgInput
                    border.width: 1
                    border.color: Theme.borderSubtle

                    RowLayout {
                        id: accentRow
                        anchors.fill: parent
                        anchors.leftMargin: 12
                        anchors.rightMargin: 12
                        spacing: 10

                        ColumnLayout {
                            Layout.fillWidth: true
                            Layout.minimumWidth: 0
                            spacing: 2

                            MText {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                text: "主题强调色"
                                color: Theme.textBody
                                fontSize: Theme.fontSizeMd
                                fontWeight: Theme.weightRegular
                                elideRight: true
                            }
                            MText {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                text: "用于当前选中态、主操作按钮与星标高亮"
                                color: Theme.textMuted
                                fontSize: Theme.fontSizeXs
                                elideRight: true
                            }
                        }

                        Repeater {
                            model: [
                                { id: "orange", label: "焦橙", swatch: "#FF5A1F" },
                                { id: "cobalt", label: "冰川蓝", swatch: "#3B82F6" },
                                { id: "emerald", label: "翡翠绿", swatch: "#10B981" },
                                { id: "mono", label: "黑白", swatch: Theme.isDark ? "#E4E4EA" : "#24242B" }
                            ]
                            delegate: Rectangle {
                                id: accChip
                                required property var modelData
                                readonly property bool isAct: AppShellController.accentPreset === String(accChip.modelData.id)

                                implicitWidth: accInner.implicitWidth + 16
                                implicitHeight: Theme.controlHeightSm
                                radius: Theme.radiusSm
                                color: accChip.isAct
                                    ? Theme.accentSoft
                                    : (accMouse.containsMouse ? Theme.bgHover : Theme.bgChip)
                                border.width: 1
                                border.color: accChip.isAct
                                    ? Theme.accentRing
                                    : (accMouse.containsMouse ? Theme.borderStrong : Theme.borderSubtle)

                                RowLayout {
                                    id: accInner
                                    anchors.centerIn: parent
                                    spacing: 5

                                    Rectangle {
                                        implicitWidth: 8
                                        implicitHeight: 8
                                        radius: 4
                                        color: String(accChip.modelData.swatch)
                                    }
                                    MText {
                                        text: String(accChip.modelData.label)
                                        color: accChip.isAct
                                            ? Theme.accentText
                                            : (accMouse.containsMouse ? Theme.textPrimary : Theme.textBody)
                                        fontSize: Theme.fontSizeXs
                                        fontWeight: accChip.isAct ? Theme.weightEmphasis : Theme.weightRegular
                                    }
                                }

                                MouseArea {
                                    id: accMouse
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    cursorShape: Qt.PointingHandCursor
                                    onClicked: AppShellController.accentPreset = String(accChip.modelData.id)
                                }
                            }
                        }
                    }
                }

                // 3. 左侧抽屉宽度
                Rectangle {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    implicitHeight: drawerRow.implicitHeight + 18
                    radius: Theme.radiusSm
                    color: Theme.bgInput
                    border.width: 1
                    border.color: Theme.borderSubtle

                    RowLayout {
                        id: drawerRow
                        anchors.fill: parent
                        anchors.leftMargin: 12
                        anchors.rightMargin: 12
                        spacing: 10

                        ColumnLayout {
                            Layout.fillWidth: true
                            Layout.minimumWidth: 0
                            spacing: 2

                            MText {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                text: "左侧抽屉宽度（当前 " + Math.round(AppShellController.sidebarWidth) + "px）"
                                color: Theme.textBody
                                fontSize: Theme.fontSizeMd
                                fontWeight: Theme.weightRegular
                                elideRight: true
                            }
                            MText {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                text: "也可直接拖动侧栏右缘自由调整（168~360px）"
                                color: Theme.textMuted
                                fontSize: Theme.fontSizeXs
                                elideRight: true
                            }
                        }

                        Repeater {
                            model: [184, 220, 260, 320]
                            delegate: MButton {
                                id: widthBtn
                                required property int modelData
                                text: widthBtn.modelData + "px"
                                compact: true
                                active: Math.round(AppShellController.sidebarWidth) === widthBtn.modelData
                                onClicked: {
                                    AppShellController.sidebarCollapsed = false
                                    AppShellController.sidebarWidth = widthBtn.modelData
                                    AppShellController.saveState()
                                }
                            }
                        }
                    }
                }

                // 5. 属性检查器形态
                Rectangle {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    implicitHeight: inspModeRow.implicitHeight + 18
                    radius: Theme.radiusSm
                    color: Theme.bgInput
                    border.width: 1
                    border.color: Theme.borderSubtle

                    RowLayout {
                        id: inspModeRow
                        anchors.fill: parent
                        anchors.leftMargin: 12
                        anchors.rightMargin: 12
                        spacing: 10

                        ColumnLayout {
                            Layout.fillWidth: true
                            Layout.minimumWidth: 0
                            spacing: 2

                            MText {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                text: "属性检查器样式 (I)"
                                color: Theme.textBody
                                fontSize: Theme.fontSizeMd
                                fontWeight: Theme.weightRegular
                                elideRight: true
                            }
                            MText {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                text: "选择默认悬浮圆角玻璃 HUD 或右侧贴边实底固定栏"
                                color: Theme.textMuted
                                fontSize: Theme.fontSizeXs
                                elideRight: true
                            }
                        }

                        MButton {
                            text: "悬浮玻璃"
                            compact: true
                            active: !AppShellController.inspectorPinned
                            onClicked: AppShellController.inspectorPinned = false
                        }
                        MButton {
                            text: "贴边固定"
                            compact: true
                            active: AppShellController.inspectorPinned
                            onClicked: AppShellController.inspectorPinned = true
                        }
                    }
                }
            }

            // ═════════ Tab 2: 画廊与灯箱 ═════════
            ColumnLayout {
                visible: helpModal.activeTab === "browse"
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                spacing: 8

                // 1. 画廊默认排版模式
                Rectangle {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    implicitHeight: viewModeRow.implicitHeight + 18
                    radius: Theme.radiusSm
                    color: Theme.bgInput
                    border.width: 1
                    border.color: Theme.borderSubtle

                    RowLayout {
                        id: viewModeRow
                        anchors.fill: parent
                        anchors.leftMargin: 12
                        anchors.rightMargin: 12
                        spacing: 10

                        ColumnLayout {
                            Layout.fillWidth: true
                            Layout.minimumWidth: 0
                            spacing: 2

                            MText {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                text: "画廊排版引擎"
                                color: Theme.textBody
                                fontSize: Theme.fontSizeMd
                                fontWeight: Theme.weightRegular
                                elideRight: true
                            }
                            MText {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                text: "瀑布流保留完整纵横比，网格整齐对照，等高行适合长宽图混排"
                                color: Theme.textMuted
                                fontSize: Theme.fontSizeXs
                                elideRight: true
                            }
                        }

                        Repeater {
                            model: [
                                { id: "masonry", label: "瀑布流" },
                                { id: "grid", label: "等宽网格" },
                                { id: "adaptive", label: "等高行" }
                            ]
                            delegate: MButton {
                                id: vmBtn
                                required property var modelData
                                text: String(vmBtn.modelData.label)
                                compact: true
                                active: AppShellController.activeViewMode === String(vmBtn.modelData.id)
                                onClicked: AppShellController.activeViewMode = String(vmBtn.modelData.id)
                            }
                        }
                    }
                }

                // 2. 画廊列数密度
                Rectangle {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    implicitHeight: colRow.implicitHeight + 18
                    radius: Theme.radiusSm
                    color: Theme.bgInput
                    border.width: 1
                    border.color: Theme.borderSubtle

                    RowLayout {
                        id: colRow
                        anchors.fill: parent
                        anchors.leftMargin: 12
                        anchors.rightMargin: 12
                        spacing: 6

                        ColumnLayout {
                            Layout.fillWidth: true
                            Layout.minimumWidth: 0
                            spacing: 2

                            MText {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                text: "画廊列数密度（当前 " + AppShellController.galleryColumns + " 列）"
                                color: Theme.textBody
                                fontSize: Theme.fontSizeMd
                                fontWeight: Theme.weightRegular
                                elideRight: true
                            }
                            MText {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                text: "画廊内按住 Ctrl + 滚轮也可实时缩放（2~12 列）"
                                color: Theme.textMuted
                                fontSize: Theme.fontSizeXs
                                elideRight: true
                            }
                        }

                        MIconButton {
                            iconText: "−"
                            tooltipText: "减少列数（放大缩略图）"
                            buttonSize: 26
                            enabled: AppShellController.galleryColumns > 2
                            onClicked: AppShellController.galleryColumns = AppShellController.galleryColumns - 1
                        }
                        Repeater {
                            model: [3, 5, 7, 9]
                            delegate: MButton {
                                id: colPresetBtn
                                required property int modelData
                                text: colPresetBtn.modelData + " 列"
                                compact: true
                                active: AppShellController.galleryColumns === colPresetBtn.modelData
                                onClicked: AppShellController.galleryColumns = colPresetBtn.modelData
                            }
                        }
                        MIconButton {
                            iconText: "+"
                            tooltipText: "增加列数（缩小缩略图）"
                            buttonSize: 26
                            enabled: AppShellController.galleryColumns < 12
                            onClicked: AppShellController.galleryColumns = AppShellController.galleryColumns + 1
                        }
                    }
                }

                // 3. 缩略图底部元数据
                Rectangle {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    implicitHeight: metaRow.implicitHeight + 18
                    radius: Theme.radiusSm
                    color: Theme.bgInput
                    border.width: 1
                    border.color: Theme.borderSubtle

                    RowLayout {
                        id: metaRow
                        anchors.fill: parent
                        anchors.leftMargin: 12
                        anchors.rightMargin: 12
                        spacing: 10

                        ColumnLayout {
                            Layout.fillWidth: true
                            Layout.minimumWidth: 0
                            spacing: 2

                            MText {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                text: "卡片底部信息栏"
                                color: Theme.textBody
                                fontSize: Theme.fontSizeMd
                                fontWeight: Theme.weightRegular
                                elideRight: true
                            }
                            MText {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                text: "控制瀑布流卡片下方是否显示文件名、格式与像素尺寸"
                                color: Theme.textMuted
                                fontSize: Theme.fontSizeXs
                                elideRight: true
                            }
                        }

                        MButton {
                            text: "显示信息"
                            compact: true
                            active: AppShellController.showCardMeta
                            onClicked: AppShellController.showCardMeta = true
                        }
                        MButton {
                            text: "纯净看图"
                            compact: true
                            active: !AppShellController.showCardMeta
                            onClicked: AppShellController.showCardMeta = false
                        }
                    }
                }

                // 3.5 显示子文件夹内容开关
                Rectangle {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    implicitHeight: subContentRow.implicitHeight + 18
                    radius: Theme.radiusSm
                    color: Theme.bgInput
                    border.width: 1
                    border.color: Theme.borderSubtle

                    RowLayout {
                        id: subContentRow
                        anchors.fill: parent
                        anchors.leftMargin: 12
                        anchors.rightMargin: 12
                        spacing: 10

                        ColumnLayout {
                            Layout.fillWidth: true
                            Layout.minimumWidth: 0
                            spacing: 2

                            MText {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                text: "显示子文件夹内容"
                                color: Theme.textBody
                                fontSize: Theme.fontSizeMd
                                fontWeight: Theme.weightRegular
                                elideRight: true
                            }
                            MText {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                text: "选中文件夹时同时展示其子文件夹内的素材；关闭后仅显示当前层直属素材"
                                color: Theme.textMuted
                                fontSize: Theme.fontSizeXs
                                elideRight: true
                            }
                        }

                        MButton {
                            text: "显示全部"
                            compact: true
                            active: AppShellController.showSubfolderContents
                            onClicked: AppShellController.showSubfolderContents = true
                        }
                        MButton {
                            text: "仅当前层"
                            compact: true
                            active: !AppShellController.showSubfolderContents
                            onClicked: AppShellController.showSubfolderContents = false
                        }
                    }
                }

                // 4. 灯箱默认画布背景
                Rectangle {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    implicitHeight: lbBgRow.implicitHeight + 18
                    radius: Theme.radiusSm
                    color: Theme.bgInput
                    border.width: 1
                    border.color: Theme.borderSubtle

                    RowLayout {
                        id: lbBgRow
                        anchors.fill: parent
                        anchors.leftMargin: 12
                        anchors.rightMargin: 12
                        spacing: 8

                        ColumnLayout {
                            Layout.fillWidth: true
                            Layout.minimumWidth: 0
                            spacing: 2

                            MText {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                text: "灯箱默认画布背景"
                                color: Theme.textBody
                                fontSize: Theme.fontSizeMd
                                fontWeight: Theme.weightRegular
                                elideRight: true
                            }
                            MText {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                text: "中性灰 50% 适合校色审图，透明棋盘便于检查 PNG 抠图边缘"
                                color: Theme.textMuted
                                fontSize: Theme.fontSizeXs
                                elideRight: true
                            }
                        }

                        Repeater {
                            model: [
                                { id: "auto", label: "跟随" },
                                { id: "dark", label: "暗黑" },
                                { id: "mid", label: "中性灰" },
                                { id: "light", label: "画廊白" },
                                { id: "checker", label: "棋盘" }
                            ]
                            delegate: MButton {
                                id: lbBgBtn
                                required property var modelData
                                text: String(lbBgBtn.modelData.label)
                                compact: true
                                active: AppShellController.lightboxDefaultBg === String(lbBgBtn.modelData.id)
                                onClicked: AppShellController.lightboxDefaultBg = String(lbBgBtn.modelData.id)
                            }
                        }
                    }
                }

                // 5. 幻灯片巡检间隔
                Rectangle {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    implicitHeight: slideRow.implicitHeight + 18
                    radius: Theme.radiusSm
                    color: Theme.bgInput
                    border.width: 1
                    border.color: Theme.borderSubtle

                    RowLayout {
                        id: slideRow
                        anchors.fill: parent
                        anchors.leftMargin: 12
                        anchors.rightMargin: 12
                        spacing: 10

                        ColumnLayout {
                            Layout.fillWidth: true
                            Layout.minimumWidth: 0
                            spacing: 2

                            MText {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                text: "灯箱幻灯片巡检间隔 (P)"
                                color: Theme.textBody
                                fontSize: Theme.fontSizeMd
                                fontWeight: Theme.weightRegular
                                elideRight: true
                            }
                            MText {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                text: "全屏灯箱按 P 开启自动巡检时的每张停留时长"
                                color: Theme.textMuted
                                fontSize: Theme.fontSizeXs
                                elideRight: true
                            }
                        }

                        Repeater {
                            model: [2, 3, 5, 8]
                            delegate: MButton {
                                id: secBtn
                                required property int modelData
                                text: secBtn.modelData + "s"
                                compact: true
                                active: AppShellController.slideshowIntervalSec === secBtn.modelData
                                onClicked: AppShellController.slideshowIntervalSec = secBtn.modelData
                            }
                        }
                    }
                }

            }

            // ═════════ Tab 3: 性能设置 ═════════
            ColumnLayout {
                visible: helpModal.activeTab === "performance"
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                spacing: 8

                // 1. 缩略图生成策略（后台自动预生成 / 浏览时按需生成 + 实时预生成进度）
                Rectangle {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    implicitHeight: thumbGenCol.implicitHeight + 20
                    radius: Theme.radiusSm
                    color: Theme.bgInput
                    border.width: 1
                    border.color: Theme.borderSubtle

                    ColumnLayout {
                        id: thumbGenCol
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.top: parent.top
                        anchors.margins: 12
                        anchors.topMargin: 10
                        anchors.bottomMargin: 10
                        spacing: 8

                        RowLayout {
                            Layout.fillWidth: true
                            Layout.minimumWidth: 0
                            spacing: 10

                            ColumnLayout {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                spacing: 2

                                MText {
                                    Layout.fillWidth: true
                                    Layout.minimumWidth: 0
                                    text: "缩略图生成策略"
                                    color: Theme.textBody
                                    fontSize: Theme.fontSizeMd
                                    fontWeight: Theme.weightRegular
                                    elideRight: true
                                }
                                MText {
                                    Layout.fillWidth: true
                                    Layout.minimumWidth: 0
                                    text: AppShellController.thumbGenMode === "background"
                                        ? "导入素材后在后台低占用预先生成全库缩略图，快速滚动即可实时看图"
                                        : "仅在画廊滚动浏览到素材时才生成缩略图，节省后台 CPU 与磁盘空间"
                                    color: Theme.textMuted
                                    fontSize: Theme.fontSizeXs
                                    elideRight: true
                                }
                            }

                            MButton {
                                text: "后台自动预生成"
                                compact: true
                                active: AppShellController.thumbGenMode === "background"
                                onClicked: {
                                    AppShellController.thumbGenMode = "background"
                                    MediaLabController.refreshThumbCacheStats()
                                    AppShellController.showToast("已开启后台自动预生成（单核低优先级，滚动时自动让行）", "ok")
                                }
                            }
                            MButton {
                                text: "浏览时按需生成"
                                compact: true
                                active: AppShellController.thumbGenMode === "on_demand"
                                onClicked: {
                                    AppShellController.thumbGenMode = "on_demand"
                                    MediaLabController.refreshThumbCacheStats()
                                    AppShellController.showToast("已切换为浏览时按需生成（已生成的缓存仍会保留）", "info")
                                }
                            }
                        }

                        Rectangle {
                            visible: AppShellController.thumbGenMode === "background" || MediaLabController.thumbPregenActive
                            Layout.fillWidth: true
                            implicitHeight: 1
                            color: Theme.borderSubtle
                        }

                        // 后台预生成实时状态与手动补全/停止控制
                        ColumnLayout {
                            visible: AppShellController.thumbGenMode === "background" || MediaLabController.thumbPregenActive
                            Layout.fillWidth: true
                            Layout.minimumWidth: 0
                            spacing: 5

                            RowLayout {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                spacing: 8

                                Rectangle {
                                    implicitWidth: 7
                                    implicitHeight: 7
                                    radius: 4
                                    color: {
                                        if (MediaLabController.thumbPregenActive) {
                                            return MediaLabController.thumbPregenPaused ? Theme.statusBusy : Theme.accent
                                        }
                                        if (MediaLabController.thumbPregenQuotaReached) return Theme.statusBusy
                                        if (MediaLabController.thumbPregenTotal > 0
                                            && MediaLabController.thumbPregenDone >= MediaLabController.thumbPregenTotal) {
                                            return Theme.statusOk
                                        }
                                        return Theme.textMuted
                                    }
                                }

                                MText {
                                    Layout.fillWidth: true
                                    Layout.minimumWidth: 0
                                    text: MediaLabController.thumbPregenSummary
                                    color: Theme.textSecondary
                                    fontSize: Theme.fontSizeXs
                                    elideRight: true
                                }

                                MButton {
                                    visible: MediaLabController.thumbPregenActive
                                    text: "暂停"
                                    variant: "ghost"
                                    compact: true
                                    onClicked: MediaLabController.stopBackgroundThumbPregenNow()
                                }

                                MButton {
                                    visible: !MediaLabController.thumbPregenActive && LibraryController.libraryOpen
                                    text: "立即补全"
                                    variant: "ghost"
                                    compact: true
                                    onClicked: {
                                        MediaLabController.triggerBackgroundThumbPregenNow()
                                        AppShellController.showToast("已启动后台低占用缩略图补全", "info")
                                    }
                                }
                            }

                            Rectangle {
                                visible: MediaLabController.thumbPregenActive && MediaLabController.thumbPregenTotal > 0
                                Layout.fillWidth: true
                                implicitHeight: 3
                                radius: 2
                                color: Theme.bgElevated
                                clip: true

                                Rectangle {
                                    anchors.left: parent.left
                                    anchors.top: parent.top
                                    anchors.bottom: parent.bottom
                                    width: parent.width * MediaLabController.thumbPregenRatio
                                    radius: 2
                                    color: MediaLabController.thumbPregenPaused ? Theme.statusBusy : Theme.accent
                                    Behavior on width { NumberAnimation { duration: 220; easing.type: Easing.OutCubic } }
                                }
                            }
                        }
                    }
                }

                // 2. 缩略图渲染档位（性能档 / 质量档，零清空惰性升级）
                Rectangle {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    implicitHeight: thumbTierRow.implicitHeight + 18
                    radius: Theme.radiusSm
                    color: Theme.bgInput
                    border.width: 1
                    border.color: Theme.borderSubtle

                    RowLayout {
                        id: thumbTierRow
                        anchors.fill: parent
                        anchors.leftMargin: 12
                        anchors.rightMargin: 12
                        spacing: 10

                        ColumnLayout {
                            Layout.fillWidth: true
                            Layout.minimumWidth: 0
                            spacing: 2

                            MText {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                text: "缩略图渲染档位"
                                color: Theme.textBody
                                fontSize: Theme.fontSizeMd
                                fontWeight: Theme.weightRegular
                                elideRight: true
                            }
                            MText {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                text: AppShellController.displayProbeSummary
                                    + " · 推荐桶 " + AppShellController.recommendedThumbBucket + "px"
                                color: Theme.textMuted
                                fontSize: Theme.fontSizeXs
                                elideRight: true
                            }
                        }

                        MButton {
                            text: "性能档"
                            compact: true
                            active: AppShellController.thumbMode === "speed"
                            onClicked: {
                                AppShellController.thumbMode = "speed"
                                MediaLabController.refreshThumbCacheStats()
                                AppShellController.showToast("已切换为性能档（保留缓存，低内存与高帧率优先）", "info")
                            }
                        }
                        MButton {
                            text: "质量档"
                            compact: true
                            active: AppShellController.thumbMode === "quality"
                            onClicked: {
                                AppShellController.thumbMode = "quality"
                                MediaLabController.refreshThumbCacheStats()
                                AppShellController.showToast("已切换为质量档（保留缓存，视口内按需无感升级）", "info")
                            }
                        }
                    }
                }

                // 3. 本地 SSD 缩略图缓存配额与清理
                Rectangle {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    implicitHeight: thumbQuotaRow.implicitHeight + 18
                    radius: Theme.radiusSm
                    color: Theme.bgInput
                    border.width: 1
                    border.color: Theme.borderSubtle

                    RowLayout {
                        id: thumbQuotaRow
                        anchors.fill: parent
                        anchors.leftMargin: 12
                        anchors.rightMargin: 12
                        spacing: 6

                        ColumnLayout {
                            Layout.fillWidth: true
                            Layout.minimumWidth: 0
                            spacing: 2

                            MText {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                text: "本地 SSD 缩略图缓存"
                                color: Theme.textBody
                                fontSize: Theme.fontSizeMd
                                fontWeight: Theme.weightRegular
                                elideRight: true
                            }
                            MText {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                text: MediaLabController.thumbCacheSummary
                                color: Theme.textMuted
                                fontSize: Theme.fontSizeXs
                                elideRight: true
                            }
                        }

                        Repeater {
                            model: [
                                { mb: 2048, label: "2G" },
                                { mb: 4096, label: "4G" },
                                { mb: 8192, label: "8G" },
                                { mb: 16384, label: "16G" },
                                { mb: 32768, label: "32G" }
                            ]
                            delegate: MButton {
                                id: quotaBtn
                                required property var modelData
                                text: String(quotaBtn.modelData.label)
                                compact: true
                                active: AppShellController.thumbDiskQuotaMb === Number(quotaBtn.modelData.mb)
                                onClicked: {
                                    AppShellController.thumbDiskQuotaMb = Number(quotaBtn.modelData.mb)
                                    MediaLabController.refreshThumbCacheStats()
                                }
                            }
                        }

                        MButton {
                            text: "清理"
                            variant: "ghost"
                            compact: true
                            onClicked: {
                                MediaLabController.clearThumbCache()
                                AppShellController.showToast("已清空本地缩略图缓存", "ok")
                            }
                        }
                    }
                }

                // 4. 磨砂玻璃模糊特效开关（GPU 渲染性能选项）
                Rectangle {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    implicitHeight: blurRow.implicitHeight + 18
                    radius: Theme.radiusSm
                    color: Theme.bgInput
                    border.width: 1
                    border.color: Theme.borderSubtle

                    RowLayout {
                        id: blurRow
                        anchors.fill: parent
                        anchors.leftMargin: 12
                        anchors.rightMargin: 12
                        spacing: 10

                        ColumnLayout {
                            Layout.fillWidth: true
                            Layout.minimumWidth: 0
                            spacing: 2

                            MText {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                text: "磨砂玻璃模糊效果"
                                color: Theme.textBody
                                fontSize: Theme.fontSizeMd
                                fontWeight: Theme.weightRegular
                                elideRight: true
                            }
                            MText {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                text: "关闭后所有浮层与右键菜单切换为实底模式，可降低核显 GPU 占用"
                                color: Theme.textMuted
                                fontSize: Theme.fontSizeXs
                                elideRight: true
                            }
                        }

                        MButton {
                            text: "开启磨砂"
                            compact: true
                            active: AppShellController.glassBlurEnabled
                            onClicked: AppShellController.glassBlurEnabled = true
                        }
                        MButton {
                            text: "性能实底"
                            compact: true
                            active: !AppShellController.glassBlurEnabled
                            onClicked: AppShellController.glassBlurEnabled = false
                        }
                    }
                }

                // 5. 跨设备同步缩略图（默认关闭，仅写入本机 SSD）
                Rectangle {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    implicitHeight: thumbSyncRow.implicitHeight + 18
                    radius: Theme.radiusSm
                    color: Theme.bgInput
                    border.width: 1
                    border.color: Theme.borderSubtle

                    RowLayout {
                        id: thumbSyncRow
                        anchors.fill: parent
                        anchors.leftMargin: 12
                        anchors.rightMargin: 12
                        spacing: 10

                        ColumnLayout {
                            Layout.fillWidth: true
                            Layout.minimumWidth: 0
                            spacing: 2

                            MText {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                text: "跨设备同步缩略图"
                                color: Theme.textBody
                                fontSize: Theme.fontSizeMd
                                fontWeight: Theme.weightRegular
                                elideRight: true
                            }
                            MText {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                text: SyncController.isNasShared
                                    ? "NAS 协作模式已自动启用共享缩略图 L2.5（.miaopic-sync/thumbs/），新成员零等待按需回填本机 SSD"
                                    : (AppShellController.syncThumbsToLibrary
                                        ? "开启：额外将缩略图同步写入素材库目录供多设备复用"
                                        : "默认关闭：仅存于本机 SSD，避免污染 NAS / 云盘目录")
                                color: Theme.textMuted
                                fontSize: Theme.fontSizeXs
                                elideRight: true
                            }
                        }

                        MButton {
                            text: "仅本地 SSD"
                            compact: true
                            enabled: !SyncController.isNasShared
                            active: !SyncController.isNasShared && !AppShellController.syncThumbsToLibrary
                            onClicked: AppShellController.syncThumbsToLibrary = false
                        }
                        MButton {
                            text: SyncController.isNasShared ? "NAS L2.5 已启用" : "同步至库目录"
                            compact: true
                            enabled: !SyncController.isNasShared
                            active: SyncController.isNasShared || AppShellController.syncThumbsToLibrary
                            onClicked: AppShellController.syncThumbsToLibrary = true
                        }
                    }
                }
            }

            // ═════════ Tab 4: 导入与外部编辑器 ═════════
            ColumnLayout {
                visible: helpModal.activeTab === "workflow"
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                spacing: 8

                // 1. 默认导入模式
                Rectangle {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    implicitHeight: impModeRow.implicitHeight + 18
                    radius: Theme.radiusSm
                    color: Theme.bgInput
                    border.width: 1
                    border.color: Theme.borderSubtle

                    RowLayout {
                        id: impModeRow
                        anchors.fill: parent
                        anchors.leftMargin: 12
                        anchors.rightMargin: 12
                        spacing: 10

                        ColumnLayout {
                            Layout.fillWidth: true
                            Layout.minimumWidth: 0
                            spacing: 2

                            MText {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                text: "默认拖入导入模式"
                                color: Theme.textBody
                                fontSize: Theme.fontSizeMd
                                fontWeight: Theme.weightRegular
                                elideRight: true
                            }
                            MText {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                text: ImportController.importMode === "indexed"
                                    ? "本地索引：仅记录原路径，零额外磁盘占用"
                                    : "托管复制：将原图安全复制入库，支持跨设备增量同步"
                                color: Theme.textMuted
                                fontSize: Theme.fontSizeXs
                                elideRight: true
                            }
                        }

                        MButton {
                            text: "本地索引"
                            compact: true
                            active: ImportController.importMode === "indexed"
                            onClicked: ImportController.importMode = "indexed"
                        }
                        MButton {
                            text: "托管复制"
                            compact: true
                            active: ImportController.importMode === "managed"
                            onClicked: ImportController.importMode = "managed"
                        }
                    }
                }

                // 2. 重复文件策略
                Rectangle {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    implicitHeight: dupRow.implicitHeight + 18
                    radius: Theme.radiusSm
                    color: Theme.bgInput
                    border.width: 1
                    border.color: Theme.borderSubtle

                    RowLayout {
                        id: dupRow
                        anchors.fill: parent
                        anchors.leftMargin: 12
                        anchors.rightMargin: 12
                        spacing: 10

                        ColumnLayout {
                            Layout.fillWidth: true
                            Layout.minimumWidth: 0
                            spacing: 2

                            MText {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                text: "重复素材处理策略"
                                color: Theme.textBody
                                fontSize: Theme.fontSizeMd
                                fontWeight: Theme.weightRegular
                                elideRight: true
                            }
                            MText {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                text: "基于 BLAKE3 内容指纹检测完全相同的文件"
                                color: Theme.textMuted
                                fontSize: Theme.fontSizeXs
                                elideRight: true
                            }
                        }

                        MButton {
                            text: "跳过重复"
                            compact: true
                            active: ImportController.duplicatePolicy === "skip"
                            onClicked: ImportController.duplicatePolicy = "skip"
                        }
                        MButton {
                            text: "保留副本"
                            compact: true
                            active: ImportController.duplicatePolicy === "keep"
                            onClicked: ImportController.duplicatePolicy = "keep"
                        }
                    }
                }

                // 3. 常用外部编辑器管理（右键「打开方式」直达）
                Rectangle {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    implicitHeight: editorCardCol.implicitHeight + 20
                    radius: Theme.radiusSm
                    color: Theme.bgInput
                    border.width: 1
                    border.color: Theme.borderSubtle

                    ColumnLayout {
                        id: editorCardCol
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.top: parent.top
                        anchors.margins: 12
                        spacing: 8

                        RowLayout {
                            Layout.fillWidth: true
                            Layout.minimumWidth: 0
                            spacing: 8

                            ColumnLayout {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                spacing: 2

                                MText {
                                    Layout.fillWidth: true
                                    Layout.minimumWidth: 0
                                    text: "常用外部编辑器（右键「打开方式」）"
                                    color: Theme.textBody
                                    fontSize: Theme.fontSizeMd
                                    fontWeight: Theme.weightRegular
                                    elideRight: true
                                }
                                MText {
                                    Layout.fillWidth: true
                                    Layout.minimumWidth: 0
                                    text: "配置 Photoshop / Krita / Affinity 等软件，右键一键直达编辑"
                                    color: Theme.textMuted
                                    fontSize: Theme.fontSizeXs
                                    elideRight: true
                                }
                            }

                            MButton {
                                text: "+ 添加编辑器..."
                                compact: true
                                onClicked: addEditorPicker.open()
                            }
                        }

                        Repeater {
                            model: AssetContextController.externalEditors
                            delegate: Rectangle {
                                id: edRowCard
                                required property var modelData
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                implicitHeight: 34
                                radius: Theme.radiusXs
                                color: Theme.bgChip
                                border.width: 1
                                border.color: Theme.borderSubtle

                                RowLayout {
                                    anchors.fill: parent
                                    anchors.leftMargin: 10
                                    anchors.rightMargin: 6
                                    spacing: 8

                                    MText {
                                        text: String(edRowCard.modelData.name)
                                        color: Theme.textEmphasis
                                        fontSize: Theme.fontSizeXs
                                        fontWeight: Theme.weightEmphasis
                                    }

                                    MText {
                                        Layout.fillWidth: true
                                        Layout.minimumWidth: 0
                                        text: String(edRowCard.modelData.path)
                                        color: Theme.textMuted
                                        fontSize: Theme.fontSizeXs
                                        elideRight: true
                                    }

                                    MIconButton {
                                        iconText: "✕"
                                        tooltipText: "从列表移除"
                                        buttonSize: 22
                                        danger: true
                                        onClicked: AssetContextController.removeExternalEditor(String(edRowCard.modelData.path))
                                    }
                                }
                            }
                        }

                        MText {
                            visible: AssetContextController.externalEditors.length === 0
                            Layout.fillWidth: true
                            Layout.minimumWidth: 0
                            text: "暂未配置外部编辑器，点击右上角按钮选择任意 .exe 程序"
                            color: Theme.textMuted
                            fontSize: Theme.fontSizeXs
                            wrap: true
                        }
                    }
                }
            }

            // ═════════ Tab 4: 全局键盘快捷键 ═════════
            ColumnLayout {
                visible: helpModal.activeTab === "shortcuts"
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                spacing: 6

                Repeater {
                    model: [
                        { key: "Ctrl+P / J", desc: "打开全局快跳与命令面板（秒跳文件夹 / 标签 / 白板 / 工具）" },
                        { key: "Ctrl+K / /", desc: "聚焦顶部悬浮搜索 HUD 并展开高级语法与色相气泡" },
                        { key: "F", desc: "画廊：展开多维视觉筛选条 · 灯箱：切换底部胶片条" },
                        { key: "Alt+← / →", desc: "浏览历史后退 / 前进（同步支持鼠标侧键）" },
                        { key: "T", desc: "零抖动热切换 亮室浅色 / 暗房深色 主题" },
                        { key: "B / [ / I", desc: "折叠左侧抽屉 / 切换右侧悬浮属性检查器" },
                        { key: "Space / 双击", desc: "0ms 打开全屏灯箱预览（支持多画布背景与真 HDR 直出）" },
                        { key: "G / V / C / A", desc: "灯箱：构图参考线 / 灰阶明度检视 / 像素吸管 / 图钉批注" },
                        { key: "R / P / H / L", desc: "灯箱：旋转 90° / 幻灯片巡检 / 镜像翻转 / 锁定缩放" },
                        { key: "Ctrl + 滚轮", desc: "画廊实时缩放列数密度（2~12 列无缝重排）" },
                        { key: "0~5 / F2", desc: "快速评星（0 清零） / 单图或批量重命名" },
                        { key: "Ctrl+C / V / E", desc: "复制位图到剪贴板 / 粘贴图片入库 / 导出原图" }
                    ]
                    delegate: Rectangle {
                        id: shortcutRowCard
                        required property var modelData
                        Layout.fillWidth: true
                        Layout.minimumWidth: 0
                        implicitHeight: 30
                        radius: Theme.radiusXs
                        color: Theme.bgInput

                        RowLayout {
                            anchors.fill: parent
                            anchors.leftMargin: 8
                            anchors.rightMargin: 10
                            spacing: 10

                            MPill {
                                Layout.preferredWidth: 108
                                label: String(shortcutRowCard.modelData.key)
                                active: false
                            }
                            MText {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                text: String(shortcutRowCard.modelData.desc)
                                color: Theme.textSecondary
                                fontSize: Theme.fontSizeXs
                                elideRight: true
                            }
                        }
                    }
                }
            }
        }
    }

    Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }

    // 底栏：引擎信息 + 恢复默认 + 完成
    RowLayout {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        Layout.topMargin: 2
        spacing: 8

        MText {
            Layout.fillWidth: true
            Layout.minimumWidth: 0
            text: AppShellController.textEngineSummary + " · FFI v" + EngineController.ffiVersion
            color: Theme.textMuted
            fontSize: Theme.fontSizeXs
            fontWeight: Theme.weightRegular
            elideRight: true
        }

        MButton {
            text: "恢复默认"
            variant: "ghost"
            compact: true
            onClicked: AppShellController.resetUiDefaults()
        }

        MButton {
            text: "完成"
            variant: "primary"
            compact: true
            onClicked: helpModal.closed()
        }
    }
}
