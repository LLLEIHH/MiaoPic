// PreferencesBrowseTab.qml — 偏好设置：画廊与灯箱标签页
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: browseTab
    spacing: 8

    // 1. 画廊默认排版模式
    MSettingsRow {
        title: "画廊排版引擎"
        description: "瀑布流保留完整纵横比，网格整齐对照，等高行适合长宽图混排"
        MOptionChipsRow {
            model: [
                { id: "masonry", label: "瀑布流" },
                { id: "grid", label: "等宽网格" },
                { id: "adaptive", label: "等高行" }
            ]
            currentValue: AppShellController.activeViewMode
            onSelected: (v) => { AppShellController.activeViewMode = String(v) }
        }
    }

    // 2. 画廊列数密度
    MSettingsRow {
        title: "画廊列数密度（当前 " + AppShellController.galleryColumns + " 列）"
        description: "画廊内按住 Ctrl + 滚轮也可实时缩放（2~12 列）"
        controlSpacing: 6

        MIconButton {
            iconText: "−"
            tooltipText: "减少列数（放大缩略图）"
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
            tooltipText: "增加列数（缩小缩略图）"
            buttonSize: 26
            enabled: AppShellController.galleryColumns < 12
            onClicked: AppShellController.galleryColumns = AppShellController.galleryColumns + 1
        }
    }

    // 3. 缩略图底部元数据
    MSettingsRow {
        title: "卡片底部信息栏"
        description: "控制瀑布流卡片下方是否显示文件名、格式与像素尺寸"
        MOptionChipsRow {
            model: [
                { id: true, label: "显示信息" },
                { id: false, label: "纯净看图" }
            ]
            currentValue: AppShellController.showCardMeta
            onSelected: (v) => { AppShellController.showCardMeta = Boolean(v) }
        }
    }

    // 4. 显示子文件夹内容开关
    MSettingsRow {
        title: "显示子文件夹内容"
        description: "选中文件夹时同时展示其子文件夹内的素材；关闭后仅显示当前层直属素材"
        MOptionChipsRow {
            model: [
                { id: true, label: "显示全部" },
                { id: false, label: "仅当前层" }
            ]
            currentValue: AppShellController.showSubfolderContents
            onSelected: (v) => { AppShellController.showSubfolderContents = Boolean(v) }
        }
    }

    // 5. 灯箱默认画布背景
    MSettingsRow {
        title: "灯箱默认画布背景"
        description: "中性灰 50% 适合校色审图，透明棋盘便于检查 PNG 抠图边缘"
        MOptionChipsRow {
            model: [
                { id: "auto", label: "跟随" },
                { id: "dark", label: "暗黑" },
                { id: "mid", label: "中性灰" },
                { id: "light", label: "画廊白" },
                { id: "checker", label: "棋盘" }
            ]
            currentValue: AppShellController.lightboxDefaultBg
            onSelected: (v) => { AppShellController.lightboxDefaultBg = String(v) }
        }
    }

    // 6. 幻灯片巡检间隔
    MSettingsRow {
        title: "灯箱幻灯片巡检间隔 (" + ShortcutRegistry.seqLightboxSlideshow + ")"
        description: "全屏灯箱按 " + ShortcutRegistry.seqLightboxSlideshow + " 开启自动巡检时的每张停留时长"
        MOptionChipsRow {
            model: [2, 3, 5, 8]
            labelSuffix: "s"
            currentValue: AppShellController.slideshowIntervalSec
            onSelected: (v) => { AppShellController.slideshowIntervalSec = Number(v) }
        }
    }
}
