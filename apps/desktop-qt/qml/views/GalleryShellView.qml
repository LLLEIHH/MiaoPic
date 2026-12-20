// GalleryShellView.qml — Monolith Glass 全高穿透滚动缩略图画廊（pt: 68px, pb: 88px）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Dialogs
import QtQuick.Layouts
import MiaoPic

Item {
    id: galleryRoot

    property real topSafeInset: Theme.galleryTopSafe
    property real bottomSafeInset: Theme.galleryBottomSafe
    property bool galleryPaused: false
    property bool transitionFrozen: false
    property bool inspectorTransitionActive: false
    property real inspectorTransitionProgress: 1.0
    property real pendingTransitionTargetWidth: 0

    signal openImportModal()
    signal openPerformanceSettings()
    signal requestSaveSmartFolder(string query)
    signal requestClearSearch()
    signal requestOpenLightbox(int index)
    signal requestContextAction(string action, var payload)

    property int selectedCardIndex: viewport.selectedIndex
    property int selectedCount: viewport.selectedCount
    property int selectionVersion: viewport.selectionVersion
    readonly property bool marqueeActive: viewport.marqueeActive
    readonly property bool scrolling: viewport.scrolling
    property var selectedAssetIds: []
    property string selectedCardImage: ""
    property string selectedCardTitle: "未选中素材"
    property string selectedCardDims: "—"
    property string selectedCardFormat: "—"
    property int ctrlWheelFallbackAccum: 0

    readonly property bool hasSubfolders: LibraryController.currentSubfolderCount > 0
    readonly property real baseTopPadding: galleryRoot.topSafeInset + (topBanners.visible ? (topBanners.implicitHeight + 8) : 0)
    readonly property bool hasInfoBanner: LibraryController.activeSection === "trash"
        || LibraryController.similarActive || LibraryController.searchActive
        || LibraryController.activeTagIds.length > 0 || LibraryController.minRating > 0
        || LibraryController.snapshotTruncated
    readonly property bool hasStatusBanner: galleryRoot.hasInfoBanner || LibraryController.offlineRootCount > 0

    function applyGalleryZoomSteps(steps: int): void {
        if (steps === 0) return
        const nextCols = Math.max(2, Math.min(12, AppShellController.galleryColumns - steps))
        if (nextCols === AppShellController.galleryColumns) return
        const scrollRatio = viewport.maxScrollY > 0 ? (viewport.scrollY / viewport.maxScrollY) : 0
        AppShellController.galleryColumns = nextCols
        if (scrollRatio > 0) Qt.callLater(() => viewport.scrollToRatio(scrollRatio))
    }

    function clearSelection(): void { viewport.clearSelection() }
    function selectAll(): void { viewport.selectAll() }
    function scrollToAndSelectIndex(idx: int): void { viewport.scrollToIndex(idx) }
    function openExportDialog(ids: var): void { assetCtxMenu.openExportPicker(ids) }

    function cardMediaRectIn(idx: int, targetItem: Item): var {
        if (!targetItem || idx < 0 || !galleryRoot.visible || viewport.width <= 1 || viewport.height <= 1) return null
        const r = viewport.cardRect(idx)
        if (!r || Number(r.w) <= 4 || Number(r.h) <= 4) return null
        const localX = Number(r.x) + 1
        const localY = Number(r.y) + viewport.topPadding - viewport.scrollY + 1
        const footerH = AppShellController.showCardMeta ? 50.0 : 0.0
        const mediaW = Math.max(4, Number(r.w) - 2)
        const mediaH = Math.max(4, Number(r.h) - footerH - (footerH > 0 ? 1 : 2))
        if (localY + mediaH < -40 || localY > viewport.height + 40) return null
        const pt = viewport.mapToItem(targetItem, localX, localY)
        return { x: pt.x, y: pt.y, w: mediaW, h: mediaH }
    }

    function openSubfolderById(fid: string): void {
        if (!fid || fid.length === 0) return
        viewport.clearSelection()
        viewport.scrollY = 0
        LibraryController.openSubfolder(fid)
    }

    function syncSelectionState(): void {
        // 框选拖拽期间将选区真相留在 C++，避免每帧复制全量 ID 列表并触发 MCP/侧栏同步（B#9）；
        // 松手结束框选时（onMarqueeActiveChanged）一次性物化完整 ID 列表与详情
        if (viewport.marqueeActive) return
        const idx = viewport.selectedIndex
        if (viewport.selectedCount <= 0 || idx < 0) {
            if (galleryRoot.selectedAssetIds.length > 0) galleryRoot.selectedAssetIds = []
            galleryRoot.selectedCardImage = ""
            galleryRoot.selectedCardTitle = "未选中素材"
            galleryRoot.selectedCardDims = "—"
            galleryRoot.selectedCardFormat = "—"
            OrganizeController.clearAssetDetail()
            selectionPredecodeTimer.stop()
            return
        }
        const ids = LibraryController.assetIdsForIndices(viewport.selectedIndices)
        galleryRoot.selectedAssetIds = ids
        if (ids.length === 0) {
            galleryRoot.selectedCardImage = ""
            galleryRoot.selectedCardTitle = "未选中素材"
            galleryRoot.selectedCardDims = "—"
            galleryRoot.selectedCardFormat = "—"
            OrganizeController.clearAssetDetail()
            selectionPredecodeTimer.stop()
            return
        }
        const meta = LibraryController.assetAt(idx)
        if (meta && meta.id) {
            galleryRoot.selectedCardImage = meta.thumbUrl || ""
            galleryRoot.selectedCardTitle = meta.fileName || ("素材 #" + idx)
            galleryRoot.selectedCardDims = meta.dimensions || "—"
            galleryRoot.selectedCardFormat = meta.isOffline ? ("离线卷 · " + (meta.ext || "")) : ((meta.ext || "图像") + " 原图")
        }
        if (ids.length === 1) OrganizeController.loadAssetDetail(ids[0])
        else OrganizeController.clearAssetDetail()
        selectionPredecodeTimer.targetAssetId = ids[0]
        selectionPredecodeTimer.restart()
    }

    function triggerLayout(immediate: bool): void {
        if (!galleryRoot.visible || viewport.width <= 100) { relayoutTimer.stop(); return }
        const targetW = (galleryRoot.inspectorTransitionActive && galleryRoot.pendingTransitionTargetWidth > 100)
            ? galleryRoot.pendingTransitionTargetWidth : viewport.width
        if (immediate) {
            relayoutTimer.stop()
            LibraryController.recomputeLayout(targetW, AppShellController.galleryColumns, AppShellController.activeViewMode, AppShellController.showCardMeta ? 50.0 : 0.0)
        } else {
            relayoutTimer.restart()
        }
    }

    function beginInspectorTransition(targetViewportWidth: real): void {
        if (!galleryRoot.visible || targetViewportWidth <= 100) return
        relayoutTimer.stop()
        galleryRoot.inspectorTransitionActive = true
        galleryRoot.pendingTransitionTargetWidth = targetViewportWidth
        viewport.beginLayoutTransition()
        LibraryController.recomputeLayout(targetViewportWidth, AppShellController.galleryColumns, AppShellController.activeViewMode, AppShellController.showCardMeta ? 50.0 : 0.0)
        if (!viewport.layoutTransitionActive) viewport.finishLayoutTransition()
    }

    function finishInspectorTransition(): void {
        viewport.finishLayoutTransition()
        galleryRoot.inspectorTransitionActive = false
        if (galleryRoot.visible && viewport.width > 100 && Math.abs(viewport.width - galleryRoot.pendingTransitionTargetWidth) > 1.5) {
            galleryRoot.triggerLayout(true)
        }
    }

    function statusBannerText(): string {
        const truncTip = LibraryController.snapshotTruncated
            ? (" · 已加载前 " + LibraryController.currentAssetCount + " / 共 " + LibraryController.snapshotMatchedTotal + " 项（全选仅覆盖已加载项）")
            : ""
        if (LibraryController.activeSection === "trash") return "回收站（" + LibraryController.countTrashed + " 项）· 选中后可恢复或永久删除" + truncTip
        if (LibraryController.similarActive) {
            const countStr = LibraryController.snapshotTruncated
                ? ("已显示 " + LibraryController.currentAssetCount + " / 共 " + LibraryController.snapshotMatchedTotal + " 项")
                : (LibraryController.currentAssetCount + " 项")
            if (LibraryController.similarMode === "visual-text")
                return "视觉搜图 · " + LibraryController.similarLabel + " · " + countStr
            if (LibraryController.similarMode === "visual-image")
                return "以图搜图 · " + LibraryController.similarLabel + " · " + countStr
            if (LibraryController.similarMode === "visual-similar")
                return "视觉相似图 · 参照「" + LibraryController.similarLabel + "」· " + countStr
            return "相似图 · 参照「" + LibraryController.similarLabel + "」· " + countStr
        }
        if (LibraryController.searchActive) {
            if (LibraryController.searchError.length > 0) return "搜索语法错误：" + LibraryController.searchError
            const scope = LibraryController.searchScopeLabel.length > 0 ? LibraryController.searchScopeLabel : "当前范围"
            const prefix = LibraryController.activeSection === "smart" ? "智能文件夹" : "搜索结果"
            const issueTip = LibraryController.searchIssues.length > 0 ? (" · 已忽略：" + LibraryController.searchIssues.join("；")) : ""
            return prefix + " · " + scope + " · " + LibraryController.searchTotal + " 项" + issueTip + truncTip
        }
        if (LibraryController.minRating > 0) return "星标 ≥ " + LibraryController.minRating + "★ · " + LibraryController.currentAssetCount + " 项" + truncTip
        if (LibraryController.activeTagIds.length > 0) return "标签筛选（" + LibraryController.activeTagIds.length + " 个 · " + (LibraryController.tagMatchMode === "and" ? "且" : "或") + "）· " + LibraryController.currentAssetCount + " 项" + truncTip
        return "当前视图共 " + LibraryController.snapshotMatchedTotal + " 项，仅已加载前 " + LibraryController.currentAssetCount + " 项（全选仅覆盖已加载项，可通过筛选或检索缩小范围）"
    }

    Component.onCompleted: galleryRoot.triggerLayout(true)
    onVisibleChanged: galleryRoot.visible ? galleryRoot.triggerLayout(true) : relayoutTimer.stop()
    onGalleryPausedChanged: if (galleryPaused) selectionPredecodeTimer.stop()

    Connections {
        target: AppShellController
        function onGalleryColumnsChanged(): void { galleryRoot.triggerLayout(true) }
        function onActiveViewModeChanged(): void { galleryRoot.triggerLayout(true) }
        function onShowCardMetaChanged(): void { galleryRoot.triggerLayout(true) }
    }

    Connections {
        target: LibraryController
        function onFilterChanged(): void { viewport.clearSelection(); viewport.scrollY = 0 }
        function onSnapshotChanged(): void {
            if (viewport.selectedIndex >= LibraryController.currentAssetCount) viewport.clearSelection()
            galleryRoot.triggerLayout(true)
            galleryRoot.syncSelectionState()
        }
        function onSingleCardDataChanged(itemIndex: int): void { if (itemIndex === galleryRoot.selectedCardIndex) galleryRoot.syncSelectionState() }
    }

    Timer { id: relayoutTimer; interval: 16; repeat: false; onTriggered: galleryRoot.triggerLayout(true) }
    Timer {
        id: selectionPredecodeTimer
        property string targetAssetId: ""
        interval: 45; repeat: false
        onTriggered: if (targetAssetId.length > 0) TransferController.preloadPreviewNeighbors([targetAssetId])
    }

    Component {
        id: galleryCardComp
        MasonryCardItem {
            galleryActive: galleryRoot.visible
            galleryPaused: galleryRoot.galleryPaused
            gridLutSource: galleryGridLutTex
            gridLutEnabled: ColorController.gridLutActive
        }
    }

    // 全画廊共享的单张 1089×33 2D Strip 3D LUT 纹理（~140 KB GPU 显存，广色域 SDR 屏自动防过饱和）
    Image {
        id: galleryGridLutTex
        width: 1089; height: 33; z: -20; opacity: 0.001
        asynchronous: false; cache: false; smooth: true; mipmap: false
        source: ColorController.gridLutUrl
    }

    Rectangle {
        anchors.fill: parent; color: Theme.bgCanvas
        Behavior on color { ColorAnimation { duration: Theme.animNormal } }
    }

    // 文件夹卡片共享矢量图集（置于静止根节点，检查器开合动画期冻结重建以杜绝逐帧 FBO 重绘）
    FolderCardAtlas {
        id: folderCardAtlas
        active: galleryRoot.hasSubfolders && galleryRoot.visible
        Binding on cardWidth {
            value: subfolderSection.cardWidth
            when: !galleryRoot.inspectorTransitionActive && !galleryRoot.transitionFrozen
            restoreMode: Binding.RestoreNone
        }
    }

    // 空白区域 Ctrl+滚轮缩放兜底
    MouseArea {
        anchors.fill: parent; z: -1; acceptedButtons: Qt.NoButton
        onWheel: (wheel) => {
            if ((wheel.modifiers & Qt.ControlModifier) !== 0) {
                const dy = wheel.angleDelta.y !== 0 ? wheel.angleDelta.y : (wheel.pixelDelta.y * 2)
                if (dy !== 0) {
                    if ((galleryRoot.ctrlWheelFallbackAccum > 0 && dy < 0) || (galleryRoot.ctrlWheelFallbackAccum < 0 && dy > 0)) galleryRoot.ctrlWheelFallbackAccum = 0
                    galleryRoot.ctrlWheelFallbackAccum += dy
                    const steps = Math.trunc(galleryRoot.ctrlWheelFallbackAccum / 120)
                    if (steps !== 0) { galleryRoot.ctrlWheelFallbackAccum -= steps * 120; galleryRoot.applyGalleryZoomSteps(steps) }
                    wheel.accepted = true
                    return
                }
            }
            galleryRoot.ctrlWheelFallbackAccum = 0
            wheel.accepted = false
        }
    }

    // 全高穿透滚动虚拟瀑布流视口
    MasonryViewportItem {
        id: viewport
        anchors { top: parent.top; bottom: parent.bottom; left: parent.left; right: parent.right; leftMargin: 12; rightMargin: 14 }
        visible: LibraryController.currentAssetCount > 0 || galleryRoot.hasSubfolders
        controller: LibraryController
        cardDelegate: galleryCardComp
        overscan: 240
        topPadding: galleryRoot.baseTopPadding + (galleryRoot.hasSubfolders ? (subfolderSection.estimatedHeight + 12) : 0)
        bottomPadding: galleryRoot.bottomSafeInset
        layoutTransitionProgress: galleryRoot.inspectorTransitionProgress

        onFastScrollingChanged: AppShellController.galleryFastScrolling = viewport.fastScrolling
        onScrollYChanged: {
            if (LibraryController.hasMoreAssets && !LibraryController.loadingMoreAssets
                && viewport.maxScrollY > 0 && (viewport.maxScrollY - viewport.scrollY) < 1800) {
                LibraryController.loadMoreAssets()
            }
        }
        Component.onDestruction: AppShellController.galleryFastScrolling = false
        onWidthChanged: if (galleryRoot.visible && viewport.width > 100 && !galleryRoot.inspectorTransitionActive) galleryRoot.triggerLayout(LibraryController.currentAssetCount === 0)
        onSelectionChanged: galleryRoot.syncSelectionState()
        onMarqueeActiveChanged: if (!viewport.marqueeActive) galleryRoot.syncSelectionState()
        onCardDragStarted: (indices, sx, sy, gx, gy) => OrganizeController.beginCardDragAt(LibraryController.assetIdsForIndices(indices), sx, sy, gx, gy)
        onCardDragMoved: (sx, sy, gx, gy) => OrganizeController.updateCardDragAt(sx, sy, gx, gy)
        onCardDragFinished: (sx, sy, gx, gy) => { OrganizeController.updateCardDragAt(sx, sy, gx, gy); OrganizeController.finishCardDrag() }
        onCardDragCancelled: OrganizeController.cancelCardDrag()
        onCardDoubleClicked: (idx) => galleryRoot.requestOpenLightbox(idx)
        onZoomWheelRequested: (steps) => galleryRoot.applyGalleryZoomSteps(steps)
        onCardContextMenuRequested: (hitIdx, lx, ly, sx, sy) => {
            galleryRoot.syncSelectionState()
            assetCtxMenu.openForSelection(viewport, lx, ly, hitIdx, galleryRoot.selectedAssetIds)
        }

        SubfolderGridSection {
            id: subfolderSection
            visible: galleryRoot.hasSubfolders && (galleryRoot.baseTopPadding - viewport.scrollY + subfolderSection.estimatedHeight) > -240
            x: 0; y: galleryRoot.baseTopPadding - viewport.scrollY; width: viewport.width; z: 500
            viewportScrollY: viewport.scrollY; viewportHeight: viewport.height; sectionBaseY: galleryRoot.baseTopPadding
            scrolling: viewport.scrolling; galleryActive: galleryRoot.visible; folderAtlas: folderCardAtlas
            subfolders: LibraryController.currentSubfolders; assetCount: LibraryController.currentAssetCount
            onOpenSubfolder: (fid) => galleryRoot.openSubfolderById(fid)
            onSubfolderContextMenuRequested: (fid, fname, fcolor, anchorItem, lx, ly) => {
                subfolderCtxMenu.targetFolderId = fid
                subfolderCtxMenu.targetFolderName = fname
                subfolderCtxMenu.targetFolderColor = fcolor || ""
                subfolderCtxMenu.popup(anchorItem, lx, ly)
            }
        }

        Rectangle {
            z: 1000; visible: viewport.marqueeActive
            x: viewport.marqueeRect.x; y: viewport.marqueeRect.y; width: viewport.marqueeRect.width; height: viewport.marqueeRect.height
            radius: Theme.radiusXs; color: Theme.accentSoft; border.width: 1; border.color: Theme.accent
        }
    }

    // 顶部离线卷与活跃筛选/回收站状态横幅
    ColumnLayout {
        id: topBanners
        visible: galleryRoot.hasStatusBanner
        anchors { top: parent.top; left: parent.left; right: parent.right; topMargin: galleryRoot.topSafeInset; leftMargin: 12; rightMargin: 14 }
        spacing: 6; z: 10

        OfflineBanner { Layout.fillWidth: true }

        Rectangle {
            Layout.fillWidth: true; implicitHeight: 32; visible: galleryRoot.hasInfoBanner
            radius: Theme.radiusSm; color: Theme.glassPopover; border.width: 1
            border.color: LibraryController.searchError.length > 0 ? Theme.statusError : (LibraryController.searchIssues.length > 0 ? Theme.statusBusy : Theme.borderHud)

            RowLayout {
                anchors { fill: parent; leftMargin: 10; rightMargin: 8 }
                spacing: 8

                MText {
                    Layout.fillWidth: true
                    text: galleryRoot.statusBannerText()
                    color: LibraryController.searchError.length > 0 ? Theme.statusError : (LibraryController.searchIssues.length > 0 ? Theme.statusBusy : Theme.textSecondary)
                    fontSize: Theme.fontSizeXs; elideRight: true
                }
                MButton {
                    visible: LibraryController.hasMoreAssets
                    enabled: !LibraryController.loadingMoreAssets
                    text: {
                        if (LibraryController.loadingMoreAssets) return "加载中…"
                        if (LibraryController.similarActive) {
                            const rem = LibraryController.similarRemainingCount
                            return (rem > 0 && rem < 500) ? ("加载剩余 " + rem + " 项") : "加载更多 (+500)"
                        }
                        return "加载更多"
                    }
                    compact: true; variant: "ghost"
                    onClicked: LibraryController.loadMoreAssets()
                }
                MButton { visible: LibraryController.searchActive && LibraryController.activeSection !== "smart" && LibraryController.searchError.length === 0 && !LibraryController.readOnly; text: "✦ 存为智能文件夹"; compact: true; variant: "ghost"; onClicked: galleryRoot.requestSaveSmartFolder(LibraryController.activeSearchQuery) }
                MButton {
                    visible: LibraryController.similarActive
                    text: LibraryController.similarMode === "visual-text" ? "清除视觉搜图"
                        : (LibraryController.similarMode === "visual-image" ? "清除以图搜图" : "清除相似图")
                    compact: true; variant: "ghost"
                    onClicked: {
                        if (LibraryController.similarMode === "visual-text") galleryRoot.requestClearSearch()
                        else LibraryController.clearSimilarFilter()
                    }
                }
                MButton { visible: LibraryController.searchActive; text: "清除检索"; compact: true; variant: "ghost"; onClicked: galleryRoot.requestClearSearch() }
                MButton { visible: !LibraryController.searchActive && LibraryController.minRating > 0; text: "清除星级"; compact: true; variant: "ghost"; onClicked: LibraryController.setMinRating(0) }
                MButton { visible: !LibraryController.searchActive && LibraryController.activeTagIds.length > 0; text: "清空标签"; compact: true; variant: "ghost"; onClicked: LibraryController.clearTagFilters() }
            }
        }
    }

    // 右侧极简 0 漂移拖拽滚动条
    Rectangle {
        id: track
        visible: (LibraryController.currentAssetCount > 0 || galleryRoot.hasSubfolders) && viewport.maxScrollY > 1
        anchors { top: parent.top; bottom: parent.bottom; right: parent.right; topMargin: galleryRoot.topSafeInset; bottomMargin: 20; rightMargin: 2 }
        width: 10; radius: 5; color: "transparent"; z: 12

        readonly property real totalVirtualH: viewport.maxScrollY + viewport.height
        readonly property real thumbH: totalVirtualH > 0 ? Math.max(36, Math.min(height, height * (viewport.height / totalVirtualH))) : height
        readonly property real maxThumbY: Math.max(1, height - thumbH)
        readonly property real ratio: viewport.maxScrollY > 0 ? (viewport.scrollY / viewport.maxScrollY) : 0

        Rectangle {
            x: 2; width: 5; height: track.thumbH; y: track.ratio * track.maxThumbY; radius: 3
            color: dragArea.pressed ? Theme.accent : (dragArea.containsMouse ? Theme.textSecondary : Theme.textMuted)
            opacity: (dragArea.pressed || dragArea.containsMouse) ? 0.85 : 0.35
        }
        MouseArea {
            id: dragArea
            anchors.fill: parent; hoverEnabled: true
            function jump(my: real): void { viewport.scrollToRatio(Math.max(0, Math.min(1, (my - track.thumbH * 0.5) / track.maxThumbY))) }
            onPressed: (m) => { viewport.setScrollbarDragging(true); jump(m.y) }
            onPositionChanged: (m) => { if (pressed) jump(m.y) }
            onReleased: viewport.setScrollbarDragging(false)
            onCanceled: viewport.setScrollbarDragging(false)
        }
    }

    // 空画廊极简引导态
    ColumnLayout {
        anchors.centerIn: parent
        visible: LibraryController.currentAssetCount === 0 && !galleryRoot.hasSubfolders
        spacing: 12

        MText {
            Layout.alignment: Qt.AlignHCenter
            text: !LibraryController.libraryOpen ? "尚未打开素材库"
                : (LibraryController.activeSection === "trash" ? "回收站为空"
                    : (LibraryController.activeSection === "all" && LibraryController.activeTagIds.length === 0 && LibraryController.minRating === 0 ? "当前素材库为空" : "当前筛选条件下暂无素材"))
            color: Theme.textPrimary; fontSize: Theme.fontSizeLg; fontWeight: Theme.weightEmphasis
        }
        MText { Layout.alignment: Qt.AlignHCenter; text: "拖入图片或文件夹、按 Ctrl+V 粘贴，或导入 Eagle 库"; color: Theme.textSecondary; fontSize: Theme.fontSizeXs }
        RowLayout {
            Layout.alignment: Qt.AlignHCenter; spacing: 8
            MButton { text: "导入素材..."; variant: "primary"; onClicked: galleryRoot.openImportModal() }
            MButton { text: "粘贴图片 (Ctrl+V)"; enabled: LibraryController.libraryOpen && !LibraryController.readOnly; onClicked: ImportController.pasteFromClipboard() }
        }
    }

    AssetContextMenu {
        id: assetCtxMenu
        onRequestOpenLightbox: (idx) => galleryRoot.requestOpenLightbox(idx)
        onRequestCompare: (ids) => galleryRoot.requestContextAction("compare", ids)
        onRequestPinnedPreview: (aid) => galleryRoot.requestContextAction("pin", aid)
        onRequestEditTags: (ids) => galleryRoot.requestContextAction("editTags", ids)
        onRequestRename: (ids) => galleryRoot.requestContextAction("rename", ids)
        onRequestConvertFormat: (ids, fmt) => galleryRoot.requestContextAction("convertFormat", { ids: ids, format: fmt })
        onRequestBoardRefs: (aid) => galleryRoot.requestContextAction("boardRefs", aid)
        onRequestCreateBoardForAssets: (ids) => galleryRoot.requestContextAction("createBoard", ids)
        onRequestSystemTrashConfirm: (ids) => galleryRoot.requestContextAction("sysTrash", ids)
        onRequestRelocateOffline: galleryRoot.requestContextAction("relocate", "")
        onRequestClearSelection: galleryRoot.clearSelection()
    }

    FolderDialog {
        id: subfolderExportDirDialog
        property string targetFolderId: ""
        property string targetFolderName: ""
        title: targetFolderName.length > 0 ? ("选择「" + targetFolderName + "」的导出目标目录") : "选择文件夹导出目标目录"
        onAccepted: if (targetFolderId.length > 0) OrganizeController.exportFolder(targetFolderId, selectedFolder.toString())
    }

    MContextMenu {
        id: subfolderCtxMenu
        autoFitWidth: true

        property string targetFolderId: ""
        property string targetFolderName: ""
        property string targetFolderColor: ""
        readonly property bool canWrite: LibraryController.libraryOpen && !LibraryController.readOnly

        MContextMenuItem { enabled: false; text: "文件夹：「" + subfolderCtxMenu.targetFolderName + "」" }
        MContextSeparator {}
        MContextMenuItem { text: "打开文件夹"; onTriggered: galleryRoot.openSubfolderById(subfolderCtxMenu.targetFolderId) }
        MContextMenuItem { enabled: subfolderCtxMenu.canWrite; text: "新建子文件夹"; onTriggered: if (subfolderCtxMenu.targetFolderId.length > 0) galleryRoot.requestContextAction("createSubfolder", subfolderCtxMenu.targetFolderId) }
        MContextMenuItem { enabled: subfolderCtxMenu.canWrite; text: "重命名"; onTriggered: if (subfolderCtxMenu.targetFolderId.length > 0) galleryRoot.requestContextAction("renameSubfolder", { id: subfolderCtxMenu.targetFolderId, name: subfolderCtxMenu.targetFolderName }) }
        MContextMenuItem {
            enabled: LibraryController.libraryOpen; text: "导出文件夹..."
            onTriggered: if (subfolderCtxMenu.targetFolderId.length > 0) { subfolderExportDirDialog.targetFolderId = subfolderCtxMenu.targetFolderId; subfolderExportDirDialog.targetFolderName = subfolderCtxMenu.targetFolderName; subfolderExportDirDialog.open() }
        }
        MContextMenuItem { danger: true; enabled: subfolderCtxMenu.canWrite; text: "解散文件夹"; onTriggered: if (subfolderCtxMenu.targetFolderId.length > 0) OrganizeController.requestDissolveFolder(subfolderCtxMenu.targetFolderId) }
        MContextSeparator {}
        FolderColorMenuRow {
            writable: subfolderCtxMenu.canWrite; currentColor: subfolderCtxMenu.targetFolderColor
            onColorSelected: (hex) => { subfolderCtxMenu.close(); if (subfolderCtxMenu.targetFolderId.length > 0) OrganizeController.setFolderColor(subfolderCtxMenu.targetFolderId, hex) }
            onCustomColorRequested: {
                const payload = { id: subfolderCtxMenu.targetFolderId, name: subfolderCtxMenu.targetFolderName, color: subfolderCtxMenu.targetFolderColor }
                subfolderCtxMenu.close()
                if (payload.id.length > 0) galleryRoot.requestContextAction("customFolderColor", payload)
            }
        }
        MContextSeparator {}
        MContextMenuItem { enabled: subfolderCtxMenu.canWrite; text: "删除文件夹(保留素材)"; onTriggered: if (subfolderCtxMenu.targetFolderId.length > 0) OrganizeController.deleteFolder(subfolderCtxMenu.targetFolderId) }
        MContextMenuItem { danger: true; enabled: subfolderCtxMenu.canWrite; text: "删除文件夹(删除素材)"; onTriggered: if (subfolderCtxMenu.targetFolderId.length > 0) OrganizeController.requestDeleteFolderWithAssets(subfolderCtxMenu.targetFolderId) }
    }

    ImportProgressBar { anchors { left: parent.left; bottom: parent.bottom; leftMargin: 16; bottomMargin: 72 } z: 25 }

    // 低干扰后台缩略图预生成状态胶囊
    Rectangle {
        visible: MediaLabController.thumbPregenActive && MediaLabController.thumbPregenTotal > 0 && !ImportController.barVisible
        anchors { left: parent.left; bottom: parent.bottom; leftMargin: 16; bottomMargin: 18 }
        z: 24; implicitWidth: Math.min(280, pregenPillRow.implicitWidth + 20); implicitHeight: 30; radius: Theme.radiusDock
        color: pregenPillHover.containsMouse ? Theme.bgElevated : Theme.glassPopover
        border.width: 1; border.color: pregenPillHover.containsMouse ? Theme.accentRing : Theme.borderHud; clip: true
        Behavior on color { ColorAnimation { duration: Theme.animFast } }

        RowLayout {
            id: pregenPillRow
            anchors.centerIn: parent; spacing: 7
            Rectangle { implicitWidth: 7; implicitHeight: 7; radius: 4; color: MediaLabController.thumbPregenPaused ? Theme.statusBusy : Theme.accent }
            MText {
                text: (MediaLabController.thumbPregenPaused ? "缩略图生成暂停 " : "正在生成缩略图 ")
                    + MediaLabController.thumbPregenDone + " / " + MediaLabController.thumbPregenTotal
                color: Theme.textSecondary; fontSize: Theme.fontSizeXs; elideRight: true
            }
        }
        Rectangle {
            anchors { left: parent.left; bottom: parent.bottom }
            height: 2; width: parent.width * MediaLabController.thumbPregenRatio
            color: MediaLabController.thumbPregenPaused ? Theme.statusBusy : Theme.accent
            Behavior on width { NumberAnimation { duration: 240; easing.type: Easing.OutCubic } }
        }
        MouseArea { id: pregenPillHover; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor; onClicked: galleryRoot.openPerformanceSettings() }
        MTooltip { visible: pregenPillHover.containsMouse; text: "后台生成中，点击打开性能设置" }
    }

    DropArea {
        id: dropArea
        anchors.fill: parent; z: 40
        onEntered: (drag) => { if (drag.hasUrls) drag.acceptProposedAction(); else drag.accepted = false }
        onDropped: (drop) => { if (drop.hasUrls) { ImportController.importUrls(drop.urls); drop.acceptProposedAction() } }
    }

    Rectangle {
        anchors { fill: parent; margins: 14; topMargin: galleryRoot.topSafeInset }
        z: 39; visible: dropArea.containsDrag; radius: Theme.radiusInspector
        color: Theme.accentSoft; border { width: 2; color: Theme.accent }
        MText {
            anchors.centerIn: parent
            text: "松开导入（" + (ImportController.importMode === "indexed" ? "本地索引" : "托管复制") + "）"
            color: Theme.textPrimary; fontSize: Theme.fontSizeLg; fontWeight: Theme.weightEmphasis
        }
    }
}
