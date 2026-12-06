// SubfolderGridSection.qml — 预览图画廊顶部的玻璃文件夹子目录分区（与下方瀑布流共享统一滚动）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: sectionRoot

    property var subfolders: []
    property int assetCount: 0
    property bool collapsed: false

    signal openSubfolder(string folderId)
    signal subfolderContextMenuRequested(string folderId, string folderName, string folderColor, Item anchorItem, real localX, real localY)

    readonly property bool hasSubfolders: sectionRoot.subfolders && sectionRoot.subfolders.length > 0

    Connections {
        target: LibraryController
        function onActiveFolderIdChanged(): void { sectionRoot.collapsed = false }
        function onActiveSectionChanged(): void { sectionRoot.collapsed = false }
    }

    // 根据画廊可用宽度与列数密度自适应卡片宽度（188px ~ 236px 黄金比例区间）
    readonly property real gapX: 16
    readonly property real gapY: 8
    readonly property int folderCols: Math.max(1, Math.floor((Math.max(220, width) + gapX) / (216 + gapX)))
    readonly property real cardWidth: {
        const avail = Math.max(188, width)
        const raw = (avail - gapX * (folderCols - 1)) / folderCols
        return Math.max(176, Math.min(240, Math.floor(raw)))
    }

    implicitHeight: sectionRoot.hasSubfolders ? contentCol.implicitHeight : 0
    height: implicitHeight

    ColumnLayout {
        id: contentCol
        anchors.left: parent.left
        anchors.right: parent.right
        spacing: 8

        // 分区标题行（子文件夹计数 + 展开/收起 + 子文件夹内容显示状态快捷切换）
        RowLayout {
            Layout.fillWidth: true
            spacing: 8

            Rectangle {
                implicitWidth: titleRow.implicitWidth + 14
                implicitHeight: 26
                radius: Theme.radiusXs
                color: toggleMouse.containsMouse ? Theme.bgHover : "transparent"

                RowLayout {
                    id: titleRow
                    anchors.centerIn: parent
                    spacing: 5

                    MIcon {
                        Layout.alignment: Qt.AlignVCenter
                        name: sectionRoot.collapsed ? "chevron-right" : "chevron-down"
                        size: 12
                        color: Theme.textSecondary
                    }

                    MIcon {
                        Layout.alignment: Qt.AlignVCenter
                        name: "folder-open"
                        size: 14
                        color: Theme.accentText
                    }

                    MText {
                        Layout.alignment: Qt.AlignVCenter
                        text: "子文件夹 (" + (sectionRoot.subfolders ? sectionRoot.subfolders.length : 0) + ")"
                        color: Theme.textEmphasis
                        fontSize: Theme.fontSizeSm
                        fontWeight: Theme.weightEmphasis
                    }
                }

                MouseArea {
                    id: toggleMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: sectionRoot.collapsed = !sectionRoot.collapsed
                }
            }

            Rectangle {
                Layout.fillWidth: true
                Layout.alignment: Qt.AlignVCenter
                implicitHeight: 1
                color: Theme.borderSubtle
            }

            // 快捷状态胶囊：一键切换「显示子文件夹内容」与设置项完全同步
            Rectangle {
                implicitWidth: modePillRow.implicitWidth + 14
                implicitHeight: 24
                radius: Theme.radiusXs
                color: AppShellController.showSubfolderContents
                    ? Theme.accentSoft
                    : (modePillMouse.containsMouse ? Theme.bgHover : Theme.bgChip)
                border.width: 1
                border.color: AppShellController.showSubfolderContents
                    ? Theme.accentRing
                    : Theme.borderSubtle

                RowLayout {
                    id: modePillRow
                    anchors.centerIn: parent
                    spacing: 4

                    MText {
                        Layout.alignment: Qt.AlignVCenter
                        text: AppShellController.showSubfolderContents ? "含子文件夹内容" : "仅当前层素材"
                        color: AppShellController.showSubfolderContents ? Theme.accentText : Theme.textSecondary
                        fontSize: Theme.fontSizeXs
                        fontWeight: Theme.weightRegular
                    }
                }

                MouseArea {
                    id: modePillMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: AppShellController.toggleShowSubfolderContents()
                }

                MTooltip {
                    visible: modePillMouse.containsMouse
                    text: AppShellController.showSubfolderContents
                        ? "当前展示此文件夹及所有子文件夹的素材，点击切换为仅显示当前层"
                        : "当前仅展示此文件夹直属素材，点击切换为包含子文件夹内容"
                }
            }
        }

        // 玻璃文件夹卡片自适应多列网格
        Grid {
            id: folderGrid
            visible: !sectionRoot.collapsed
            Layout.fillWidth: true
            columns: sectionRoot.folderCols
            columnSpacing: sectionRoot.gapX
            rowSpacing: sectionRoot.gapY

            Repeater {
                model: !sectionRoot.collapsed ? sectionRoot.subfolders : []

                delegate: GlassFolderCard {
                    id: folderCard
                    required property var modelData

                    width: sectionRoot.cardWidth
                    folderId: folderCard.modelData.id ? String(folderCard.modelData.id) : ""
                    folderName: folderCard.modelData.name ? String(folderCard.modelData.name) : "文件夹"
                    folderColor: folderCard.modelData.color ? String(folderCard.modelData.color) : ""
                    assetCount: folderCard.modelData.assetCount !== undefined ? Number(folderCard.modelData.assetCount) : 0
                    totalCount: folderCard.modelData.totalCount !== undefined ? Number(folderCard.modelData.totalCount) : 0
                    childFolderCount: folderCard.modelData.childFolderCount !== undefined ? Number(folderCard.modelData.childFolderCount) : 0
                    samples: folderCard.modelData.samples ? folderCard.modelData.samples : []

                    onClicked: (fid) => sectionRoot.openSubfolder(fid)
                    onContextMenuRequested: (fid, fname, fcolor, anchorItem, lx, ly) => {
                        sectionRoot.subfolderContextMenuRequested(fid, fname, fcolor, anchorItem, lx, ly)
                    }
                }
            }
        }

        // 若下方还有素材卡片，补一条精致分区分隔线
        RowLayout {
            visible: sectionRoot.assetCount > 0
            Layout.fillWidth: true
            Layout.topMargin: sectionRoot.collapsed ? 2 : 6
            spacing: 8

            MText {
                text: (AppShellController.showSubfolderContents ? "全部素材" : "当前层素材")
                    + " (" + sectionRoot.assetCount + ")"
                color: Theme.textSecondary
                fontSize: Theme.fontSizeXs
                fontWeight: Theme.weightEmphasis
            }

            Rectangle {
                Layout.fillWidth: true
                Layout.alignment: Qt.AlignVCenter
                implicitHeight: 1
                color: Theme.borderSubtle
            }
        }
    }
}
