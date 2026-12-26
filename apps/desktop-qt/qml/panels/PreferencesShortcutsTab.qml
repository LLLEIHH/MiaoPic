// PreferencesShortcutsTab.qml — 偏好设置：全局与白板作用域键盘快捷键管理（支持按作用域筛选、在线录制自定义、冲突检测与一键还原）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: shortcutsTab

    property string searchQuery: ""
    property string activeScopeFilter: "all"  // "all" | "global" | "gallery" | "lightbox" | "board"
    property string recordingId: ""
    property Item hoveredKeycapItem: null
    property string hoveredKeycapTip: ""

    readonly property var scopeFilters: [
        { id: "all",      label: "全部" },
        { id: "global",   label: "全局" },
        { id: "gallery",  label: "画廊" },
        { id: "lightbox", label: "灯箱" },
        { id: "board",    label: "白板" }
    ]

    readonly property var groupOrder: [
        "全局与导航",
        "画廊与素材管理",
        "全屏灯箱预览",
        "自由白板",
        "鼠标与固定交互"
    ]

    function matchesScopeFilter(itemScope: string, filterId: string): bool {
        if (filterId === "all") return true
        if (filterId === "global") return itemScope === "global"
        return itemScope === filterId || itemScope.split("|").indexOf(filterId) >= 0
    }

    readonly property var groupedSections: {
        const q = shortcutsTab.searchQuery.trim().toLowerCase()
        const sf = shortcutsTab.activeScopeFilter
        const all = ShortcutRegistry.shortcutDefinitions || []
        const sections = []
        for (let g = 0; g < shortcutsTab.groupOrder.length; ++g) {
            const gName = shortcutsTab.groupOrder[g]
            const items = []
            for (let i = 0; i < all.length; ++i) {
                const it = all[i]
                if (String(it.group) !== gName) continue
                const scStr = String(it.scope || "")
                if (!shortcutsTab.matchesScopeFilter(scStr, sf)) continue
                if (q.length > 0) {
                    const hay = (
                        String(it.title || "") + " " +
                        String(it.desc || "") + " " +
                        String(it.key || "") + " " +
                        ShortcutRegistry.formatDisplay(String(it.key || "")) + " " +
                        ShortcutRegistry.scopeLabel(scStr) + " " +
                        gName
                    ).toLowerCase()
                    if (hay.indexOf(q) < 0) continue
                }
                items.push(it)
            }
            if (items.length > 0) {
                sections.push({ group: gName, items: items })
            }
        }
        return sections
    }

    function beginRecording(actionId: string): void {
        if (shortcutsTab.recordingId === actionId) {
            cancelRecording()
            return
        }
        shortcutsTab.recordingId = actionId
        AppShellController.shortcutRecording = true
        shortcutsTab.forceActiveFocus()
    }

    function cancelRecording(): void {
        if (shortcutsTab.recordingId.length === 0 && !AppShellController.shortcutRecording) return
        shortcutsTab.recordingId = ""
        AppShellController.shortcutRecording = false
    }

    function commitCapturedSequence(seq: string): void {
        if (shortcutsTab.recordingId.length === 0) return
        const id = shortcutsTab.recordingId
        const def = ShortcutRegistry.findDefinition(id)
        const res = ShortcutRegistry.applyShortcut(id, seq)
        if (!res.ok) {
            AppShellController.showToast(String(res.reason || "快捷键设置失败"), "warn")
            return
        }
        cancelRecording()
        const title = def ? String(def.title) : id
        AppShellController.showToast("已将「" + title + "」修改为 " + ShortcutRegistry.formatDisplay(seq), "ok")
    }

    spacing: 12

    Component.onDestruction: cancelRecording()
    onVisibleChanged: {
        if (!visible) {
            cancelRecording()
            hoveredKeycapItem = null
        }
    }

    // 全页共用单个 MTooltip，避免为几十条快捷键逐行实例化 Popup 导致切页卡顿
    MTooltip {
        parent: shortcutsTab.hoveredKeycapItem ? shortcutsTab.hoveredKeycapItem : shortcutsTab
        visible: shortcutsTab.hoveredKeycapItem !== null && shortcutsTab.recordingId.length === 0 && shortcutsTab.hoveredKeycapTip.length > 0
        text: shortcutsTab.hoveredKeycapTip
    }

    // 接收来自 AppShellController 窗口级 eventFilter 的精确按键捕获（可靠支持 Tab / Alt+方向键 / F1-F12 / 组合键）
    Connections {
        target: AppShellController
        function onShortcutKeyCaptured(sequence: string): void {
            if (shortcutsTab.recordingId.length > 0) {
                shortcutsTab.commitCapturedSequence(sequence)
            }
        }
        function onShortcutRecordCancelled(): void {
            shortcutsTab.cancelRecording()
        }
    }

    // 未挂接原生窗口事件过滤器时的 QML 键盘回退捕获器
    Keys.onPressed: (ev) => {
        if (shortcutsTab.recordingId.length === 0) return
        if (ev.isAutoRepeat) { ev.accepted = true; return }
        if (ev.key === Qt.Key_Escape && (ev.modifiers & (Qt.ControlModifier | Qt.ShiftModifier | Qt.AltModifier | Qt.MetaModifier)) === 0) {
            shortcutsTab.cancelRecording()
            ev.accepted = true
            return
        }
        const seq = AppShellController.formatKeyEventSequence(ev.key, ev.modifiers)
        if (seq.length > 0) shortcutsTab.commitCapturedSequence(seq)
        ev.accepted = true
    }

    // 顶部检索与一键还原工具条
    RowLayout {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        spacing: 8

        MTextField {
            id: shortcutSearch
            Layout.fillWidth: true
            fieldHeight: 32
            radius: 16
            leadingIconName: "search"
            clearable: true
            placeholder: "搜索快捷键…"
            bgColor: Theme.bgInput
            focusBgColor: Theme.bgInputFocus
            borderColor: Theme.borderSubtle
            focusBorderColor: Theme.accent
            onEdited: (txt) => {
                shortcutsTab.cancelRecording()
                shortcutsTab.searchQuery = txt
            }
            onCleared: shortcutsTab.searchQuery = ""
        }

        MButton {
            text: ShortcutRegistry.customizedCount > 0
                ? ("恢复默认 (" + ShortcutRegistry.customizedCount + ")")
                : "恢复默认"
            compact: true
            pill: true
            variant: "ghost"
            enabled: ShortcutRegistry.customizedCount > 0
            onClicked: {
                shortcutsTab.cancelRecording()
                AppShellController.resetAllShortcuts()
            }
        }
    }

    // 作用域快速筛选（统一滑动分段控件）
    RowLayout {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        spacing: 6

        MOptionChipsRow {
            model: shortcutsTab.scopeFilters
            currentValue: shortcutsTab.activeScopeFilter
            onSelected: (v) => {
                shortcutsTab.cancelRecording()
                shortcutsTab.activeScopeFilter = String(v)
            }
        }

        Item { Layout.fillWidth: true }
    }

    // 录制引导提示条（录制中高亮显示）
    Rectangle {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        visible: shortcutsTab.recordingId.length > 0
        implicitHeight: recHintRow.implicitHeight + 14
        radius: 9
        antialiasing: true
        color: Theme.accentSoft
        border.width: 1
        border.color: Theme.accentRing

        RowLayout {
            id: recHintRow
            anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; leftMargin: 12; rightMargin: 10 }
            spacing: 8

            MIcon {
                Layout.alignment: Qt.AlignVCenter
                name: "keyboard"
                size: 14
                color: Theme.accentText
            }
            MText {
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                Layout.alignment: Qt.AlignVCenter
                readonly property var recDef: ShortcutRegistry.findDefinition(shortcutsTab.recordingId)
                text: "正在录制「" + (recDef ? String(recDef.title) : "") + "」— 请按下新快捷键，按 Esc 取消"
                color: Theme.textPrimary
                fontSize: Theme.fontSizeXs
                fontWeight: Theme.weightEmphasis
                elideRight: true
            }
            MButton {
                text: "取消"
                compact: true
                variant: "ghost"
                onClicked: shortcutsTab.cancelRecording()
            }
        }
    }

    // 分组列表：每个快捷键独立一栏
    Repeater {
        model: shortcutsTab.groupedSections
        delegate: ColumnLayout {
            id: sectionCol
            required property var modelData
            Layout.fillWidth: true
            Layout.minimumWidth: 0
            spacing: 4

            // 分组小标题
            RowLayout {
                Layout.fillWidth: true
                Layout.topMargin: 16
                Layout.bottomMargin: 4
                Layout.leftMargin: 2
                spacing: 8

                MText {
                    text: String(sectionCol.modelData.group)
                    color: Theme.textSecondary
                    fontSize: Theme.fontSizeXs
                    fontWeight: Theme.weightEmphasis
                }
                MText {
                    text: String(sectionCol.modelData.items.length) + " 项"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    fontFamily: Theme.fontMono
                }
                Rectangle {
                    Layout.fillWidth: true
                    implicitHeight: 1
                    color: Theme.borderSubtle
                }
            }

            // 该分组下的独立快捷键行
            Repeater {
                model: sectionCol.modelData.items
                delegate: Rectangle {
                    id: scRow
                    required property var modelData

                    readonly property string scId: String(scRow.modelData.id || "")
                    readonly property string scScope: String(scRow.modelData.scope || "global")
                    readonly property string scTitle: String(scRow.modelData.title || "")
                    readonly property string scDesc: String(scRow.modelData.desc || "")
                    readonly property string scKey: String(scRow.modelData.key || "")
                    readonly property string scDefaultKey: String(scRow.modelData.defaultKey || "")
                    readonly property bool scEditable: scRow.modelData.editable === true
                    readonly property bool isCustomized: scRow.scEditable && scRow.scKey !== scRow.scDefaultKey
                    readonly property bool isRecording: shortcutsTab.recordingId === scRow.scId

                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    implicitHeight: 38
                    radius: Theme.radiusSm
                    antialiasing: true
                    color: {
                        if (scRow.isRecording) return Theme.accentSoft
                        if (rowHover.containsMouse) return Theme.bgHover
                        return "transparent"
                    }
                    border.width: scRow.isRecording ? 1 : 0
                    border.color: Theme.accent
                    Behavior on color { ColorAnimation { duration: Theme.animMicro } }

                    MouseArea {
                        id: rowHover
                        anchors.fill: parent
                        hoverEnabled: true
                        acceptedButtons: Qt.NoButton
                    }

                    RowLayout {
                        id: rowLayout
                        anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; leftMargin: 12; rightMargin: 10 }
                        spacing: 10

                        // 左侧：功能名称 + 作用域徽章（仅“全部”视图下显示）+ 已修改标记
                        RowLayout {
                            Layout.fillWidth: true
                            Layout.minimumWidth: 0
                            spacing: 6

                            MText {
                                text: scRow.scTitle
                                color: scRow.isRecording ? Theme.textPrimary : Theme.textBody
                                fontSize: Theme.fontSizeSm
                                fontWeight: (scRow.isRecording || scRow.isCustomized) ? Theme.weightEmphasis : Theme.weightRegular
                                elideRight: true
                            }

                            Rectangle {
                                visible: shortcutsTab.activeScopeFilter === "all"
                                implicitWidth: scopeBadgeLbl.implicitWidth + 10
                                implicitHeight: 18
                                radius: 9
                                color: scRow.scScope === "board" ? Theme.accentSoft : Theme.bgChip
                                MText {
                                    id: scopeBadgeLbl
                                    anchors.centerIn: parent
                                    text: ShortcutRegistry.scopeLabel(scRow.scScope)
                                    color: scRow.scScope === "board" ? Theme.accentText : Theme.textMuted
                                    fontSize: Theme.fontSizeXs
                                }
                            }

                            Rectangle {
                                visible: scRow.isCustomized
                                implicitWidth: modLbl.implicitWidth + 10
                                implicitHeight: 18
                                radius: 9
                                color: Theme.accentSoft
                                MText {
                                    id: modLbl
                                    anchors.centerIn: parent
                                    text: "已修改"
                                    color: Theme.accentText
                                    fontSize: Theme.fontSizeXs
                                }
                            }

                            Item { Layout.fillWidth: true }
                        }

                        // 右侧：单键恢复默认按钮（仅自定义项按需实例化，未改项零 MButton 开销）
                        Loader {
                            active: scRow.isCustomized && !scRow.isRecording
                            visible: active
                            sourceComponent: Component {
                                MButton {
                                    text: "重置"
                                    compact: true
                                    pill: true
                                    variant: "ghost"
                                    onClicked: {
                                        ShortcutRegistry.resetShortcut(scRow.scId)
                                        AppShellController.showToast("已恢复「" + scRow.scTitle + "」默认快捷键", "info")
                                    }
                                }
                            }
                        }

                        // 右侧：可点击录制的键帽按钮（或不可修改项的固定键帽）
                        Rectangle {
                            id: keycapBtn
                            implicitWidth: Math.max(88, keycapTxt.implicitWidth + 20)
                            implicitHeight: 26
                            radius: 7
                            antialiasing: true
                            color: {
                                if (scRow.isRecording) return Theme.accentSoft
                                if (!scRow.scEditable) return "transparent"
                                if (keycapMouse.containsMouse) return Theme.bgPressed
                                return Theme.bgChip
                            }
                            border.width: scRow.scEditable ? 1 : 0
                            border.color: {
                                if (scRow.isRecording) return Theme.accent
                                if (keycapMouse.containsMouse || scRow.isCustomized) return Theme.accentRing
                                return Theme.borderSubtle
                            }
                            Behavior on color { ColorAnimation { duration: 110 } }
                            Behavior on border.color { ColorAnimation { duration: 110 } }

                            MText {
                                id: keycapTxt
                                anchors.centerIn: parent
                                text: scRow.isRecording
                                    ? "按下新快捷键..."
                                    : ShortcutRegistry.formatDisplay(scRow.scKey)
                                color: {
                                    if (scRow.isRecording) return Theme.accentText
                                    if (!scRow.scEditable) return Theme.textMuted
                                    if (scRow.isCustomized) return Theme.accentText
                                    return Theme.textPrimary
                                }
                                fontSize: Theme.fontSizeXs
                                fontWeight: scRow.isRecording || scRow.isCustomized ? Theme.weightEmphasis : Theme.weightRegular
                                fontFamily: scRow.isRecording ? Theme.fontFamilyUI : Theme.fontMono
                            }

                            MouseArea {
                                id: keycapMouse
                                anchors.fill: parent
                                enabled: scRow.scEditable
                                hoverEnabled: true
                                cursorShape: scRow.scEditable ? Qt.PointingHandCursor : Qt.ArrowCursor
                                onEntered: {
                                    shortcutsTab.hoveredKeycapItem = keycapBtn
                                    shortcutsTab.hoveredKeycapTip = scRow.scEditable
                                        ? ("点击修改" + (scRow.isCustomized ? ("（默认：" + ShortcutRegistry.formatDisplay(scRow.scDefaultKey) + "）") : ""))
                                        : "不可修改"
                                }
                                onExited: {
                                    if (shortcutsTab.hoveredKeycapItem === keycapBtn) {
                                        shortcutsTab.hoveredKeycapItem = null
                                    }
                                }
                                onClicked: shortcutsTab.beginRecording(scRow.scId)
                            }
                        }
                    }
                }
            }
        }
    }

    // 搜索无结果提示
    Item {
        Layout.fillWidth: true
        visible: shortcutsTab.groupedSections.length === 0
        implicitHeight: 84

        MText {
            anchors.centerIn: parent
            text: "未找到匹配的快捷键"
            color: Theme.textMuted
            fontSize: Theme.fontSizeSm
        }
    }
}
