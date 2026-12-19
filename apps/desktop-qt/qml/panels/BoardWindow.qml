// BoardWindow.qml — 独立自由白板窗口（Win32 无边框玻璃标题栏 + 置顶 / 切板 / 收回主窗 + 完整白板交互与跨窗拖入接收）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Window {
    id: boardWin

    property bool boardSpaceHeld: false
    property bool boardSpacePanned: false
    property bool dockingToMain: false
    property bool geometryReady: false
    property bool boardMenuOpen: false

    readonly property bool editingText: boardWin.activeFocusItem !== null
        && (boardWin.activeFocusItem instanceof TextInput || boardWin.activeFocusItem instanceof TextEdit)
    readonly property bool boardOk: !boardWin.editingText && !AppShellController.shortcutRecording && BoardController.boardOpen
    readonly property string currentBoardTitle: {
        const bn = BoardController.boardName === "新建情绪板" ? "新建白板" : BoardController.boardName
        return bn.length > 0 ? bn : "自由白板"
    }

    signal requestDockToMain()
    signal requestOpenLightboxAsset(string assetId, var nodeMeta)
    signal requestLocateInLibrary(string assetId)
    signal requestCompareAssets(var assetIds)
    signal requestRelocateOffline()

    function prepareDockToMain(): void {
        boardWin.dockingToMain = true
    }

    function syncHitTestRegions(): void {
        if (!boardWin.visible) return
        AppShellController.setBoardTitleBarHeight(titleBar.height)
        const maxPos = maxBtn.mapToItem(winRoot, 0, 0)
        AppShellController.setBoardMaximizeButtonRect(maxPos.x, maxPos.y, maxBtn.width, maxBtn.height)

        const items = [switcherBtn, rightControls, minBtn, closeBtn]
        const rects = []
        for (let i = 0; i < items.length; ++i) {
            const it = items[i]
            if (!it || !it.visible) continue
            const p = it.mapToItem(winRoot, 0, 0)
            rects.push({ x: p.x, y: p.y, w: it.width, h: it.height })
        }
        AppShellController.setBoardTitleBarInteractiveRects(rects)
    }

    function handleBoardEscape(): void {
        if (boardSwitcherMenu.visible) { boardSwitcherMenu.close(); return }
        if (boardWin.editingText) { winRoot.forceActiveFocus(); return }
        if (detachedBoardView.cropOverlayActive) { detachedBoardView.cancelCrop(); return }
        if (detachedBoardView.dismissFloatingPopovers()) return
        if (BoardController.selectedCount > 0) { BoardController.clearSelection(); return }
        if (detachedBoardView.drawerOpen) { detachedBoardView.drawerOpen = false; return }
    }

    component WinCaptionBtn: Rectangle {
        id: capBtn
        property string iconName: ""
        property bool danger: false
        property bool externalHover: false
        signal triggered()

        readonly property bool isHot: capBtn.externalHover || capMouse.containsMouse

        width: 30; height: 28; radius: Theme.radiusSm
        color: capBtn.isHot ? (capBtn.danger ? Theme.closeHover : (capMouse.pressed ? Theme.bgPressed : Theme.bgHover)) : "transparent"
        Behavior on color { ColorAnimation { duration: 90 } }

        MIcon {
            anchors.centerIn: parent; name: capBtn.iconName; size: 13
            color: capBtn.isHot ? (capBtn.danger ? Theme.textOnAccent : Theme.textPrimary) : Theme.textSecondary
        }
        MouseArea { id: capMouse; anchors.fill: parent; hoverEnabled: true; onClicked: capBtn.triggered() }
    }

    minimumWidth: 640
    minimumHeight: 440
    width: 1120
    height: 740
    visible: true
    color: Theme.bgCanvas
    title: "白板 · " + boardWin.currentBoardTitle + " — MiaoPic"
    Behavior on color { ColorAnimation { duration: Theme.animNormal } }

    Component.onCompleted: {
        const g = AppShellController.resolveBoardWindowGeometry()
        if (g && Number(g.width) >= 640 && Number(g.height) >= 440) {
            boardWin.width = Number(g.width)
            boardWin.height = Number(g.height)
            boardWin.x = Number(g.x)
            boardWin.y = Number(g.y)
        }
        boardWin.geometryReady = true
        Qt.callLater(() => {
            AppShellController.attachBoardWindow(boardWin)
            syncHitTimer.restart()
        })
    }

    Component.onDestruction: {
        saveGeoTimer.stop()
        if (boardWin.geometryReady && boardWin.visibility === Window.Windowed) {
            AppShellController.saveBoardWindowGeometry(boardWin.x, boardWin.y, boardWin.width, boardWin.height)
        }
        AppShellController.attachBoardWindow(null)
    }

    onActiveChanged: if (!active) boardWin.boardSpaceHeld = false
    onXChanged: if (boardWin.geometryReady && boardWin.visibility === Window.Windowed) saveGeoTimer.restart()
    onYChanged: if (boardWin.geometryReady && boardWin.visibility === Window.Windowed) saveGeoTimer.restart()
    onWidthChanged: {
        if (boardWin.geometryReady && boardWin.visibility === Window.Windowed) saveGeoTimer.restart()
        syncHitTimer.restart()
    }
    onHeightChanged: if (boardWin.geometryReady && boardWin.visibility === Window.Windowed) saveGeoTimer.restart()

    onClosing: {
        if (boardWin.dockingToMain) return
        if (boardWin.geometryReady && boardWin.visibility === Window.Windowed) {
            AppShellController.saveBoardWindowGeometry(boardWin.x, boardWin.y, boardWin.width, boardWin.height)
        }
        BoardController.flushDirtyPatchSync()
        AppShellController.attachBoardWindow(null)
        Qt.callLater(() => {
            AppShellController.boardDetached = false
            BoardController.closeBoard()
        })
    }

    Timer {
        id: saveGeoTimer
        interval: 250
        repeat: false
        onTriggered: {
            if (boardWin.visible && boardWin.visibility === Window.Windowed) {
                AppShellController.saveBoardWindowGeometry(boardWin.x, boardWin.y, boardWin.width, boardWin.height)
            }
        }
    }

    Timer {
        id: syncHitTimer
        interval: 35
        repeat: false
        onTriggered: boardWin.syncHitTestRegions()
    }

    Connections {
        target: AppShellController
        function onBoardWindowStateChanged(): void { syncHitTimer.restart() }
    }

    Connections {
        target: OrganizeController
        function onBoardCanvasDropRequested(assetIds: var, winX: real, winY: real): void {
            detachedBoardView.handleGalleryDropAtWindowPos(assetIds, winX, winY)
        }
    }

    // ---- 独立白板窗口作用域快捷键（复用 ShortcutRegistry 单一真相源） ----
    Shortcut { sequence: ShortcutRegistry.seqBoardUndo; context: Qt.WindowShortcut; enabled: boardWin.boardOk; onActivated: BoardController.undo() }
    Shortcut { sequence: ShortcutRegistry.seqBoardRedo; context: Qt.WindowShortcut; enabled: boardWin.boardOk; onActivated: BoardController.redo() }
    Shortcut { sequence: ShortcutRegistry.seqBoardRedoAlt; context: Qt.WindowShortcut; enabled: boardWin.boardOk; onActivated: BoardController.redo() }
    Shortcut { sequence: ShortcutRegistry.seqCopyBitmap; context: Qt.WindowShortcut; enabled: boardWin.boardOk; onActivated: detachedBoardView.handleBoardAction("copy") }
    Shortcut { sequence: ShortcutRegistry.seqPasteImport; context: Qt.WindowShortcut; enabled: boardWin.boardOk; onActivated: detachedBoardView.handleBoardAction("paste") }
    Shortcut { sequence: ShortcutRegistry.seqSelectAll; context: Qt.WindowShortcut; enabled: boardWin.boardOk; onActivated: detachedBoardView.handleBoardAction("selectAll") }
    Shortcut { sequence: ShortcutRegistry.seqDelete; context: Qt.WindowShortcut; enabled: boardWin.boardOk && !LibraryController.readOnly; onActivated: BoardController.deleteSelectedNodes() }
    Shortcut { sequence: ShortcutRegistry.seqRename; context: Qt.WindowShortcut; enabled: boardWin.boardOk && !LibraryController.readOnly; onActivated: detachedBoardView.handleBoardAction("editFrame") }
    Shortcut { sequence: ShortcutRegistry.seqBoardClone; context: Qt.WindowShortcut; enabled: boardWin.boardOk && !LibraryController.readOnly; onActivated: detachedBoardView.handleBoardAction("clone") }
    Shortcut { sequence: ShortcutRegistry.seqBoardWrapFrame; context: Qt.WindowShortcut; enabled: boardWin.boardOk && !LibraryController.readOnly; onActivated: detachedBoardView.handleBoardAction("wrapFrame") }
    Shortcut { sequence: ShortcutRegistry.seqBoardUngroupFrame; context: Qt.WindowShortcut; enabled: boardWin.boardOk && !LibraryController.readOnly; onActivated: detachedBoardView.handleBoardAction("ungroupFrame") }
    Shortcut { sequence: ShortcutRegistry.seqBoardToggleLock; context: Qt.WindowShortcut; enabled: boardWin.boardOk && !LibraryController.readOnly; onActivated: detachedBoardView.handleBoardAction("toggleLock") }
    Shortcut { sequence: ShortcutRegistry.seqBoardLayerUp; context: Qt.WindowShortcut; enabled: boardWin.boardOk && BoardController.selectedCount > 0 && !LibraryController.readOnly; onActivated: detachedBoardView.handleBoardAction("layerUp") }
    Shortcut { sequence: ShortcutRegistry.seqBoardLayerDown; context: Qt.WindowShortcut; enabled: boardWin.boardOk && BoardController.selectedCount > 0 && !LibraryController.readOnly; onActivated: detachedBoardView.handleBoardAction("layerDown") }
    Shortcut { sequence: ShortcutRegistry.seqBoardEditText; context: Qt.WindowShortcut; enabled: boardWin.boardOk && BoardController.hasSelectedTextNode && !LibraryController.readOnly; onActivated: detachedBoardView.handleBoardAction("editText") }
    Shortcut { sequence: ShortcutRegistry.seqBoardNewText; context: Qt.WindowShortcut; enabled: boardWin.boardOk && !LibraryController.readOnly; onActivated: detachedBoardView.handleBoardAction("newText") }
    Shortcut { sequence: ShortcutRegistry.seqBoardNewFrame; context: Qt.WindowShortcut; enabled: boardWin.boardOk && !LibraryController.readOnly; onActivated: detachedBoardView.handleBoardAction("newFrame") }
    Shortcut { sequence: ShortcutRegistry.seqBoardFlipH; context: Qt.WindowShortcut; enabled: boardWin.boardOk && BoardController.selectedCount > 0 && !LibraryController.readOnly; onActivated: detachedBoardView.handleBoardAction("flipH") }
    Shortcut { sequence: ShortcutRegistry.seqBoardFitAll; context: Qt.WindowShortcut; enabled: boardWin.boardOk; onActivated: detachedBoardView.handleBoardAction("fitAll") }
    Shortcut { sequence: ShortcutRegistry.seqBoardZoom100; context: Qt.WindowShortcut; enabled: boardWin.boardOk; onActivated: detachedBoardView.handleBoardAction("zoom100") }
    Shortcut { sequence: ShortcutRegistry.seqBoardAutoArrangeCompact; context: Qt.WindowShortcut; enabled: boardWin.boardOk && BoardController.selectedCount >= 2 && !LibraryController.readOnly; onActivated: detachedBoardView.handleBoardAction("arrangeCompact") }
    Shortcut { sequence: ShortcutRegistry.seqEscape; context: Qt.WindowShortcut; enabled: !AppShellController.shortcutRecording; onActivated: boardWin.handleBoardEscape() }

    Item {
        id: winRoot
        anchors.fill: parent
        focus: true

        Keys.onPressed: (ev) => {
            if (ev.key === Qt.Key_Space && !ev.isAutoRepeat && !boardWin.editingText) {
                boardWin.boardSpaceHeld = true
                boardWin.boardSpacePanned = false
            }
        }
        Keys.onReleased: (ev) => {
            if (ev.key === Qt.Key_Space && !ev.isAutoRepeat) {
                const wasHeld = boardWin.boardSpaceHeld
                const panned = boardWin.boardSpacePanned || detachedBoardView.canvasPanning
                boardWin.boardSpaceHeld = false
                boardWin.boardSpacePanned = false
                if (wasHeld && !panned && boardWin.boardOk) {
                    detachedBoardView.openSelectedImageLightbox()
                }
            }
        }

        // 白板主体视口（满铺窗口，顶部为标题栏与浮动工具条预留安全距离）
        BoardView {
            id: detachedBoardView
            anchors.fill: parent
            topHudOffset: 50
            inDetachedWindow: true
            viewDpr: AppShellController.boardWindowDpr
            spaceHeld: boardWin.boardSpaceHeld
            onCanvasPanningChanged: if (canvasPanning && boardWin.boardSpaceHeld) boardWin.boardSpacePanned = true
            onRequestOpenLightboxAsset: (aid, meta) => boardWin.requestOpenLightboxAsset(aid, meta)
            onRequestLocateInLibrary: (aid) => boardWin.requestLocateInLibrary(aid)
            onRequestCompareAssets: (ids) => boardWin.requestCompareAssets(ids)
            onRequestRelocateOffline: boardWin.requestRelocateOffline()
        }

        // 顶部 40px Monolith Glass 紧凑无边框标题栏
        Item {
            id: titleBar
            anchors { top: parent.top; left: parent.left; right: parent.right }
            height: 40
            z: 40

            Rectangle {
                anchors.fill: parent
                color: Theme.bgChrome
                opacity: 0.94
                Behavior on color { ColorAnimation { duration: Theme.animNormal } }
            }
            Rectangle {
                anchors { left: parent.left; right: parent.right; bottom: parent.bottom }
                height: 1
                color: Theme.borderSubtle
            }

            RowLayout {
                anchors { fill: parent; leftMargin: 10; rightMargin: 8 }
                spacing: 8

                // 左段：白板图标 + 白板切换下拉
                Rectangle {
                    id: switcherBtn
                    Layout.alignment: Qt.AlignVCenter
                    implicitWidth: Math.min(340, switcherRow.implicitWidth + 16)
                    implicitHeight: 28
                    radius: Theme.radiusSm
                    color: (switcherMouse.containsMouse || boardSwitcherMenu.visible) ? Theme.bgHover : "transparent"
                    border.width: boardSwitcherMenu.visible ? 1 : 0
                    border.color: Theme.borderHud
                    Behavior on color { ColorAnimation { duration: Theme.animMicro } }

                    RowLayout {
                        id: switcherRow
                        anchors { fill: parent; leftMargin: 8; rightMargin: 8 }
                        spacing: 6

                        MIcon { Layout.alignment: Qt.AlignVCenter; name: "board"; size: 15; color: Theme.accentText }
                        MText {
                            Layout.fillWidth: true
                            Layout.maximumWidth: 260
                            Layout.alignment: Qt.AlignVCenter
                            text: boardWin.currentBoardTitle
                            color: Theme.textEmphasis
                            fontSize: Theme.fontSizeMd
                            fontWeight: Theme.weightEmphasis
                            elideRight: true
                        }
                        MIcon { Layout.alignment: Qt.AlignVCenter; name: "chevron-down"; size: 12; color: Theme.textSecondary }
                    }

                    MouseArea {
                        id: switcherMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: {
                            if (boardSwitcherMenu.visible) boardSwitcherMenu.close()
                            else boardSwitcherMenu.popup(switcherBtn, 0, switcherBtn.height + 4)
                        }
                    }

                    MTooltip { visible: switcherMouse.containsMouse && !boardSwitcherMenu.visible; text: "切换或新建白板" }
                }

                // 弹性空白拖拽区（Win32 HTCAPTION）
                Item { Layout.fillWidth: true; Layout.minimumWidth: 16; implicitHeight: 24 }

                // 右段：置顶 + 收回主窗口
                RowLayout {
                    id: rightControls
                    Layout.alignment: Qt.AlignVCenter
                    spacing: 4

                    MIconButton {
                        iconName: "pin"
                        iconSize: 15
                        buttonSize: 28
                        active: AppShellController.boardWindowAlwaysOnTop
                        tooltipText: AppShellController.boardWindowAlwaysOnTop ? "取消窗口置顶" : "窗口置顶"
                        onClicked: AppShellController.setBoardWindowAlwaysOnTop(!AppShellController.boardWindowAlwaysOnTop)
                    }

                    MIconButton {
                        iconName: "dock-in"
                        iconSize: 15
                        buttonSize: 28
                        tooltipText: "收回到主窗口"
                        onClicked: boardWin.requestDockToMain()
                    }
                }

                Rectangle { Layout.alignment: Qt.AlignVCenter; implicitWidth: 1; implicitHeight: 16; color: Theme.borderSubtle }

                // Windows 11 无边框矢量窗控三键
                Row {
                    Layout.alignment: Qt.AlignVCenter
                    spacing: 2
                    WinCaptionBtn { id: minBtn; iconName: "win-min"; onTriggered: AppShellController.minimizeBoardWindow() }
                    WinCaptionBtn {
                        id: maxBtn
                        iconName: AppShellController.boardWindowMaximized ? "win-restore" : "win-max"
                        externalHover: AppShellController.boardWindowMaxHovered
                        onTriggered: AppShellController.toggleMaximizeBoardWindow()
                    }
                    WinCaptionBtn { id: closeBtn; iconName: "close"; danger: true; onTriggered: AppShellController.closeBoardWindow() }
                }
            }
        }

        // 白板切换下拉菜单
        MContextMenu {
            id: boardSwitcherMenu
            implicitWidth: 240
            onVisibleChanged: boardWin.boardMenuOpen = visible

            Instantiator {
                model: boardSwitcherMenu.visible ? LibraryController.boards : []
                delegate: MContextMenuItem {
                    id: swItem
                    required property var modelData
                    readonly property string bid: String(swItem.modelData.id)
                    readonly property string rawName: String(swItem.modelData.name)
                    readonly property string label: swItem.rawName === "新建情绪板" ? "新建白板" : swItem.rawName
                    readonly property int ncount: Number(swItem.modelData.nodeCount || 0)
                    readonly property bool isCurrent: BoardController.boardId === swItem.bid

                    leadingIconName: swItem.isCurrent ? "check" : "board-item"
                    accent: swItem.isCurrent
                    text: swItem.label
                    shortcutHint: String(swItem.ncount)
                    onTriggered: {
                        if (BoardController.boardId !== swItem.bid) BoardController.openBoard(swItem.bid)
                    }
                }
                onObjectAdded: (index, object) => boardSwitcherMenu.insertItem(index, object)
                onObjectRemoved: (index, object) => boardSwitcherMenu.removeItem(object)
            }

            MContextSeparator { visible: LibraryController.boards.length > 0 }
            MContextMenuItem {
                enabled: LibraryController.libraryOpen && !LibraryController.readOnly
                leadingIconName: "plus"
                text: "新建白板"
                onTriggered: BoardController.createBoard("新建白板", "dots", true)
            }
        }

        // 独立窗口内 Toast（仅接收 target === "board" 的提示）
        MToast {
            anchors { top: parent.top; horizontalCenter: parent.horizontalCenter; topMargin: 52 }
            maxWidth: Math.max(220, parent.width - 32)
            z: 95
            message: AppShellController.toastTarget === "board" ? AppShellController.toastText : ""
            tone: AppShellController.toastTone
            triggerSeq: AppShellController.toastTarget === "board" ? AppShellController.toastSeq : 0
        }
    }
}
