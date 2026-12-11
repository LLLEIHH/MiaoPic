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
        title: "缩略图生成策略"
        description: AppShellController.thumbGenMode === "background"
            ? "导入素材后在后台低占用预先生成全库缩略图，快速滚动即可实时看图"
            : "仅在画廊滚动浏览到素材时才生成缩略图，节省后台 CPU 与磁盘空间"
        showFooterDivider: AppShellController.thumbGenMode === "background" || MediaLabController.thumbPregenActive

        MOptionChipsRow {
            model: [
                { id: "background", label: "后台自动预生成" },
                { id: "on_demand", label: "浏览时按需生成" }
            ]
            currentValue: AppShellController.thumbGenMode
            onSelected: (v) => {
                const mode = String(v)
                AppShellController.thumbGenMode = mode
                MediaLabController.refreshThumbCacheStats()
                AppShellController.showToast(
                    mode === "background"
                        ? "已开启后台自动预生成（单核低优先级，滚动时自动让行）"
                        : "已切换为浏览时按需生成（已生成的缓存仍会保留）",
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
        title: "缩略图渲染档位"
        description: AppShellController.displayProbeSummary + " · 推荐桶 " + AppShellController.recommendedThumbBucket + "px"
        MOptionChipsRow {
            model: [
                { id: "speed", label: "性能档" },
                { id: "quality", label: "质量档" }
            ]
            currentValue: AppShellController.thumbMode
            onSelected: (v) => {
                const mode = String(v)
                AppShellController.thumbMode = mode
                MediaLabController.refreshThumbCacheStats()
                AppShellController.showToast(
                    mode === "speed"
                        ? "已切换为性能档（保留缓存，低内存与高帧率优先）"
                        : "已切换为质量档（保留缓存，视口内按需无感升级）",
                    "info"
                )
            }
        }
    }

    // 3. 本地 SSD 缩略图缓存配额与清理
    MSettingsRow {
        title: "本地 SSD 缩略图缓存"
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
        title: "磨砂玻璃模糊效果"
        description: "关闭后所有浮层与右键菜单切换为实底模式，可降低核显 GPU 占用"
        MOptionChipsRow {
            model: [
                { id: true, label: "开启磨砂" },
                { id: false, label: "性能实底" }
            ]
            currentValue: AppShellController.glassBlurEnabled
            onSelected: (v) => { AppShellController.glassBlurEnabled = Boolean(v) }
        }
    }

    // 5. 跨设备同步缩略图（默认关闭，仅写入本机 SSD）
    MSettingsRow {
        title: "跨设备同步缩略图"
        description: SyncController.isNasShared
            ? "NAS 协作模式已自动启用共享缩略图 L2.5（.miaopic-sync/thumbs/），新成员零等待按需回填本机 SSD"
            : (AppShellController.syncThumbsToLibrary
                ? "开启：额外将缩略图同步写入素材库目录供多设备复用"
                : "默认关闭：仅存于本机 SSD，避免污染 NAS / 云盘目录")

        MOptionChipsRow {
            itemsEnabled: !SyncController.isNasShared
            model: [
                { id: false, label: "仅本地 SSD" },
                { id: true, label: SyncController.isNasShared ? "NAS L2.5 已启用" : "同步至库目录" }
            ]
            currentValue: SyncController.isNasShared || AppShellController.syncThumbsToLibrary
            onSelected: (v) => { AppShellController.syncThumbsToLibrary = Boolean(v) }
        }
    }
}
