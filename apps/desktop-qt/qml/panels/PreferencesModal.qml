// PreferencesModal.qml — Monolith Glass 左右分栏磨砂偏好设置中心（与插件管理器统一风格，按 Tab Loader 懒加载）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import MiaoPic

Item {
    id: prefModal

    property bool open: false
    property Item backdropSource: null
    property string activeTab: "appearance"

    signal closed()

    anchors.fill: parent
    visible: prefModal.open
    z: 80

    readonly property var tabMap: ({
        appearance: "PreferencesAppearanceTab.qml",
        browse: "PreferencesBrowseTab.qml",
        color: "PreferencesColorTab.qml",
        performance: "PreferencesPerformanceTab.qml",
        workflow: "PreferencesWorkflowTab.qml",
        shortcuts: "PreferencesShortcutsTab.qml"
    })

    readonly property var navItems: [
        { id: "appearance",  icon: "sun",     label: "外观与界面",   subtitle: "界面主题、强调色与工作区布局" },
        { id: "browse",      icon: "masonry", label: "画廊与灯箱",   subtitle: "排版模式、列数密度、卡片元信息与看图背景" },
        { id: "color",       icon: "palette", label: "色彩管理",     subtitle: "显示器广色域 3D LUT 校准与 CMYK 印刷配置" },
        { id: "performance", icon: "cpu",     label: "性能设置",     subtitle: "缩略图策略、SSD 缓存配额与磨砂渲染选项" },
        { id: "workflow",    icon: "import",  label: "导入与编辑器", subtitle: "拖入默认模式、重复策略与常用外部编辑器" },
        { id: "shortcuts",   icon: "keyboard", label: "快捷键",       subtitle: "全局键盘快捷键速查表" }
    ]

    readonly property var currentNavItem: {
        for (let i = 0; i < prefModal.navItems.length; ++i) {
            if (prefModal.navItems[i].id === prefModal.activeTab) return prefModal.navItems[i]
        }
        return prefModal.navItems[0]
    }

    onActiveTabChanged: {
        AppShellController.shortcutRecording = false
        settingsFlick.contentY = 0
    }
    onOpenChanged: {
        AppShellController.shortcutRecording = false
        navGroup.hoveredIdx = -1
        if (open) settingsFlick.contentY = 0
    }

    // 背景半透明遮罩（点击关闭）
    Rectangle {
        anchors.fill: parent
        color: Theme.overlayScrim
        MouseArea {
            anchors.fill: parent
            hoverEnabled: true
            onClicked: prefModal.closed()
            onWheel: (wheel) => { wheel.accepted = true }
        }
    }

    // 居中左右分栏磨砂主窗口（尺寸与圆角与插件管理器完全对齐）
    Item {
        id: shellFrame
        anchors.centerIn: parent
        width: Math.min(820, parent.width - 48)
        height: Math.min(584, parent.height - 56)

        GlassSurface {
            id: modalGlass
            anchors.fill: parent
            backdropSource: prefModal.backdropSource
            enableBackdropBlur: prefModal.backdropSource !== null
            liveBackdrop: true
            tintColor: prefModal.backdropSource !== null
                ? (Theme.isDark ? "#AD121216" : "#C4F4F4F7")
                : (Theme.isDark ? "#F0121216" : "#F5F4F4F7")
            borderColor: Theme.borderHud
            cornerRadius: Theme.radiusInspector
            enableShadow: true
            enableHighlight: true
        }

        // 拦截点击、悬停与滚轮事件，防止穿透至底层画廊/白板
        MouseArea {
            anchors.fill: parent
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

                // ═══════════════════════ 左侧分类导航栏 ═══════════════════════
                Rectangle {
                    Layout.fillHeight: true
                    Layout.preferredWidth: 196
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

                        // 左上标题区（与右侧顶栏等高 52px 对齐）
                        Item {
                            Layout.fillWidth: true
                            implicitHeight: 52

                            RowLayout {
                                anchors { fill: parent; leftMargin: 16; rightMargin: 12 }
                                spacing: 8

                                Rectangle {
                                    implicitWidth: 26
                                    implicitHeight: 26
                                    radius: 7
                                    color: Theme.accentSoft
                                    border.width: 1
                                    border.color: Theme.accentRing
                                    MIcon {
                                        anchors.centerIn: parent
                                        name: "settings"
                                        size: 14
                                        color: Theme.accentText
                                    }
                                }

                                MText {
                                    Layout.fillWidth: true
                                    text: "偏好设置"
                                    color: Theme.textPrimary
                                    fontSize: Theme.fontSizeMd
                                    fontWeight: Theme.weightEmphasis
                                    elideRight: true
                                }
                            }
                        }

                        Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }

                        // 设置分组导航项（单滑块磨砂悬浮胶囊，消除划过间隙时的闪烁感）
                        Item {
                            id: navGroup
                            Layout.fillWidth: true
                            Layout.margins: 10
                            implicitHeight: navCol.implicitHeight

                            readonly property int activeIdx: {
                                for (let i = 0; i < prefModal.navItems.length; ++i) {
                                    if (prefModal.navItems[i].id === prefModal.activeTab) return i
                                }
                                return 0
                            }
                            property int hoveredIdx: -1
                            property int pillIdx: 0
                            property bool pillAnimateY: false

                            function enterRow(idx: int): void {
                                navLeaveTimer.stop()
                                navGroup.pillAnimateY = (navGroup.hoveredIdx >= 0 && navGroup.hoveredIdx !== idx)
                                navGroup.pillIdx = idx
                                navGroup.hoveredIdx = idx
                            }
                            function exitRow(idx: int): void {
                                if (navGroup.hoveredIdx === idx) navLeaveTimer.restart()
                            }

                            Timer {
                                id: navLeaveTimer
                                interval: 45
                                onTriggered: navGroup.hoveredIdx = -1
                            }

                            // 共享滑动悬浮胶囊（低对比度通透玻璃层，跨行平滑跟随不闪烁）
                            Rectangle {
                                width: parent.width
                                height: 34
                                radius: 8
                                y: navGroup.pillIdx * 37
                                opacity: (navGroup.hoveredIdx >= 0 && navGroup.hoveredIdx !== navGroup.activeIdx) ? 1.0 : 0.0
                                color: Theme.isDark ? "#12FFFFFF" : "#100F172A"
                                border.width: 1
                                border.color: Theme.isDark ? "#17FFFFFF" : "#120F172A"
                                Behavior on y {
                                    enabled: navGroup.pillAnimateY
                                    NumberAnimation { duration: 115; easing.type: Easing.OutCubic }
                                }
                                Behavior on opacity { NumberAnimation { duration: 110; easing.type: Easing.OutQuad } }
                            }

                            ColumnLayout {
                                id: navCol
                                anchors { left: parent.left; right: parent.right; top: parent.top }
                                spacing: 3

                                Repeater {
                                    model: prefModal.navItems
                                    delegate: Rectangle {
                                        id: navRow
                                        required property var modelData
                                        required property int index
                                        readonly property bool active: prefModal.activeTab === String(navRow.modelData.id)

                                        Layout.fillWidth: true
                                        implicitHeight: 34
                                        radius: 8
                                        color: navRow.active ? Theme.accentSoft : "transparent"
                                        border.width: navRow.active ? 1 : 0
                                        border.color: Theme.accentRing
                                        Behavior on color { ColorAnimation { duration: 140 } }

                                        // 深色模式下左侧发光指示条（跟随主题强调色）
                                        Rectangle {
                                            visible: navRow.active && Theme.isDark
                                            width: 3
                                            height: 18
                                            radius: 1.5
                                            anchors { left: parent.left; leftMargin: 2; verticalCenter: parent.verticalCenter }
                                            color: Theme.accent
                                        }

                                        RowLayout {
                                            anchors { fill: parent; leftMargin: 10; rightMargin: 10 }
                                            spacing: 9

                                            MIcon {
                                                name: String(navRow.modelData.icon)
                                                size: 15
                                                color: navRow.active ? Theme.accentText : Theme.textSecondary
                                            }
                                            MText {
                                                Layout.fillWidth: true
                                                text: String(navRow.modelData.label)
                                                color: navRow.active ? Theme.textPrimary : Theme.textBody
                                                fontSize: Theme.fontSizeSm
                                                fontWeight: navRow.active ? Theme.weightEmphasis : Theme.weightRegular
                                                elideRight: true
                                            }
                                        }

                                        MouseArea {
                                            anchors.fill: parent
                                            hoverEnabled: true
                                            cursorShape: Qt.PointingHandCursor
                                            onEntered: navGroup.enterRow(navRow.index)
                                            onExited: navGroup.exitRow(navRow.index)
                                            onClicked: prefModal.activeTab = String(navRow.modelData.id)
                                        }
                                    }
                                }
                            }
                        }

                        Item { Layout.fillHeight: true }

                        // 左下引擎与版本摘要卡（通透圆角线框，突出磨砂玻璃背景）
                        Rectangle {
                            Layout.fillWidth: true
                            Layout.margins: 10
                            implicitHeight: footCol.implicitHeight + 14
                            radius: 8
                            antialiasing: true
                            color: "transparent"
                            border.width: 1
                            border.color: Theme.isDark ? "#24FFFFFF" : "#220F172A"

                            ColumnLayout {
                                id: footCol
                                anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; leftMargin: 10; rightMargin: 10 }
                                spacing: 2
                                MText {
                                    Layout.fillWidth: true
                                    text: "FFI v" + EngineController.ffiVersion
                                    color: Theme.textEmphasis
                                    fontSize: Theme.fontSizeXs
                                    fontWeight: Theme.weightEmphasis
                                    fontFamily: Theme.fontMono
                                    elideRight: true
                                }
                                MText {
                                    Layout.fillWidth: true
                                    text: AppShellController.textEngineSummary
                                    color: Theme.textMuted
                                    fontSize: Theme.fontSizeXs
                                    wrap: true
                                }
                            }
                        }
                    }
                }

                // 中间 1px 竖分割线
                Rectangle {
                    Layout.fillHeight: true
                    implicitWidth: 1
                    color: Theme.borderSubtle
                }

                // ═══════════════════════ 右侧设置主内容区 ═══════════════════════
                ColumnLayout {
                    Layout.fillWidth: true
                    Layout.fillHeight: true
                    Layout.minimumWidth: 0
                    spacing: 0

                    // 1. 顶部当前分类标题栏（52px 等高对齐）
                    Item {
                        Layout.fillWidth: true
                        implicitHeight: 52

                        RowLayout {
                            anchors { fill: parent; leftMargin: 18; rightMargin: 14 }
                            spacing: 10

                            ColumnLayout {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                spacing: 1

                                MText {
                                    Layout.fillWidth: true
                                    text: String(prefModal.currentNavItem.label)
                                    color: Theme.textPrimary
                                    fontSize: Theme.fontSizeMd
                                    fontWeight: Theme.weightEmphasis
                                    elideRight: true
                                }
                                MText {
                                    Layout.fillWidth: true
                                    text: String(prefModal.currentNavItem.subtitle)
                                    color: Theme.textMuted
                                    fontSize: Theme.fontSizeXs
                                    elideRight: true
                                }
                            }

                            MIconButton {
                                iconText: "✕"
                                tooltipText: "关闭 (Esc)"
                                buttonSize: 30
                                iconSize: 15
                                onClicked: prefModal.closed()
                            }
                        }
                    }

                    Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }

                    // 2. 滚动内容视口：通过 Loader 按当前激活 Tab 懒加载，仅实例化 1 页内容
                    Flickable {
                        id: settingsFlick
                        Layout.fillWidth: true
                        Layout.fillHeight: true
                        Layout.minimumWidth: 0
                        Layout.leftMargin: 16
                        Layout.rightMargin: 10
                        Layout.topMargin: 12
                        Layout.bottomMargin: 8
                        contentWidth: width - (settingsVBar.visible ? 8 : 6)
                        readonly property Item loadedTabItem: tabLoader.item as Item
                        contentHeight: (loadedTabItem ? loadedTabItem.implicitHeight : 0) + 8
                        clip: true
                        boundsBehavior: Flickable.StopAtBounds
                        ScrollBar.vertical: MScrollBar { id: settingsVBar }

                        Loader {
                            id: tabLoader
                            objectName: "preferencesTabLoader"
                            width: settingsFlick.contentWidth
                            active: prefModal.visible
                            source: prefModal.tabMap[prefModal.activeTab] || "PreferencesAppearanceTab.qml"
                        }
                    }

                    // 3. 底栏（44px 与插件管理器底栏等高对齐）
                    Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }

                    Item {
                        Layout.fillWidth: true
                        implicitHeight: 44

                        RowLayout {
                            anchors { fill: parent; leftMargin: 16; rightMargin: 14 }
                            spacing: 8

                            MText {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                text: "设置修改实时生效并自动保存"
                                color: Theme.textMuted
                                fontSize: Theme.fontSizeXs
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
                                onClicked: prefModal.closed()
                            }
                        }
                    }
                }
            }
        }
    }
}
