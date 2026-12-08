// PreferencesBrowseTab.qml — 偏好设置：画廊与灯箱标签页
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: browseTab
    spacing: 8

    // 1. 画廊默认排版模式
    Rectangle {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        implicitHeight: viewModeRow.implicitHeight + 18
        radius: Theme.radiusSm
        color: Theme.bgInput
        border.width: 1
        border.color: Theme.borderSubtle

        RowLayout {
            id: viewModeRow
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
                    text: "画廊排版引擎"
                    color: Theme.textBody
                    fontSize: Theme.fontSizeMd
                    fontWeight: Theme.weightRegular
                    elideRight: true
                }
                MText {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    text: "瀑布流保留完整纵横比，网格整齐对照，等高行适合长宽图混排"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    elideRight: true
                }
            }

            Repeater {
                model: [
                    { id: "masonry", label: "瀑布流" },
                    { id: "grid", label: "等宽网格" },
                    { id: "adaptive", label: "等高行" }
                ]
                delegate: MButton {
                    id: vmBtn
                    required property var modelData
                    text: String(vmBtn.modelData.label)
                    compact: true
                    active: AppShellController.activeViewMode === String(vmBtn.modelData.id)
                    onClicked: AppShellController.activeViewMode = String(vmBtn.modelData.id)
                }
            }
        }
    }

    // 2. 画廊列数密度
    Rectangle {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        implicitHeight: colRow.implicitHeight + 18
        radius: Theme.radiusSm
        color: Theme.bgInput
        border.width: 1
        border.color: Theme.borderSubtle

        RowLayout {
            id: colRow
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
                    text: "画廊列数密度（当前 " + AppShellController.galleryColumns + " 列）"
                    color: Theme.textBody
                    fontSize: Theme.fontSizeMd
                    fontWeight: Theme.weightRegular
                    elideRight: true
                }
                MText {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    text: "画廊内按住 Ctrl + 滚轮也可实时缩放（2~12 列）"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    elideRight: true
                }
            }

            MIconButton {
                iconText: "−"
                tooltipText: "减少列数（放大缩略图）"
                buttonSize: 26
                enabled: AppShellController.galleryColumns > 2
                onClicked: AppShellController.galleryColumns = AppShellController.galleryColumns - 1
            }
            Repeater {
                model: [3, 5, 7, 9]
                delegate: MButton {
                    id: colPresetBtn
                    required property int modelData
                    text: colPresetBtn.modelData + " 列"
                    compact: true
                    active: AppShellController.galleryColumns === colPresetBtn.modelData
                    onClicked: AppShellController.galleryColumns = colPresetBtn.modelData
                }
            }
            MIconButton {
                iconText: "+"
                tooltipText: "增加列数（缩小缩略图）"
                buttonSize: 26
                enabled: AppShellController.galleryColumns < 12
                onClicked: AppShellController.galleryColumns = AppShellController.galleryColumns + 1
            }
        }
    }

    // 3. 缩略图底部元数据
    Rectangle {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        implicitHeight: metaRow.implicitHeight + 18
        radius: Theme.radiusSm
        color: Theme.bgInput
        border.width: 1
        border.color: Theme.borderSubtle

        RowLayout {
            id: metaRow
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
                    text: "卡片底部信息栏"
                    color: Theme.textBody
                    fontSize: Theme.fontSizeMd
                    fontWeight: Theme.weightRegular
                    elideRight: true
                }
                MText {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    text: "控制瀑布流卡片下方是否显示文件名、格式与像素尺寸"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    elideRight: true
                }
            }

            MButton {
                text: "显示信息"
                compact: true
                active: AppShellController.showCardMeta
                onClicked: AppShellController.showCardMeta = true
            }
            MButton {
                text: "纯净看图"
                compact: true
                active: !AppShellController.showCardMeta
                onClicked: AppShellController.showCardMeta = false
            }
        }
    }

    // 4. 显示子文件夹内容开关
    Rectangle {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        implicitHeight: subContentRow.implicitHeight + 18
        radius: Theme.radiusSm
        color: Theme.bgInput
        border.width: 1
        border.color: Theme.borderSubtle

        RowLayout {
            id: subContentRow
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
                    text: "显示子文件夹内容"
                    color: Theme.textBody
                    fontSize: Theme.fontSizeMd
                    fontWeight: Theme.weightRegular
                    elideRight: true
                }
                MText {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    text: "选中文件夹时同时展示其子文件夹内的素材；关闭后仅显示当前层直属素材"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    elideRight: true
                }
            }

            MButton {
                text: "显示全部"
                compact: true
                active: AppShellController.showSubfolderContents
                onClicked: AppShellController.showSubfolderContents = true
            }
            MButton {
                text: "仅当前层"
                compact: true
                active: !AppShellController.showSubfolderContents
                onClicked: AppShellController.showSubfolderContents = false
            }
        }
    }

    // 5. 灯箱默认画布背景
    Rectangle {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        implicitHeight: lbBgRow.implicitHeight + 18
        radius: Theme.radiusSm
        color: Theme.bgInput
        border.width: 1
        border.color: Theme.borderSubtle

        RowLayout {
            id: lbBgRow
            anchors.fill: parent
            anchors.leftMargin: 12
            anchors.rightMargin: 12
            spacing: 8

            ColumnLayout {
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                spacing: 2

                MText {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    text: "灯箱默认画布背景"
                    color: Theme.textBody
                    fontSize: Theme.fontSizeMd
                    fontWeight: Theme.weightRegular
                    elideRight: true
                }
                MText {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    text: "中性灰 50% 适合校色审图，透明棋盘便于检查 PNG 抠图边缘"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    elideRight: true
                }
            }

            Repeater {
                model: [
                    { id: "auto", label: "跟随" },
                    { id: "dark", label: "暗黑" },
                    { id: "mid", label: "中性灰" },
                    { id: "light", label: "画廊白" },
                    { id: "checker", label: "棋盘" }
                ]
                delegate: MButton {
                    id: lbBgBtn
                    required property var modelData
                    text: String(lbBgBtn.modelData.label)
                    compact: true
                    active: AppShellController.lightboxDefaultBg === String(lbBgBtn.modelData.id)
                    onClicked: AppShellController.lightboxDefaultBg = String(lbBgBtn.modelData.id)
                }
            }
        }
    }

    // 6. 幻灯片巡检间隔
    Rectangle {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        implicitHeight: slideRow.implicitHeight + 18
        radius: Theme.radiusSm
        color: Theme.bgInput
        border.width: 1
        border.color: Theme.borderSubtle

        RowLayout {
            id: slideRow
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
                    text: "灯箱幻灯片巡检间隔 (" + ShortcutRegistry.seqLightboxSlideshow + ")"
                    color: Theme.textBody
                    fontSize: Theme.fontSizeMd
                    fontWeight: Theme.weightRegular
                    elideRight: true
                }
                MText {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    text: "全屏灯箱按 " + ShortcutRegistry.seqLightboxSlideshow + " 开启自动巡检时的每张停留时长"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    elideRight: true
                }
            }

            Repeater {
                model: [2, 3, 5, 8]
                delegate: MButton {
                    id: secBtn
                    required property int modelData
                    text: secBtn.modelData + "s"
                    compact: true
                    active: AppShellController.slideshowIntervalSec === secBtn.modelData
                    onClicked: AppShellController.slideshowIntervalSec = secBtn.modelData
                }
            }
        }
    }
}
