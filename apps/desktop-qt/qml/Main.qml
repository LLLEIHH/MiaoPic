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
    property bool inspectorLoaderWarm: false
    property bool boardSpaceHeld: false
    property bool boardSpacePanned: false

    readonly property bool anyModalOpen: root.preferencesModalOpen || root.pluginModalOpen
        || root.syncModalOpen || root.libraryManagerModalOpen || root.importModalOpen
        || root.duplicateStudioOpen || root.insightsModalOpen || root.batchExportModalOpen
        || root.trashConfirmOpen || root.folderDeleteConfirmOpen || root.folderDissolveConfirmOpen
        || folderActionModal.open || folderColorPickerModal.open || indexedFolderActionModal.open
        || LibraryController.lockConflictOpen || commandPalette.open
        || pluginActionDialog.open || ctxOverlays.anyModalOpen
    readonly property bool shortcutBaseOk: !root.anyModalOpen && !root.isEditingText() && !AppShellController.shortcutRecording
    readonly property bool galleryShortcutOk: root.shortcutBaseOk && root.pageIndex() === 0 && !lightbox.open
    readonly property bool boardShortcutOk: root.shortcutBaseOk && root.pageIndex() === 1 && !lightbox.open
    readonly property bool lightboxShortcutOk: root.shortcutBaseOk && lightbox.open

    function boardCall(act: string): void {
        if (boardLoader.item) boardLoader.item.handleBoardAction(act)
    }

    component ModalLoader: Loader { anchors.fill: parent; z: 80 }

    function openBatchExport(ids: var): void {
        if (!ids || ids.length === 0) {
            AppShellController.showToast("请先选择至少 1 项素材再执行批量导出", "info")
            return
        }
        root.batchExportAssetIds = ids
        root.batchExportModalOpen = true
    }

    onClosing: ctxOverlays.closeAllPopups()
    onActiveChanged: if (!active) root.boardSpaceHeld = false

    function isEditingText(): bool {
        const f = root.activeFocusItem
        return f !== null && (f instanceof TextInput || f instanceof TextEdit)
    }

    function pageIndex(): int { return AppShellController.activePage === "board" ? 1 : 0 }

    function resetAllFilters(): void {
        root.activeRailTab = "all"
        AppShellController.activePage = "gallery"
        AppShellController.hueExplorerOpen = false
        AppShellController.filterBarOpen = false
        topSearchHud.clearOmniBar()
        LibraryController.resetAllFilters()
    }

    function applyQuickRating(stars: int): void {
        if (root.pageIndex() !== 0 || LibraryController.readOnly || LibraryController.activeSection === "trash") return
        if (lightbox.open && lightbox.currentAssetId.length > 0) OrganizeController.setRating([lightbox.currentAssetId], stars)
        else if (galleryView.selectedAssetIds && galleryView.selectedAssetIds.length > 0) OrganizeController.setRating(galleryView.selectedAssetIds, stars)
    }

    function openLightboxAtSelection(): void {
        if (root.pageIndex() !== 0 || LibraryController.currentAssetCount <= 0) return
        lightbox.openAt(galleryView.selectedCardIndex >= 0 ? galleryView.selectedCardIndex : 0)
    }

    function handleGalleryContextAction(act: string, payload: var): void {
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

    function handleEscape(): void {
        // PluginActionDialog 必须位于 seqEscape 首位，确保插件弹窗优先关闭
        if (pluginActionDialog.open) { pluginActionDialog.open = false; return }
        if (commandPalette.open) { commandPalette.closePalette(); return }
        if (root.duplicateStudioOpen) { root.duplicateStudioOpen = false; return }
        if (root.insightsModalOpen) { root.insightsModalOpen = false; return }
        if (root.batchExportModalOpen) { root.batchExportModalOpen = false; return }
        if (LibraryController.lockConflictOpen) { LibraryController.dismissLockConflict(); return }
        if (ctxOverlays.dismissTop()) return
        if (root.trashConfirmOpen) { root.trashConfirmOpen = false; return }
        if (root.folderDeleteConfirmOpen) { root.folderDeleteConfirmOpen = false; return }
        if (root.folderDissolveConfirmOpen) { root.folderDissolveConfirmOpen = false; return }
        if (indexedFolderActionModal.open) { indexedFolderActionModal.cancelAndClose(); return }
        if (folderColorPickerModal.open) { folderColorPickerModal.open = false; return }
        if (folderActionModal.open) { folderActionModal.open = false; return }
        if (root.libraryManagerModalOpen) { root.libraryManagerModalOpen = false; return }
        if (root.importModalOpen) { root.importModalOpen = false; return }
        if (root.pluginModalOpen) { root.pluginModalOpen = false; return }
        if (root.syncModalOpen) { root.syncModalOpen = false; return }
        if (root.preferencesModalOpen) { root.preferencesModalOpen = false; return }
        if (LibraryController.inlineFolderCreateActive) { LibraryController.cancelInlineCreateFolder(); return }
        if (appSidebar.isInlineRenaming()) { appSidebar.cancelInlineRename(); return }
        if (root.isEditingText()) { topSearchHud.blurOmniBar(); shellRoot.forceActiveFocus(); return }
        if (boardLoader.item && boardLoader.item.cropOverlayActive) { boardLoader.item.cancelCrop(); return }
        if (lightbox.open) { lightbox.close(); return }
        if (galleryView.selectedCount > 0) { galleryView.clearSelection(); return }
        if (bottomDock.popoverOpen) { bottomDock.closePopovers(); return }
        if (AppShellController.filterBarOpen) { AppShellController.filterBarOpen = false; return }
        if (AppShellController.hueExplorerOpen) { AppShellController.hueExplorerOpen = false; return }
        if (AppShellController.inspectorOpen) AppShellController.inspectorOpen = false
    }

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
        onTriggered: if (root.pageIndex() !== 1) root.boardLoaderWarm = false
    }

    // 冷启动后静默预热属性检查器，消除首次唤出时的 QML 实例化帧卡顿
    Timer {
        id: inspectorWarmTimer
        interval: 650
        running: true
        repeat: false
        onTriggered: root.inspectorLoaderWarm = true
    }

    Connections {
        target: AppShellController
        function onActivePageChanged(): void {
            if (AppShellController.activePage === "board") { boardUnloadTimer.stop(); root.boardLoaderWarm = true }
            else if (root.boardLoaderWarm) boardUnloadTimer.restart()
        }
        function onCanvasFocusRequested(): void { shellRoot.forceActiveFocus() }
        function onNavigationBackRequested(): void { if (!lightbox.open && !root.anyModalOpen && root.pageIndex() === 0) LibraryController.goBack() }
        function onNavigationForwardRequested(): void { if (!lightbox.open && !root.anyModalOpen && root.pageIndex() === 0) LibraryController.goForward() }
    }

    Connections {
        target: LibraryController
        function onAssetLocateReady(idx: int, assetId: string): void {
            AppShellController.activePage = "gallery"
            Qt.callLater(() => {
                if (idx >= 0) galleryView.scrollToAndSelectIndex(idx)
            })
        }
    }

    // ---- 全局键盘快捷键契约（绑定至 ShortcutRegistry 单一真相源；输入文本或弹窗打开时自动避让） ----
    Shortcut {
        sequence: ShortcutRegistry.seqCommandPalette
        enabled: (!root.anyModalOpen || commandPalette.open) && !AppShellController.shortcutRecording
        onActivated: {
            if (root.boardShortcutOk && BoardController.selectedCount >= 2 && !LibraryController.readOnly) {
                root.boardCall("arrangeCompact")
            } else {
                commandPalette.openPalette()
            }
        }
    }
    Shortcut { sequence: ShortcutRegistry.seqCommandPaletteAlt; enabled: root.shortcutBaseOk && !lightbox.open; onActivated: commandPalette.openPalette() }
    Shortcut { sequence: ShortcutRegistry.seqNavBack; enabled: !root.anyModalOpen && !lightbox.open && root.pageIndex() === 0; onActivated: LibraryController.goBack() }
    Shortcut { sequence: ShortcutRegistry.seqNavForward; enabled: !root.anyModalOpen && !lightbox.open && root.pageIndex() === 0; onActivated: LibraryController.goForward() }
    Shortcut {
        sequence: ShortcutRegistry.seqToggleTheme
        enabled: root.shortcutBaseOk
        onActivated: {
            if (root.boardShortcutOk && !LibraryController.readOnly) root.boardCall("newText")
            else Theme.toggleTheme()
        }
    }
    Shortcut { sequence: ShortcutRegistry.seqSearchFocus; enabled: !root.anyModalOpen; onActivated: { if (lightbox.open) lightbox.close(); topSearchHud.focusOmniBar() } }
    Shortcut { sequence: ShortcutRegistry.seqSearchFocusAlt; enabled: root.shortcutBaseOk && !lightbox.open; onActivated: topSearchHud.focusOmniBar() }
    Shortcut { sequence: ShortcutRegistry.seqToggleSidebar; enabled: root.shortcutBaseOk; onActivated: lightbox.open ? lightbox.lbCall("cycleBg") : AppShellController.toggleSidebar() }
    Shortcut {
        sequence: ShortcutRegistry.seqToggleSidebarAlt
        enabled: root.shortcutBaseOk && !lightbox.open
        onActivated: {
            if (root.boardShortcutOk && BoardController.selectedCount > 0 && !LibraryController.readOnly) root.boardCall("layerDown")
            else AppShellController.toggleSidebar()
        }
    }
    Shortcut { sequence: ShortcutRegistry.seqToggleInspector; enabled: root.shortcutBaseOk; onActivated: AppShellController.toggleInspector() }
    Shortcut {
        sequence: ShortcutRegistry.seqCopyBitmap
        enabled: root.shortcutBaseOk
        onActivated: {
            if (root.pageIndex() === 1 && !lightbox.open) { root.boardCall("copy"); return }
            if (lightbox.open && lightbox.currentAssetId.length > 0) TransferController.copyBitmapToClipboard(lightbox.currentAssetId)
            else if (galleryView.selectedAssetIds && galleryView.selectedAssetIds.length > 0) TransferController.copyBitmapToClipboard(galleryView.selectedAssetIds[0])
        }
    }
    Shortcut {
        sequence: ShortcutRegistry.seqPasteImport
        enabled: root.galleryShortcutOk || root.boardShortcutOk
        onActivated: root.pageIndex() === 1 ? root.boardCall("paste") : ImportController.pasteFromClipboard()
    }
    Shortcut {
        sequence: ShortcutRegistry.seqSelectAll
        enabled: root.galleryShortcutOk || root.boardShortcutOk
        onActivated: root.pageIndex() === 1 ? root.boardCall("selectAll") : galleryView.selectAll()
    }
    Shortcut { sequence: ShortcutRegistry.seqOpenLightbox; enabled: root.shortcutBaseOk && root.pageIndex() === 0; onActivated: lightbox.open ? lightbox.close() : root.openLightboxAtSelection() }
    Shortcut { sequence: ShortcutRegistry.seqLightboxPrev; enabled: root.lightboxShortcutOk; onActivated: lightbox.lbCall("prev") }
    Shortcut { sequence: ShortcutRegistry.seqLightboxNext; enabled: root.lightboxShortcutOk; onActivated: lightbox.lbCall("next") }
    Shortcut {
        sequence: ShortcutRegistry.seqLightboxMirrorX
        enabled: root.lightboxShortcutOk || (root.boardShortcutOk && BoardController.selectedCount > 0 && !LibraryController.readOnly)
        onActivated: lightbox.open ? lightbox.lbToggle("mirrorX") : root.boardCall("flipH")
    }
    Shortcut { sequence: ShortcutRegistry.seqLightboxMirrorY; enabled: root.lightboxShortcutOk; onActivated: lightbox.lbToggle("mirrorY") }
    Shortcut { sequence: ShortcutRegistry.seqLightboxRotateCw; enabled: root.lightboxShortcutOk; onActivated: lightbox.lbCall("rotateCw") }
    Shortcut { sequence: ShortcutRegistry.seqLightboxRotateCcw; enabled: root.lightboxShortcutOk; onActivated: lightbox.lbCall("rotateCcw") }
    Shortcut { sequence: ShortcutRegistry.seqLightboxGrid; enabled: root.lightboxShortcutOk; onActivated: lightbox.lbCall("cycleGrid") }
    Shortcut { sequence: ShortcutRegistry.seqLightboxGrayscale; enabled: root.lightboxShortcutOk; onActivated: lightbox.lbToggle("grayscaleMode") }
    Shortcut { sequence: ShortcutRegistry.seqLightboxEyedropper; enabled: root.lightboxShortcutOk; onActivated: lightbox.lbCall("toggleEyedropper") }
    Shortcut { sequence: ShortcutRegistry.seqLightboxAnnotate; enabled: root.lightboxShortcutOk; onActivated: lightbox.lbCall("toggleAnnotate") }
    Shortcut { sequence: ShortcutRegistry.seqLightboxSlideshow; enabled: root.lightboxShortcutOk; onActivated: lightbox.lbCall("toggleSlideshow") }
    Shortcut { sequence: ShortcutRegistry.seqLightboxLockZoom; enabled: root.lightboxShortcutOk; onActivated: lightbox.lbToggle("lockZoom") }
    Shortcut {
        sequence: ShortcutRegistry.seqToggleFilterBar
        enabled: root.shortcutBaseOk
        onActivated: {
            if (lightbox.open) lightbox.lbToggle("filmstripOpen")
            else if (root.boardShortcutOk && !LibraryController.readOnly) root.boardCall("newFrame")
            else if (root.pageIndex() === 0) AppShellController.toggleFilterBar()
        }
    }
    Shortcut {
        sequence: ShortcutRegistry.seqDelete
        enabled: root.shortcutBaseOk && !LibraryController.readOnly && !lightbox.open
        onActivated: {
            if (root.pageIndex() === 1) { BoardController.deleteSelectedNodes(); return }
            if (root.pageIndex() !== 0) return
            const ids = galleryView.selectedAssetIds
            if (!ids || ids.length === 0) return
            if (LibraryController.activeSection === "trash") {
                root.trashConfirmAssetIds = ids; root.trashConfirmOpen = true
            } else {
                const ctxFid = LibraryController.activeSection === "folder" ? LibraryController.activeFolderId : ""
                OrganizeController.requestRemoveAssets(ids, LibraryController.libraryMode === "indexed" ? "index_only" : "trash", ctxFid)
                galleryView.clearSelection()
            }
        }
    }
    Shortcut {
        sequence: ShortcutRegistry.seqSystemTrash
        enabled: root.galleryShortcutOk && !LibraryController.readOnly
        onActivated: {
            if (galleryView.selectedAssetIds.length === 0) return
            if (LibraryController.libraryMode === "indexed") {
                const ctxFid = LibraryController.activeSection === "folder" ? LibraryController.activeFolderId : ""
                OrganizeController.requestRemoveAssets(galleryView.selectedAssetIds, "system_trash", ctxFid)
            } else {
                ctxOverlays.openSystemTrashConfirm(galleryView.selectedAssetIds)
            }
        }
    }
    Shortcut {
        sequence: ShortcutRegistry.seqRename
        enabled: (root.galleryShortcutOk || root.boardShortcutOk) && !LibraryController.readOnly
        onActivated: {
            if (root.pageIndex() === 1) { root.boardCall("editFrame"); return }
            const hasFolder = LibraryController.activeSection === "folder" && LibraryController.activeFolderId.length > 0
            const hasAssets = galleryView.selectedAssetIds && galleryView.selectedAssetIds.length > 0
            if (hasFolder && (!hasAssets || root.lastFocusScope === "folder")) {
                if (AppShellController.sidebarCollapsed) AppShellController.sidebarCollapsed = false
                if (root.activeRailTab !== "all" && root.activeRailTab !== "folders") root.activeRailTab = "folders"
                appSidebar.beginInlineRenameActiveFolder()
            } else if (hasAssets) {
                ctxOverlays.openRename(galleryView.selectedAssetIds)
            }
        }
    }
    Shortcut { sequence: ShortcutRegistry.seqExportSelected; enabled: root.galleryShortcutOk; onActivated: if (galleryView.selectedAssetIds.length > 0) galleryView.openExportDialog(galleryView.selectedAssetIds) }
    Shortcut { sequence: ShortcutRegistry.seqBoardUndo; enabled: root.shortcutBaseOk && root.pageIndex() === 1; onActivated: BoardController.undo() }
    Shortcut { sequence: ShortcutRegistry.seqBoardRedo; enabled: root.shortcutBaseOk && root.pageIndex() === 1; onActivated: BoardController.redo() }
    Shortcut { sequence: ShortcutRegistry.seqBoardRedoAlt; enabled: root.shortcutBaseOk && root.pageIndex() === 1; onActivated: BoardController.redo() }
    Shortcut { sequence: "Ctrl+D"; enabled: root.boardShortcutOk && !LibraryController.readOnly; onActivated: root.boardCall("clone") }
    Shortcut { sequence: "Ctrl+G"; enabled: root.boardShortcutOk && !LibraryController.readOnly; onActivated: root.boardCall("wrapFrame") }
    Shortcut { sequence: "Ctrl+Shift+G"; enabled: root.boardShortcutOk && !LibraryController.readOnly; onActivated: root.boardCall("ungroupFrame") }
    Shortcut { sequence: "Ctrl+L"; enabled: root.boardShortcutOk && !LibraryController.readOnly; onActivated: root.boardCall("toggleLock") }
    Shortcut { sequence: "]"; enabled: root.boardShortcutOk && BoardController.selectedCount > 0 && !LibraryController.readOnly; onActivated: root.boardCall("layerUp") }
    Shortcut { sequence: "Return"; enabled: root.boardShortcutOk && BoardController.hasSelectedTextNode && !LibraryController.readOnly; onActivated: root.boardCall("editText") }
    Shortcut {
        sequence: ShortcutRegistry.seqRate0
        enabled: root.shortcutBaseOk
        onActivated: {
            if (lightbox.open) lightbox.lbCall("resetFit")
            else if (root.boardShortcutOk) root.boardCall("fitAll")
            else root.applyQuickRating(0)
        }
    }
    Shortcut {
        sequence: ShortcutRegistry.seqRate1
        enabled: root.shortcutBaseOk
        onActivated: {
            if (lightbox.open) lightbox.lbCall("setActualSize")
            else if (root.boardShortcutOk) root.boardCall("zoom100")
            else root.applyQuickRating(1)
        }
    }
    Shortcut { sequence: ShortcutRegistry.seqRate2; enabled: root.shortcutBaseOk; onActivated: root.applyQuickRating(2) }
    Shortcut { sequence: ShortcutRegistry.seqRate3; enabled: root.shortcutBaseOk; onActivated: root.applyQuickRating(3) }
    Shortcut { sequence: ShortcutRegistry.seqRate4; enabled: root.shortcutBaseOk; onActivated: root.applyQuickRating(4) }
    Shortcut { sequence: ShortcutRegistry.seqRate5; enabled: root.shortcutBaseOk; onActivated: root.applyQuickRating(5) }
    Shortcut { sequence: ShortcutRegistry.seqEscape; enabled: !AppShellController.shortcutRecording; onActivated: root.handleEscape() }

    Item {
        id: shellRoot
        objectName: "shellBackdropRoot"
        anchors.fill: parent
        focus: true

        Keys.onPressed: (ev) => {
            if (ev.key === Qt.Key_Space && !ev.isAutoRepeat && root.pageIndex() === 1 && !root.isEditingText() && !lightbox.open) {
                root.boardSpaceHeld = true
                root.boardSpacePanned = false
            }
        }
        Keys.onReleased: (ev) => {
            if (ev.key === Qt.Key_Space && !ev.isAutoRepeat) {
                const wasHeld = root.boardSpaceHeld
                const panned = root.boardSpacePanned || (boardLoader.item && boardLoader.item.canvasPanning)
                root.boardSpaceHeld = false
                root.boardSpacePanned = false
                if (wasHeld && !panned && root.boardShortcutOk && boardLoader.item) {
                    boardLoader.item.openSelectedImageLightbox()
                }
            }
        }

        // ---- 16:9 宽屏主骨架：48px 极窄导轨 + 184px 常驻紧凑抽屉 + ~88% 全高主画布 ----
        RowLayout {
            id: workspaceBackdrop
            anchors.fill: parent
            spacing: 0

            AppRail {
                Layout.fillHeight: true
                activeRailTab: root.activeRailTab
                onSelectRailTab: (tabId) => { root.activeRailTab = tabId }
                onOpenSyncModal: root.syncModalOpen = true
                onOpenPluginModal: root.pluginModalOpen = true
                onOpenPreferencesModal: { root.preferencesModalTab = "appearance"; root.preferencesModalOpen = true }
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

                readonly property real inspectorFullReservedWidth: Theme.inspectorWidth + 12
                // 打开灯箱期间保持画廊预留宽度不变，防止底层瀑布流在平滑淡入/淡出动画背后发生列宽重排跳动
                readonly property real inspectorTargetReservedWidth: AppShellController.inspectorOpen
                    ? inspectorFullReservedWidth : 0
                property real inspectorReservedWidth: 0
                property real inspectorTransitionStart: 0
                property real inspectorTransitionEnd: 0
                property bool inspectorAnimCancelled: false
                readonly property real inspectorTransitionProgress: {
                    const span = inspectorTransitionEnd - inspectorTransitionStart
                    if (!inspectorWidthAnim.running || Math.abs(span) < 0.5) return 1.0
                    return Math.max(0.0, Math.min(1.0, (inspectorReservedWidth - inspectorTransitionStart) / span))
                }

                Component.onCompleted: canvasArea.inspectorReservedWidth = canvasArea.inspectorTargetReservedWidth

                NumberAnimation {
                    id: inspectorWidthAnim
                    target: canvasArea
                    property: "inspectorReservedWidth"
                    duration: Theme.animNormal
                    easing.type: Easing.OutCubic
                    onFinished: if (!canvasArea.inspectorAnimCancelled) galleryView.finishInspectorTransition()
                }

                onInspectorTargetReservedWidthChanged: {
                    const targetW = canvasArea.inspectorTargetReservedWidth
                    if (Math.abs(canvasArea.inspectorReservedWidth - targetW) < 0.5) {
                        canvasArea.inspectorAnimCancelled = true
                        inspectorWidthAnim.stop()
                        canvasArea.inspectorAnimCancelled = false
                        canvasArea.inspectorReservedWidth = targetW
                        galleryView.finishInspectorTransition()
                        return
                    }
                    canvasArea.inspectorAnimCancelled = true
                    inspectorWidthAnim.stop()
                    canvasArea.inspectorAnimCancelled = false
                    canvasArea.inspectorTransitionStart = canvasArea.inspectorReservedWidth
                    canvasArea.inspectorTransitionEnd = targetW
                    galleryView.beginInspectorTransition(Math.max(100, canvasArea.width - targetW - 26))
                    inspectorWidthAnim.from = canvasArea.inspectorReservedWidth
                    inspectorWidthAnim.to = targetW
                    inspectorWidthAnim.start()
                }

                Item {
                    id: stageBackdrop
                    anchors.fill: parent

                    Rectangle {
                        anchors.fill: parent
                        color: Theme.bgCanvas
                        Behavior on color { ColorAnimation { duration: Theme.animNormal } }
                    }

                    StackLayout {
                        id: stageContent
                        anchors { top: parent.top; bottom: parent.bottom; left: parent.left; right: parent.right; rightMargin: canvasArea.inspectorReservedWidth }
                        currentIndex: root.pageIndex()

                        GalleryShellView {
                            id: galleryView
                            objectName: "galleryView"
                            galleryPaused: lightbox.open || ctxOverlays.compareOpen
                            inspectorTransitionProgress: canvasArea.inspectorTransitionProgress
                            onSelectedCountChanged: if (selectedCount > 0) root.lastFocusScope = "gallery"
                            topSafeInset: Theme.galleryTopSafe
                                + (AppShellController.filterBarOpen ? 54 : 0)
                                + (AppShellController.hueExplorerOpen ? 48 : 0)
                            bottomSafeInset: Theme.galleryBottomSafe
                            onOpenImportModal: root.importModalOpen = true
                            onOpenPerformanceSettings: { root.preferencesModalTab = "performance"; root.preferencesModalOpen = true }
                            onRequestSaveSmartFolder: (q) => folderActionModal.openAction("createSmartFolder", "", "", q)
                            onRequestClearSearch: topSearchHud.clearOmniBar()
                            onRequestOpenLightbox: (idx) => lightbox.openAt(idx)
                            onRequestContextAction: (act, payload) => root.handleGalleryContextAction(act, payload)
                        }

                        Loader {
                            id: boardLoader
                            active: root.boardLoaderWarm || root.pageIndex() === 1
                            sourceComponent: Component {
                                BoardView {
                                    topHudOffset: Theme.galleryTopSafe
                                    spaceHeld: root.boardSpaceHeld
                                    onCanvasPanningChanged: if (canvasPanning && root.boardSpaceHeld) root.boardSpacePanned = true
                                    onRequestOpenLightboxAsset: (aid, meta) => lightbox.openAssetFromBoard(aid, meta)
                                    onRequestLocateInLibrary: (aid) => LibraryController.locateAssetInLibrary(aid)
                                    onRequestCompareAssets: (ids) => ctxOverlays.openCompare(ids)
                                    onRequestRelocateOffline: ctxOverlays.openRelocateOffline()
                                }
                            }
                        }
                    }
                }

                // 顶部 44px 悬浮长条磨砂搜索 HUD（始终保持原位与满宽，不随检查器唤出左移）
                TopSearchHud {
                    id: topSearchHud
                    objectName: "topSearchHud"
                    visible: !lightbox.fullyOpaque && !ctxOverlays.compareOpen
                    enabled: !lightbox.open
                    anchors { top: parent.top; left: parent.left; right: parent.right; margins: 12 }
                    z: 30
                    backdropSource: stageBackdrop
                    windowRoot: shellRoot
                    onOmniSubmitted: (q) => {
                        if (q.length > 0) { AppShellController.activePage = "gallery"; LibraryController.setSearchQuery(q) }
                        else LibraryController.clearSearchQuery()
                    }
                    onOmniSaveSmartFolder: (q) => { topSearchHud.blurOmniBar(); folderActionModal.openAction("createSmartFolder", "", "", q) }
                    onResetBreadcrumb: root.resetAllFilters()
                    onOpenCommandPalette: commandPalette.openPalette()
                    onOpenInsightsModal: root.insightsModalOpen = true
                }

                // v3 多维视觉分面筛选条（按需 Loader 懒加载：冷启动零 GlassSurface/ShaderEffect 实例化）
                Loader {
                    id: visualFilterBar
                    active: root.pageIndex() === 0 && !lightbox.fullyOpaque && AppShellController.filterBarOpen
                    visible: active
                    enabled: !lightbox.open
                    anchors { top: topSearchHud.bottom; left: parent.left; right: parent.right; topMargin: 8; leftMargin: 12; rightMargin: 12 + canvasArea.inspectorReservedWidth }
                    height: item ? item.implicitHeight : 0
                    z: 29
                    sourceComponent: Component {
                        VisualFilterBar { anchors { left: parent.left; right: parent.right } backdropSource: stageBackdrop }
                    }
                }

                // 跨目录色相探索悬浮条（按需 Loader 懒加载）
                Loader {
                    id: hueBar
                    active: root.pageIndex() === 0 && !lightbox.fullyOpaque && AppShellController.hueExplorerOpen
                    visible: active
                    enabled: !lightbox.open
                    anchors { top: visualFilterBar.visible ? visualFilterBar.bottom : topSearchHud.bottom; left: parent.left; right: parent.right; topMargin: 8; leftMargin: 12; rightMargin: 12 + canvasArea.inspectorReservedWidth }
                    height: item ? item.implicitHeight : 0
                    z: 28
                    sourceComponent: Component {
                        HueExplorerBar {
                            anchors { left: parent.left; right: parent.right }
                            backdropSource: stageBackdrop
                            onColorChosen: (tok) => { topSearchHud.applyOmniHint(tok); topSearchHud.blurOmniBar(); shellRoot.forceActiveFocus() }
                            onClearRequested: topSearchHud.clearOmniBar()
                        }
                    }
                }

                // 多选批处理 HUD（按需 Loader 懒加载）
                Loader {
                    id: multiSelectBar
                    readonly property bool shouldShow: (LibraryController.activeSection === "trash" && galleryView.selectedCount >= 1) || galleryView.selectedCount >= 2
                    active: root.pageIndex() === 0 && !lightbox.fullyOpaque && shouldShow
                    visible: active
                    enabled: !lightbox.open
                    anchors { horizontalCenter: parent.horizontalCenter; horizontalCenterOffset: -canvasArea.inspectorReservedWidth * 0.5; bottom: parent.bottom; bottomMargin: 68 }
                    width: item ? item.implicitWidth : 0
                    height: item ? item.implicitHeight : 0
                    z: 24
                    sourceComponent: Component {
                        MultiSelectBar {
                            backdropSource: stageBackdrop
                            selectedAssetIds: galleryView.selectedAssetIds
                            onRequestClearSelection: galleryView.clearSelection()
                            onRequestSelectAll: galleryView.selectAll()
                            onRequestOpenTrashConfirm: (ids) => { root.trashConfirmAssetIds = ids; root.trashConfirmOpen = true }
                            onRequestCompare: (ids) => ctxOverlays.openCompare(ids)
                            onRequestBatchExport: (ids) => root.openBatchExport(ids)
                        }
                    }
                }

                // 底部 Dock 上方半透明圆角矩形导出成功提示
                DockNoticeBanner {
                    id: dockNoticeBanner
                    anchors {
                        horizontalCenter: parent.horizontalCenter
                        horizontalCenterOffset: -canvasArea.inspectorReservedWidth * 0.5
                        bottom: parent.bottom
                        bottomMargin: multiSelectBar.visible ? (68 + multiSelectBar.height + 10) : (bottomDock.visible ? (14 + bottomDock.height + 12) : 24)
                    }
                    z: 32
                    backdropSource: stageBackdrop
                    maxWidth: Math.max(240, Math.min(560, canvasArea.width - canvasArea.inspectorReservedWidth - 48))
                    message: AppShellController.dockNoticeText
                    triggerSeq: AppShellController.dockNoticeSeq
                    Behavior on anchors.bottomMargin { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }
                }

                // 底部 46px 常驻悬浮磨砂 Dock
                BottomDock {
                    id: bottomDock
                    visible: root.pageIndex() === 0 && !lightbox.fullyOpaque
                    enabled: !lightbox.open
                    anchors { horizontalCenter: parent.horizontalCenter; horizontalCenterOffset: -canvasArea.inspectorReservedWidth * 0.5; bottom: parent.bottom; bottomMargin: 14 }
                    z: bottomDock.popoverOpen ? 26 : 20
                    backdropSource: stageBackdrop
                    selectedCount: galleryView.selectedCount
                    selectedAssetIds: galleryView.selectedAssetIds
                    currentRating: (OrganizeController.activeDetail && OrganizeController.activeDetail.rating !== undefined) ? Number(OrganizeController.activeDetail.rating) : 0
                    onRequestOpenLightbox: root.openLightboxAtSelection()
                }
            }
        }

        // 灯箱关闭动画完全结束后延迟卸载（绝不在动画 onFinished 同步销毁自身，杜绝 Qt 动画 UAF 闪退）
        Timer {
            id: lightboxUnloadTimer
            interval: 5000
            repeat: false
            onTriggered: if (!lightbox.open && !lightbox.closing) lightbox.active = false
        }

        // 全屏沉浸式灯箱预览（卡片平滑缩放弹出 + 延迟安全卸载）
        Loader {
            id: lightbox
            anchors.fill: parent
            z: 55
            active: false

            readonly property bool open: item ? Boolean(item.open) : false
            readonly property bool closing: item ? Boolean(item.closing) : false
            readonly property bool fullyOpaque: item ? (Boolean(item.open) && Number(item.revealProgress) >= 0.98) : false
            readonly property int currentIndex: item ? Number(item.currentIndex) : -1
            readonly property string currentAssetId: item ? String(item.currentAssetId) : ""
            readonly property string currentThumbUrl: item ? String(item.currentThumbUrl) : ""

            function openAt(idx: int): void {
                lightboxUnloadTimer.stop()
                const originRect = (root.pageIndex() === 0) ? galleryView.cardMediaRectIn(idx, shellRoot) : null
                if (!active) active = true
                if (item) item.openAt(idx, originRect)
            }
            function openAssetFromBoard(assetId: string, nodeMeta: var): void {
                if (!assetId || assetId.length === 0) return
                const idx = LibraryController.indexForAssetId(assetId)
                if (idx >= 0) {
                    lightbox.openAt(idx)
                    return
                }
                lightboxUnloadTimer.stop()
                if (!active) active = true
                const libMeta = LibraryController.assetById(assetId)
                const fallbackMeta = {
                    id: assetId,
                    fileName: String(nodeMeta.fileName || ""),
                    ext: String(nodeMeta.assetExt || "").toUpperCase(),
                    absPath: "",
                    thumbUrl: String(nodeMeta.thumbUrl || ("image://miaopic-thumb/asset/" + assetId)),
                    previewUrl: String(nodeMeta.previewUrl || ("image://miaopic-preview/asset/" + assetId)),
                    naturalWidth: Number(nodeMeta.naturalWidth || 0),
                    naturalHeight: Number(nodeMeta.naturalHeight || 0),
                    isOffline: Boolean(nodeMeta.isOffline)
                }
                if (item) item.openStandalone((libMeta && libMeta.id) ? libMeta : fallbackMeta)
            }
            function close(): void {
                if (!item || !item.open) return
                const landed = Number(item.currentIndex)
                if (landed >= 0 && landed !== galleryView.selectedCardIndex) {
                    galleryView.scrollToAndSelectIndex(landed)
                }
                const targetRect = (landed >= 0 && root.pageIndex() === 0)
                    ? galleryView.cardMediaRectIn(landed, shellRoot) : null
                item.close(targetRect)
            }
            function lbCall(fn: string): void { if (item && typeof item[fn] === "function") item[fn]() }
            function lbToggle(prop: string): void { if (item) item[prop] = !item[prop] }

            sourceComponent: Component {
                LightboxOverlay {
                    anchors.fill: parent
                    occludedByOverlay: root.anyModalOpen || topSearchHud.omniFocused
                    onRequestClose: lightbox.close()
                    onCloseFinished: if (!lightbox.open) lightboxUnloadTimer.restart()
                }
            }
        }

        // 右侧纯色属性检查器面板（启动后静默预热并常驻，唤出/收起与缩略图缩放逐帧同步）
        Loader {
            id: floatingInspector
            width: Theme.inspectorWidth
            anchors {
                top: shellRoot.top; topMargin: Theme.galleryTopSafe
                bottom: shellRoot.bottom; bottomMargin: 14
                right: shellRoot.right; rightMargin: 12
            }
            z: 65
            active: root.inspectorLoaderWarm || AppShellController.inspectorOpen
            sourceComponent: Component {
                FloatingInspector {
                    anchors { top: parent.top; bottom: parent.bottom; right: parent.right }
                    pinnedMode: AppShellController.inspectorPinned && !lightbox.open
                    externalReveal: lightbox.open ? -1
                        : Math.max(0.0, Math.min(1.0, canvasArea.inspectorReservedWidth / Math.max(1, canvasArea.inspectorFullReservedWidth)))
                    externalSlideDistance: canvasArea.inspectorFullReservedWidth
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

        MToast {
            anchors { top: parent.top; horizontalCenter: parent.horizontalCenter; topMargin: Theme.galleryTopSafe }
            maxWidth: Math.max(240, parent.width - 32)
            z: 95
            message: AppShellController.toastText
            tone: AppShellController.toastTone
            triggerSeq: AppShellController.toastSeq
        }

        // Omni-Bar 实时键入语法与色彩提示浮层（按需 Loader 懒加载）
        Loader {
            active: topSearchHud.omniFocused && !lightbox.open
            z: 80
            width: Math.max(460, topSearchHud.omniBarWidth)
            x: Math.max(Theme.railWidth + 12, Math.min(shellRoot.width - width - 12, topSearchHud.omniSceneX + (topSearchHud.omniBarWidth - width) * 0.5))
            y: topSearchHud.omniSceneY + 8
            sourceComponent: Component {
                OmniHintPopover {
                    visible: true
                    backdropSource: stageBackdrop
                    width: parent.width
                    pendingText: topSearchHud.omniPendingText
                    fullQuery: topSearchHud.omniFullQuery
                    onHintChosen: (ins) => topSearchHud.applyOmniHint(ins)
                    onSaveSmartFolderRequested: (q) => { topSearchHud.blurOmniBar(); folderActionModal.openAction("createSmartFolder", "", "", q) }
                }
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
                color: Theme.textEmphasis; fontSize: Theme.fontSizeXs; fontWeight: Theme.weightEmphasis
            }
        }

        Connections {
            target: OrganizeController
            function onFolderDissolveConfirmRequested(plan: var): void { root.folderDissolvePlan = plan || ({}); root.folderDissolveConfirmOpen = true }
            function onFolderDeleteAssetsConfirmRequested(plan: var): void { root.folderDeletePlan = plan || ({}); root.folderDeleteConfirmOpen = true }
            function onIndexedMultiFolderConfirmRequested(plan: var): void { indexedFolderActionModal.openWithPlan(plan) }
            function onIndexedRealDeleteConfirmRequested(plan: var): void { indexedFolderActionModal.openWithPlan(plan) }
            function onSystemTrashProceedRequested(ids: var): void { ctxOverlays.openSystemTrashConfirm(ids) }
        }
        Connections {
            target: ImportController
            function onIndexedDuplicateImportConfirmRequested(plan: var): void { indexedFolderActionModal.openWithPlan(plan) }
        }
        Connections {
            target: PluginController
            function onActionInputRequested(pluginId: string, actionId: string, actionMeta: var, assetIds: var, placement: string, pluginSettings: var): void {
                pluginActionDialog.openForRequest(pluginId, actionId, actionMeta, assetIds, placement, pluginSettings)
            }
        }

        ModalLoader { z: 90; active: LibraryController.lockConflictOpen; sourceComponent: Component { LibraryLockModal {} } }
        ModalLoader {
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
        ModalLoader { active: root.importModalOpen; sourceComponent: Component { ImportModal { open: true; onClosed: root.importModalOpen = false } } }
        ModalLoader {
            active: root.trashConfirmOpen
            sourceComponent: Component {
                TrashConfirmModal { open: true; pendingAssetIds: root.trashConfirmAssetIds; onConfirmed: galleryView.clearSelection(); onClosed: root.trashConfirmOpen = false }
            }
        }
        ModalLoader {
            id: indexedFolderActionModal
            z: 82
            property bool open: false
            active: open
            function openWithPlan(plan: var): void { open = true; if (item) item.openWithPlan(plan); if (!item || !item.open) open = false }
            function cancelAndClose(): void { if (item) item.cancelAndClose(); open = false }
            sourceComponent: Component {
                IndexedFolderActionModal {
                    onSelectionCleared: galleryView.clearSelection()
                    onProceedSystemTrash: (ids) => ctxOverlays.openSystemTrashConfirm(ids)
                    onClosed: indexedFolderActionModal.open = false
                    onOpenChanged: if (!open) Qt.callLater(() => { if (!indexedFolderActionModal.item || !indexedFolderActionModal.item.open) indexedFolderActionModal.open = false })
                }
            }
        }
        ModalLoader {
            z: 82
            active: root.folderDeleteConfirmOpen
            sourceComponent: Component {
                MConfirmModal {
                    objectName: "folderDeleteConfirmModal"
                    readonly property string fid: root.folderDeletePlan.folderId ? String(root.folderDeletePlan.folderId) : ""
                    readonly property string fname: root.folderDeletePlan.folderName ? String(root.folderDeletePlan.folderName) : ""
                    readonly property int subCount: Number(root.folderDeletePlan.subfolderCount || 0)
                    readonly property int exclCount: Number(root.folderDeletePlan.exclusiveCount || 0)
                    readonly property int sharedCount: Number(root.folderDeletePlan.sharedCount || 0)

                    open: true
                    title: "确认删除文件夹及独占素材"
                    warningTitle: "即将删除文件夹「" + fname + "」" + (subCount > 0 ? ("（含 " + subCount + " 个子文件夹）") : "")
                    bullets: [
                        { text: "• 仅属于此文件夹的 " + exclCount + " 项素材：原文件将移入系统回收站，并从素材库移除。", danger: true },
                        { text: "• 同时属于其他文件夹的 " + sharedCount + " 项素材：仅从当前删除的文件夹中移除，其他文件夹内的素材保留不动。" }
                    ]
                    confirmText: exclCount > 0 ? "确认删除并移入系统回收站" : "确认删除文件夹"
                    onClosed: root.folderDeleteConfirmOpen = false
                    onPrimaryClicked: {
                        const target = fid
                        root.folderDeleteConfirmOpen = false
                        if (target.length > 0) OrganizeController.confirmDeleteFolderWithAssets(target)
                    }
                }
            }
        }
        ModalLoader {
            z: 82
            active: root.folderDissolveConfirmOpen
            sourceComponent: Component {
                MConfirmModal {
                    objectName: "folderDissolveConfirmModal"
                    readonly property string fid: root.folderDissolvePlan.folderId ? String(root.folderDissolvePlan.folderId) : ""
                    readonly property string fname: root.folderDissolvePlan.folderName ? String(root.folderDissolvePlan.folderName) : ""
                    readonly property string pname: root.folderDissolvePlan.parentName ? String(root.folderDissolvePlan.parentName) : ""
                    readonly property int childCount: Number(root.folderDissolvePlan.directChildFolderCount || 0)
                    readonly property int assetCount: Number(root.folderDissolvePlan.directAssetCount || 0)
                    readonly property int uncatCount: Number(root.folderDissolvePlan.uncategorizedAssetCount || 0)

                    open: true
                    title: "确认解散文件夹"
                    warningTitle: "即将解散文件夹「" + fname + "」"
                    bullets: [
                        {
                            text: pname.length > 0
                                ? ("• " + childCount + " 个直接子文件夹与 " + assetCount + " 项直属素材将上移至上一级文件夹「" + pname + "」。")
                                : ("• " + childCount + " 个直接子文件夹将上移至根目录；仅属于该文件夹的 " + uncatCount + " 项素材将移至「未分类」。"),
                            danger: true
                        },
                        { text: "• 解散操作仅移除此文件夹层级，不会删除任何本地原图文件。" }
                    ]
                    confirmText: "确认解散文件夹"
                    onClosed: root.folderDissolveConfirmOpen = false
                    onPrimaryClicked: {
                        const target = fid
                        root.folderDissolveConfirmOpen = false
                        if (target.length > 0) OrganizeController.dissolveFolder(target)
                    }
                }
            }
        }
        ModalLoader {
            id: folderActionModal
            objectName: "folderActionModal"
            z: 82
            property bool open: false
            active: open
            function openAction(mode: string, id: string, initialText: string, queryText: string): void {
                open = true; if (item) item.openAction(mode, id, initialText, queryText); if (!item || !item.open) open = false
            }
            function openCreateBoardWithAssets(ids: var): void {
                open = true; if (item) item.openCreateBoardWithAssets(ids); if (!item || !item.open) open = false
            }
            sourceComponent: Component {
                FolderActionModal {
                    onClosed: folderActionModal.open = false
                    onOpenChanged: if (!open) Qt.callLater(() => { if (!folderActionModal.item || !folderActionModal.item.open) folderActionModal.open = false })
                }
            }
        }
        ModalLoader {
            id: folderColorPickerModal
            objectName: "folderColorPickerModal"
            z: 82
            property bool open: false
            active: open
            function openForFolder(folderId: string, folderName: string, currentColor: string): void {
                open = true; if (item) item.openForFolder(folderId, folderName, currentColor); if (!item || !item.open) open = false
            }
            sourceComponent: Component {
                FolderColorPickerModal {
                    onClosed: folderColorPickerModal.open = false
                    onOpenChanged: if (!open) Qt.callLater(() => { if (!folderColorPickerModal.item || !folderColorPickerModal.item.open) folderColorPickerModal.open = false })
                }
            }
        }
        ModalLoader { active: root.pluginModalOpen; sourceComponent: Component { PluginManagerModal { open: true; backdropSource: workspaceBackdrop; selectedAssetIds: galleryView.selectedAssetIds; onClosed: root.pluginModalOpen = false } } }
        ModalLoader { active: root.syncModalOpen; sourceComponent: Component { SyncModal { open: true; onClosed: root.syncModalOpen = false } } }
        ModalLoader {
            id: ctxOverlays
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
            sourceComponent: Component { GalleryOverlaysHost { anchors.fill: parent; onSelectionCleared: galleryView.clearSelection() } }
        }
        ModalLoader { active: root.preferencesModalOpen; sourceComponent: Component { PreferencesModal { activeTab: root.preferencesModalTab; open: true; backdropSource: workspaceBackdrop; onClosed: root.preferencesModalOpen = false } } }
        ModalLoader { active: root.duplicateStudioOpen; sourceComponent: Component { DuplicateStudioModal { open: true; onClosed: root.duplicateStudioOpen = false } } }
        ModalLoader { active: root.batchExportModalOpen; sourceComponent: Component { BatchExportModal { pendingAssetIds: root.batchExportAssetIds; open: true; onClosed: root.batchExportModalOpen = false } } }
        ModalLoader {
            active: root.insightsModalOpen
            sourceComponent: Component {
                LibraryInsightsModal {
                    open: true
                    onClosed: root.insightsModalOpen = false
                    onJumpToSection: (sec) => { AppShellController.activePage = "gallery"; LibraryController.selectSection(sec) }
                    onOpenDuplicateStudio: root.duplicateStudioOpen = true
                }
            }
        }
        ModalLoader {
            id: commandPalette
            z: 85
            property bool open: false
            active: open
            function openPalette(): void { open = true; if (item) item.openPalette() }
            function closePalette(): void { if (item) item.closePalette(); open = false }
            sourceComponent: Component {
                CommandPaletteModal {
                    anchors.fill: parent
                    backdropSource: workspaceBackdrop
                    selectedAssetIds: galleryView.selectedAssetIds
                    onClosed: commandPalette.open = false
                    onTriggerAction: (act) => {
                        if (act === "closeLightbox") { if (lightbox.open) lightbox.close(); return }
                        if (act === "shuffle") { if (lightbox.open) lightbox.close(); AppShellController.activePage = "gallery"; LibraryController.shuffleGallery() }
                        else if (act === "duplicates") root.duplicateStudioOpen = true
                        else if (act === "insights") root.insightsModalOpen = true
                        else if (act === "batchExport") root.openBatchExport(galleryView.selectedAssetIds)
                        else if (act === "toggleFilterBar") { if (lightbox.open) lightbox.close(); AppShellController.activePage = "gallery"; AppShellController.toggleFilterBar() }
                        else if (act === "toggleHue") { if (lightbox.open) lightbox.close(); AppShellController.activePage = "gallery"; AppShellController.toggleHueExplorer() }
                        else if (act === "toggleTheme") Theme.toggleTheme()
                        else if (act === "import") root.importModalOpen = true
                        else if (act === "libraryManager") root.libraryManagerModalOpen = true
                        else if (act === "sync") root.syncModalOpen = true
                        else if (act === "plugins") root.pluginModalOpen = true
                        else if (act === "preferences") { root.preferencesModalTab = "appearance"; root.preferencesModalOpen = true }
                        else if (act === "resetFilters") { if (lightbox.open) lightbox.close(); root.resetAllFilters() }
                        else if (act.indexOf("section:") === 0) {
                            const sec = act.substring(8)
                            if (lightbox.open) lightbox.close()
                            AppShellController.activePage = "gallery"
                            if (sec === "orphans" || sec === "trash") root.activeRailTab = sec
                            else root.activeRailTab = "all"
                            LibraryController.selectSection(sec)
                        }
                    }
                }
            }
        }
        ModalLoader {
            id: pluginActionDialog
            z: 95
            property bool open: false
            active: open
            function openForRequest(pluginId: string, actionId: string, actionMeta: var, assetIds: var, placement: string, pluginSettings: var): void {
                open = true
                if (item) item.openForRequest(pluginId, actionId, actionMeta, assetIds, placement, pluginSettings)
                if (!item || !item.open) open = false
            }
            sourceComponent: Component {
                PluginActionDialog {
                    onClosed: pluginActionDialog.open = false
                    onOpenChanged: if (!open) Qt.callLater(() => { if (!pluginActionDialog.item || !pluginActionDialog.item.open) pluginActionDialog.open = false })
                }
            }
        }
    }
}
