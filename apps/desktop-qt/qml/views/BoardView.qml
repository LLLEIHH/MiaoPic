pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Dialogs
import QtQuick.Layouts
import MiaoPic

Item {
    id: boardView

    property bool spaceHeld: false
    property bool drawerOpen: false
    property string replacingNodeId: ""
    property real topHudOffset: Theme.galleryTopSafe
    property real settledZoom: 1.0
    property bool frameMarqueeActive: false
    property rect frameMarqueeRect: Qt.rect(0, 0, 0, 0)
    readonly property bool cropOverlayActive: cropOverlay.active
    readonly property bool canvasPanning: canvas.panning
    readonly property bool viewportMoving: canvas.panning || zoomSettleTimer.running

    signal requestOpenLightboxAsset(string assetId, var nodeMeta)
    signal requestLocateInLibrary(string assetId)
    signal requestCompareAssets(var assetIds)
    signal requestRelocateOffline()

    function centerWorldPoint(): point {
        const z = Math.max(0.1, canvas.viewportZoom)
        return Qt.point(
            (boardView.width * 0.5 - canvas.viewportX) / z,
            (boardView.height * 0.5 - canvas.viewportY) / z
        )
    }

    function fitAllContent(): void {
        const vp = BoardController.computeFitAllViewport(boardView.width, boardView.height, 64.0)
        canvas.viewportX = Number(vp.vpX)
        canvas.viewportY = Number(vp.vpY)
        canvas.viewportZoom = Number(vp.zoom)
        boardView.settledZoom = canvas.viewportZoom
        BoardController.setViewportInMemory(canvas.viewportX, canvas.viewportY, canvas.viewportZoom, true)
    }

    function resetZoom100(): void {
        const c = boardView.centerWorldPoint()
        canvas.viewportZoom = 1.0
        canvas.viewportX = boardView.width * 0.5 - c.x
        canvas.viewportY = boardView.height * 0.5 - c.y
        boardView.settledZoom = 1.0
        BoardController.setViewportInMemory(canvas.viewportX, canvas.viewportY, 1.0, true)
    }

    function startEditNode(nodeId: string): void {
        if (!nodeId || nodeId.length === 0) return
        for (let i = 0; i < nodeRepeater.count; ++i) {
            const it = nodeRepeater.itemAt(i) as BoardNodeItem
            if (it && it.nodeId === nodeId) {
                it.startEdit()
                return
            }
        }
    }

    function cancelCrop(): void {
        cropOverlay.cancelCrop()
    }

    function openSelectedImageLightbox(): bool {
        const sum = BoardController.selectionSummary()
        if (String(sum.mode || "") === "single_image" && !sum.missingAsset && !sum.offlineAsset) {
            boardView.requestOpenLightboxAsset(String(sum.primaryAssetId || ""), sum.primaryNode || ({}))
            return true
        }
        return false
    }

    function handleBoardAction(act: string): void {
        if (!BoardController.boardOpen) return
        const sum = BoardController.selectionSummary()
        const c = boardView.centerWorldPoint()
        if (act === "copy") BoardController.copySelectedNodesToClipboard()
        else if (act === "paste") BoardController.pasteAtWorld(c.x - 100, c.y - 80)
        else if (act === "clone") BoardController.cloneSelectedNodes()
        else if (act === "selectAll") BoardController.selectAllNodes()
        else if (act === "wrapFrame") BoardController.wrapSelectedInFrame("小画板", 24.0)
        else if (act === "ungroupFrame") {
            if (String(sum.mode || "") === "single_frame") BoardController.ungroupFrame(String(sum.primaryId || ""))
        } else if (act === "toggleLock") BoardController.toggleLockSelected()
        else if (act === "flipH") {
            if (BoardController.selectedCount > 0) BoardController.toggleImageFlipH(BoardController.selectedNodeIds)
        } else if (act === "arrangeCompact") {
            if (BoardController.selectedCount >= 2) BoardController.autoArrangeSelected("compact", 12)
        } else if (act === "layerUp") BoardController.bringSelectedForward()
        else if (act === "layerDown") BoardController.sendSelectedBackward()
        else if (act === "newText") BoardController.addTextNode("双击编辑文字注释...", c.x - 120, c.y - 55, 240, 110)
        else if (act === "newFrame") BoardController.addFrameNode("小画板", c.x - 280, c.y - 200, 560, 400)
        else if (act === "editText") {
            if (String(sum.mode || "") === "single_text") boardView.startEditNode(String(sum.primaryId || ""))
        } else if (act === "editFrame") {
            if (String(sum.mode || "") === "single_frame") boardView.startEditNode(String(sum.primaryId || ""))
        } else if (act === "fitAll") boardView.fitAllContent()
        else if (act === "zoom100") boardView.resetZoom100()
    }

    // 缩放防抖：快速滚轮期间平滑过渡，停稳 80ms 后按真实屏幕字号重光栅化文本与升级高清图
    Timer {
        id: zoomSettleTimer
        interval: 80
        repeat: false
        onTriggered: boardView.settledZoom = canvas.viewportZoom
    }

    function syncViewportFromController(): void {
        canvas.viewportX = BoardController.viewportX
        canvas.viewportY = BoardController.viewportY
        canvas.viewportZoom = BoardController.viewportZoom
        boardView.settledZoom = canvas.viewportZoom
    }

    Component.onCompleted: {
        if (BoardController.boardOpen) {
            boardView.syncViewportFromController()
        }
    }

    Connections {
        target: BoardController
        function onBoardLoaded(): void {
            boardView.syncViewportFromController()
        }
    }

    // 底层白板画布与节点层（作为同级背景采样源，供上方悬浮磨砂玻璃 Dock 栏零循环依赖地实时模糊）
    Item {
        id: boardBackdropLayer
        anchors.fill: parent

        // 1) GPU 硬件加速点阵/网格背景 + 中键/空格平移 + 光标缩放 + 空白框选
        BoardCanvasItem {
            id: canvas
            anchors.fill: parent
            bgStyle: BoardController.bgStyle
            bgColor: Theme.bgCanvas
            dotColor: Theme.borderStrong
            spaceHeld: boardView.spaceHeld

            onViewportChanged: zoomSettleTimer.restart()
            onViewportInteractionEnded: (vpX, vpY, zoom) => {
                BoardController.setViewportInMemory(vpX, vpY, zoom, true)
            }
            onMarqueeFinished: (wx, wy, ww, wh, additive) => {
                BoardController.selectNodesInWorldRect(wx, wy, ww, wh, additive)
            }
            onCanvasClicked: {
                textDockBar.closePopovers()
                BoardController.clearSelection()
            }
            onContextMenuRequested: (sx, sy, wx, wy) => {
                if (!BoardController.boardOpen) return
                textDockBar.closePopovers()
                if (cropOverlay.active) cropOverlay.cancelCrop()
                const hitId = BoardController.hitTestNodeAtWorld(wx, wy)
                BoardController.prepareContextMenuSelection(hitId)
                boardContextMenu.openAt(boardView, sx, sy, wx, wy)
            }
        }

        // 2) 屏幕空间节点层（不再对整层做 GPU scale 拉伸，确保图片高清 LOD、文字 1:1 物理像素与 1px 描边在任意缩放倍数下清晰锐利）
        Item {
            id: worldLayer
            anchors.fill: parent
            clip: true

            Repeater {
                id: nodeRepeater
                model: BoardController.nodesModel
                delegate: BoardNodeItem {
                    boardActive: boardView.visible
                    viewportX: canvas.viewportX
                    viewportY: canvas.viewportY
                    viewportWidth: boardView.width
                    viewportHeight: boardView.height
                    canvasZoom: canvas.viewportZoom
                    settledZoom: boardView.settledZoom
                    spaceHeld: boardView.spaceHeld
                    onMarqueeUpdated: (active, sx, sy, sw, sh) => {
                        boardView.frameMarqueeActive = active
                        boardView.frameMarqueeRect = active ? Qt.rect(sx, sy, sw, sh) : Qt.rect(0, 0, 0, 0)
                    }
                    onMarqueeCommitted: (sx, sy, sw, sh, additive, excludeFrameId) => {
                        boardView.frameMarqueeActive = false
                        boardView.frameMarqueeRect = Qt.rect(0, 0, 0, 0)
                        const z = Math.max(0.1, canvas.viewportZoom)
                        const wx = (sx - canvas.viewportX) / z
                        const wy = (sy - canvas.viewportY) / z
                        const ww = sw / z
                        const wh = sh / z
                        BoardController.selectNodesInWorldRect(wx, wy, ww, wh, additive, excludeFrameId)
                    }
                }
            }
        }

        // 3) 橡皮筋框选视觉矩形（同时支持画布空白处框选与小画板内部框选）
        Rectangle {
            readonly property bool active: canvas.marqueeActive || boardView.frameMarqueeActive
            readonly property rect rectData: canvas.marqueeActive ? canvas.marqueeRect : boardView.frameMarqueeRect
            visible: active
            x: rectData.x
            y: rectData.y
            width: rectData.width
            height: rectData.height
            radius: 2
            color: Theme.selectionFill
            border.width: 1
            border.color: Theme.accent
            z: 15
        }
    }

    // 3b) 选中文字框上方悬浮磨砂玻璃编辑 Dock 栏（类似画廊 BottomDock 样式）
    BoardTextDockBar {
        id: textDockBar
        visible: BoardController.boardOpen && BoardController.hasSelectedTextNode
        z: 32
        backdropSource: boardBackdropLayer
        viewportX: canvas.viewportX
        viewportY: canvas.viewportY
        canvasZoom: canvas.viewportZoom
        topSafeMargin: boardView.topHudOffset
    }

    // 4) 顶部悬浮工具栏
    BoardToolbar {
        visible: BoardController.boardOpen
        backdropSource: boardBackdropLayer
        anchors.top: parent.top
        anchors.topMargin: boardView.topHudOffset
        anchors.horizontalCenter: parent.horizontalCenter
        z: 30
        drawerOpen: boardView.drawerOpen
        canvasZoom: canvas.viewportZoom
        onAddFrameRequested: {
            const c = boardView.centerWorldPoint()
            BoardController.addFrameNode("小画板", c.x - 280, c.y - 200, 560, 400)
        }
        onAddTextRequested: {
            const c = boardView.centerWorldPoint()
            BoardController.addTextNode("双击编辑文字注释...", c.x - 120, c.y - 55, 240, 110)
        }
        onToggleDrawerRequested: {
            boardView.replacingNodeId = ""
            boardView.drawerOpen = !boardView.drawerOpen
        }
        onResetViewportRequested: canvas.resetViewport()
        onExportRequested: exportDialog.open()
    }

    // 5) 右侧快速从主库添加素材抽屉（点击卡片即放入当前视口中心）
    Rectangle {
        visible: BoardController.boardOpen && boardView.drawerOpen
        anchors.top: parent.top
        anchors.bottom: parent.bottom
        anchors.right: parent.right
        anchors.margins: 12
        anchors.topMargin: boardView.topHudOffset + 48
        width: 244
        radius: Theme.radiusInspector
        color: Theme.glassHud
        border.width: 1
        border.color: Theme.borderHud
        z: 28

        ColumnLayout {
            anchors.fill: parent
            anchors.margins: 10
            spacing: 8

            RowLayout {
                Layout.fillWidth: true
                MText {
                    Layout.fillWidth: true
                    text: boardView.replacingNodeId.length > 0 ? "选择素材替换失效占位节点" : "点击素材加入当前白板"
                    color: boardView.replacingNodeId.length > 0 ? Theme.accentText : Theme.textEmphasis
                    fontSize: Theme.fontSizeMd
                    fontWeight: Theme.weightEmphasis
                }
                MIconButton {
                    iconText: "✕"
                    buttonSize: 20
                    onClicked: { boardView.replacingNodeId = ""; boardView.drawerOpen = false }
                }
            }

            GridView {
                id: pickGrid
                Layout.fillWidth: true
                Layout.fillHeight: true
                clip: true
                cellWidth: 108
                cellHeight: 94
                property int snapRev: 0
                Connections {
                    target: LibraryController
                    function onSnapshotChanged(): void { pickGrid.snapRev += 1 }
                }
                model: (boardView.drawerOpen && BoardController.boardOpen) ? LibraryController.currentAssetCount : 0
                ScrollBar.vertical: MScrollBar {}

                delegate: Item {
                    id: pickCell
                    required property int index
                    readonly property var meta: (pickGrid.snapRev >= 0) ? LibraryController.assetAt(pickCell.index) : ({})
                    width: 104
                    height: 90

                    Rectangle {
                        anchors.fill: parent
                        anchors.margins: 2
                        radius: Theme.radiusSm
                        color: Theme.bgElevated
                        border.width: 1
                        border.color: pickMouse.containsMouse ? Theme.accent : Theme.borderSubtle
                        clip: true

                        Image {
                            anchors.fill: parent
                            anchors.margins: 2
                            asynchronous: true
                            cache: false
                            smooth: true
                            mipmap: false
                            sourceSize: Qt.size(160, 160)
                            fillMode: Image.PreserveAspectCrop
                            source: {
                                if (!boardView.drawerOpen || !pickCell.meta || !pickCell.meta.thumbUrl) return ""
                                const u = String(pickCell.meta.thumbUrl)
                                return u + (u.indexOf("?") >= 0 ? "&" : "?") + "tier=speed&bucket=384&prio=med"
                            }
                        }

                        MouseArea {
                            id: pickMouse
                            anchors.fill: parent
                            hoverEnabled: true
                            cursorShape: Qt.PointingHandCursor
                            onClicked: {
                                if (pickCell.meta && pickCell.meta.id) {
                                    if (boardView.replacingNodeId.length > 0) {
                                        BoardController.replaceImageNodeAsset(boardView.replacingNodeId, String(pickCell.meta.id))
                                        boardView.replacingNodeId = ""
                                        boardView.drawerOpen = false
                                    } else {
                                        const c = boardView.centerWorldPoint()
                                        BoardController.addImageNodes([String(pickCell.meta.id)], c.x - 120, c.y - 90)
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // 空态引导（尚未打开任何白板时）
    ColumnLayout {
        anchors.centerIn: parent
        visible: !BoardController.boardOpen
        spacing: 10

        MText {
            Layout.alignment: Qt.AlignHCenter
            text: "尚未打开自由白板"
            color: Theme.textPrimary
            fontSize: Theme.fontSizeLg
            fontWeight: Theme.weightEmphasis
        }

        MButton {
            Layout.alignment: Qt.AlignHCenter
            text: "+ 新建白板"
            variant: "primary"
            enabled: LibraryController.libraryOpen && !LibraryController.readOnly
            onClicked: BoardController.createBoard("新建白板", "dots", true)
        }
    }

    // 6) 画布内非破坏性图片裁剪编辑层
    BoardImageCropOverlay {
        id: cropOverlay
        z: 36
        viewportX: canvas.viewportX
        viewportY: canvas.viewportY
        canvasZoom: canvas.viewportZoom
    }

    // 7) 自由白板上下文右键菜单（单图 / 多选 / 文字便签 / 小画板 / 空白画布）
    BoardContextMenu {
        id: boardContextMenu
        onRequestLightbox: (aid, meta) => boardView.requestOpenLightboxAsset(aid, meta)
        onRequestLocateInLibrary: (aid) => boardView.requestLocateInLibrary(aid)
        onRequestCompare: (ids) => boardView.requestCompareAssets(ids)
        onRequestStartCrop: (nid) => cropOverlay.beginCrop(nid)
        onRequestReplaceAsset: (nid) => {
            boardView.replacingNodeId = nid
            boardView.drawerOpen = true
        }
        onRequestRelocateOffline: boardView.requestRelocateOffline()
        onRequestStartNodeEdit: (nid) => boardView.startEditNode(nid)
        onRequestFitAllViewport: boardView.fitAllContent()
        onRequestResetZoom100: boardView.resetZoom100()
    }

    // .mboard 分享包导出对话框
    FileDialog {
        id: exportDialog
        title: "导出 .mboard 自由白板分享包（含原图）"
        fileMode: FileDialog.SaveFile
        nameFilters: ["MiaoPic 白板包 (*.mboard)"]
        onAccepted: BoardController.exportMboard(selectedFile.toString(), true)
    }
}
