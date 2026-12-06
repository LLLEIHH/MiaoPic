pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Dialogs
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: treeRoot

    signal requestCreateFolder(string parentId)
    signal requestRenameFolder(string folderId, string currentName)
    signal requestCustomFolderColor(string folderId, string folderName, string currentColor)
    signal folderSelected(string folderId)

    property string editingFolderId: ""

    readonly property int indentStep: 16
    readonly property int baseLeftMargin: 6
    readonly property int arrowSlotWidth: 16
    readonly property int arrowIconSize: Math.round(Theme.fontSizeSm * 0.9)

    function findVisibleRowIndex(folderId: string): int {
        if (!folderId || folderId.length === 0) return -1
        for (let i = 0; i < folderList.count; ++i) {
            if (LibraryController.folderIdAtVisibleRow(i) === folderId) {
                return i
            }
        }
        return -1
    }

    function beginInlineRename(folderId: string): bool {
        if (!folderId || folderId.length === 0 || LibraryController.readOnly) {
            return false
        }
        if (LibraryController.inlineFolderCreateActive) {
            LibraryController.cancelInlineCreateFolder()
        }
        const idx = treeRoot.findVisibleRowIndex(folderId)
        if (idx >= 0) {
            folderList.positionViewAtIndex(idx, ListView.Contain)
        }
        treeRoot.editingFolderId = ""
        treeRoot.editingFolderId = folderId
        return true
    }

    function cancelInlineRename(): void {
        treeRoot.editingFolderId = ""
    }

    function syncDragHover(): void {
        if (!OrganizeController.cardDragActive) {
            return
        }
        const pt = folderList.mapFromItem(null, OrganizeController.cardDragSceneX, OrganizeController.cardDragSceneY)
        if (pt.x < 0 || pt.y < 0 || pt.x > folderList.width || pt.y > folderList.height) {
            OrganizeController.setHoveredDropFolder("")
            return
        }
        const idx = folderList.indexAt(pt.x, pt.y + folderList.contentY)
        OrganizeController.setHoveredDropFolder(idx >= 0 ? LibraryController.folderIdAtVisibleRow(idx) : "")
    }

    Connections {
        target: OrganizeController
        function onCardDragChanged(): void {
            treeRoot.syncDragHover()
        }
    }

    property string pendingMenuAction: ""
    property string pendingTargetId: ""
    property string pendingTargetName: ""

    function scheduleMenuAction(action: string, folderId: string, folderName: string): void {
        treeRoot.pendingMenuAction = action
        treeRoot.pendingTargetId = folderId
        treeRoot.pendingTargetName = folderName
        pendingMenuTimer.restart()
    }

    Timer {
        id: pendingMenuTimer
        interval: 45
        repeat: false
        onTriggered: {
            const act = treeRoot.pendingMenuAction
            const fid = treeRoot.pendingTargetId
            const fname = treeRoot.pendingTargetName
            treeRoot.pendingMenuAction = ""
            if (act === "createFolder") {
                LibraryController.beginInlineCreateFolder(fid)
            } else if (act === "dissolveFolder") {
                OrganizeController.requestDissolveFolder(fid)
            } else if (act === "exportFolder") {
                folderExportDirDialog.targetFolderId = fid
                folderExportDirDialog.targetFolderName = fname
                folderExportDirDialog.open()
            } else if (act === "deleteFolderWithAssets") {
                OrganizeController.requestDeleteFolderWithAssets(fid)
            } else if (act === "importFolder") {
                folderImportDirDialog.targetParentId = fid
                folderImportDirDialog.targetParentName = fname
                folderImportDirDialog.open()
            } else if (act === "importFiles") {
                folderImportFilesDialog.targetFolderId = fid
                folderImportFilesDialog.targetFolderName = fname
                folderImportFilesDialog.open()
            } else if (act === "renameFolder") {
                treeRoot.beginInlineRename(fid)
            }
        }
    }

    Connections {
        target: LibraryController
        function onInlineFolderCreateChanged(): void {
            if (!LibraryController.inlineFolderCreateActive) {
                return
            }
            Qt.callLater(function() {
                const idx = LibraryController.inlineDraftRowIndex()
                if (idx >= 0) {
                    folderList.positionViewAtIndex(idx, ListView.Contain)
                }
            })
        }
    }

    function openContextMenuAt(sourceItem: Item, posX: real, posY: real,
                               folderId: string, parentFolderId: string, folderName: string,
                               folderColor: string, hasChildren: bool, expanded: bool): void {
        folderContextMenu.targetFolderId = folderId
        folderContextMenu.targetParentFolderId = parentFolderId
        folderContextMenu.targetFolderName = folderName
        folderContextMenu.targetFolderColor = folderColor || ""
        folderContextMenu.targetHasChildren = hasChildren
        folderContextMenu.targetExpanded = expanded
        folderContextMenu.popup(sourceItem, posX, posY)
    }

    function openContextMenuAtListPoint(posX: real, posY: real): void {
        const idx = folderList.indexAt(posX, posY + folderList.contentY)
        if (idx >= 0) {
            const info = LibraryController.folderInfoAtVisibleRow(idx)
            if (info && info.valid) {
                treeRoot.openContextMenuAt(
                    folderListContainer,
                    posX,
                    posY,
                    String(info.folderId),
                    String(info.parentFolderId || ""),
                    String(info.name),
                    String(info.color || ""),
                    Boolean(info.hasChildren),
                    Boolean(info.expanded)
                )
                return
            }
        }
        treeRoot.openContextMenuAt(folderListContainer, posX, posY, "", "", "", "", false, false)
    }

    // 右键导出文件夹（自动按层级顺序连同所有子文件夹与素材一并导出）
    FolderDialog {
        id: folderExportDirDialog
        objectName: "folderExportDirDialog"
        property string targetFolderId: ""
        property string targetFolderName: ""
        title: targetFolderName.length > 0
            ? ("选择「" + targetFolderName + "」的导出目标目录")
            : "选择文件夹导出目标目录"
        onAccepted: {
            if (folderExportDirDialog.targetFolderId.length > 0) {
                OrganizeController.exportFolder(
                    folderExportDirDialog.targetFolderId,
                    folderExportDirDialog.selectedFolder.toString()
                )
            }
        }
    }

    // 右键导入整个本地文件夹（自动保留目录层级，归入鼠标所在层级：根目录或对应父文件夹下）
    FolderDialog {
        id: folderImportDirDialog
        objectName: "folderImportDirDialog"
        property string targetParentId: ""
        property string targetParentName: ""
        title: targetParentName.length > 0
            ? ("导入文件夹到「" + targetParentName + "」")
            : "导入文件夹到根目录"
        onAccepted: {
            ImportController.importFolderAt(
                folderImportDirDialog.selectedFolder.toString(),
                folderImportDirDialog.targetParentId
            )
        }
    }

    // 右键文件夹直接导入素材图到指定文件夹
    FileDialog {
        id: folderImportFilesDialog
        property string targetFolderId: ""
        property string targetFolderName: ""
        title: targetFolderName.length > 0
            ? ("导入素材图到「" + targetFolderName + "」")
            : "选择要导入的素材图"
        fileMode: FileDialog.OpenFiles
        nameFilters: [
            "全部支持图像与 HDR/RAW (*.png *.jpg *.jpeg *.uhdr *.webp *.gif *.bmp *.tiff *.tif *.svg *.psd *.exr *.hdr *.pic *.rgbe *.jxr *.wdp *.hdp *.avif *.heic *.heif *.hif *.jxl *.dng *.cr2 *.cr3 *.nef *.nrw *.arw *.raf *.orf *.rw2 *.pef *.srw *.3fr *.iiq *.raw)",
            "HDR 与相机 RAW (*.exr *.hdr *.pic *.rgbe *.jxr *.wdp *.hdp *.avif *.heic *.heif *.hif *.jxl *.uhdr *.tif *.tiff *.png *.dng *.cr2 *.cr3 *.nef *.arw *.raf *.orf *.rw2 *.pef *.raw)",
            "所有文件 (*)"
        ]
        onAccepted: {
            if (folderImportFilesDialog.selectedFiles && folderImportFilesDialog.selectedFiles.length > 0) {
                ImportController.importUrls(
                    folderImportFilesDialog.selectedFiles,
                    "",
                    folderImportFilesDialog.targetFolderId
                )
            }
        }
    }

    // 文件夹列表右键菜单（自动贴合最宽可见项，左右留白完全一致）
    MContextMenu {
        id: folderContextMenu
        objectName: "folderContextMenu"
        autoFitWidth: true

        property string targetFolderId: ""
        property string targetParentFolderId: ""
        property string targetFolderName: ""
        property string targetFolderColor: ""
        property bool targetHasChildren: false
        property bool targetExpanded: false
        readonly property bool isOnFolder: targetFolderId.length > 0

        MContextMenuItem {
            enabled: false
            text: folderContextMenu.isOnFolder
                ? ("当前目录：「" + folderContextMenu.targetFolderName + "」")
                : "当前目录：根目录"
        }

        MContextSeparator {}

        MContextMenuItem {
            objectName: "ctxCreateSiblingFolderItem"
            enabled: LibraryController.libraryOpen && !LibraryController.readOnly
            text: folderContextMenu.isOnFolder ? "新建同级文件夹" : "新建文件夹"
            onTriggered: treeRoot.scheduleMenuAction(
                "createFolder",
                folderContextMenu.isOnFolder ? folderContextMenu.targetParentFolderId : "",
                folderContextMenu.targetFolderName
            )
        }

        MContextMenuItem {
            objectName: "ctxCreateFolderItem"
            visible: folderContextMenu.isOnFolder
            enabled: LibraryController.libraryOpen && !LibraryController.readOnly
            text: "新建子文件夹"
            onTriggered: treeRoot.scheduleMenuAction(
                "createFolder",
                folderContextMenu.targetFolderId,
                folderContextMenu.targetFolderName
            )
        }

        MContextMenuItem {
            objectName: "ctxDissolveFolderItem"
            visible: folderContextMenu.isOnFolder
            danger: true
            enabled: LibraryController.libraryOpen && !LibraryController.readOnly
            text: "解散文件夹"
            onTriggered: treeRoot.scheduleMenuAction(
                "dissolveFolder",
                folderContextMenu.targetFolderId,
                folderContextMenu.targetFolderName
            )
        }

        MContextSeparator {}

        MContextMenuItem {
            objectName: "ctxImportFolderItem"
            visible: !folderContextMenu.isOnFolder
            enabled: LibraryController.libraryOpen && !LibraryController.readOnly && !ImportController.importing
            text: "导入文件夹"
            onTriggered: treeRoot.scheduleMenuAction(
                "importFolder",
                "",
                ""
            )
        }

        MContextMenuItem {
            objectName: "ctxImportFilesItem"
            enabled: LibraryController.libraryOpen && !LibraryController.readOnly && !ImportController.importing
            text: "导入素材图"
            onTriggered: treeRoot.scheduleMenuAction(
                "importFiles",
                folderContextMenu.targetFolderId,
                folderContextMenu.targetFolderName
            )
        }

        MContextMenuItem {
            objectName: "ctxExportFolderItem"
            visible: folderContextMenu.isOnFolder
            enabled: LibraryController.libraryOpen
            text: "导出文件夹..."
            onTriggered: treeRoot.scheduleMenuAction(
                "exportFolder",
                folderContextMenu.targetFolderId,
                folderContextMenu.targetFolderName
            )
        }

        MContextMenuItem {
            objectName: "ctxRenameFolderItem"
            visible: folderContextMenu.isOnFolder
            enabled: LibraryController.libraryOpen && !LibraryController.readOnly
            text: "重命名"
            onTriggered: treeRoot.scheduleMenuAction(
                "renameFolder",
                folderContextMenu.targetFolderId,
                folderContextMenu.targetFolderName
            )
        }

        MContextSeparator { visible: folderContextMenu.isOnFolder }

        // 文件夹图标快捷色相切换 + 主题一致零延迟自定义取色入口
        FolderColorMenuRow {
            visible: folderContextMenu.isOnFolder
            writable: LibraryController.libraryOpen && !LibraryController.readOnly
            currentColor: folderContextMenu.targetFolderColor
            onColorSelected: (hex) => {
                folderContextMenu.close()
                OrganizeController.setFolderColor(folderContextMenu.targetFolderId, hex)
            }
            onCustomColorRequested: {
                const fid = folderContextMenu.targetFolderId
                const fname = folderContextMenu.targetFolderName
                const fcol = folderContextMenu.targetFolderColor
                folderContextMenu.close()
                if (fid.length > 0) {
                    treeRoot.requestCustomFolderColor(fid, fname, fcol)
                }
            }
        }

        MContextSeparator { visible: folderContextMenu.isOnFolder }

        MContextMenuItem {
            objectName: "ctxDeleteFolderKeepItem"
            visible: folderContextMenu.isOnFolder
            enabled: LibraryController.libraryOpen && !LibraryController.readOnly
            text: "删除文件夹(保留素材)"
            onTriggered: OrganizeController.deleteFolder(folderContextMenu.targetFolderId)
        }

        MContextMenuItem {
            objectName: "ctxDeleteFolderWithAssetsItem"
            visible: folderContextMenu.isOnFolder
            danger: true
            enabled: LibraryController.libraryOpen && !LibraryController.readOnly
            text: "删除文件夹(删除素材)"
            onTriggered: treeRoot.scheduleMenuAction(
                "deleteFolderWithAssets",
                folderContextMenu.targetFolderId,
                folderContextMenu.targetFolderName
            )
        }
    }

    Layout.fillWidth: true
    Layout.fillHeight: true
    Layout.minimumHeight: 96
    spacing: 2

    Item {
        id: folderHeaderRow
        Layout.fillWidth: true
        Layout.leftMargin: 6
        Layout.rightMargin: 6
        Layout.preferredHeight: 24

        MouseArea {
            anchors.fill: parent
            acceptedButtons: Qt.RightButton
            onClicked: (mouse) => {
                treeRoot.openContextMenuAt(folderHeaderRow, mouse.x, mouse.y, "", "", "", "", false, false)
            }
        }

        RowLayout {
            anchors.fill: parent
            spacing: 6

            MIcon {
                Layout.preferredWidth: 16
                Layout.preferredHeight: 16
                Layout.minimumWidth: 16
                Layout.alignment: Qt.AlignVCenter
                name: "folder"
                size: 16
                color: Theme.textMuted
            }

            MText {
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                Layout.alignment: Qt.AlignVCenter
                text: "文件夹 (" + LibraryController.totalFolderCount + ")"
                color: Theme.textEmphasis
                fontSize: Theme.fontSizeXs
                fontWeight: Theme.weightEmphasis
                elideRight: true
            }

            MIconButton {
                id: createFolderBtn
                objectName: "createFolderPlusBtn"
                visible: !LibraryController.readOnly
                enabled: LibraryController.libraryOpen
                Layout.preferredWidth: 22
                Layout.preferredHeight: 22
                Layout.minimumWidth: 22
                Layout.minimumHeight: 22
                Layout.alignment: Qt.AlignVCenter
                iconText: "+"
                tooltipText: "新建根文件夹"
                buttonSize: 22
                onClicked: LibraryController.beginInlineCreateFolder("")
            }
        }
    }

    // 容器包裹 ListView：避免把右键 MouseArea 放进 ListView 内部被 Flickable 归入 contentItem（高度为 0 导致空白区点不到）
    Item {
        id: folderListContainer
        objectName: "folderListContainer"
        Layout.fillWidth: true
        Layout.fillHeight: true
        clip: true

        MouseArea {
            id: folderListRightClickArea
            anchors.fill: parent
            z: 0
            acceptedButtons: Qt.RightButton
            onClicked: (mouse) => {
                treeRoot.openContextMenuAtListPoint(mouse.x, mouse.y)
            }
        }

        ListView {
            id: folderList
            objectName: "folderListView"
            anchors.fill: parent
            z: 1
            clip: true
            spacing: 0
            boundsBehavior: Flickable.StopAtBounds
            model: LibraryController.folderModel
            ScrollBar.vertical: MScrollBar { id: folderVBar }

        delegate: Rectangle {
            id: fRow
            required property int index
            required property string folderId
            required property string parentFolderId
            required property string name
            required property int depth
            required property int totalCount
            required property string folderColor
            required property bool hasChildren
            required property bool expanded
            required property bool isLastSibling
            required property int ancestorGuideMask
            required property bool isInlineDraft

            readonly property bool isInlineRenaming: !fRow.isInlineDraft
                && treeRoot.editingFolderId.length > 0
                && treeRoot.editingFolderId === fRow.folderId
            readonly property bool isEditingRow: fRow.isInlineDraft || fRow.isInlineRenaming
            readonly property int visDepth: Math.min(fRow.depth, 6)
            readonly property int arrowLeftX: treeRoot.baseLeftMargin + fRow.visDepth * treeRoot.indentStep
            readonly property bool active: !fRow.isInlineDraft
                && AppShellController.activePage === "gallery"
                && LibraryController.activeSection === "folder"
                && LibraryController.activeFolderId === fRow.folderId
            readonly property bool dropHovered: !fRow.isInlineDraft
                && OrganizeController.cardDragActive
                && OrganizeController.hoveredDropFolderId === fRow.folderId

            width: folderList.width - (folderVBar.visible ? 8 : 0)
            height: 30
            radius: Theme.radiusSm
            color: fRow.dropHovered
                ? Theme.selectionFill
                : (fRow.active ? Theme.bgActive : ((rowHover.hovered && !fRow.isEditingRow) ? Theme.bgHover : "transparent"))
            border.width: fRow.dropHovered ? 1 : 0
            border.color: Theme.accent

            HoverHandler {
                id: rowHover
            }

            // 层级引导连线（祖先竖线 + 当前节点 L/T 折线 + 已展开父节点下延短线，整数像素无断缝）
            Repeater {
                model: Math.max(0, fRow.visDepth - 1)
                delegate: Rectangle {
                    required property int index
                    visible: (fRow.ancestorGuideMask & (1 << index)) !== 0
                    x: treeRoot.baseLeftMargin + index * treeRoot.indentStep + Math.floor(treeRoot.arrowSlotWidth / 2)
                    y: 0
                    width: 1
                    height: fRow.height
                    color: Theme.borderSubtle
                }
            }

            Rectangle {
                visible: fRow.visDepth > 0
                x: treeRoot.baseLeftMargin + (fRow.visDepth - 1) * treeRoot.indentStep + Math.floor(treeRoot.arrowSlotWidth / 2)
                y: 0
                width: 1
                height: fRow.isLastSibling ? Math.floor(fRow.height / 2) : fRow.height
                color: Theme.borderSubtle
            }

            Rectangle {
                visible: fRow.visDepth > 0
                x: treeRoot.baseLeftMargin + (fRow.visDepth - 1) * treeRoot.indentStep + Math.floor(treeRoot.arrowSlotWidth / 2)
                y: Math.floor(fRow.height / 2)
                width: fRow.hasChildren ? 8 : 14
                height: 1
                color: Theme.borderSubtle
            }

            Rectangle {
                visible: fRow.expanded && fRow.hasChildren
                x: fRow.arrowLeftX + Math.floor(treeRoot.arrowSlotWidth / 2)
                y: fRow.height - 6
                width: 1
                height: 6
                color: Theme.borderSubtle
            }

            MouseArea {
                id: fMouse
                visible: !fRow.isEditingRow
                anchors.fill: parent
                anchors.leftMargin: fRow.arrowLeftX + treeRoot.arrowSlotWidth
                acceptedButtons: Qt.LeftButton | Qt.RightButton
                cursorShape: Qt.PointingHandCursor
                onClicked: (mouse) => {
                    if (treeRoot.editingFolderId.length > 0 && treeRoot.editingFolderId !== fRow.folderId) {
                        treeRoot.editingFolderId = ""
                    }
                    if (mouse.button === Qt.RightButton) {
                        treeRoot.openContextMenuAt(
                            fMouse,
                            mouse.x,
                            mouse.y,
                            fRow.folderId,
                            fRow.parentFolderId,
                            fRow.name,
                            fRow.folderColor,
                            fRow.hasChildren,
                            fRow.expanded
                        )
                        return
                    }
                    AppShellController.activePage = "gallery"
                    LibraryController.selectSection("folder", fRow.folderId)
                    treeRoot.folderSelected(fRow.folderId)
                }
                onDoubleClicked: (mouse) => {
                    if (mouse.button === Qt.LeftButton && fRow.hasChildren) {
                        LibraryController.toggleFolderExpanded(fRow.folderId)
                    }
                }
            }

            RowLayout {
                anchors.fill: parent
                anchors.leftMargin: fRow.arrowLeftX
                anchors.rightMargin: 6
                spacing: 5

                // 左边展开指示箭头（比文件夹文字小约 10%，整数像素 11px）
                Item {
                    Layout.alignment: Qt.AlignVCenter
                    implicitWidth: treeRoot.arrowSlotWidth
                    implicitHeight: 22

                    MIcon {
                        anchors.centerIn: parent
                        visible: fRow.hasChildren
                        name: fRow.expanded ? "chevron-down" : "chevron-right"
                        size: treeRoot.arrowIconSize
                        color: arrowMouse.containsMouse ? Theme.textPrimary : Theme.textSecondary
                    }

                    MouseArea {
                        id: arrowMouse
                        anchors.fill: parent
                        visible: fRow.hasChildren && !fRow.isEditingRow
                        acceptedButtons: Qt.LeftButton | Qt.RightButton
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: (mouse) => {
                            if (mouse.button === Qt.RightButton) {
                                treeRoot.openContextMenuAt(
                                    arrowMouse,
                                    mouse.x,
                                    mouse.y,
                                    fRow.folderId,
                                    fRow.parentFolderId,
                                    fRow.name,
                                    fRow.folderColor,
                                    fRow.hasChildren,
                                    fRow.expanded
                                )
                                return
                            }
                            LibraryController.toggleFolderExpanded(fRow.folderId)
                        }
                    }
                }

                // 统一 16px SVG 文件夹图标（4K 150% 下 1:1 映射 24×24 物理像素）
                MIcon {
                    Layout.alignment: Qt.AlignVCenter
                    Layout.preferredWidth: 16
                    Layout.preferredHeight: 16
                    name: fRow.expanded ? "folder-open" : "folder"
                    size: 16
                    color: fRow.folderColor.length > 0
                        ? fRow.folderColor
                        : ((fRow.active || fRow.isEditingRow) ? Theme.textPrimary : Theme.textSecondary)
                }

                // 正常文件夹名称
                MText {
                    visible: !fRow.isEditingRow
                    Layout.fillWidth: true
                    Layout.alignment: Qt.AlignVCenter
                    text: fRow.name
                    color: (fRow.active || fRow.dropHovered) ? Theme.textPrimary : Theme.textBody
                    fontSize: Theme.fontSizeMd
                    fontWeight: (fRow.active || fRow.dropHovered) ? Theme.weightEmphasis : Theme.weightRegular
                    elideRight: true
                }

                // 就地内联重命名输入框（F2 或右键「重命名」直接在原名称处切换编辑，不再弹窗）
                Rectangle {
                    id: renameBox
                    objectName: fRow.isInlineRenaming ? "folderInlineRenameBox" : ""
                    visible: fRow.isInlineRenaming
                    Layout.fillWidth: true
                    Layout.alignment: Qt.AlignVCenter
                    implicitHeight: 24
                    radius: Theme.radiusXs
                    color: Theme.bgElevated
                    border.width: 1
                    border.color: Theme.accent
                    property bool omniBarFocusContainer: true

                    TextInput {
                        id: renameInput
                        objectName: fRow.isInlineRenaming ? "folderInlineRenameInput" : ""
                        anchors.fill: parent
                        anchors.leftMargin: 6
                        anchors.rightMargin: 6
                        verticalAlignment: TextInput.AlignVCenter
                        selectByMouse: true
                        color: Theme.textBody
                        selectionColor: Theme.textSelectionBg
                        selectedTextColor: Theme.textSelectionFg
                        font.family: Theme.fontFamily
                        font.pixelSize: Theme.fontSizeMd
                        font.variableAxes: Theme.fontAxesRegular
                        clip: true

                        property bool done: false
                        property bool focusArmed: false
                        property int focusRetryCount: 0

                        function startEditing(): void {
                            renameInput.done = false
                            renameInput.focusArmed = false
                            renameInput.focusRetryCount = 0
                            renameInput.text = fRow.name
                            focusRenameTimer.restart()
                        }

                        function commitRename(): void {
                            if (renameInput.done) return
                            renameInput.done = true
                            const nextName = renameInput.text.trim()
                            const fid = fRow.folderId
                            const oldName = fRow.name
                            treeRoot.editingFolderId = ""
                            if (nextName.length > 0 && nextName !== oldName) {
                                OrganizeController.renameFolder(fid, nextName)
                            }
                        }

                        function cancelRename(): void {
                            if (renameInput.done) return
                            renameInput.done = true
                            treeRoot.editingFolderId = ""
                        }

                        Keys.onReturnPressed: renameInput.commitRename()
                        Keys.onEnterPressed: renameInput.commitRename()
                        Keys.onEscapePressed: renameInput.cancelRename()

                        onActiveFocusChanged: {
                            if (activeFocus) {
                                renameInput.focusArmed = true
                            } else if (renameInput.focusArmed && !renameInput.done && fRow.isInlineRenaming) {
                                renameInput.commitRename()
                            }
                        }
                    }

                    Timer {
                        id: focusRenameTimer
                        interval: 25
                        repeat: false
                        onTriggered: {
                            if (!fRow.isInlineRenaming || renameInput.done) return
                            folderList.positionViewAtIndex(fRow.index, ListView.Contain)
                            renameInput.forceActiveFocus()
                            renameInput.selectAll()
                            if (!renameInput.activeFocus && renameInput.focusRetryCount < 6) {
                                renameInput.focusRetryCount += 1
                                focusRenameTimer.restart()
                            }
                        }
                    }

                    Connections {
                        target: fRow
                        function onIsInlineRenamingChanged(): void {
                            if (fRow.isInlineRenaming) {
                                renameInput.startEditing()
                            }
                        }
                    }

                    Component.onCompleted: {
                        if (fRow.isInlineRenaming) {
                            renameInput.startEditing()
                        }
                    }
                }

                // 就地新建文件夹内联重命名输入框（默认半透明「新建文件夹」，回车即用默认名或用户输入）
                Rectangle {
                    id: draftBox
                    visible: fRow.isInlineDraft
                    Layout.fillWidth: true
                    Layout.alignment: Qt.AlignVCenter
                    implicitHeight: 24
                    radius: Theme.radiusXs
                    color: Theme.bgElevated
                    border.width: 1
                    border.color: Theme.accent
                    property bool omniBarFocusContainer: true

                    TextInput {
                        id: draftInput
                        anchors.fill: parent
                        anchors.leftMargin: 6
                        anchors.rightMargin: 6
                        verticalAlignment: TextInput.AlignVCenter
                        selectByMouse: true
                        color: Theme.textBody
                        selectionColor: Theme.textSelectionBg
                        selectedTextColor: Theme.textSelectionFg
                        font.family: Theme.fontFamily
                        font.pixelSize: Theme.fontSizeMd
                        font.variableAxes: Theme.fontAxesRegular
                        clip: true

                        property bool done: false
                        property bool focusArmed: false
                        property int focusRetryCount: 0

                        function commitDraft(): void {
                            if (draftInput.done) return
                            draftInput.done = true
                            const typed = draftInput.text.trim()
                            const finalName = typed.length > 0 ? typed : "新建文件夹"
                            const pid = fRow.parentFolderId
                            LibraryController.cancelInlineCreateFolder()
                            OrganizeController.createFolder(pid, finalName)
                        }

                        function cancelDraft(): void {
                            if (draftInput.done) return
                            draftInput.done = true
                            LibraryController.cancelInlineCreateFolder()
                        }

                        Keys.onReturnPressed: draftInput.commitDraft()
                        Keys.onEnterPressed: draftInput.commitDraft()
                        Keys.onEscapePressed: draftInput.cancelDraft()

                        onActiveFocusChanged: {
                            if (activeFocus) {
                                draftInput.focusArmed = true
                            } else if (draftInput.focusArmed && !draftInput.done && fRow.isInlineDraft) {
                                if (draftInput.text.trim().length > 0) {
                                    draftInput.commitDraft()
                                } else {
                                    draftInput.cancelDraft()
                                }
                            }
                        }

                        MText {
                            anchors.fill: parent
                            verticalAlignment: Qt.AlignVCenter
                            visible: draftInput.text.length === 0
                            text: "新建文件夹"
                            color: Theme.textMuted
                            fontSize: Theme.fontSizeXs
                            fontWeight: Theme.weightRegular
                            elideRight: true
                        }
                    }

                    Timer {
                        id: focusDraftTimer
                        interval: 35
                        repeat: false
                        onTriggered: {
                            if (!fRow.isInlineDraft || draftInput.done) return
                            folderList.positionViewAtIndex(fRow.index, ListView.Contain)
                            draftInput.forceActiveFocus()
                            if (!draftInput.activeFocus && draftInput.focusRetryCount < 6) {
                                draftInput.focusRetryCount += 1
                                focusDraftTimer.restart()
                            }
                        }
                    }

                    Component.onCompleted: {
                        if (fRow.isInlineDraft) {
                            focusDraftTimer.start()
                        }
                    }
                }

                MText {
                    visible: !fRow.isEditingRow
                    Layout.alignment: Qt.AlignVCenter
                    text: fRow.dropHovered ? "+ 归类" : String(fRow.totalCount)
                    color: fRow.dropHovered ? Theme.accent : Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    fontWeight: fRow.dropHovered ? Theme.weightEmphasis : Theme.weightRegular
                }
            }
        }

            MText {
                anchors.centerIn: parent
                visible: folderList.count === 0
                text: "暂无文件夹"
                color: Theme.textMuted
                fontSize: Theme.fontSizeXs
                fontWeight: Theme.weightRegular
            }
        }
    }
}
