// Main.qml — Monolith Glass 16:9 宽屏架构（48px 导轨 + 184px 常驻抽屉 + 全高穿透画廊 + 悬浮磨砂 HUD）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Window {
    id: root

    property string activeRailTab: "all"
    property string lastFocusScope: "gallery"
    property bool libraryManagerModalOpen: false
    property bool preferencesModalOpen: false
    property string preferencesModalTab: "appearance"
    property bool pluginModalOpen: false
    property bool syncModalOpen: false
    property bool importModalOpen: false
    property bool duplicateStudioOpen: false
    property bool insightsModalOpen: false
    property bool batchExportModalOpen: false
    property var batchExportAssetIds: []
    property bool trashConfirmOpen: false
    property var trashConfirmAssetIds: []
    property bool folderDeleteConfirmOpen: false
    property var folderDeletePlan: ({})
    property bool folderDissolveConfirmOpen: false
    property var folderDissolvePlan: ({})
    property bool boardLoaderWarm: false
    property bool boardSpaceHeld: false

    readonly property bool anyModalOpen: root.preferencesModalOpen || root.pluginModalOpen
        || root.syncModalOpen || root.libraryManagerModalOpen || root.importModalOpen
        || root.duplicateStudioOpen || root.insightsModalOpen || root.batchExportModalOpen
        || root.trashConfirmOpen || root.folderDeleteConfirmOpen || root.folderDissolveConfirmOpen
        || folderActionModal.open
        || folderColorPickerModal.open || indexedFolderActionModal.open
        || LibraryController.lockConflictOpen || commandPalette.open
        || pluginActionDialog.open
        || ctxOverlays.anyModalOpen

    function openBatchExport(ids: var): void {
        if (!ids || ids.length === 0) {
            AppShellController.showToast("请先选择至少 1 项素材再执行批量导出", "info")
            return
        }
        root.batchExportAssetIds = ids
        root.batchExportModalOpen = true
    }

    onClosing: ctxOverlays.closeAllPopups()

    function isEditingText(): bool {
        const focused = root.activeFocusItem
        return focused !== null && (focused instanceof TextInput || focused instanceof TextEdit)
    }

    function pageIndex(): int {
        return AppShellController.activePage === "board" ? 1 : 0
    }

    function resetAllFilters(): void {
        root.activeRailTab = "all"
        AppShellController.activePage = "gallery"
        AppShellController.hueExplorerOpen = false
        AppShellController.filterBarOpen = false
        topSearchHud.clearOmniBar()
        LibraryController.resetAllFilters()
    }

    function applyQuickRating(stars: int): void {
        if (root.pageIndex() !== 0 || LibraryController.readOnly || LibraryController.activeSection === "trash") {
            return
        }
        if (lightbox.open && lightbox.currentAssetId.length > 0) {
            OrganizeController.setRating([lightbox.currentAssetId], stars)
            return
        }
        if (galleryView.selectedAssetIds && galleryView.selectedAssetIds.length > 0) {
            OrganizeController.setRating(galleryView.selectedAssetIds, stars)
        }
    }

    function openLightboxAtSelection(): void {
        if (root.pageIndex() !== 0 || LibraryController.currentAssetCount <= 0) return
        const idx = galleryView.selectedCardIndex >= 0 ? galleryView.selectedCardIndex : 0
        lightbox.openAt(idx)
    }

    // 默认启动尺寸：4K 分辨率下 2200×1600，其他分辨率按屏幕比例等比缩放
    width: AppShellController.defaultWindowWidth
    height: AppShellController.defaultWindowHeight
    minimumWidth: 900
    minimumHeight: 540
    visible: true
    color: Theme.bgCanvas
    title: "MiaoPic 喵图 v3"

    Behavior on color { ColorAnimation { duration: Theme.animNormal } }

    Timer {
        id: boardUnloadTimer
        interval: 5000
        repeat: false
        onTriggered: {
            if (root.pageIndex() !== 1) {
                root.boardLoaderWarm = false
            }
        }
    }

    Connections {
        target: AppShellController
        function onActivePageChanged(): void {
            if (AppShellController.activePage === "board") {
                boardUnloadTimer.stop()
                root.boardLoaderWarm = true
            } else if (root.boardLoaderWarm) {
                boardUnloadTimer.restart()
            }
        }
        function onCanvasFocusRequested(): void { shellRoot.forceActiveFocus() }
        function onNavigationBackRequested(): void {
            if (!lightbox.open && !root.anyModalOpen && root.pageIndex() === 0) LibraryController.goBack()
        }
        function onNavigationForwardRequested(): void {
            if (!lightbox.open && !root.anyModalOpen && root.pageIndex() === 0) LibraryController.goForward()
        }
    }

    // ---- 全局键盘快捷键契约（绑定至 ShortcutRegistry 单一真相源；输入文本或弹窗打开时自动避让） ----
    Shortcut { sequence: ShortcutRegistry.seqCommandPalette; enabled: !root.anyModalOpen || commandPalette.open; onActivated: commandPalette.openPalette() }
    Shortcut { sequence: ShortcutRegistry.seqCommandPaletteAlt; enabled: !root.anyModalOpen && !root.isEditingText() && !lightbox.open; onActivated: commandPalette.openPalette() }
    Shortcut { sequence: ShortcutRegistry.seqNavBack; enabled: !root.anyModalOpen && !lightbox.open && root.pageIndex() === 0; onActivated: LibraryController.goBack() }
    Shortcut { sequence: ShortcutRegistry.seqNavForward; enabled: !root.anyModalOpen && !lightbox.open && root.pageIndex() === 0; onActivated: LibraryController.goForward() }
    Shortcut { sequence: ShortcutRegistry.seqToggleTheme; enabled: !root.anyModalOpen && !root.isEditingText(); onActivated: Theme.toggleTheme() }
    Shortcut { sequence: ShortcutRegistry.seqSearchFocus; enabled: !root.anyModalOpen; onActivated: { if (lightbox.open) lightbox.close(); topSearchHud.focusOmniBar() } }
    Shortcut { sequence: ShortcutRegistry.seqSearchFocusAlt; enabled: !root.anyModalOpen && !root.isEditingText() && !lightbox.open; onActivated: topSearchHud.focusOmniBar() }
    Shortcut {
        sequence: ShortcutRegistry.seqToggleSidebar
        enabled: !root.anyModalOpen && !root.isEditingText()
        onActivated: {
            if (lightbox.open) lightbox.cycleBg()
            else AppShellController.toggleSidebar()
        }
    }
    Shortcut { sequence: ShortcutRegistry.seqToggleSidebarAlt; enabled: !root.anyModalOpen && !root.isEditingText() && !lightbox.open; onActivated: AppShellController.toggleSidebar() }
    Shortcut { sequence: ShortcutRegistry.seqToggleInspector; enabled: !root.anyModalOpen && !root.isEditingText(); onActivated: AppShellController.toggleInspector() }
    Shortcut {
        sequence: ShortcutRegistry.seqCopyBitmap
        enabled: !root.anyModalOpen && !root.isEditingText() && root.pageIndex() === 0
        onActivated: {
            if (lightbox.open && lightbox.currentAssetId.length > 0) TransferController.copyBitmapToClipboard(lightbox.currentAssetId)
            else if (galleryView.selectedAssetIds && galleryView.selectedAssetIds.length > 0) TransferController.copyBitmapToClipboard(galleryView.selectedAssetIds[0])
        }
    }
    Shortcut { sequence: ShortcutRegistry.seqPasteImport; enabled: !root.anyModalOpen && !root.isEditingText() && root.pageIndex() === 0 && !lightbox.open; onActivated: ImportController.pasteFromClipboard() }
    Shortcut { sequence: ShortcutRegistry.seqSelectAll; enabled: !root.anyModalOpen && !root.isEditingText() && root.pageIndex() === 0 && !lightbox.open; onActivated: galleryView.selectAll() }
    Shortcut { sequence: ShortcutRegistry.seqOpenLightbox; enabled: !root.anyModalOpen && !root.isEditingText() && root.pageIndex() === 0; onActivated: lightbox.open ? lightbox.close() : root.openLightboxAtSelection() }
    Shortcut { sequence: ShortcutRegistry.seqLightboxPrev; enabled: !root.anyModalOpen && !root.isEditingText() && lightbox.open; onActivated: lightbox.prev() }
    Shortcut { sequence: ShortcutRegistry.seqLightboxNext; enabled: !root.anyModalOpen && !root.isEditingText() && lightbox.open; onActivated: lightbox.next() }
    Shortcut { sequence: ShortcutRegistry.seqLightboxMirrorX; enabled: !root.anyModalOpen && !root.isEditingText() && lightbox.open; onActivated: lightbox.toggleMirrorX() }
    Shortcut { sequence: ShortcutRegistry.seqLightboxMirrorY; enabled: !root.anyModalOpen && !root.isEditingText() && lightbox.open; onActivated: lightbox.toggleMirrorY() }
    Shortcut { sequence: ShortcutRegistry.seqLightboxRotateCw; enabled: !root.anyModalOpen && !root.isEditingText() && lightbox.open; onActivated: lightbox.rotateCw() }
    Shortcut { sequence: ShortcutRegistry.seqLightboxRotateCcw; enabled: !root.anyModalOpen && !root.isEditingText() && lightbox.open; onActivated: lightbox.rotateCcw() }
    Shortcut { sequence: ShortcutRegistry.seqLightboxGrid; enabled: !root.anyModalOpen && !root.isEditingText() && lightbox.open; onActivated: lightbox.cycleGrid() }
    Shortcut { sequence: ShortcutRegistry.seqLightboxGrayscale; enabled: !root.anyModalOpen && !root.isEditingText() && lightbox.open; onActivated: lightbox.toggleGrayscale() }
    Shortcut { sequence: ShortcutRegistry.seqLightboxEyedropper; enabled: !root.anyModalOpen && !root.isEditingText() && lightbox.open; onActivated: lightbox.toggleEyedropper() }
    Shortcut { sequence: ShortcutRegistry.seqLightboxAnnotate; enabled: !root.anyModalOpen && !root.isEditingText() && lightbox.open; onActivated: lightbox.toggleAnnotate() }
    Shortcut { sequence: ShortcutRegistry.seqLightboxSlideshow; enabled: !root.anyModalOpen && !root.isEditingText() && lightbox.open; onActivated: lightbox.toggleSlideshow() }
    Shortcut { sequence: ShortcutRegistry.seqLightboxLockZoom; enabled: !root.anyModalOpen && !root.isEditingText() && lightbox.open; onActivated: lightbox.toggleLockZoom() }
    Shortcut {
        sequence: ShortcutRegistry.seqToggleFilterBar
        enabled: !root.anyModalOpen && !root.isEditingText()
        onActivated: {
            if (lightbox.open) lightbox.toggleFilmstrip()
            else if (root.pageIndex() === 0) AppShellController.toggleFilterBar()
        }
    }
    Shortcut {
        sequence: ShortcutRegistry.seqDelete
        enabled: !root.anyModalOpen && !root.isEditingText() && !LibraryController.readOnly && !lightbox.open
        onActivated: {
            if (root.pageIndex() === 1) { BoardController.deleteSelectedNodes(); return }
            if (root.pageIndex() !== 0) return
            const ids = galleryView.selectedAssetIds
            if (!ids || ids.length === 0) return
            if (LibraryController.activeSection === "trash") {
                root.trashConfirmAssetIds = ids; root.trashConfirmOpen = true
            } else {
                const ctxFid = LibraryController.activeSection === "folder" ? LibraryController.activeFolderId : ""
                OrganizeController.requestRemoveAssets(
                    ids,
                    LibraryController.libraryMode === "indexed" ? "index_only" : "trash",
                    ctxFid
                )
                galleryView.clearSelection()
            }
        }
    }
    Shortcut {
        sequence: ShortcutRegistry.seqSystemTrash
        enabled: !root.anyModalOpen && !root.isEditingText() && !LibraryController.readOnly && root.pageIndex() === 0 && !lightbox.open
        onActivated: {
            if (galleryView.selectedAssetIds.length > 0) {
                if (LibraryController.libraryMode === "indexed") {
                    const ctxFid = LibraryController.activeSection === "folder" ? LibraryController.activeFolderId : ""
                    OrganizeController.requestRemoveAssets(galleryView.selectedAssetIds, "system_trash", ctxFid)
                } else {
                    ctxOverlays.openSystemTrashConfirm(galleryView.selectedAssetIds)
                }
            }
        }
    }
    Shortcut {
        sequence: ShortcutRegistry.seqRename
        enabled: !root.anyModalOpen && !root.isEditingText() && !LibraryController.readOnly && root.pageIndex() === 0 && !lightbox.open
        onActivated: {
            const hasFolder = LibraryController.activeSection === "folder" && LibraryController.activeFolderId.length > 0
            const hasAssets = galleryView.selectedAssetIds && galleryView.selectedAssetIds.length > 0
            if (hasFolder && (!hasAssets || root.lastFocusScope === "folder")) {
                if (AppShellController.sidebarCollapsed) {
                    AppShellController.sidebarCollapsed = false
                }
                if (root.activeRailTab !== "all" && root.activeRailTab !== "folders") {
                    root.activeRailTab = "folders"
                }
                appSidebar.beginInlineRenameActiveFolder()
            } else if (hasAssets) {
                ctxOverlays.openRename(galleryView.selectedAssetIds)
            }
        }
    }
    Shortcut {
        sequence: ShortcutRegistry.seqExportSelected
        enabled: !root.anyModalOpen && !root.isEditingText() && root.pageIndex() === 0 && !lightbox.open
        onActivated: if (galleryView.selectedAssetIds.length > 0) galleryView.openExportDialog(galleryView.selectedAssetIds)
    }
    Shortcut { sequence: ShortcutRegistry.seqBoardUndo; enabled: !root.anyModalOpen && !root.isEditingText() && root.pageIndex() === 1; onActivated: BoardController.undo() }
    Shortcut { sequence: ShortcutRegistry.seqBoardRedo; enabled: !root.anyModalOpen && !root.isEditingText() && root.pageIndex() === 1; onActivated: BoardController.redo() }
    Shortcut { sequence: ShortcutRegistry.seqBoardRedoAlt; enabled: !root.anyModalOpen && !root.isEditingText() && root.pageIndex() === 1; onActivated: BoardController.redo() }
    Shortcut { sequence: ShortcutRegistry.seqRate0; enabled: !root.anyModalOpen && !root.isEditingText(); onActivated: lightbox.open ? lightbox.resetFit() : root.applyQuickRating(0) }
    Shortcut { sequence: ShortcutRegistry.seqRate1; enabled: !root.anyModalOpen && !root.isEditingText(); onActivated: lightbox.open ? lightbox.setActualSize() : root.applyQuickRating(1) }
    Shortcut { sequence: ShortcutRegistry.seqRate2; enabled: !root.anyModalOpen && !root.isEditingText(); onActivated: root.applyQuickRating(2) }
    Shortcut { sequence: ShortcutRegistry.seqRate3; enabled: !root.anyModalOpen && !root.isEditingText(); onActivated: root.applyQuickRating(3) }
    Shortcut { sequence: ShortcutRegistry.seqRate4; enabled: !root.anyModalOpen && !root.isEditingText(); onActivated: root.applyQuickRating(4) }
    Shortcut { sequence: ShortcutRegistry.seqRate5; enabled: !root.anyModalOpen && !root.isEditingText(); onActivated: root.applyQuickRating(5) }
    Shortcut {
        sequence: ShortcutRegistry.seqEscape
        onActivated: {
            if (commandPalette.open) commandPalette.closePalette()
            else if (root.duplicateStudioOpen) root.duplicateStudioOpen = false
            else if (root.insightsModalOpen) root.insightsModalOpen = false
            else if (root.batchExportModalOpen) root.batchExportModalOpen = false
            else if (LibraryController.lockConflictOpen) LibraryController.dismissLockConflict()
            else if (ctxOverlays.dismissTop()) return
            else if (root.trashConfirmOpen) root.trashConfirmOpen = false
            else if (root.folderDeleteConfirmOpen) root.folderDeleteConfirmOpen = false
            else if (root.folderDissolveConfirmOpen) root.folderDissolveConfirmOpen = false
            else if (indexedFolderActionModal.open) indexedFolderActionModal.cancelAndClose()
            else if (folderColorPickerModal.open) folderColorPickerModal.open = false
            else if (folderActionModal.open) folderActionModal.open = false
            else if (root.libraryManagerModalOpen) root.libraryManagerModalOpen = false
            else if (root.importModalOpen) root.importModalOpen = false
            else if (root.pluginModalOpen) root.pluginModalOpen = false
            else if (root.syncModalOpen) root.syncModalOpen = false
            else if (root.preferencesModalOpen) root.preferencesModalOpen = false
            else if (LibraryController.inlineFolderCreateActive) LibraryController.cancelInlineCreateFolder()
            else if (appSidebar.isInlineRenaming()) appSidebar.cancelInlineRename()
            else if (root.isEditingText()) { topSearchHud.blurOmniBar(); shellRoot.forceActiveFocus() }
            else if (lightbox.open) lightbox.close()
            else if (galleryView.selectedCount > 0) galleryView.clearSelection()
            else if (bottomDock.popoverOpen) bottomDock.closePopovers()
            else if (AppShellController.filterBarOpen) AppShellController.filterBarOpen = false
            else if (AppShellController.hueExplorerOpen) AppShellController.hueExplorerOpen = false
            else if (AppShellController.inspectorOpen) AppShellController.inspectorOpen = false
        }
    }

    Item {
        id: shellRoot
        objectName: "shellBackdropRoot"
        anchors.fill: parent
        focus: true

        Keys.onPressed: (ev) => {
            if (ev.key === Qt.Key_Space && !ev.isAutoRepeat && root.pageIndex() === 1 && !root.isEditingText()) {
                root.boardSpaceHeld = true
            }
        }
        Keys.onReleased: (ev) => {
            if (ev.key === Qt.Key_Space && !ev.isAutoRepeat) {
                root.boardSpaceHeld = false
            }
        }

        // ---- 16:9 宽屏主骨架：48px 极窄导轨 + 184px 常驻紧凑抽屉 + ~88% 全高主画布 ----
        RowLayout {
            anchors.fill: parent
            spacing: 0

            AppRail {
                Layout.fillHeight: true
                activeRailTab: root.activeRailTab
                onSelectRailTab: (tabId) => { root.activeRailTab = tabId }
                onOpenSyncModal: root.syncModalOpen = true
                onOpenPluginModal: root.pluginModalOpen = true
                onOpenPreferencesModal: {
                    root.preferencesModalTab = "appearance"
                    root.preferencesModalOpen = true
                }
                onOpenDuplicateStudio: root.duplicateStudioOpen = true
                onOpenInsightsModal: root.insightsModalOpen = true
                onResetAllFilters: root.resetAllFilters()
            }

            AppSidebar {
                id: appSidebar
                Layout.fillHeight: true
                activeRailTab: root.activeRailTab
                onOpenLibraryManager: root.libraryManagerModalOpen = true
                onOpenImportModal: root.importModalOpen = true
                onOpenSyncModal: root.syncModalOpen = true
                onOpenDuplicateStudio: root.duplicateStudioOpen = true
                onRequestCreateFolder: (pid) => folderActionModal.openAction("createFolder", pid, "", "")
                onRequestRenameFolder: (fid, cur) => folderActionModal.openAction("renameFolder", fid, cur, "")
                onRequestRenameTag: (tid, cur) => folderActionModal.openAction("renameTag", tid, cur, "")
                onRequestCreateSmartFolder: (q) => folderActionModal.openAction("createSmartFolder", "", "", q)
                onRequestRenameSmartFolder: (id, cur) => folderActionModal.openAction("renameSmartFolder", id, cur, "")
                onRequestCreateBoard: folderActionModal.openAction("createBoard", "", "", "")
                onRequestRenameBoard: (bid, cur) => folderActionModal.openAction("renameBoard", bid, cur, "")
                onRequestCustomFolderColor: (fid, fname, fcol) => folderColorPickerModal.openForFolder(fid, fname, fcol)
                onFolderSelected: (fid) => { root.lastFocusScope = "folder" }
            }

            // 全高主画廊工作区（TopSearchHud 始终满宽贴右不左移，下方内容区随检查器开合平滑让位重排）
            Item {
                id: canvasArea
                Layout.fillWidth: true
                Layout.fillHeight: true
                clip: true

                property real inspectorReservedWidth: (AppShellController.inspectorOpen && !lightbox.open)
                    ? (Theme.inspectorWidth + (AppShellController.inspectorPinned ? 0 : 12))
                    : 0

                Behavior on inspectorReservedWidth {
                    NumberAnimation { duration: Theme.animNormal; easing.type: Easing.OutCubic }
                }

                // 满宽背景采样容器（供所有悬浮 GlassSurface 无循环依赖且不越界地实时采样）
                Item {
                    id: stageBackdrop
                    anchors.fill: parent

                    Rectangle {
                        anchors.fill: parent
                        color: Theme.bgCanvas
                        Behavior on color { ColorAnimation { duration: Theme.animNormal } }
                    }

                    // 底层全高滚动内容（唤出检查器时仅缩窄下方画廊宽度触发重排，杜绝遮挡缩略图）
                    StackLayout {
                        id: stageContent
                        anchors.top: parent.top
                        anchors.bottom: parent.bottom
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.rightMargin: canvasArea.inspectorReservedWidth
                        currentIndex: root.pageIndex()

                        GalleryShellView {
                            id: galleryView
                            objectName: "galleryView"
                            galleryPaused: lightbox.open || ctxOverlays.compareOpen
                            onSelectedCountChanged: if (selectedCount > 0) root.lastFocusScope = "gallery"
                            topSafeInset: Theme.galleryTopSafe
                                + (AppShellController.filterBarOpen ? 54 : 0)
                                + (AppShellController.hueExplorerOpen ? 48 : 0)
                            bottomSafeInset: Theme.galleryBottomSafe
                            onOpenImportModal: root.importModalOpen = true
                            onOpenPerformanceSettings: {
                                root.preferencesModalTab = "performance"
                                root.preferencesModalOpen = true
                            }
                            onRequestSaveSmartFolder: (q) => folderActionModal.openAction("createSmartFolder", "", "", q)
                            onRequestClearSearch: topSearchHud.clearOmniBar()
                            onRequestOpenLightbox: (idx) => lightbox.openAt(idx)
                            onRequestContextAction: (act, payload) => {
                                if (act === "compare") ctxOverlays.openCompare(payload)
                                else if (act === "pin") ctxOverlays.openPinnedPreview(String(payload))
                                else if (act === "editTags") AppShellController.inspectorOpen = true
                                else if (act === "rename") ctxOverlays.openRename(payload)
                                else if (act === "convertFormat") ctxOverlays.openConvertFormat(payload.ids, String(payload.format || "webp"))
                                else if (act === "boardRefs") ctxOverlays.openBoardRefs(String(payload))
                                else if (act === "createBoard") folderActionModal.openCreateBoardWithAssets(payload)
                                else if (act === "sysTrash") ctxOverlays.openSystemTrashConfirm(payload)
                                else if (act === "relocate") ctxOverlays.openRelocateOffline()
                                else if (act === "createSubfolder") folderActionModal.openAction("createFolder", String(payload), "", "")
                                else if (act === "renameSubfolder") folderActionModal.openAction("renameFolder", String(payload.id), String(payload.name), "")
                                else if (act === "customFolderColor") folderColorPickerModal.openForFolder(String(payload.id), String(payload.name), String(payload.color || ""))
                            }
                        }

                        Loader {
                            id: boardLoader
                            active: root.boardLoaderWarm || root.pageIndex() === 1
                            sourceComponent: Component {
                                BoardView {
                                    topHudOffset: Theme.galleryTopSafe
                                    spaceHeld: root.boardSpaceHeld
                                }
                            }
                        }
                    }
                }

                // 顶部 44px 悬浮长条磨砂搜索 HUD（始终保持原位与满宽，不随检查器唤出左移）
                TopSearchHud {
                    id: topSearchHud
                    objectName: "topSearchHud"
                    visible: !lightbox.open && !ctxOverlays.compareOpen
                    anchors.top: parent.top
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.topMargin: 12
                    anchors.leftMargin: 12
                    anchors.rightMargin: 12
                    z: 30
                    backdropSource: stageBackdrop
                    windowRoot: shellRoot
                    onOmniSubmitted: (q) => {
                        if (q.length > 0) {
                            AppShellController.activePage = "gallery"
                            LibraryController.setSearchQuery(q)
                        } else {
                            LibraryController.clearSearchQuery()
                        }
                    }
                    onOmniSaveSmartFolder: (q) => {
                        topSearchHud.blurOmniBar()
                        folderActionModal.openAction("createSmartFolder", "", "", q)
                    }
                    onResetBreadcrumb: root.resetAllFilters()
                    onOpenCommandPalette: commandPalette.openPalette()
                    onOpenInsightsModal: root.insightsModalOpen = true
                }

                // v3 多维视觉分面筛选条（格式 / 画幅 / 分辨率 / HDR / CMYK / 星级）
                VisualFilterBar {
                    id: visualFilterBar
                    visible: root.pageIndex() === 0 && !lightbox.open && AppShellController.filterBarOpen
                    anchors.top: topSearchHud.bottom
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.topMargin: 8
                    anchors.leftMargin: 12
                    anchors.rightMargin: 12 + canvasArea.inspectorReservedWidth
                    z: 29
                    backdropSource: stageBackdrop
                }

                // 跨目录色相探索悬浮条（激活色相探索时悬浮于顶部栏/筛选条正下方）
                HueExplorerBar {
                    id: hueBar
                    visible: root.pageIndex() === 0 && !lightbox.open && AppShellController.hueExplorerOpen
                    anchors.top: visualFilterBar.visible ? visualFilterBar.bottom : topSearchHud.bottom
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.topMargin: 8
                    anchors.leftMargin: 12
                    anchors.rightMargin: 12 + canvasArea.inspectorReservedWidth
                    z: 28
                    backdropSource: stageBackdrop
                    onColorChosen: (tok) => {
                        topSearchHud.applyOmniHint(tok)
                        topSearchHud.blurOmniBar()
                        shellRoot.forceActiveFocus()
                    }
                    onClearRequested: topSearchHud.clearOmniBar()
                }

                // 多选批处理 HUD（悬浮在常驻 Dock 正上方 bottom: 68px，使用 GlassSurface）
                MultiSelectBar {
                    id: multiSelectBar
                    visible: root.pageIndex() === 0 && !lightbox.open && shouldShow
                    anchors.horizontalCenter: parent.horizontalCenter
                    anchors.horizontalCenterOffset: -canvasArea.inspectorReservedWidth * 0.5
                    anchors.bottom: parent.bottom
                    anchors.bottomMargin: 68
                    z: 24
                    backdropSource: stageBackdrop
                    selectedAssetIds: galleryView.selectedAssetIds
                    onRequestClearSelection: galleryView.clearSelection()
                    onRequestSelectAll: galleryView.selectAll()
                    onRequestOpenTrashConfirm: (ids) => {
                        root.trashConfirmAssetIds = ids
                        root.trashConfirmOpen = true
                    }
                    onRequestCompare: (ids) => ctxOverlays.openCompare(ids)
                    onRequestBatchExport: (ids) => root.openBatchExport(ids)
                }

                // 底部 Dock 上方半透明圆角矩形导出成功提示
                DockNoticeBanner {
                    id: dockNoticeBanner
                    anchors.horizontalCenter: parent.horizontalCenter
                    anchors.horizontalCenterOffset: -canvasArea.inspectorReservedWidth * 0.5
                    anchors.bottom: parent.bottom
                    anchors.bottomMargin: multiSelectBar.visible
                        ? (68 + multiSelectBar.implicitHeight + 10)
                        : (bottomDock.visible ? (14 + bottomDock.height + 12) : 24)
                    z: 32
                    backdropSource: stageBackdrop
                    maxWidth: Math.max(240, Math.min(560, canvasArea.width - canvasArea.inspectorReservedWidth - 48))
                    message: AppShellController.dockNoticeText
                    triggerSeq: AppShellController.dockNoticeSeq

                    Behavior on anchors.bottomMargin {
                        NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic }
                    }
                }

                // 底部 46px 常驻悬浮磨砂 Dock（距底 14px，使用 GlassSurface）
                BottomDock {
                    id: bottomDock
                    visible: root.pageIndex() === 0 && !lightbox.open
                    anchors.horizontalCenter: parent.horizontalCenter
                    anchors.horizontalCenterOffset: -canvasArea.inspectorReservedWidth * 0.5
                    anchors.bottom: parent.bottom
                    anchors.bottomMargin: 14
                    z: bottomDock.popoverOpen ? 26 : 20
                    backdropSource: stageBackdrop
                    selectedCount: galleryView.selectedCount
                    selectedAssetIds: galleryView.selectedAssetIds
                    currentRating: (OrganizeController.activeDetail && OrganizeController.activeDetail.rating !== undefined)
                        ? Number(OrganizeController.activeDetail.rating) : 0
                    onRequestOpenLightbox: root.openLightboxAtSelection()
                }
            }
        }

        // 全屏沉浸式灯箱预览（按需 Loader 懒加载：冷启动零实例化 HDR/灯箱子组件）
        Loader {
            id: lightbox
            anchors.fill: parent
            z: 55
            active: false

            readonly property bool open: item ? Boolean(item.open) : false
            readonly property int currentIndex: item ? Number(item.currentIndex) : -1
            readonly property string currentAssetId: item ? String(item.currentAssetId) : ""
            readonly property string currentThumbUrl: item ? String(item.currentThumbUrl) : ""

            function openAt(idx: int): void {
                if (!active) active = true
                if (item) item.openAt(idx)
            }
            function close(): void { if (item) item.close() }
            function prev(): void { if (item) item.prev() }
            function next(): void { if (item) item.next() }
            function cycleBg(): void { if (item) item.cycleBg() }
            function rotateCw(): void { if (item) item.rotateCw() }
            function rotateCcw(): void { if (item) item.rotateCcw() }
            function cycleGrid(): void { if (item) item.cycleGrid() }
            function toggleEyedropper(): void { if (item) item.toggleEyedropper() }
            function toggleAnnotate(): void { if (item) item.toggleAnnotate() }
            function toggleSlideshow(): void { if (item) item.toggleSlideshow() }
            function resetFit(): void { if (item) item.resetFit() }
            function setActualSize(): void { if (item) item.setActualSize() }
            function toggleMirrorX(): void { if (item) item.mirrorX = !item.mirrorX }
            function toggleMirrorY(): void { if (item) item.mirrorY = !item.mirrorY }
            function toggleGrayscale(): void { if (item) item.grayscaleMode = !item.grayscaleMode }
            function toggleLockZoom(): void { if (item) item.lockZoom = !item.lockZoom }
            function toggleFilmstrip(): void { if (item) item.filmstripOpen = !item.filmstripOpen }

            sourceComponent: Component {
                LightboxOverlay {
                    anchors.fill: parent
                    occludedByOverlay: root.preferencesModalOpen || root.pluginModalOpen || root.syncModalOpen
                        || root.libraryManagerModalOpen || root.importModalOpen || root.trashConfirmOpen
                        || root.folderDeleteConfirmOpen || root.folderDissolveConfirmOpen
                        || folderActionModal.open || folderColorPickerModal.open || indexedFolderActionModal.open
                        || ctxOverlays.anyModalOpen
                        || LibraryController.lockConflictOpen || topSearchHud.omniFocused
                        || commandPalette.open || root.duplicateStudioOpen || root.insightsModalOpen || root.batchExportModalOpen
                    onClosedAtIndex: (idx) => {
                        if (idx >= 0) {
                            galleryView.scrollToAndSelectIndex(idx)
                        }
                    }
                }
            }
        }

        // 右侧检查器 HUD（按需 Loader 懒加载：仅当检查器打开时实例化，冷启动零开销）
        Loader {
            id: floatingInspector
            width: Theme.inspectorWidth
            anchors.top: shellRoot.top
            anchors.topMargin: Theme.galleryTopSafe
            anchors.bottom: shellRoot.bottom
            anchors.bottomMargin: (AppShellController.inspectorPinned && !lightbox.open) ? 0 : 14
            anchors.right: shellRoot.right
            anchors.rightMargin: (AppShellController.inspectorPinned && !lightbox.open) ? 0 : 12
            z: 65
            active: AppShellController.inspectorOpen
            sourceComponent: Component {
                FloatingInspector {
                    anchors.top: parent.top
                    anchors.bottom: parent.bottom
                    anchors.right: parent.right
                    backdropSource: lightbox.open ? null : stageBackdrop
                    pinnedMode: AppShellController.inspectorPinned && !lightbox.open
                    selectedCount: lightbox.open ? 1 : galleryView.selectedCount
                    selectedIndex: lightbox.open ? lightbox.currentIndex : galleryView.selectedCardIndex
                    previewImageUrl: lightbox.open ? lightbox.currentThumbUrl : galleryView.selectedCardImage
                    assetTitle: galleryView.selectedCardTitle
                    assetDimensions: galleryView.selectedCardDims
                    assetFormat: galleryView.selectedCardFormat
                    onRequestOpenLightbox: root.openLightboxAtSelection()
                }
            }
        }

        // 全局轻提示 Toast（窗口内 X 轴居中，Y 轴保持在顶部安全区）
        MToast {
            anchors.top: parent.top
            anchors.horizontalCenter: parent.horizontalCenter
            anchors.topMargin: Theme.galleryTopSafe
            maxWidth: Math.max(240, parent.width - 32)
            z: 95
            message: AppShellController.toastText
            tone: AppShellController.toastTone
            triggerSeq: AppShellController.toastSeq
        }

        // Omni-Bar 实时键入语法与色彩提示浮层
        OmniHintPopover {
            visible: topSearchHud.omniFocused && !lightbox.open
            z: 80
            backdropSource: stageBackdrop
            width: Math.max(460, topSearchHud.omniBarWidth)
            x: Math.max(Theme.railWidth + 12, Math.min(shellRoot.width - width - 12, topSearchHud.omniSceneX + (topSearchHud.omniBarWidth - width) * 0.5))
            y: topSearchHud.omniSceneY + 8
            pendingText: topSearchHud.omniPendingText
            fullQuery: topSearchHud.omniFullQuery
            onHintChosen: (ins) => topSearchHud.applyOmniHint(ins)
            onSaveSmartFolderRequested: (q) => {
                topSearchHud.blurOmniBar()
                folderActionModal.openAction("createSmartFolder", "", "", q)
            }
        }

        // 卡片拖拽至左侧文件夹归类跟随指示浮标
        Rectangle {
            visible: OrganizeController.cardDragActive
            z: 90
            x: Math.max(8, Math.min(shellRoot.width - width - 8, OrganizeController.cardDragSceneX + 14))
            y: Math.max(8, Math.min(shellRoot.height - height - 8, OrganizeController.cardDragSceneY + 14))
            width: dragHintText.implicitWidth + 20
            height: 28
            radius: Theme.radiusSearch
            color: Theme.bgPopover
            border.width: 1
            border.color: OrganizeController.hoveredDropFolderId.length > 0 ? Theme.accent : Theme.borderHud

            MText {
                id: dragHintText
                anchors.centerIn: parent
                text: "归类 " + OrganizeController.cardDragCount + " 项"
                    + (OrganizeController.hoveredDropFolderId.length > 0 ? " → 松手加入分组" : " → 拖至左侧文件夹")
                color: Theme.textEmphasis
                fontSize: Theme.fontSizeXs
                fontWeight: Theme.weightEmphasis
            }
        }

        LibraryLockModal {}
        Loader {
            anchors.fill: parent
            z: 80
            active: root.libraryManagerModalOpen
            sourceComponent: Component {
                LibraryManagerModal {
                    objectName: "libraryManagerModal"
                    open: true
                    onOpenImportModal: root.importModalOpen = true
                    onOpenSyncModal: root.syncModalOpen = true
                    onClosed: root.libraryManagerModalOpen = false
                }
            }
        }
        Loader {
            anchors.fill: parent
            z: 80
            active: root.importModalOpen
            sourceComponent: Component {
                ImportModal {
                    open: true
                    onClosed: root.importModalOpen = false
                }
            }
        }
        TrashConfirmModal {
            open: root.trashConfirmOpen
            pendingAssetIds: root.trashConfirmAssetIds
            onConfirmed: galleryView.clearSelection()
            onClosed: root.trashConfirmOpen = false
        }
        Connections {
            target: OrganizeController
            function onFolderDissolveConfirmRequested(plan: var): void {
                root.folderDissolvePlan = plan || ({})
                root.folderDissolveConfirmOpen = true
            }
            function onFolderDeleteAssetsConfirmRequested(plan: var): void {
                root.folderDeletePlan = plan || ({})
                root.folderDeleteConfirmOpen = true
            }
            function onIndexedMultiFolderConfirmRequested(plan: var): void {
                indexedFolderActionModal.openWithPlan(plan)
            }
            function onIndexedRealDeleteConfirmRequested(plan: var): void {
                indexedFolderActionModal.openWithPlan(plan)
            }
            function onSystemTrashProceedRequested(ids: var): void {
                ctxOverlays.openSystemTrashConfirm(ids)
            }
        }
        Connections {
            target: ImportController
            function onIndexedDuplicateImportConfirmRequested(plan: var): void {
                indexedFolderActionModal.openWithPlan(plan)
            }
        }
        IndexedFolderActionModal {
            id: indexedFolderActionModal
            onSelectionCleared: galleryView.clearSelection()
            onProceedSystemTrash: (ids) => ctxOverlays.openSystemTrashConfirm(ids)
        }
        MModal {
            id: folderDeleteConfirmModal
            objectName: "folderDeleteConfirmModal"
            open: root.folderDeleteConfirmOpen
            title: "确认删除文件夹及独占素材"
            dialogWidth: 460
            onClosed: root.folderDeleteConfirmOpen = false

            readonly property string delFolderId: root.folderDeletePlan.folderId ? String(root.folderDeletePlan.folderId) : ""
            readonly property string delFolderName: root.folderDeletePlan.folderName ? String(root.folderDeletePlan.folderName) : ""
            readonly property int delSubfolderCount: root.folderDeletePlan.subfolderCount ? Number(root.folderDeletePlan.subfolderCount) : 0
            readonly property int delExclusiveCount: root.folderDeletePlan.exclusiveCount ? Number(root.folderDeletePlan.exclusiveCount) : 0
            readonly property int delSharedCount: root.folderDeletePlan.sharedCount ? Number(root.folderDeletePlan.sharedCount) : 0

            ColumnLayout {
                Layout.fillWidth: true
                spacing: 12

                Rectangle {
                    Layout.fillWidth: true
                    implicitHeight: delWarnCol.implicitHeight + 20
                    radius: Theme.radiusSm
                    color: Theme.bgCanvas
                    border.width: 1
                    border.color: Theme.statusError

                    ColumnLayout {
                        id: delWarnCol
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.top: parent.top
                        anchors.margins: 10
                        spacing: 6

                        MText {
                            Layout.fillWidth: true
                            text: "即将删除文件夹「" + folderDeleteConfirmModal.delFolderName + "」"
                                + (folderDeleteConfirmModal.delSubfolderCount > 0
                                    ? ("（含 " + folderDeleteConfirmModal.delSubfolderCount + " 个子文件夹）")
                                    : "")
                            color: Theme.textEmphasis
                            fontSize: Theme.fontSizeMd
                            fontWeight: Theme.weightEmphasis
                            wrap: true
                        }

                        MText {
                            Layout.fillWidth: true
                            text: "• 仅属于此文件夹的 " + folderDeleteConfirmModal.delExclusiveCount + " 项素材：原文件将移入系统回收站，并从素材库移除。"
                            color: Theme.statusError
                            fontSize: Theme.fontSizeXs
                            fontWeight: Theme.weightRegular
                            wrap: true
                        }

                        MText {
                            Layout.fillWidth: true
                            text: "• 同时属于其他文件夹的 " + folderDeleteConfirmModal.delSharedCount + " 项素材：仅从当前删除的文件夹中移除，其他文件夹内的素材保留不动。"
                            color: Theme.textSecondary
                            fontSize: Theme.fontSizeXs
                            fontWeight: Theme.weightRegular
                            wrap: true
                        }
                    }
                }

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 8

                    Item { Layout.fillWidth: true }

                    MButton {
                        text: "取消"
                        variant: "ghost"
                        onClicked: root.folderDeleteConfirmOpen = false
                    }

                    MButton {
                        text: folderDeleteConfirmModal.delExclusiveCount > 0
                            ? "确认删除并移入系统回收站"
                            : "确认删除文件夹"
                        variant: "danger"
                        onClicked: {
                            const fid = folderDeleteConfirmModal.delFolderId
                            root.folderDeleteConfirmOpen = false
                            if (fid.length > 0) {
                                OrganizeController.confirmDeleteFolderWithAssets(fid)
                            }
                        }
                    }
                }
            }
        }
        MModal {
            id: folderDissolveConfirmModal
            objectName: "folderDissolveConfirmModal"
            open: root.folderDissolveConfirmOpen
            title: "确认解散文件夹"
            dialogWidth: 460
            onClosed: root.folderDissolveConfirmOpen = false

            readonly property string disFolderId: root.folderDissolvePlan.folderId ? String(root.folderDissolvePlan.folderId) : ""
            readonly property string disFolderName: root.folderDissolvePlan.folderName ? String(root.folderDissolvePlan.folderName) : ""
            readonly property string disParentName: root.folderDissolvePlan.parentName ? String(root.folderDissolvePlan.parentName) : ""
            readonly property int disChildCount: root.folderDissolvePlan.directChildFolderCount ? Number(root.folderDissolvePlan.directChildFolderCount) : 0
            readonly property int disAssetCount: root.folderDissolvePlan.directAssetCount ? Number(root.folderDissolvePlan.directAssetCount) : 0
            readonly property int disUncatCount: root.folderDissolvePlan.uncategorizedAssetCount ? Number(root.folderDissolvePlan.uncategorizedAssetCount) : 0

            ColumnLayout {
                Layout.fillWidth: true
                spacing: 12

                Rectangle {
                    Layout.fillWidth: true
                    implicitHeight: disWarnCol.implicitHeight + 20
                    radius: Theme.radiusSm
                    color: Theme.bgCanvas
                    border.width: 1
                    border.color: Theme.statusError

                    ColumnLayout {
                        id: disWarnCol
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.top: parent.top
                        anchors.margins: 10
                        spacing: 6

                        MText {
                            Layout.fillWidth: true
                            text: "即将解散文件夹「" + folderDissolveConfirmModal.disFolderName + "」"
                            color: Theme.textEmphasis
                            fontSize: Theme.fontSizeMd
                            fontWeight: Theme.weightEmphasis
                            wrap: true
                        }

                        MText {
                            Layout.fillWidth: true
                            text: folderDissolveConfirmModal.disParentName.length > 0
                                ? ("• " + folderDissolveConfirmModal.disChildCount + " 个直接子文件夹与 " + folderDissolveConfirmModal.disAssetCount + " 项直属素材将上移至上一级文件夹「" + folderDissolveConfirmModal.disParentName + "」。")
                                : ("• " + folderDissolveConfirmModal.disChildCount + " 个直接子文件夹将上移至根目录；仅属于该文件夹的 " + folderDissolveConfirmModal.disUncatCount + " 项素材将移至「未分类」。")
                            color: Theme.statusError
                            fontSize: Theme.fontSizeXs
                            fontWeight: Theme.weightRegular
                            wrap: true
                        }

                        MText {
                            Layout.fillWidth: true
                            text: "• 解散操作仅移除此文件夹层级，不会删除任何本地原图文件。"
                            color: Theme.textSecondary
                            fontSize: Theme.fontSizeXs
                            fontWeight: Theme.weightRegular
                            wrap: true
                        }
                    }
                }

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 8

                    Item { Layout.fillWidth: true }

                    MButton {
                        text: "取消"
                        variant: "ghost"
                        onClicked: root.folderDissolveConfirmOpen = false
                    }

                    MButton {
                        text: "确认解散文件夹"
                        variant: "danger"
                        onClicked: {
                            const fid = folderDissolveConfirmModal.disFolderId
                            root.folderDissolveConfirmOpen = false
                            if (fid.length > 0) {
                                OrganizeController.dissolveFolder(fid)
                            }
                        }
                    }
                }
            }
        }
        FolderActionModal { id: folderActionModal; objectName: "folderActionModal"; onClosed: folderActionModal.open = false }
        FolderColorPickerModal { id: folderColorPickerModal; objectName: "folderColorPickerModal"; onClosed: folderColorPickerModal.open = false }
        Loader {
            anchors.fill: parent
            z: 80
            active: root.pluginModalOpen
            sourceComponent: Component {
                PluginManagerModal {
                    open: true
                    selectedAssetIds: galleryView.selectedAssetIds
                    onClosed: root.pluginModalOpen = false
                }
            }
        }
        Loader {
            anchors.fill: parent
            z: 80
            active: root.syncModalOpen
            sourceComponent: Component {
                SyncModal {
                    open: true
                    onClosed: root.syncModalOpen = false
                }
            }
        }
        Loader {
            id: ctxOverlays
            anchors.fill: parent
            z: 70
            active: false

            readonly property bool anyModalOpen: item ? Boolean(item.anyModalOpen) : false
            readonly property bool compareOpen: item ? Boolean(item.compareOpen) : false

            function ensureLoaded(): void { if (!active) active = true }
            function dismissTop(): bool { return item ? Boolean(item.dismissTop()) : false }
            function closeAllPopups(): void { if (item) item.closeAllPopups() }
            function openRename(ids: var): void { ensureLoaded(); if (item) item.openRename(ids) }
            function openConvertFormat(ids: var, fmt: string): void { ensureLoaded(); if (item) item.openConvertFormat(ids, fmt) }
            function openCompare(ids: var): void { ensureLoaded(); if (item) item.openCompare(ids) }
            function openPinnedPreview(assetId: string): void { ensureLoaded(); if (item) item.openPinnedPreview(assetId) }
            function openBoardRefs(assetId: string): void { ensureLoaded(); if (item) item.openBoardRefs(assetId) }
            function openSystemTrashConfirm(ids: var): void { ensureLoaded(); if (item) item.openSystemTrashConfirm(ids) }
            function openRelocateOffline(): void { ensureLoaded(); if (item) item.openRelocateOffline() }

            sourceComponent: Component {
                GalleryOverlaysHost {
                    anchors.fill: parent
                    onSelectionCleared: galleryView.clearSelection()
                }
            }
        }
        Loader {
            anchors.fill: parent
            z: 80
            active: root.preferencesModalOpen
            sourceComponent: Component {
                PreferencesModal {
                    activeTab: root.preferencesModalTab
                    open: true
                    onClosed: root.preferencesModalOpen = false
                }
            }
        }
        Loader {
            anchors.fill: parent
            z: 80
            active: root.duplicateStudioOpen
            sourceComponent: Component {
                DuplicateStudioModal {
                    open: true
                    onClosed: root.duplicateStudioOpen = false
                }
            }
        }
        Loader {
            anchors.fill: parent
            z: 80
            active: root.batchExportModalOpen
            sourceComponent: Component {
                BatchExportModal {
                    pendingAssetIds: root.batchExportAssetIds
                    open: true
                    onClosed: root.batchExportModalOpen = false
                }
            }
        }
        Loader {
            anchors.fill: parent
            z: 80
            active: root.insightsModalOpen
            sourceComponent: Component {
                LibraryInsightsModal {
                    open: true
                    onClosed: root.insightsModalOpen = false
                    onJumpToSection: (sec) => {
                        AppShellController.activePage = "gallery"
                        LibraryController.selectSection(sec)
                    }
                    onOpenDuplicateStudio: root.duplicateStudioOpen = true
                }
            }
        }
        Loader {
            id: commandPalette
            anchors.fill: parent
            z: 85
            active: false

            readonly property bool open: item ? Boolean(item.open) : false

            function openPalette(): void {
                if (!active) active = true
                if (item) item.openPalette()
            }
            function closePalette(): void {
                if (item) item.closePalette()
            }

            sourceComponent: Component {
                CommandPaletteModal {
                    anchors.fill: parent
                    selectedAssetIds: galleryView.selectedAssetIds
                    onTriggerAction: (act) => {
                        if (act === "shuffle") { AppShellController.activePage = "gallery"; LibraryController.shuffleGallery() }
                        else if (act === "duplicates") root.duplicateStudioOpen = true
                        else if (act === "insights") root.insightsModalOpen = true
                        else if (act === "batchExport") root.openBatchExport(galleryView.selectedAssetIds)
                        else if (act === "toggleFilterBar") { AppShellController.activePage = "gallery"; AppShellController.toggleFilterBar() }
                        else if (act === "toggleHue") { AppShellController.activePage = "gallery"; AppShellController.toggleHueExplorer() }
                        else if (act === "toggleTheme") Theme.toggleTheme()
                        else if (act === "import") root.importModalOpen = true
                        else if (act === "sync") root.syncModalOpen = true
                        else if (act === "plugins") root.pluginModalOpen = true
                        else if (act === "resetFilters") root.resetAllFilters()
                    }
                }
            }
        }
        PluginActionDialog {
            id: pluginActionDialog
            z: 95
            onClosed: pluginActionDialog.open = false
        }
        Connections {
            target: PluginController
            function onActionInputRequested(pluginId: string, actionId: string, actionMeta: var, assetIds: var, placement: string, pluginSettings: var): void {
                pluginActionDialog.openForRequest(pluginId, actionId, actionMeta, assetIds, placement, pluginSettings)
            }
        }
    }
}
