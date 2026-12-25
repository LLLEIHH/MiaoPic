// MText.qml — 统一桌面 UI 文本组件（Sarasa UI SC + Qt Quick GPU 灰度距离场光栅化）
pragma ComponentBehavior: Bound

import QtQuick
import MiaoPic

Text {
    id: root

    property bool emphasized: false
    property real fontSize: Theme.fontSizeMd
    property int fontWeight: root.emphasized ? Theme.weightEmphasis : Theme.weightRegular
    property string fontFamily: Theme.fontSans
    property bool tabularNums: false
    property bool wrap: false
    property bool elideRight: false
    property int maxLines: 0
    property real lineHeightFactor: (root.wrap || root.wrapMode !== Text.NoWrap) ? 1.48 : 1.0

    textFormat: Text.PlainText
    color: Theme.textBody
    verticalAlignment: Text.AlignVCenter
    wrapMode: root.wrap ? Text.Wrap : Text.NoWrap
    elide: root.elideRight ? Text.ElideRight : Text.ElideNone
    maximumLineCount: root.maxLines > 0 ? root.maxLines : (root.wrap ? 2147483647 : 1)
    lineHeightMode: Text.ProportionalHeight
    lineHeight: root.lineHeightFactor
    renderType: Text.QtRendering

    font.family: root.fontFamily
    font.pixelSize: Math.max(4, Math.round(root.fontSize))
    font.weight: root.fontWeight
    font.features: root.tabularNums ? ({ "tnum": 1 }) : ({})
    font.hintingPreference: Font.PreferNoHinting
}
