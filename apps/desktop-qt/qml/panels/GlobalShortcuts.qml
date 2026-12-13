// GlobalShortcuts.qml — 全局 / 画廊 / 灯箱 / 白板作用域快捷键宿主（绑定至 ShortcutRegistry 单一真相源，零键位歧义）
pragma ComponentBehavior: Bound

import QtQuick
import MiaoPic

Item {
    id: scRoot

    property bool anyModalOpen: false
    property bool commandPaletteOpen: false
    property bool editingText: false
    property int pageIndex: 0
    property bool lightboxOpen: false
    property string lightboxAssetId: ""
    property var gallerySelectedIds: []
    property string lastFocusScope: "gallery"

    readonly property bool baseOk: !scRoot.anyModalOpen && !scRoot.editingText && !AppShellController.shortcutRecording
    readonly property bool galleryOk: scRoot.baseOk && scRoot.pageIndex === 0 && !scRoot.lightboxOpen
    readonly property bool boardOk: scRoot.baseOk && scRoot.pageIndex === 1 && !scRoot.lightboxOpen
    readonly property bool lightboxOk: scRoot.baseOk && scRoot.lightboxOpen

    signal openCommandPalette()
    signal focusSearchBar()
    signal closeLightboxRequested()
    signal openLightboxRequested()
    signal lightboxCall(string fnName)
    signal lightboxToggle(string propName)
    signal boardAction(string actionName)
    signal selectAllGallery()
    signal clearGallerySelection()
    signal exportGallerySelection(var assetIds)
    signal openTrashConfirm(var assetIds)
    signal openSystemTrashConfirm(var assetIds)
    signal openRenameAssets(var assetIds)
    signal inlineRenameActiveFolder()
    signal quickRating(int stars)
    signal escapePressed()

    visible: false
    width: 0
    height: 0

    // ---- 1. 全局与导航（Ctrl+P 始终归属全局命令面板，白板多选绝不劫持） ----
    Shortcut {
        sequence: ShortcutRegistry.seqCommandPalette
        enabled: (!scRoot.anyModalOpen || scRoot.commandPaletteOpen) && !AppShellController.shortcutRecording
        onActivated: scRoot.openCommandPalette()
    }
    Shortcut { sequence: ShortcutRegistry.seqCommandPaletteAlt; enabled: scRoot.baseOk && !scRoot.lightboxOpen; onActivated: scRoot.openCommandPalette() }
    Shortcut { sequence: ShortcutRegistry.seqNavBack; enabled: !scRoot.anyModalOpen && !scRoot.lightboxOpen && scRoot.pageIndex === 0; onActivated: LibraryController.goBack() }
    Shortcut { sequence: ShortcutRegistry.seqNavForward; enabled: !scRoot.anyModalOpen && !scRoot.lightboxOpen && scRoot.pageIndex === 0; onActivated: LibraryController.goForward() }
    Shortcut { sequence: ShortcutRegistry.seqToggleTheme; enabled: scRoot.baseOk && !scRoot.boardOk; onActivated: Theme.toggleTheme() }
    Shortcut {
        sequence: ShortcutRegistry.seqSearchFocus
        enabled: !scRoot.anyModalOpen
        onActivated: { if (scRoot.lightboxOpen) scRoot.closeLightboxRequested(); scRoot.focusSearchBar() }
    }
    Shortcut { sequence: ShortcutRegistry.seqSearchFocusAlt; enabled: scRoot.baseOk && !scRoot.lightboxOpen; onActivated: scRoot.focusSearchBar() }
    Shortcut {
        sequence: ShortcutRegistry.seqToggleSidebar
        enabled: scRoot.baseOk
        onActivated: scRoot.lightboxOpen ? scRoot.lightboxCall("cycleBg") : AppShellController.toggleSidebar()
    }
    Shortcut { sequence: ShortcutRegistry.seqToggleSidebarAlt; enabled: scRoot.galleryOk; onActivated: AppShellController.toggleSidebar() }
    Shortcut { sequence: ShortcutRegistry.seqToggleInspector; enabled: scRoot.baseOk; onActivated: AppShellController.toggleInspector() }
    Shortcut {
        sequence: ShortcutRegistry.seqToggleFilterBar
        enabled: scRoot.baseOk && !scRoot.boardOk
        onActivated: {
            if (scRoot.lightboxOpen) scRoot.lightboxToggle("filmstripOpen")
            else if (scRoot.pageIndex === 0) AppShellController.toggleFilterBar()
        }
    }

    // ---- 2. 画廊与跨视图编辑/传输 ----
    Shortcut {
        sequence: ShortcutRegistry.seqCopyBitmap
        enabled: scRoot.baseOk
        onActivated: {
            if (scRoot.boardOk) { scRoot.boardAction("copy"); return }
            if (scRoot.lightboxOpen && scRoot.lightboxAssetId.length > 0) TransferController.copyBitmapToClipboard(scRoot.lightboxAssetId)
            else if (scRoot.gallerySelectedIds && scRoot.gallerySelectedIds.length > 0) TransferController.copyBitmapToClipboard(scRoot.gallerySelectedIds[0])
        }
    }
    Shortcut {
        sequence: ShortcutRegistry.seqPasteImport
        enabled: scRoot.galleryOk || scRoot.boardOk
        onActivated: scRoot.boardOk ? scRoot.boardAction("paste") : ImportController.pasteFromClipboard()
    }
    Shortcut {
        sequence: ShortcutRegistry.seqSelectAll
        enabled: scRoot.galleryOk || scRoot.boardOk
        onActivated: scRoot.boardOk ? scRoot.boardAction("selectAll") : scRoot.selectAllGallery()
    }
    Shortcut {
        sequence: ShortcutRegistry.seqOpenLightbox
        enabled: scRoot.baseOk && scRoot.pageIndex === 0
        onActivated: scRoot.lightboxOpen ? scRoot.closeLightboxRequested() : scRoot.openLightboxRequested()
    }
    Shortcut {
        sequence: ShortcutRegistry.seqDelete
        enabled: scRoot.baseOk && !LibraryController.readOnly && !scRoot.lightboxOpen
        onActivated: {
            if (scRoot.pageIndex === 1) { BoardController.deleteSelectedNodes(); return }
            if (scRoot.pageIndex !== 0) return
            const ids = scRoot.gallerySelectedIds
            if (!ids || ids.length === 0) return
            if (LibraryController.activeSection === "trash") {
                scRoot.openTrashConfirm(ids)
            } else {
                const ctxFid = LibraryController.activeSection === "folder" ? LibraryController.activeFolderId : ""
                OrganizeController.requestRemoveAssets(ids, LibraryController.libraryMode === "indexed" ? "index_only" : "trash", ctxFid)
                scRoot.clearGallerySelection()
            }
        }
    }
    Shortcut {
        sequence: ShortcutRegistry.seqSystemTrash
        enabled: scRoot.galleryOk && !LibraryController.readOnly
        onActivated: {
            if (!scRoot.gallerySelectedIds || scRoot.gallerySelectedIds.length === 0) return
            if (LibraryController.libraryMode === "indexed") {
                const ctxFid = LibraryController.activeSection === "folder" ? LibraryController.activeFolderId : ""
                OrganizeController.requestRemoveAssets(scRoot.gallerySelectedIds, "system_trash", ctxFid)
            } else {
                scRoot.openSystemTrashConfirm(scRoot.gallerySelectedIds)
            }
        }
    }
    Shortcut {
        sequence: ShortcutRegistry.seqRename
        enabled: (scRoot.galleryOk || scRoot.boardOk) && !LibraryController.readOnly
        onActivated: {
            if (scRoot.pageIndex === 1) { scRoot.boardAction("editFrame"); return }
            const hasFolder = LibraryController.activeSection === "folder" && LibraryController.activeFolderId.length > 0
            const hasAssets = scRoot.gallerySelectedIds && scRoot.gallerySelectedIds.length > 0
            if (hasFolder && (!hasAssets || scRoot.lastFocusScope === "folder")) {
                scRoot.inlineRenameActiveFolder()
            } else if (hasAssets) {
                scRoot.openRenameAssets(scRoot.gallerySelectedIds)
            }
        }
    }
    Shortcut {
        sequence: ShortcutRegistry.seqExportSelected
        enabled: scRoot.galleryOk
        onActivated: if (scRoot.gallerySelectedIds && scRoot.gallerySelectedIds.length > 0) scRoot.exportGallerySelection(scRoot.gallerySelectedIds)
    }

    // ---- 3. 全屏灯箱预览（独立 "lightbox" 作用域） ----
    Shortcut { sequence: ShortcutRegistry.seqLightboxPrev; enabled: scRoot.lightboxOk; onActivated: scRoot.lightboxCall("prev") }
    Shortcut { sequence: ShortcutRegistry.seqLightboxNext; enabled: scRoot.lightboxOk; onActivated: scRoot.lightboxCall("next") }
    Shortcut { sequence: ShortcutRegistry.seqLightboxMirrorX; enabled: scRoot.lightboxOk; onActivated: scRoot.lightboxToggle("mirrorX") }
    Shortcut { sequence: ShortcutRegistry.seqLightboxMirrorY; enabled: scRoot.lightboxOk; onActivated: scRoot.lightboxToggle("mirrorY") }
    Shortcut { sequence: ShortcutRegistry.seqLightboxRotateCw; enabled: scRoot.lightboxOk; onActivated: scRoot.lightboxCall("rotateCw") }
    Shortcut { sequence: ShortcutRegistry.seqLightboxRotateCcw; enabled: scRoot.lightboxOk; onActivated: scRoot.lightboxCall("rotateCcw") }
    Shortcut { sequence: ShortcutRegistry.seqLightboxGrid; enabled: scRoot.lightboxOk; onActivated: scRoot.lightboxCall("cycleGrid") }
    Shortcut { sequence: ShortcutRegistry.seqLightboxGrayscale; enabled: scRoot.lightboxOk; onActivated: scRoot.lightboxToggle("grayscaleMode") }
    Shortcut { sequence: ShortcutRegistry.seqLightboxEyedropper; enabled: scRoot.lightboxOk; onActivated: scRoot.lightboxCall("toggleEyedropper") }
    Shortcut { sequence: ShortcutRegistry.seqLightboxAnnotate; enabled: scRoot.lightboxOk; onActivated: scRoot.lightboxCall("toggleAnnotate") }
    Shortcut { sequence: ShortcutRegistry.seqLightboxSlideshow; enabled: scRoot.lightboxOk; onActivated: scRoot.lightboxCall("toggleSlideshow") }
    Shortcut { sequence: ShortcutRegistry.seqLightboxLockZoom; enabled: scRoot.lightboxOk; onActivated: scRoot.lightboxToggle("lockZoom") }

    // ---- 4. 自由白板（独立 "board" 作用域，全部受 ShortcutRegistry 托管） ----
    Shortcut { sequence: ShortcutRegistry.seqBoardUndo; enabled: scRoot.boardOk; onActivated: BoardController.undo() }
    Shortcut { sequence: ShortcutRegistry.seqBoardRedo; enabled: scRoot.boardOk; onActivated: BoardController.redo() }
    Shortcut { sequence: ShortcutRegistry.seqBoardRedoAlt; enabled: scRoot.boardOk; onActivated: BoardController.redo() }
    Shortcut { sequence: ShortcutRegistry.seqBoardClone; enabled: scRoot.boardOk && !LibraryController.readOnly; onActivated: scRoot.boardAction("clone") }
    Shortcut { sequence: ShortcutRegistry.seqBoardWrapFrame; enabled: scRoot.boardOk && !LibraryController.readOnly; onActivated: scRoot.boardAction("wrapFrame") }
    Shortcut { sequence: ShortcutRegistry.seqBoardUngroupFrame; enabled: scRoot.boardOk && !LibraryController.readOnly; onActivated: scRoot.boardAction("ungroupFrame") }
    Shortcut { sequence: ShortcutRegistry.seqBoardToggleLock; enabled: scRoot.boardOk && !LibraryController.readOnly; onActivated: scRoot.boardAction("toggleLock") }
    Shortcut { sequence: ShortcutRegistry.seqBoardLayerUp; enabled: scRoot.boardOk && BoardController.selectedCount > 0 && !LibraryController.readOnly; onActivated: scRoot.boardAction("layerUp") }
    Shortcut { sequence: ShortcutRegistry.seqBoardLayerDown; enabled: scRoot.boardOk && BoardController.selectedCount > 0 && !LibraryController.readOnly; onActivated: scRoot.boardAction("layerDown") }
    Shortcut { sequence: ShortcutRegistry.seqBoardEditText; enabled: scRoot.boardOk && BoardController.hasSelectedTextNode && !LibraryController.readOnly; onActivated: scRoot.boardAction("editText") }
    Shortcut { sequence: ShortcutRegistry.seqBoardNewText; enabled: scRoot.boardOk && !LibraryController.readOnly; onActivated: scRoot.boardAction("newText") }
    Shortcut { sequence: ShortcutRegistry.seqBoardNewFrame; enabled: scRoot.boardOk && !LibraryController.readOnly; onActivated: scRoot.boardAction("newFrame") }
    Shortcut { sequence: ShortcutRegistry.seqBoardFlipH; enabled: scRoot.boardOk && BoardController.selectedCount > 0 && !LibraryController.readOnly; onActivated: scRoot.boardAction("flipH") }
    Shortcut { sequence: ShortcutRegistry.seqBoardFitAll; enabled: scRoot.boardOk; onActivated: scRoot.boardAction("fitAll") }
    Shortcut { sequence: ShortcutRegistry.seqBoardZoom100; enabled: scRoot.boardOk; onActivated: scRoot.boardAction("zoom100") }
    Shortcut {
        sequence: ShortcutRegistry.seqBoardAutoArrangeCompact
        enabled: scRoot.boardOk && BoardController.selectedCount >= 2 && !LibraryController.readOnly
        onActivated: scRoot.boardAction("arrangeCompact")
    }

    // ---- 5. 星级快评与灯箱缩放（画廊 / 灯箱作用域，不牵连白板 0/1） ----
    Shortcut {
        sequence: ShortcutRegistry.seqRate0
        enabled: scRoot.baseOk && !scRoot.boardOk
        onActivated: scRoot.lightboxOpen ? scRoot.lightboxCall("resetFit") : scRoot.quickRating(0)
    }
    Shortcut {
        sequence: ShortcutRegistry.seqRate1
        enabled: scRoot.baseOk && !scRoot.boardOk
        onActivated: scRoot.lightboxOpen ? scRoot.lightboxCall("setActualSize") : scRoot.quickRating(1)
    }
    Shortcut { sequence: ShortcutRegistry.seqRate2; enabled: scRoot.baseOk && scRoot.pageIndex === 0; onActivated: scRoot.quickRating(2) }
    Shortcut { sequence: ShortcutRegistry.seqRate3; enabled: scRoot.baseOk && scRoot.pageIndex === 0; onActivated: scRoot.quickRating(3) }
    Shortcut { sequence: ShortcutRegistry.seqRate4; enabled: scRoot.baseOk && scRoot.pageIndex === 0; onActivated: scRoot.quickRating(4) }
    Shortcut { sequence: ShortcutRegistry.seqRate5; enabled: scRoot.baseOk && scRoot.pageIndex === 0; onActivated: scRoot.quickRating(5) }
    Shortcut { sequence: ShortcutRegistry.seqEscape; enabled: !AppShellController.shortcutRecording; onActivated: scRoot.escapePressed() }
}
