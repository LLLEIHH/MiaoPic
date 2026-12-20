// PreferencesBrowseTab.qml — 偏好设置：画廊与灯箱标签页
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: browseTab
    spacing: 0

    // 分组：画廊显示
    MText {
        Layout.leftMargin: 4
        Layout.topMargin: 4
        Layout.bottomMargin: 2
        text: "画廊显示"
        color: Theme.textMuted
        fontSize: Theme.fontSizeXs
        fontWeight: Theme.weightEmphasis
    }

    // 1. 画廊默认排版模式
    MSettingsRow {
        title: "画廊排版"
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

    // 2. 画廊列数密度
    MSettingsRow {
        title: "每行列数（" + AppShellController.galleryColumns + " 列）"
        description: "在画廊中按 Ctrl + 滚轮也可缩放"
        controlSpacing: 6

        MIconButton {
            iconText: "−"
            tooltipText: "减少列数"
            buttonSize: 26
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
            iconText: "+"
            tooltipText: "增加列数"
            buttonSize: 26
            enabled: AppShellController.galleryColumns < 12
            onClicked: AppShellController.galleryColumns = AppShellController.galleryColumns + 1
        }
    }

    // 3. 缩略图底部元数据
    MSettingsRow {
        title: "卡片底部信息"
        description: "显示文件名、格式与尺寸"
        MToggleSwitch {
            checked: AppShellController.showCardMeta
            onToggled: (next) => { AppShellController.showCardMeta = next }
        }
    }

    // 4. 显示子文件夹内容开关
    MSettingsRow {
        title: "显示子文件夹内容"
        description: "打开文件夹时同时展示子文件夹内的素材"
        MOptionChipsRow {
            model: [
                { id: true, label: "包含子文件夹" },
                { id: false, label: "仅当前层" }
            ]
            currentValue: AppShellController.showSubfolderContents
            onSelected: (v) => { AppShellController.showSubfolderContents = Boolean(v) }
        }
    }

    // 5. 文件夹图标大小
    MSettingsRow {
        showDivider: false
        title: "文件夹图标大小（" + AppShellController.folderIconSize + "px）"
        description: "调整画廊顶部子文件夹卡片的显示尺寸"
        controlSpacing: 6

        MIconButton {
            iconText: "−"
            tooltipText: "缩小文件夹图标"
            buttonSize: 26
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
            iconText: "+"
            tooltipText: "放大文件夹图标"
            buttonSize: 26
            enabled: AppShellController.folderIconSize < 328
            onClicked: AppShellController.folderIconSize = AppShellController.folderIconSize + 16
        }
    }

    // 分组：全屏灯箱
    MText {
        Layout.leftMargin: 4
        Layout.topMargin: 18
        Layout.bottomMargin: 2
        text: "全屏灯箱"
        color: Theme.textMuted
        fontSize: Theme.fontSizeXs
        fontWeight: Theme.weightEmphasis
    }

    // 5. 灯箱默认画布背景
    MSettingsRow {
        title: "灯箱默认背景"
        description: "棋盘背景便于查看透明区域"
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

    // 6. 幻灯片巡检间隔
    MSettingsRow {
        showDivider: false
        title: "幻灯片播放间隔 (" + ShortcutRegistry.seqLightboxSlideshow + ")"
        description: "灯箱自动播放时每张图的停留时长"
        MOptionChipsRow {
            model: [2, 3, 5, 8]
            labelSuffix: "s"
            currentValue: AppShellController.slideshowIntervalSec
            onSelected: (v) => { AppShellController.slideshowIntervalSec = Number(v) }
        }
    }
}
