pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Dialogs
import QtQuick.Layouts
import MiaoPic

MModal {
    id: modalRoot

    property var selectedAssetIds: []
    property string magickPathInput: ""
    property int magickConcInput: 2
    property var pendingImportPreview: null
    property bool hasPendingPreview: false

    title: "插件管理"
    dialogWidth: 660

    headerActions: [
        Button {
            id: importTrigger
            implicitHeight: 28
            leftPadding: 10
            rightPadding: 8
            topPadding: 0
            bottomPadding: 0
            hoverEnabled: true
            focusPolicy: Qt.NoFocus
            enabled: !PluginController.importing
            onClicked: importMenuPopup.opened ? importMenuPopup.close() : importMenuPopup.open()

            background: Rectangle {
                radius: Theme.radiusSm
                color: importMenuPopup.opened
                    ? Theme.accentHover
                    : (importTrigger.hovered ? Theme.accentHover : Theme.accent)
            }

            contentItem: RowLayout {
                spacing: 5

                MIcon {
                    Layout.alignment: Qt.AlignVCenter
                    name: "import"
                    size: 13
                    color: Theme.textOnAccent
                }

                MText {
                    Layout.alignment: Qt.AlignVCenter
                    text: PluginController.importing ? "导入中..." : "导入插件"
                    color: Theme.textOnAccent
                    fontSize: Theme.fontSizeXs
                    fontWeight: Theme.weightEmphasis
                }

                MIcon {
                    Layout.alignment: Qt.AlignVCenter
                    name: "chevron-down"
                    size: 11
                    color: Theme.textOnAccent
                    rotation: importMenuPopup.opened ? 180 : 0
                    Behavior on rotation { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }
                }
            }

            Popup {
                id: importMenuPopup
                x: importTrigger.width - width
                y: importTrigger.height + 6
                width: 214
                padding: 4
                margins: 8
                modal: false
                focus: true
                popupType: Popup.Item
                closePolicy: Popup.CloseOnEscape | Popup.CloseOnPressOutsideParent

                background: GlassSurface {
                    enableBackdropBlur: false
                    tintColor: Theme.bgPopover
                    borderColor: Theme.borderHud
                    cornerRadius: Theme.radiusSm
                    enableShadow: true
                    enableHighlight: true
                }

                contentItem: ColumnLayout {
                    spacing: 2

                    Rectangle {
                        Layout.fillWidth: true
                        implicitHeight: 32
                        radius: Theme.radiusXs
                        color: pkgMouse.containsMouse ? Theme.bgHover : "transparent"

                        RowLayout {
                            anchors.fill: parent
                            anchors.leftMargin: 8
                            anchors.rightMargin: 8
                            spacing: 8

                            MIcon { name: "package"; size: 14; color: Theme.textSecondary }

                            MText {
                                Layout.fillWidth: true
                                text: "导入插件包 (.mplugin / .zip)..."
                                color: Theme.textBody
                                fontSize: Theme.fontSizeXs
                            }
                        }

                        MouseArea {
                            id: pkgMouse
                            anchors.fill: parent
                            hoverEnabled: true
                            cursorShape: Qt.PointingHandCursor
                            onClicked: {
                                importMenuPopup.close()
                                pluginArchivePicker.open()
                            }
                        }
                    }

                    Rectangle {
                        Layout.fillWidth: true
                        implicitHeight: 32
                        radius: Theme.radiusXs
                        color: dirMouse.containsMouse ? Theme.bgHover : "transparent"

                        RowLayout {
                            anchors.fill: parent
                            anchors.leftMargin: 8
                            anchors.rightMargin: 8
                            spacing: 8

                            MIcon { name: "folder-open"; size: 14; color: Theme.textSecondary }

                            MText {
                                Layout.fillWidth: true
                                text: "导入本地插件文件夹..."
                                color: Theme.textBody
                                fontSize: Theme.fontSizeXs
                            }
                        }

                        MouseArea {
                            id: dirMouse
                            anchors.fill: parent
                            hoverEnabled: true
                            cursorShape: Qt.PointingHandCursor
                            onClicked: {
                                importMenuPopup.close()
                                pluginFolderPicker.open()
                            }
                        }
                    }
                }
            }
        },
        MIconButton {
            iconName: "folder-open"
            tooltipText: "打开用户插件目录"
            buttonSize: 28
            iconSize: 15
            onClicked: PluginController.openUserPluginsDir()
        },
        MIconButton {
            iconName: "refresh"
            tooltipText: "刷新插件清单"
            buttonSize: 28
            iconSize: 15
            onClicked: PluginController.refreshPlugins()
        }
    ]

    function syncFromController(): void {
        PluginController.refreshPlugins()
        const st = PluginController.magickStatus
        magickPathInput = st && st.binPath ? String(st.binPath) : ""
        if (magickPathField.text !== magickPathInput) magickPathField.text = magickPathInput
        magickConcInput = st && st.maxConcurrency ? Number(st.maxConcurrency) : 2
    }

    function clearPendingPreview(): void {
        modalRoot.hasPendingPreview = false
        modalRoot.pendingImportPreview = null
    }

    Component.onCompleted: {
        if (open) syncFromController()
    }

    onOpenChanged: {
        if (open) {
            clearPendingPreview()
            syncFromController()
        } else {
            clearPendingPreview()
        }
    }

    Connections {
        target: PluginController
        function onPluginInspectCompleted(ok: bool, preview: var, error: string): void {
            if (ok) {
                modalRoot.pendingImportPreview = preview
                modalRoot.hasPendingPreview = true
            } else {
                modalRoot.clearPendingPreview()
            }
        }
        function onPluginImportCompleted(ok: bool, report: var, error: string): void {
            if (ok) {
                modalRoot.clearPendingPreview()
            }
        }
    }

    FileDialog {
        id: pluginArchivePicker
        title: "选择 MiaoPic 插件包或 manifest.json"
        nameFilters: ["MiaoPic 插件包 (*.mplugin *.zip manifest.json)", "所有文件 (*)"]
        onAccepted: {
            const p = PluginController.urlToLocalPath(selectedFile)
            if (p.length > 0) PluginController.inspectPluginSource(p)
        }
    }

    FolderDialog {
        id: pluginFolderPicker
        title: "选择包含 manifest.json 的插件文件夹"
        onAccepted: {
            const p = PluginController.urlToLocalPath(selectedFolder)
            if (p.length > 0) PluginController.inspectPluginSource(p)
        }
    }

    FileDialog {
        id: magickPicker
        title: "选择 ImageMagick (magick.exe)"
        nameFilters: ["ImageMagick (magick.exe magick)", "所有文件 (*)"]
        onAccepted: {
            const p = StudioController.urlToLocalPath(selectedFile)
            modalRoot.magickPathInput = p
            magickPathField.text = p
        }
    }

    Item {
        Layout.fillWidth: true
        implicitHeight: mainCol.implicitHeight

        ColumnLayout {
            id: mainCol
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: parent.top
            spacing: Theme.spacingMd

            // 导入前预检与权限确认卡片
            PluginImportPreviewCard {
                visible: modalRoot.hasPendingPreview
                previewData: modalRoot.pendingImportPreview ? modalRoot.pendingImportPreview : ({})
                busy: PluginController.importing
                onConfirmImport: (srcPath, overwrite) => PluginController.importPlugin(srcPath, overwrite)
                onCancelled: modalRoot.clearPendingPreview()
            }

            // 已安装插件列表（超长自动平滑滚动）
            Flickable {
                id: pluginFlick
                Layout.fillWidth: true
                Layout.preferredHeight: Math.min(340, pluginListCol.implicitHeight)
                contentWidth: width
                contentHeight: pluginListCol.implicitHeight
                clip: true
                boundsBehavior: Flickable.StopAtBounds

                ColumnLayout {
                    id: pluginListCol
                    width: pluginFlick.width
                    spacing: 8

                    Repeater {
                        model: PluginController.plugins
                        delegate: PluginCardItem {
                            id: cardDel
                            required property var modelData
                            pluginData: cardDel.modelData
                            selectedAssetIds: modalRoot.selectedAssetIds
                        }
                    }

                    MText {
                        visible: PluginController.plugins.length === 0
                        Layout.alignment: Qt.AlignHCenter
                        Layout.topMargin: 16
                        Layout.bottomMargin: 16
                        text: "暂无已发现插件，可点击右上角「导入插件」或直接拖入 .mplugin / 插件文件夹"
                        color: Theme.textMuted
                        fontSize: Theme.fontSizeXs
                    }
                }

                ScrollBar.vertical: MScrollBar {}
            }

            // 拖拽导入轻提示
            MText {
                Layout.fillWidth: true
                text: "支持直接拖入 .mplugin / .zip 插件包或含 manifest.json 的本地目录快速导入"
                color: Theme.textMuted
                fontSize: Theme.fontSizeXs
            }

            Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderDivider }

            // ImageMagick Tier 2 管理面板
            ColumnLayout {
                Layout.fillWidth: true
                spacing: 8

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 8

                    MText {
                        text: "ImageMagick 扩展解码引擎"
                        color: Theme.textEmphasis
                        fontSize: Theme.fontSizeMd
                        fontWeight: Theme.weightEmphasis
                    }

                    MPill {
                        readonly property bool avail: PluginController.magickStatus && PluginController.magickStatus.available === true
                        label: avail ? ("已就绪 · " + String(PluginController.magickStatus.source || "")) : "未检测到（内置解码正常）"
                        active: avail
                    }

                    Item { Layout.fillWidth: true }
                }

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 6

                    Rectangle {
                        Layout.fillWidth: true
                        implicitHeight: 30
                        radius: Theme.radiusSm
                        color: Theme.bgCanvas
                        border.width: 1
                        border.color: Theme.borderSubtle

                        TextInput {
                            id: magickPathField
                            anchors.fill: parent
                            anchors.leftMargin: 8
                            anchors.rightMargin: 8
                            verticalAlignment: TextInput.AlignVCenter
                            Binding {
                                target: magickPathField
                                property: "text"
                                value: modalRoot.magickPathInput
                                when: !magickPathField.activeFocus
                                restoreMode: Binding.RestoreNone
                            }
                            onTextEdited: modalRoot.magickPathInput = text
                            selectByMouse: true
                            color: Theme.textBody
                            selectionColor: Theme.textSelectionBg
                            selectedTextColor: Theme.textSelectionFg
                            font.family: Theme.monoFamily
                            font.pixelSize: Theme.fontSizeXs
                            font.variableAxes: Theme.fontAxesRegular
                            clip: true

                            MText {
                                anchors.verticalCenter: parent.verticalCenter
                                visible: modalRoot.magickPathInput.length === 0
                                text: "留空自动发现，或指定 magick.exe 绝对路径..."
                                color: Theme.textMuted
                                fontSize: Theme.fontSizeXs
                            }
                        }
                    }

                    MButton {
                        text: "浏览..."
                        compact: true
                        onClicked: magickPicker.open()
                    }
                }

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 6

                    MText {
                        text: "最大并发进程："
                        color: Theme.textSecondary
                        fontSize: Theme.fontSizeXs
                    }

                    Button {
                        id: concTrigger
                        implicitWidth: 68
                        implicitHeight: Theme.controlHeightSm
                        leftPadding: 10
                        rightPadding: 8
                        topPadding: 0
                        bottomPadding: 0
                        hoverEnabled: true
                        focusPolicy: Qt.NoFocus
                        onClicked: concPopup.opened ? concPopup.close() : concPopup.open()

                        background: Rectangle {
                            radius: Theme.radiusSm
                            color: concPopup.opened ? Theme.accentSoft : (concTrigger.hovered ? Theme.bgHover : Theme.bgChip)
                            border.width: 1
                            border.color: concPopup.opened ? Theme.accentRing : (concTrigger.hovered ? Theme.borderStrong : Theme.borderSubtle)
                        }

                        contentItem: RowLayout {
                            spacing: 4

                            MText {
                                Layout.fillWidth: true
                                Layout.alignment: Qt.AlignVCenter
                                text: String(modalRoot.magickConcInput)
                                color: concPopup.opened ? Theme.accentText : Theme.textPrimary
                                fontSize: Theme.fontSizeXs
                                fontWeight: Theme.weightEmphasis
                            }

                            MIcon {
                                Layout.alignment: Qt.AlignVCenter
                                name: "chevron-down"
                                size: 12
                                color: concPopup.opened ? Theme.accentText : Theme.textSecondary
                                rotation: concPopup.opened ? 180 : 0
                                Behavior on rotation { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }
                            }
                        }

                        Popup {
                            id: concPopup
                            x: 0
                            y: concTrigger.height + 4
                            width: Math.max(concTrigger.width, 84)
                            padding: 4
                            margins: 8
                            modal: false
                            focus: true
                            popupType: Popup.Item
                            closePolicy: Popup.CloseOnEscape | Popup.CloseOnPressOutsideParent

                            background: GlassSurface {
                                enableBackdropBlur: false
                                tintColor: Theme.bgPopover
                                borderColor: Theme.borderHud
                                cornerRadius: Theme.radiusSm
                                enableShadow: true
                                enableHighlight: true
                            }

                            contentItem: ColumnLayout {
                                spacing: 2

                                Repeater {
                                    model: [1, 2, 3, 4]
                                    delegate: Rectangle {
                                        id: optRow
                                        required property int modelData
                                        readonly property bool selected: modalRoot.magickConcInput === optRow.modelData

                                        Layout.fillWidth: true
                                        implicitHeight: 28
                                        radius: Theme.radiusXs
                                        color: optRow.selected
                                            ? Theme.accentSoft
                                            : (optMouse.containsMouse ? Theme.bgHover : "transparent")

                                        RowLayout {
                                            anchors.fill: parent
                                            anchors.leftMargin: 8
                                            anchors.rightMargin: 8
                                            spacing: 6

                                            MText {
                                                Layout.fillWidth: true
                                                text: String(optRow.modelData)
                                                color: optRow.selected ? Theme.accentText : Theme.textBody
                                                fontSize: Theme.fontSizeXs
                                                fontWeight: optRow.selected ? Theme.weightEmphasis : Theme.weightRegular
                                            }

                                            MIcon {
                                                visible: optRow.selected
                                                name: "check"
                                                size: 12
                                                color: Theme.accentText
                                            }
                                        }

                                        MouseArea {
                                            id: optMouse
                                            anchors.fill: parent
                                            hoverEnabled: true
                                            cursorShape: Qt.PointingHandCursor
                                            onClicked: {
                                                modalRoot.magickConcInput = optRow.modelData
                                                concPopup.close()
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }

                    Item { Layout.fillWidth: true }

                    MButton {
                        text: "应用并重新探测"
                        compact: true
                        variant: "primary"
                        enabled: !PluginController.running
                        onClicked: PluginController.configureMagick(modalRoot.magickPathInput, modalRoot.magickConcInput)
                    }
                }
            }
        }

        // 拖拽插件包/文件夹快速导入覆盖层
        DropArea {
            id: pluginDropArea
            anchors.fill: parent
            keys: ["text/uri-list"]
            onDropped: (drop) => {
                if (drop.hasUrls && drop.urls.length > 0) {
                    const p = PluginController.urlToLocalPath(drop.urls[0])
                    if (p.length > 0) PluginController.inspectPluginSource(p)
                }
            }
        }

        Rectangle {
            anchors.fill: parent
            visible: pluginDropArea.containsDrag
            radius: Theme.radiusMd
            color: Theme.accentSoft
            border.width: 2
            border.color: Theme.accent

            ColumnLayout {
                anchors.centerIn: parent
                spacing: 6

                MIcon {
                    Layout.alignment: Qt.AlignHCenter
                    name: "import"
                    size: 26
                    color: Theme.accentText
                }

                MText {
                    Layout.alignment: Qt.AlignHCenter
                    text: "松手预检并导入插件"
                    color: Theme.textPrimary
                    fontSize: Theme.fontSizeMd
                    fontWeight: Theme.weightEmphasis
                }
            }
        }
    }
}
