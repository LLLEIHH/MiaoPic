// MasonryCardItem.qml — MiaoPic v3 圆角画框缩略图卡片（顶部真圆角裁切 + 顶层高亮选框不被图像遮挡 + 3 色主色调点）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Effects
import MiaoPic

Item {
    id: card

    property int cardIndex: 0
    property real cardFooterHeight: 44
    property bool isHovered: false
    property bool isCheckboxHovered: false
    property bool isSelected: false
    property string cardImageUrl: ""
    property string cardTitle: ""
    property string cardSubtitle: ""
    property bool cardOffline: false
    property string cardAssetId: ""
    property string cardHdrType: ""
    property int cardRating: 0
    property string cardExt: ""
    property var cardColors: []

    readonly property bool shouldLoadThumb: !card.cardOffline && card.cardImageUrl.length > 0
    readonly property bool isHdrAsset: card.cardHdrType.length > 0 && card.cardHdrType !== "none"

    // 浅色卡片极轻环境底影（悬停微深，暗色完全隐去）
    Rectangle {
        visible: !Theme.isDark
        anchors.fill: cardSurface
        anchors.topMargin: card.isHovered ? 3 : 1
        anchors.bottomMargin: card.isHovered ? -3 : -1
        anchors.leftMargin: card.isHovered ? -1 : 0
        anchors.rightMargin: card.isHovered ? -1 : 0
        radius: Theme.radiusCard + 1
        color: card.isHovered ? Theme.shadowCardHover : Theme.shadowCardColor
        z: -2
    }

    // 多选焦橙柔和外环光晕
    Rectangle {
        visible: card.isSelected
        anchors.fill: cardSurface
        anchors.margins: -2
        radius: Theme.radiusCard + 2
        color: "transparent"
        border.width: 2
        border.color: Theme.accentRing
        z: -1
    }

    Rectangle {
        id: cardSurface
        anchors.fill: parent
        radius: Theme.radiusCard
        color: Theme.bgCard
        clip: true

        transform: Translate {
            y: (card.isHovered && !card.isSelected) ? -2 : 0
            Behavior on y { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }
        }

        Behavior on color { ColorAnimation { duration: Theme.animNormal } }

        // 图像区：嵌入圆角画框内部，使用真圆角遮罩裁切顶部（无底栏时裁切四角），绝不出现直角溢出
        Item {
            id: mediaArea
            anchors.top: parent.top
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.topMargin: 1
            anchors.leftMargin: 1
            anchors.rightMargin: 1
            height: Math.max(0, parent.height - card.cardFooterHeight - (card.cardFooterHeight > 0 ? 1 : 2))

            // 真圆角遮罩（顶部始终圆角；隐藏底栏时底部也同步圆角）
            Item {
                id: mediaMask
                anchors.fill: parent
                visible: false
                layer.enabled: width > 0 && height > 0
                layer.smooth: true

                Rectangle {
                    anchors.fill: parent
                    radius: Math.max(1, Theme.radiusCard - 1)
                    color: "#FFFFFF"
                    antialiasing: true
                }

                // 当存在底栏时，将遮罩下半部分填平，确保图片仅顶部圆角、底部与底栏齐平衔接
                Rectangle {
                    visible: card.cardFooterHeight > 0
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.bottom: parent.bottom
                    height: Math.min(parent.height * 0.5, Theme.radiusCard + 2)
                    color: "#FFFFFF"
                }
            }

            // 被圆角遮罩裁切的图像与衬底容器
            Item {
                anchors.fill: parent
                layer.enabled: width > 0 && height > 0
                layer.smooth: true
                layer.effect: MultiEffect {
                    maskEnabled: true
                    maskSource: mediaMask
                    maskThresholdMin: 0.5
                    maskSpreadAtMin: 1.0
                }

                Rectangle {
                    anchors.fill: parent
                    color: Theme.bgCardMedia
                    Behavior on color { ColorAnimation { duration: Theme.animNormal } }
                }

                Image {
                    anchors.fill: parent
                    asynchronous: true
                    cache: true
                    fillMode: AppShellController.activeViewMode === "adaptive"
                        ? Image.PreserveAspectFit
                        : Image.PreserveAspectCrop
                    smooth: true
                    mipmap: true
                    visible: card.shouldLoadThumb
                    source: card.shouldLoadThumb ? card.cardImageUrl : ""
                }
            }

            // 离线卷占位
            Column {
                anchors.centerIn: parent
                visible: card.cardOffline
                spacing: 4

                MText {
                    anchors.horizontalCenter: parent.horizontalCenter
                    text: "离线卷"
                    color: Theme.statusBusy
                    fontSize: Theme.fontSizeSm
                    fontWeight: 600
                }

                MText {
                    anchors.horizontalCenter: parent.horizontalCenter
                    text: "原文件暂不可达"
                    color: Theme.textMuted
                    fontSize: 10
                }
            }

            // 纯占位模式序号水印
            Text {
                anchors.centerIn: parent
                visible: !card.cardOffline && card.cardImageUrl.length === 0
                text: "#" + card.cardIndex
                color: Theme.textMuted
                font.family: Theme.fontMono
                font.pixelSize: 12
            }

            // 左上角 22×22 磨砂多选勾选框（悬停或选中显现，点击切换多选状态）
            Rectangle {
                visible: card.isSelected || card.isHovered
                anchors.top: parent.top
                anchors.left: parent.left
                anchors.margins: 7
                width: 22
                height: 22
                radius: Theme.radiusXs
                color: card.isSelected
                    ? Theme.accent
                    : (card.isCheckboxHovered ? Theme.accentSoft : Theme.glassBadge)
                border.width: (card.isSelected || card.isCheckboxHovered) ? 1.5 : 1
                border.color: (card.isSelected || card.isCheckboxHovered) ? Theme.accent : Theme.borderHud

                MIcon {
                    anchors.centerIn: parent
                    visible: card.isSelected || card.isCheckboxHovered
                    opacity: card.isSelected ? 1.0 : 0.65
                    name: "check"
                    size: 13
                    color: card.isSelected ? Theme.textOnAccent : Theme.accent
                }
            }

            // 右上角：HDR 徽标 + 星级磨砂角标
            Row {
                anchors.top: parent.top
                anchors.right: parent.right
                anchors.margins: 7
                spacing: 4

                Rectangle {
                    visible: card.cardRating > 0
                    width: starBadgeLbl.implicitWidth + 12
                    height: 22
                    radius: Theme.radiusXs
                    color: Theme.glassBadge
                    border.width: 1
                    border.color: Theme.borderHud

                    Text {
                        id: starBadgeLbl
                        anchors.centerIn: parent
                        text: "★ " + card.cardRating
                        color: Theme.starActive
                        font.family: Theme.fontMono
                        font.pixelSize: 11
                        font.weight: Font.DemiBold
                    }
                }

                Rectangle {
                    visible: card.isHdrAsset && !card.cardOffline
                    width: hdrBadgeLbl.implicitWidth + 12
                    height: 22
                    radius: Theme.radiusXs
                    color: Theme.glassBadge
                    border.width: 1
                    border.color: Theme.accentRing

                    Text {
                        id: hdrBadgeLbl
                        anchors.centerIn: parent
                        text: "HDR"
                        color: Theme.accentText
                        font.family: Theme.fontMono
                        font.pixelSize: 10
                        font.weight: Font.DemiBold
                    }
                }
            }

            // 左下角分辨率与格式角标：仅在隐藏底栏且未选中时悬停显示，绝不遮挡选中图或与底栏信息重复
            Rectangle {
                visible: card.isHovered && !card.isSelected && card.cardFooterHeight === 0
                    && !card.cardOffline && card.cardSubtitle.length > 0
                anchors.left: parent.left
                anchors.bottom: parent.bottom
                anchors.margins: 7
                width: Math.min(parent.width - 14, metaBadgeText.implicitWidth + 14)
                height: 22
                radius: Theme.radiusXs
                color: Theme.glassBadge
                border.width: 1
                border.color: Theme.borderHud

                Text {
                    id: metaBadgeText
                    anchors.centerIn: parent
                    width: parent.width - 10
                    horizontalAlignment: Text.AlignHCenter
                    text: card.cardSubtitle
                    color: Theme.textPrimary
                    font.family: Theme.fontMono
                    font.pixelSize: 10
                    font.weight: Font.Normal
                    elide: Text.ElideRight
                }
            }
        }

        // 锁死固定高度底栏（底部 Dock 眼睛按钮可切换 50px / 0px 信息密度）
        Rectangle {
            visible: card.cardFooterHeight > 0
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.bottom: parent.bottom
            height: card.cardFooterHeight
            color: "transparent"

            Rectangle {
                anchors.top: parent.top
                anchors.left: parent.left
                anchors.right: parent.right
                height: 1
                color: Theme.borderSubtle
            }

            Column {
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.verticalCenter: parent.verticalCenter
                anchors.leftMargin: 10
                anchors.rightMargin: 10
                spacing: 3

                MText {
                    width: parent.width
                    text: card.cardTitle.length > 0 ? card.cardTitle : ("素材 #" + card.cardIndex)
                    color: Theme.textPrimary
                    fontSize: Theme.fontSizeSm
                    fontWeight: card.isSelected ? Theme.weightDemibold : Theme.weightRegular
                    elideRight: true
                }

                Row {
                    width: parent.width
                    spacing: 6

                    Text {
                        width: Math.max(0, parent.width - (dotRow.visible ? (dotRow.implicitWidth + 6) : 0))
                        anchors.verticalCenter: parent.verticalCenter
                        text: card.cardSubtitle.length > 0
                            ? card.cardSubtitle
                            : (Math.round(card.width) + "×" + Math.round(card.height))
                        color: card.cardOffline ? Theme.statusBusy : Theme.textSecondary
                        font.family: Theme.fontMono
                        font.pixelSize: 11
                        font.weight: Font.Light
                        elide: Text.ElideRight
                    }

                    // 3 色主色调微圆点（零额外查询，随快照直出）
                    Row {
                        id: dotRow
                        anchors.verticalCenter: parent.verticalCenter
                        visible: card.cardColors && card.cardColors.length > 0
                        spacing: 3

                        Repeater {
                            model: card.cardColors ? card.cardColors : []
                            delegate: Rectangle {
                                required property string modelData
                                width: 7
                                height: 7
                                radius: 4
                                color: modelData
                                border.width: 1
                                border.color: Theme.borderSubtle
                            }
                        }
                    }
                }
            }
        }

        // 顶层圆角边框与选中高亮框（z: 50 置于缩略图之上，永不被图像遮挡）
        Rectangle {
            anchors.fill: parent
            z: 50
            radius: Theme.radiusCard
            color: "transparent"
            border.width: card.isSelected ? 2 : 1
            border.color: {
                if (card.isSelected) return Theme.accent
                if (card.cardOffline) return Theme.statusBusy
                if (card.isHovered) return Theme.borderStrong
                return Theme.borderCard
            }
            Behavior on border.color { ColorAnimation { duration: Theme.animFast } }
        }
    }
}
