// BoardImageMenu.qml — 白板单图节点右键菜单（含缺失原图与离线卷异常态动态降级）
pragma ComponentBehavior: Bound

import QtQuick
import MiaoPic

MContextMenu {
    id: imgMenu

    property var summary: ({})
    property bool canWrite: true

    readonly property var node: summary.primaryNode || ({})
    readonly property string nodeId: String(summary.primaryId || "")
    readonly property string assetId: String(summary.primaryAssetId || "")
    readonly property bool isMissing: Boolean(summary.missingAsset)
    readonly property bool isOffline: Boolean(summary.offlineAsset)
    readonly property bool isLocked: Boolean(node.locked)
    readonly property bool inFrame: String(node.parentId || "").length > 0
    readonly property bool hasCrop: Boolean(node.hasCrop)
    readonly property bool isGrayscale: Boolean(node.grayscale)
    readonly property bool isFlipH: Boolean(node.flipH)
    readonly property bool isFlipV: Boolean(node.flipV)

    signal requestLightbox(string assetId, var nodeMeta)
    signal requestLocateInLibrary(string assetId)
    signal requestPickEditor(string assetId)
    signal requestStartCrop(string nodeId)
    signal requestReplaceAsset(string nodeId)
    signal requestRelocateOffline()

    implicitWidth: 252

    // 异常态置顶项
    MContextMenuItem {
        visible: imgMenu.isMissing
        accent: true
        enabled: imgMenu.canWrite
        text: "替换为其他素材..."
        onTriggered: imgMenu.requestReplaceAsset(imgMenu.nodeId)
    }
    MContextMenuItem {
        visible: !imgMenu.isMissing && imgMenu.isOffline
        accent: true
        enabled: imgMenu.canWrite
        text: "重新定位根目录..."
        onTriggered: imgMenu.requestRelocateOffline()
    }
    MContextSeparator { visible: imgMenu.isMissing || imgMenu.isOffline }

    // ═══ 一、预览与主库联动 ═══
    MContextMenuItem {
        visible: !imgMenu.isMissing
        enabled: !imgMenu.isOffline
        text: "打开大图预览"
        shortcutHint: "Space"
        onTriggered: imgMenu.requestLightbox(imgMenu.assetId, imgMenu.node)
    }
    MContextMenuItem {
        visible: !imgMenu.isMissing
        text: "在主库中定位原图"
        onTriggered: imgMenu.requestLocateInLibrary(imgMenu.assetId)
    }
    MContextMenu {
        id: openWithSub
        title: "打开方式"
        menuVisible: !imgMenu.isMissing
        enabled: !imgMenu.isOffline
        implicitWidth: 220

        Instantiator {
            model: AssetContextController.externalEditors
            delegate: MContextMenuItem {
                id: edDel
                required property var modelData
                text: String(edDel.modelData.name)
                onTriggered: AssetContextController.openWithEditor(imgMenu.assetId, String(edDel.modelData.path))
            }
            onObjectAdded: (index, object) => openWithSub.insertItem(index, object)
            onObjectRemoved: (index, object) => openWithSub.removeItem(object)
        }
        MContextSeparator { visible: AssetContextController.externalEditors.length > 0 }
        MContextMenuItem {
            text: "系统默认查看器"
            onTriggered: TransferController.openWithDefaultApp(imgMenu.assetId)
        }
        MContextMenuItem {
            text: "在资源管理器中显示"
            onTriggered: TransferController.revealInExplorer(imgMenu.assetId)
        }
        MContextMenuItem {
            text: "选择应用..."
            onTriggered: AssetContextController.openWithSystemPicker(imgMenu.assetId)
        }
        MContextMenuItem {
            text: "添加常用编辑器 (.exe)..."
            onTriggered: imgMenu.requestPickEditor(imgMenu.assetId)
        }
    }
    MContextMenuItem {
        visible: !imgMenu.isMissing
        enabled: !imgMenu.isOffline
        text: "复制图片（位图）"
        shortcutHint: "Ctrl+C"
        onTriggered: BoardController.copySelectedNodesToClipboard()
    }
    MContextMenuItem {
        visible: !imgMenu.isMissing
        enabled: imgMenu.canWrite
        text: "在白板内克隆节点"
        shortcutHint: "Ctrl+D"
        onTriggered: BoardController.cloneSelectedNodes()
    }

    MContextSeparator { visible: !imgMenu.isMissing }

    // ═══ 二、非破坏性变换 ═══
    MContextMenuItem {
        visible: !imgMenu.isMissing
        enabled: imgMenu.canWrite && !imgMenu.isOffline && !imgMenu.isLocked
        text: "裁剪图片"
        onTriggered: imgMenu.requestStartCrop(imgMenu.nodeId)
    }
    MContextMenu {
        id: transformSub
        title: "视图变换"
        menuVisible: !imgMenu.isMissing
        enabled: imgMenu.canWrite && !imgMenu.isOffline && !imgMenu.isLocked
        autoFitWidth: true
        implicitWidth: 204

        MContextMenuItem {
            text: (imgMenu.isFlipH ? "✓ " : "") + "水平镜像"
            shortcutHint: "H"
            onTriggered: BoardController.toggleImageFlipH([imgMenu.nodeId])
        }
        MContextMenuItem {
            text: (imgMenu.isFlipV ? "✓ " : "") + "垂直翻转"
            onTriggered: BoardController.toggleImageFlipV([imgMenu.nodeId])
        }
        MContextMenuItem {
            text: "顺时针旋转 90°"
            onTriggered: BoardController.rotateImageCw90([imgMenu.nodeId])
        }
        MContextSeparator {}
        MContextMenuItem {
            text: (imgMenu.isGrayscale ? "✓ " : "") + "灰度显示"
            onTriggered: BoardController.toggleImageGrayscale([imgMenu.nodeId])
        }
    }
    MContextMenu {
        id: resetSub
        title: "重置变换"
        menuVisible: !imgMenu.isMissing
        enabled: imgMenu.canWrite && !imgMenu.isLocked
        autoFitWidth: true
        implicitWidth: 224

        MContextMenuItem {
            text: "恢复 1:1 原始像素尺寸"
            onTriggered: BoardController.resetImageSize1to1(imgMenu.nodeId)
        }
        MContextMenuItem {
            enabled: imgMenu.hasCrop
            text: "清除裁切框"
            onTriggered: BoardController.clearImageCrop(imgMenu.nodeId)
        }
        MContextMenuItem {
            text: "重置旋转、镜像与灰度状态"
            onTriggered: BoardController.resetImageTransforms(imgMenu.nodeId)
        }
    }

    MContextSeparator { visible: !imgMenu.isMissing }

    // ═══ 三、层级与分组 ═══
    BoardMenuIconBar {
        visible: !imgMenu.isMissing
        menuInnerWidth: imgMenu.implicitWidth - 8
        label: "排列层级"
        shortcutHint: "[ / ]"
        barEnabled: imgMenu.canWrite
        buttons: [
            { op: "front", icon: "layer-top", tip: "置顶" },
            { op: "up", icon: "layer-up", tip: "上移一层 (])" },
            { op: "down", icon: "layer-down", tip: "下移一层 ([)" },
            { op: "back", icon: "layer-bottom", tip: "置底" }
        ]
        onActionTriggered: (op) => {
            if (op === "front") BoardController.bringSelectedToFront()
            else if (op === "up") BoardController.bringSelectedForward()
            else if (op === "down") BoardController.sendSelectedBackward()
            else if (op === "back") BoardController.sendSelectedToBack()
            imgMenu.close()
        }
    }
    MContextMenuItem {
        visible: !imgMenu.isMissing
        enabled: imgMenu.canWrite
        text: imgMenu.inFrame ? "移出当前小画板" : "用小画板包裹"
        onTriggered: {
            if (imgMenu.inFrame) BoardController.detachSelectedFromFrame()
            else BoardController.wrapSelectedInFrame("小画板", 24.0)
        }
    }
    MContextMenuItem {
        visible: !imgMenu.isMissing
        enabled: imgMenu.canWrite
        text: imgMenu.isLocked ? "解锁节点" : "锁定节点"
        shortcutHint: "Ctrl+L"
        onTriggered: BoardController.toggleLockSelected()
    }

    MContextSeparator { visible: !imgMenu.isMissing }

    // ═══ 四、移除（严格仅移出白板，不动主库原图） ═══
    MContextMenuItem {
        danger: true
        enabled: imgMenu.canWrite
        text: "移出白板"
        shortcutHint: "Del"
        onTriggered: BoardController.deleteSelectedNodes()
    }
}
