pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: barRoot

    property Item backdropSource: null
    property var selectedAssetIds: []
    property bool inTrashView: LibraryController.activeSection === "trash"

    signal requestClearSelection()
    signal requestSelectAll()
    signal requestOpenTrashConfirm(var assetIds)
    signal requestCompare(var assetIds)
    signal requestBatchExport(var assetIds)

    property bool folderPickerOpen: false
    property bool tagInputOpen: false
    property bool pluginPickerOpen: false

    readonly property int count: selectedAssetIds ? selectedAssetIds.length : 0
    readonly property bool shouldShow: (barRoot.inTrashView && barRoot.count >= 1) || barRoot.count >= 2

    onShouldShowChanged: {
        if (!barRoot.shouldShow) {
            barRoot.folderPickerOpen = false
            barRoot.tagInputOpen = false
            barRoot.pluginPickerOpen = false
        }
    }

    visible: shouldShow
    implicitWidth: Math.max(capsule.implicitWidth, 420)
    implicitHeight: capsule.implicitHeight + (folderPickerOpen || tagInputOpen || pluginPickerOpen ? 46 : 0)

    // 辅助弹出条：快速选择分组（一图多分组）/ 批量打标 / Sidecar 插件批量动作
    Item {
        visible: barRoot.folderPickerOpen || barRoot.tagInputOpen || barRoot.pluginPickerOpen
        anchors.bottom: capsule.top
        anchors.bottomMargin: 6
        anchors.horizontalCenter: parent.horizontalCenter
        width: Math.min(540, Math.max(340, popoverRow.implicitWidth + 20))
        height: 36

        GlassSurface {
            anchors.fill: parent
            backdropSource: barRoot.backdropSource
            tintColor: Theme.glassPopover
            borderColor: Theme.borderHud
            cornerRadius: Theme.radiusSearch
            enableShadow: true
        }

        RowLayout {
            id: popoverRow
            anchors.fill: parent
            anchors.leftMargin: 10
            anchors.rightMargin: 10
            spacing: 6

            // 批量加标签输入
            TextInput {
                id: batchTagInput
                visible: barRoot.tagInputOpen
                Layout.fillWidth: true
                Layout.alignment: Qt.AlignVCenter
                selectByMouse: true
                color: Theme.textBody
                selectionColor: Theme.textSelectionBg
                selectedTextColor: Theme.textSelectionFg
                font.family: Theme.fontFamily
                font.pixelSize: Theme.fontSizeXs
                font.variableAxes: Theme.fontAxesRegular
                clip: true
                onAccepted: {
                    const names = text.split(/[,，]/).map((s) => s.trim()).filter((s) => s.length > 0)
                    if (names.length > 0) {
                        OrganizeController.addTags(barRoot.selectedAssetIds, names)
                    }
                    text = ""
                    barRoot.tagInputOpen = false
                }

                MText {
                    anchors.verticalCenter: parent.verticalCenter
                    visible: batchTagInput.text.length === 0
                    text: "输入多个标签（逗号分隔）按 Enter 批量添加..."
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                }
            }

            // 批量分组列表（点击即 add 一图多分组）
            Flickable {
                visible: barRoot.folderPickerOpen
                Layout.fillWidth: true
                Layout.fillHeight: true
                contentWidth: folderPickRow.implicitWidth
                clip: true

                Row {
                    id: folderPickRow
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: 4

                    Repeater {
                        model: barRoot.folderPickerOpen ? LibraryController.flatFolders : []
                        delegate: MButton {
                            id: fpBtn
                            required property var modelData
                            text: fpBtn.modelData.name
                            compact: true
                            onClicked: {
                                OrganizeController.assignFolders(barRoot.selectedAssetIds, [fpBtn.modelData.id], "add")
                                barRoot.folderPickerOpen = false
                            }
                        }
                    }

                    MText {
                        visible: LibraryController.flatFolders.length === 0
                        text: "暂无文件夹，请先在左栏新建"
                        color: Theme.textMuted
                        fontSize: Theme.fontSizeXs
                    }
                }
            }

            // Sidecar 插件多选动作列表
            Flickable {
                visible: barRoot.pluginPickerOpen
                Layout.fillWidth: true
                Layout.fillHeight: true
                contentWidth: pluginPickRow.implicitWidth
                clip: true

                Row {
                    id: pluginPickRow
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: 4

                    Repeater {
                        model: barRoot.pluginPickerOpen ? PluginController.multiSelectActions : []
                        delegate: MButton {
                            id: paBtn
                            required property var modelData
                            text: String(paBtn.modelData.title)
                            compact: true
                            enabled: !PluginController.running
                            onClicked: {
                                PluginController.runAction(
                                    String(paBtn.modelData.pluginId),
                                    String(paBtn.modelData.id),
                                    barRoot.selectedAssetIds
                                )
                                barRoot.pluginPickerOpen = false
                            }
                        }
                    }

                    MText {
                        visible: PluginController.multiSelectActions.length === 0
                        text: "暂无可用的多选插件动作"
                        color: Theme.textMuted
                        fontSize: Theme.fontSizeXs
                    }
                }
            }

            MIconButton {
                iconText: "✕"
                buttonSize: 20
                onClicked: {
                    barRoot.folderPickerOpen = false
                    barRoot.tagInputOpen = false
                    barRoot.pluginPickerOpen = false
                }
            }
        }
    }

    // 主胶囊操作条（GlassSurface 悬浮在常驻 Dock 正上方）
    Item {
        id: capsule
        anchors.bottom: parent.bottom
        anchors.horizontalCenter: parent.horizontalCenter
        implicitWidth: mainRow.implicitWidth + 24
        implicitHeight: 42
        width: implicitWidth
        height: implicitHeight

        GlassSurface {
            anchors.fill: parent
            backdropSource: barRoot.backdropSource
            tintColor: Theme.glassHud
            borderColor: Theme.accentRing
            cornerRadius: Theme.radiusInspector
            enableShadow: true
        }

        RowLayout {
            id: mainRow
            anchors.centerIn: parent
            spacing: 8

            MPill {
                label: "已选 " + barRoot.count + " 项"
                active: true
            }

            // 常规视图批量操作：星标 / 一图多分组 / 标签 / 软删除
            RowLayout {
                visible: !barRoot.inTrashView
                spacing: 4

                Repeater {
                    model: 5
                    delegate: MIconButton {
                        id: bStar
                        required property int index
                        iconText: "★"
                        tooltipText: "批量设为 " + (index + 1) + " 星"
                        buttonSize: 22
                        enabled: !LibraryController.readOnly
                        onClicked: OrganizeController.setRating(barRoot.selectedAssetIds, index + 1)
                        contentItem: MText {
                            text: "★"
                            color: bStar.hovered ? Theme.starActive : Theme.textMuted
                            fontSize: Theme.fontSizeXs
                            horizontalAlignment: Qt.AlignHCenter
                            verticalAlignment: Qt.AlignVCenter
                        }
                    }
                }

                Rectangle { implicitWidth: 1; implicitHeight: 18; color: Theme.borderSubtle }

                MButton {
                    text: "加入分组"
                    compact: true
                    active: barRoot.folderPickerOpen
                    enabled: !LibraryController.readOnly
                    onClicked: {
                        barRoot.tagInputOpen = false
                        barRoot.pluginPickerOpen = false
                        barRoot.folderPickerOpen = !barRoot.folderPickerOpen
                    }
                }

                MButton {
                    text: "批量标签"
                    compact: true
                    active: barRoot.tagInputOpen
                    enabled: !LibraryController.readOnly
                    onClicked: {
                        barRoot.folderPickerOpen = false
                        barRoot.pluginPickerOpen = false
                        barRoot.tagInputOpen = !barRoot.tagInputOpen
                        if (barRoot.tagInputOpen) batchTagInput.forceActiveFocus()
                    }
                }

                MButton {
                    text: PluginController.running ? "插件运行中..." : "插件"
                    compact: true
                    active: barRoot.pluginPickerOpen
                    enabled: !PluginController.running && PluginController.multiSelectActions.length > 0
                    onClicked: {
                        barRoot.folderPickerOpen = false
                        barRoot.tagInputOpen = false
                        barRoot.pluginPickerOpen = !barRoot.pluginPickerOpen
                    }
                }

                MButton {
                    visible: barRoot.count >= 2 && barRoot.count <= 4
                    text: "卷帘对比"
                    compact: true
                    onClicked: barRoot.requestCompare(barRoot.selectedAssetIds)
                }

                MButton {
                    text: "转码导出"
                    compact: true
                    onClicked: barRoot.requestBatchExport(barRoot.selectedAssetIds)
                }

                MButton {
                    text: LibraryController.libraryMode === "indexed" ? "从索引移除" : "移入回收站"
                    compact: true
                    variant: "danger"
                    enabled: !LibraryController.readOnly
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
                    text: "一键恢复"
                    compact: true
                    variant: "primary"
                    enabled: !LibraryController.readOnly
                    onClicked: {
                        OrganizeController.removeAssets(barRoot.selectedAssetIds, "restore")
                        barRoot.requestClearSelection()
                    }
                }

                MButton {
                    text: "永久移除..."
                    compact: true
                    variant: "danger"
                    enabled: !LibraryController.readOnly
                    onClicked: barRoot.requestOpenTrashConfirm(barRoot.selectedAssetIds)
                }
            }

            Rectangle { implicitWidth: 1; implicitHeight: 18; color: Theme.borderSubtle }

            MButton {
                text: "全选"
                compact: true
                variant: "ghost"
                onClicked: barRoot.requestSelectAll()
            }

            MIconButton {
                iconText: "✕"
                tooltipText: "取消选择 (Esc)"
                buttonSize: 22
                onClicked: barRoot.requestClearSelection()
            }
        }
    }
}
