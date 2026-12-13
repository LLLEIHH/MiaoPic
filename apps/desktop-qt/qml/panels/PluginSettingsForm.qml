// PluginSettingsForm.qml — 插件声明式设置表单（boolean / select / string / secret / number）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Rectangle {
    id: formRoot

    property string pluginId: ""
    property var settingsSchema: []
    property var draftSettings: ({})
    property bool readOnly: LibraryController.readOnly

    signal draftValueChanged(string key, var value)
    signal saveRequested()

    implicitHeight: setCol.implicitHeight + 16
    radius: Theme.radiusSm
    antialiasing: true
    color: "transparent"
    border.width: 1
    border.color: Theme.isDark ? "#24FFFFFF" : "#1F0F172A"

    ColumnLayout {
        id: setCol
        anchors { left: parent.left; right: parent.right; top: parent.top; margins: 8 }
        spacing: 8

        Repeater {
            model: formRoot.settingsSchema
            delegate: RowLayout {
                id: sRow
                required property var modelData
                readonly property string sKey: String(sRow.modelData.key || "")
                readonly property string sType: String(sRow.modelData.type || "string")
                readonly property var sVal: formRoot.draftSettings[sRow.sKey]

                Layout.fillWidth: true
                spacing: 8

                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: 1
                    MText {
                        text: String(sRow.modelData.title || sRow.sKey)
                        color: Theme.textBody
                        fontSize: Theme.fontSizeXs
                        fontWeight: Theme.weightEmphasis
                    }
                    MText {
                        visible: String(sRow.modelData.description || "").length > 0
                        Layout.fillWidth: true
                        text: String(sRow.modelData.description || "")
                        color: Theme.textMuted
                        fontSize: Theme.fontSizeXs
                        elideRight: true
                    }
                }

                MButton {
                    visible: sRow.sType === "boolean"
                    text: Boolean(sRow.sVal) ? "已开启" : "已关闭"
                    compact: true
                    active: Boolean(sRow.sVal)
                    onClicked: formRoot.draftValueChanged(sRow.sKey, !Boolean(sRow.sVal))
                }

                MOptionChipsRow {
                    visible: sRow.sType === "select"
                    spacing: 4
                    model: sRow.modelData.options ? sRow.modelData.options : []
                    currentValue: String(sRow.sVal || "")
                    onSelected: (v) => formRoot.draftValueChanged(sRow.sKey, String(v))
                }

                MTextField {
                    id: settingField
                    visible: sRow.sType === "string" || sRow.sType === "secret" || sRow.sType === "number"
                    Layout.fillWidth: false
                    Layout.preferredWidth: sRow.sType === "number" ? 96 : 190
                    fieldHeight: 26
                    radius: Theme.radiusXs
                    bgColor: Theme.bgCanvas
                    focusBorderColor: Theme.accentRing
                    textColor: Theme.textBody
                    monospace: true
                    fontSize: Theme.fontSizeXs
                    secret: sRow.sType === "secret"
                    Binding {
                        target: settingField
                        property: "text"
                        value: sRow.sVal !== undefined && sRow.sVal !== null ? String(sRow.sVal) : ""
                        when: !settingField.inputFocused
                        restoreMode: Binding.RestoreNone
                    }
                    onEdited: (txt) => {
                        if (sRow.sType === "number") {
                            if (txt.trim().length > 0) {
                                const n = Number(txt)
                                if (!isNaN(n)) formRoot.draftValueChanged(sRow.sKey, n)
                            }
                        } else {
                            formRoot.draftValueChanged(sRow.sKey, txt)
                        }
                    }
                }
            }
        }

        RowLayout {
            Layout.fillWidth: true
            spacing: 6
            MText {
                Layout.fillWidth: true
                text: formRoot.readOnly ? "只读模式不可保存设置" : "设置将隔离保存至当前素材库"
                color: Theme.textMuted
                fontSize: Theme.fontSizeXs
            }
            MButton {
                text: "保存设置"
                compact: true
                variant: "primary"
                enabled: !formRoot.readOnly
                onClicked: formRoot.saveRequested()
            }
        }
    }
}
