// FolderColorMenuRow.qml — 文件夹右键菜单内置颜色快捷切换行（复用 GlassColorSwatchRow）
pragma ComponentBehavior: Bound

import QtQuick
import MiaoPic

Item {
    id: colorRowRoot

    property string currentColor: ""
    property bool writable: true

    signal colorSelected(string hex)
    signal customColorRequested()

    implicitWidth: Math.max(216, innerRow.implicitWidth + 22)
    implicitHeight: visible ? 58 : 0
    height: visible ? implicitHeight : 0

    GlassColorSwatchRow {
        id: innerRow
        anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; leftMargin: 11; rightMargin: 11 }
        label: "图标颜色"
        leadingIconName: "palette"
        currentColor: colorRowRoot.currentColor
        writable: colorRowRoot.writable
        inlinePickerEnabled: false
        fillSlots: false
        slotSize: 19
        dotSize: 16
        swatchSpacing: 5
        showCheckDot: true
        resetTooltip: "默认颜色"
        swatches: [
            { name: "珊瑚红", hex: "#E55B5B" }, { name: "琥珀橙", hex: "#E88B38" },
            { name: "暖金黄", hex: "#DCA82B" }, { name: "翡翠绿", hex: "#34A86C" },
            { name: "青碧蓝", hex: "#26A6A6" }, { name: "晴空蓝", hex: "#3B82F6" },
            { name: "靛罗紫", hex: "#7C5CE6" }, { name: "樱花粉", hex: "#D9569B" }
        ]
        onColorSelected: (hex) => colorRowRoot.colorSelected(hex)
        onCustomToggleRequested: colorRowRoot.customColorRequested()
    }
}
