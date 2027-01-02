// GlobalShortcuts.qml — 全局 / 画廊 / 灯箱 / 白板作用域快捷键宿主（绑定至 ShortcutRegistry 单一真相源，零键位歧义）
pragma ComponentBehavior: Bound

import QtQuick
import MiaoPic

Item {
    id: scRoot

    property bool anyModalOpen: false
    property bool commandPaletteOpen: false
    property bool stackDrawerPreviewOk: false
    property bool editingText: false
    property int pageIndex: 0
    property bool boardCropActive: false
    property bool lightboxOpen: false
    property bool lightboxIsVideo: false
    property string lightboxAssetId: ""
    property var gallerySelectedIds: []
    property string lastFocusScope: "gallery"

    readonly property bool baseOk: !scRoot.anyModalOpen && !scRoot.editingText && !AppShellController.shortcutRecording
    readonly property bool galleryOk: scRoot.baseOk && scRoot.pageIndex === 0 && !scRoot.lightboxOpen
    readonly property bool boardOk: scRoot.baseOk && scRoot.pageIndex === 1 && !scRoot.lightboxOpen && !scRoot.boardCropActive
    readonly property bool lightboxOk: scRoot.baseOk && scRoot.lightboxOpen
    readonly property bool lightboxVideoOk: scRoot.lightboxOk && scRoot.lightboxIsVideo

    signal openCommandPalette()
    signal focusSearchBar()
    signal closeLightboxRequested()
    signal openLightboxRequested()
    signal openStackLightboxRequested()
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
    signal deleteActiveFolder()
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
    Shortcut { sequence: ShortcutRegistry.seqNavBack; enabled: scRoot.galleryOk; onActivated: LibraryController.goBack() }
    Shortcut { sequence: ShortcutRegistry.seqNavForward; enabled: scRoot.galleryOk; onActivated: LibraryController.goForward() }
    Shortcut { sequence: ShortcutRegistry.seqToggleTheme; enabled: scRoot.baseOk && (scRoot.pageIndex === 0 || scRoot.lightboxOpen); onActivated: Theme.toggleTheme() }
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
    Shortcut { sequence: ShortcutRegistry.seqToggleMaximize; enabled: scRoot.baseOk; onActivated: AppShellController.toggleMaximizeWindow() }
    Shortcut {
        sequence: ShortcutRegistry.seqToggleFilterBar
        enabled: scRoot.baseOk && (scRoot.pageIndex === 0 || scRoot.lightboxOpen)
        onActivated: {
            if (scRoot.lightboxOpen) scRoot.lightboxToggle("filmstripOpen")
            else if (scRoot.pageIndex === 0) AppShellController.toggleFilterBar()
        }
    }

    // ---- 2. 画廊与跨视图编辑/传输 ----
    Shortcut {
        sequence: ShortcutRegistry.seqCopyBitmap
        enabled: scRoot.baseOk && !(scRoot.pageIndex === 1 && scRoot.boardCropActive)
        onActivated: {
            if (scRoot.boardOk) { scRoot.boardAction("copy"); return }
            if (scRoot.lightboxOpen && scRoot.lightboxAssetId.length > 0) scRoot.lightboxCall("copyCurrentLightboxBitmap")
            else if (scRoot.pageIndex === 0 && scRoot.gallerySelectedIds && scRoot.gallerySelectedIds.length > 0) TransferController.copyBitmapToClipboard(scRoot.gallerySelectedIds[0])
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
        enabled: (scRoot.baseOk && (scRoot.pageIndex === 0 || scRoot.lightboxOpen))
            || (scRoot.stackDrawerPreviewOk && !scRoot.editingText && !AppShellController.shortcutRecording)
        onActivated: {
            if (scRoot.stackDrawerPreviewOk && !scRoot.lightboxOpen) {
                scRoot.openStackLightboxRequested()
            } else if (scRoot.lightboxOpen) {
                if (scRoot.lightboxIsVideo) scRoot.lightboxCall("toggleVideoPlay")
                else scRoot.closeLightboxRequested()
            } else {
                scRoot.openLightboxRequested()
            }
        }
    }
    Shortcut {
        sequence: ShortcutRegistry.seqDelete
        enabled: scRoot.baseOk && !LibraryController.readOnly && !scRoot.lightboxOpen && !(scRoot.pageIndex === 1 && scRoot.boardCropActive)
        onActivated: {
            if (scRoot.pageIndex === 1) { BoardController.deleteSelectedNodes(); return }
            if (scRoot.pageIndex !== 0) return
            const hasFolder = LibraryController.libraryOpen && LibraryController.activeSection === "folder" && LibraryController.activeFolderId.length > 0
            const ids = scRoot.gallerySelectedIds
            const hasAssets = ids && ids.length > 0
            if (hasFolder && (!hasAssets || scRoot.lastFocusScope === "folder")) {
                scRoot.deleteActiveFolder()
                return
            }
            if (!hasAssets) return
            if (LibraryController.activeSection === "trash") {
                scRoot.openTrashConfirm(ids)
            } else {
                const ctxFid = LibraryController.activeSection === "folder" ? LibraryController.activeFolderId : ""
                OrganizeController.requestRemoveAssets(ids, "trash", ctxFid)
                if (LibraryController.libraryMode !== "indexed") scRoot.clearGallerySelection()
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
    Shortcut { sequence: ShortcutRegistry.seqLightboxSlideshow; enabled: scRoot.lightboxOk && !scRoot.lightboxIsVideo; onActivated: scRoot.lightboxCall("toggleSlideshow") }
    Shortcut { sequence: ShortcutRegistry.seqLightboxLockZoom; enabled: scRoot.lightboxOk; onActivated: scRoot.lightboxToggle("lockZoom") }

    // ---- 3b. 灯箱视频播控（独立视频作用域） ----
    Shortcut { sequence: ShortcutRegistry.seqVideoTogglePlay; enabled: scRoot.lightboxVideoOk; onActivated: scRoot.lightboxCall("toggleVideoPlay") }
    Shortcut { sequence: ShortcutRegistry.seqVideoStepPrev; enabled: scRoot.lightboxVideoOk; onActivated: scRoot.lightboxCall("videoStepBackward") }
    Shortcut { sequence: ShortcutRegistry.seqVideoStepNext; enabled: scRoot.lightboxVideoOk; onActivated: scRoot.lightboxCall("videoStepForward") }
    Shortcut { sequence: ShortcutRegistry.seqVideoSeekBack; enabled: scRoot.lightboxVideoOk; onActivated: scRoot.lightboxCall("videoSeekBack5s") }
    Shortcut { sequence: ShortcutRegistry.seqVideoSeekForward; enabled: scRoot.lightboxVideoOk; onActivated: scRoot.lightboxCall("videoSeekForward5s") }
    Shortcut { sequence: ShortcutRegistry.seqVideoSpeedDown; enabled: scRoot.lightboxVideoOk; onActivated: scRoot.lightboxCall("videoSpeedDown") }
    Shortcut { sequence: ShortcutRegistry.seqVideoSpeedUp; enabled: scRoot.lightboxVideoOk; onActivated: scRoot.lightboxCall("videoSpeedUp") }
    Shortcut { sequence: ShortcutRegistry.seqVideoToggleMute; enabled: scRoot.lightboxVideoOk; onActivated: scRoot.lightboxCall("videoToggleMute") }
    Shortcut { sequence: ShortcutRegistry.seqVideoCaptureFrame; enabled: scRoot.lightboxVideoOk && !LibraryController.readOnly; onActivated: scRoot.lightboxCall("captureVideoFrameToLibrary") }

    // ---- 4. 自由白板（复用 BoardShortcuts 单一真相源，与独立白板窗零漂移） ----
    BoardShortcuts {
        boardOk: scRoot.boardOk
        shortcutContext: Qt.WindowShortcut
        includeStandaloneEditShortcuts: false
        onBoardAction: (act) => scRoot.boardAction(act)
    }

    // ---- 5. 星级快评与灯箱缩放（画廊 / 灯箱作用域，不牵连白板 0/1） ----
    Shortcut {
        sequence: ShortcutRegistry.seqRate0
        enabled: scRoot.baseOk && (scRoot.pageIndex === 0 || scRoot.lightboxOpen)
        onActivated: scRoot.lightboxOpen ? scRoot.lightboxCall("resetFit") : scRoot.quickRating(0)
    }
    Shortcut {
        sequence: ShortcutRegistry.seqRate1
        enabled: scRoot.baseOk && (scRoot.pageIndex === 0 || scRoot.lightboxOpen)
        onActivated: scRoot.lightboxOpen ? scRoot.lightboxCall("setActualSize") : scRoot.quickRating(1)
    }
    Shortcut { sequence: ShortcutRegistry.seqRate2; enabled: scRoot.baseOk && (scRoot.pageIndex === 0 || scRoot.lightboxOpen); onActivated: scRoot.quickRating(2) }
    Shortcut { sequence: ShortcutRegistry.seqRate3; enabled: scRoot.baseOk && (scRoot.pageIndex === 0 || scRoot.lightboxOpen); onActivated: scRoot.quickRating(3) }
    Shortcut { sequence: ShortcutRegistry.seqRate4; enabled: scRoot.baseOk && (scRoot.pageIndex === 0 || scRoot.lightboxOpen); onActivated: scRoot.quickRating(4) }
    Shortcut { sequence: ShortcutRegistry.seqRate5; enabled: scRoot.baseOk && (scRoot.pageIndex === 0 || scRoot.lightboxOpen); onActivated: scRoot.quickRating(5) }
    Shortcut { sequence: ShortcutRegistry.seqEscape; enabled: !AppShellController.shortcutRecording; onActivated: scRoot.escapePressed() }
}
