// MSlidingNavGroup.qml — 单滑块磨砂悬浮胶囊导航/动作列表（消除跨行间隙闪烁，供偏好设置与插件管理器共用）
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

    // 共享滑动悬浮胶囊（低对比度通透玻璃层，跨行平滑跟随不闪烁）
    Rectangle {
        width: parent.width
        height: groupRoot.rowHeight
        radius: 8
        y: groupRoot.pillIdx * (groupRoot.rowHeight + groupRoot.rowSpacing)
        opacity: (groupRoot.hoveredIdx >= 0 && (!groupRoot.selectable || groupRoot.hoveredIdx !== groupRoot.activeIdx)) ? 1.0 : 0.0
        color: Theme.isDark ? "#12FFFFFF" : "#100F172A"
        border.width: 1
        border.color: Theme.isDark ? "#17FFFFFF" : "#120F172A"
        Behavior on y {
            enabled: groupRoot.pillAnimateY
            NumberAnimation { duration: 115; easing.type: Easing.OutCubic }
        }
        Behavior on opacity { NumberAnimation { duration: 110; easing.type: Easing.OutQuad } }
    }

    ColumnLayout {
        id: navCol
        anchors { left: parent.left; right: parent.right; top: parent.top }
        spacing: groupRoot.rowSpacing

        Repeater {
            model: groupRoot.items
            delegate: Rectangle {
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
                radius: 8
                opacity: navRow.disabled ? 0.5 : 1.0
                color: navRow.active ? Theme.accentSoft : "transparent"
                border.width: navRow.active ? 1 : 0
                border.color: Theme.accentRing
                Behavior on color { ColorAnimation { duration: 140 } }

                // 深色模式下左侧发光指示条（跟随主题强调色）
                Rectangle {
                    visible: navRow.active && Theme.isDark
                    width: 3
                    height: 18
                    radius: 1.5
                    anchors { left: parent.left; leftMargin: 2; verticalCenter: parent.verticalCenter }
                    color: Theme.accent
                }

                RowLayout {
                    anchors { fill: parent; leftMargin: 10; rightMargin: 10 }
                    spacing: 9

                    MIcon {
                        Layout.alignment: Qt.AlignVCenter
                        name: String(navRow.modelData.icon || "")
                        size: 16
                        color: navRow.active
                            ? Theme.accentText
                            : (!groupRoot.selectable && navRow.isHovered ? Theme.textPrimary : Theme.textSecondary)
                    }
                    MText {
                        Layout.fillWidth: true
                        Layout.alignment: Qt.AlignVCenter
                        text: String(navRow.modelData.label || "")
                        color: navRow.active
                            ? Theme.textPrimary
                            : (groupRoot.selectable ? Theme.textBody : (navRow.isHovered ? Theme.textPrimary : Theme.textSecondary))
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
