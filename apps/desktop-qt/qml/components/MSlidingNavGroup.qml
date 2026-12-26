// MSlidingNavGroup.qml — Atelier 单滑块流畅导航组（明暗双态统一细腻层级）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: groupRoot

    // items: [{ id, icon, label, count?, chevron?, disabled? }]
    property var items: []
    property string activeId: ""
    property bool selectable: true
    property int rowHeight: 34
    property int rowSpacing: 3

    property int hoveredIdx: -1
    property int pillIdx: 0
    property bool pillAnimateY: false

    signal triggered(string itemId)

    readonly property int activeIdx: {
        if (!groupRoot.selectable || !groupRoot.items) return -1
        for (let i = 0; i < groupRoot.items.length; ++i) {
            if (String(groupRoot.items[i].id || "") === groupRoot.activeId) return i
        }
        return -1
    }

    function enterRow(idx: int): void {
        leaveTimer.stop()
        groupRoot.pillAnimateY = (groupRoot.hoveredIdx >= 0 && groupRoot.hoveredIdx !== idx)
        groupRoot.pillIdx = idx
        groupRoot.hoveredIdx = idx
    }

    function exitRow(idx: int): void {
        if (groupRoot.hoveredIdx === idx) leaveTimer.restart()
    }

    function resetHover(): void {
        leaveTimer.stop()
        groupRoot.hoveredIdx = -1
    }

    implicitHeight: navCol.implicitHeight
    onVisibleChanged: if (!visible) groupRoot.resetHover()

    Timer {
        id: leaveTimer
        interval: 45
        onTriggered: groupRoot.hoveredIdx = -1
    }

    // 共享滑动活跃底块（在激活项之间平滑滑行）
    Rectangle {
        visible: groupRoot.selectable && groupRoot.activeIdx >= 0
        width: parent.width
        height: groupRoot.rowHeight
        radius: Theme.radiusSm
        y: Math.max(0, groupRoot.activeIdx) * (groupRoot.rowHeight + groupRoot.rowSpacing)
        color: Theme.accentSoft
        Behavior on y { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutQuart } }
        Behavior on color { ColorAnimation { duration: Theme.animNormal } }
    }

    // 共享滑动悬浮胶囊（非激活项平滑跟随）
    Rectangle {
        width: parent.width
        height: groupRoot.rowHeight
        radius: Theme.radiusSm
        y: groupRoot.pillIdx * (groupRoot.rowHeight + groupRoot.rowSpacing)
        opacity: (groupRoot.hoveredIdx >= 0 && (!groupRoot.selectable || groupRoot.hoveredIdx !== groupRoot.activeIdx)) ? 1.0 : 0.0
        color: Theme.bgHover
        Behavior on y {
            enabled: groupRoot.pillAnimateY
            NumberAnimation { duration: Theme.animMicro; easing.type: Easing.OutCubic }
        }
        Behavior on opacity { NumberAnimation { duration: Theme.animMicro; easing.type: Easing.OutQuad } }
    }

    ColumnLayout {
        id: navCol
        anchors { left: parent.left; right: parent.right; top: parent.top }
        spacing: groupRoot.rowSpacing

        Repeater {
            model: groupRoot.items
            delegate: Item {
                id: navRow
                required property var modelData
                required property int index

                readonly property string itemId: String(navRow.modelData.id || "")
                readonly property bool active: groupRoot.selectable && groupRoot.activeId === navRow.itemId
                readonly property bool disabled: navRow.modelData.disabled === true
                readonly property bool isHovered: groupRoot.hoveredIdx === navRow.index
                readonly property int badgeCount: navRow.modelData.count !== undefined ? Number(navRow.modelData.count) : 0
                readonly property bool showChevron: navRow.modelData.chevron === true

                Layout.fillWidth: true
                implicitHeight: groupRoot.rowHeight
                opacity: navRow.disabled ? Theme.disabledOpacity : 1.0

                Accessible.role: Accessible.ListItem
                Accessible.name: String(navRow.modelData.label || "")
                Accessible.selected: navRow.active

                RowLayout {
                    anchors { fill: parent; leftMargin: 11; rightMargin: 10 }
                    spacing: 9

                    MIcon {
                        Layout.alignment: Qt.AlignVCenter
                        name: String(navRow.modelData.icon || "")
                        size: 16
                        color: navRow.active
                            ? Theme.accentText
                            : (navRow.isHovered ? Theme.textPrimary : Theme.textSecondary)
                    }
                    MText {
                        Layout.fillWidth: true
                        Layout.alignment: Qt.AlignVCenter
                        text: String(navRow.modelData.label || "")
                        color: navRow.active
                            ? Theme.accentText
                            : (navRow.isHovered ? Theme.textPrimary : Theme.textBody)
                        fontSize: Theme.fontSizeSm
                        fontWeight: navRow.active ? Theme.weightEmphasis : Theme.weightRegular
                        elideRight: true
                    }
                    MText {
                        visible: navRow.badgeCount > 0
                        Layout.alignment: Qt.AlignVCenter
                        text: String(navRow.badgeCount)
                        color: navRow.active ? Theme.accentText : Theme.textMuted
                        fontSize: Theme.fontSizeXs
                        fontFamily: Theme.fontMono
                        tabularNums: true
                    }
                    Rectangle {
                        visible: navRow.modelData.dot === true
                        Layout.alignment: Qt.AlignVCenter
                        implicitWidth: 7
                        implicitHeight: 7
                        radius: 3.5
                        color: Theme.accent
                    }
                    MIcon {
                        visible: navRow.showChevron
                        Layout.alignment: Qt.AlignVCenter
                        name: "chevron-right"
                        size: 12
                        color: Theme.textMuted
                    }
                }

                MouseArea {
                    anchors.fill: parent
                    enabled: !navRow.disabled
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onEntered: groupRoot.enterRow(navRow.index)
                    onExited: groupRoot.exitRow(navRow.index)
                    onClicked: groupRoot.triggered(navRow.itemId)
                }
            }
        }
    }
}
