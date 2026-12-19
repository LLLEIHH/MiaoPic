pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Dialogs
import QtQuick.Layouts
import MiaoPic

MModal {
    id: importModal

    property string manualEaglePath: ""
    property string manualLibraryDir: ""

    title: "导入素材"
    dialogWidth: 520

    onOpenChanged: if (!open) { manualEaglePath = ""; eagleInput.text = "" }

    FolderDialog {
        id: eagleFolderDialog
        title: "选择 Eagle 素材库 (*.library)"
        onAccepted: {
            const path = LibraryController.urlToLocalPath(eagleFolderDialog.selectedFolder)
            importModal.manualEaglePath = path
            eagleInput.text = path
            ImportController.importEagleLibrary(path)
            importModal.closed()
        }
    }

    FolderDialog {
        id: importDirDialog
        title: "选择要导入的文件夹"
        onAccepted: { ImportController.importPaths([LibraryController.urlToLocalPath(importDirDialog.selectedFolder)]); importModal.closed() }
    }

    FileDialog {
        id: importFilesDialog
        title: "选择要导入的文件"
        fileMode: FileDialog.OpenFiles
        nameFilters: [
            "全部支持图像与设计/工程格式 (*.png *.apng *.jpg *.jpeg *.uhdr *.webp *.gif *.bmp *.ico *.qoi *.tiff *.tif *.svg *.psd *.psb *.pdf *.ai *.eps *.sketch *.fig *.afdesign *.afphoto *.afpub *.blend *.c4d *.kra *.ora *.exr *.hdr *.pic *.rgbe *.jxr *.wdp *.hdp *.avif *.heic *.heif *.hif *.jxl *.dng *.cr2 *.cr3 *.nef *.nrw *.arw *.raf *.orf *.rw2 *.pef *.srw *.3fr *.iiq *.raw)",
            "设计矢量与工程包 (*.psd *.psb *.pdf *.ai *.eps *.svg *.sketch *.fig *.afdesign *.afphoto *.afpub *.blend *.c4d *.kra *.ora)",
            "HDR 与相机 RAW (*.exr *.hdr *.pic *.rgbe *.jxr *.wdp *.hdp *.avif *.heic *.heif *.hif *.jxl *.uhdr *.tif *.tiff *.png *.dng *.cr2 *.cr3 *.nef *.arw *.raf *.orf *.rw2 *.pef *.raw)",
            "所有文件 (*)"
        ]
        onAccepted: { ImportController.importUrls(importFilesDialog.selectedFiles); importModal.closed() }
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

    MText { text: "当前素材库"; color: Theme.textEmphasis; fontSize: Theme.fontSizeXs; fontWeight: Theme.weightEmphasis }

    MSettingsRow {
        surfaceCard: true
        showDivider: false
        cardColor: Theme.bgSurfaceSubtle
        title: LibraryController.libraryName + (LibraryController.readOnly ? "（只读）" : "")
        titleColor: Theme.textPrimary
        titleBold: true
        description: LibraryController.currentDbPath
        MButton { text: "切换 / 新建库..."; compact: true; onClicked: switchLibDialog.open() }
    }

    Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderDivider }

    MText { text: "导入 Eagle 库（不复制原文件）"; color: Theme.textEmphasis; fontSize: Theme.fontSizeXs; fontWeight: Theme.weightEmphasis }

    RowLayout {
        Layout.fillWidth: true; spacing: 8

        MTextField {
            id: eagleInput
            monospace: true
            fontSize: Theme.fontSizeXs
            textColor: Theme.textBody
            placeholder: "输入或选择 .library 文件夹路径"
            onEdited: (txt) => importModal.manualEaglePath = txt
            Binding { target: eagleInput; property: "text"; value: importModal.manualEaglePath; when: !eagleInput.inputFocused; restoreMode: Binding.RestoreNone }
        }
        MButton { text: "浏览..."; compact: true; enabled: !LibraryController.readOnly && !ImportController.importing; onClicked: eagleFolderDialog.open() }
        MButton {
            text: "导入"; compact: true; variant: "primary"
            enabled: !LibraryController.readOnly && !ImportController.importing && importModal.manualEaglePath.trim().length > 0
            onClicked: { ImportController.importEagleLibrary(importModal.manualEaglePath); importModal.closed() }
        }
    }

    Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderDivider }

    RowLayout {
        Layout.fillWidth: true; spacing: 8
        MText { text: "导入方式"; color: Theme.textEmphasis; fontSize: Theme.fontSizeXs; fontWeight: Theme.weightEmphasis }
        Item { Layout.fillWidth: true }
        MOptionChipsRow {
            model: [{ id: "managed", label: "托管复制" }, { id: "indexed", label: "本地索引" }]
            currentValue: ImportController.importMode
            onSelected: (v) => { ImportController.importMode = String(v) }
        }
    }

    RowLayout {
        Layout.fillWidth: true; spacing: 8
        MButton { Layout.fillWidth: true; text: "选择文件..."; compact: true; enabled: !LibraryController.readOnly && !ImportController.importing; onClicked: importFilesDialog.open() }
        MButton { Layout.fillWidth: true; text: "选择文件夹..."; compact: true; enabled: !LibraryController.readOnly && !ImportController.importing; onClicked: importDirDialog.open() }
        MButton {
            Layout.fillWidth: true; text: "粘贴图片 (Ctrl+V)"; compact: true
            enabled: !LibraryController.readOnly && !ImportController.importing
            onClicked: { ImportController.pasteFromClipboard(); importModal.closed() }
        }
    }

    MText {
        Layout.fillWidth: true
        text: LibraryController.libraryMode === "indexed"
            ? "当前为索引库：文件保存在原目录。也可直接拖入画廊导入。"
            : "当前为托管库：原图会复制到库目录。也可直接拖入画廊导入。"
        color: Theme.textMuted; fontSize: Theme.fontSizeXs; wrap: true; maxLines: 0
    }
}
