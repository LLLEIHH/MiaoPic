// PreferencesModal.qml — Monolith Glass 左右分栏磨砂偏好设置中心（基于 MGlassSplitModal + MSlidingNavGroup，按 Tab Loader 懒加载）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import MiaoPic

MGlassSplitModal {
    id: prefModal

    property string activeTab: "appearance"

    splitLayout: true
    sidebarIcon: "settings"
    sidebarTitle: "偏好设置"

    readonly property var tabMap: ({
        appearance: "PreferencesAppearanceTab.qml",
        browse: "PreferencesBrowseTab.qml",
        color: "PreferencesColorTab.qml",
        performance: "PreferencesPerformanceTab.qml",
        workflow: "PreferencesWorkflowTab.qml",
        ai: "PreferencesAiTab.qml",
        mcp: "PreferencesMcpTab.qml",
        shortcuts: "PreferencesShortcutsTab.qml"
    })

    readonly property var navItems: [
        { id: "appearance",  icon: "sun",      label: "外观与界面",   subtitle: "界面主题、强调色与工作区布局" },
        { id: "browse",      icon: "masonry",  label: "画廊与灯箱",   subtitle: "排版模式、列数密度、卡片元信息与看图背景" },
        { id: "color",       icon: "palette",  label: "色彩管理",     subtitle: "显示器广色域 3D LUT 校准与 CMYK 印刷配置" },
        { id: "performance", icon: "cpu",      label: "性能设置",     subtitle: "缩略图策略、SSD 缓存配额与磨砂渲染选项" },
        { id: "workflow",    icon: "import",   label: "导入与编辑器", subtitle: "拖入默认模式、重复策略与常用外部编辑器" },
        { id: "ai",          icon: "smart",    label: "AI 模型中心",  subtitle: "DPAPI 加密凭证、OpenAI/Ollama/Gemini 与 ComfyUI 接口配置" },
        { id: "mcp",         icon: "plugins",  label: "MCP 服务",     subtitle: "本地 Streamable HTTP / Stdio 桥接、分级权限与操作撤回" },
        { id: "shortcuts",   icon: "keyboard", label: "快捷键",       subtitle: "全局与白板键盘快捷键管理" }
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
        navGroup.resetHover()
        if (open) settingsFlick.contentY = 0
    }

    // ═══════════════════════ 左侧分类导航内容 ═══════════════════════
    sidebarContent: [
        MSlidingNavGroup {
            id: navGroup
            Layout.fillWidth: true
            Layout.margins: 10
            items: prefModal.navItems
            activeId: prefModal.activeTab
            selectable: true
            onTriggered: (tabId) => { prefModal.activeTab = tabId }
        },

        Item { Layout.fillHeight: true },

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
    ]

    // ═══════════════════════ 右侧设置主内容区 ═══════════════════════
    ColumnLayout {
        anchors.fill: parent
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
                    iconName: "close"
                    tooltipText: "关闭 (Esc)"
                    buttonSize: 30
                    iconSize: 16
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
            contentWidth: Math.max(0, width - 8)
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
