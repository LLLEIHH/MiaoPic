pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Dialogs
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: treeRoot

    signal requestCustomFolderColor(string folderId, string folderName, string currentColor)
    signal folderSelected(string folderId)

    property string editingFolderId: ""
    property string pendingMenuAction: ""
    property string pendingTargetId: ""
    property string pendingTargetName: ""

    readonly property int indentStep: 16
    readonly property int baseLeftMargin: 6
    readonly property int arrowSlotWidth: 16
    readonly property int arrowIconSize: 12

    // 共享单内联编辑器模板（按需由正在编辑的唯一目录行加载，零闲置 TextInput / Timer）
    Component {
        id: sharedInlineEditorComp

        Rectangle {
            id: editorBox
            property bool isRenameMode: false
            property int rowIndex: -1
            property string targetFolderId: ""
            property string targetParentFolderId: ""
            property string initialName: ""
            property bool omniBarFocusContainer: true
            // 仅当树层仍处于本次编辑会话时才允许失焦自动提交，防止 Esc 取消卸载 Loader 时失焦误提交
            readonly property bool stillEditing: editorBox.isRenameMode
                ? (treeRoot.editingFolderId === editorBox.targetFolderId)
                : LibraryController.inlineFolderCreateActive

            objectName: editorBox.isRenameMode ? "folderInlineRenameBox" : ""
            implicitHeight: 24; radius: Theme.radiusXs; color: Theme.bgElevated
            border.width: 1; border.color: Theme.accent

            function startEditor(renameMode: bool, idx: int, fid: string, pid: string, initName: string): void {
                editorBox.isRenameMode = renameMode
                editorBox.rowIndex = idx
                editorBox.targetFolderId = fid
                editorBox.targetParentFolderId = pid
                editorBox.initialName = initName
                editorInput.done = false
                editorInput.focusArmed = false
                editorInput.focusRetryCount = 0
                editorInput.text = renameMode ? initName : ""
                focusEditorTimer.restart()
            }

            TextInput {
                id: editorInput
                objectName: editorBox.isRenameMode ? "folderInlineRenameInput" : ""
                anchors { fill: parent; leftMargin: 6; rightMargin: 6 }
                verticalAlignment: TextInput.AlignVCenter
                selectByMouse: true
                color: Theme.textBody; selectionColor: Theme.textSelectionBg; selectedTextColor: Theme.textSelectionFg
                font.family: Theme.fontFamily; font.pixelSize: Theme.fontSizeMd; font.weight: Theme.weightRegular; font.hintingPreference: Font.PreferNoHinting
                clip: true

                property bool done: false
                property bool focusArmed: false
                property int focusRetryCount: 0

                function commitEdit(): void {
                    if (editorInput.done) return
                    editorInput.done = true
                    const typed = editorInput.text.trim()
                    if (editorBox.isRenameMode) {
                        const fid = editorBox.targetFolderId, oldName = editorBox.initialName
                        treeRoot.editingFolderId = ""
                        if (typed.length > 0 && typed !== oldName) OrganizeController.renameFolder(fid, typed)
                    } else {
                        const pid = editorBox.targetParentFolderId
                        LibraryController.cancelInlineCreateFolder()
                        OrganizeController.createFolder(pid, typed.length > 0 ? typed : "新建文件夹")
                    }
                }

                function cancelEdit(): void {
                    if (editorInput.done) return
                    editorInput.done = true
                    if (editorBox.isRenameMode) treeRoot.editingFolderId = ""
                    else LibraryController.cancelInlineCreateFolder()
                }

                Keys.onReturnPressed: editorInput.commitEdit()
                Keys.onEnterPressed: editorInput.commitEdit()
                Keys.onEscapePressed: editorInput.cancelEdit()

                onActiveFocusChanged: {
                    if (activeFocus) {
                        editorInput.focusArmed = true
                    } else if (editorInput.focusArmed && !editorInput.done && editorBox.stillEditing) {
                        if (editorBox.isRenameMode || editorInput.text.trim().length > 0) editorInput.commitEdit()
                        else editorInput.cancelEdit()
                    }
                }

                MText {
                    anchors.fill: parent
                    visible: !editorBox.isRenameMode && editorInput.text.length === 0
                    text: "新建文件夹"; color: Theme.textMuted; fontSize: Theme.fontSizeXs; elideRight: true
                }
            }

            Timer {
                id: focusEditorTimer
                interval: editorBox.isRenameMode ? 25 : 35
                repeat: false
                onTriggered: {
                    if (editorInput.done) return
                    folderList.positionViewAtIndex(editorBox.rowIndex, ListView.Contain)
                    editorInput.forceActiveFocus()
                    if (editorBox.isRenameMode) editorInput.selectAll()
                    if (!editorInput.activeFocus && editorInput.focusRetryCount < 6) {
                        editorInput.focusRetryCount += 1
                        focusEditorTimer.restart()
                    }
                }
            }
        }
    }

    function findVisibleRowIndex(folderId: string): int {
        if (!folderId || folderId.length === 0) return -1
        for (let i = 0; i < folderList.count; ++i) if (LibraryController.folderIdAtVisibleRow(i) === folderId) return i
        return -1
    }

    function beginInlineRename(folderId: string): bool {
        if (!folderId || folderId.length === 0 || LibraryController.readOnly) return false
        if (LibraryController.inlineFolderCreateActive) LibraryController.cancelInlineCreateFolder()
        const idx = treeRoot.findVisibleRowIndex(folderId)
        if (idx >= 0) folderList.positionViewAtIndex(idx, ListView.Contain)
        treeRoot.editingFolderId = ""
        treeRoot.editingFolderId = folderId
        return true
    }

    function cancelInlineRename(): void { treeRoot.editingFolderId = "" }

    function syncDragHover(): void {
        if (!OrganizeController.cardDragActive || TransferController.externalDragActive) return
        if (!folderList.visible || !treeRoot.visible || folderList.width <= 0 || folderList.height <= 0) {
            OrganizeController.setHoveredDropFolder("")
            return
        }
        const pt = folderList.mapFromItem(null, OrganizeController.cardDragSceneX, OrganizeController.cardDragSceneY)
        if (pt.x < 0 || pt.y < 0 || pt.x > folderList.width || pt.y > folderList.height) { OrganizeController.setHoveredDropFolder(""); return }
        const idx = folderList.indexAt(pt.x, pt.y + folderList.contentY)
        OrganizeController.setHoveredDropFolder(idx >= 0 ? LibraryController.folderIdAtVisibleRow(idx) : "")
    }

    function scheduleMenuAction(action: string, folderId: string, folderName: string): void {
        treeRoot.pendingMenuAction = action
        treeRoot.pendingTargetId = folderId
        treeRoot.pendingTargetName = folderName
        pendingMenuTimer.restart()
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
                    folderListContainer, posX, posY,
                    String(info.folderId), String(info.parentFolderId || ""), String(info.name),
                    String(info.color || ""), Boolean(info.hasChildren), Boolean(info.expanded)
                )
                return
            }
        }
        treeRoot.openContextMenuAt(folderListContainer, posX, posY, "", "", "", "", false, false)
    }

    Connections {
        target: OrganizeController
        function onCardDragChanged(): void { treeRoot.syncDragHover() }
    }

    Connections {
        target: LibraryController
        function onInlineFolderCreateChanged(): void {
            if (!LibraryController.inlineFolderCreateActive) return
            Qt.callLater(() => {
                const idx = LibraryController.inlineDraftRowIndex()
                if (idx >= 0) folderList.positionViewAtIndex(idx, ListView.Contain)
            })
        }
    }

    Timer {
        id: pendingMenuTimer
        interval: 45
        repeat: false
        onTriggered: {
            const act = treeRoot.pendingMenuAction, fid = treeRoot.pendingTargetId, fname = treeRoot.pendingTargetName
            treeRoot.pendingMenuAction = ""
            if (act === "createFolder") LibraryController.beginInlineCreateFolder(fid)
            else if (act === "dissolveFolder") OrganizeController.requestDissolveFolder(fid)
            else if (act === "deleteFolderWithAssets") OrganizeController.requestDeleteFolderWithAssets(fid)
            else if (act === "renameFolder") treeRoot.beginInlineRename(fid)
            else if (act === "exportFolder") { folderExportDirDialog.targetFolderId = fid; folderExportDirDialog.targetFolderName = fname; folderExportDirDialog.open() }
            else if (act === "exportFolderPack") {
                folderExportPackDialog.targetFolderId = fid
                folderExportPackDialog.targetFolderName = fname
                const suggested = OrganizeController.suggestedPackSaveUrl(fname)
                if (suggested.toString().length > 0) folderExportPackDialog.selectedFile = suggested
                folderExportPackDialog.open()
            }
            else if (act === "importPack") {
                folderImportPackDialog.targetParentId = fid
                folderImportPackDialog.targetParentName = fname
                folderImportPackDialog.open()
            }
            else if (act === "importFolder") { folderImportDirDialog.targetParentId = fid; folderImportDirDialog.targetParentName = fname; folderImportDirDialog.open() }
            else if (act === "importFiles") { folderImportFilesDialog.targetFolderId = fid; folderImportFilesDialog.targetFolderName = fname; folderImportFilesDialog.open() }
        }
    }

    FolderDialog {
        id: folderExportDirDialog
        objectName: "folderExportDirDialog"
        property string targetFolderId: ""
        property string targetFolderName: ""
        title: targetFolderName.length > 0 ? ("选择「" + targetFolderName + "」的导出目标目录") : "选择文件夹导出目标目录"
        onAccepted: if (targetFolderId.length > 0) OrganizeController.exportFolder(targetFolderId, selectedFolder.toString())
    }

    FileDialog {
        id: folderExportPackDialog
        objectName: "folderExportPackDialog"
        property string targetFolderId: ""
        property string targetFolderName: ""
        title: targetFolderName.length > 0 ? ("导出「" + targetFolderName + "」为素材包 (.miaopack)") : "导出文件夹为素材包 (.miaopack)"
        fileMode: FileDialog.SaveFile
        defaultSuffix: "miaopack"
        nameFilters: ["MiaoPic 素材包 (*.miaopack)", "所有文件 (*)"]
        onAccepted: if (targetFolderId.length > 0) OrganizeController.exportFolderToPack(targetFolderId, selectedFile.toString(), targetFolderName)
    }

    FileDialog {
        id: folderImportPackDialog
        objectName: "folderImportPackDialog"
        property string targetParentId: ""
        property string targetParentName: ""
        title: targetParentName.length > 0 ? ("导入素材包到「" + targetParentName + "」") : "导入素材包到根目录"
        fileMode: FileDialog.OpenFile
        nameFilters: ["MiaoPic 素材包 (*.miaopack)", "所有文件 (*)"]
        onAccepted: ImportController.importMiaoPack(selectedFile.toString(), targetParentId)
    }

    FolderDialog {
        id: folderImportDirDialog
        objectName: "folderImportDirDialog"
        property string targetParentId: ""
        property string targetParentName: ""
        title: targetParentName.length > 0 ? ("导入文件夹到「" + targetParentName + "」") : "导入文件夹到根目录"
        onAccepted: ImportController.importFolderAt(selectedFolder.toString(), targetParentId)
    }

    FileDialog {
        id: folderImportFilesDialog
        property string targetFolderId: ""
        property string targetFolderName: ""
        title: targetFolderName.length > 0 ? ("导入素材图到「" + targetFolderName + "」") : "选择要导入的素材图"
        fileMode: FileDialog.OpenFiles
        nameFilters: [
            "全部支持图像与设计/工程格式 (*.png *.apng *.jpg *.jpeg *.uhdr *.webp *.gif *.bmp *.ico *.qoi *.tiff *.tif *.svg *.psd *.psb *.pdf *.ai *.eps *.sketch *.fig *.afdesign *.afphoto *.afpub *.blend *.c4d *.kra *.ora *.exr *.hdr *.pic *.rgbe *.jxr *.wdp *.hdp *.avif *.heic *.heif *.hif *.jxl *.dng *.cr2 *.cr3 *.nef *.nrw *.arw *.raf *.orf *.rw2 *.pef *.srw *.3fr *.iiq *.raw)",
            "设计矢量与工程包 (*.psd *.psb *.pdf *.ai *.eps *.svg *.sketch *.fig *.afdesign *.afphoto *.afpub *.blend *.c4d *.kra *.ora)",
            "HDR 与相机 RAW (*.exr *.hdr *.pic *.rgbe *.jxr *.wdp *.hdp *.avif *.heic *.heif *.hif *.jxl *.uhdr *.tif *.tiff *.png *.dng *.cr2 *.cr3 *.nef *.arw *.raf *.orf *.rw2 *.pef *.raw)",
            "所有文件 (*)"
        ]
        onAccepted: if (selectedFiles && selectedFiles.length > 0) ImportController.importUrls(selectedFiles, "", targetFolderId)
    }

    // 文件夹列表右键菜单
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
        readonly property bool canWrite: LibraryController.libraryOpen && !LibraryController.readOnly

        MContextMenuItem { enabled: false; text: folderContextMenu.isOnFolder ? ("当前目录：「" + folderContextMenu.targetFolderName + "」") : "当前目录：根目录" }
        MContextSeparator {}
        MContextMenuItem {
            objectName: "ctxCreateSiblingFolderItem"
            enabled: folderContextMenu.canWrite
            leadingIconName: "folder-plus"
            text: folderContextMenu.isOnFolder ? "新建同级文件夹" : "新建文件夹"
            onTriggered: treeRoot.scheduleMenuAction("createFolder", folderContextMenu.isOnFolder ? folderContextMenu.targetParentFolderId : "", folderContextMenu.targetFolderName)
        }
        MContextMenuItem {
            objectName: "ctxCreateFolderItem"
            visible: folderContextMenu.isOnFolder; enabled: folderContextMenu.canWrite
            text: "新建子文件夹"
            onTriggered: treeRoot.scheduleMenuAction("createFolder", folderContextMenu.targetFolderId, folderContextMenu.targetFolderName)
        }
        MContextMenuItem {
            objectName: "ctxDissolveFolderItem"
            visible: folderContextMenu.isOnFolder; danger: true; enabled: folderContextMenu.canWrite
            leadingIconName: "ungroup"
            text: "解散文件夹"
            onTriggered: treeRoot.scheduleMenuAction("dissolveFolder", folderContextMenu.targetFolderId, folderContextMenu.targetFolderName)
        }
        MContextSeparator {}
        MContextMenuItem {
            objectName: "ctxImportFolderItem"
            visible: !folderContextMenu.isOnFolder; enabled: folderContextMenu.canWrite && !ImportController.importing
            leadingIconName: "import"
            text: "导入文件夹"
            onTriggered: treeRoot.scheduleMenuAction("importFolder", "", "")
        }
        MContextMenuItem {
            objectName: "ctxImportFilesItem"
            enabled: folderContextMenu.canWrite && !ImportController.importing
            leadingIconName: folderContextMenu.isOnFolder ? "import" : ""
            text: "导入素材图"
            onTriggered: treeRoot.scheduleMenuAction("importFiles", folderContextMenu.targetFolderId, folderContextMenu.targetFolderName)
        }
        MContextMenuItem {
            objectName: "ctxImportPackItem"
            enabled: folderContextMenu.canWrite && !ImportController.importing
            leadingIconName: "package"
            text: folderContextMenu.isOnFolder ? "导入素材包 (子文件夹)..." : "导入素材包..."
            onTriggered: treeRoot.scheduleMenuAction("importPack", folderContextMenu.targetFolderId, folderContextMenu.targetFolderName)
        }
        MContextMenuItem {
            objectName: "ctxExportFolderItem"
            visible: folderContextMenu.isOnFolder; enabled: LibraryController.libraryOpen
            leadingIconName: "export"
            text: "导出文件夹..."
            onTriggered: treeRoot.scheduleMenuAction("exportFolder", folderContextMenu.targetFolderId, folderContextMenu.targetFolderName)
        }
        MContextMenuItem {
            objectName: "ctxExportFolderPackItem"
            visible: folderContextMenu.isOnFolder; enabled: LibraryController.libraryOpen && !OrganizeController.exporting
            leadingIconName: "package"
            text: "导出为素材包..."
            onTriggered: treeRoot.scheduleMenuAction("exportFolderPack", folderContextMenu.targetFolderId, folderContextMenu.targetFolderName)
        }
        MContextMenuItem {
            objectName: "ctxRenameFolderItem"
            visible: folderContextMenu.isOnFolder; enabled: folderContextMenu.canWrite
            leadingIconName: "edit"
            text: "重命名"
            onTriggered: treeRoot.scheduleMenuAction("renameFolder", folderContextMenu.targetFolderId, folderContextMenu.targetFolderName)
        }
        MContextMenuItem {
            objectName: "ctxMoveFolderToRootItem"
            visible: folderContextMenu.isOnFolder && folderContextMenu.targetParentFolderId.length > 0
            enabled: folderContextMenu.canWrite
            leadingIconName: "folder-open"
            text: "移至根层级"
            onTriggered: OrganizeController.moveFolder(folderContextMenu.targetFolderId, "")
        }
        MContextSeparator { visible: folderContextMenu.isOnFolder }
        FolderColorMenuRow {
            visible: folderContextMenu.isOnFolder
            writable: folderContextMenu.canWrite
            currentColor: folderContextMenu.targetFolderColor
            onColorSelected: (hex) => { folderContextMenu.close(); OrganizeController.setFolderColor(folderContextMenu.targetFolderId, hex) }
            onCustomColorRequested: {
                const fid = folderContextMenu.targetFolderId, fname = folderContextMenu.targetFolderName, fcol = folderContextMenu.targetFolderColor
                folderContextMenu.close()
                if (fid.length > 0) treeRoot.requestCustomFolderColor(fid, fname, fcol)
            }
        }
        MContextSeparator { visible: folderContextMenu.isOnFolder }
        MContextMenuItem {
            objectName: "ctxDeleteFolderKeepItem"
            visible: folderContextMenu.isOnFolder; enabled: folderContextMenu.canWrite
            leadingIconName: "trash"
            text: "删除文件夹(保留素材)"
            onTriggered: OrganizeController.deleteFolder(folderContextMenu.targetFolderId)
        }
        MContextMenuItem {
            objectName: "ctxDeleteFolderWithAssetsItem"
            visible: folderContextMenu.isOnFolder; danger: true; enabled: folderContextMenu.canWrite
            text: "删除文件夹(删除素材)"
            onTriggered: treeRoot.scheduleMenuAction("deleteFolderWithAssets", folderContextMenu.targetFolderId, folderContextMenu.targetFolderName)
        }
    }

    Layout.fillWidth: true; Layout.fillHeight: true; Layout.minimumHeight: 96
    spacing: 2

    Item {
        id: folderHeaderRow
        Layout.fillWidth: true; Layout.leftMargin: 6; Layout.rightMargin: 6; Layout.preferredHeight: 24

        MouseArea {
            anchors.fill: parent; acceptedButtons: Qt.RightButton
            onClicked: (m) => treeRoot.openContextMenuAt(folderHeaderRow, m.x, m.y, "", "", "", "", false, false)
        }

        RowLayout {
            anchors.fill: parent; spacing: 6
            MText { Layout.fillWidth: true; Layout.minimumWidth: 0; Layout.alignment: Qt.AlignVCenter; text: "文件夹"; color: Theme.textMuted; fontSize: Theme.fontSizeXs; fontWeight: Theme.weightEmphasis; elideRight: true }
            MText { visible: LibraryController.totalFolderCount > 0; Layout.alignment: Qt.AlignVCenter; text: String(LibraryController.totalFolderCount); color: Theme.textMuted; fontSize: Theme.fontSizeXs; fontFamily: Theme.fontMono }
            MIconButton {
                id: createFolderBtn
                objectName: "createFolderPlusBtn"
                visible: !LibraryController.readOnly; enabled: LibraryController.libraryOpen
                Layout.preferredWidth: 22; Layout.preferredHeight: 22; Layout.minimumWidth: 22; Layout.minimumHeight: 22; Layout.alignment: Qt.AlignVCenter
                iconText: "+"; tooltipText: "新建根文件夹"; buttonSize: 22; circular: true
                onClicked: LibraryController.beginInlineCreateFolder("")
            }
        }
    }

    // 容器包裹 ListView：避免右键 MouseArea 落入 Flickable contentItem 导致空白区点不到
    Item {
        id: folderListContainer
        objectName: "folderListContainer"
        Layout.fillWidth: true; Layout.fillHeight: true; clip: true

        MouseArea {
            anchors.fill: parent; z: 0; acceptedButtons: Qt.RightButton
            onClicked: (m) => treeRoot.openContextMenuAtListPoint(m.x, m.y)
        }

        ListView {
            id: folderList
            objectName: "folderListView"
            anchors.fill: parent; z: 1; clip: true; spacing: 0
            boundsBehavior: Flickable.StopAtBounds
            model: LibraryController.folderModel
            ScrollBar.vertical: MScrollBar { id: folderVBar; z: 10 }
            Component.onCompleted: folderList.contentItem.z = 2

            MouseArea {
                anchors { fill: parent; rightMargin: folderVBar.visible ? 8 : 0 }
                z: 1
                acceptedButtons: Qt.LeftButton
                onPressed: AppShellController.startWindowMove()
            }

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

                readonly property bool isInlineRenaming: !fRow.isInlineDraft && treeRoot.editingFolderId.length > 0 && treeRoot.editingFolderId === fRow.folderId
                readonly property bool isEditingRow: fRow.isInlineDraft || fRow.isInlineRenaming
                readonly property int visDepth: Math.min(fRow.depth, 6)
                readonly property int arrowLeftX: treeRoot.baseLeftMargin + fRow.visDepth * treeRoot.indentStep
                readonly property int guideMidX: treeRoot.baseLeftMargin + (fRow.visDepth - 1) * treeRoot.indentStep + Math.floor(treeRoot.arrowSlotWidth / 2)
                readonly property bool active: !fRow.isInlineDraft && AppShellController.activePage === "gallery"
                    && LibraryController.activeSection === "folder" && LibraryController.activeFolderId === fRow.folderId
                readonly property bool dropHovered: !fRow.isInlineDraft && OrganizeController.cardDragActive && OrganizeController.hoveredDropFolderId === fRow.folderId

                function openRowMenu(anchor: Item, mx: real, my: real): void {
                    treeRoot.openContextMenuAt(anchor, mx, my, fRow.folderId, fRow.parentFolderId, fRow.name, fRow.folderColor, fRow.hasChildren, fRow.expanded)
                }

                width: folderList.width - (folderVBar.visible ? 8 : 0)
                height: 30; radius: Theme.radiusSm
                color: fRow.dropHovered ? Theme.selectionFill
                    : (fRow.active ? Theme.bgActive : ((rowHover.hovered && !fRow.isEditingRow) ? Theme.bgHover : "transparent"))
                border.width: fRow.dropHovered ? 1 : 0; border.color: Theme.accent
                Behavior on color { ColorAnimation { duration: Theme.animMicro } }

                HoverHandler { id: rowHover }

                DropArea {
                    anchors.fill: parent
                    enabled: !fRow.isInlineDraft && !LibraryController.readOnly
                    keys: ["application/x-miaopic-asset-ids"]
                    onEntered: (drag) => {
                        if (!TransferController.externalDragActive) { drag.accepted = false; return }
                        const listPt = fRow.mapToItem(folderList, drag.x, drag.y)
                        if (listPt.x < 0 || listPt.y < 0 || listPt.x > folderList.width || listPt.y > folderList.height) {
                            drag.accepted = false
                            return
                        }
                        OrganizeController.setHoveredDropFolder(fRow.folderId)
                        drag.accept(Qt.CopyAction)
                    }
                    onExited: {
                        if (OrganizeController.hoveredDropFolderId === fRow.folderId)
                            OrganizeController.setHoveredDropFolder("")
                    }
                    onDropped: (drop) => {
                        if (!TransferController.externalDragActive) { drop.accepted = false; return }
                        const ids = TransferController.activeDragAssetIds
                        OrganizeController.setHoveredDropFolder("")
                        if (ids && ids.length > 0) {
                            TransferController.markInternalDropHandled()
                            OrganizeController.assignFolders(ids, [fRow.folderId], "add")
                        }
                        drop.accept(Qt.CopyAction)
                    }
                }

                // 层级引导连线
                Repeater {
                    model: Math.max(0, fRow.visDepth - 1)
                    delegate: Rectangle {
                        required property int index
                        visible: (fRow.ancestorGuideMask & (1 << index)) !== 0
                        x: treeRoot.baseLeftMargin + index * treeRoot.indentStep + Math.floor(treeRoot.arrowSlotWidth / 2)
                        y: 0; width: 1; height: fRow.height; color: Theme.borderSubtle
                    }
                }
                Rectangle { visible: fRow.visDepth > 0; x: fRow.guideMidX; y: 0; width: 1; height: fRow.isLastSibling ? Math.floor(fRow.height / 2) : fRow.height; color: Theme.borderSubtle }
                Rectangle { visible: fRow.visDepth > 0; x: fRow.guideMidX; y: Math.floor(fRow.height / 2); width: fRow.hasChildren ? 8 : 14; height: 1; color: Theme.borderSubtle }
                Rectangle { visible: fRow.expanded && fRow.hasChildren; x: fRow.arrowLeftX + Math.floor(treeRoot.arrowSlotWidth / 2); y: fRow.height - 6; width: 1; height: 6; color: Theme.borderSubtle }

                MouseArea {
                    id: fMouse
                    visible: !fRow.isEditingRow
                    anchors { fill: parent; leftMargin: fRow.arrowLeftX + treeRoot.arrowSlotWidth }
                    acceptedButtons: Qt.LeftButton | Qt.RightButton
                    cursorShape: Qt.PointingHandCursor
                    onClicked: (m) => {
                        if (treeRoot.editingFolderId.length > 0 && treeRoot.editingFolderId !== fRow.folderId) treeRoot.editingFolderId = ""
                        if (m.button === Qt.RightButton) { fRow.openRowMenu(fMouse, m.x, m.y); return }
                        AppShellController.activePage = "gallery"
                        LibraryController.selectSection("folder", fRow.folderId)
                        treeRoot.folderSelected(fRow.folderId)
                    }
                    onDoubleClicked: (m) => { if (m.button === Qt.LeftButton && fRow.hasChildren) LibraryController.toggleFolderExpanded(fRow.folderId) }
                }

                RowLayout {
                    anchors { fill: parent; leftMargin: fRow.arrowLeftX; rightMargin: 6 }
                    spacing: 5

                    Item {
                        Layout.alignment: Qt.AlignVCenter; implicitWidth: treeRoot.arrowSlotWidth; implicitHeight: 22
                        MIcon {
                            anchors.centerIn: parent; visible: fRow.hasChildren
                            name: fRow.expanded ? "chevron-down" : "chevron-right"
                            size: treeRoot.arrowIconSize
                            color: arrowMouse.containsMouse ? Theme.textPrimary : Theme.textSecondary
                        }
                        MouseArea {
                            id: arrowMouse
                            anchors.fill: parent; visible: fRow.hasChildren && !fRow.isEditingRow
                            acceptedButtons: Qt.LeftButton | Qt.RightButton; hoverEnabled: true; cursorShape: Qt.PointingHandCursor
                            onClicked: (m) => {
                                if (m.button === Qt.RightButton) fRow.openRowMenu(arrowMouse, m.x, m.y)
                                else LibraryController.toggleFolderExpanded(fRow.folderId)
                            }
                        }
                    }

                    MIcon {
                        Layout.alignment: Qt.AlignVCenter; Layout.preferredWidth: 15; Layout.preferredHeight: 15
                        name: fRow.expanded ? "folder-open" : "folder"; size: 15
                        solidTint: fRow.folderColor
                        color: fRow.folderColor.length > 0 ? fRow.folderColor : ((fRow.active || fRow.isEditingRow) ? Theme.accentText : Theme.textSecondary)
                    }

                    MText {
                        visible: !fRow.isEditingRow
                        Layout.fillWidth: true; Layout.alignment: Qt.AlignVCenter
                        text: fRow.name
                        color: (fRow.active || fRow.dropHovered) ? Theme.accentText : Theme.textBody
                        fontSize: Theme.fontSizeMd; fontWeight: (fRow.active || fRow.dropHovered) ? Theme.weightEmphasis : Theme.weightRegular
                        elideRight: true
                    }

                    // 单一按需共享内联编辑器（全树至多 1 个实例）
                    Loader {
                        visible: fRow.isEditingRow; active: fRow.isEditingRow
                        Layout.fillWidth: true; Layout.alignment: Qt.AlignVCenter; Layout.preferredHeight: 24
                        sourceComponent: sharedInlineEditorComp
                        onLoaded: if (item) item.startEditor(fRow.isInlineRenaming, fRow.index, fRow.folderId, fRow.parentFolderId, fRow.name)
                    }

                    MText {
                        visible: !fRow.isEditingRow && (fRow.dropHovered || fRow.totalCount > 0); Layout.alignment: Qt.AlignVCenter
                        text: fRow.dropHovered ? "+ 归类" : String(fRow.totalCount)
                        color: fRow.dropHovered ? Theme.accentText : Theme.textMuted
                        fontSize: Theme.fontSizeXs; fontFamily: fRow.dropHovered ? Theme.fontFamilyUI : Theme.fontMono
                        fontWeight: fRow.dropHovered ? Theme.weightEmphasis : Theme.weightRegular
                    }
                }
            }

            MText { anchors.centerIn: parent; z: 2; visible: folderList.count === 0; text: "暂无文件夹"; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
        }
    }
}
