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
        { id: "appearance",  icon: "sun",      label: "常规与外观" },
        { id: "browse",      icon: "masonry",  label: "画廊与灯箱" },
        { id: "color",       icon: "palette",  label: "色彩管理" },
        { id: "performance", icon: "cpu",      label: "性能与缓存" },
        { id: "workflow",    icon: "import",   label: "导入与编辑器" },
        { id: "ai",          icon: "smart",    label: "AI 设置" },
        { id: "mcp",         icon: "plugins",  label: "MCP 服务" },
        { id: "shortcuts",   icon: "keyboard", label: "快捷键" }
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

        // 左下引擎与版本摘要（极简顶分割线 + 纯文字，消除多余方框）
        Rectangle {
            Layout.fillWidth: true
            Layout.leftMargin: 12
            Layout.rightMargin: 12
            implicitHeight: 1
            color: Theme.borderSubtle
        },

        ColumnLayout {
            Layout.fillWidth: true
            Layout.leftMargin: 14
            Layout.rightMargin: 14
            Layout.topMargin: 10
            Layout.bottomMargin: 12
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
    ]

    // ═══════════════════════ 右侧设置主内容区 ═══════════════════════
    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        // 1. 顶部当前分类标题栏（54px，与 MGlassSplitModal 左侧栏顶栏严格对齐）
        Item {
            Layout.fillWidth: true
            implicitHeight: 54

            RowLayout {
                anchors { fill: parent; leftMargin: 24; rightMargin: 16 }
                spacing: 12

                MText {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    Layout.alignment: Qt.AlignVCenter
                    text: String(prefModal.currentNavItem.label)
                    color: Theme.textPrimary
                    fontSize: Theme.fontSizeLg
                    fontWeight: Theme.weightEmphasis
                    elideRight: true
                }

                MIconButton {
                    iconName: "close"
                    tooltipText: "关闭 (Esc)"
                    buttonSize: 26
                    iconSize: 13
                    circular: true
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
            Layout.leftMargin: 24
            Layout.rightMargin: 16
            Layout.topMargin: 10
            Layout.bottomMargin: 14
            contentWidth: Math.max(0, width - 8)
            readonly property Item loadedTabItem: tabLoader.item as Item
            contentHeight: (loadedTabItem ? loadedTabItem.implicitHeight : 0) + 18
            onContentHeightChanged: {
                const maxY = Math.max(0, contentHeight - height)
                if (contentY > maxY) contentY = maxY
            }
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

        // 3. 底栏（Theme.modalFooterHeight = 44px 与插件管理器底栏等高对齐）
        Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }

        Item {
            id: prefFooter
            property bool confirmResetArmed: false
            Layout.fillWidth: true
            implicitHeight: Theme.modalFooterHeight

            Timer {
                id: resetArmTimer
                interval: 4500
                repeat: false
                onTriggered: prefFooter.confirmResetArmed = false
            }

            RowLayout {
                anchors { fill: parent; leftMargin: 24; rightMargin: 18 }
                spacing: 8

                Item { Layout.fillWidth: true }
                MButton {
                    visible: prefFooter.confirmResetArmed
                    text: "取消"
                    variant: "ghost"
                    compact: true
                    pill: true
                    onClicked: {
                        resetArmTimer.stop()
                        prefFooter.confirmResetArmed = false
                    }
                }
                MButton {
                    text: prefFooter.confirmResetArmed ? "确认恢复全部默认" : "恢复默认…"
                    variant: prefFooter.confirmResetArmed ? "danger" : "ghost"
                    compact: true
                    pill: true
                    onClicked: {
                        if (!prefFooter.confirmResetArmed) {
                            prefFooter.confirmResetArmed = true
                            resetArmTimer.restart()
                        } else {
                            resetArmTimer.stop()
                            prefFooter.confirmResetArmed = false
                            AppShellController.resetUiDefaults()
                        }
                    }
                }
                MButton {
                    text: "完成"
                    variant: "primary"
                    compact: true
                    pill: true
                    onClicked: prefModal.closed()
                }
            }
        }
    }
}
