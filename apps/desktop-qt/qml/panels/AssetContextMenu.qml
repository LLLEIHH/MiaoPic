pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Dialogs
import QtQuick.Layouts
import MiaoPic

Item {
    id: ctxRoot

    signal requestOpenLightbox(int index)
    signal requestCompare(var assetIds)
    signal requestPinnedPreview(string assetId)
    signal requestEditTags(var assetIds)
    signal requestRename(var assetIds)
    signal requestConvertFormat(var assetIds, string targetFormat)
    signal requestBoardRefs(string assetId)
    signal requestCreateBoardForAssets(var assetIds)
    signal requestSystemTrashConfirm(var assetIds)
    signal requestRelocateOffline()
    signal requestClearSelection()

    property int targetIndex: -1
    property var targetAssetIds: []
    property var primaryMeta: ({})
    property var pluginActions: []
    property var recentBoardList: []
    property int currentRating: 0

    readonly property int selCount: targetAssetIds ? targetAssetIds.length : 0
    readonly property bool isSingle: selCount === 1
    readonly property bool isMulti: selCount >= 2
    readonly property string primaryId: (primaryMeta && primaryMeta.id)
        ? String(primaryMeta.id)
        : (selCount > 0 ? String(targetAssetIds[0]) : "")
    readonly property bool isOffline: Boolean(primaryMeta && primaryMeta.isOffline === true)
    readonly property bool isIndexedMode: LibraryController.libraryMode === "indexed"
    readonly property bool inFolderView: LibraryController.activeSection === "folder" && LibraryController.activeFolderId.length > 0
    readonly property bool inTrashView: LibraryController.activeSection === "trash"
    readonly property bool canWrite: !LibraryController.readOnly
    readonly property bool collapsePlugins: Boolean(pluginActions && pluginActions.length > 3)

    function openForSelection(anchorItem: Item, lx: real, ly: real, hitIdx: int, ids: var): void {
        if (!ids || ids.length === 0) return
        ctxRoot.targetIndex = hitIdx
        ctxRoot.targetAssetIds = ids
        ctxRoot.primaryMeta = hitIdx >= 0 ? LibraryController.assetAt(hitIdx) : LibraryController.assetById(ids[0])
        ctxRoot.currentRating = (ctxRoot.primaryMeta && ctxRoot.primaryMeta.rating !== undefined)
            ? Number(ctxRoot.primaryMeta.rating) : 0
        const exts = AssetContextController.extensionsForAssetIds(ids)
        ctxRoot.pluginActions = PluginController.contextMenuActionsFor(exts, ids.length)
        ctxRoot.recentBoardList = AssetContextController.recentBoards(5)
        mainMenu.popup(anchorItem, lx, ly)
    }

    function openExportPicker(ids: var): void {
        if (!ids || ids.length === 0) return
        exportPicker.pendingIds = ids
        exportPicker.open()
    }

    FolderDialog {
        id: exportPicker
        property var pendingIds: []
        title: "选择原图导出目录"
        onAccepted: AssetContextController.exportAssetsToDir(exportPicker.pendingIds, selectedFolder.toString())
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

    MContextMenu {
        id: mainMenu
        implicitWidth: 256

        // 离线态置顶第一项：一键重定位根目录
        MContextMenuItem {
            visible: ctxRoot.isOffline
            accent: true
            enabled: ctxRoot.canWrite
            text: "重新定位根目录..."
            onTriggered: ctxRoot.requestRelocateOffline()
        }
        MContextSeparator { visible: ctxRoot.isOffline }

        // ═══ 一、打开与外部流转区 ═══
        MContextMenuItem {
            text: "打开大图预览"
            shortcutHint: "Space"
            enabled: !ctxRoot.isOffline
            onTriggered: ctxRoot.requestOpenLightbox(ctxRoot.targetIndex >= 0 ? ctxRoot.targetIndex : 0)
        }
        MContextMenuItem {
            visible: ctxRoot.isMulti
            text: "多图并排对比 (" + Math.min(4, ctxRoot.selCount) + " 张)"
            enabled: !ctxRoot.isOffline
            onTriggered: ctxRoot.requestCompare(ctxRoot.targetAssetIds)
        }
        MContextMenuItem {
            visible: ctxRoot.isSingle
            text: "独立窗口置顶预览"
            enabled: !ctxRoot.isOffline
            onTriggered: ctxRoot.requestPinnedPreview(ctxRoot.primaryId)
        }
        AssetOpenWithSubMenu {
            primaryId: ctxRoot.primaryId
            enabled: ctxRoot.isSingle && !ctxRoot.isOffline
            onRequestPickEditor: (aid) => { editorPicker.pendingAssetId = aid; editorPicker.open() }
        }
        MContextMenuItem {
            visible: ctxRoot.isSingle
            text: "在资源管理器中显示"
            enabled: !ctxRoot.isOffline
            onTriggered: TransferController.revealInExplorer(ctxRoot.primaryId)
        }

        MContextSeparator {}

        // ═══ 二、剪贴板与白板流转区 ═══
        MContextMenuItem {
            text: "复制图片"
            shortcutHint: "Ctrl+C"
            enabled: !ctxRoot.isOffline
            onTriggered: TransferController.copyBitmapToClipboard(ctxRoot.primaryId)
        }
        MContextMenu {
            id: copyOtherMenu
            title: "复制其他"
            autoFitWidth: true
            implicitWidth: 196

            MContextMenuItem {
                text: "文件路径"
                onTriggered: {
                    const out = []
                    for (let i = 0; i < ctxRoot.targetAssetIds.length; ++i) {
                        const m = LibraryController.assetById(ctxRoot.targetAssetIds[i])
                        if (m && m.absPath) out.push(String(m.absPath))
                    }
                    if (out.length > 0) OrganizeController.copyTextToClipboard(out.join("\n"), "文件路径")
                }
            }
            MContextMenuItem {
                text: "文件名"
                onTriggered: {
                    const out = []
                    for (let i = 0; i < ctxRoot.targetAssetIds.length; ++i) {
                        const m = LibraryController.assetById(ctxRoot.targetAssetIds[i])
                        if (m && m.fileName) out.push(String(m.fileName))
                    }
                    if (out.length > 0) OrganizeController.copyTextToClipboard(out.join("\n"), "文件名")
                }
            }
            MContextMenuItem {
                visible: ctxRoot.isSingle
                enabled: Boolean(ctxRoot.primaryMeta && ctxRoot.primaryMeta.sourceUrl && String(ctxRoot.primaryMeta.sourceUrl).length > 0)
                text: "来源链接"
                onTriggered: OrganizeController.copyTextToClipboard(String(ctxRoot.primaryMeta.sourceUrl), "来源链接")
            }
            MContextMenuItem {
                visible: ctxRoot.isSingle
                text: "主色调 Hex"
                onTriggered: AssetContextController.copyPrimaryColorHex(ctxRoot.primaryId)
            }
        }
        MContextMenu {
            id: sendBoardMenu
            title: "发送到白板"
            menuVisible: !ctxRoot.inTrashView
            enabled: ctxRoot.canWrite && !ctxRoot.inTrashView
            autoFitWidth: true
            implicitWidth: 210

            Instantiator {
                model: sendBoardMenu.visible ? ctxRoot.recentBoardList : []
                delegate: MContextMenuItem {
                    id: brdItem
                    required property var modelData
                    leadingIconName: "board"
                    text: String(brdItem.modelData.name)
                    onTriggered: AssetContextController.sendAssetsToBoard(String(brdItem.modelData.id), ctxRoot.targetAssetIds)
                }
                onObjectAdded: (index, object) => sendBoardMenu.insertItem(index, object)
                onObjectRemoved: (index, object) => sendBoardMenu.removeItem(object)
            }
            MContextSeparator { visible: ctxRoot.recentBoardList.length > 0 }
            MContextMenuItem {
                text: "+ 新建白板并发送..."
                onTriggered: ctxRoot.requestCreateBoardForAssets(ctxRoot.targetAssetIds)
            }
        }

        MContextSeparator { visible: !ctxRoot.inTrashView }

        // ═══ 三、组织与标注区 ═══
        AssetFolderSubMenu {
            menuVisible: !ctxRoot.inTrashView
            enabled: ctxRoot.canWrite
            targetAssetIds: ctxRoot.targetAssetIds
            inFolderView: ctxRoot.inFolderView
        }
        MContextMenuItem {
            visible: !ctxRoot.inTrashView
            enabled: ctxRoot.canWrite
            text: "编辑标签"
            onTriggered: ctxRoot.requestEditTags(ctxRoot.targetAssetIds)
        }
        Item {
            visible: !ctxRoot.inTrashView
            width: mainMenu.implicitWidth - 8
            height: visible ? 30 : 0

            RowLayout {
                anchors.fill: parent
                anchors.leftMargin: 10
                anchors.rightMargin: 10
                spacing: 4

                MText { text: "评分"; color: ctxRoot.canWrite ? Theme.textBody : Theme.textMuted; fontSize: Theme.fontSizeMd }
                Item { Layout.fillWidth: true }
                Repeater {
                    model: 5
                    delegate: MIconButton {
                        id: starBtn
                        required property int index
                        readonly property int val: index + 1
                        readonly property bool lit: val <= ctxRoot.currentRating
                        iconText: lit ? "★" : "☆"
                        buttonSize: 22
                        enabled: ctxRoot.canWrite
                        onClicked: {
                            const next = (ctxRoot.isSingle && val === ctxRoot.currentRating) ? 0 : val
                            ctxRoot.currentRating = next
                            OrganizeController.setRating(ctxRoot.targetAssetIds, next)
                            mainMenu.close()
                        }
                        contentItem: Text {
                            text: starBtn.iconText
                            color: (starBtn.hovered || starBtn.lit) ? Theme.starActive : Theme.textMuted
                            font.pixelSize: Theme.fontSizeMd
                            horizontalAlignment: Text.AlignHCenter
                            verticalAlignment: Text.AlignVCenter
                        }
                    }
                }
            }
        }
        MContextMenuItem {
            visible: !ctxRoot.inTrashView
            enabled: ctxRoot.canWrite && !ctxRoot.isOffline
            text: ctxRoot.isMulti ? "批量重命名..." : "重命名..."
            shortcutHint: "F2"
            onTriggered: ctxRoot.requestRename(ctxRoot.targetAssetIds)
        }

        MContextSeparator { visible: !ctxRoot.inTrashView }

        // ═══ 四、以图搜图与维护区 ═══
        MContextMenuItem {
            visible: ctxRoot.isSingle && !ctxRoot.inTrashView
            enabled: !ctxRoot.isOffline
            text: "查找相似图片 (pHash)"
            onTriggered: AssetContextController.findSimilarImages(ctxRoot.primaryId)
        }
        MContextMenuItem {
            visible: ctxRoot.isSingle && !ctxRoot.inTrashView
            text: "搜索相近色调 (CIELAB)"
            onTriggered: AssetContextController.searchSimilarColor(ctxRoot.primaryId)
        }
        MContextMenu {
            id: moreOpsMenu
            title: "更多操作"
            menuVisible: !ctxRoot.inTrashView
            autoFitWidth: true
            implicitWidth: 206

            MContextMenuItem {
                enabled: ctxRoot.canWrite && !ctxRoot.isOffline
                text: "刷新缩略图与元数据"
                onTriggered: AssetContextController.refreshThumbnails(ctxRoot.targetAssetIds)
            }
            MContextMenuItem {
                visible: ctxRoot.isSingle
                text: "查看引用的白板"
                onTriggered: ctxRoot.requestBoardRefs(ctxRoot.primaryId)
            }
            MContextMenuItem {
                enabled: !ctxRoot.isOffline
                text: "转为原图导出..."
                onTriggered: ctxRoot.openExportPicker(ctxRoot.targetAssetIds)
            }
        }

        // ═══ 五、插件动态挂载区（1~3 项直出，>3 项自动折叠） ═══
        MContextSeparator { visible: ctxRoot.pluginActions.length > 0 && !ctxRoot.inTrashView }
        MContextMenuItem {
            visible: !ctxRoot.collapsePlugins && ctxRoot.pluginActions.length >= 1 && !ctxRoot.inTrashView
            enabled: !PluginController.running && !ctxRoot.isOffline
            text: ctxRoot.pluginActions.length >= 1 ? ("⚡ " + String(ctxRoot.pluginActions[0].title)) : ""
            onTriggered: PluginController.runAction(String(ctxRoot.pluginActions[0].pluginId), String(ctxRoot.pluginActions[0].id), ctxRoot.targetAssetIds)
        }
        MContextMenuItem {
            visible: !ctxRoot.collapsePlugins && ctxRoot.pluginActions.length >= 2 && !ctxRoot.inTrashView
            enabled: !PluginController.running && !ctxRoot.isOffline
            text: ctxRoot.pluginActions.length >= 2 ? ("⚡ " + String(ctxRoot.pluginActions[1].title)) : ""
            onTriggered: PluginController.runAction(String(ctxRoot.pluginActions[1].pluginId), String(ctxRoot.pluginActions[1].id), ctxRoot.targetAssetIds)
        }
        MContextMenuItem {
            visible: !ctxRoot.collapsePlugins && ctxRoot.pluginActions.length >= 3 && !ctxRoot.inTrashView
            enabled: !PluginController.running && !ctxRoot.isOffline
            text: ctxRoot.pluginActions.length >= 3 ? ("⚡ " + String(ctxRoot.pluginActions[2].title)) : ""
            onTriggered: PluginController.runAction(String(ctxRoot.pluginActions[2].pluginId), String(ctxRoot.pluginActions[2].id), ctxRoot.targetAssetIds)
        }
        MContextMenu {
            id: pluginSubMenu
            title: "⚡ 插件动作 (" + ctxRoot.pluginActions.length + ")"
            menuVisible: ctxRoot.collapsePlugins && !ctxRoot.inTrashView
            enabled: !PluginController.running && !ctxRoot.isOffline
            implicitWidth: 210
            Instantiator {
                model: ctxRoot.collapsePlugins ? ctxRoot.pluginActions : []
                delegate: MContextMenuItem {
                    id: plItem
                    required property var modelData
                    text: "⚡ " + String(plItem.modelData.title)
                    onTriggered: PluginController.runAction(String(plItem.modelData.pluginId), String(plItem.modelData.id), ctxRoot.targetAssetIds)
                }
                onObjectAdded: (index, object) => pluginSubMenu.insertItem(index, object)
                onObjectRemoved: (index, object) => pluginSubMenu.removeItem(object)
            }
        }

        MContextSeparator {}

        // ═══ 六、格式转换、导出与安全删除区（强制视觉置底） ═══
        MContextMenu {
            id: convertFormatMenu
            title: "转换格式"
            menuVisible: !ctxRoot.inTrashView
            enabled: !ctxRoot.isOffline
            autoFitWidth: true
            implicitWidth: 204

            MContextMenuItem {
                text: "WebP"
                shortcutHint: "高压缩"
                onTriggered: ctxRoot.requestConvertFormat(ctxRoot.targetAssetIds, "webp")
            }
            MContextMenuItem {
                text: "JPEG (.jpg)"
                shortcutHint: "通用"
                onTriggered: ctxRoot.requestConvertFormat(ctxRoot.targetAssetIds, "jpg")
            }
            MContextMenuItem {
                text: "PNG"
                shortcutHint: "无损"
                onTriggered: ctxRoot.requestConvertFormat(ctxRoot.targetAssetIds, "png")
            }
            MContextMenuItem {
                text: "BMP"
                shortcutHint: "位图"
                onTriggered: ctxRoot.requestConvertFormat(ctxRoot.targetAssetIds, "bmp")
            }
            MContextMenuItem {
                text: "TIFF"
                shortcutHint: "归档"
                onTriggered: ctxRoot.requestConvertFormat(ctxRoot.targetAssetIds, "tiff")
            }
            MContextMenuItem {
                text: "GIF"
                shortcutHint: "256色"
                onTriggered: ctxRoot.requestConvertFormat(ctxRoot.targetAssetIds, "gif")
            }
            MContextSeparator {}
            MContextMenuItem {
                text: "AVIF"
                shortcutHint: "Tier 2"
                onTriggered: ctxRoot.requestConvertFormat(ctxRoot.targetAssetIds, "avif")
            }
            MContextMenuItem {
                text: "ICO 图标"
                shortcutHint: "Tier 2"
                onTriggered: ctxRoot.requestConvertFormat(ctxRoot.targetAssetIds, "ico")
            }
        }
        MContextMenuItem {
            text: "导出图片..."
            shortcutHint: "Ctrl+E"
            enabled: !ctxRoot.isOffline
            onTriggered: ctxRoot.openExportPicker(ctxRoot.targetAssetIds)
        }
        MContextSeparator {}
        MContextMenuItem {
            visible: ctxRoot.inTrashView
            enabled: ctxRoot.canWrite
            text: "一键恢复到素材库"
            onTriggered: { OrganizeController.removeAssets(ctxRoot.targetAssetIds, "restore"); ctxRoot.requestClearSelection() }
        }
        MContextMenuItem {
            visible: !ctxRoot.inTrashView
            enabled: ctxRoot.canWrite
            text: ctxRoot.isIndexedMode ? "从图库移除索引" : "移入应用回收站"
            shortcutHint: "Del"
            onTriggered: {
                OrganizeController.requestRemoveAssets(
                    ctxRoot.targetAssetIds,
                    ctxRoot.isIndexedMode ? "index_only" : "trash",
                    ctxRoot.inFolderView ? LibraryController.activeFolderId : ""
                )
                ctxRoot.requestClearSelection()
            }
        }
        MContextMenuItem {
            danger: true
            enabled: ctxRoot.canWrite && !ctxRoot.isOffline
            text: "移入系统回收站"
            shortcutHint: "Shift+Del"
            onTriggered: {
                if (ctxRoot.isIndexedMode) {
                    OrganizeController.requestRemoveAssets(
                        ctxRoot.targetAssetIds,
                        "system_trash",
                        ctxRoot.inFolderView ? LibraryController.activeFolderId : ""
                    )
                } else {
                    ctxRoot.requestSystemTrashConfirm(ctxRoot.targetAssetIds)
                }
            }
        }
    }
}
