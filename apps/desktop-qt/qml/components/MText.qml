// MText.qml — 统一桌面 UI 文本组件（Sarasa UI SC + FreeType 灰度原生提示光栅化）
pragma ComponentBehavior: Bound

import QtQuick
import MiaoPic

Text {
    id: root

    property bool emphasized: false
    property real fontSize: Theme.fontSizeMd
    property int fontWeight: root.emphasized ? Theme.weightEmphasis : Theme.weightRegular
    property string fontFamily: Theme.fontFamilyUI
    property bool wrap: false
    property bool elideRight: false
    property int maxLines: 0

    // 单行 UI 文本偶数高度对齐补偿：
    // FreeType 下 Sarasa UI SC 12/14/16px 行高为奇数（15/17/19dp），置于偶数行高与偶数图标并排时，
    // RowLayout 取整 (even - odd)/2 会固定下偏 0.5dp；补足 1dp（上 0.49 / 下 0.51）保证跨 DPI 居中对齐。
    readonly property bool _singleLineParityPad: !root.wrap
        && root.maximumLineCount === 1
        && (Math.round(root.contentHeight) % 2 === 1)

    textFormat: Text.PlainText
    color: Theme.textBody
    verticalAlignment: Text.AlignVCenter
    topPadding: root._singleLineParityPad ? 0.49 : 0.0
    bottomPadding: root._singleLineParityPad ? 0.51 : 0.0
    wrapMode: root.wrap ? Text.Wrap : Text.NoWrap
    elide: root.elideRight ? Text.ElideRight : Text.ElideNone
    maximumLineCount: root.maxLines > 0 ? root.maxLines : (root.wrap ? 2147483647 : 1)
    renderType: (root.fontSize * Math.max(1.0, AppShellController.windowDpr)) > 96
                ? Text.QtRendering
                : Text.NativeRendering

    font.family: root.fontFamily
    font.pixelSize: Math.max(4, Math.round(root.fontSize))
    font.weight: root.fontWeight
    font.hintingPreference: Font.PreferDefaultHinting
}
