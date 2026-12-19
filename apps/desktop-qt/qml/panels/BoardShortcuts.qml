// BoardShortcuts.qml — 自由白板统一快捷键宿主（主窗口 GlobalShortcuts 与独立白板窗口 BoardWindow 共享单一真相源）
pragma ComponentBehavior: Bound

import QtQuick
import MiaoPic

Item {
    id: bsRoot

    property bool boardOk: false
    property int shortcutContext: Qt.WindowShortcut
    /// 独立白板窗需要独立声明复制/粘贴/全选/删除/重命名（主窗口由 GlobalShortcuts 跨视图共享）
    property bool includeStandaloneEditShortcuts: false

    signal boardAction(string actionName)

    visible: false
    width: 0
    height: 0

    Shortcut { sequence: ShortcutRegistry.seqBoardUndo; context: bsRoot.shortcutContext; enabled: bsRoot.boardOk; onActivated: BoardController.undo() }
    Shortcut { sequence: ShortcutRegistry.seqBoardRedo; context: bsRoot.shortcutContext; enabled: bsRoot.boardOk; onActivated: BoardController.redo() }
    Shortcut { sequence: ShortcutRegistry.seqBoardRedoAlt; context: bsRoot.shortcutContext; enabled: bsRoot.boardOk; onActivated: BoardController.redo() }
    Shortcut { sequence: ShortcutRegistry.seqBoardClone; context: bsRoot.shortcutContext; enabled: bsRoot.boardOk && !LibraryController.readOnly; onActivated: bsRoot.boardAction("clone") }
    Shortcut { sequence: ShortcutRegistry.seqBoardWrapFrame; context: bsRoot.shortcutContext; enabled: bsRoot.boardOk && !LibraryController.readOnly; onActivated: bsRoot.boardAction("wrapFrame") }
    Shortcut { sequence: ShortcutRegistry.seqBoardUngroupFrame; context: bsRoot.shortcutContext; enabled: bsRoot.boardOk && !LibraryController.readOnly; onActivated: bsRoot.boardAction("ungroupFrame") }
    Shortcut { sequence: ShortcutRegistry.seqBoardToggleLock; context: bsRoot.shortcutContext; enabled: bsRoot.boardOk && !LibraryController.readOnly; onActivated: bsRoot.boardAction("toggleLock") }
    Shortcut { sequence: ShortcutRegistry.seqBoardLayerUp; context: bsRoot.shortcutContext; enabled: bsRoot.boardOk && BoardController.selectedCount > 0 && !LibraryController.readOnly; onActivated: bsRoot.boardAction("layerUp") }
    Shortcut { sequence: ShortcutRegistry.seqBoardLayerDown; context: bsRoot.shortcutContext; enabled: bsRoot.boardOk && BoardController.selectedCount > 0 && !LibraryController.readOnly; onActivated: bsRoot.boardAction("layerDown") }
    Shortcut { sequence: ShortcutRegistry.seqBoardEditText; context: bsRoot.shortcutContext; enabled: bsRoot.boardOk && BoardController.hasSelectedTextNode && !LibraryController.readOnly; onActivated: bsRoot.boardAction("editText") }
    Shortcut { sequence: ShortcutRegistry.seqBoardNewText; context: bsRoot.shortcutContext; enabled: bsRoot.boardOk && !LibraryController.readOnly; onActivated: bsRoot.boardAction("newText") }
    Shortcut { sequence: ShortcutRegistry.seqBoardNewFrame; context: bsRoot.shortcutContext; enabled: bsRoot.boardOk && !LibraryController.readOnly; onActivated: bsRoot.boardAction("newFrame") }
    Shortcut { sequence: ShortcutRegistry.seqBoardFlipH; context: bsRoot.shortcutContext; enabled: bsRoot.boardOk && BoardController.selectedCount > 0 && !LibraryController.readOnly; onActivated: bsRoot.boardAction("flipH") }
    Shortcut { sequence: ShortcutRegistry.seqBoardFitAll; context: bsRoot.shortcutContext; enabled: bsRoot.boardOk; onActivated: bsRoot.boardAction("fitAll") }
    Shortcut { sequence: ShortcutRegistry.seqBoardZoom100; context: bsRoot.shortcutContext; enabled: bsRoot.boardOk; onActivated: bsRoot.boardAction("zoom100") }
    Shortcut { sequence: ShortcutRegistry.seqBoardAutoArrangeCompact; context: bsRoot.shortcutContext; enabled: bsRoot.boardOk && BoardController.selectedCount >= 2 && !LibraryController.readOnly; onActivated: bsRoot.boardAction("arrangeCompact") }

    // 独立白板窗专属编辑快捷键
    Shortcut { sequence: ShortcutRegistry.seqCopyBitmap; context: bsRoot.shortcutContext; enabled: bsRoot.includeStandaloneEditShortcuts && bsRoot.boardOk; onActivated: bsRoot.boardAction("copy") }
    Shortcut { sequence: ShortcutRegistry.seqPasteImport; context: bsRoot.shortcutContext; enabled: bsRoot.includeStandaloneEditShortcuts && bsRoot.boardOk; onActivated: bsRoot.boardAction("paste") }
    Shortcut { sequence: ShortcutRegistry.seqSelectAll; context: bsRoot.shortcutContext; enabled: bsRoot.includeStandaloneEditShortcuts && bsRoot.boardOk; onActivated: bsRoot.boardAction("selectAll") }
    Shortcut { sequence: ShortcutRegistry.seqDelete; context: bsRoot.shortcutContext; enabled: bsRoot.includeStandaloneEditShortcuts && bsRoot.boardOk && !LibraryController.readOnly; onActivated: BoardController.deleteSelectedNodes() }
    Shortcut { sequence: ShortcutRegistry.seqRename; context: bsRoot.shortcutContext; enabled: bsRoot.includeStandaloneEditShortcuts && bsRoot.boardOk && !LibraryController.readOnly; onActivated: bsRoot.boardAction("editFrame") }
}
