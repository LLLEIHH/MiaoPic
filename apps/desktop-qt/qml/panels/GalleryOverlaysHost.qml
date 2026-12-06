pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Dialogs
import MiaoPic

Item {
    id: hostRoot

    signal selectionCleared()

    readonly property bool anyModalOpen: renameModal.open || convertFormatModal.open || refsModal.open || sysTrashModal.open || compareOverlay.open
    readonly property bool compareOpen: compareOverlay.open

    function dismissTop(): bool {
        if (sysTrashModal.open) { sysTrashModal.open = false; return true }
        if (convertFormatModal.open) { convertFormatModal.open = false; return true }
        if (renameModal.open) { renameModal.open = false; return true }
        if (refsModal.open) { refsModal.open = false; return true }
        if (compareOverlay.open) { compareOverlay.close(); return true }
        return false
    }

    function openRename(ids: var): void { renameModal.openForAssets(ids) }
    function openConvertFormat(ids: var, fmt: string): void { convertFormatModal.openForAssets(ids, fmt) }
    function openCompare(ids: var): void { compareOverlay.openWithAssets(ids) }
    function openPinnedPreview(assetId: string): void { pinWindow.openAsset(assetId) }
    function openBoardRefs(assetId: string): void { refsModal.openForAsset(assetId) }
    function closeAllPopups(): void { pinWindow.close() }
    function openSystemTrashConfirm(ids: var): void {
        if (!ids || ids.length === 0) return
        sysTrashModal.pendingAssetIds = ids
        sysTrashModal.open = true
    }
    function openRelocateOffline(): void {
        if (LibraryController.offlineRoots.length > 0) {
            relocatePicker.pendingRootId = String(LibraryController.offlineRoots[0].id)
            relocatePicker.open()
        } else {
            AppShellController.showToast("当前未检测到可重定位的离线根目录", "info")
        }
    }

    FolderDialog {
        id: relocatePicker
        property string pendingRootId: ""
        title: "选择离线根目录的新磁盘路径"
        onAccepted: {
            if (relocatePicker.pendingRootId.length > 0) {
                LibraryController.relocateRoot(relocatePicker.pendingRootId, selectedFolder.toString())
            }
        }
    }

    CompareOverlay {
        id: compareOverlay
        anchors.fill: parent
        z: 58
    }

    PinnedPreviewWindow { id: pinWindow }
    RenameAssetModal { id: renameModal; onClosed: renameModal.open = false }
    ConvertFormatModal { id: convertFormatModal; onClosed: convertFormatModal.open = false }
    BoardRefsModal { id: refsModal; onClosed: refsModal.open = false }
    SystemTrashConfirmModal {
        id: sysTrashModal
        onConfirmed: hostRoot.selectionCleared()
        onClosed: sysTrashModal.open = false
    }
}
