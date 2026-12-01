// GalleryShellView.qml — Monolith Glass 全高穿透滚动缩略图画廊（pt: 68px, pb: 88px）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: galleryRoot

    property real topSafeInset: Theme.galleryTopSafe
    property real bottomSafeInset: Theme.galleryBottomSafe

    signal openImportModal()
    signal requestSaveSmartFolder(string query)
    signal requestClearSearch()
    signal requestOpenLightbox(int index)
    signal requestContextAction(string action, var payload)

    property int selectedCardIndex: viewport.selectedIndex
    property int selectedCount: viewport.selectedCount
    property var selectedIndices: viewport.selectedIndices
    property var selectedAssetIds: []
    property string selectedCardImage: ""
    property string selectedCardTitle: "未选中素材"
    property string selectedCardDims: "—"
    property string selectedCardFormat: "—"
    property int ctrlWheelFallbackAccum: 0

    readonly property bool hasStatusBanner: LibraryController.activeSection === "trash"
        || LibraryController.similarActive
        || LibraryController.searchActive
        || LibraryController.activeTagIds.length > 0
        || LibraryController.minRating > 0
        || LibraryController.offlineRootCount > 0

    function applyGalleryZoomSteps(steps: int): void {
        if (steps === 0) return
        const curCols = AppShellController.galleryColumns
        const nextCols = Math.max(2, Math.min(12, curCols - steps))
        if (nextCols === curCols) return
        const scrollRatio = viewport.maxScrollY > 0 ? (viewport.scrollY / viewport.maxScrollY) : 0
        AppShellController.galleryColumns = nextCols
        if (scrollRatio > 0) {
            Qt.callLater(() => { viewport.scrollToRatio(scrollRatio) })
        }
    }

    function clearSelection(): void { viewport.clearSelection() }
    function selectAll(): void { viewport.selectAll() }
    function scrollToAndSelectIndex(idx: int): void { viewport.scrollToIndex(idx) }
    function openExportDialog(ids: var): void { assetCtxMenu.openExportPicker(ids) }

    function syncSelectionState(): void {
        const ids = LibraryController.assetIdsForIndices(viewport.selectedIndices)
        galleryRoot.selectedAssetIds = ids

        const idx = viewport.selectedIndex
        if (idx < 0 || ids.length === 0) {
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
            galleryRoot.selectedCardFormat = meta.isOffline
                ? ("离线卷 · " + (meta.ext || ""))
                : ((meta.ext || "图像") + " 原图")
        }

        if (ids.length === 1) OrganizeController.loadAssetDetail(ids[0])
        else OrganizeController.clearAssetDetail()
        selectionPredecodeTimer.targetAssetId = ids[0]
        selectionPredecodeTimer.restart()
    }

    function triggerLayout(immediate: bool): void {
        if (!galleryRoot.visible || viewport.width <= 100) { relayoutTimer.stop(); return }
        if (immediate) {
            relayoutTimer.stop()
            const footerH = AppShellController.showCardMeta ? 50.0 : 0.0
            LibraryController.recomputeLayout(
                viewport.width,
                AppShellController.galleryColumns,
                AppShellController.activeViewMode,
                footerH
            )
        } else {
            relayoutTimer.restart()
        }
    }

    Component.onCompleted: galleryRoot.triggerLayout(true)
    onVisibleChanged: {
        if (galleryRoot.visible) galleryRoot.triggerLayout(true)
        else relayoutTimer.stop()
    }

    Connections {
        target: AppShellController
        function onGalleryColumnsChanged(): void { galleryRoot.triggerLayout(true) }
        function onActiveViewModeChanged(): void { galleryRoot.triggerLayout(true) }
        function onShowCardMetaChanged(): void { galleryRoot.triggerLayout(true) }
    }

    Connections {
        target: LibraryController
        function onFilterChanged(): void { viewport.clearSelection() }
        function onSnapshotChanged(): void {
            if (viewport.selectedIndex >= LibraryController.currentAssetCount) {
                viewport.clearSelection()
            }
            galleryRoot.triggerLayout(true)
            galleryRoot.syncSelectionState()
        }
    }

    Timer {
        id: relayoutTimer
        interval: 16
        repeat: false
        onTriggered: galleryRoot.triggerLayout(true)
    }
    Timer {
        id: selectionPredecodeTimer
        property string targetAssetId: ""
        interval: 45
        repeat: false
        onTriggered: if (targetAssetId.length > 0) TransferController.preloadPreviewNeighbors([targetAssetId])
    }

    Component {
        id: galleryCardComp
        MasonryCardItem {}
    }

    // 纯中性画布底（亮室默认 #EFEFF1 / 暗房专业 #0C0C0E）
    Rectangle {
        anchors.fill: parent
        color: Theme.bgCanvas
        Behavior on color { ColorAnimation { duration: Theme.animNormal } }
    }

    // 空白区域 Ctrl+滚轮缩放兜底
    MouseArea {
        anchors.fill: parent
        z: -1
        acceptedButtons: Qt.NoButton
        onWheel: (wheel) => {
            if ((wheel.modifiers & Qt.ControlModifier) !== 0) {
                const dy = wheel.angleDelta.y !== 0 ? wheel.angleDelta.y : (wheel.pixelDelta.y * 2)
                if (dy !== 0) {
                    if ((galleryRoot.ctrlWheelFallbackAccum > 0 && dy < 0)
                        || (galleryRoot.ctrlWheelFallbackAccum < 0 && dy > 0)) {
                        galleryRoot.ctrlWheelFallbackAccum = 0
                    }
                    galleryRoot.ctrlWheelFallbackAccum += dy
                    const steps = Math.trunc(galleryRoot.ctrlWheelFallbackAccum / 120)
                    if (steps !== 0) {
                        galleryRoot.ctrlWheelFallbackAccum -= steps * 120
                        galleryRoot.applyGalleryZoomSteps(steps)
                    }
                    wheel.accepted = true
                    return
                }
            }
            galleryRoot.ctrlWheelFallbackAccum = 0
            wheel.accepted = false
        }
    }

    // 全高穿透滚动虚拟瀑布流视口（首行起于 topPadding，滚动时无缝穿透顶部搜索 HUD 与底部 Dock）
    MasonryViewportItem {
        id: viewport
        anchors.top: parent.top
        anchors.bottom: parent.bottom
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.leftMargin: 12
        anchors.rightMargin: 14
        visible: LibraryController.currentAssetCount > 0
        controller: LibraryController
        cardDelegate: galleryCardComp
        overscan: 480
        topPadding: galleryRoot.topSafeInset + (topBanners.visible ? (topBanners.implicitHeight + 8) : 0)
        bottomPadding: galleryRoot.bottomSafeInset

        onWidthChanged: {
            if (!galleryRoot.visible || viewport.width <= 100) return
            galleryRoot.triggerLayout(LibraryController.currentAssetCount === 0)
        }
        onSelectionChanged: galleryRoot.syncSelectionState()
        onCardDragStarted: (indices, sx, sy) => {
            const ids = LibraryController.assetIdsForIndices(indices)
            OrganizeController.beginCardDrag(ids, sx, sy)
        }
        onCardDragMoved: (sx, sy) => OrganizeController.updateCardDrag(sx, sy)
        onCardDragFinished: (sx, sy) => {
            OrganizeController.updateCardDrag(sx, sy)
            OrganizeController.finishCardDrag()
        }
        onCardDragCancelled: OrganizeController.cancelCardDrag()
        onCardDoubleClicked: (idx) => galleryRoot.requestOpenLightbox(idx)
        onZoomWheelRequested: (steps) => galleryRoot.applyGalleryZoomSteps(steps)
        onCardContextMenuRequested: (hitIdx, lx, ly, sx, sy) => {
            galleryRoot.syncSelectionState()
            assetCtxMenu.openForSelection(viewport, lx, ly, hitIdx, galleryRoot.selectedAssetIds)
        }

        // 橡皮筋框选视觉矩形
        Rectangle {
            z: 1000
            visible: viewport.marqueeActive
            x: viewport.marqueeRect.x
            y: viewport.marqueeRect.y
            width: viewport.marqueeRect.width
            height: viewport.marqueeRect.height
            radius: Theme.radiusXs
            color: Theme.accentSoft
            border.width: 1
            border.color: Theme.accent
        }
    }

    // 顶部离线卷与活跃筛选/回收站状态横幅（位于悬浮搜索 HUD 下方）
    ColumnLayout {
        id: topBanners
        visible: galleryRoot.hasStatusBanner
        anchors.top: parent.top
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.topMargin: galleryRoot.topSafeInset
        anchors.leftMargin: 12
        anchors.rightMargin: 14
        spacing: 6
        z: 10

        OfflineBanner {
            Layout.fillWidth: true
        }

        Rectangle {
            Layout.fillWidth: true
            implicitHeight: 32
            visible: LibraryController.activeSection === "trash"
                || LibraryController.similarActive
                || LibraryController.searchActive
                || LibraryController.activeTagIds.length > 0
                || LibraryController.minRating > 0
            radius: Theme.radiusSm
            color: Theme.glassPopover
            border.width: 1
            border.color: LibraryController.searchError.length > 0
                ? Theme.statusError
                : (LibraryController.searchIssues.length > 0 ? Theme.statusBusy : Theme.borderHud)

            RowLayout {
                anchors.fill: parent
                anchors.leftMargin: 10
                anchors.rightMargin: 8
                spacing: 8

                MText {
                    Layout.fillWidth: true
                    text: {
                        if (LibraryController.activeSection === "trash") {
                            return "回收站（" + LibraryController.countTrashed + " 项）· 选中卡片即可一键恢复或二次确认永久移除"
                        }
                        if (LibraryController.similarActive) {
                            return "相似图片（pHash）· 参照「" + LibraryController.similarLabel + "」· 命中 " + LibraryController.currentAssetCount + " 项"
                        }
                        if (LibraryController.searchActive) {
                            if (LibraryController.searchError.length > 0) {
                                return "检索语法错误：" + LibraryController.searchError
                            }
                            const scope = LibraryController.searchScopeLabel.length > 0
                                ? LibraryController.searchScopeLabel : "当前范围"
                            const prefix = LibraryController.activeSection === "smart" ? "智能集合" : "指令检索"
                            const issueTip = LibraryController.searchIssues.length > 0
                                ? (" · 已忽略降级词：" + LibraryController.searchIssues.join("；")) : ""
                            return prefix + " · " + scope + " · 命中 " + LibraryController.searchTotal + " 项" + issueTip
                        }
                        if (LibraryController.minRating > 0) {
                            return "星级精选（≥ " + LibraryController.minRating + "★）· 命中 " + LibraryController.currentAssetCount + " 项"
                        }
                        return "已启用 " + LibraryController.activeTagIds.length + " 个标签筛选（模式："
                            + LibraryController.tagMatchMode.toUpperCase() + " · 命中 " + LibraryController.currentAssetCount + " 项）"
                    }
                    color: LibraryController.searchError.length > 0
                        ? Theme.statusError
                        : (LibraryController.searchIssues.length > 0 ? Theme.statusBusy : Theme.textSecondary)
                    fontSize: Theme.fontSizeXs
                    elideRight: true
                }

                MButton {
                    visible: LibraryController.searchActive
                        && LibraryController.activeSection !== "smart"
                        && LibraryController.searchError.length === 0
                        && !LibraryController.readOnly
                    text: "✦ 存为智能集合"
                    compact: true
                    variant: "ghost"
                    onClicked: galleryRoot.requestSaveSmartFolder(LibraryController.activeSearchQuery)
                }

                MButton {
                    visible: LibraryController.similarActive
                    text: "清除相似图"
                    compact: true
                    variant: "ghost"
                    onClicked: LibraryController.clearSimilarFilter()
                }
                MButton {
                    visible: LibraryController.searchActive
                    text: "清除检索"
                    compact: true
                    variant: "ghost"
                    onClicked: galleryRoot.requestClearSearch()
                }
                MButton {
                    visible: !LibraryController.searchActive && LibraryController.minRating > 0
                    text: "清除星级"
                    compact: true
                    variant: "ghost"
                    onClicked: LibraryController.setMinRating(0)
                }
                MButton {
                    visible: !LibraryController.searchActive && LibraryController.activeTagIds.length > 0
                    text: "清空标签"
                    compact: true
                    variant: "ghost"
                    onClicked: LibraryController.clearTagFilters()
                }
            }
        }
    }

    // 右侧极简 0 漂移拖拽滚动条
    Rectangle {
        id: track
        visible: LibraryController.currentAssetCount > 0 && viewport.maxScrollY > 1
        anchors.top: parent.top
        anchors.bottom: parent.bottom
        anchors.right: parent.right
        anchors.topMargin: galleryRoot.topSafeInset
        anchors.bottomMargin: 20
        anchors.rightMargin: 2
        width: 10
        radius: 5
        color: "transparent"
        z: 12

        readonly property real totalVirtualH: viewport.maxScrollY + viewport.height
        readonly property real thumbH: totalVirtualH > 0
            ? Math.max(36, Math.min(height, height * (viewport.height / totalVirtualH)))
            : height
        readonly property real maxThumbY: Math.max(1, height - thumbH)
        readonly property real ratio: viewport.maxScrollY > 0 ? (viewport.scrollY / viewport.maxScrollY) : 0

        Rectangle {
            x: 2
            width: 5
            height: track.thumbH
            y: track.ratio * track.maxThumbY
            radius: 3
            color: dragArea.pressed ? Theme.accent : (dragArea.containsMouse ? Theme.textSecondary : Theme.textMuted)
            opacity: (dragArea.pressed || dragArea.containsMouse) ? 0.85 : 0.35
        }

        MouseArea {
            id: dragArea
            anchors.fill: parent
            hoverEnabled: true
            function jump(my: real): void {
                const r = Math.max(0, Math.min(1, (my - track.thumbH * 0.5) / track.maxThumbY))
                viewport.scrollToRatio(r)
            }
            onPressed: (m) => jump(m.y)
            onPositionChanged: (m) => { if (pressed) jump(m.y) }
        }
    }

    // 空画廊极简引导态
    ColumnLayout {
        anchors.centerIn: parent
        visible: LibraryController.currentAssetCount === 0
        spacing: 12

        MText {
            Layout.alignment: Qt.AlignHCenter
            text: LibraryController.libraryOpen
                ? (LibraryController.activeSection === "trash"
                    ? "回收站为空"
                    : (LibraryController.activeSection === "all" && LibraryController.activeTagIds.length === 0 && LibraryController.minRating === 0
                        ? "当前素材库为空"
                        : "当前筛选条件下暂无素材"))
                : "尚未打开素材库"
            color: Theme.textPrimary
            fontSize: Theme.fontSizeLg
            fontWeight: Theme.weightEmphasis
        }

        MText {
            Layout.alignment: Qt.AlignHCenter
            text: "拖拽图片/文件夹到此处、按 Ctrl+V 粘贴剪贴板位图，或导入 Eagle 素材库"
            color: Theme.textSecondary
            fontSize: Theme.fontSizeXs
        }

        RowLayout {
            Layout.alignment: Qt.AlignHCenter
            spacing: 8

            MButton {
                text: "导入 Eagle 库 / 文件..."
                variant: "primary"
                onClicked: galleryRoot.openImportModal()
            }

            MButton {
                text: "粘贴剪贴板图片 (Ctrl+V)"
                enabled: LibraryController.libraryOpen && !LibraryController.readOnly
                onClicked: ImportController.pasteFromClipboard()
            }
        }
    }

    // 素材 6 分区上下文右键菜单
    AssetContextMenu {
        id: assetCtxMenu
        onRequestOpenLightbox: (idx) => galleryRoot.requestOpenLightbox(idx)
        onRequestCompare: (ids) => galleryRoot.requestContextAction("compare", ids)
        onRequestPinnedPreview: (aid) => galleryRoot.requestContextAction("pin", aid)
        onRequestEditTags: (ids) => galleryRoot.requestContextAction("editTags", ids)
        onRequestRename: (ids) => galleryRoot.requestContextAction("rename", ids)
        onRequestBoardRefs: (aid) => galleryRoot.requestContextAction("boardRefs", aid)
        onRequestCreateBoardForAssets: (ids) => galleryRoot.requestContextAction("createBoard", ids)
        onRequestSystemTrashConfirm: (ids) => galleryRoot.requestContextAction("sysTrash", ids)
        onRequestRelocateOffline: galleryRoot.requestContextAction("relocate", "")
        onRequestClearSelection: galleryRoot.clearSelection()
    }

    ImportProgressBar {
        anchors { left: parent.left; bottom: parent.bottom; leftMargin: 16; bottomMargin: 72 }
        z: 25
    }

    DropArea {
        id: dropArea
        anchors.fill: parent
        z: 40
        onEntered: (drag) => { if (drag.hasUrls) drag.acceptProposedAction(); else drag.accepted = false }
        onDropped: (drop) => { if (drop.hasUrls) { ImportController.importUrls(drop.urls); drop.acceptProposedAction() } }
    }

    Rectangle {
        anchors { fill: parent; margins: 14; topMargin: galleryRoot.topSafeInset }
        z: 39
        visible: dropArea.containsDrag
        radius: Theme.radiusInspector
        color: Theme.accentSoft
        border { width: 2; color: Theme.accent }
        MText {
            anchors.centerIn: parent
            text: "松开即可导入到当前素材库（" + (ImportController.importMode === "indexed" ? "本地索引模式" : "托管复制模式") + "）"
            color: Theme.textPrimary
            fontSize: Theme.fontSizeLg
            fontWeight: Theme.weightEmphasis
        }
    }
}
