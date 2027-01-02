// AppModalsHost.qml — 全局模态弹窗与浮层统一按需懒加载宿主（从 Main.qml 拆离，保持冷启动零冗余实例化）
pragma ComponentBehavior: Bound

import QtQuick
import MiaoPic

Item {
    id: host

    property Item backdropSource: null
    property var selectedAssetIds: []
    property bool lightboxOpen: false

    property bool libraryManagerModalOpen: false
    property bool preferencesModalOpen: false
    property string preferencesModalTab: "appearance"
    property bool pluginModalOpen: false
    property string pluginModalInitialSection: "all"
    property string pluginModalFocusPluginId: ""
    property bool syncModalOpen: false
    property bool importModalOpen: false
    property bool duplicateStudioOpen: false
    property bool insightsModalOpen: false
    property bool batchExportModalOpen: false
    property var batchExportAssetIds: []
    property bool trashConfirmOpen: false
    property var trashConfirmAssetIds: []
    property bool folderDeleteChoiceOpen: false
    property var folderDeleteChoicePlan: ({})
    property bool folderDeleteConfirmOpen: false
    property var folderDeletePlan: ({})
    property bool folderDissolveConfirmOpen: false
    property var folderDissolvePlan: ({})
    property bool stackDrawerPausedForLightbox: false
    property int stackDrawerWidth: 760
    property int stackDrawerHeight: 540
    property int stackDrawerOffsetX: 0
    property int stackDrawerOffsetY: 0

    readonly property bool commandPaletteOpen: commandPalette.open
    readonly property bool compareOpen: ctxOverlays.compareOpen
    readonly property bool modalAboveStackDrawer: pluginActionDialog.open || AiMcpController.confirmOpen
        || commandPalette.open || LibraryController.lockConflictOpen || ctxOverlays.anyModalOpen
        || folderActionModal.open
        || AiMcpController.diffPreviewOpen || AiMcpController.suggestedTagsModalOpen
    readonly property bool stackDrawerPreviewReady: AiMcpController.stackDrawerOpen
        && !host.stackDrawerPausedForLightbox && !host.modalAboveStackDrawer
        && stackDrawerLoader.item !== null && Boolean(stackDrawerLoader.item.canSpacePreview)
    readonly property bool anyModalOpen: host.preferencesModalOpen || host.pluginModalOpen
        || host.syncModalOpen || host.libraryManagerModalOpen || host.importModalOpen
        || host.duplicateStudioOpen || host.insightsModalOpen || host.batchExportModalOpen
        || host.trashConfirmOpen || host.folderDeleteChoiceOpen || host.folderDeleteConfirmOpen || host.folderDissolveConfirmOpen
        || folderActionModal.open || folderColorPickerModal.open || indexedFolderActionModal.open
        || LibraryController.lockConflictOpen || commandPalette.open
        || pluginActionDialog.open || AiMcpController.confirmOpen
        || (AiMcpController.stackDrawerOpen && !host.stackDrawerPausedForLightbox)
        || AiMcpController.diffPreviewOpen || AiMcpController.suggestedTagsModalOpen || AiMcpController.cullingModalOpen
        || AiMcpController.referencePackModalOpen || AiMcpController.watchInboxModalOpen
        || ctxOverlays.anyModalOpen

    signal clearGallerySelection()
    signal closeLightboxRequested()
    signal resetAllFiltersRequested()
    signal openStackLightboxRequested(var items, int index)

    // 两阶段延迟卸载弹窗 Loader：打开时立即同步挂载，关闭时保持挂载至退场动效结束后再安全卸载
    component ModalLoader: Loader {
        id: mLoader
        anchors.fill: parent
        z: 10
        property bool shown: false
        property bool _mounted: false
        onShownChanged: {
            if (shown) {
                unmountTimer.stop()
                _mounted = true
            } else if (_mounted) {
                unmountTimer.restart()
            }
        }
        Timer {
            id: unmountTimer
            interval: Theme.animModal + 40
            repeat: false
            onTriggered: if (!mLoader.shown) mLoader._mounted = false
        }
        active: mLoader._mounted
    }

    function openBatchExport(ids: var): void {
        if (!ids || ids.length === 0) {
            AppShellController.showToast("请先选择要导出的素材", "info")
            return
        }
        host.batchExportAssetIds = ids
        host.batchExportModalOpen = true
    }

    function openTrashConfirm(ids: var): void {
        host.trashConfirmAssetIds = ids
        host.trashConfirmOpen = true
    }

    function openPreferences(tabId: string): void {
        host.preferencesModalTab = tabId && tabId.length > 0 ? tabId : "appearance"
        host.preferencesModalOpen = true
    }

    function openPluginManager(): void {
        host.pluginModalInitialSection = "all"
        host.pluginModalFocusPluginId = ""
        host.pluginModalOpen = true
    }

    function openPluginStore(focusPluginId: string): void {
        const pid = focusPluginId ? String(focusPluginId).trim() : ""
        host.pluginModalInitialSection = "store"
        host.pluginModalFocusPluginId = pid
        host.pluginModalOpen = true
        if (pluginModalLoader.item && typeof pluginModalLoader.item.openStoreForPlugin === "function") {
            pluginModalLoader.item.openStoreForPlugin(pid)
        }
    }

    function openCommandPalette(): void { commandPalette.openPalette() }
    function openFolderAction(mode: string, id: string, initialText: string, queryText: string): void {
        folderActionModal.openAction(mode, id, initialText, queryText)
    }
    function openCreateBoardWithAssets(ids: var): void { folderActionModal.openCreateBoardWithAssets(ids) }
    function openFolderColorPicker(folderId: string, folderName: string, currentColor: string): void {
        folderColorPickerModal.openForFolder(folderId, folderName, currentColor)
    }
    function openRename(ids: var): void { ctxOverlays.openRename(ids) }
    function openConvertFormat(ids: var, fmt: string): void { ctxOverlays.openConvertFormat(ids, fmt) }
    function openCompare(ids: var): void { ctxOverlays.openCompare(ids) }
    function openPinnedPreview(assetId: string): void { ctxOverlays.openPinnedPreview(assetId) }
    function openBoardRefs(assetId: string): void { ctxOverlays.openBoardRefs(assetId) }
    function openSystemTrashConfirm(ids: var): void { ctxOverlays.openSystemTrashConfirm(ids) }
    function openRelocateOffline(): void { ctxOverlays.openRelocateOffline() }
    function closeAllPopups(): void { ctxOverlays.closeAllPopups() }

    function openSelectedStackItemInLightbox(): void {
        if (stackDrawerLoader.item && typeof stackDrawerLoader.item.openSelectedInLightbox === "function") {
            stackDrawerLoader.item.openSelectedInLightbox()
        }
    }

    function resumeStackDrawerFromLightbox(lastAssetId: string): void {
        if (!host.stackDrawerPausedForLightbox) return
        host.stackDrawerPausedForLightbox = false
        if (AiMcpController.stackDrawerOpen && stackDrawerLoader.item) {
            if (lastAssetId && lastAssetId.length > 0 && typeof stackDrawerLoader.item.selectAssetById === "function") {
                stackDrawerLoader.item.selectAssetById(lastAssetId)
            }
            Qt.callLater(() => {
                if (stackDrawerLoader.item && AiMcpController.stackDrawerOpen && !host.stackDrawerPausedForLightbox) {
                    stackDrawerLoader.item.forceActiveFocus()
                }
            })
        }
    }

    function dismissTopModal(): bool {
        // 按视觉 Z 轴从顶到底依次关闭（确认窗/插件窗 → 命令面板 → 锁冲突/上下文窗 → 常规功能窗）
        if (pluginActionDialog.open) { pluginActionDialog.open = false; return true }
        if (AiMcpController.confirmOpen) { AiMcpController.resolveConfirm(false); return true }
        if (commandPalette.open) { commandPalette.closePalette(); return true }
        if (LibraryController.lockConflictOpen) { LibraryController.dismissLockConflict(); return true }
        if (ctxOverlays.dismissTop()) return true
        if (folderActionModal.open) { folderActionModal.open = false; return true }
        if (AiMcpController.diffPreviewOpen) { AiMcpController.setDiffPreviewOpen(false); return true }
        if (AiMcpController.suggestedTagsModalOpen) { AiMcpController.setSuggestedTagsModalOpen(false); return true }
        if (AiMcpController.cullingModalOpen) { AiMcpController.setCullingModalOpen(false); return true }
        if (AiMcpController.referencePackModalOpen) { AiMcpController.setReferencePackModalOpen(false); return true }
        if (AiMcpController.watchInboxModalOpen) { AiMcpController.setWatchInboxModalOpen(false); return true }
        if (AiMcpController.stackDrawerOpen && !host.stackDrawerPausedForLightbox) { AiMcpController.closeStackDrawer(); return true }
        if (host.duplicateStudioOpen) { host.duplicateStudioOpen = false; return true }
        if (host.insightsModalOpen) { host.insightsModalOpen = false; return true }
        if (host.batchExportModalOpen) { host.batchExportModalOpen = false; return true }
        if (host.trashConfirmOpen) { host.trashConfirmOpen = false; return true }
        if (host.folderDeleteChoiceOpen) { host.folderDeleteChoiceOpen = false; return true }
        if (host.folderDeleteConfirmOpen) { host.folderDeleteConfirmOpen = false; return true }
        if (host.folderDissolveConfirmOpen) { host.folderDissolveConfirmOpen = false; return true }
        if (indexedFolderActionModal.open) { indexedFolderActionModal.cancelAndClose(); return true }
        if (folderColorPickerModal.open) { folderColorPickerModal.open = false; return true }
        if (host.libraryManagerModalOpen) { host.libraryManagerModalOpen = false; return true }
        if (host.importModalOpen) { host.importModalOpen = false; return true }
        if (host.pluginModalOpen) { host.pluginModalOpen = false; return true }
        if (host.syncModalOpen) { host.syncModalOpen = false; return true }
        if (host.preferencesModalOpen) { host.preferencesModalOpen = false; return true }
        return false
    }

    Connections {
        target: AiMcpController
        function onStackDrawerChanged(): void {
            if (!AiMcpController.stackDrawerOpen) host.stackDrawerPausedForLightbox = false
        }
    }
    Connections {
        target: OrganizeController
        function onFolderDissolveConfirmRequested(plan: var): void { host.folderDissolvePlan = plan || ({}); host.folderDissolveConfirmOpen = true }
        function onFolderDeleteChoiceRequested(plan: var): void { host.folderDeleteChoicePlan = plan || ({}); host.folderDeleteChoiceOpen = true }
        function onFolderDeleteAssetsConfirmRequested(plan: var): void { host.folderDeletePlan = plan || ({}); host.folderDeleteConfirmOpen = true }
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

    ModalLoader { z: 20; shown: LibraryController.lockConflictOpen; sourceComponent: Component { LibraryLockModal {} } }
    ModalLoader {
        id: libraryManagerLoader
        shown: host.libraryManagerModalOpen
        sourceComponent: Component {
            LibraryManagerModal {
                objectName: "libraryManagerModal"
                open: libraryManagerLoader.shown
                onOpenImportModal: host.importModalOpen = true
                onOpenSyncModal: host.syncModalOpen = true
                onClosed: host.libraryManagerModalOpen = false
            }
        }
    }
    ModalLoader { id: importModalLoader; shown: host.importModalOpen; sourceComponent: Component { ImportModal { open: importModalLoader.shown; onClosed: host.importModalOpen = false } } }
    ModalLoader {
        id: trashConfirmLoader
        shown: host.trashConfirmOpen
        sourceComponent: Component {
            TrashConfirmModal { open: trashConfirmLoader.shown; pendingAssetIds: host.trashConfirmAssetIds; onConfirmed: host.clearGallerySelection(); onClosed: host.trashConfirmOpen = false }
        }
    }
    ModalLoader {
        id: indexedFolderActionModal
        z: 12
        property bool open: false
        shown: open
        onOpenChanged: if (!open && item && item.open) item.cancelAndClose()
        function openWithPlan(plan: var): void { open = true; if (item) item.openWithPlan(plan); if (!item || !item.open) open = false }
        function cancelAndClose(): void { if (item) item.cancelAndClose(); open = false }
        sourceComponent: Component {
            IndexedFolderActionModal {
                onSelectionCleared: host.clearGallerySelection()
                onProceedSystemTrash: (ids) => ctxOverlays.openSystemTrashConfirm(ids)
                onClosed: indexedFolderActionModal.open = false
                onOpenChanged: if (!open) indexedFolderActionModal.open = false
            }
        }
    }
    ModalLoader {
        id: folderDeleteChoiceLoader
        z: 12
        shown: host.folderDeleteChoiceOpen
        sourceComponent: Component {
            MConfirmModal {
                objectName: "folderDeleteChoiceModal"
                readonly property string fid: host.folderDeleteChoicePlan.folderId ? String(host.folderDeleteChoicePlan.folderId) : ""
                readonly property string fname: host.folderDeleteChoicePlan.folderName ? String(host.folderDeleteChoicePlan.folderName) : ""
                readonly property int subCount: Number(host.folderDeleteChoicePlan.subfolderCount || 0)
                readonly property int exclCount: Number(host.folderDeleteChoicePlan.exclusiveCount || 0)
                readonly property int sharedCount: Number(host.folderDeleteChoicePlan.sharedCount || 0)
                readonly property int relocateCount: Number(host.folderDeleteChoicePlan.sharedRelocateCount || 0)
                readonly property string relocateTarget: host.folderDeleteChoicePlan.defaultRelocateTarget ? String(host.folderDeleteChoicePlan.defaultRelocateTarget) : ""
                readonly property bool isNas: LibraryController.libraryKind === "nas_shared" || SyncController.isNasShared

                dialogWidth: 480
                open: folderDeleteChoiceLoader.shown
                title: "删除文件夹"
                summaryText: "请选择删除该文件夹时如何处理其中的素材："
                warningTitle: "删除「" + fname + "」" + (subCount > 0 ? ("（含 " + subCount + " 个子文件夹）") : "")
                bullets: {
                    const list = [
                        {
                            text: "• 保留素材：仅删除文件夹" + (subCount > 0 ? "及子文件夹层级" : "层级")
                                + "，内部素材将保留在「全部素材」中，不删除原文件。"
                        }
                    ]
                    if (exclCount > 0) {
                        list.push({
                            text: "• 删除素材：仅在此文件夹的 " + exclCount + " 项素材原文件将移入"
                                + (isNas ? " NAS 回收隔离区" : "系统回收站")
                                + (sharedCount > 0 ? ("；同时在其他文件夹的 " + sharedCount + " 项素材将保留在其他文件夹中。") : "。"),
                            danger: true
                        })
                    } else if (sharedCount > 0) {
                        list.push({
                            text: "• 删除素材：此文件夹内无独占素材，同时在其他文件夹的 " + sharedCount + " 项素材将保留在其他文件夹中。"
                        })
                    } else {
                        list.push({
                            text: "• 删除素材：当前文件夹内暂无素材，将直接删除文件夹" + (subCount > 0 ? "及子文件夹" : "") + "。"
                        })
                    }
                    if (relocateCount > 0) {
                        list.push({
                            text: "• 若选择删除素材：其中 " + relocateCount + " 项物理驻留于本目录的共享原图将先迁往「"
                                + (relocateTarget.length > 0 ? relocateTarget : "其他引用文件夹")
                                + "」，非受管私有文件将保留不删。"
                        })
                    }
                    return list
                }
                cancelOnLeft: true
                cancelText: "取消"
                secondaryText: "保留素材"
                secondaryVariant: "default"
                confirmText: "删除素材"
                confirmVariant: "danger"
                onClosed: host.folderDeleteChoiceOpen = false
                onSecondaryClicked: {
                    const target = fid
                    host.folderDeleteChoiceOpen = false
                    if (target.length > 0) OrganizeController.deleteFolder(target)
                }
                onPrimaryClicked: {
                    const target = fid
                    host.folderDeleteChoiceOpen = false
                    if (target.length > 0) OrganizeController.confirmDeleteFolderWithAssets(target)
                }
            }
        }
    }
    ModalLoader {
        id: folderDeleteLoader
        z: 12
        shown: host.folderDeleteConfirmOpen
        sourceComponent: Component {
            MConfirmModal {
                objectName: "folderDeleteConfirmModal"
                readonly property string fid: host.folderDeletePlan.folderId ? String(host.folderDeletePlan.folderId) : ""
                readonly property string fname: host.folderDeletePlan.folderName ? String(host.folderDeletePlan.folderName) : ""
                readonly property int subCount: Number(host.folderDeletePlan.subfolderCount || 0)
                readonly property int exclCount: Number(host.folderDeletePlan.exclusiveCount || 0)
                readonly property int sharedCount: Number(host.folderDeletePlan.sharedCount || 0)
                readonly property int relocateCount: Number(host.folderDeletePlan.sharedRelocateCount || 0)
                readonly property string relocateTarget: host.folderDeletePlan.defaultRelocateTarget ? String(host.folderDeletePlan.defaultRelocateTarget) : ""
                readonly property bool isNas: LibraryController.libraryKind === "nas_shared" || SyncController.isNasShared

                open: folderDeleteLoader.shown
                title: "删除文件夹及素材"
                warningTitle: "删除「" + fname + "」" + (subCount > 0 ? ("（含 " + subCount + " 个子文件夹）") : "")
                bullets: {
                    const list = [
                        {
                            text: "• 仅在此文件夹的 " + exclCount + " 项素材：原文件移入" + (isNas ? " NAS 回收隔离区" : "系统回收站") + "。",
                            danger: true
                        },
                        { text: "• 同时在其他文件夹的 " + sharedCount + " 项素材：保留在其他文件夹中。" }
                    ]
                    if (relocateCount > 0) {
                        list.push({
                            text: "• 其中 " + relocateCount + " 项物理驻留于本目录的共享原图将先迁往「"
                                + (relocateTarget.length > 0 ? relocateTarget : "其他引用文件夹")
                                + "」，非受管私有文件将保留不删。"
                        })
                    }
                    return list
                }
                confirmText: exclCount > 0 ? "确认删除" : "删除文件夹"
                onClosed: host.folderDeleteConfirmOpen = false
                onPrimaryClicked: {
                    const target = fid
                    host.folderDeleteConfirmOpen = false
                    if (target.length > 0) OrganizeController.confirmDeleteFolderWithAssets(target)
                }
            }
        }
    }
    ModalLoader {
        id: folderDissolveLoader
        z: 12
        shown: host.folderDissolveConfirmOpen
        sourceComponent: Component {
            MConfirmModal {
                objectName: "folderDissolveConfirmModal"
                readonly property string fid: host.folderDissolvePlan.folderId ? String(host.folderDissolvePlan.folderId) : ""
                readonly property string fname: host.folderDissolvePlan.folderName ? String(host.folderDissolvePlan.folderName) : ""
                readonly property string pname: host.folderDissolvePlan.parentName ? String(host.folderDissolvePlan.parentName) : ""
                readonly property int childCount: Number(host.folderDissolvePlan.directChildFolderCount || 0)
                readonly property int assetCount: Number(host.folderDissolvePlan.directAssetCount || 0)
                readonly property int uncatCount: Number(host.folderDissolvePlan.uncategorizedAssetCount || 0)

                open: folderDissolveLoader.shown
                title: "解散文件夹"
                warningTitle: "解散「" + fname + "」"
                bullets: [
                    {
                        text: pname.length > 0
                            ? ("• " + childCount + " 个子文件夹与 " + assetCount + " 项素材将移至「" + pname + "」。")
                            : ("• " + childCount + " 个子文件夹将移至根目录，" + uncatCount + " 项素材移至「未分类」。"),
                        danger: true
                    },
                    {
                        text: (LibraryController.libraryKind === "indexed" || LibraryController.libraryKind === "nas_shared")
                            ? "• 同步将子目录与受管原图移至上级磁盘目录，仅在原目录彻底为空时删除（保留非受管私有文件）。"
                            : "• 仅移除文件夹层级，不会删除原图文件。"
                    }
                ]
                confirmText: "确认解散"
                onClosed: host.folderDissolveConfirmOpen = false
                onPrimaryClicked: {
                    const target = fid
                    host.folderDissolveConfirmOpen = false
                    if (target.length > 0) OrganizeController.dissolveFolder(target)
                }
            }
        }
    }
    ModalLoader {
        id: folderActionModal
        objectName: "folderActionModal"
        z: 34
        property bool open: false
        shown: open
        onOpenChanged: {
            if (!open && item && item.open) item.open = false
            if (!open && AiMcpController.stackDrawerOpen && !host.stackDrawerPausedForLightbox && stackDrawerLoader.item) {
                Qt.callLater(() => { if (stackDrawerLoader.item) stackDrawerLoader.item.forceActiveFocus() })
            }
        }
        function openAction(mode: string, id: string, initialText: string, queryText: string): void {
            open = true; if (item) item.openAction(mode, id, initialText, queryText); if (!item || !item.open) open = false
        }
        function openCreateBoardWithAssets(ids: var): void {
            open = true; if (item) item.openCreateBoardWithAssets(ids); if (!item || !item.open) open = false
        }
        sourceComponent: Component {
            FolderActionModal {
                onClosed: folderActionModal.open = false
                onOpenChanged: if (!open) folderActionModal.open = false
            }
        }
    }
    ModalLoader {
        id: folderColorPickerModal
        objectName: "folderColorPickerModal"
        z: 12
        property bool open: false
        shown: open
        onOpenChanged: if (!open && item && item.open) item.open = false
        function openForFolder(folderId: string, folderName: string, currentColor: string): void {
            open = true; if (item) item.openForFolder(folderId, folderName, currentColor); if (!item || !item.open) open = false
        }
        sourceComponent: Component {
            FolderColorPickerModal {
                onClosed: folderColorPickerModal.open = false
                onOpenChanged: if (!open) folderColorPickerModal.open = false
            }
        }
    }
    ModalLoader {
        id: pluginModalLoader
        shown: host.pluginModalOpen
        sourceComponent: Component {
            PluginManagerModal {
                open: pluginModalLoader.shown
                backdropSource: host.backdropSource
                selectedAssetIds: host.selectedAssetIds
                initialSection: host.pluginModalInitialSection
                focusPluginId: host.pluginModalFocusPluginId
                onClosed: {
                    host.pluginModalOpen = false
                    host.pluginModalInitialSection = "all"
                    host.pluginModalFocusPluginId = ""
                }
            }
        }
    }
    ModalLoader { id: syncModalLoader; shown: host.syncModalOpen; sourceComponent: Component { SyncModal { open: syncModalLoader.shown; onClosed: host.syncModalOpen = false } } }
    Loader {
        id: ctxOverlays
        anchors.fill: parent
        z: 24
        active: false
        readonly property bool anyModalOpen: item ? Boolean(item.anyModalOpen) : false
        readonly property bool compareOpen: item ? Boolean(item.compareOpen) : false
        readonly property bool pinnedPreviewOpen: item ? Boolean(item.pinnedPreviewOpen) : false
        readonly property bool hasLiveOverlay: item ? Boolean(item.hasLiveOverlay) : false
        onHasLiveOverlayChanged: {
            if (hasLiveOverlay) ctxUnloadTimer.stop()
            else if (active) ctxUnloadTimer.restart()
        }
        Timer {
            id: ctxUnloadTimer
            interval: Math.max(Theme.animModal, 180) + 60
            repeat: false
            onTriggered: if (ctxOverlays.active && !ctxOverlays.hasLiveOverlay) ctxOverlays.active = false
        }
        function ensureLoaded(): void { ctxUnloadTimer.stop(); if (!active) active = true }
        function scheduleUnloadIfIdle(): void { if (active && !hasLiveOverlay) ctxUnloadTimer.restart() }
        function dismissTop(): bool { return item ? Boolean(item.dismissTop()) : false }
        function closeAllPopups(): void { if (item) item.closeAllPopups(); scheduleUnloadIfIdle() }
        function openRename(ids: var): void { ensureLoaded(); if (item) item.openRename(ids); scheduleUnloadIfIdle() }
        function openConvertFormat(ids: var, fmt: string): void { ensureLoaded(); if (item) item.openConvertFormat(ids, fmt); scheduleUnloadIfIdle() }
        function openCompare(ids: var): void { ensureLoaded(); if (item) item.openCompare(ids); scheduleUnloadIfIdle() }
        function openPinnedPreview(assetId: string): void { ensureLoaded(); if (item) item.openPinnedPreview(assetId); scheduleUnloadIfIdle() }
        function openBoardRefs(assetId: string): void { ensureLoaded(); if (item) item.openBoardRefs(assetId); scheduleUnloadIfIdle() }
        function openSystemTrashConfirm(ids: var): void { ensureLoaded(); if (item) item.openSystemTrashConfirm(ids); scheduleUnloadIfIdle() }
        function openRelocateOffline(): void { ensureLoaded(); if (item) item.openRelocateOffline(); scheduleUnloadIfIdle() }
        sourceComponent: Component { GalleryOverlaysHost { anchors.fill: parent; onSelectionCleared: host.clearGallerySelection() } }
    }
    ModalLoader {
        id: preferencesModalLoader
        shown: host.preferencesModalOpen
        sourceComponent: Component {
            PreferencesModal {
                activeTab: host.preferencesModalTab
                open: preferencesModalLoader.shown
                backdropSource: host.backdropSource
                onTabSelected: (tabId) => { host.preferencesModalTab = tabId }
                onClosed: host.preferencesModalOpen = false
            }
        }
    }
    ModalLoader { id: duplicateStudioLoader; shown: host.duplicateStudioOpen; sourceComponent: Component { DuplicateStudioModal { open: duplicateStudioLoader.shown; onClosed: host.duplicateStudioOpen = false } } }
    ModalLoader { id: batchExportLoader; shown: host.batchExportModalOpen; sourceComponent: Component { BatchExportModal { pendingAssetIds: host.batchExportAssetIds; open: batchExportLoader.shown; onClosed: host.batchExportModalOpen = false } } }
    ModalLoader {
        id: insightsModalLoader
        shown: host.insightsModalOpen
        sourceComponent: Component {
            LibraryInsightsModal {
                open: insightsModalLoader.shown
                onClosed: host.insightsModalOpen = false
                onJumpToSection: (sec) => { AppShellController.activePage = "gallery"; LibraryController.selectSection(sec) }
                onOpenDuplicateStudio: host.duplicateStudioOpen = true
            }
        }
    }
    ModalLoader {
        id: commandPalette
        z: 50
        property bool open: false
        shown: open
        onOpenChanged: if (!open && item && item.open) item.closePalette()
        function openPalette(): void { open = true; if (item) item.openPalette(); if (!item || !item.open) open = false }
        function closePalette(): void { if (item) item.closePalette(); open = false }
        sourceComponent: Component {
            CommandPaletteModal {
                anchors.fill: parent
                backdropSource: host.backdropSource
                selectedAssetIds: host.selectedAssetIds
                onClosed: commandPalette.open = false
                onOpenChanged: if (!open) commandPalette.open = false
                onTriggerAction: (act) => {
                    if (act === "closeLightbox") { if (host.lightboxOpen) host.closeLightboxRequested(); return }
                    if (act === "shuffle") { if (host.lightboxOpen) host.closeLightboxRequested(); AppShellController.activePage = "gallery"; LibraryController.shuffleGallery() }
                    else if (act === "duplicates") host.duplicateStudioOpen = true
                    else if (act === "culling") AiMcpController.setCullingModalOpen(true)
                    else if (act === "suggestedTags") AiMcpController.setSuggestedTagsModalOpen(true)
                    else if (act === "diffProposals") AiMcpController.openDiffPreview("")
                    else if (act === "referencePacks") AiMcpController.openReferencePackModal("")
                    else if (act === "watchInboxes") AiMcpController.setWatchInboxModalOpen(true)
                    else if (act === "insights") host.insightsModalOpen = true
                    else if (act === "batchExport") host.openBatchExport(host.selectedAssetIds)
                    else if (act === "rescanSelectedMeta") AiMcpController.rescanAiMetadata(host.selectedAssetIds)
                    else if (act === "rescanAllMeta") AiMcpController.rescanAiMetadata([])
                    else if (act === "toggleFilterBar") { if (host.lightboxOpen) host.closeLightboxRequested(); AppShellController.activePage = "gallery"; AppShellController.toggleFilterBar() }
                    else if (act === "toggleHue") { if (host.lightboxOpen) host.closeLightboxRequested(); AppShellController.activePage = "gallery"; AppShellController.toggleHueExplorer() }
                    else if (act === "toggleTheme") Theme.toggleTheme()
                    else if (act === "toggleMaximize") AppShellController.toggleMaximizeWindow()
                    else if (act === "import") host.importModalOpen = true
                    else if (act === "rescanIndexedDisk") ImportController.rescanIndexedLibrary(false)
                    else if (act === "libraryManager") host.libraryManagerModalOpen = true
                    else if (act === "sync") host.syncModalOpen = true
                    else if (act === "plugins") host.pluginModalOpen = true
                    else if (act === "preferences") host.openPreferences("appearance")
                    else if (act === "quitApp") AppShellController.quitApplication()
                    else if (act === "resetFilters") { if (host.lightboxOpen) host.closeLightboxRequested(); host.resetAllFiltersRequested() }
                    else if (act.indexOf("section:") === 0) {
                        const sec = act.substring(8)
                        if (host.lightboxOpen) host.closeLightboxRequested()
                        AppShellController.activePage = "gallery"
                        LibraryController.selectSection(sec)
                    }
                }
            }
        }
    }
    ModalLoader {
        id: pluginActionDialog
        z: 25
        property bool open: false
        shown: open
        onOpenChanged: if (!open && item && item.open) item.open = false
        function openForRequest(pluginId: string, actionId: string, actionMeta: var, assetIds: var, placement: string, pluginSettings: var): void {
            open = true
            if (item) item.openForRequest(pluginId, actionId, actionMeta, assetIds, placement, pluginSettings)
            if (!item || !item.open) open = false
        }
        sourceComponent: Component {
            PluginActionDialog {
                onClosed: pluginActionDialog.open = false
                onOpenChanged: if (!open) pluginActionDialog.open = false
            }
        }
    }
    ModalLoader {
        shown: AiMcpController.confirmOpen
        z: 30
        sourceComponent: Component { AiConfirmModal {} }
    }
    ModalLoader {
        id: stackDrawerLoader
        shown: AiMcpController.stackDrawerOpen
        visible: !host.stackDrawerPausedForLightbox
        enabled: !host.stackDrawerPausedForLightbox
        z: 28
        sourceComponent: Component {
            StackDrawerModal {
                dialogWidth: host.stackDrawerWidth
                dialogHeight: host.stackDrawerHeight
                cardOffsetX: host.stackDrawerOffsetX
                cardOffsetY: host.stackDrawerOffsetY
                pausedForLightbox: host.stackDrawerPausedForLightbox
                shortcutsEnabled: !host.modalAboveStackDrawer
                onResized: (w, h) => { host.stackDrawerWidth = w; host.stackDrawerHeight = h }
                onMoved: (ox, oy) => { host.stackDrawerOffsetX = ox; host.stackDrawerOffsetY = oy }
                onRequestCompare: (ids) => host.openCompare(ids)
                onRequestLocateAsset: (aid) => LibraryController.locateAssetInLibrary(aid)
                onRequestRenameStack: (sid, title) => host.openFolderAction("renameStack", sid, title, "")
                onRequestOpenLightbox: (items, idx) => {
                    host.stackDrawerPausedForLightbox = true
                    host.openStackLightboxRequested(items, idx)
                }
            }
        }
    }
    ModalLoader {
        shown: AiMcpController.diffPreviewOpen
        z: 32
        sourceComponent: Component { AiDiffPreviewModal {} }
    }
    ModalLoader {
        shown: AiMcpController.suggestedTagsModalOpen
        z: 29
        sourceComponent: Component { AiSuggestedTagsModal {} }
    }
    ModalLoader {
        shown: AiMcpController.cullingModalOpen
        z: 27
        sourceComponent: Component { CullingStudioModal {} }
    }
    ModalLoader {
        shown: AiMcpController.referencePackModalOpen
        z: 27
        sourceComponent: Component { ReferencePackModal {} }
    }
    ModalLoader {
        shown: AiMcpController.watchInboxModalOpen
        z: 27
        sourceComponent: Component { WatchInboxModal {} }
    }
}
