// MasonryCardItem.qml — Atelier 画廊缩略图卡片（无内割线纯净画框 + 丝滑浮起阴影 + 极简微角标）
pragma ComponentBehavior: Bound

import QtQuick
import MiaoPic

Item {
    id: card

    property int cardIndex: 0
    property real cardFooterHeight: 44
    property bool isHovered: false
    property bool isSelected: false
    property string cardImageUrl: ""
    property string cardTitle: ""
    property string cardSubtitle: ""
    property bool cardOffline: false
    property string cardAssetId: ""
    property string cardHdrType: ""
    property string cardColorBadge: ""
    property int cardRating: 0
    property string cardExt: ""
    property var cardColors: []
    property int cardThumbRevision: 1
    property int cardNaturalWidth: 0
    property int cardNaturalHeight: 0
    property string cardStackId: ""
    property int cardStackCount: 0
    property string cardProvenance: ""
    property bool cardLodSettled: true
    property bool cardInViewport: true
    property bool cardHydrating: false
    property bool cardFastScrolling: false
    property bool cardTransitioning: false
    property bool galleryActive: true
    property bool galleryPaused: false
    property int displayThumbEdge: 0
    property var gridLutSource: null
    property bool gridLutEnabled: false
    property string latchedPrio: "high"
    property bool cacheOnlyLoad: false
    property string loadedBaseUrl: ""

    readonly property bool shouldLoadThumb: card.galleryActive && card.visible && !card.cardHydrating && !card.cardOffline && card.cardImageUrl.length > 0
    readonly property bool isHdrAsset: card.cardHdrType.length > 0 && card.cardHdrType !== "none"
    readonly property real physicalWidth: card.cardLodSettled
        ? (Math.max(1, mediaArea.width > 0 ? mediaArea.width : (card.width - 2)) * AppShellController.windowDpr)
        : 0
    readonly property real physicalHeight: card.cardLodSettled
        ? (Math.max(1, mediaArea.height > 0 ? mediaArea.height : Math.max(1, card.height - card.cardFooterHeight - 2)) * AppShellController.windowDpr)
        : 0
    readonly property int effectiveBucket: AppShellController.recommendedThumbBucket
    readonly property int lodTargetEdge: card.cardLodSettled
        ? Math.max(512, Math.min(1536, Math.ceil(Math.max(card.physicalWidth, card.physicalHeight) / 128) * 128))
        : 512
    readonly property bool wantLodUpgrade: card.shouldLoadThumb && !card.galleryPaused && !card.cardFastScrolling
        && AppShellController.thumbMode === "quality" && card.cardInViewport && card.cardLodSettled
        && thumbImage.status === Image.Ready && thumbImage.implicitWidth > 0 && thumbImage.implicitHeight > 0
        && ((card.cardNaturalWidth > thumbImage.implicitWidth && card.physicalWidth > (thumbImage.implicitWidth * 1.25))
            || (card.cardNaturalHeight > thumbImage.implicitHeight && card.physicalHeight > (thumbImage.implicitHeight * 1.25)))

    function syncLoadLatch(): void {
        if (card.cardHydrating) return
        if (thumbImage.status === Image.Ready && card.loadedBaseUrl.length > 0 && card.loadedBaseUrl === card.cardImageUrl) return
        card.latchedPrio = card.cardInViewport ? "high" : "med"
        card.cacheOnlyLoad = card.cardFastScrolling
    }

    function buildThumbUrl(lodEdge: int): string {
        if (!card.cardImageUrl || card.cardImageUrl.length === 0) return ""
        const sep = card.cardImageUrl.indexOf("?") >= 0 ? "&" : "?"
        let url = card.cardImageUrl + sep + "tier=" + AppShellController.thumbMode + "&bucket=" + card.effectiveBucket
            + "&v=" + card.cardThumbRevision + "&prio=" + (lodEdge > 0 ? "high" : card.latchedPrio)
        if (lodEdge > 0) url += "&lod=" + lodEdge
        else {
            if (card.displayThumbEdge > 0 && card.displayThumbEdge < card.effectiveBucket) {
                url += "&edge=" + card.displayThumbEdge
            }
            if (card.cacheOnlyLoad) url += "&cacheOnly=1"
        }
        return url
    }

    Component.onCompleted: card.syncLoadLatch()
    onCardImageUrlChanged: {
        if (card.cardImageUrl.length === 0) card.loadedBaseUrl = ""
        if (!card.cardHydrating) card.syncLoadLatch()
    }
    onCardHydratingChanged: if (!card.cardHydrating) card.syncLoadLatch()
    onCardFastScrollingChanged: if (!card.cardFastScrolling && card.cacheOnlyLoad && thumbImage.status !== Image.Ready) card.cacheOnlyLoad = false

    // 轻盈克制环境底影（悬停时柔和微展，不厚重不越界）
    Rectangle {
        anchors {
            fill: cardSurface
            topMargin: card.isHovered ? 2 : 1
            bottomMargin: card.isHovered ? -3 : -1
            leftMargin: 0
            rightMargin: 0
        }
        radius: Theme.radiusCard + 1
        color: card.isHovered ? Theme.shadowCardHover : Theme.shadowCardColor
        z: -2
        Behavior on color { ColorAnimation { duration: Theme.animFast } }
        Behavior on anchors.topMargin { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutQuart } }
        Behavior on anchors.bottomMargin { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutQuart } }
    }

    // 选中强调色外环光晕
    Rectangle {
        opacity: card.isSelected ? 1.0 : 0.0
        visible: opacity > 0.01
        anchors { fill: cardSurface; margins: -3 }
        radius: Theme.radiusCard + 3; color: "transparent"; border.width: 2; border.color: Theme.accentRing; z: -1
        Behavior on opacity { NumberAnimation { duration: Theme.animMicro; easing.type: Easing.OutCubic } }
    }

    Rectangle {
        id: cardSurface
        anchors.fill: parent
        radius: Theme.radiusCard
        antialiasing: true
        color: (card.isHovered && !card.isSelected) ? Theme.bgCardHover : Theme.bgCard
        transform: Translate {
            y: (card.isHovered && !card.isSelected) ? -3 : 0
            Behavior on y { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutQuart } }
        }
        Behavior on color { ColorAnimation { duration: Theme.animMicro } }

        // 图像区：零 FBO 原生纹理源 + 单通道 SDF 圆角着色器
        Item {
            id: mediaArea
            anchors { top: parent.top; left: parent.left; right: parent.right; topMargin: 1; leftMargin: 1; rightMargin: 1 }
            height: Math.max(0, parent.height - card.cardFooterHeight - (card.cardFooterHeight > 0 ? 1 : 2))

            Image {
                id: thumbImage
                width: 1; height: 1; z: -10; opacity: 0.001
                asynchronous: true; cache: false; smooth: true; mipmap: AppShellController.thumbMode === "quality"
                visible: card.shouldLoadThumb && status === Image.Ready
                source: card.shouldLoadThumb ? card.buildThumbUrl(0) : ""
                onStatusChanged: if (status === Image.Ready) card.loadedBaseUrl = card.cardImageUrl
            }
            Image {
                id: lodImage
                width: 1; height: 1; z: -10; opacity: 0.001
                asynchronous: true; cache: false; smooth: true; mipmap: false
                visible: card.wantLodUpgrade && status === Image.Ready
                source: card.wantLodUpgrade ? card.buildThumbUrl(card.lodTargetEdge) : ""
            }

            Rectangle {
                anchors.fill: parent; z: -2; radius: Math.max(1, Theme.radiusCard - 1); color: Theme.bgCardMedia
                Behavior on color { ColorAnimation { duration: Theme.animNormal } }
                Rectangle {
                    visible: card.cardFooterHeight > 0
                    anchors { left: parent.left; right: parent.right; bottom: parent.bottom }
                    height: Math.min(parent.height * 0.5, Theme.radiusCard + 2); color: parent.color
                }
            }

            ShaderEffect {
                id: thumbShader
                anchors.fill: parent; z: -1
                visible: card.shouldLoadThumb && thumbImage.status === Image.Ready && !(lodShader.visible && lodShader.opacity >= 0.99) && width > 0 && height > 0
                property var source: thumbImage
                property var lutTex: card.gridLutSource ? card.gridLutSource : thumbImage
                property real itemWidth: thumbShader.width; property real itemHeight: thumbShader.height
                property real imgWidth: Math.max(1, thumbImage.implicitWidth); property real imgHeight: Math.max(1, thumbImage.implicitHeight)
                property real fitMode: AppShellController.activeViewMode === "adaptive" ? 1.0 : 0.0
                property real topRadius: Math.max(1, Theme.radiusCard - 1)
                property real bottomRadius: card.cardFooterHeight > 0 ? 0 : Math.max(1, Theme.radiusCard - 1)
                property real lutEnabled: (card.gridLutEnabled && card.gridLutSource !== null) ? 1.0 : 0.0
                fragmentShader: "qrc:/qt/qml/MiaoPic/shaders/rounded_clip.frag.qsb"
            }

            ShaderEffect {
                id: lodShader
                anchors.fill: parent; z: -1
                visible: card.wantLodUpgrade && lodImage.status === Image.Ready && width > 0 && height > 0
                opacity: visible ? 1.0 : 0.0
                property var source: lodImage
                property var lutTex: card.gridLutSource ? card.gridLutSource : lodImage
                property real itemWidth: lodShader.width; property real itemHeight: lodShader.height
                property real imgWidth: Math.max(1, lodImage.implicitWidth); property real imgHeight: Math.max(1, lodImage.implicitHeight)
                property real fitMode: AppShellController.activeViewMode === "adaptive" ? 1.0 : 0.0
                property real topRadius: Math.max(1, Theme.radiusCard - 1)
                property real bottomRadius: card.cardFooterHeight > 0 ? 0 : Math.max(1, Theme.radiusCard - 1)
                property real lutEnabled: (card.gridLutEnabled && card.gridLutSource !== null) ? 1.0 : 0.0
                fragmentShader: "qrc:/qt/qml/MiaoPic/shaders/rounded_clip.frag.qsb"
                Behavior on opacity { enabled: card.wantLodUpgrade && lodImage.status === Image.Ready; NumberAnimation { duration: Theme.animMicro; easing.type: Easing.OutCubic } }
            }

            Column {
                anchors.centerIn: parent; spacing: 3
                visible: !card.cardOffline && !card.cacheOnlyLoad && card.shouldLoadThumb && thumbImage.status === Image.Error
                MText { anchors.horizontalCenter: parent.horizontalCenter; text: "无法解码"; color: Theme.textMuted; fontSize: Theme.fontSizeSm; fontWeight: Theme.weightEmphasis }
                MText { anchors.horizontalCenter: parent.horizontalCenter; visible: card.cardExt.length > 0; text: card.cardExt.toUpperCase(); color: Theme.textMuted; fontSize: Theme.fontSizeXs; fontFamily: Theme.fontMono }
            }

            Column {
                anchors.centerIn: parent; spacing: 4; visible: card.cardOffline
                MIcon { anchors.horizontalCenter: parent.horizontalCenter; name: "info"; size: 16; color: Theme.statusBusy }
                MText { anchors.horizontalCenter: parent.horizontalCenter; text: "离线卷"; color: Theme.statusBusy; fontSize: Theme.fontSizeSm; fontWeight: Theme.weightEmphasis }
            }

            MText { anchors.centerIn: parent; visible: !card.cardOffline && card.cardImageUrl.length === 0; text: "#" + card.cardIndex; color: Theme.textMuted; fontSize: Theme.fontSizeXs; fontFamily: Theme.fontMono; tabularNums: true }

            // 左上角：叠放角标与 AI 标识（极简药丸，不抢画幅焦点）
            Row {
                anchors { top: parent.top; left: parent.left; margins: 7 }
                spacing: 4
                Rectangle {
                    visible: card.cardStackCount > 1 && card.cardStackId.length > 0
                    width: stackBadgeRow.implicitWidth + 12; height: 20; radius: Math.round(height * 0.5)
                    color: stackBadgeMouse.containsMouse ? Theme.accent : Theme.glassBadge
                    Behavior on color { ColorAnimation { duration: Theme.animMicro } }
                    Row {
                        id: stackBadgeRow
                        anchors.centerIn: parent; spacing: 3
                        MIcon { anchors.verticalCenter: parent.verticalCenter; name: "layers"; size: 11; color: stackBadgeMouse.containsMouse ? Theme.textOnAccent : Theme.accentText }
                        MText {
                            anchors.verticalCenter: parent.verticalCenter
                            text: String(card.cardStackCount)
                            color: stackBadgeMouse.containsMouse ? Theme.textOnAccent : Theme.accentText
                            fontSize: Theme.fontSize2xs; fontWeight: Theme.weightEmphasis; fontFamily: Theme.fontMono; tabularNums: true
                        }
                    }
                    MouseArea {
                        id: stackBadgeMouse; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor
                        onClicked: (mouse) => { mouse.accepted = true; AiMcpController.openStackDrawer(card.cardStackId) }
                    }
                }
                Rectangle {
                    visible: card.cardProvenance === "ai_generated" && !card.cardOffline
                    width: aiProvLbl.implicitWidth + 10; height: 18; radius: Math.round(height * 0.5)
                    color: Theme.glassBadge
                    MText { id: aiProvLbl; anchors.centerIn: parent; text: "AI"; color: Theme.textSecondary; fontSize: Theme.fontSize2xs; fontWeight: Theme.weightEmphasis; fontFamily: Theme.fontMono }
                }
            }

            // 右上角：克制微角标（星级 / HDR / 色域）
            Row {
                anchors { top: parent.top; right: parent.right; margins: 7 }
                spacing: 4
                Rectangle {
                    visible: card.cardRating > 0; width: starBadgeRow.implicitWidth + 10; height: 18; radius: Math.round(height * 0.5)
                    color: Theme.glassBadge
                    Row {
                        id: starBadgeRow
                        anchors.centerIn: parent; spacing: 2
                        MIcon { anchors.verticalCenter: parent.verticalCenter; name: "star-filled"; size: 10; color: Theme.starActive }
                        MText { anchors.verticalCenter: parent.verticalCenter; text: String(card.cardRating); color: Theme.starActive; fontSize: Theme.fontSize2xs; fontWeight: Theme.weightEmphasis; fontFamily: Theme.fontMono; tabularNums: true }
                    }
                }
                Rectangle {
                    visible: card.isHdrAsset && !card.cardOffline; width: hdrBadgeLbl.implicitWidth + 10; height: 18; radius: Math.round(height * 0.5)
                    color: Theme.glassBadge
                    MText { id: hdrBadgeLbl; anchors.centerIn: parent; text: "HDR"; color: Theme.accentText; fontSize: Theme.fontSize2xs; fontWeight: Theme.weightEmphasis; fontFamily: Theme.fontMono }
                }
                Rectangle {
                    visible: !card.isHdrAsset && !card.cardOffline && card.cardColorBadge.length > 0
                    width: colorBadgeLbl.implicitWidth + 10; height: 18; radius: Math.round(height * 0.5)
                    color: Theme.glassBadge
                    MText { id: colorBadgeLbl; anchors.centerIn: parent; text: card.cardColorBadge; color: Theme.textBody; fontSize: Theme.fontSize2xs; fontWeight: Theme.weightEmphasis; fontFamily: Theme.fontMono }
                }
            }

            // 隐藏底栏时悬停轻柔淡入元信息胶囊
            Rectangle {
                opacity: (card.isHovered && !card.isSelected && card.cardFooterHeight === 0 && !card.cardOffline && card.cardSubtitle.length > 0) ? 1.0 : 0.0
                visible: opacity > 0.01
                anchors { left: parent.left; bottom: parent.bottom; margins: 7 }
                width: Math.min(parent.width - 14, metaBadgeText.implicitWidth + 14); height: 20; radius: Math.round(height * 0.5)
                color: Theme.glassBadge
                Behavior on opacity { NumberAnimation { duration: Theme.animMicro; easing.type: Easing.OutCubic } }
                MText { id: metaBadgeText; anchors.centerIn: parent; width: parent.width - 10; horizontalAlignment: Qt.AlignHCenter; text: card.cardSubtitle; color: Theme.textPrimary; fontSize: Theme.fontSizeXs; tabularNums: true; elideRight: true }
            }
        }

        // 极简画册底栏（无多余横割线，靠留白与字阶自然区隔）
        Item {
            visible: card.cardFooterHeight > 0
            anchors { left: parent.left; right: parent.right; bottom: parent.bottom }
            height: card.cardFooterHeight

            Column {
                anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; leftMargin: 10; rightMargin: 10 }
                spacing: 3

                Item {
                    width: parent.width
                    height: titleText.implicitHeight
                    clip: card.cardTransitioning

                    MText {
                        id: titleText
                        anchors { left: parent.left; verticalCenter: parent.verticalCenter }
                        width: card.cardTransitioning ? implicitWidth : parent.width
                        text: card.cardTitle.length > 0 ? card.cardTitle : ("#" + card.cardIndex)
                        color: (card.isSelected || card.isHovered) ? Theme.textPrimary : Theme.textEmphasis
                        fontSize: Theme.fontSizeMd
                        fontWeight: card.isSelected ? Theme.weightEmphasis : Theme.weightRegular
                        elideRight: !card.cardTransitioning
                    }
                }

                Item {
                    width: parent.width
                    height: Math.max(subtitleText.implicitHeight, dotRow.implicitHeight)

                    Item {
                        anchors {
                            left: parent.left
                            right: dotRow.visible ? dotRow.left : parent.right
                            rightMargin: dotRow.visible ? 6 : 0
                            top: parent.top
                            bottom: parent.bottom
                        }
                        clip: card.cardTransitioning

                        MText {
                            id: subtitleText
                            anchors { left: parent.left; verticalCenter: parent.verticalCenter }
                            width: card.cardTransitioning ? implicitWidth : parent.width
                            text: card.cardSubtitle.length > 0
                                ? card.cardSubtitle
                                : ((card.cardNaturalWidth > 0 && card.cardNaturalHeight > 0)
                                    ? (card.cardNaturalWidth + "×" + card.cardNaturalHeight) : "")
                            color: card.cardOffline ? Theme.statusBusy : Theme.textMuted
                            fontSize: Theme.fontSizeXs
                            tabularNums: true
                            elideRight: !card.cardTransitioning
                        }
                    }

                    Row {
                        id: dotRow
                        anchors { right: parent.right; verticalCenter: parent.verticalCenter }
                        visible: card.cardColors && card.cardColors.length > 0; spacing: 3
                        Rectangle { visible: card.cardColors && card.cardColors.length > 0; width: 6; height: 6; radius: 3; color: (card.cardColors && card.cardColors.length > 0) ? card.cardColors[0] : "transparent"; border.width: 0.5; border.color: Theme.borderCard }
                        Rectangle { visible: card.cardColors && card.cardColors.length > 1; width: 6; height: 6; radius: 3; color: (card.cardColors && card.cardColors.length > 1) ? card.cardColors[1] : "transparent"; border.width: 0.5; border.color: Theme.borderCard }
                        Rectangle { visible: card.cardColors && card.cardColors.length > 2; width: 6; height: 6; radius: 3; color: (card.cardColors && card.cardColors.length > 2) ? card.cardColors[2] : "transparent"; border.width: 0.5; border.color: Theme.borderCard }
                    }
                }
            }
        }

        // 暗室模式顶部 1px 柔和边缘光
        Rectangle {
            visible: Theme.isDark && !card.isSelected
            anchors { left: parent.left; right: parent.right; top: parent.top; leftMargin: Theme.radiusCard; rightMargin: Theme.radiusCard; topMargin: 1 }
            height: 1; z: 49; color: Theme.highlightTop
            opacity: card.isHovered ? 0.55 : 0.22
            Behavior on opacity { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }
        }

        // 顶层圆角边框与选中强调框
        Rectangle {
            anchors.fill: parent; z: 50; radius: Theme.radiusCard; color: "transparent"
            border.width: card.isSelected ? 2 : 1
            border.color: card.isSelected ? Theme.accent : (card.cardOffline ? Theme.statusBusy : (card.isHovered ? Theme.borderStrong : Theme.borderCard))
            Behavior on border.color { ColorAnimation { duration: Theme.animMicro } }
        }
    }
}
