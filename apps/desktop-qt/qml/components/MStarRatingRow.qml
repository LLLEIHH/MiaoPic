// MStarRatingRow.qml — 通用 5 星评分交互行（支持 SVG 图标与文字星标、批量/单选提示）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

RowLayout {
    id: starsRoot

    property int rating: 0
    property bool interactive: true
    property int buttonSize: 24
    property int iconSize: 15
    property bool useGlyphText: false
    property int glyphFontSize: Theme.fontSizeMd
    property string tooltipPrefix: ""
    property string tooltipSuffix: " 星（再点清零）"
    property bool showTooltip: true

    signal starClicked(int stars)

    spacing: 2

    Repeater {
        model: 5
        delegate: MIconButton {
            id: starBtn
            required property int index
            readonly property int starValue: starBtn.index + 1
            readonly property bool lit: starBtn.starValue <= starsRoot.rating

            buttonSize: starsRoot.buttonSize
            iconSize: starsRoot.iconSize
            enabled: starsRoot.interactive
            tooltipText: starsRoot.showTooltip ? (starsRoot.tooltipPrefix + starBtn.starValue + starsRoot.tooltipSuffix) : ""
            onClicked: starsRoot.starClicked(starBtn.starValue)

            contentItem: Item {
                MIcon {
                    visible: !starsRoot.useGlyphText
                    anchors.centerIn: parent
                    name: starBtn.lit ? "star-filled" : "star"
                    size: starsRoot.iconSize
                    color: starBtn.lit ? Theme.starActive : (starBtn.hovered ? Theme.textPrimary : Theme.textMuted)
                }

                MText {
                    visible: starsRoot.useGlyphText
                    anchors.centerIn: parent
                    text: (starBtn.lit || starsRoot.rating === 0 && starsRoot.tooltipPrefix.length > 0) ? "★" : "☆"
                    color: (starBtn.lit || starBtn.hovered) ? Theme.starActive : Theme.textMuted
                    fontSize: starsRoot.glyphFontSize
                }
            }
        }
    }
}
