// BoardContextMenu.qml — 自由白板统一右键菜单宿主（按单图 / 多选 / 文字便签 / 小画板 / 空白画布精准分流）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Dialogs
import MiaoPic

Item {
    id: ctxRoot

    property var summary: ({})
    property real menuWorldX: 0.0
    property real menuWorldY: 0.0
    property bool canPasteNow: false
    readonly property bool canWrite: !LibraryController.readOnly

    readonly property var primaryNode: summary.primaryNode || ({})
    readonly property string primaryId: String(summary.primaryId || "")
    readonly property bool primaryLocked: Boolean(primaryNode.locked)
    readonly property bool primaryInFrame: String(primaryNode.parentId || "").length > 0
    readonly property string primaryVariant: String(primaryNode.textVariant || "sticky")
    readonly property string primaryAlign: String(primaryNode.textAlign || "left")
    readonly property string primaryBgColor: String(primaryNode.bgColor || "")
    readonly property string overlappingFrameId: String(summary.overlappingFrameId || "")
    readonly property int frameChildCount: Number(summary.frameChildCount || 0)

    signal requestLightbox(string assetId, var nodeMeta)
    signal requestLocateInLibrary(string assetId)
    signal requestCompare(var assetIds)
    signal requestStartCrop(string nodeId)
    signal requestReplaceAsset(string nodeId)
    signal requestRelocateOffline()
    signal requestStartNodeEdit(string nodeId)
    signal requestFitAllViewport()
    signal requestResetZoom100()

    function openAt(anchorItem: Item, sx: real, sy: real, wx: real, wy: real): void {
        if (!BoardController.boardOpen) return
        ctxRoot.menuWorldX = wx
        ctxRoot.menuWorldY = wy
        ctxRoot.summary = BoardController.selectionSummary()
        ctxRoot.canPasteNow = BoardController.canPaste()

        const mode = String(ctxRoot.summary.mode || "empty")
        let targetMenu = emptyMenu
        if (mode === "single_image") targetMenu = imageMenu
        else if (mode === "multi_image" || mode === "multi_mixed") targetMenu = multiMenu
        else if (mode === "single_text") targetMenu = textMenu
        else if (mode === "single_frame") targetMenu = frameMenu

        // 视口边界钳制，防止靠近右/底边弹出被裁切
        const estW = Math.max(220, targetMenu.implicitWidth)
        const estH = 340
        const maxX = Math.max(8, anchorItem.width - estW - 8)
        const maxY = Math.max(8, anchorItem.height - estH - 8)
        const clampedX = Math.max(8, Math.min(maxX, sx))
        const clampedY = Math.max(8, Math.min(maxY, sy))
        targetMenu.popup(anchorItem, clampedX, clampedY)
    }

    function openCollageExport(ids: var): void {
        if (!ids || ids.length === 0) return
        collageDialog.pendingNodeIds = ids
        collageDialog.open()
    }

    FileDialog {
        id: collageDialog
        property var pendingNodeIds: []
        title: "将白板区域导出为高清拼图 PNG"
        fileMode: FileDialog.SaveFile
        nameFilters: ["PNG 高清拼图 (*.png)"]
        onAccepted: BoardController.exportNodesAsCollagePng(collageDialog.pendingNodeIds, selectedFile.toString(), 2.0)
    }

    FileDialog {
        id: editorPicker
        property string pendingAssetId: ""
        title: "选择外部应用程序（如 Photoshop.exe）"
        nameFilters: ["应用程序 (*.exe)", "所有文件 (*)"]
        onAccepted: {
            const p = AssetContextController.normalizePathOrUrl(selectedFile.toString())
            if (p.length > 0) {
                AssetContextController.addExternalEditor("", p)
                if (editorPicker.pendingAssetId.length > 0) {
                    AssetContextController.openWithEditor(editorPicker.pendingAssetId, p)
                }
            }
        }
    }

    // 1) 单图节点右键菜单
    BoardImageMenu {
        id: imageMenu
        summary: ctxRoot.summary
        canWrite: ctxRoot.canWrite
        onRequestLightbox: (aid, meta) => ctxRoot.requestLightbox(aid, meta)
        onRequestLocateInLibrary: (aid) => ctxRoot.requestLocateInLibrary(aid)
        onRequestPickEditor: (aid) => { editorPicker.pendingAssetId = aid; editorPicker.open() }
        onRequestStartCrop: (nid) => ctxRoot.requestStartCrop(nid)
        onRequestReplaceAsset: (nid) => ctxRoot.requestReplaceAsset(nid)
        onRequestRelocateOffline: ctxRoot.requestRelocateOffline()
    }

    // 2) 多图与混合多选右键菜单
    BoardMultiMenu {
        id: multiMenu
        summary: ctxRoot.summary
        canWrite: ctxRoot.canWrite
        onRequestCompare: (ids) => ctxRoot.requestCompare(ids)
        onRequestExportCollage: (ids) => ctxRoot.openCollageExport(ids)
    }

    // 3) 文字 / 便签节点右键菜单
    MContextMenu {
        id: textMenu
        implicitWidth: 256

        MContextMenuItem {
            enabled: ctxRoot.canWrite && !ctxRoot.primaryLocked
            text: "编辑文字"
            shortcutHint: "Enter"
            onTriggered: ctxRoot.requestStartNodeEdit(ctxRoot.primaryId)
        }
        MContextMenuItem {
            text: "复制纯文本"
            shortcutHint: "Ctrl+C"
            onTriggered: OrganizeController.copyTextToClipboard(String(ctxRoot.primaryNode.text || ""), "注释文本")
        }
        MContextMenuItem {
            enabled: ctxRoot.canWrite
            text: "克隆注释节点"
            shortcutHint: "Ctrl+D"
            onTriggered: BoardController.cloneSelectedNodes()
        }

        MContextSeparator {}

        MContextMenuItem {
            enabled: ctxRoot.canWrite && !ctxRoot.primaryLocked
            text: ctxRoot.primaryVariant === "plain" ? "切换为便签卡片" : "切换为透明纯文本"
            onTriggered: BoardController.toggleTextVariant(ctxRoot.primaryId)
        }
        BoardMenuSwatchBar {
            menuInnerWidth: textMenu.implicitWidth - 8
            label: "便签底色"
            currentColor: ctxRoot.primaryBgColor
            barEnabled: ctxRoot.canWrite && !ctxRoot.primaryLocked
            onSwatchChosen: (hex, _) => {
                BoardController.updateTextStyle([ctxRoot.primaryId], {
                    variant: "sticky",
                    bgColor: hex,
                    bgOpacity: 1.0
                })
                textMenu.close()
            }
        }
        MContextMenu {
            id: textFmtSub
            title: "字号与对齐"
            enabled: ctxRoot.canWrite && !ctxRoot.primaryLocked
            autoFitWidth: true
            implicitWidth: 184

            MContextMenuItem {
                text: "标题 (18px)"
                onTriggered: BoardController.setSelectedTextFontSize(18)
            }
            MContextMenuItem {
                text: "正文 (13px)"
                onTriggered: BoardController.setSelectedTextFontSize(13)
            }
            MContextMenuItem {
                text: "标注 (11px)"
                onTriggered: BoardController.setSelectedTextFontSize(11)
            }
            MContextSeparator {}
            MContextMenuItem {
                text: (ctxRoot.primaryAlign === "left" ? "✓ " : "") + "左对齐"
                onTriggered: BoardController.setTextAlign([ctxRoot.primaryId], "left")
            }
            MContextMenuItem {
                text: (ctxRoot.primaryAlign === "center" ? "✓ " : "") + "居中对齐"
                onTriggered: BoardController.setTextAlign([ctxRoot.primaryId], "center")
            }
            MContextMenuItem {
                text: (ctxRoot.primaryAlign === "right" ? "✓ " : "") + "右对齐"
                onTriggered: BoardController.setTextAlign([ctxRoot.primaryId], "right")
            }
        }

        MContextSeparator {}

        MContextMenuItem {
            visible: ctxRoot.primaryInFrame || ctxRoot.overlappingFrameId.length > 0
            enabled: ctxRoot.canWrite
            text: ctxRoot.primaryInFrame ? "移出当前小画板" : "附着至下方小画板"
            onTriggered: {
                if (ctxRoot.primaryInFrame) BoardController.detachSelectedFromFrame()
                else BoardController.attachNodeToOverlappingFrame(ctxRoot.primaryId)
            }
        }
        BoardMenuIconBar {
            menuInnerWidth: textMenu.implicitWidth - 8
            label: "排列层级"
            shortcutHint: "[ / ]"
            barEnabled: ctxRoot.canWrite
            buttons: [
                { op: "front", icon: "layer-top", tip: "置顶" },
                { op: "back", icon: "layer-bottom", tip: "置底" }
            ]
            onActionTriggered: (op) => {
                if (op === "front") BoardController.bringSelectedToFront()
                else BoardController.sendSelectedToBack()
                textMenu.close()
            }
        }
        MContextMenuItem {
            enabled: ctxRoot.canWrite
            text: ctxRoot.primaryLocked ? "解锁节点" : "锁定节点"
            shortcutHint: "Ctrl+L"
            onTriggered: BoardController.toggleLockSelected()
        }

        MContextSeparator {}

        MContextMenuItem {
            danger: true
            enabled: ctxRoot.canWrite
            text: "删除注释"
            shortcutHint: "Del"
            onTriggered: BoardController.deleteSelectedNodes()
        }
    }

    // 4) 小画板（Frame）右键菜单
    MContextMenu {
        id: frameMenu
        implicitWidth: 264

        MContextMenuItem {
            enabled: ctxRoot.canWrite && !ctxRoot.primaryLocked
            text: "重命名小画板"
            shortcutHint: "F2"
            onTriggered: ctxRoot.requestStartNodeEdit(ctxRoot.primaryId)
        }
        BoardMenuSwatchBar {
            menuInnerWidth: frameMenu.implicitWidth - 8
            label: "画板配色"
            showReset: true
            currentColor: ctxRoot.primaryBgColor
            barEnabled: ctxRoot.canWrite && !ctxRoot.primaryLocked
            onSwatchChosen: (hex, borderHex) => {
                BoardController.setFrameColors(ctxRoot.primaryId, hex, borderHex)
                frameMenu.close()
            }
        }
        MContextMenuItem {
            enabled: ctxRoot.canWrite && !ctxRoot.primaryLocked && ctxRoot.frameChildCount > 0
            text: "自动适应内容尺寸"
            onTriggered: BoardController.fitFrameToContent(ctxRoot.primaryId, 24.0)
        }
        MContextMenuItem {
            enabled: ctxRoot.canWrite
            text: "解散小画板（Ungroup）"
            shortcutHint: "Ctrl+Shift+G"
            onTriggered: BoardController.ungroupFrame(ctxRoot.primaryId)
        }

        MContextSeparator {}

        MContextMenuItem {
            text: "将小画板导出为拼图..."
            onTriggered: ctxRoot.openCollageExport([ctxRoot.primaryId])
        }
        MContextMenu {
            id: frameLayerSub
            title: "排列层级"
            enabled: ctxRoot.canWrite
            autoFitWidth: true
            implicitWidth: 168

            MContextMenuItem { text: "置顶"; onTriggered: BoardController.bringSelectedToFront() }
            MContextMenuItem { text: "上移一层"; onTriggered: BoardController.bringSelectedForward() }
            MContextMenuItem { text: "下移一层"; onTriggered: BoardController.sendSelectedBackward() }
            MContextMenuItem { text: "置底"; onTriggered: BoardController.sendSelectedToBack() }
        }
        MContextMenuItem {
            enabled: ctxRoot.canWrite
            text: ctxRoot.primaryLocked ? "解锁小画板（含内部节点）" : "锁定小画板（含内部节点）"
            shortcutHint: "Ctrl+L"
            onTriggered: BoardController.toggleLockSelected()
        }

        MContextSeparator {}

        MContextMenuItem {
            danger: true
            enabled: ctxRoot.canWrite
            text: "删除小画板及内部节点"
            shortcutHint: "Del"
            onTriggered: BoardController.deleteFrameWithChildren(ctxRoot.primaryId)
        }
    }

    // 5) 空白画布右键菜单
    MContextMenu {
        id: emptyMenu
        implicitWidth: 236

        MContextMenuItem {
            enabled: ctxRoot.canWrite && ctxRoot.canPasteNow
            text: "粘贴"
            shortcutHint: "Ctrl+V"
            onTriggered: BoardController.pasteAtWorld(ctxRoot.menuWorldX, ctxRoot.menuWorldY)
        }

        MContextSeparator {}

        MContextMenuItem {
            enabled: ctxRoot.canWrite
            text: "新建文字注释"
            shortcutHint: "T"
            onTriggered: BoardController.addTextNode("双击编辑文字注释...", ctxRoot.menuWorldX - 120, ctxRoot.menuWorldY - 55, 240, 110)
        }
        MContextMenuItem {
            enabled: ctxRoot.canWrite
            text: "新建小画板（Frame）"
            shortcutHint: "F"
            onTriggered: BoardController.addFrameNode("小画板", ctxRoot.menuWorldX - 280, ctxRoot.menuWorldY - 200, 560, 400)
        }

        MContextSeparator {}

        MContextMenu {
            id: bgSub
            title: "画布背景样式"
            enabled: ctxRoot.canWrite
            autoFitWidth: true
            implicitWidth: 176

            MContextMenuItem {
                text: (BoardController.bgStyle === "plain" ? "✓ " : "") + "纯色 (#121212)"
                onTriggered: BoardController.setBgStyle("plain")
            }
            MContextMenuItem {
                text: (BoardController.bgStyle === "dots" ? "✓ " : "") + "点阵 (Dots)"
                onTriggered: BoardController.setBgStyle("dots")
            }
            MContextMenuItem {
                text: (BoardController.bgStyle === "grid" ? "✓ " : "") + "网格 (Grid)"
                onTriggered: BoardController.setBgStyle("grid")
            }
        }
        MContextMenuItem {
            enabled: BoardController.nodeCount > 0
            text: "适应全部内容"
            shortcutHint: "0"
            onTriggered: ctxRoot.requestFitAllViewport()
        }
        MContextMenuItem {
            text: "重置缩放为 100%"
            shortcutHint: "1"
            onTriggered: ctxRoot.requestResetZoom100()
        }

        MContextSeparator {}

        MContextMenuItem {
            enabled: BoardController.nodeCount > 0
            text: "全选节点"
            shortcutHint: "Ctrl+A"
            onTriggered: BoardController.selectAllNodes()
        }
    }
}
