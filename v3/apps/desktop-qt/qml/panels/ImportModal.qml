pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Dialogs
import QtQuick.Layouts
import MiaoPic

MModal {
    id: importModal

    property string manualEaglePath: ""
    property string manualLibraryDir: ""

    title: "素材库与批量导入（Step 1.2）"
    dialogWidth: 520

    FolderDialog {
        id: eagleFolderDialog
        title: "选择 Eagle 素材库目录（*.library）"
        onAccepted: {
            const path = LibraryController.urlToLocalPath(eagleFolderDialog.selectedFolder)
            importModal.manualEaglePath = path
            ImportController.importEagleLibrary(path)
            importModal.closed()
        }
    }

    FolderDialog {
        id: importDirDialog
        title: "选择要批量导入的素材文件夹"
        onAccepted: {
            ImportController.importPaths([LibraryController.urlToLocalPath(importDirDialog.selectedFolder)])
            importModal.closed()
        }
    }

    FileDialog {
        id: importFilesDialog
        title: "选择要导入的图片 / HDR / RAW / PSD 文件"
        fileMode: FileDialog.OpenFiles
        nameFilters: [
            "全部支持图像与 HDR/RAW (*.png *.jpg *.jpeg *.uhdr *.webp *.gif *.bmp *.tiff *.tif *.svg *.psd *.exr *.hdr *.pic *.rgbe *.jxr *.wdp *.hdp *.avif *.heic *.heif *.hif *.jxl *.dng *.cr2 *.cr3 *.nef *.nrw *.arw *.raf *.orf *.rw2 *.pef *.srw *.3fr *.iiq *.raw)",
            "HDR 与相机 RAW (*.exr *.hdr *.pic *.rgbe *.jxr *.wdp *.hdp *.avif *.heic *.heif *.hif *.jxl *.uhdr *.tif *.tiff *.png *.dng *.cr2 *.cr3 *.nef *.arw *.raf *.orf *.rw2 *.pef *.raw)",
            "所有文件 (*)"
        ]
        onAccepted: {
            ImportController.importUrls(importFilesDialog.selectedFiles)
            importModal.closed()
        }
    }

    FolderDialog {
        id: switchLibDialog
        title: "选择或新建 MiaoPic 素材库目录"
        onAccepted: {
            const dir = LibraryController.urlToLocalPath(switchLibDialog.selectedFolder)
            importModal.manualLibraryDir = dir
            LibraryController.openLibraryDir(dir)
            importModal.closed()
        }
    }

    // 1. 当前素材库状态与切换
    MText {
        text: "当前素材库"
        color: Theme.textEmphasis
        fontSize: Theme.fontSizeXs
        fontWeight: Theme.weightEmphasis
    }

    Rectangle {
        Layout.fillWidth: true
        implicitHeight: libRow.implicitHeight + 14
        radius: Theme.radiusSm
        color: Theme.bgElevated
        border.width: 1
        border.color: Theme.borderSubtle

        RowLayout {
            id: libRow
            anchors.fill: parent
            anchors.margins: 7
            spacing: 8

            ColumnLayout {
                Layout.fillWidth: true
                spacing: 2

                MText {
                    Layout.fillWidth: true
                    text: LibraryController.libraryName + (LibraryController.readOnly ? "（只读）" : "")
                    color: Theme.textPrimary
                    fontSize: Theme.fontSizeMd
                    fontWeight: Theme.weightEmphasis
                    elideRight: true
                }

                MText {
                    Layout.fillWidth: true
                    text: LibraryController.currentDbPath
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    elideRight: true
                }
            }

            MButton {
                text: "切换 / 新建库..."
                compact: true
                onClicked: switchLibDialog.open()
            }
        }
    }

    Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderDivider }

    // 2. Eagle 索引导入
    MText {
        text: "导入 Eagle 素材库（索引模式，不复制原文件）"
        color: Theme.textEmphasis
        fontSize: Theme.fontSizeXs
        fontWeight: Theme.weightEmphasis
    }

    RowLayout {
        Layout.fillWidth: true
        spacing: 8

        Rectangle {
            Layout.fillWidth: true
            implicitHeight: Theme.controlHeight
            radius: Theme.radiusSm
            color: Theme.bgElevated
            border.width: 1
            border.color: eagleInput.activeFocus ? Theme.accent : Theme.borderSubtle

            TextInput {
                id: eagleInput
                anchors.fill: parent
                anchors.leftMargin: 8
                anchors.rightMargin: 8
                verticalAlignment: TextInput.AlignVCenter
                selectByMouse: true
                color: Theme.textBody
                selectionColor: Theme.textSelectionBg
                selectedTextColor: Theme.textSelectionFg
                font.family: Theme.monoFamily
                font.pixelSize: Theme.fontSizeXs
                font.variableAxes: Theme.fontAxesRegular
                text: importModal.manualEaglePath
                clip: true
                onTextEdited: importModal.manualEaglePath = text

                MText {
                    anchors.verticalCenter: parent.verticalCenter
                    visible: eagleInput.text.length === 0
                    text: "输入或选择 *.library 路径，例如 D:\\工作\\...\\嘉佩雅集.library"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                }
            }
        }

        MButton {
            text: "浏览..."
            compact: true
            enabled: !LibraryController.readOnly && !ImportController.importing
            onClicked: eagleFolderDialog.open()
        }

        MButton {
            text: "导入"
            compact: true
            variant: "primary"
            enabled: !LibraryController.readOnly && !ImportController.importing && importModal.manualEaglePath.trim().length > 0
            onClicked: {
                ImportController.importEagleLibrary(importModal.manualEaglePath)
                importModal.closed()
            }
        }
    }

    Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderDivider }

    // 3. 通用文件 / 文件夹双模式批量导入
    RowLayout {
        Layout.fillWidth: true
        spacing: 8

        MText {
            text: "通用导入模式"
            color: Theme.textEmphasis
            fontSize: Theme.fontSizeXs
            fontWeight: Theme.weightEmphasis
        }

        Item { Layout.fillWidth: true }

        MButton {
            text: "托管复制 (Managed)"
            compact: true
            active: ImportController.importMode === "managed"
            onClicked: ImportController.importMode = "managed"
        }

        MButton {
            text: "本地索引 (Indexed)"
            compact: true
            active: ImportController.importMode === "indexed"
            onClicked: ImportController.importMode = "indexed"
        }
    }

    RowLayout {
        Layout.fillWidth: true
        spacing: 8

        MButton {
            Layout.fillWidth: true
            text: "选择文件导入..."
            compact: true
            enabled: !LibraryController.readOnly && !ImportController.importing
            onClicked: importFilesDialog.open()
        }

        MButton {
            Layout.fillWidth: true
            text: "选择文件夹导入..."
            compact: true
            enabled: !LibraryController.readOnly && !ImportController.importing
            onClicked: importDirDialog.open()
        }

        MButton {
            Layout.fillWidth: true
            text: "剪贴板粘贴 (Ctrl+V)"
            compact: true
            enabled: !LibraryController.readOnly && !ImportController.importing
            onClicked: {
                ImportController.pasteFromClipboard()
                importModal.closed()
            }
        }
    }

    MText {
        Layout.fillWidth: true
        text: "提示：也可以直接将图片或文件夹从资源管理器拖拽到主画廊区域松开导入。"
        color: Theme.textMuted
        fontSize: Theme.fontSizeXs
        wrap: true
        maxLines: 0
    }
}
