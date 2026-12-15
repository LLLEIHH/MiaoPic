// PreferencesPerformanceTab.qml — 偏好设置：性能与缓存标签页
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: perfTab
    spacing: 8

    Component.onCompleted: MediaLabController.refreshThumbCacheStats()

    // 1. 缩略图生成策略（后台自动预生成 / 浏览时按需生成 + 实时预生成进度）
    MSettingsRow {
        title: "缩略图生成方式"
        description: AppShellController.thumbGenMode === "background"
            ? "导入后后台预先生成，滚动更流畅"
            : "仅在浏览到时生成，更省资源"
        showFooterDivider: AppShellController.thumbGenMode === "background" || MediaLabController.thumbPregenActive

        MOptionChipsRow {
            model: [
                { id: "background", label: "后台预生成" },
                { id: "on_demand", label: "浏览时生成" }
            ]
            currentValue: AppShellController.thumbGenMode
            onSelected: (v) => {
                const mode = String(v)
                AppShellController.thumbGenMode = mode
                MediaLabController.refreshThumbCacheStats()
                AppShellController.showToast(
                    mode === "background"
                        ? "已切换为后台预生成"
                        : "已切换为浏览时生成",
                    mode === "background" ? "ok" : "info"
                )
            }
        }

        footer: [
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
                            if (MediaLabController.thumbPregenActive) return MediaLabController.thumbPregenPaused ? Theme.statusBusy : Theme.accent
                            if (MediaLabController.thumbPregenQuotaReached) return Theme.statusBusy
                            if (MediaLabController.thumbPregenTotal > 0 && MediaLabController.thumbPregenDone >= MediaLabController.thumbPregenTotal) return Theme.statusOk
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
                        text: "立即生成"
                        variant: "ghost"
                        compact: true
                        onClicked: {
                            MediaLabController.triggerBackgroundThumbPregenNow()
                            AppShellController.showToast("已开始后台生成缩略图", "info")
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
                        anchors { left: parent.left; top: parent.top; bottom: parent.bottom }
                        width: parent.width * MediaLabController.thumbPregenRatio
                        radius: 2
                        color: MediaLabController.thumbPregenPaused ? Theme.statusBusy : Theme.accent
                        Behavior on width { NumberAnimation { duration: 220; easing.type: Easing.OutCubic } }
                    }
                }
            }
        ]
    }

    // 2. 缩略图渲染档位（性能档 / 质量档，零清空惰性升级）
    MSettingsRow {
        title: "缩略图清晰度"
        description: AppShellController.displayProbeSummary + " · 推荐 " + AppShellController.recommendedThumbBucket + "px"
        MOptionChipsRow {
            model: [
                { id: "speed", label: "流畅优先" },
                { id: "quality", label: "清晰优先" }
            ]
            currentValue: AppShellController.thumbMode
            onSelected: (v) => {
                const mode = String(v)
                AppShellController.thumbMode = mode
                MediaLabController.refreshThumbCacheStats()
                AppShellController.showToast(
                    mode === "speed"
                        ? "已切换为流畅优先"
                        : "已切换为清晰优先",
                    "info"
                )
            }
        }
    }

    // 3. 本地 SSD 缩略图缓存配额与清理
    MSettingsRow {
        title: "本地缩略图缓存"
        description: MediaLabController.thumbCacheSummary
        controlSpacing: 6

        MOptionChipsRow {
            model: [
                { mb: 2048, label: "2G" },
                { mb: 4096, label: "4G" },
                { mb: 8192, label: "8G" },
                { mb: 16384, label: "16G" },
                { mb: 32768, label: "32G" }
            ]
            currentValue: AppShellController.thumbDiskQuotaMb
            onSelected: (v) => {
                AppShellController.thumbDiskQuotaMb = Number(v)
                MediaLabController.refreshThumbCacheStats()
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

    // 4. 磨砂玻璃模糊特效开关（GPU 渲染性能选项）
    MSettingsRow {
        title: "磨砂玻璃效果"
        description: "关闭后切换为纯色背景，可降低显卡占用"
        MOptionChipsRow {
            model: [
                { id: true, label: "开启" },
                { id: false, label: "关闭" }
            ]
            currentValue: AppShellController.glassBlurEnabled
            onSelected: (v) => { AppShellController.glassBlurEnabled = Boolean(v) }
        }
    }

    // 5. 跨设备同步缩略图（默认关闭，仅写入本机 SSD）
    MSettingsRow {
        title: "跨设备同步缩略图"
        description: SyncController.isNasShared
            ? "NAS 共享模式已自动开启，其他设备无需重复生成"
            : (AppShellController.syncThumbsToLibrary
                ? "同时保存到素材库目录，供多设备共用"
                : "仅保存在本机，不占用共享目录空间")

        MOptionChipsRow {
            itemsEnabled: !SyncController.isNasShared
            model: [
                { id: false, label: "仅本机" },
                { id: true, label: SyncController.isNasShared ? "NAS 共享已开" : "同步到库目录" }
            ]
            currentValue: SyncController.isNasShared || AppShellController.syncThumbsToLibrary
            onSelected: (v) => { AppShellController.syncThumbsToLibrary = Boolean(v) }
        }
    }
}
