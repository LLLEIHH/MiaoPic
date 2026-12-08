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
    Rectangle {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        implicitHeight: thumbGenCol.implicitHeight + 20
        radius: Theme.radiusSm
        color: Theme.bgInput
        border.width: 1
        border.color: Theme.borderSubtle

        ColumnLayout {
            id: thumbGenCol
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: parent.top
            anchors.margins: 12
            anchors.topMargin: 10
            anchors.bottomMargin: 10
            spacing: 8

            RowLayout {
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                spacing: 10

                ColumnLayout {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    spacing: 2

                    MText {
                        Layout.fillWidth: true
                        Layout.minimumWidth: 0
                        text: "缩略图生成策略"
                        color: Theme.textBody
                        fontSize: Theme.fontSizeMd
                        fontWeight: Theme.weightRegular
                        elideRight: true
                    }
                    MText {
                        Layout.fillWidth: true
                        Layout.minimumWidth: 0
                        text: AppShellController.thumbGenMode === "background"
                            ? "导入素材后在后台低占用预先生成全库缩略图，快速滚动即可实时看图"
                            : "仅在画廊滚动浏览到素材时才生成缩略图，节省后台 CPU 与磁盘空间"
                        color: Theme.textMuted
                        fontSize: Theme.fontSizeXs
                        elideRight: true
                    }
                }

                MButton {
                    text: "后台自动预生成"
                    compact: true
                    active: AppShellController.thumbGenMode === "background"
                    onClicked: {
                        AppShellController.thumbGenMode = "background"
                        MediaLabController.refreshThumbCacheStats()
                        AppShellController.showToast("已开启后台自动预生成（单核低优先级，滚动时自动让行）", "ok")
                    }
                }
                MButton {
                    text: "浏览时按需生成"
                    compact: true
                    active: AppShellController.thumbGenMode === "on_demand"
                    onClicked: {
                        AppShellController.thumbGenMode = "on_demand"
                        MediaLabController.refreshThumbCacheStats()
                        AppShellController.showToast("已切换为浏览时按需生成（已生成的缓存仍会保留）", "info")
                    }
                }
            }

            Rectangle {
                visible: AppShellController.thumbGenMode === "background" || MediaLabController.thumbPregenActive
                Layout.fillWidth: true
                implicitHeight: 1
                color: Theme.borderSubtle
            }

            // 后台预生成实时状态与手动补全/停止控制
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
                            if (MediaLabController.thumbPregenActive) {
                                return MediaLabController.thumbPregenPaused ? Theme.statusBusy : Theme.accent
                            }
                            if (MediaLabController.thumbPregenQuotaReached) return Theme.statusBusy
                            if (MediaLabController.thumbPregenTotal > 0
                                && MediaLabController.thumbPregenDone >= MediaLabController.thumbPregenTotal) {
                                return Theme.statusOk
                            }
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
                        anchors.left: parent.left
                        anchors.top: parent.top
                        anchors.bottom: parent.bottom
                        width: parent.width * MediaLabController.thumbPregenRatio
                        radius: 2
                        color: MediaLabController.thumbPregenPaused ? Theme.statusBusy : Theme.accent
                        Behavior on width { NumberAnimation { duration: 220; easing.type: Easing.OutCubic } }
                    }
                }
            }
        }
    }

    // 2. 缩略图渲染档位（性能档 / 质量档，零清空惰性升级）
    Rectangle {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        implicitHeight: thumbTierRow.implicitHeight + 18
        radius: Theme.radiusSm
        color: Theme.bgInput
        border.width: 1
        border.color: Theme.borderSubtle

        RowLayout {
            id: thumbTierRow
            anchors.fill: parent
            anchors.leftMargin: 12
            anchors.rightMargin: 12
            spacing: 10

            ColumnLayout {
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                spacing: 2

                MText {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    text: "缩略图渲染档位"
                    color: Theme.textBody
                    fontSize: Theme.fontSizeMd
                    fontWeight: Theme.weightRegular
                    elideRight: true
                }
                MText {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    text: AppShellController.displayProbeSummary
                        + " · 推荐桶 " + AppShellController.recommendedThumbBucket + "px"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    elideRight: true
                }
            }

            MButton {
                text: "性能档"
                compact: true
                active: AppShellController.thumbMode === "speed"
                onClicked: {
                    AppShellController.thumbMode = "speed"
                    MediaLabController.refreshThumbCacheStats()
                    AppShellController.showToast("已切换为性能档（保留缓存，低内存与高帧率优先）", "info")
                }
            }
            MButton {
                text: "质量档"
                compact: true
                active: AppShellController.thumbMode === "quality"
                onClicked: {
                    AppShellController.thumbMode = "quality"
                    MediaLabController.refreshThumbCacheStats()
                    AppShellController.showToast("已切换为质量档（保留缓存，视口内按需无感升级）", "info")
                }
            }
        }
    }

    // 3. 本地 SSD 缩略图缓存配额与清理
    Rectangle {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        implicitHeight: thumbQuotaRow.implicitHeight + 18
        radius: Theme.radiusSm
        color: Theme.bgInput
        border.width: 1
        border.color: Theme.borderSubtle

        RowLayout {
            id: thumbQuotaRow
            anchors.fill: parent
            anchors.leftMargin: 12
            anchors.rightMargin: 12
            spacing: 6

            ColumnLayout {
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                spacing: 2

                MText {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    text: "本地 SSD 缩略图缓存"
                    color: Theme.textBody
                    fontSize: Theme.fontSizeMd
                    fontWeight: Theme.weightRegular
                    elideRight: true
                }
                MText {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    text: MediaLabController.thumbCacheSummary
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    elideRight: true
                }
            }

            Repeater {
                model: [
                    { mb: 2048, label: "2G" },
                    { mb: 4096, label: "4G" },
                    { mb: 8192, label: "8G" },
                    { mb: 16384, label: "16G" },
                    { mb: 32768, label: "32G" }
                ]
                delegate: MButton {
                    id: quotaBtn
                    required property var modelData
                    text: String(quotaBtn.modelData.label)
                    compact: true
                    active: AppShellController.thumbDiskQuotaMb === Number(quotaBtn.modelData.mb)
                    onClicked: {
                        AppShellController.thumbDiskQuotaMb = Number(quotaBtn.modelData.mb)
                        MediaLabController.refreshThumbCacheStats()
                    }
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
    }

    // 4. 磨砂玻璃模糊特效开关（GPU 渲染性能选项）
    Rectangle {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        implicitHeight: blurRow.implicitHeight + 18
        radius: Theme.radiusSm
        color: Theme.bgInput
        border.width: 1
        border.color: Theme.borderSubtle

        RowLayout {
            id: blurRow
            anchors.fill: parent
            anchors.leftMargin: 12
            anchors.rightMargin: 12
            spacing: 10

            ColumnLayout {
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                spacing: 2

                MText {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    text: "磨砂玻璃模糊效果"
                    color: Theme.textBody
                    fontSize: Theme.fontSizeMd
                    fontWeight: Theme.weightRegular
                    elideRight: true
                }
                MText {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    text: "关闭后所有浮层与右键菜单切换为实底模式，可降低核显 GPU 占用"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    elideRight: true
                }
            }

            MButton {
                text: "开启磨砂"
                compact: true
                active: AppShellController.glassBlurEnabled
                onClicked: AppShellController.glassBlurEnabled = true
            }
            MButton {
                text: "性能实底"
                compact: true
                active: !AppShellController.glassBlurEnabled
                onClicked: AppShellController.glassBlurEnabled = false
            }
        }
    }

    // 5. 跨设备同步缩略图（默认关闭，仅写入本机 SSD）
    Rectangle {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        implicitHeight: thumbSyncRow.implicitHeight + 18
        radius: Theme.radiusSm
        color: Theme.bgInput
        border.width: 1
        border.color: Theme.borderSubtle

        RowLayout {
            id: thumbSyncRow
            anchors.fill: parent
            anchors.leftMargin: 12
            anchors.rightMargin: 12
            spacing: 10

            ColumnLayout {
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                spacing: 2

                MText {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    text: "跨设备同步缩略图"
                    color: Theme.textBody
                    fontSize: Theme.fontSizeMd
                    fontWeight: Theme.weightRegular
                    elideRight: true
                }
                MText {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    text: SyncController.isNasShared
                        ? "NAS 协作模式已自动启用共享缩略图 L2.5（.miaopic-sync/thumbs/），新成员零等待按需回填本机 SSD"
                        : (AppShellController.syncThumbsToLibrary
                            ? "开启：额外将缩略图同步写入素材库目录供多设备复用"
                            : "默认关闭：仅存于本机 SSD，避免污染 NAS / 云盘目录")
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    elideRight: true
                }
            }

            MButton {
                text: "仅本地 SSD"
                compact: true
                enabled: !SyncController.isNasShared
                active: !SyncController.isNasShared && !AppShellController.syncThumbsToLibrary
                onClicked: AppShellController.syncThumbsToLibrary = false
            }
            MButton {
                text: SyncController.isNasShared ? "NAS L2.5 已启用" : "同步至库目录"
                compact: true
                enabled: !SyncController.isNasShared
                active: SyncController.isNasShared || AppShellController.syncThumbsToLibrary
                onClicked: AppShellController.syncThumbsToLibrary = true
            }
        }
    }
}
