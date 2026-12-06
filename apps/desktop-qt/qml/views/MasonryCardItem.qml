// MasonryCardItem.qml — MiaoPic v3 圆角画框缩略图卡片（单通道 SDF 圆角裁切 + 顶层高亮选框 + 3 色主色调点）
pragma ComponentBehavior: Bound

import QtQuick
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
    property int cardThumbRevision: 1
    property int cardNaturalWidth: 0
    property int cardNaturalHeight: 0
    property bool cardLodSettled: true
    property bool cardInViewport: true
    property bool cardHydrating: false
    property bool cardFastScrolling: false
    property bool galleryActive: true
    property bool galleryPaused: false
    property string latchedPrio: "high"
    property bool cacheOnlyLoad: false

    readonly property bool shouldLoadThumb: card.galleryActive && card.visible
        && !card.cardHydrating && !card.cardOffline && card.cardImageUrl.length > 0
    readonly property bool isHdrAsset: card.cardHdrType.length > 0 && card.cardHdrType !== "none"
    readonly property real physicalWidth: Math.max(1, mediaArea.width > 0 ? mediaArea.width : (card.width - 2)) * AppShellController.windowDpr
    readonly property real physicalHeight: Math.max(1, mediaArea.height > 0 ? mediaArea.height : Math.max(1, card.height - card.cardFooterHeight - 2)) * AppShellController.windowDpr
    readonly property int effectiveBucket: AppShellController.recommendedThumbBucket
    readonly property int lodTargetEdge: {
        const maxPhys = Math.max(card.physicalWidth, card.physicalHeight)
        const snapped = Math.ceil(maxPhys / 128) * 128
        return Math.max(512, Math.min(1536, snapped))
    }
    readonly property bool wantLodUpgrade: card.shouldLoadThumb
        && !card.galleryPaused
        && !card.cardFastScrolling
        && AppShellController.thumbMode === "quality"
        && card.cardInViewport
        && card.cardLodSettled
        && thumbImage.status === Image.Ready
        && thumbImage.implicitWidth > 0
        && thumbImage.implicitHeight > 0
        && ((card.cardNaturalWidth > thumbImage.implicitWidth && card.physicalWidth > (thumbImage.implicitWidth * 1.25))
            || (card.cardNaturalHeight > thumbImage.implicitHeight && card.physicalHeight > (thumbImage.implicitHeight * 1.25)))

    function syncLoadLatch(): void {
        card.latchedPrio = card.cardInViewport ? "high" : "med"
        card.cacheOnlyLoad = card.cardFastScrolling
    }

    Component.onCompleted: card.syncLoadLatch()
    onCardIndexChanged: card.syncLoadLatch()
    onCardImageUrlChanged: card.syncLoadLatch()
    onCardHydratingChanged: {
        if (!card.cardHydrating) {
            card.syncLoadLatch()
        }
    }
    onCardFastScrollingChanged: {
        // 停止高速滚动后：仅当尚未从内存 LRU 或本地 SSD WebP 缓存出图时，才切回原图解码（已命中的卡片零重载零闪烁）
        if (!card.cardFastScrolling && card.cacheOnlyLoad && thumbImage.status !== Image.Ready) {
            card.cacheOnlyLoad = false
        }
    }

    function buildThumbUrl(lodEdge: int): string {
        const base = card.cardImageUrl
        if (!base || base.length === 0) return ""
        const sep = base.indexOf("?") >= 0 ? "&" : "?"
        const prio = lodEdge > 0 ? "high" : card.latchedPrio
        let url = base + sep
            + "tier=" + AppShellController.thumbMode
            + "&bucket=" + card.effectiveBucket
            + "&v=" + card.cardThumbRevision
            + "&prio=" + prio
        if (lodEdge > 0) {
            url += "&lod=" + lodEdge
        } else if (card.cacheOnlyLoad) {
            url += "&cacheOnly=1"
        }
        return url
    }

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

        transform: Translate {
            y: (card.isHovered && !card.isSelected) ? -2 : 0
            Behavior on y { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }
        }

        Behavior on color { ColorAnimation { duration: Theme.animNormal } }

        // 图像区：加载前用零 FBO 圆角衬底，就绪后启用单通道 SDF 圆角着色器（仅 1 个 FBO，消灭双 FBO MultiEffect）
        Item {
            id: mediaArea
            anchors.top: parent.top
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.topMargin: 1
            anchors.leftMargin: 1
            anchors.rightMargin: 1
            height: Math.max(0, parent.height - card.cardFooterHeight - (card.cardFooterHeight > 0 ? 1 : 2))

            // 零 FBO 纹理提供源（藏于不透明背景下方 1×1 像素，直接暴露原生 QSGTexture 给圆角着色器，彻底消灭每卡独立离屏 FBO 与渲染通道切换）
            Image {
                id: thumbImage
                x: 0
                y: 0
                width: 1
                height: 1
                z: -10
                opacity: 0.001
                asynchronous: true
                cache: false
                smooth: true
                mipmap: AppShellController.thumbMode === "quality"
                visible: card.shouldLoadThumb && status === Image.Ready
                source: card.shouldLoadThumb ? card.buildThumbUrl(0) : ""
            }

            Image {
                id: lodImage
                x: 0
                y: 0
                width: 1
                height: 1
                z: -10
                opacity: 0.001
                asynchronous: true
                cache: false
                smooth: true
                mipmap: false
                visible: card.wantLodUpgrade && status === Image.Ready
                source: card.wantLodUpgrade ? card.buildThumbUrl(card.lodTargetEdge) : ""
            }

            // 零 FBO 圆角占位底色（完全遮盖下方 1×1 纹理源；加载中、离线或透明图底衬直接合批渲染）
            Rectangle {
                id: mediaBg
                anchors.fill: parent
                z: -2
                radius: Math.max(1, Theme.radiusCard - 1)
                color: Theme.bgCardMedia
                Behavior on color { ColorAnimation { duration: Theme.animNormal } }

                Rectangle {
                    visible: card.cardFooterHeight > 0
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.bottom: parent.bottom
                    height: Math.min(parent.height * 0.5, Theme.radiusCard + 2)
                    color: parent.color
                }
            }

            // 零离屏 FBO 单通道 SDF 圆角缩略图渲染（LOD 高清层就绪后隐藏避免双重过绘）
            ShaderEffect {
                id: thumbShader
                anchors.fill: parent
                z: -1
                visible: card.shouldLoadThumb && thumbImage.status === Image.Ready
                    && !(card.wantLodUpgrade && lodImage.status === Image.Ready)
                    && width > 0 && height > 0
                property var source: thumbImage
                property real itemWidth: thumbShader.width
                property real itemHeight: thumbShader.height
                property real imgWidth: Math.max(1, thumbImage.implicitWidth)
                property real imgHeight: Math.max(1, thumbImage.implicitHeight)
                property real fitMode: AppShellController.activeViewMode === "adaptive" ? 1.0 : 0.0
                property real topRadius: Math.max(1, Theme.radiusCard - 1)
                property real bottomRadius: card.cardFooterHeight > 0 ? 0 : Math.max(1, Theme.radiusCard - 1)
                fragmentShader: "qrc:/qt/qml/MiaoPic/shaders/rounded_clip.frag.qsb"
            }

            // 质量档静止二段 LOD 高清叠加层（同样零离屏 FBO 直采 lodImage，滚动中即时释放，静止 180ms 且放大 >1.25× 时 120ms 淡入）
            ShaderEffect {
                id: lodShader
                anchors.fill: parent
                z: -1
                visible: card.wantLodUpgrade && lodImage.status === Image.Ready && width > 0 && height > 0
                opacity: visible ? 1.0 : 0.0
                property var source: lodImage
                property real itemWidth: lodShader.width
                property real itemHeight: lodShader.height
                property real imgWidth: Math.max(1, lodImage.implicitWidth)
                property real imgHeight: Math.max(1, lodImage.implicitHeight)
                property real fitMode: AppShellController.activeViewMode === "adaptive" ? 1.0 : 0.0
                property real topRadius: Math.max(1, Theme.radiusCard - 1)
                property real bottomRadius: card.cardFooterHeight > 0 ? 0 : Math.max(1, Theme.radiusCard - 1)
                fragmentShader: "qrc:/qt/qml/MiaoPic/shaders/rounded_clip.frag.qsb"

                Behavior on opacity {
                    enabled: card.wantLodUpgrade && lodImage.status === Image.Ready
                    OpacityAnimator {
                        duration: 120
                        easing.type: Easing.OutCubic
                    }
                }
            }

            // 解码失败占位提示（高速滚动暂缓原图解码期间不误显失败占位）
            Column {
                anchors.centerIn: parent
                visible: !card.cardOffline && !card.cacheOnlyLoad && card.shouldLoadThumb && thumbImage.status === Image.Error
                spacing: 3

                MText {
                    anchors.horizontalCenter: parent.horizontalCenter
                    text: "无法解码"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeSm
                    fontWeight: Theme.weightEmphasis
                }

                MText {
                    anchors.horizontalCenter: parent.horizontalCenter
                    visible: card.cardExt.length > 0
                    text: card.cardExt.toUpperCase()
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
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
                    fontSize: Theme.fontSizeMd
                    fontWeight: Theme.weightEmphasis
                }

                MText {
                    anchors.horizontalCenter: parent.horizontalCenter
                    text: "原文件暂不可达"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                }
            }

            // 纯占位模式序号水印
            MText {
                anchors.centerIn: parent
                visible: !card.cardOffline && card.cardImageUrl.length === 0
                text: "#" + card.cardIndex
                color: Theme.textMuted
                fontSize: Theme.fontSizeXs
                fontWeight: Theme.weightRegular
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

                    MText {
                        id: starBadgeLbl
                        anchors.centerIn: parent
                        text: "★ " + card.cardRating
                        color: Theme.starActive
                        fontSize: Theme.fontSizeXs
                        fontWeight: Theme.weightEmphasis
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

                    MText {
                        id: hdrBadgeLbl
                        anchors.centerIn: parent
                        text: "HDR"
                        color: Theme.accentText
                        fontSize: Theme.fontSizeXs
                        fontWeight: Theme.weightEmphasis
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

                MText {
                    id: metaBadgeText
                    anchors.centerIn: parent
                    width: parent.width - 10
                    horizontalAlignment: Qt.AlignHCenter
                    text: card.cardSubtitle
                    color: Theme.textBody
                    fontSize: Theme.fontSizeXs
                    fontWeight: Theme.weightRegular
                    elideRight: true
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
                    color: card.isSelected ? Theme.textPrimary : Theme.textBody
                    fontSize: Theme.fontSizeMd
                    fontWeight: card.isSelected ? Theme.weightEmphasis : Theme.weightRegular
                    elideRight: true
                }

                Row {
                    width: parent.width
                    spacing: 6

                    MText {
                        width: Math.max(0, parent.width - (dotRow.visible ? (dotRow.implicitWidth + 6) : 0))
                        anchors.verticalCenter: parent.verticalCenter
                        text: card.cardSubtitle.length > 0
                            ? card.cardSubtitle
                            : (Math.round(card.width) + "×" + Math.round(card.height))
                        color: card.cardOffline ? Theme.statusBusy : Theme.textSecondary
                        fontSize: Theme.fontSizeXs
                        fontWeight: Theme.weightRegular
                        elideRight: true
                    }

                    // 3 色主色调微圆点（静态 3 槽零 Repeater QObject 抖动）
                    Row {
                        id: dotRow
                        anchors.verticalCenter: parent.verticalCenter
                        visible: card.cardColors && card.cardColors.length > 0
                        spacing: 3

                        Rectangle {
                            visible: card.cardColors && card.cardColors.length > 0
                            width: 7
                            height: 7
                            radius: 4
                            color: (card.cardColors && card.cardColors.length > 0) ? card.cardColors[0] : "transparent"
                            border.width: 1
                            border.color: Theme.borderSubtle
                        }

                        Rectangle {
                            visible: card.cardColors && card.cardColors.length > 1
                            width: 7
                            height: 7
                            radius: 4
                            color: (card.cardColors && card.cardColors.length > 1) ? card.cardColors[1] : "transparent"
                            border.width: 1
                            border.color: Theme.borderSubtle
                        }

                        Rectangle {
                            visible: card.cardColors && card.cardColors.length > 2
                            width: 7
                            height: 7
                            radius: 4
                            color: (card.cardColors && card.cardColors.length > 2) ? card.cardColors[2] : "transparent"
                            border.width: 1
                            border.color: Theme.borderSubtle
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
