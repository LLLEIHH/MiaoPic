pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: barRoot

    property Item backdropSource: null
    property bool scrollThrottled: false
    property var selectedAssetIds: []
    property bool inTrashView: LibraryController.activeSection === "trash"

    signal requestClearSelection()
    signal requestSelectAll()
    signal requestOpenTrashConfirm(var assetIds)
    signal requestCompare(var assetIds)
    signal requestBatchExport(var assetIds)

    property string activeSubbar: "" // "" | "folder" | "tag" | "plugin"
    readonly property bool folderPickerOpen: activeSubbar === "folder"
    readonly property bool tagInputOpen: activeSubbar === "tag"
    readonly property bool pluginPickerOpen: activeSubbar === "plugin"
    readonly property bool subbarOpen: activeSubbar.length > 0

    readonly property int count: selectedAssetIds ? selectedAssetIds.length : 0
    readonly property bool shouldShow: (barRoot.inTrashView && barRoot.count >= 1) || barRoot.count >= 2
    property bool _appeared: false
    readonly property bool visualOpen: barRoot.shouldShow && barRoot._appeared

    Component.onCompleted: Qt.callLater(() => { barRoot._appeared = true })

    function toggleSubbar(name: string): void {
        barRoot.activeSubbar = (barRoot.activeSubbar === name) ? "" : name
        if (barRoot.activeSubbar === "tag") batchTagInput.forceActiveFocus()
    }

    onShouldShowChanged: if (!barRoot.shouldShow) barRoot.activeSubbar = ""

    visible: barRoot.shouldShow || barRoot.opacity > 0.01
    enabled: barRoot.shouldShow
    opacity: barRoot.visualOpen ? 1.0 : 0.0
    transform: Translate {
        y: barRoot.visualOpen ? 0 : 10
        Behavior on y { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }
    }
    Behavior on opacity { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }

    implicitWidth: Math.max(capsule.implicitWidth, 420)
    implicitHeight: capsule.implicitHeight + (barRoot.subbarOpen ? 46 : 0)

    // 辅助弹出条：快速选择分组（一图多分组）/ 批量打标 / Sidecar 插件批量动作
    Item {
        id: subbarBox
        visible: barRoot.subbarOpen || subbarBox.opacity > 0.01
        enabled: barRoot.subbarOpen
        opacity: barRoot.subbarOpen ? 1.0 : 0.0
        transform: Translate {
            y: barRoot.subbarOpen ? 0 : 6
            Behavior on y { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }
        }
        Behavior on opacity { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }
        anchors { bottom: capsule.top; bottomMargin: 6; horizontalCenter: parent.horizontalCenter }
        width: Math.min(540, Math.max(340, popoverRow.implicitWidth + 20))
        height: 36

        GlassSurface {
            anchors.fill: parent
            backdropSource: barRoot.backdropSource
            throttleActive: barRoot.scrollThrottled
            tintColor: Theme.glassPopover
            borderColor: Theme.borderHud
            cornerRadius: Theme.radiusSearch
            enableShadow: true
            shadowOffsetY: Theme.isDark ? 5.0 : 4.0
            shadowBlur: Theme.isDark ? 13.0 : 10.0
        }

        RowLayout {
            id: popoverRow
            anchors { fill: parent; leftMargin: 10; rightMargin: 10 }
            spacing: 6

            Item {
                visible: barRoot.tagInputOpen
                Layout.fillWidth: true
                Layout.fillHeight: true

                TextInput {
                    id: batchTagInput
                    anchors.fill: parent
                    verticalAlignment: TextInput.AlignVCenter
                    selectByMouse: true
                    color: Theme.textBody
                    selectionColor: Theme.textSelectionBg
                    selectedTextColor: Theme.textSelectionFg
                    font.family: Theme.fontFamily
                    font.pixelSize: Theme.fontSizeXs
                    font.weight: Theme.weightRegular
                    font.hintingPreference: Font.PreferNoHinting
                    clip: true
                    onAccepted: {
                        const names = text.split(/[,，]/).map((s) => s.trim()).filter((s) => s.length > 0)
                        if (names.length > 0) OrganizeController.addTags(barRoot.selectedAssetIds, names)
                        text = ""
                        barRoot.activeSubbar = ""
                    }
                }

                MText {
                    anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter }
                    visible: batchTagInput.text.length === 0
                    text: "输入标签（逗号分隔），回车添加..."
                    color: Theme.textMuted; fontSize: Theme.fontSizeXs
                    elideRight: true
                }
            }

            // 批量分组 / 插件动作横向列表
            Flickable {
                visible: barRoot.folderPickerOpen || barRoot.pluginPickerOpen
                Layout.fillWidth: true; Layout.fillHeight: true
                contentWidth: pickRow.implicitWidth; clip: true

                Row {
                    id: pickRow
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: 4

                    Repeater {
                        model: barRoot.folderPickerOpen ? LibraryController.flatFolders : []
                        delegate: MButton {
                            id: fpBtn
                            required property var modelData
                            text: fpBtn.modelData.name; compact: true
                            onClicked: {
                                OrganizeController.assignFolders(barRoot.selectedAssetIds, [fpBtn.modelData.id], "add")
                                barRoot.activeSubbar = ""
                            }
                        }
                    }

                    Repeater {
                        model: barRoot.pluginPickerOpen ? PluginController.multiSelectActions : []
                        delegate: MButton {
                            id: paBtn
                            required property var modelData
                            text: String(paBtn.modelData.title); compact: true
                            enabled: !PluginController.running
                            onClicked: {
                                PluginController.runAction(String(paBtn.modelData.pluginId), String(paBtn.modelData.id), barRoot.selectedAssetIds)
                                barRoot.activeSubbar = ""
                            }
                        }
                    }

                    MText {
                        visible: (barRoot.folderPickerOpen && LibraryController.flatFolders.length === 0)
                              || (barRoot.pluginPickerOpen && PluginController.multiSelectActions.length === 0)
                        text: barRoot.folderPickerOpen ? "暂无文件夹" : "暂无可用插件动作"
                        color: Theme.textMuted; fontSize: Theme.fontSizeXs
                    }
                }
            }

            MIconButton {
                iconText: "✕"; buttonSize: 20
                onClicked: barRoot.activeSubbar = ""
            }
        }
    }

    // 主胶囊操作条（GlassSurface 悬浮在常驻 Dock 正上方）
    Item {
        id: capsule
        anchors { bottom: parent.bottom; horizontalCenter: parent.horizontalCenter }
        implicitWidth: mainRow.implicitWidth + 24; implicitHeight: 42
        width: implicitWidth; height: implicitHeight

        GlassSurface {
            anchors.fill: parent
            backdropSource: barRoot.backdropSource
            throttleActive: barRoot.scrollThrottled
            tintColor: Theme.glassHud
            borderColor: Theme.accentRing
            cornerRadius: Theme.radiusInspector
            enableShadow: true
        }

        MouseArea {
            anchors.fill: parent
            acceptedButtons: Qt.AllButtons
            onWheel: (w) => { w.accepted = true }
        }

        RowLayout {
            id: mainRow
            anchors.centerIn: parent
            spacing: 8

            MPill { label: "已选 " + barRoot.count + " 项"; active: true }

            // 常规视图批量操作：星标 / 一图多分组 / 标签 / 软删除
            RowLayout {
                visible: !barRoot.inTrashView
                spacing: 4

                MStarRatingRow {
                    rating: 0
                    interactive: !LibraryController.readOnly
                    useGlyphText: true
                    glyphFontSize: Theme.fontSizeXs
                    buttonSize: 22
                    tooltipPrefix: "批量设为 "
                    tooltipSuffix: " 星"
                    onStarClicked: (stars) => OrganizeController.setRating(barRoot.selectedAssetIds, stars)
                }

                Rectangle { implicitWidth: 1; implicitHeight: 18; color: Theme.borderSubtle }

                MButton {
                    text: "加入分组"; compact: true; variant: "ghost"; active: barRoot.folderPickerOpen
                    enabled: !LibraryController.readOnly
                    onClicked: barRoot.toggleSubbar("folder")
                }
                MButton {
                    text: "批量标签"; compact: true; variant: "ghost"; active: barRoot.tagInputOpen
                    enabled: !LibraryController.readOnly
                    onClicked: barRoot.toggleSubbar("tag")
                }
                MButton {
                    text: AiMcpController.aiMetaRescanning ? "解析中..." : "解析参数"; compact: true; variant: "ghost"
                    enabled: !LibraryController.readOnly && !AiMcpController.aiMetaRescanning
                    onClicked: AiMcpController.rescanAiMetadata(barRoot.selectedAssetIds)
                }
                MButton {
                    visible: PluginController.multiSelectActions.length > 0 || PluginController.running
                    text: PluginController.running ? "插件运行中..." : "插件"; compact: true; variant: "ghost"; active: barRoot.pluginPickerOpen
                    enabled: !PluginController.running && PluginController.multiSelectActions.length > 0
                    onClicked: barRoot.toggleSubbar("plugin")
                }
                MButton {
                    visible: barRoot.count >= 2 && barRoot.count <= 4
                    text: "对比"; compact: true; variant: "ghost"
                    onClicked: barRoot.requestCompare(barRoot.selectedAssetIds)
                }
                MButton {
                    visible: barRoot.count >= 2
                    text: "合成叠放"; compact: true; variant: "ghost"
                    enabled: !LibraryController.readOnly
                    onClicked: {
                        AiMcpController.createStack(barRoot.selectedAssetIds)
                        barRoot.requestClearSelection()
                    }
                }
                MButton {
                    visible: barRoot.count >= 1
                    text: "打包参考包"; compact: true; variant: "ghost"
                    enabled: !LibraryController.readOnly
                    onClicked: {
                        AiMcpController.createReferencePackFromAssets(barRoot.selectedAssetIds)
                        barRoot.requestClearSelection()
                    }
                }
                MButton {
                    text: "批量导出"; compact: true; variant: "ghost"
                    onClicked: barRoot.requestBatchExport(barRoot.selectedAssetIds)
                }
                MButton {
                    text: LibraryController.libraryMode === "indexed" ? "从索引移除" : "移入回收站"
                    compact: true; variant: "danger"; enabled: !LibraryController.readOnly
                    onClicked: {
                        const ctxFid = LibraryController.activeSection === "folder" ? LibraryController.activeFolderId : ""
                        OrganizeController.requestRemoveAssets(
                            barRoot.selectedAssetIds,
                            LibraryController.libraryMode === "indexed" ? "index_only" : "trash",
                            ctxFid
                        )
                        barRoot.requestClearSelection()
                    }
                }
            }

            // 回收站专属操作：一键恢复 / 二次确认永久移除
            RowLayout {
                visible: barRoot.inTrashView
                spacing: 6

                MButton {
                    text: "恢复"; compact: true; variant: "primary"; enabled: !LibraryController.readOnly
                    onClicked: { OrganizeController.removeAssets(barRoot.selectedAssetIds, "restore"); barRoot.requestClearSelection() }
                }
                MButton {
                    text: "永久删除..."; compact: true; variant: "danger"; enabled: !LibraryController.readOnly
                    onClicked: barRoot.requestOpenTrashConfirm(barRoot.selectedAssetIds)
                }
            }

            Rectangle { implicitWidth: 1; implicitHeight: 18; color: Theme.borderSubtle }

            MButton { text: "全选"; compact: true; variant: "ghost"; onClicked: barRoot.requestSelectAll() }
            MIconButton { iconText: "✕"; tooltipText: "取消选择 (Esc)"; buttonSize: 22; onClicked: barRoot.requestClearSelection() }
        }
    }
}
