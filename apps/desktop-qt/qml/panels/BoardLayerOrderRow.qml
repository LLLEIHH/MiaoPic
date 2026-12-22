// BoardLayerOrderRow.qml — 白板右键菜单统一「排列层级」行内 4 键图标栏（置顶 / 上移一层 / 下移一层 / 置底）
pragma ComponentBehavior: Bound

import QtQuick
import MiaoPic

BoardMenuIconBar {
    id: layerRow

    signal menuCloseRequested()

    readonly property string downKeyHint: ShortcutRegistry.formatDisplay(ShortcutRegistry.seqBoardLayerDown)
    readonly property string upKeyHint: ShortcutRegistry.formatDisplay(ShortcutRegistry.seqBoardLayerUp)

    label: "排列层级"
    leadingIconName: "layers"
    shortcutHint: layerRow.downKeyHint + " / " + layerRow.upKeyHint
    buttons: [
        { op: "front", icon: "layer-top",    tip: "置顶" },
        { op: "up",    icon: "layer-up",     tip: "上移一层 (" + layerRow.upKeyHint + ")" },
        { op: "down",  icon: "layer-down",   tip: "下移一层 (" + layerRow.downKeyHint + ")" },
        { op: "back",  icon: "layer-bottom", tip: "置底" }
    ]

    onActionTriggered: (op) => {
        if (op === "front") BoardController.bringSelectedToFront()
        else if (op === "up") BoardController.bringSelectedForward()
        else if (op === "down") BoardController.sendSelectedBackward()
        else if (op === "back") BoardController.sendSelectedToBack()
        layerRow.menuCloseRequested()
    }
}
