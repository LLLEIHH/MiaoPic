pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import MiaoPic

Menu {
    id: menuRoot

    /// 控制当前子菜单在父菜单中的入口行是否显示（切勿直接绑定 Popup.visible！）
    property bool menuVisible: true
    /// 开启后按可见菜单项实际文本宽度自动贴合（保证左右留白严格一致）
    property bool autoFitWidth: false
    objectName: menuVisible ? "" : "hiddenSubMenu"

    implicitWidth: 236
    padding: 4

    function fitToContent(): void {
        if (!menuRoot.autoFitWidth) return
        let maxW = 112
        for (let i = 0; i < menuRoot.count; ++i) {
            const it = menuRoot.itemAt(i)
            if (!it || !it.visible) continue
            const w = it.implicitWidth
            if (w > maxW) maxW = w
        }
        menuRoot.width = Math.ceil(maxW + menuRoot.padding * 2)
    }

    onAboutToShow: menuRoot.fitToContent()

    background: Rectangle {
        radius: Theme.radiusSm
        color: Theme.bgPopover
        border.width: 1
        border.color: Theme.borderStrong
    }

    delegate: MContextMenuItem {
        id: subItemDel
        visible: subItemDel.subMenu !== null ? (subItemDel.subMenu.objectName !== "hiddenSubMenu") : true
        implicitWidth: menuRoot.autoFitWidth
            ? subItemDel.naturalWidth
            : Math.max(180, menuRoot.implicitWidth - 8)
    }
}
