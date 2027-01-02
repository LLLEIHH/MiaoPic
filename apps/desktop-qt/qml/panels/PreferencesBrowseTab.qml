// PreferencesBrowseTab.qml — Atelier 偏好设置：画廊与灯箱（精简冗余描述，以控件自身清晰传达）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: browseTab
    spacing: 0

    MText {
        Layout.leftMargin: 4
        Layout.topMargin: 6
        Layout.bottomMargin: 2
        text: "画廊"
        color: Theme.textMuted
        fontSize: Theme.fontSizeXs
        fontWeight: Theme.weightEmphasis
    }

    MSettingsRow {
        title: "布局"
        MOptionChipsRow {
            model: [
                { id: "masonry", label: "瀑布流" },
                { id: "grid", label: "网格" },
                { id: "adaptive", label: "等高行" }
            ]
            currentValue: AppShellController.activeViewMode
            onSelected: (v) => { AppShellController.activeViewMode = String(v) }
        }
    }

    MSettingsRow {
        title: "每行列数"
        controlSpacing: 6

        MIconButton {
            iconName: "minus"
            iconSize: 13
            tooltipText: "减少列数"
            buttonSize: 26
            circular: true
            enabled: AppShellController.galleryColumns > 2
            onClicked: AppShellController.galleryColumns = AppShellController.galleryColumns - 1
        }
        MOptionChipsRow {
            model: [3, 5, 7, 9]
            labelSuffix: " 列"
            currentValue: AppShellController.galleryColumns
            onSelected: (v) => { AppShellController.galleryColumns = Number(v) }
        }
        MIconButton {
            iconName: "plus"
            iconSize: 13
            tooltipText: "增加列数"
            buttonSize: 26
            circular: true
            enabled: AppShellController.galleryColumns < 12
            onClicked: AppShellController.galleryColumns = AppShellController.galleryColumns + 1
        }
    }

    MSettingsRow {
        title: "卡片底部信息"
        MToggleSwitch {
            checked: AppShellController.showCardMeta
            onToggled: (next) => { AppShellController.showCardMeta = next }
        }
    }

    MSettingsRow {
        title: "子文件夹内容"
        MOptionChipsRow {
            model: [
                { id: true, label: "含子目录" },
                { id: false, label: "仅当前层" }
            ]
            currentValue: AppShellController.showSubfolderContents
            onSelected: (v) => { AppShellController.showSubfolderContents = Boolean(v) }
        }
    }

    MSettingsRow {
        title: "叠放素材显示"
        MOptionChipsRow {
            model: [
                { id: true, label: "收拢为封面" },
                { id: false, label: "全部平铺" }
            ]
            currentValue: AppShellController.collapseStacks
            onSelected: (v) => { AppShellController.collapseStacks = Boolean(v) }
        }
    }

    MSettingsRow {
        showDivider: false
        title: "子文件夹卡片"
        controlSpacing: 6

        MIconButton {
            iconName: "minus"
            iconSize: 13
            tooltipText: "缩小"
            buttonSize: 26
            circular: true
            enabled: AppShellController.folderIconSize > 120
            onClicked: AppShellController.folderIconSize = AppShellController.folderIconSize - 16
        }
        MOptionChipsRow {
            model: [
                { id: 136, label: "小" },
                { id: 184, label: "中" },
                { id: 232, label: "大" },
                { id: 280, label: "特大" }
            ]
            currentValue: AppShellController.folderIconSize
            onSelected: (v) => { AppShellController.folderIconSize = Number(v) }
        }
        MIconButton {
            iconName: "plus"
            iconSize: 13
            tooltipText: "放大"
            buttonSize: 26
            circular: true
            enabled: AppShellController.folderIconSize < 328
            onClicked: AppShellController.folderIconSize = AppShellController.folderIconSize + 16
        }
    }

    MText {
        Layout.leftMargin: 4
        Layout.topMargin: 18
        Layout.bottomMargin: 2
        text: "灯箱"
        color: Theme.textMuted
        fontSize: Theme.fontSizeXs
        fontWeight: Theme.weightEmphasis
    }

    MSettingsRow {
        title: "默认背景"
        MOptionChipsRow {
            model: [
                { id: "auto", label: "跟随" },
                { id: "dark", label: "深黑" },
                { id: "mid", label: "中灰" },
                { id: "light", label: "浅白" },
                { id: "checker", label: "棋盘" }
            ]
            currentValue: AppShellController.lightboxDefaultBg
            onSelected: (v) => { AppShellController.lightboxDefaultBg = String(v) }
        }
    }

    MSettingsRow {
        showDivider: false
        title: "幻灯片间隔 (" + ShortcutRegistry.formatDisplay(ShortcutRegistry.seqLightboxSlideshow) + ")"
        MOptionChipsRow {
            model: [2, 3, 5, 8]
            labelSuffix: "s"
            currentValue: AppShellController.slideshowIntervalSec
            onSelected: (v) => { AppShellController.slideshowIntervalSec = Number(v) }
        }
    }
}
