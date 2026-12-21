// TagFilterPanel.qml — Atelier 可折叠标签筛选区（柔和圆润药丸流）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: tagPanel

    property bool collapsed: false
    signal toggleCollapsed()
    signal requestRenameTag(string tagId, string currentName)

    property bool showZeroCount: false

    function filteredTags(): var {
        const all = LibraryController.tags
        const out = []
        for (let i = 0; i < all.length; ++i) {
            const t = all[i]
            if (tagPanel.showZeroCount || (t.assetCount && t.assetCount > 0)) out.push(t)
        }
        return out
    }

    function isTagActive(tagId: string): bool {
        return LibraryController.activeTagIds.indexOf(tagId) >= 0
    }

    Layout.fillWidth: true
    spacing: 5

    RowLayout {
        Layout.fillWidth: true
        Layout.leftMargin: 6
        Layout.rightMargin: 4
        Layout.preferredHeight: 24
        spacing: 4

        Item {
            Layout.fillWidth: true; Layout.fillHeight: true
            RowLayout {
                anchors.fill: parent; spacing: 5
                MIcon {
                    Layout.alignment: Qt.AlignVCenter
                    name: "chevron-down"; size: 11; color: Theme.textMuted
                    rotation: tagPanel.collapsed ? -90 : 0
                    Behavior on rotation { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }
                }
                MText {
                    Layout.fillWidth: true; Layout.minimumWidth: 0; Layout.alignment: Qt.AlignVCenter
                    text: "标签"
                    color: tagHdrMouse.containsMouse ? Theme.textSecondary : Theme.textMuted
                    fontSize: Theme.fontSizeXs; fontWeight: Theme.weightEmphasis; elideRight: true
                }
                MText {
                    visible: LibraryController.tags.length > 0
                    Layout.alignment: Qt.AlignVCenter
                    text: String(LibraryController.tags.length)
                    color: Theme.textMuted; fontSize: Theme.fontSizeXs; fontFamily: Theme.fontMono
                }
            }
            MouseArea {
                id: tagHdrMouse
                anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor
                onClicked: tagPanel.toggleCollapsed()
            }
        }

        MButton {
            visible: !tagPanel.collapsed && LibraryController.tags.length > 0
            text: LibraryController.tagMatchMode === "and" ? "且" : "或"
            compact: true; pill: true; variant: "ghost"
            active: LibraryController.activeTagIds.length > 1
            onClicked: LibraryController.setTagMatchMode(LibraryController.tagMatchMode === "and" ? "or" : "and")
        }

        MIconButton {
            visible: LibraryController.activeTagIds.length > 0
            iconText: "✕"; tooltipText: "清空标签"; buttonSize: 20; circular: true
            onClicked: LibraryController.clearTagFilters()
        }

        MIconButton {
            visible: !tagPanel.collapsed
            iconText: tagPanel.showZeroCount ? "◉" : "◎"
            tooltipText: tagPanel.showZeroCount ? "隐藏空标签" : "显示空标签"
            active: tagPanel.showZeroCount
            buttonSize: 20; circular: true
            onClicked: tagPanel.showZeroCount = !tagPanel.showZeroCount
        }
    }

    Flow {
        visible: !tagPanel.collapsed && tagPanel.filteredTags().length > 0
        Layout.fillWidth: true
        Layout.leftMargin: 4
        Layout.rightMargin: 4
        spacing: 5

        Repeater {
            model: tagPanel.collapsed ? [] : tagPanel.filteredTags()
            delegate: Rectangle {
                id: chip
                required property var modelData
                readonly property bool selected: tagPanel.isTagActive(chip.modelData.id)

                width: Math.min(chipRow.implicitWidth + 16, tagPanel.width - 12)
                height: 24
                radius: 12
                antialiasing: true
                color: chip.selected ? Theme.accentSoft : (chipHover.hovered ? Theme.bgHover : Theme.bgChip)
                Behavior on color { ColorAnimation { duration: Theme.animMicro } }

                HoverHandler { id: chipHover }

                RowLayout {
                    id: chipRow
                    anchors.centerIn: parent
                    spacing: 4

                    MText {
                        text: chip.modelData.name
                        color: chip.selected ? Theme.accentText : (chipHover.hovered ? Theme.textPrimary : Theme.textBody)
                        fontSize: Theme.fontSizeXs
                        fontWeight: chip.selected ? Theme.weightEmphasis : Theme.weightRegular
                        elideRight: true
                    }

                    MText {
                        visible: !chipHover.hovered || LibraryController.readOnly
                        text: String(chip.modelData.assetCount)
                        color: chip.selected ? Theme.accentText : Theme.textMuted
                        fontSize: Theme.fontSizeXs
                        fontFamily: Theme.fontMono
                    }

                    MText {
                        visible: chipHover.hovered && !LibraryController.readOnly
                        text: "✎"; color: Theme.textMuted; fontSize: Theme.fontSizeXs
                        MouseArea {
                            anchors { fill: parent; margins: -2 }
                            cursorShape: Qt.PointingHandCursor
                            onClicked: tagPanel.requestRenameTag(chip.modelData.id, chip.modelData.name)
                        }
                    }

                    MText {
                        visible: chipHover.hovered && !LibraryController.readOnly
                        text: "×"; color: Theme.textMuted; fontSize: Theme.fontSizeXs
                        MouseArea {
                            anchors { fill: parent; margins: -2 }
                            cursorShape: Qt.PointingHandCursor
                            onClicked: OrganizeController.deleteTag(chip.modelData.id)
                        }
                    }
                }

                MouseArea {
                    anchors.fill: parent
                    cursorShape: Qt.PointingHandCursor
                    z: -1
                    onClicked: {
                        AppShellController.activePage = "gallery"
                        LibraryController.toggleTagFilter(chip.modelData.id)
                    }
                }
            }
        }
    }
}
