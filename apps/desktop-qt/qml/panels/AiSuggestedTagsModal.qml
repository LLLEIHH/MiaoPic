// AiSuggestedTagsModal.qml — E3: 受控词表策略开关与建议新标签审核池（采纳 / 映射 / 忽略）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import MiaoPic

MModal {
    id: tagsModal

    title: "AI 建议新标签审核池"
    dialogWidth: 720
    open: AiMcpController.suggestedTagsModalOpen

    property string mappingRowId: ""
    property string tagSearchFilter: ""

    function filteredLibraryTags(): var {
        const all = LibraryController.tags || []
        const kw = tagsModal.tagSearchFilter.trim().toLowerCase()
        if (kw.length === 0) return all.slice(0, 40)
        const out = []
        for (let i = 0; i < all.length; ++i) {
            const t = all[i]
            if (String(t.name || "").toLowerCase().indexOf(kw) >= 0) {
                out.push(t)
                if (out.length >= 40) break
            }
        }
        return out
    }

    onClosed: {
        tagsModal.mappingRowId = ""
        AiMcpController.setSuggestedTagsModalOpen(false)
    }

    // 顶部：单库受控词表策略开关
    MSettingsRow {
        Layout.fillWidth: true
        title: "受控词表防污染护栏"
        description: AiMcpController.allowAiFreeTags
            ? "当前允许 AI 自由创建新标签（可能产生同义重复标签）"
            : "严格受控（推荐）：AI 未命中现有词表的新标签一律拦截至此审核，绝不污染正式标签库"

        MButton {
            text: AiMcpController.allowAiFreeTags ? "自由建标：开" : "严格受控：开"
            variant: AiMcpController.allowAiFreeTags ? "default" : "primary"
            compact: true
            enabled: !LibraryController.readOnly && LibraryController.libraryOpen
            onClicked: AiMcpController.setAllowAiFreeTags(!AiMcpController.allowAiFreeTags)
        }
    }

    RowLayout {
        Layout.fillWidth: true
        spacing: 8
        MText {
            Layout.fillWidth: true
            text: "待审候选标签：" + AiMcpController.suggestedTags.length + " 项（按 AI 命中频次排序）"
            color: Theme.textSecondary
            fontSize: Theme.fontSizeXs
        }
        MButton {
            text: "刷新"
            compact: true
            onClicked: AiMcpController.refreshSuggestedTags("pending")
        }
    }

    // 空状态
    Rectangle {
        Layout.fillWidth: true
        Layout.preferredHeight: 130
        visible: AiMcpController.suggestedTags.length === 0
        radius: Theme.radiusSm
        color: Theme.bgSurfaceSubtle
        border.width: 1
        border.color: Theme.borderSubtle

        MText {
            anchors.centerIn: parent
            text: "暂无被受控词表拦截的待审新标签"
            color: Theme.textMuted
            fontSize: Theme.fontSizeSm
        }
    }

    // 候选新标签列表
    ListView {
        id: sugList
        visible: AiMcpController.suggestedTags.length > 0
        Layout.fillWidth: true
        Layout.preferredHeight: 370
        spacing: 8
        clip: true
        boundsBehavior: Flickable.StopAtBounds
        ScrollBar.vertical: MScrollBar {}
        model: AiMcpController.suggestedTags

        delegate: Rectangle {
            id: sugRow
            required property var modelData
            readonly property string rowId: String(sugRow.modelData.id || "")
            readonly property bool mappingExpanded: tagsModal.mappingRowId === sugRow.rowId
            readonly property int assetCnt: Array.isArray(sugRow.modelData.assetIds) ? sugRow.modelData.assetIds.length : 0

            width: Math.max(0, sugList.width - 10)
            height: rowCol.implicitHeight + 16
            radius: Theme.radiusSm
            color: Theme.bgCard
            border.width: 1
            border.color: sugRow.mappingExpanded ? Theme.accent : Theme.borderSubtle

            ColumnLayout {
                id: rowCol
                anchors { left: parent.left; right: parent.right; top: parent.top; margins: 8 }
                spacing: 8

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 8

                    ColumnLayout {
                        Layout.fillWidth: true
                        spacing: 2
                        MText {
                            Layout.fillWidth: true
                            text: String(sugRow.modelData.suggestedName || "")
                            color: Theme.textEmphasis
                            fontSize: Theme.fontSizeSm
                            fontWeight: Theme.weightEmphasis
                            elideRight: true
                        }
                        MText {
                            Layout.fillWidth: true
                            text: "命中 " + Number(sugRow.modelData.hitCount || 1) + " 次 · 关联 " + sugRow.assetCnt + " 项素材"
                                + (String(sugRow.modelData.groupHint || "").length > 0 ? (" · 建议分组：" + String(sugRow.modelData.groupHint)) : "")
                            color: Theme.textMuted
                            fontSize: Theme.fontSizeXs
                            elideRight: true
                        }
                    }

                    MButton {
                        text: "采纳为正式标签"
                        variant: "primary"
                        compact: true
                        enabled: !LibraryController.readOnly
                        onClicked: AiMcpController.acceptSuggestedTag(sugRow.rowId)
                    }
                    MButton {
                        text: sugRow.mappingExpanded ? "收起映射" : "映射到已有"
                        compact: true
                        enabled: !LibraryController.readOnly
                        onClicked: {
                            tagsModal.tagSearchFilter = ""
                            tagsModal.mappingRowId = sugRow.mappingExpanded ? "" : sugRow.rowId
                        }
                    }
                    MButton {
                        text: "忽略"
                        compact: true
                        enabled: !LibraryController.readOnly
                        onClicked: AiMcpController.ignoreSuggestedTag(sugRow.rowId)
                    }
                }

                // 展开区：选择已有正式标签进行同义词映射（自动记入单库别名表）
                ColumnLayout {
                    visible: sugRow.mappingExpanded
                    Layout.fillWidth: true
                    spacing: 6

                    MTextField {
                        Layout.fillWidth: true
                        placeholder: "筛选已有正式标签并点击映射（自动记入同义词别名表）..."
                        text: tagsModal.tagSearchFilter
                        onTextChanged: tagsModal.tagSearchFilter = text
                    }

                    Flow {
                        Layout.fillWidth: true
                        spacing: 6
                        Repeater {
                            model: sugRow.mappingExpanded ? tagsModal.filteredLibraryTags() : []
                            delegate: MPill {
                                id: targetTagPill
                                required property var modelData
                                label: String(targetTagPill.modelData.name || "") + " (" + Number(targetTagPill.modelData.assetCount || 0) + ")"
                                active: false
                                onClicked: {
                                    tagsModal.mappingRowId = ""
                                    AiMcpController.mapSuggestedTag(sugRow.rowId, String(targetTagPill.modelData.id))
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
