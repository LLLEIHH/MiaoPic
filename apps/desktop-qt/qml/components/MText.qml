// MText.qml — 类 macOS 线性光高清晰度文本组件（基于 CrispTextItem + 全局 R8 字形图集）
// 采用 FreeType Unhinted + 每帧物理像素网格对齐 + Nearest 采样 + 线性光感知 Gamma 校正，
// 彻底解决同字号同字重粗细不一与复杂汉字笔画残缺问题。
pragma ComponentBehavior: Bound

import QtQuick
import MiaoPic

CrispTextItem {
    id: root

    property bool emphasized: false

    color: Theme.textBody
    fontFamily: Theme.fontFamilyUI
    fontSize: Theme.fontSizeMd
    fontWeight: root.emphasized ? Theme.weightEmphasis : Theme.weightRegular
    verticalAlignment: Qt.AlignVCenter
}
