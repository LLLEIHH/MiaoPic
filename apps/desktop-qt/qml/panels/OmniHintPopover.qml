pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: popoverRoot

    property Item backdropSource: null
    property bool scrollThrottled: false

    // 标记为 Omni-Bar 焦点安全区，避免点击提示项时触发窗口全局失焦收起
    property bool omniBarFocusContainer: true
    property string pendingText: ""
    property string fullQuery: ""

    signal hintChosen(string insertText)
    signal saveSmartFolderRequested(string queryText)
    signal requestImageFileSearch()
    signal requestClipboardImageSearch()

    readonly property var hints: SearchController.suggestHints(popoverRoot.pendingText)

    implicitHeight: popCol.implicitHeight + 16
    height: implicitHeight

    GlassSurface {
        anchors.fill: parent
        backdropSource: popoverRoot.backdropSource
        throttleActive: popoverRoot.scrollThrottled
        tintColor: Theme.glassPopover
        borderColor: Theme.borderHud
        cornerRadius: Theme.radiusSearch
        enableShadow: true
    }

    ColumnLayout {
        id: popCol
        anchors.fill: parent
        anchors.margins: 8
        spacing: 8

        // 快速色彩筛选条（点击即插入 C=<色名> 胶囊）
        ColumnLayout {
            Layout.fillWidth: true
            spacing: 4

            MText {
                text: "按颜色筛选"
                color: Theme.textMuted
                fontSize: Theme.fontSizeXs
                fontWeight: Theme.weightRegular
            }

            RowLayout {
                Layout.fillWidth: true
                spacing: 5

                Repeater {
                    model: SearchController.colorPresets
                    delegate: Rectangle {
                        id: swDot
                        required property var modelData
                        Layout.fillWidth: true
                        implicitHeight: 16
                        radius: 3
                        color: String(swDot.modelData.hex)
                        border.width: 1
                        border.color: swArea.containsMouse ? Theme.textPrimary : Theme.borderSubtle

                        MouseArea {
                            id: swArea
                            anchors.fill: parent
                            hoverEnabled: true
                            cursorShape: Qt.PointingHandCursor
                            onClicked: popoverRoot.hintChosen("C=" + String(swDot.modelData.name))
                        }
                    }
                }
            }
        }

        Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderDivider }

        // 上下文指令联想列表
        ColumnLayout {
            Layout.fillWidth: true
            spacing: 2

            Repeater {
                model: popoverRoot.hints
                delegate: Rectangle {
                    id: hRow
                    required property var modelData
                    readonly property string hex: hRow.modelData.colorHex ? String(hRow.modelData.colorHex) : ""

                    Layout.fillWidth: true
                    implicitHeight: 26
                    radius: Theme.radiusSm
                    color: hMouse.containsMouse ? Theme.bgHover : "transparent"

                    RowLayout {
                        anchors.fill: parent
                        anchors.leftMargin: 6
                        anchors.rightMargin: 6
                        spacing: 8

                        Rectangle {
                            visible: hRow.hex.length > 0
                            implicitWidth: 9
                            implicitHeight: 9
                            radius: 5
                            color: hRow.hex.length > 0 ? hRow.hex : "transparent"
                            border.width: 1
                            border.color: Theme.borderSubtle
                        }

                        MPill {
                            label: String(hRow.modelData.insertText)
                            prefix: String(hRow.modelData.badge || "")
                            active: false
                        }

                        MText {
                            Layout.fillWidth: true
                            text: String(hRow.modelData.desc || "")
                            color: Theme.textSecondary
                            fontSize: Theme.fontSizeXs
                            elideRight: true
                        }
                    }

                    MouseArea {
                        id: hMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: popoverRoot.hintChosen(String(hRow.modelData.insertText))
                    }
                }
            }
        }

        // 插件扩展检索字段快捷入口（来自已启用插件的 contributes.searchFields）
        ColumnLayout {
            Layout.fillWidth: true
            visible: PluginController.searchFields.length > 0
            spacing: 4

            Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderDivider }

            MText {
                text: "插件筛选条件"
                color: Theme.textMuted
                fontSize: Theme.fontSizeXs
                fontWeight: Theme.weightRegular
            }

            Flow {
                Layout.fillWidth: true
                spacing: 5

                Repeater {
                    model: PluginController.searchFields
                    delegate: Rectangle {
                        id: extSfChip
                        required property var modelData
                        readonly property string fk: String(extSfChip.modelData.fieldKey || "")
                        readonly property string defaultOp: (extSfChip.modelData.valueType === "number") ? "+" : "="

                        implicitWidth: extSfLbl.implicitWidth + 12
                        implicitHeight: 22
                        radius: Theme.radiusXs
                        color: extSfMouse.containsMouse ? Theme.accentSoft : Theme.bgChip
                        border.width: 1
                        border.color: extSfMouse.containsMouse ? Theme.accentRing : Theme.borderSubtle

                        MText {
                            id: extSfLbl
                            anchors.centerIn: parent
                            text: extSfChip.fk + extSfChip.defaultOp + " · " + String(extSfChip.modelData.label || "")
                            color: extSfMouse.containsMouse ? Theme.accentText : Theme.syntaxText
                            fontSize: Theme.fontSizeXs
                        }

                        MouseArea {
                            id: extSfMouse
                            anchors.fill: parent
                            hoverEnabled: true
                            cursorShape: Qt.PointingHandCursor
                            onClicked: popoverRoot.hintChosen(extSfChip.fk + extSfChip.defaultOp)
                        }
                    }
                }
            }
        }

        Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderDivider }

        // 底栏提示：空格提交胶囊 · ?回车视觉搜图 · 框内 Ctrl+V 粘贴图片搜图
        RowLayout {
            Layout.fillWidth: true
            spacing: 6

            MText {
                Layout.fillWidth: true
                text: "空格确认 · ?回车视觉搜图 · 框内 Ctrl+V 粘贴图片搜图"
                color: Theme.textMuted
                fontSize: Theme.fontSizeXs
                elideRight: true
            }

            MButton {
                visible: LibraryController.libraryOpen
                text: "以图搜图…"
                compact: true
                variant: "ghost"
                onClicked: popoverRoot.requestImageFileSearch()
            }

            MButton {
                visible: LibraryController.libraryOpen
                text: "粘贴图片搜图"
                compact: true
                variant: "ghost"
                onClicked: popoverRoot.requestClipboardImageSearch()
            }

            MButton {
                visible: popoverRoot.fullQuery.trim().length > 0
                    && !/(?:^|\s)[?？]/.test(popoverRoot.fullQuery)
                    && LibraryController.libraryOpen && !LibraryController.readOnly
                text: "✦ 存为智能文件夹"
                compact: true
                variant: "primary"
                onClicked: popoverRoot.saveSmartFolderRequested(popoverRoot.fullQuery)
            }
        }
    }
}
