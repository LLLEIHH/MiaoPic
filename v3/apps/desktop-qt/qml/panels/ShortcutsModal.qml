// ShortcutsModal.qml — Monolith Glass 外观设置（主题/抽屉宽度/字体）与快捷键契约
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

MModal {
    id: helpModal

    title: "外观设置与快捷键"
    dialogWidth: 520

    // 1. 主题模式（亮室浅色 / 暗房深色 / 跟随系统）
    RowLayout {
        Layout.fillWidth: true
        spacing: 8

        MText { text: "界面主题 (T)"; color: Theme.textSecondary; fontSize: Theme.fontSizeSm }
        Item { Layout.fillWidth: true }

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

    // 1b. Studio 主强调色方案
    RowLayout {
        Layout.fillWidth: true
        spacing: 8

        MText { text: "主题强调色"; color: Theme.textSecondary; fontSize: Theme.fontSizeSm }
        Item { Layout.fillWidth: true }

        Repeater {
            model: [
                { id: "orange", label: "焦橙" },
                { id: "cobalt", label: "冰川蓝" },
                { id: "emerald", label: "翡翠绿" },
                { id: "mono", label: "纯粹黑白" }
            ]
            delegate: MButton {
                id: accBtn
                required property var modelData
                text: String(accBtn.modelData.label)
                compact: true
                active: AppShellController.accentPreset === String(accBtn.modelData.id)
                onClicked: AppShellController.accentPreset = String(accBtn.modelData.id)
            }
        }
    }

    // 2. 左侧抽屉自由宽度档位（v3 解锁至 360px）
    RowLayout {
        Layout.fillWidth: true
        spacing: 8

        MText { text: "左侧抽屉宽度"; color: Theme.textSecondary; fontSize: Theme.fontSizeSm }
        Item { Layout.fillWidth: true }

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

    // 3. 字体渲染档位
    RowLayout {
        Layout.fillWidth: true
        spacing: 8

        MText { text: "字体渲染档位"; color: Theme.textSecondary; fontSize: Theme.fontSizeSm }
        Item { Layout.fillWidth: true }

        Repeater {
            model: [
                { id: 0, label: "自动（推荐）" },
                { id: 1, label: "清晰锐利" },
                { id: 2, label: "平滑柔和" }
            ]
            delegate: MButton {
                id: presetBtn
                required property var modelData
                text: String(presetBtn.modelData.label)
                compact: true
                active: AppShellController.textRenderPreset === presetBtn.modelData.id
                onClicked: AppShellController.textRenderPreset = presetBtn.modelData.id
            }
        }
    }

    Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }

    // 4. 全局键盘快捷键契约
    Repeater {
        model: [
            { key: "Ctrl+P / J", desc: "打开 Raycast 级全局快跳与命令面板（秒跳文件夹/标签/白板/工具）" },
            { key: "F", desc: "画廊：展开多维视觉筛选条 · 灯箱：切换胶片条" },
            { key: "Alt+← / →", desc: "浏览历史后退 / 前进（同步支持鼠标侧键）" },
            { key: "G / V / C / A", desc: "灯箱：构图参考线 / 灰阶明度检视 / 像素吸管 / 空间图钉批注" },
            { key: "R / P / H", desc: "灯箱：旋转 90° / 幻灯片自动巡检 / 镜像翻转" },
            { key: "T", desc: "零抖动热切换 亮室浮境（浅色） / 暗房浮境（深色）" },
            { key: "Ctrl+K / /", desc: "聚焦顶部悬浮搜索 HUD 并展开高级语法与色相气泡" },
            { key: "B / [ / I", desc: "折叠抽屉 / 切换右侧悬浮玻璃检查器（支持图钉固定）" },
            { key: "Space / 双击", desc: "0ms 打开全屏灯箱预览（支持三档画布背景与真 HDR 直出）" },
            { key: "Ctrl + 滚轮", desc: "画廊缩放列数密度（2~12 列实时重排）" },
            { key: "0~5 / Ctrl+C/V", desc: "快速评星 / 复制位图 / 剪贴板粘贴入库" }
        ]
        delegate: RowLayout {
            id: shortcutRow
            required property var modelData
            Layout.fillWidth: true
            spacing: 10

            MPill { label: String(shortcutRow.modelData.key); active: false }
            MText {
                Layout.fillWidth: true
                text: String(shortcutRow.modelData.desc)
                color: Theme.textSecondary
                fontSize: Theme.fontSizeXs
                elideRight: true
            }
        }
    }

    Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }

    RowLayout {
        Layout.fillWidth: true
        Layout.topMargin: 2

        Text {
            Layout.fillWidth: true
            text: AppShellController.textEngineSummary + " · FFI v" + EngineController.ffiVersion
            color: Theme.textMuted
            font.family: Theme.fontMono
            font.pixelSize: 10
            elide: Text.ElideRight
        }

        MButton {
            text: "完成"
            variant: "primary"
            compact: true
            onClicked: helpModal.closed()
        }
    }
}
