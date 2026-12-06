// MText.qml — 思源黑体 VF（Noto Sans SC）原生 FreeType 文本组件
// 强制启用 NativeRendering + PreferVerticalHinting + variableAxes["wght"] 两级字重，
// 配合偶数逻辑字号（12 / 14 / 16px）与四级明度，消除 Windows 150% 缩放下的发糊与彩边。
pragma ComponentBehavior: Bound

import QtQuick
import MiaoPic

Text {
    id: root

    property real fontSize: Theme.fontSizeMd
    property bool emphasized: false
    property int fontWeight: emphasized ? Theme.weightEmphasis : Theme.weightRegular
    property bool wrap: false
    property bool elideRight: false
    property int maxLines: 0

    color: Theme.textBody
    textFormat: Text.PlainText
    renderType: Text.NativeRendering
    font.family: Theme.fontFamilyUI
    font.pixelSize: Math.max(6, Math.round(root.fontSize))
    font.hintingPreference: Font.PreferVerticalHinting
    font.variableAxes: ({ "wght": root.fontWeight })
    wrapMode: root.wrap ? Text.Wrap : Text.NoWrap
    elide: root.elideRight ? Text.ElideRight : Text.ElideNone
    maximumLineCount: root.maxLines > 0 ? root.maxLines : (root.wrap ? 2147483647 : 1)
    verticalAlignment: Text.AlignVCenter
}
