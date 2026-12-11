// PreferencesAppearanceTab.qml — 偏好设置：外观与界面标签页
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: appearanceTab
    spacing: 8

    // 1. 主题模式
    MSettingsRow {
        title: "界面主题 (" + ShortcutRegistry.seqToggleTheme + ")"
        description: "亮室浅色与暗房深色双中性灰画布，切换零布局抖动"
        MOptionChipsRow {
            model: [
                { id: "light", label: "亮室浅色" },
                { id: "dark", label: "暗房深色" },
                { id: "system", label: "跟随系统" }
            ]
            currentValue: Theme.themeMode
            onSelected: (v) => Theme.setThemeMode(String(v))
        }
    }

    // 2. 主题强调色（带真实色点预览）
    MSettingsRow {
        title: "主题强调色"
        description: "用于当前选中态、主操作按钮与星标高亮"
        MOptionChipsRow {
            chipStyle: true
            chipHeight: Theme.controlHeightSm
            model: [
                { id: "orange", label: "焦橙", swatch: "#FF5A1F" },
                { id: "cobalt", label: "冰川蓝", swatch: "#3B82F6" },
                { id: "emerald", label: "翡翠绿", swatch: "#10B981" },
                { id: "mono", label: "黑白", swatch: Theme.isDark ? "#E4E4EA" : "#24242B" }
            ]
            currentValue: AppShellController.accentPreset
            onSelected: (v) => { AppShellController.accentPreset = String(v) }
        }
    }

    // 3. 左侧抽屉宽度
    MSettingsRow {
        title: "左侧抽屉宽度（当前 " + Math.round(AppShellController.sidebarWidth) + "px）"
        description: "也可直接拖动侧栏右缘自由调整（168~360px）"
        MOptionChipsRow {
            model: [184, 220, 260, 320]
            labelSuffix: "px"
            currentValue: Math.round(AppShellController.sidebarWidth)
            onSelected: (v) => {
                AppShellController.sidebarCollapsed = false
                AppShellController.sidebarWidth = Number(v)
                AppShellController.saveState()
            }
        }
    }

    // 4. 属性检查器形态
    MSettingsRow {
        title: "属性检查器样式 (" + ShortcutRegistry.seqToggleInspector + ")"
        description: "设置属性检查器右侧展示状态（均保持圆角纯色悬浮、无底层阴影）"
        MOptionChipsRow {
            model: [
                { id: false, label: "标准悬浮" },
                { id: true, label: "右侧固定" }
            ]
            currentValue: AppShellController.inspectorPinned
            onSelected: (v) => { AppShellController.inspectorPinned = Boolean(v) }
        }
    }
}
