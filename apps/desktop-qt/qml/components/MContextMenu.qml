// MContextMenu.qml — Atelier 磨砂上下文菜单（微缩放弹出动效 + 自动贴合宽度）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import MiaoPic

Menu {
    id: menuRoot

    property bool menuVisible: true
    property bool autoFitWidth: false
    property string leadingIconName: ""
    property bool reserveLeadingIconSpace: true
    property Item backdropSource: null
    property Item autoBackdropSource: null
    property int glassEpoch: 0
    property Menu pendingSubMenu: null
    property MContextMenuItem pendingSubMenuItem: null
    objectName: menuVisible ? "" : "hiddenSubMenu"
    icon.name: menuRoot.leadingIconName

    cascade: true
    popupType: Popup.Item
    implicitWidth: 232
    padding: 5

    enter: Transition {
        ParallelAnimation {
            NumberAnimation { property: "opacity"; from: 0.0; to: 1.0; duration: Theme.animMicro; easing.type: Easing.OutCubic }
            NumberAnimation { property: "scale"; from: 0.96; to: 1.0; duration: Theme.animFast; easing.type: Easing.OutQuart }
        }
    }
    exit: Transition {
        NumberAnimation { property: "opacity"; from: 1.0; to: 0.0; duration: Theme.animExit; easing.type: Easing.OutQuad }
    }

    Timer {
        id: subMenuHoverTimer
        interval: 45
        repeat: false
        onTriggered: {
            if (!menuRoot.visible) return
            const target = menuRoot.pendingSubMenu
            const owner = menuRoot.pendingSubMenuItem
            if (target !== null) {
                if (owner !== null && !owner.hovered) return
                menuRoot.closeChildSubMenusExcept(target)
                if (target.enabled && !target.visible) {
                    target.open()
                }
            } else if (menuRoot.hasHoveredNonSubMenuItem()) {
                menuRoot.closeChildSubMenusExcept(null)
            }
        }
    }

    Timer {
        id: glassRefreshCoalesceTimer
        interval: 0
        repeat: false
        onTriggered: {
            if (!menuRoot.visible) return
            if (menuRoot.backdropSource === null && menuRoot.autoBackdropSource === null) {
                menuRoot.autoBackdropSource = menuRoot.resolveBackdrop()
            }
            menuRoot.glassEpoch += 1
        }
    }

    function indexOfMenuItem(item: Item): int {
        for (let i = 0; i < menuRoot.count; ++i) {
            if (menuRoot.itemAt(i) === item) return i
        }
        return -1
    }

    function hasHoveredNonSubMenuItem(): bool {
        for (let i = 0; i < menuRoot.count; ++i) {
            const mi = menuRoot.itemAt(i) as MenuItem
            if (mi && mi.visible && mi.hovered && mi.subMenu === null) {
                return true
            }
        }
        return false
    }

    function closeChildSubMenusExcept(keepMenu: Menu): void {
        for (let i = 0; i < menuRoot.count; ++i) {
            const mi = menuRoot.itemAt(i) as MenuItem
            if (mi && mi.subMenu !== null && mi.subMenu !== keepMenu && mi.subMenu.visible) {
                mi.subMenu.close()
            }
        }
    }

    function handleItemHovered(item: MContextMenuItem): void {
        if (!menuRoot.visible || !item || !item.enabled) return
        const idx = menuRoot.indexOfMenuItem(item)
        if (idx >= 0 && menuRoot.currentIndex !== idx) {
            menuRoot.currentIndex = idx
        }
        if (item.subMenu !== null) {
            menuRoot.pendingSubMenu = item.subMenu
            menuRoot.pendingSubMenuItem = item
            if (!item.subMenu.visible) {
                subMenuHoverTimer.restart()
            } else {
                subMenuHoverTimer.stop()
                menuRoot.closeChildSubMenusExcept(item.subMenu)
            }
        } else {
            menuRoot.pendingSubMenu = null
            menuRoot.pendingSubMenuItem = null
            subMenuHoverTimer.restart()
        }
    }

    function resolveBackdrop(): Item {
        if (menuRoot.backdropSource !== null) return menuRoot.backdropSource
        const win = menuGlass.Window.window
        const content = win ? win.contentItem : null
        if (!content) return null
        const kids = content.children
        for (let i = 0; i < kids.length; ++i) {
            const c = kids[i]
            if (c && c.objectName === "shellBackdropRoot") {
                return c
            }
        }
        return null
    }

    function refreshGlassBackdrop(): void {
        if (menuRoot.backdropSource === null && menuRoot.autoBackdropSource === null) {
            menuRoot.autoBackdropSource = menuRoot.resolveBackdrop()
        }
        glassRefreshCoalesceTimer.restart()
    }

    function fitToContent(): void {
        if (!menuRoot.autoFitWidth) return
        let maxW = 140
        for (let i = 0; i < menuRoot.count; ++i) {
            const it = menuRoot.itemAt(i)
            if (!it || !it.visible) continue
            const mi = it as MContextMenuItem
            const w = mi ? mi.naturalWidth : it.implicitWidth
            if (w > maxW) maxW = w
        }
        const targetW = Math.min(360, Math.ceil(maxW + menuRoot.padding * 2))
        if (Math.abs(menuRoot.width - targetW) > 0.5) {
            menuRoot.width = targetW
        }
    }

    onAboutToShow: {
        menuRoot.fitToContent()
        menuRoot.refreshGlassBackdrop()
    }
    onClosed: {
        subMenuHoverTimer.stop()
        glassRefreshCoalesceTimer.stop()
        menuRoot.pendingSubMenu = null
        menuRoot.pendingSubMenuItem = null
    }
    onXChanged: if (menuRoot.visible) glassRefreshCoalesceTimer.restart()
    onYChanged: if (menuRoot.visible) glassRefreshCoalesceTimer.restart()
    onWidthChanged: if (menuRoot.visible) glassRefreshCoalesceTimer.restart()
    onHeightChanged: if (menuRoot.visible) glassRefreshCoalesceTimer.restart()

    background: GlassSurface {
        id: menuGlass
        backdropSource: menuRoot.backdropSource !== null ? menuRoot.backdropSource : menuRoot.autoBackdropSource
        captureEpoch: menuRoot.glassEpoch
        liveBackdrop: false
        tintColor: backdropSource !== null ? Theme.glassPopover : Theme.bgPopover
        luminosityOpacity: Theme.glassPopoverLuminosity
        borderColor: Theme.borderHud
        cornerRadius: Theme.radiusMd
        enableShadow: true
        enableHighlight: true
        shadowOffsetY: Theme.isDark ? 7.0 : 5.0
        shadowBlur: Theme.isDark ? 18.0 : 14.0
    }

    delegate: MContextMenuItem {
        id: subItemDel
        leadingIconName: subItemDel.subMenu !== null ? subItemDel.subMenu.icon.name : ""
        reserveLeadingIconSpace: menuRoot.reserveLeadingIconSpace
        visible: subItemDel.subMenu !== null ? (subItemDel.subMenu.objectName !== "hiddenSubMenu") : true
        implicitWidth: menuRoot.autoFitWidth
            ? subItemDel.naturalWidth
            : Math.max(180, menuRoot.implicitWidth - 10)
    }
}
