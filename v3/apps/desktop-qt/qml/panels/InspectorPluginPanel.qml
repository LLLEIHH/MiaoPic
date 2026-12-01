pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: panelRoot

    property string assetId: ""
    property bool readOnly: false

    readonly property var actions: PluginController.inspectorActions
    readonly property var metaItems: PluginController.activeAssetMeta

    Layout.fillWidth: true
    spacing: 6

    RowLayout {
        Layout.fillWidth: true
        spacing: 6

        MText {
            Layout.fillWidth: true
            text: "插件扩展 · EXIF / AI 参数"
            color: Theme.textEmphasis
            fontSize: Theme.fontSizeXs
            fontWeight: Theme.weightEmphasis
        }

        MText {
            visible: PluginController.running
            text: "执行中..."
            color: Theme.accent
            fontSize: Theme.fontSizeXs
        }
    }

    // 检查器快捷插件动作按钮（如「解析 EXIF / AI 参数」）
    Flow {
        Layout.fillWidth: true
        spacing: 6
        visible: panelRoot.actions.length > 0

        Repeater {
            model: panelRoot.actions
            delegate: MButton {
                id: actBtn
                required property var modelData
                text: String(actBtn.modelData.title)
                compact: true
                enabled: panelRoot.assetId.length > 0 && !PluginController.running && !panelRoot.readOnly
                onClicked: PluginController.runAction(
                    String(actBtn.modelData.pluginId),
                    String(actBtn.modelData.id),
                    [panelRoot.assetId]
                )
            }
        }
    }

    // 声明式 EXIF / AI 扩展元数据展示区（支持点选复制）
    Rectangle {
        Layout.fillWidth: true
        visible: panelRoot.metaItems.length > 0
        implicitHeight: metaCol.implicitHeight + 14
        radius: Theme.radiusSm
        color: Theme.bgCanvas
        border.width: 1
        border.color: Theme.borderDivider

        ColumnLayout {
            id: metaCol
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: parent.top
            anchors.margins: 7
            spacing: 6

            Repeater {
                model: panelRoot.metaItems
                delegate: ColumnLayout {
                    id: mRow
                    required property var modelData
                    readonly property string mKey: String(mRow.modelData.metaKey || "")
                    readonly property string mVal: String(mRow.modelData.metaValue || "")
                    readonly property bool longField: mKey === "ai.prompt" || mKey === "ai.negative_prompt" || mVal.length > 48
                    Layout.fillWidth: true
                    spacing: 2

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: 6

                        MText {
                            Layout.fillWidth: mRow.longField
                            Layout.preferredWidth: mRow.longField ? -1 : 74
                            text: String(mRow.modelData.label || mRow.mKey)
                            color: Theme.textSecondary
                            fontSize: Theme.fontSizeXs
                        }

                        MIconButton {
                            visible: mRow.longField
                            iconText: "⧉"
                            tooltipText: "复制此字段"
                            buttonSize: 18
                            onClicked: OrganizeController.copyTextToClipboard(mRow.mVal, String(mRow.modelData.label || mRow.mKey))
                        }

                        TextEdit {
                            visible: !mRow.longField
                            Layout.fillWidth: true
                            readOnly: true
                            selectByMouse: true
                            text: mRow.mVal
                            color: Theme.textBody
                            selectionColor: Theme.textSelectionBg
                            selectedTextColor: Theme.textSelectionFg
                            font.family: Theme.monoFamily
                            font.pixelSize: Theme.fontSizeXs
                            font.variableAxes: Theme.fontAxesRegular
                            clip: true
                        }
                    }

                    TextEdit {
                        visible: mRow.longField
                        Layout.fillWidth: true
                        readOnly: true
                        selectByMouse: true
                        wrapMode: TextEdit.Wrap
                        text: mRow.mVal
                        color: Theme.textBody
                        selectionColor: Theme.textSelectionBg
                        selectedTextColor: Theme.textSelectionFg
                        font.family: Theme.monoFamily
                        font.pixelSize: Theme.fontSizeXs
                        font.variableAxes: Theme.fontAxesRegular
                    }
                }
            }
        }
    }

    MText {
        visible: panelRoot.metaItems.length === 0 && panelRoot.assetId.length > 0
        text: "尚未解析扩展参数，点击上方动作即可在隔离进程中提取"
        color: Theme.textMuted
        fontSize: Theme.fontSizeXs
    }
}
