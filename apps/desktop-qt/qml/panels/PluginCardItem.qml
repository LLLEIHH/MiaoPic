pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

/// 统一插件卡片（同时支持 Sidecar 扩展插件与 L3 原生编解码插件；亮色精致卡片 / 深色微光描边双主题）。
Rectangle {
    id: pCard

    property var pluginData: ({})
    property var selectedAssetIds: []
    property bool compactGrid: false
    property int accentIndex: 0
    property bool detailsExpanded: false
    property bool settingsExpanded: false
    property bool uninstallConfirmOpen: false
    property var draftSettings: ({})

    readonly property bool isL3: pluginData.isL3 === true
    readonly property string pid: String(pluginData.id || pluginData.name || "")
    readonly property string pName: String(pluginData.name || pid)
    readonly property string pVersion: String(pluginData.version || "1.0.0")
    readonly property string pAuthor: {
        if (pCard.isL3) return "L3 原生编解码 · " + String(pluginData.spdxLicense || "GPL-3.0")
        const raw = pluginData.author ? String(pluginData.author).trim() : ""
        if (raw.length > 0) return "by " + raw
        return pCard.pOfficial ? "by MiaoPic Official" : "by 第三方开发者"
    }
    readonly property string pDesc: {
        if (pCard.isL3) {
            const dec = (pluginData.decodeExts || []).join(", ")
            const enc = (pluginData.encodeExts || []).join(", ")
            return "解码: " + (dec || "—") + (enc.length > 0 ? ("  ·  编码: " + enc) : "")
        }
        return String(pluginData.description || "")
    }
    readonly property bool pOfficial: pluginData.official === true
    readonly property bool pEnabled: pCard.isL3 ? true : (pluginData.enabled !== false)
    readonly property bool pResolved: pCard.isL3 ? true : (pluginData.entryResolved === true)
    readonly property string pEntryError: pluginData.entryError ? String(pluginData.entryError) : ""
    readonly property string pRuntimeLabel: pCard.isL3
        ? "Native ABI"
        : (({ python: "Python", node: "Node.js" })[String(pluginData.runtime || "")] || "Native")
    readonly property var pPerms: pluginData.permissions ? pluginData.permissions : []
    readonly property var pActions: pluginData.actions ? pluginData.actions : []
    readonly property var pSettings: pluginData.settings ? pluginData.settings : []
    readonly property var pSearchFields: pluginData.searchFields ? pluginData.searchFields : []
    readonly property bool isThisRunning: !pCard.isL3 && PluginController.running && PluginController.runningPluginId === pCard.pid
    readonly property bool isActiveVisual: pCard.pEnabled && pCard.pResolved
    readonly property bool hasWarning: !pCard.isL3 && !pCard.pResolved

    // 跟随当前主题强调色（缺少运行组件时保留语义警示琥珀色）
    readonly property color cardAccent: pCard.hasWarning ? Theme.statusBusy : Theme.accent
    readonly property color cardAccentText: pCard.hasWarning ? Theme.statusBusy : Theme.accentText
    readonly property color cardAccentSoft: pCard.hasWarning
        ? (Theme.isDark ? "#29F59E0B" : "#1AD97706")
        : Theme.accentSoft
    readonly property color cardAccentRing: pCard.hasWarning
        ? (Theme.isDark ? "#6BF59E0B" : "#59D97706")
        : Theme.accentRing

    readonly property string cardIconName: {
        if (pCard.isL3) return "cpu"
        if (pCard.pid.indexOf("exif") >= 0 || pCard.pid.indexOf("ai") >= 0) return "smart"
        const rt = String(pluginData.runtime || "")
        if (rt === "python" || rt === "node") return "code"
        if (pCard.pSearchFields.length > 0) return "search"
        return "package"
    }

    readonly property string statusText: {
        if (pCard.isL3) return "L3 常驻"
        if (pCard.isThisRunning) return "运行中"
        if (pCard.hasWarning) return "缺少组件"
        return pCard.pEnabled ? (Theme.isDark ? "ACTIVE" : "已启用") : "已停用"
    }

    readonly property string categoryHint: {
        if (pCard.isL3) return String(pluginData.spdxLicense || "GPL-3.0")
        if (pCard.hasWarning) return "需配置环境"
        if (!pCard.pEnabled) return "已停用"
        return pCard.pOfficial ? "官方内置" : pCard.pRuntimeLabel
    }

    function syncDraftSettings(): void {
        const vals = pluginData && pluginData.settingValues ? pluginData.settingValues : ({})
        const next = ({})
        for (let i = 0; i < pSettings.length; ++i) {
            const def = pSettings[i], k = String(def.key)
            next[k] = (vals && vals[k] !== undefined) ? vals[k] : def.default
        }
        pCard.draftSettings = next
    }

    function setDraftValue(key: string, val: var): void {
        const next = Object.assign({}, pCard.draftSettings)
        next[key] = val
        pCard.draftSettings = next
    }

    Component.onCompleted: syncDraftSettings()
    onPluginDataChanged: if (!settingsExpanded) syncDraftSettings()

    Layout.fillWidth: true
    Layout.alignment: Qt.AlignTop
    implicitHeight: cardCol.implicitHeight + 24
    radius: 12
    antialiasing: true

    color: Theme.isDark
        ? (cardHover.containsMouse ? "#12FFFFFF" : "transparent")
        : (cardHover.containsMouse ? "#33FFFFFF" : "transparent")

    border.width: 1
    border.color: {
        if (Theme.isDark) {
            if (pCard.isActiveVisual || pCard.hasWarning) {
                return Qt.rgba(pCard.cardAccent.r, pCard.cardAccent.g, pCard.cardAccent.b,
                               (cardHover.containsMouse || pCard.detailsExpanded) ? 0.78 : 0.45)
            }
            return cardHover.containsMouse ? "#47FFFFFF" : "#26FFFFFF"
        }
        if (pCard.detailsExpanded) return Theme.accentRing
        return cardHover.containsMouse ? "#3D0F172A" : "#240F172A"
    }

    Behavior on color { ColorAnimation { duration: Theme.animFast } }
    Behavior on border.color { ColorAnimation { duration: Theme.animFast } }

    // 深色模式轻盈微光渐变光晕（跟随主题强调色，保留高度通透感）
    Rectangle {
        anchors.fill: parent
        anchors.margins: 1
        radius: Math.max(0, pCard.radius - 1)
        antialiasing: true
        visible: Theme.isDark && (pCard.isActiveVisual || pCard.hasWarning)
        gradient: Gradient {
            orientation: Gradient.Horizontal
            GradientStop { position: 0.0; color: Qt.rgba(pCard.cardAccent.r, pCard.cardAccent.g, pCard.cardAccent.b, 0.10) }
            GradientStop { position: 0.38; color: Qt.rgba(pCard.cardAccent.r, pCard.cardAccent.g, pCard.cardAccent.b, 0.02) }
            GradientStop { position: 1.0; color: Qt.rgba(pCard.cardAccent.r, pCard.cardAccent.g, pCard.cardAccent.b, 0.05) }
        }
    }

    // 卡片点击展开抽屉（位于内容底层，确保开关和按钮优先接收点击）
    MouseArea {
        id: cardHover
        anchors.fill: parent
        hoverEnabled: true
        cursorShape: Qt.PointingHandCursor
        onClicked: pCard.detailsExpanded = !pCard.detailsExpanded
    }

    ColumnLayout {
        id: cardCol
        anchors { left: parent.left; right: parent.right; top: parent.top; margins: 12 }
        spacing: 10

        // 主信息行：左侧圆角图标框 + 中间标题/作者/版本胶囊 + 右侧状态胶囊/动画开关
        RowLayout {
            Layout.fillWidth: true
            spacing: 12

            // 44×44 圆角图标徽章
            Rectangle {
                Layout.alignment: Qt.AlignVCenter
                implicitWidth: pCard.compactGrid ? 40 : 44
                implicitHeight: pCard.compactGrid ? 40 : 44
                radius: 10
                color: (pCard.isActiveVisual || pCard.hasWarning)
                    ? pCard.cardAccentSoft
                    : (Theme.isDark ? "#16FFFFFF" : "#100F172A")
                border.width: 1
                border.color: (pCard.isActiveVisual || pCard.hasWarning)
                    ? pCard.cardAccentRing
                    : (Theme.isDark ? "#24FFFFFF" : "#1F0F172A")

                MIcon {
                    anchors.centerIn: parent
                    name: pCard.cardIconName
                    size: pCard.compactGrid ? 18 : 20
                    color: (pCard.isActiveVisual || pCard.hasWarning) ? pCard.cardAccentText : Theme.textMuted
                }
            }

            // 中间信息列：标题 + 作者 + 底部胶囊行
            ColumnLayout {
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                spacing: 3

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 6
                    MText {
                        Layout.fillWidth: true
                        text: pCard.pName
                        color: pCard.pEnabled ? Theme.textPrimary : Theme.textSecondary
                        fontSize: Theme.fontSizeMd
                        fontWeight: Theme.weightEmphasis
                        elideRight: true
                    }
                }

                MText {
                    Layout.fillWidth: true
                    text: pCard.pAuthor
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    elideRight: true
                }

                // 亮色模式下展示彩色版本/状态胶囊；深色模式下展示简要描述或动作数（版本号放右下角与参考图呼应）
                RowLayout {
                    Layout.fillWidth: true
                    Layout.topMargin: 2
                    spacing: 6

                    // 亮色版本胶囊 / 深色运行环境胶囊
                    Rectangle {
                        visible: !Theme.isDark || pCard.compactGrid
                        implicitWidth: verLbl.implicitWidth + 12
                        implicitHeight: 20
                        radius: 6
                        color: (pCard.pEnabled || pCard.hasWarning)
                            ? pCard.cardAccentSoft
                            : (Theme.isDark ? "#16FFFFFF" : "#100F172A")
                        border.width: 1
                        border.color: (pCard.pEnabled || pCard.hasWarning)
                            ? pCard.cardAccentRing
                            : (Theme.isDark ? "#20FFFFFF" : "#1A0F172A")
                        MText {
                            id: verLbl
                            anchors.centerIn: parent
                            text: "v" + pCard.pVersion
                            color: (pCard.pEnabled || pCard.hasWarning) ? pCard.cardAccentText : Theme.textMuted
                            fontSize: Theme.fontSizeXs
                            fontFamily: Theme.fontMono
                        }
                    }

                    // 警告 / 扩展特性小胶囊
                    Rectangle {
                        visible: pCard.hasWarning || (!pCard.compactGrid && !pCard.isL3 && pCard.pActions.length > 0 && !Theme.isDark)
                        implicitWidth: warnBadgeTxt.implicitWidth + 12
                        implicitHeight: 20
                        radius: 6
                        color: pCard.hasWarning
                            ? (Theme.isDark ? "#33F59E0B" : "#FEF3C7")
                            : (Theme.isDark ? "#222736" : "#F3F4F6")
                        MText {
                            id: warnBadgeTxt
                            anchors.centerIn: parent
                            text: pCard.hasWarning ? "缺少运行组件" : (String(pCard.pActions.length) + " 项动作")
                            color: pCard.hasWarning
                                ? (Theme.isDark ? "#FBBF24" : "#B45309")
                                : Theme.textSecondary
                            fontSize: Theme.fontSizeXs
                        }
                    }

                    MText {
                        visible: Theme.isDark && !pCard.compactGrid && pCard.pDesc.length > 0
                        Layout.fillWidth: true
                        text: pCard.pDesc
                        color: Theme.textSecondary
                        fontSize: Theme.fontSizeXs
                        elideRight: true
                    }
                }
            }

            // 右侧状态与动画拨动开关列
            ColumnLayout {
                Layout.alignment: Qt.AlignVCenter
                spacing: 6

                RowLayout {
                    Layout.alignment: Qt.AlignRight
                    spacing: 8

                    // 状态胶囊（ACTIVE / L3 常驻 / 缺少组件）
                    Rectangle {
                        visible: Theme.isDark || pCard.isL3
                        implicitWidth: stPillTxt.implicitWidth + 14
                        implicitHeight: 22
                        radius: 11
                        color: (pCard.isActiveVisual || pCard.hasWarning)
                            ? pCard.cardAccentSoft
                            : (Theme.isDark ? "#16FFFFFF" : "#100F172A")
                        border.width: 1
                        border.color: (pCard.isActiveVisual || pCard.hasWarning)
                            ? pCard.cardAccentRing
                            : (Theme.isDark ? "#24FFFFFF" : "#1F0F172A")
                        MText {
                            id: stPillTxt
                            anchors.centerIn: parent
                            text: pCard.statusText
                            color: (pCard.isActiveVisual || pCard.hasWarning) ? pCard.cardAccentText : Theme.textMuted
                            fontSize: Theme.fontSizeXs
                            fontWeight: Theme.weightEmphasis
                        }
                    }

                    // 动画药丸拨动开关（Sidecar 插件启停，跟随主题强调色）
                    Rectangle {
                        id: toggleTrack
                        visible: !pCard.isL3
                        implicitWidth: 40
                        implicitHeight: 22
                        radius: 11
                        color: !pCard.pEnabled
                            ? (Theme.isDark ? "#2F3545" : "#CBD5E1")
                            : Theme.accent
                        Behavior on color { ColorAnimation { duration: Theme.animFast } }

                        Rectangle {
                            id: toggleKnob
                            width: 16
                            height: 16
                            radius: 8
                            y: 3
                            x: pCard.pEnabled ? (parent.width - width - 3) : 3
                            color: pCard.pEnabled ? Theme.textOnAccent : "#FFFFFF"
                            Behavior on x { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }
                        }

                        MouseArea {
                            anchors.fill: parent
                            cursorShape: Qt.PointingHandCursor
                            onClicked: (mouse) => {
                                mouse.accepted = true
                                PluginController.setPluginEnabled(pCard.pid, !pCard.pEnabled)
                            }
                        }
                    }
                }

                // 右下角：亮色展示分类/状态文本，深色展示等宽版本号 + 展开箭头
                RowLayout {
                    Layout.alignment: Qt.AlignRight
                    spacing: 4
                    MText {
                        text: Theme.isDark ? ("v" + pCard.pVersion) : pCard.categoryHint
                        color: Theme.textMuted
                        fontSize: Theme.fontSizeXs
                        fontFamily: Theme.isDark ? Theme.fontMono : Theme.fontFamilyUI
                    }
                    MIcon {
                        name: "chevron-down"
                        size: 12
                        color: Theme.textMuted
                        rotation: pCard.detailsExpanded ? 180 : 0
                        Behavior on rotation { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }
                    }
                }
            }
        }

        // ═════════════ 展开后的详情、动作与声明式设置抽屉 ═════════════
        ColumnLayout {
            Layout.fillWidth: true
            visible: pCard.detailsExpanded
            spacing: 8

            Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderDivider }

            MText {
                Layout.fillWidth: true
                visible: pCard.pDesc.length > 0
                text: pCard.pDesc
                color: Theme.textSecondary
                fontSize: Theme.fontSizeXs
                wrap: true
            }

            MText {
                Layout.fillWidth: true
                visible: pCard.hasWarning && pCard.pEntryError.length > 0
                text: "诊断提示：" + pCard.pEntryError
                color: Theme.statusBusy
                fontSize: Theme.fontSizeXs
                wrap: true
            }

            // L3 编解码插件路径详情
            MText {
                Layout.fillWidth: true
                visible: pCard.isL3 && String(pCard.pluginData.libraryPath || "").length > 0
                text: "动态库路径：" + String(pCard.pluginData.libraryPath || "")
                color: Theme.textMuted
                fontSize: Theme.fontSizeXs
                fontFamily: Theme.fontMono
                elideRight: true
            }

            // Omni-Bar 搜索字段徽章
            RowLayout {
                Layout.fillWidth: true
                visible: !pCard.isL3 && pCard.pSearchFields.length > 0
                spacing: 6
                MText { text: "搜索指令"; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
                Flow {
                    Layout.fillWidth: true
                    spacing: 4
                    Repeater {
                        model: pCard.pSearchFields
                        delegate: Rectangle {
                            id: sfPill
                            required property var modelData
                            implicitWidth: sfTxt.implicitWidth + 10
                            implicitHeight: 20
                            radius: 5
                            color: "transparent"
                            border.width: 1
                            border.color: Theme.isDark ? "#24FFFFFF" : "#1F0F172A"
                            MText {
                                id: sfTxt
                                anchors.centerIn: parent
                                text: String(sfPill.modelData.fieldKey || "") + " (" + String(sfPill.modelData.label || "") + ")"
                                color: Theme.accentText
                                fontSize: Theme.fontSizeXs
                            }
                        }
                    }
                }
            }

            // 权限标签
            RowLayout {
                Layout.fillWidth: true
                visible: !pCard.isL3 && pCard.pPerms.length > 0
                spacing: 6
                MText { text: "声明权限"; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
                Flow {
                    Layout.fillWidth: true
                    spacing: 4
                    Repeater {
                        model: pCard.pPerms
                        delegate: Rectangle {
                            id: permItem
                            required property string modelData
                            implicitWidth: permTxt.implicitWidth + 10
                            implicitHeight: 20
                            radius: 5
                            color: "transparent"
                            border.width: 1
                            border.color: Theme.isDark ? "#24FFFFFF" : "#1F0F172A"
                            MText {
                                id: permTxt
                                anchors.centerIn: parent
                                text: permItem.modelData
                                color: Theme.textSecondary
                                fontSize: Theme.fontSizeXs
                            }
                        }
                    }
                }
            }

            // 操作按钮栏（运行动作 / 设置 / 清理数据 / 卸载）
            Flow {
                Layout.fillWidth: true
                visible: !pCard.isL3
                spacing: 6

                MButton {
                    visible: pCard.isThisRunning
                    text: "中止运行"
                    compact: true
                    variant: "danger"
                    onClicked: PluginController.cancelRunningAction()
                }
                Repeater {
                    model: pCard.pActions
                    delegate: MButton {
                        id: runActBtn
                        required property var modelData
                        text: String(runActBtn.modelData.title)
                        compact: true
                        variant: "primary"
                        enabled: pCard.pEnabled && pCard.pResolved && !PluginController.running
                        onClicked: PluginController.runAction(pCard.pid, String(runActBtn.modelData.id), pCard.selectedAssetIds, ({}), "pluginManager")
                    }
                }
                MButton {
                    visible: pCard.pSettings.length > 0
                    text: pCard.settingsExpanded ? "收起设置" : "插件设置"
                    compact: true
                    active: pCard.settingsExpanded
                    onClicked: {
                        if (!pCard.settingsExpanded) pCard.syncDraftSettings()
                        pCard.settingsExpanded = !pCard.settingsExpanded
                    }
                }
                MButton {
                    text: "清理数据"
                    compact: true
                    enabled: !LibraryController.readOnly
                    onClicked: PluginController.cleanupPluginData(pCard.pid)
                }
                MButton {
                    visible: !pCard.pOfficial
                    text: "卸载"
                    compact: true
                    variant: "danger"
                    enabled: !PluginController.importing && !pCard.isThisRunning
                    onClicked: pCard.uninstallConfirmOpen = !pCard.uninstallConfirmOpen
                }
            }

            // 内联卸载确认条（仅第三方插件）
            Rectangle {
                Layout.fillWidth: true
                visible: pCard.uninstallConfirmOpen && !pCard.pOfficial && !pCard.isL3
                implicitHeight: uninstRow.implicitHeight + 12
                radius: Theme.radiusSm
                color: Theme.isDark ? "#24F87171" : "#18DC2626"
                border.width: 1
                border.color: Theme.statusError

                RowLayout {
                    id: uninstRow
                    anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; leftMargin: 10; rightMargin: 10 }
                    spacing: 8
                    MText { Layout.fillWidth: true; text: "确认卸载「" + pCard.pName + "」并清理其在当前素材库中的隔离数据？"; color: Theme.statusError; fontSize: Theme.fontSizeXs; wrap: true }
                    MButton { text: "取消"; compact: true; variant: "ghost"; onClicked: pCard.uninstallConfirmOpen = false }
                    MButton { text: "确认卸载"; compact: true; variant: "danger"; onClicked: { pCard.uninstallConfirmOpen = false; PluginController.uninstallPlugin(pCard.pid, true) } }
                }
            }

            // 声明式插件设置面板
            Rectangle {
                Layout.fillWidth: true
                visible: !pCard.isL3 && pCard.settingsExpanded && pCard.pSettings.length > 0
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
                        model: pCard.pSettings
                        delegate: RowLayout {
                            id: sRow
                            required property var modelData
                            readonly property string sKey: String(sRow.modelData.key || "")
                            readonly property string sType: String(sRow.modelData.type || "string")
                            readonly property var sVal: pCard.draftSettings[sRow.sKey]

                            Layout.fillWidth: true
                            spacing: 8

                            ColumnLayout {
                                Layout.fillWidth: true
                                spacing: 1
                                MText { text: String(sRow.modelData.title || sRow.sKey); color: Theme.textBody; fontSize: Theme.fontSizeXs; fontWeight: Theme.weightEmphasis }
                                MText { visible: String(sRow.modelData.description || "").length > 0; Layout.fillWidth: true; text: String(sRow.modelData.description || ""); color: Theme.textMuted; fontSize: Theme.fontSizeXs; elideRight: true }
                            }

                            MButton {
                                visible: sRow.sType === "boolean"
                                text: Boolean(sRow.sVal) ? "已开启" : "已关闭"
                                compact: true
                                active: Boolean(sRow.sVal)
                                onClicked: pCard.setDraftValue(sRow.sKey, !Boolean(sRow.sVal))
                            }

                            MOptionChipsRow {
                                visible: sRow.sType === "select"
                                spacing: 4
                                model: sRow.modelData.options ? sRow.modelData.options : []
                                currentValue: String(sRow.sVal || "")
                                onSelected: (v) => pCard.setDraftValue(sRow.sKey, String(v))
                            }

                            MTextField {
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
                                text: sRow.sVal !== undefined && sRow.sVal !== null ? String(sRow.sVal) : ""
                                onEdited: (txt) => {
                                    if (sRow.sType === "number") { const n = Number(txt); if (!isNaN(n)) pCard.setDraftValue(sRow.sKey, n) }
                                    else pCard.setDraftValue(sRow.sKey, txt)
                                }
                            }
                        }
                    }

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: 6
                        MText { Layout.fillWidth: true; text: LibraryController.readOnly ? "只读模式不可保存设置" : "设置将隔离保存至当前素材库"; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
                        MButton { text: "保存设置"; compact: true; variant: "primary"; enabled: !LibraryController.readOnly; onClicked: PluginController.savePluginSettings(pCard.pid, pCard.draftSettings) }
                    }
                }
            }
        }
    }
}
