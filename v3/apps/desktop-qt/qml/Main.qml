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
    property bool shortcutsModalOpen: false
    property bool pluginModalOpen: false
    property bool syncModalOpen: false
    property bool importModalOpen: false
    property bool trashConfirmOpen: false
    property var trashConfirmAssetIds: []
    property bool folderDeleteConfirmOpen: false
    property var folderDeletePlan: ({})

    function isEditingText(): bool {
        const focused = root.activeFocusItem
        return focused !== null && (focused instanceof TextInput || focused instanceof TextEdit)
    }

    function pageIndex(): int {
        const p = AppShellController.activePage
        if (p === "board") return 1
        if (p === "lab-03") return 2
        if (p === "lab-02") return 3
        if (p === "lab-01") return 4
        return 0
    }

    function resetAllFilters(): void {
        root.activeRailTab = "all"
        AppShellController.activePage = "gallery"
        AppShellController.hueExplorerOpen = false
        AppShellController.filterBarOpen = false
        topSearchHud.clearOmniBar()
        LibraryController.clearSimilarFilter()
        LibraryController.clearVisualFacets()
        LibraryController.clearTagFilters()
        LibraryController.setMinRating(0)
        LibraryController.selectSection("all")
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

    Connections {
        target: AppShellController
        function onCanvasFocusRequested(): void { shellRoot.forceActiveFocus() }
        function onNavigationBackRequested(): void {
            if (!lightbox.open && root.pageIndex() === 0) LibraryController.goBack()
        }
        function onNavigationForwardRequested(): void {
            if (!lightbox.open && root.pageIndex() === 0) LibraryController.goForward()
        }
    }

    // ---- 全局键盘快捷键契约（输入文本时自动避让单键与编辑快捷键） ----
    Shortcut { sequence: "Ctrl+P"; onActivated: commandPalette.openPalette() }
    Shortcut { sequence: "J"; enabled: !root.isEditingText() && !lightbox.open; onActivated: commandPalette.openPalette() }
    Shortcut { sequence: "Alt+Left"; enabled: !lightbox.open && root.pageIndex() === 0; onActivated: LibraryController.goBack() }
    Shortcut { sequence: "Alt+Right"; enabled: !lightbox.open && root.pageIndex() === 0; onActivated: LibraryController.goForward() }
    Shortcut { sequence: "T"; enabled: !root.isEditingText(); onActivated: Theme.toggleTheme() }
    Shortcut { sequence: "Ctrl+K"; onActivated: { if (lightbox.open) lightbox.close(); topSearchHud.focusOmniBar() } }
    Shortcut { sequence: "/"; enabled: !root.isEditingText() && !lightbox.open; onActivated: topSearchHud.focusOmniBar() }
    Shortcut {
        sequence: "B"
        enabled: !root.isEditingText()
        onActivated: {
            if (lightbox.open) lightbox.cycleBg()
            else AppShellController.toggleSidebar()
        }
    }
    Shortcut { sequence: "["; enabled: !root.isEditingText() && !lightbox.open; onActivated: AppShellController.toggleSidebar() }
    Shortcut { sequence: "I"; enabled: !root.isEditingText(); onActivated: AppShellController.toggleInspector() }
    Shortcut {
        sequence: "Ctrl+C"
        enabled: !root.isEditingText() && root.pageIndex() === 0
        onActivated: {
            if (lightbox.open && lightbox.currentAssetId.length > 0) TransferController.copyBitmapToClipboard(lightbox.currentAssetId)
            else if (galleryView.selectedAssetIds && galleryView.selectedAssetIds.length > 0) TransferController.copyBitmapToClipboard(galleryView.selectedAssetIds[0])
        }
    }
    Shortcut { sequence: "Ctrl+V"; enabled: !root.isEditingText() && root.pageIndex() === 0 && !lightbox.open; onActivated: ImportController.pasteFromClipboard() }
    Shortcut { sequence: "Ctrl+A"; enabled: !root.isEditingText() && root.pageIndex() === 0 && !lightbox.open; onActivated: galleryView.selectAll() }
    Shortcut { sequence: "Space"; enabled: !root.isEditingText() && root.pageIndex() === 0; onActivated: lightbox.open ? lightbox.close() : root.openLightboxAtSelection() }
    Shortcut { sequence: "Left"; enabled: !root.isEditingText() && lightbox.open; onActivated: lightbox.prev() }
    Shortcut { sequence: "Right"; enabled: !root.isEditingText() && lightbox.open; onActivated: lightbox.next() }
    Shortcut { sequence: "H"; enabled: !root.isEditingText() && lightbox.open; onActivated: lightbox.mirrorX = !lightbox.mirrorX }
    Shortcut { sequence: "Shift+H"; enabled: !root.isEditingText() && lightbox.open; onActivated: lightbox.mirrorY = !lightbox.mirrorY }
    Shortcut { sequence: "R"; enabled: !root.isEditingText() && lightbox.open; onActivated: lightbox.rotateCw() }
    Shortcut { sequence: "Shift+R"; enabled: !root.isEditingText() && lightbox.open; onActivated: lightbox.rotateCcw() }
    Shortcut { sequence: "G"; enabled: !root.isEditingText() && lightbox.open; onActivated: lightbox.cycleGrid() }
    Shortcut { sequence: "V"; enabled: !root.isEditingText() && lightbox.open; onActivated: lightbox.grayscaleMode = !lightbox.grayscaleMode }
    Shortcut { sequence: "C"; enabled: !root.isEditingText() && lightbox.open; onActivated: lightbox.toggleEyedropper() }
    Shortcut { sequence: "A"; enabled: !root.isEditingText() && lightbox.open; onActivated: lightbox.toggleAnnotate() }
    Shortcut { sequence: "P"; enabled: !root.isEditingText() && lightbox.open; onActivated: lightbox.toggleSlideshow() }
    Shortcut { sequence: "L"; enabled: !root.isEditingText() && lightbox.open; onActivated: lightbox.lockZoom = !lightbox.lockZoom }
    Shortcut {
        sequence: "F"
        enabled: !root.isEditingText()
        onActivated: {
            if (lightbox.open) lightbox.filmstripOpen = !lightbox.filmstripOpen
            else if (root.pageIndex() === 0) AppShellController.toggleFilterBar()
        }
    }
    Shortcut {
        sequence: "Delete"
        enabled: !root.isEditingText() && !LibraryController.readOnly && !lightbox.open
        onActivated: {
            if (root.pageIndex() === 1) { BoardController.deleteSelectedNodes(); return }
            if (root.pageIndex() !== 0) return
            const ids = galleryView.selectedAssetIds
            if (!ids || ids.length === 0) return
            if (LibraryController.activeSection === "trash") {
                root.trashConfirmAssetIds = ids; root.trashConfirmOpen = true
            } else {
                OrganizeController.removeAssets(ids, LibraryController.libraryMode === "indexed" ? "index_only" : "trash")
                galleryView.clearSelection()
            }
        }
    }
    Shortcut {
        sequence: "Shift+Delete"
        enabled: !root.isEditingText() && !LibraryController.readOnly && root.pageIndex() === 0 && !lightbox.open
        onActivated: if (galleryView.selectedAssetIds.length > 0) ctxOverlays.openSystemTrashConfirm(galleryView.selectedAssetIds)
    }
    Shortcut {
        sequence: "F2"
        enabled: !root.isEditingText() && !LibraryController.readOnly && root.pageIndex() === 0 && !lightbox.open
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
        sequence: "Ctrl+E"
        enabled: !root.isEditingText() && root.pageIndex() === 0 && !lightbox.open
        onActivated: if (galleryView.selectedAssetIds.length > 0) galleryView.openExportDialog(galleryView.selectedAssetIds)
    }
    Shortcut { sequence: "Ctrl+Z"; enabled: !root.isEditingText() && root.pageIndex() === 1; onActivated: BoardController.undo() }
    Shortcut { sequence: "Ctrl+Shift+Z"; enabled: !root.isEditingText() && root.pageIndex() === 1; onActivated: BoardController.redo() }
    Shortcut { sequence: "Ctrl+Y"; enabled: !root.isEditingText() && root.pageIndex() === 1; onActivated: BoardController.redo() }
    Shortcut { sequence: "0"; enabled: !root.isEditingText(); onActivated: lightbox.open ? lightbox.resetFit() : root.applyQuickRating(0) }
    Shortcut { sequence: "1"; enabled: !root.isEditingText(); onActivated: lightbox.open ? lightbox.setActualSize() : root.applyQuickRating(1) }
    Shortcut { sequence: "2"; enabled: !root.isEditingText(); onActivated: root.applyQuickRating(2) }
    Shortcut { sequence: "3"; enabled: !root.isEditingText(); onActivated: root.applyQuickRating(3) }
    Shortcut { sequence: "4"; enabled: !root.isEditingText(); onActivated: root.applyQuickRating(4) }
    Shortcut { sequence: "5"; enabled: !root.isEditingText(); onActivated: root.applyQuickRating(5) }
    Shortcut {
        sequence: "Escape"
        onActivated: {
            if (commandPalette.open) commandPalette.closePalette()
            else if (duplicateStudio.open) duplicateStudio.open = false
            else if (insightsModal.open) insightsModal.open = false
            else if (batchExportModal.open) batchExportModal.open = false
            else if (LibraryController.lockConflictOpen) LibraryController.dismissLockConflict()
            else if (ctxOverlays.dismissTop()) return
            else if (root.trashConfirmOpen) root.trashConfirmOpen = false
            else if (root.folderDeleteConfirmOpen) root.folderDeleteConfirmOpen = false
            else if (folderActionModal.open) folderActionModal.open = false
            else if (root.libraryManagerModalOpen) root.libraryManagerModalOpen = false
            else if (root.importModalOpen) root.importModalOpen = false
            else if (root.pluginModalOpen) root.pluginModalOpen = false
            else if (root.syncModalOpen) root.syncModalOpen = false
            else if (root.shortcutsModalOpen) root.shortcutsModalOpen = false
            else if (LibraryController.inlineFolderCreateActive) LibraryController.cancelInlineCreateFolder()
            else if (appSidebar.isInlineRenaming()) appSidebar.cancelInlineRename()
            else if (root.isEditingText()) { topSearchHud.blurOmniBar(); shellRoot.forceActiveFocus() }
            else if (lightbox.open) lightbox.close()
            else if (galleryView.selectedCount > 0) galleryView.clearSelection()
            else if (AppShellController.filterBarOpen) AppShellController.filterBarOpen = false
            else if (AppShellController.hueExplorerOpen) AppShellController.hueExplorerOpen = false
            else if (AppShellController.inspectorOpen) AppShellController.inspectorOpen = false
        }
    }

    Item {
        id: shellRoot
        anchors.fill: parent
        focus: true

        Keys.onPressed: (ev) => {
            if (ev.key === Qt.Key_Space && !ev.isAutoRepeat && root.pageIndex() === 1 && !root.isEditingText()) {
                boardView.spaceHeld = true
            }
        }
        Keys.onReleased: (ev) => {
            if (ev.key === Qt.Key_Space && !ev.isAutoRepeat) {
                boardView.spaceHeld = false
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
                onOpenShortcutsModal: root.shortcutsModalOpen = true
                onOpenDuplicateStudio: duplicateStudio.openStudio()
                onOpenInsightsModal: insightsModal.openInsights()
                onResetAllFilters: root.resetAllFilters()
            }

            AppSidebar {
                id: appSidebar
                Layout.fillHeight: true
                activeRailTab: root.activeRailTab
                onOpenLibraryManager: root.libraryManagerModalOpen = true
                onOpenImportModal: root.importModalOpen = true
                onOpenSyncModal: root.syncModalOpen = true
                onOpenDuplicateStudio: duplicateStudio.openStudio()
                onRequestCreateFolder: (pid) => folderActionModal.openAction("createFolder", pid, "", "")
                onRequestRenameFolder: (fid, cur) => folderActionModal.openAction("renameFolder", fid, cur, "")
                onRequestRenameTag: (tid, cur) => folderActionModal.openAction("renameTag", tid, cur, "")
                onRequestCreateSmartFolder: (q) => folderActionModal.openAction("createSmartFolder", "", "", q)
                onRequestRenameSmartFolder: (id, cur) => folderActionModal.openAction("renameSmartFolder", id, cur, "")
                onRequestCreateBoard: folderActionModal.openAction("createBoard", "", "", "")
                onRequestRenameBoard: (bid, cur) => folderActionModal.openAction("renameBoard", bid, cur, "")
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
                            onSelectedCountChanged: if (selectedCount > 0) root.lastFocusScope = "gallery"
                            topSafeInset: Theme.galleryTopSafe
                                + (AppShellController.filterBarOpen ? 54 : 0)
                                + (AppShellController.hueExplorerOpen ? 48 : 0)
                            bottomSafeInset: Theme.galleryBottomSafe
                            onOpenImportModal: root.importModalOpen = true
                            onRequestSaveSmartFolder: (q) => folderActionModal.openAction("createSmartFolder", "", "", q)
                            onRequestClearSearch: topSearchHud.clearOmniBar()
                            onRequestOpenLightbox: (idx) => lightbox.openAt(idx)
                            onRequestContextAction: (act, payload) => {
                                if (act === "compare") ctxOverlays.openCompare(payload)
                                else if (act === "pin") ctxOverlays.openPinnedPreview(String(payload))
                                else if (act === "editTags") AppShellController.inspectorOpen = true
                                else if (act === "rename") ctxOverlays.openRename(payload)
                                else if (act === "boardRefs") ctxOverlays.openBoardRefs(String(payload))
                                else if (act === "createBoard") folderActionModal.openCreateBoardWithAssets(payload)
                                else if (act === "sysTrash") ctxOverlays.openSystemTrashConfirm(payload)
                                else if (act === "relocate") ctxOverlays.openRelocateOffline()
                            }
                        }

                        BoardView {
                            id: boardView
                            topHudOffset: Theme.galleryTopSafe
                        }

                        Item {
                            MasonryLabView {
                                anchors.fill: parent
                                anchors.topMargin: Theme.galleryTopSafe
                                anchors.leftMargin: Theme.spacingMd
                                anchors.rightMargin: Theme.spacingMd
                                anchors.bottomMargin: Theme.spacingMd
                            }
                        }

                        Item {
                            MediaLabView {
                                anchors.fill: parent
                                anchors.topMargin: Theme.galleryTopSafe
                                anchors.leftMargin: Theme.spacingMd
                                anchors.rightMargin: Theme.spacingMd
                                anchors.bottomMargin: Theme.spacingMd
                            }
                        }

                        Item {
                            PingLabView {
                                anchors.fill: parent
                                anchors.topMargin: Theme.galleryTopSafe
                                anchors.leftMargin: Theme.spacingMd
                                anchors.rightMargin: Theme.spacingMd
                                anchors.bottomMargin: Theme.spacingMd
                            }
                        }
                    }
                }

                // 顶部 44px 悬浮长条磨砂搜索 HUD（始终保持原位与满宽，不随检查器唤出左移）
                TopSearchHud {
                    id: topSearchHud
                    objectName: "topSearchHud"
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
                    onOpenInsightsModal: insightsModal.openInsights()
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
                    onRequestBatchExport: (ids) => batchExportModal.openForAssets(ids)
                }

                // 底部 46px 常驻悬浮磨砂 Dock（距底 14px，使用 GlassSurface）
                BottomDock {
                    id: bottomDock
                    visible: root.pageIndex() === 0 && !lightbox.open
                    anchors.horizontalCenter: parent.horizontalCenter
                    anchors.horizontalCenterOffset: -canvasArea.inspectorReservedWidth * 0.5
                    anchors.bottom: parent.bottom
                    anchors.bottomMargin: 14
                    z: 20
                    backdropSource: stageBackdrop
                    selectedCount: galleryView.selectedCount
                    selectedAssetIds: galleryView.selectedAssetIds
                    currentRating: (OrganizeController.activeDetail && OrganizeController.activeDetail.rating !== undefined)
                        ? Number(OrganizeController.activeDetail.rating) : 0
                    onRequestOpenLightbox: root.openLightboxAtSelection()
                }
            }
        }

        // 全屏沉浸式灯箱预览（支持画廊白/中性灰/暗房黑/透明格，默认跟随当前主题）
        LightboxOverlay {
            id: lightbox
            anchors.fill: parent
            z: 55
            occludedByOverlay: root.shortcutsModalOpen || root.pluginModalOpen || root.syncModalOpen
                || root.libraryManagerModalOpen || root.importModalOpen || root.trashConfirmOpen
                || root.folderDeleteConfirmOpen || folderActionModal.open
                || LibraryController.lockConflictOpen || topSearchHud.omniFocused
                || commandPalette.open || duplicateStudio.open || insightsModal.open || batchExportModal.open
            onClosedAtIndex: (idx) => {
                if (idx >= 0) {
                    galleryView.scrollToAndSelectIndex(idx)
                }
            }
        }

        // 右侧检查器 HUD（悬浮玻璃 / 固定实底侧栏均位于顶部搜索栏下方，绝不挤压或遮挡顶部栏与窗控按钮）
        FloatingInspector {
            id: floatingInspector
            anchors.top: shellRoot.top
            anchors.topMargin: Theme.galleryTopSafe
            anchors.bottom: shellRoot.bottom
            anchors.bottomMargin: (AppShellController.inspectorPinned && !lightbox.open) ? 0 : 14
            anchors.right: shellRoot.right
            anchors.rightMargin: (AppShellController.inspectorPinned && !lightbox.open) ? 0 : 12
            z: 65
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

        // 全局轻提示 Toast
        MToast {
            anchors.top: parent.top
            anchors.right: parent.right
            anchors.topMargin: Theme.galleryTopSafe
            anchors.rightMargin: AppShellController.inspectorOpen ? (Theme.inspectorWidth + 24) : 14
            z: 95
            message: AppShellController.toastText
            tone: AppShellController.toastTone
            triggerSeq: AppShellController.toastSeq

            Behavior on anchors.rightMargin {
                NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic }
            }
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
        LibraryManagerModal {
            objectName: "libraryManagerModal"
            open: root.libraryManagerModalOpen
            onOpenImportModal: root.importModalOpen = true
            onOpenSyncModal: root.syncModalOpen = true
            onClosed: root.libraryManagerModalOpen = false
        }
        ImportModal { open: root.importModalOpen; onClosed: root.importModalOpen = false }
        TrashConfirmModal {
            open: root.trashConfirmOpen
            pendingAssetIds: root.trashConfirmAssetIds
            onConfirmed: galleryView.clearSelection()
            onClosed: root.trashConfirmOpen = false
        }
        Connections {
            target: OrganizeController
            function onFolderDeleteAssetsConfirmRequested(plan: var): void {
                root.folderDeletePlan = plan || ({})
                root.folderDeleteConfirmOpen = true
            }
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
        FolderActionModal { id: folderActionModal; objectName: "folderActionModal"; onClosed: folderActionModal.open = false }
        PluginManagerModal {
            open: root.pluginModalOpen
            selectedAssetIds: galleryView.selectedAssetIds
            onClosed: root.pluginModalOpen = false
        }
        SyncModal { open: root.syncModalOpen; onClosed: root.syncModalOpen = false }
        GalleryOverlaysHost { id: ctxOverlays; anchors.fill: parent; z: 58; onSelectionCleared: galleryView.clearSelection() }
        ShortcutsModal { open: root.shortcutsModalOpen; onClosed: root.shortcutsModalOpen = false }
        DuplicateStudioModal { id: duplicateStudio; onClosed: duplicateStudio.open = false }
        BatchExportModal { id: batchExportModal; onClosed: batchExportModal.open = false }
        LibraryInsightsModal {
            id: insightsModal
            onClosed: insightsModal.open = false
            onJumpToSection: (sec) => {
                AppShellController.activePage = "gallery"
                LibraryController.selectSection(sec)
            }
            onOpenDuplicateStudio: duplicateStudio.openStudio()
        }
        CommandPaletteModal {
            id: commandPalette
            onTriggerAction: (act) => {
                if (act === "shuffle") { AppShellController.activePage = "gallery"; LibraryController.shuffleGallery() }
                else if (act === "duplicates") duplicateStudio.openStudio()
                else if (act === "insights") insightsModal.openInsights()
                else if (act === "batchExport") batchExportModal.openForAssets(galleryView.selectedAssetIds)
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
