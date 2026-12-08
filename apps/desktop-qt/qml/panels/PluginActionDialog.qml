// PluginActionDialog.qml — 通用插件动作交互式参数表单与高危二次确认弹窗（Monolith Glass）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Dialogs
import QtQuick.Layouts
import MiaoPic

MModal {
    id: dlgRoot

    property string pluginId: ""
    property string actionId: ""
    property var actionMeta: ({})
    property var assetIds: []
    property string placement: ""
    property var pluginSettings: ({})

    property var formValues: ({})
    property int formVersion: 0
    property bool confirmStep: false
    property string validationError: ""
    property string activePickerKey: ""

    readonly property var inputDefs: (actionMeta && actionMeta.inputs) ? actionMeta.inputs : []
    readonly property var confirmRule: (actionMeta && actionMeta.confirmWhen) ? actionMeta.confirmWhen : null
    readonly property int assetCount: assetIds ? assetIds.length : 0

    title: dlgRoot.confirmStep && dlgRoot.confirmRule && dlgRoot.confirmRule.title
        ? String(dlgRoot.confirmRule.title)
        : (actionMeta && actionMeta.title ? String(actionMeta.title) : "插件参数设置")
    dialogWidth: 560

    function openForRequest(pid: string, aid: string, meta: var, ids: var, pl: string, settings: var): void {
        dlgRoot.pluginId = pid
        dlgRoot.actionId = aid
        dlgRoot.actionMeta = meta ? meta : ({})
        dlgRoot.assetIds = ids ? ids : []
        dlgRoot.placement = pl
        dlgRoot.pluginSettings = settings ? settings : ({})
        dlgRoot.confirmStep = false
        dlgRoot.validationError = ""

        const vals = {}
        const defs = (meta && meta.inputs) ? meta.inputs : []
        for (let i = 0; i < defs.length; ++i) {
            const d = defs[i]
            const k = String(d.key)
            let v = d.default !== undefined ? d.default : ""
            if (settings) {
                if (k === "format" && settings.defaultFormat !== undefined && aid === "convert-images") {
                    v = settings.defaultFormat
                } else if (k === "quality" && settings.defaultQuality !== undefined && aid === "convert-images") {
                    v = settings.defaultQuality
                } else if (k === "toneMap" && settings.defaultToneMap !== undefined) {
                    v = settings.defaultToneMap
                }
            }
            vals[k] = v
        }
        dlgRoot.formValues = vals
        dlgRoot.formVersion += 1
        dlgRoot.open = true
    }

    function setFieldValue(key: string, val: var): void {
        const next = Object.assign({}, dlgRoot.formValues)
        next[key] = val
        dlgRoot.formValues = next
        dlgRoot.formVersion += 1
        dlgRoot.validationError = ""
    }

    function isFieldVisible(defObj: var, _ver: int): bool {
        if (!defObj || !defObj.visibleWhen) return true
        const conds = defObj.visibleWhen
        const keys = Object.keys(conds)
        for (let i = 0; i < keys.length; ++i) {
            const depKey = keys[i]
            const allowed = conds[depKey]
            const cur = dlgRoot.formValues[depKey]
            const curStr = cur === true ? "true" : (cur === false ? "false" : String(cur !== undefined ? cur : ""))
            if (!Array.isArray(allowed) || allowed.indexOf(curStr) < 0) {
                return false
            }
        }
        return true
    }

    function optionLabel(defObj: var, opt: string): string {
        if (defObj && defObj.optionLabels && defObj.optionLabels[opt]) {
            return String(defObj.optionLabels[opt])
        }
        return opt
    }

    function shortOptionLabel(defObj: var, opt: string): string {
        const full = optionLabel(defObj, opt)
        const idx = full.indexOf("（")
        return idx > 0 ? full.slice(0, idx) : full
    }

    function numberPresets(defObj: var): var {
        if (!defObj) return []
        const key = String(defObj.key || "")
        if (key === "quality") return [75, 85, 88, 92, 100]
        if (key === "exposureEv") return [-1, -0.5, 0, 0.5, 1]
        if (key === "maxEdge") return [0, 3840, 2048, 1920, 1024]
        return []
    }

    function matchesConfirmRule(_ver: int): bool {
        if (!dlgRoot.confirmRule) return false
        const f = String(dlgRoot.confirmRule.field || "")
        const eq = String(dlgRoot.confirmRule.equals || "")
        if (f.length === 0) return false
        return String(dlgRoot.formValues[f] !== undefined ? dlgRoot.formValues[f] : "") === eq
    }

    function affectedPreviewLines(): var {
        const lines = []
        const targetFmt = dlgRoot.formValues.format ? String(dlgRoot.formValues.format).toUpperCase() : ""
        const limit = Math.min(5, dlgRoot.assetCount)
        for (let i = 0; i < limit; ++i) {
            const m = LibraryController.assetById(String(dlgRoot.assetIds[i]))
            if (m && m.fileName) {
                const ext = m.ext ? String(m.ext).toUpperCase() : ""
                lines.push("• " + String(m.fileName) + (targetFmt.length > 0 ? ("  (" + ext + " → " + targetFmt + ")") : ""))
            }
        }
        if (dlgRoot.assetCount > limit) {
            lines.push("• … 以及其余 " + (dlgRoot.assetCount - limit) + " 张图片")
        }
        return lines
    }

    function handlePrimaryClick(): void {
        // 校验必填字段
        for (let i = 0; i < dlgRoot.inputDefs.length; ++i) {
            const d = dlgRoot.inputDefs[i]
            if (!isFieldVisible(d, dlgRoot.formVersion)) continue
            if (d.required) {
                const v = dlgRoot.formValues[String(d.key)]
                if (v === undefined || v === null || String(v).trim().length === 0) {
                    dlgRoot.validationError = "请先填写或选择「" + String(d.title) + "」"
                    return
                }
            }
        }
        if (matchesConfirmRule(dlgRoot.formVersion)) {
            dlgRoot.confirmStep = true
            return
        }
        submitAction(false)
    }

    function submitAction(confirmed: bool): void {
        const payload = Object.assign({}, dlgRoot.formValues)
        if (confirmed && dlgRoot.confirmRule && dlgRoot.confirmRule.confirmKey) {
            payload[String(dlgRoot.confirmRule.confirmKey)] = true
        }
        const pid = dlgRoot.pluginId
        const aid = dlgRoot.actionId
        const ids = dlgRoot.assetIds
        const pl = dlgRoot.placement
        dlgRoot.open = false
        dlgRoot.confirmStep = false
        PluginController.runAction(pid, aid, ids, payload, pl)
    }

    FolderDialog {
        id: folderPicker
        title: "选择输出目标文件夹"
        onAccepted: {
            const p = PluginController.urlToLocalPath(selectedFolder)
            if (p.length > 0 && dlgRoot.activePickerKey.length > 0) {
                dlgRoot.setFieldValue(dlgRoot.activePickerKey, p)
            }
        }
    }

    FileDialog {
        id: saveFilePicker
        title: "另存为目标图片文件"
        fileMode: FileDialog.SaveFile
        nameFilters: [
            "常见图片 (*.webp *.jpg *.jpeg *.png *.bmp *.tiff *.gif *.avif *.ico)",
            "所有文件 (*)"
        ]
        onAccepted: {
            const p = PluginController.urlToLocalPath(selectedFile)
            if (p.length > 0 && dlgRoot.activePickerKey.length > 0) {
                dlgRoot.setFieldValue(dlgRoot.activePickerKey, p)
            }
        }
    }

    // ═══ 步骤 1：参数配置表单 ═══
    ColumnLayout {
        visible: !dlgRoot.confirmStep
        Layout.fillWidth: true
        spacing: Theme.spacingMd

        // 顶部上下文信息条
        RowLayout {
            Layout.fillWidth: true
            spacing: 8

            MPill {
                label: "已选 " + dlgRoot.assetCount + " 张图片"
                active: true
            }

            MText {
                Layout.fillWidth: true
                text: dlgRoot.actionMeta && dlgRoot.actionMeta.description
                    ? String(dlgRoot.actionMeta.description)
                    : ""
                color: Theme.textSecondary
                fontSize: Theme.fontSizeXs
                elideRight: true
            }
        }

        Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderDivider }

        // 可滚动参数区
        Flickable {
            id: formFlick
            Layout.fillWidth: true
            Layout.preferredHeight: Math.min(400, formCol.implicitHeight)
            contentWidth: width
            contentHeight: formCol.implicitHeight
            clip: true
            boundsBehavior: Flickable.StopAtBounds

            ScrollBar.vertical: MScrollBar {}

            ColumnLayout {
                id: formCol
                width: formFlick.width - 8
                spacing: 12

                Repeater {
                    model: dlgRoot.inputDefs
                    delegate: ColumnLayout {
                        id: fieldItem
                        required property var modelData
                        readonly property string fKey: String(modelData.key)
                        readonly property string fType: String(modelData.type)
                        readonly property var curVal: dlgRoot.formVersion >= 0 ? dlgRoot.formValues[fKey] : undefined
                        readonly property bool fieldVis: dlgRoot.isFieldVisible(modelData, dlgRoot.formVersion)

                        visible: fieldVis
                        Layout.fillWidth: true
                        spacing: 5

                        // 标题行
                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 8

                            MText {
                                text: String(fieldItem.modelData.title)
                                color: Theme.textPrimary
                                fontSize: Theme.fontSizeSm
                                fontWeight: Theme.weightEmphasis
                            }

                            MText {
                                visible: fieldItem.fType === "select"
                                Layout.fillWidth: true
                                text: dlgRoot.optionLabel(fieldItem.modelData, String(fieldItem.curVal !== undefined ? fieldItem.curVal : ""))
                                color: Theme.textMuted
                                fontSize: Theme.fontSizeXs
                                elideRight: true
                            }

                            Item { Layout.fillWidth: fieldItem.fType !== "select" }

                            // Boolean 切换开关
                            MButton {
                                visible: fieldItem.fType === "boolean"
                                compact: true
                                active: Boolean(fieldItem.curVal)
                                text: Boolean(fieldItem.curVal) ? "已开启" : "已关闭"
                                onClicked: dlgRoot.setFieldValue(fieldItem.fKey, !Boolean(fieldItem.curVal))
                            }
                        }

                        // 说明文字
                        MText {
                            visible: Boolean(fieldItem.modelData.description && String(fieldItem.modelData.description).length > 0)
                            Layout.fillWidth: true
                            text: fieldItem.modelData.description ? String(fieldItem.modelData.description) : ""
                            color: Theme.textMuted
                            fontSize: Theme.fontSizeXs
                            wrap: true
                        }

                        // Select 选项流
                        Flow {
                            visible: fieldItem.fType === "select"
                            Layout.fillWidth: true
                            spacing: 6

                            Repeater {
                                model: (fieldItem.fType === "select" && fieldItem.modelData.options) ? fieldItem.modelData.options : []
                                delegate: MButton {
                                    id: optBtn
                                    required property var modelData
                                    readonly property string optVal: String(modelData)
                                    readonly property bool isDangerOpt: Boolean(
                                        dlgRoot.confirmRule
                                        && String(dlgRoot.confirmRule.field) === fieldItem.fKey
                                        && String(dlgRoot.confirmRule.equals) === optVal
                                    )
                                    readonly property bool isSelected: String(fieldItem.curVal !== undefined ? fieldItem.curVal : "") === optVal

                                    compact: true
                                    active: isSelected
                                    variant: (isDangerOpt && isSelected) ? "danger" : "default"
                                    text: dlgRoot.shortOptionLabel(fieldItem.modelData, optVal)
                                    onClicked: dlgRoot.setFieldValue(fieldItem.fKey, optVal)
                                }
                            }
                        }

                        // Number 输入与快捷档位
                        RowLayout {
                            visible: fieldItem.fType === "number"
                            Layout.fillWidth: true
                            spacing: 6

                            Rectangle {
                                implicitWidth: 84
                                implicitHeight: 28
                                radius: Theme.radiusSm
                                color: Theme.bgInputFocus
                                border.width: 1
                                border.color: numInput.activeFocus ? Theme.accent : Theme.borderSubtle

                                TextInput {
                                    id: numInput
                                    anchors.fill: parent
                                    anchors.leftMargin: 8
                                    anchors.rightMargin: 8
                                    verticalAlignment: TextInput.AlignVCenter
                                    color: Theme.textPrimary
                                    selectionColor: Theme.accent
                                    font.family: Theme.fontMono
                                    font.pixelSize: Theme.fontSizeSm
                                    font.hintingPreference: Font.PreferNoHinting
                                    font.variableAxes: Theme.fontAxesRegular
                                    text: fieldItem.curVal !== undefined ? String(fieldItem.curVal) : "0"
                                    onEditingFinished: {
                                        let n = Number(text)
                                        if (isNaN(n)) n = Number(fieldItem.modelData.default || 0)
                                        if (fieldItem.modelData.min !== undefined) n = Math.max(Number(fieldItem.modelData.min), n)
                                        if (fieldItem.modelData.max !== undefined) n = Math.min(Number(fieldItem.modelData.max), n)
                                        dlgRoot.setFieldValue(fieldItem.fKey, n)
                                    }
                                }
                            }

                            Repeater {
                                model: fieldItem.fType === "number" ? dlgRoot.numberPresets(fieldItem.modelData) : []
                                delegate: MButton {
                                    id: presetBtn
                                    required property var modelData
                                    readonly property real pVal: Number(modelData)
                                    compact: true
                                    active: Math.abs(Number(fieldItem.curVal || 0) - pVal) < 0.001
                                    text: (fieldItem.fKey === "maxEdge" && pVal === 0)
                                        ? "原尺寸"
                                        : (fieldItem.fKey === "exposureEv" && pVal > 0 ? ("+" + pVal) : String(pVal))
                                    onClicked: dlgRoot.setFieldValue(fieldItem.fKey, pVal)
                                }
                            }

                            Item { Layout.fillWidth: true }
                        }

                        // String 文本输入
                        Rectangle {
                            visible: fieldItem.fType === "string"
                            Layout.fillWidth: true
                            implicitHeight: 30
                            radius: Theme.radiusSm
                            color: Theme.bgInputFocus
                            border.width: 1
                            border.color: strInput.activeFocus ? Theme.accent : Theme.borderSubtle

                            TextInput {
                                id: strInput
                                anchors.fill: parent
                                anchors.leftMargin: 8
                                anchors.rightMargin: 8
                                verticalAlignment: TextInput.AlignVCenter
                                color: Theme.textPrimary
                                selectionColor: Theme.accent
                                font.family: Theme.fontSans
                                font.pixelSize: Theme.fontSizeSm
                                font.hintingPreference: Font.PreferNoHinting
                                font.variableAxes: Theme.fontAxesRegular
                                text: fieldItem.curVal !== undefined ? String(fieldItem.curVal) : ""
                                onTextEdited: dlgRoot.setFieldValue(fieldItem.fKey, text)
                            }
                        }

                        // Folder / SaveFile 选择器
                        RowLayout {
                            visible: fieldItem.fType === "folder" || fieldItem.fType === "saveFile"
                            Layout.fillWidth: true
                            spacing: 6

                            Rectangle {
                                Layout.fillWidth: true
                                implicitHeight: 30
                                radius: Theme.radiusSm
                                color: Theme.bgInputFocus
                                border.width: 1
                                border.color: Theme.borderSubtle

                                MText {
                                    anchors.fill: parent
                                    anchors.leftMargin: 8
                                    anchors.rightMargin: 8
                                    verticalAlignment: Text.AlignVCenter
                                    text: String(fieldItem.curVal || "").length > 0
                                        ? String(fieldItem.curVal)
                                        : (dlgRoot.assetCount === 1 && fieldItem.fType === "saveFile"
                                            ? "请选择另存为文件路径或目标目录..."
                                            : "请选择批量输出目标目录...")
                                    color: String(fieldItem.curVal || "").length > 0 ? Theme.textPrimary : Theme.textMuted
                                    fontSize: Theme.fontSizeXs
                                    elideRight: true
                                }
                            }

                            MButton {
                                visible: fieldItem.fType === "saveFile" && dlgRoot.assetCount === 1
                                compact: true
                                text: "选文件..."
                                onClicked: {
                                    dlgRoot.activePickerKey = fieldItem.fKey
                                    saveFilePicker.open()
                                }
                            }

                            MButton {
                                compact: true
                                text: "选目录..."
                                onClicked: {
                                    dlgRoot.activePickerKey = fieldItem.fKey
                                    folderPicker.open()
                                }
                            }
                        }
                    }
                }
            }
        }

        // 高危选项即时提示条
        Rectangle {
            visible: dlgRoot.matchesConfirmRule(dlgRoot.formVersion)
            Layout.fillWidth: true
            implicitHeight: dangerHintText.implicitHeight + 14
            radius: Theme.radiusSm
            color: Theme.bgCanvas
            border.width: 1
            border.color: Theme.statusError

            MText {
                id: dangerHintText
                anchors.fill: parent
                anchors.margins: 7
                text: "提示：已选择「覆盖原图」，点击下方按钮将进入二次确认步骤，不会直接覆盖磁盘原文件。"
                color: Theme.statusError
                fontSize: Theme.fontSizeXs
                wrap: true
            }
        }

        // 校验错误提示
        MText {
            visible: dlgRoot.validationError.length > 0
            Layout.fillWidth: true
            text: dlgRoot.validationError
            color: Theme.statusError
            fontSize: Theme.fontSizeXs
            wrap: true
        }

        RowLayout {
            Layout.fillWidth: true
            spacing: 8

            Item { Layout.fillWidth: true }

            MButton {
                text: "取消"
                variant: "ghost"
                onClicked: dlgRoot.open = false
            }

            MButton {
                text: dlgRoot.matchesConfirmRule(dlgRoot.formVersion) ? "下一步（二次确认）" : "开始转换"
                variant: dlgRoot.matchesConfirmRule(dlgRoot.formVersion) ? "danger" : "primary"
                onClicked: dlgRoot.handlePrimaryClick()
            }
        }
    }

    // ═══ 步骤 2：高危操作二次确认视图（如覆盖原图） ═══
    ColumnLayout {
        visible: dlgRoot.confirmStep
        Layout.fillWidth: true
        spacing: 12

        Rectangle {
            Layout.fillWidth: true
            implicitHeight: warnCol.implicitHeight + 20
            radius: Theme.radiusSm
            color: Theme.bgCanvas
            border.width: 1
            border.color: Theme.statusError

            ColumnLayout {
                id: warnCol
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.top: parent.top
                anchors.margins: 10
                spacing: 8

                MText {
                    Layout.fillWidth: true
                    text: dlgRoot.confirmRule && dlgRoot.confirmRule.title
                        ? String(dlgRoot.confirmRule.title)
                        : "确认执行高危操作"
                    color: Theme.statusError
                    fontSize: Theme.fontSizeMd
                    fontWeight: Theme.weightEmphasis
                    wrap: true
                }

                MText {
                    Layout.fillWidth: true
                    text: dlgRoot.confirmRule && dlgRoot.confirmRule.message
                        ? String(dlgRoot.confirmRule.message)
                        : "此操作将直接修改磁盘上的原始文件且不可撤销。"
                    color: Theme.textPrimary
                    fontSize: Theme.fontSizeSm
                    wrap: true
                }

                Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }

                MText {
                    Layout.fillWidth: true
                    text: "受影响素材（共 " + dlgRoot.assetCount + " 张）："
                    color: Theme.textSecondary
                    fontSize: Theme.fontSizeXs
                    fontWeight: Theme.weightEmphasis
                }

                Repeater {
                    model: dlgRoot.confirmStep ? dlgRoot.affectedPreviewLines() : []
                    delegate: MText {
                        required property string modelData
                        Layout.fillWidth: true
                        text: modelData
                        color: Theme.textBody
                        fontSize: Theme.fontSizeXs
                        elideRight: true
                    }
                }
            }
        }

        RowLayout {
            Layout.fillWidth: true
            spacing: 8

            Item { Layout.fillWidth: true }

            MButton {
                text: "返回修改"
                variant: "ghost"
                onClicked: dlgRoot.confirmStep = false
            }

            MButton {
                text: dlgRoot.confirmRule && dlgRoot.confirmRule.confirmButton
                    ? String(dlgRoot.confirmRule.confirmButton)
                    : "确认覆盖原图"
                variant: "danger"
                onClicked: dlgRoot.submitAction(true)
            }
        }
    }
}
