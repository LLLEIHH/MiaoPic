pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: tagPanel

    signal requestRenameTag(string tagId, string currentName)

    property bool showZeroCount: false

    function filteredTags(): var {
        const all = LibraryController.tags
        const out = []
        for (let i = 0; i < all.length; ++i) {
            const t = all[i]
            if (tagPanel.showZeroCount || (t.assetCount && t.assetCount > 0)) {
                out.push(t)
            }
        }
        return out
    }

    function isTagActive(tagId: string): bool {
        return LibraryController.activeTagIds.indexOf(tagId) >= 0
    }

    Layout.fillWidth: true
    spacing: 4

    RowLayout {
        Layout.fillWidth: true
        Layout.leftMargin: 8
        Layout.rightMargin: 4
        spacing: 4

        MText {
            Layout.fillWidth: true
            text: "高频标签 (" + LibraryController.tags.length + ")"
            color: Theme.textEmphasis
            fontSize: Theme.fontSizeXs
            fontWeight: Theme.weightEmphasis
            elideRight: true
        }

        // 且 / 或 组合模式切换
        MButton {
            text: LibraryController.tagMatchMode === "and" ? "且" : "或"
            compact: true
            variant: "ghost"
            active: LibraryController.activeTagIds.length > 1
            onClicked: LibraryController.setTagMatchMode(
                LibraryController.tagMatchMode === "and" ? "or" : "and"
            )
        }

        MIconButton {
            visible: LibraryController.activeTagIds.length > 0
            iconText: "✕"
            tooltipText: "清空标签筛选"
            buttonSize: 20
            onClicked: LibraryController.clearTagFilters()
        }

        MIconButton {
            iconText: tagPanel.showZeroCount ? "◉" : "◎"
            tooltipText: tagPanel.showZeroCount ? "隐藏 0 素材标签" : "显示 0 素材标签"
            active: tagPanel.showZeroCount
            buttonSize: 20
            onClicked: tagPanel.showZeroCount = !tagPanel.showZeroCount
        }
    }

    Flow {
        Layout.fillWidth: true
        Layout.leftMargin: 4
        Layout.rightMargin: 4
        spacing: 4

        Repeater {
            model: tagPanel.filteredTags()
            delegate: Rectangle {
                id: chip
                required property var modelData
                readonly property bool selected: tagPanel.isTagActive(chip.modelData.id)

                width: Math.min(chipRow.implicitWidth + 16, tagPanel.width - 12)
                height: 26
                radius: Theme.radiusXs
                color: chip.selected ? Theme.selectionFill : (chipMouse.containsMouse ? Theme.bgHover : Theme.bgElevated)
                border.width: 1
                border.color: chip.selected ? Theme.accent : (chipMouse.containsMouse ? Theme.borderStrong : Theme.borderSubtle)

                RowLayout {
                    id: chipRow
                    anchors.centerIn: parent
                    spacing: 4

                    MText {
                        text: chip.modelData.name
                        color: chip.selected ? Theme.textPrimary : Theme.textBody
                        fontSize: Theme.fontSizeXs
                        fontWeight: chip.selected ? Theme.weightEmphasis : Theme.weightRegular
                        elideRight: true
                    }

                    MText {
                        text: String(chip.modelData.assetCount)
                        color: Theme.textMuted
                        fontSize: Theme.fontSizeXs
                        fontWeight: Theme.weightRegular
                    }

                    Text {
                        visible: chipMouse.containsMouse && !LibraryController.readOnly
                        text: "✎"
                        color: Theme.textMuted
                        font.pixelSize: Theme.fontSizeXs

                        MouseArea {
                            anchors.fill: parent
                            cursorShape: Qt.PointingHandCursor
                            onClicked: tagPanel.requestRenameTag(chip.modelData.id, chip.modelData.name)
                        }
                    }

                    Text {
                        visible: chipMouse.containsMouse && !LibraryController.readOnly
                        text: "×"
                        color: Theme.textMuted
                        font.pixelSize: Theme.fontSizeXs

                        MouseArea {
                            anchors.fill: parent
                            cursorShape: Qt.PointingHandCursor
                            onClicked: OrganizeController.deleteTag(chip.modelData.id)
                        }
                    }
                }

                MouseArea {
                    id: chipMouse
                    anchors.fill: parent
                    hoverEnabled: true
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

    MText {
        visible: tagPanel.filteredTags().length === 0
        Layout.leftMargin: 8
        text: "暂无标签"
        color: Theme.textMuted
        fontSize: Theme.fontSizeXs
        fontWeight: Theme.weightRegular
    }
}
