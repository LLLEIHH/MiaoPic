pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Dialogs
import QtQuick.Layouts
import MiaoPic

Rectangle {
    id: bar

    // 供 AppShellController 识别：点击本容器外部时自动退出文本编辑态
    property bool omniBarFocusContainer: true
    property string scopeRaw: ""
    property string scopeLabel: ""
    property var committedTokens: []
    property bool syncingExternal: false

    readonly property bool inputFocused: input.activeFocus
    readonly property string pendingText: input.text
    readonly property bool visualQueryMode: bar.isVisualText(input.text)
    readonly property bool visualBusy: AiMcpController.nlSearching || AiMcpController.imageSearching
    readonly property bool hasQuery: bar.scopeRaw.length > 0
        || bar.committedTokens.length > 0
        || input.text.trim().length > 0

    signal submitted(string fullQuery)
    signal requestSaveSmartFolder(string fullQuery)

    function isVisualText(s: string): bool {
        const t = (s || "").trim()
        return t.startsWith("?") || t.startsWith("？")
    }

    function currentOmniFilterText(): string {
        const parts = []
        if (bar.scopeRaw.length > 0) parts.push(bar.scopeRaw)
        for (let i = 0; i < bar.committedTokens.length; ++i) {
            parts.push(bar.committedTokens[i].raw)
        }
        return parts.join(" ")
    }

    function openImageSearchPicker(): void {
        imageSearchFileDialog.open()
    }

    function runClipboardImageSearch(): void {
        AiMcpController.runClipboardImageSearch(bar.currentOmniFilterText())
    }

    function focusInput(): void {
        input.forceActiveFocus()
    }

    function blurInput(): void {
        input.focus = false
    }

    function hasUnclosedQuote(s: string): bool {
        let count = 0
        for (let i = 0; i < s.length; ++i) {
            if (s.charAt(i) === "\"") count++
        }
        return (count % 2) === 1
    }

    function fullQueryText(): string {
        const parts = []
        if (bar.scopeRaw.length > 0) {
            parts.push(bar.scopeRaw)
        }
        for (let i = 0; i < bar.committedTokens.length; ++i) {
            parts.push(bar.committedTokens[i].raw)
        }
        const pending = input.text.trim()
        if (pending.length > 0) {
            parts.push(pending)
        }
        return parts.join(" ")
    }

    function scheduleLiveSearch(immediate: bool): void {
        if (bar.syncingExternal) return
        if (immediate) {
            liveSearchTimer.stop()
            bar.dispatchSearch()
        } else {
            liveSearchTimer.restart()
        }
    }

    function dispatchSearch(): void {
        const q = bar.fullQueryText().trim()
        if (q.length === 0) {
            LibraryController.clearSearchQuery()
        } else {
            AppShellController.activePage = "gallery"
            LibraryController.setSearchQuery(q)
        }
    }

    // 幂等提交：始终先清空 input.text，彻底杜绝 Space 键与 textEdited 重复提交；IME 组合态绝不打断
    function commitCurrent(forceCommit: bool): void {
        if (input.preeditText.length > 0) {
            return
        }
        const raw = input.text.trim()
        if (raw.length === 0) {
            input.text = ""
            return
        }
        if (!forceCommit && bar.hasUnclosedQuote(raw)) {
            return
        }
        input.text = ""

        const parsed = SearchController.parseQuery(raw)
        if (parsed && parsed.scopeRaw && String(parsed.scopeRaw).length > 0) {
            bar.scopeRaw = String(parsed.scopeRaw)
            bar.scopeLabel = String(parsed.scopeLabel || "")
        }
        const newTerms = (parsed && parsed.terms) ? parsed.terms : []
        if (newTerms.length > 0) {
            const list = bar.committedTokens.slice()
            for (let i = 0; i < newTerms.length; ++i) {
                list.push(newTerms[i])
            }
            bar.committedTokens = list
        }
        bar.scheduleLiveSearch(forceCommit)
    }

    // 供提示浮层点击插入指令或预设色值（如 "C=暖黄" / "A/" / "T=" / "?"）
    function applyHint(insertText: string): void {
        const val = insertText.trim()
        if (val.length === 0) return
        if (val === "?" || val === "？") {
            if (!bar.isVisualText(input.text)) {
                input.text = "?" + input.text.trimStart()
            }
            input.cursorPosition = input.text.length
            input.forceActiveFocus()
            return
        }
        if (val.endsWith("=")) {
            input.text = val
            input.cursorPosition = val.length
            input.forceActiveFocus()
            return
        }
        if (bar.visualQueryMode) {
            const parsed = SearchController.parseQuery(val)
            if (parsed && parsed.scopeRaw && String(parsed.scopeRaw).length > 0) {
                bar.scopeRaw = String(parsed.scopeRaw)
                bar.scopeLabel = String(parsed.scopeLabel || "")
            }
            const newTerms = (parsed && parsed.terms) ? parsed.terms : []
            if (newTerms.length > 0) {
                const list = bar.committedTokens.slice()
                for (let i = 0; i < newTerms.length; ++i) list.push(newTerms[i])
                bar.committedTokens = list
            }
            input.forceActiveFocus()
            return
        }
        input.text = val
        bar.commitCurrent(true)
        input.forceActiveFocus()
    }

    // 从智能文件夹或外部同步回显胶囊（不反向触发重复搜索）
    function loadQueryText(queryText: string): void {
        bar.syncingExternal = true
        liveSearchTimer.stop()
        const q = (queryText || "").trim()
        if (q.length === 0) {
            bar.scopeRaw = ""
            bar.scopeLabel = ""
            bar.committedTokens = []
            input.text = ""
        } else {
            const parsed = SearchController.parseQuery(q)
            bar.scopeRaw = (parsed && parsed.scopeRaw) ? String(parsed.scopeRaw) : ""
            bar.scopeLabel = (parsed && parsed.scopeLabel) ? String(parsed.scopeLabel) : ""
            bar.committedTokens = (parsed && parsed.terms) ? parsed.terms : []
            input.text = ""
        }
        bar.syncingExternal = false
    }

    function removeTokenAt(index: int): void {
        if (index < 0 || index >= bar.committedTokens.length) return
        const list = bar.committedTokens.slice()
        list.splice(index, 1)
        bar.committedTokens = list
        input.forceActiveFocus()
        bar.scheduleLiveSearch(true)
    }

    function clearScope(): void {
        bar.scopeRaw = ""
        bar.scopeLabel = ""
        input.forceActiveFocus()
        bar.scheduleLiveSearch(true)
    }

    function clearAll(): void {
        liveSearchTimer.stop()
        bar.scopeRaw = ""
        bar.scopeLabel = ""
        bar.committedTokens = []
        input.text = ""
        AiMcpController.clearNlSearchBanner()
        if (LibraryController.similarActive) LibraryController.clearSimilarFilter()
        LibraryController.clearSearchQuery()
    }

    Timer {
        id: liveSearchTimer
        interval: 160
        repeat: false
        onTriggered: bar.dispatchSearch()
    }

    property string lastSmartFolderId: ""

    Connections {
        target: LibraryController
        function onFilterChanged(): void {
            if (LibraryController.activeSection === "smart" && LibraryController.activeSmartFolderId.length > 0) {
                if (LibraryController.activeSmartFolderId !== bar.lastSmartFolderId) {
                    bar.lastSmartFolderId = LibraryController.activeSmartFolderId
                    bar.loadQueryText(LibraryController.smartFolderQuery(LibraryController.activeSmartFolderId))
                }
            } else {
                bar.lastSmartFolderId = ""
                if (!LibraryController.searchActive && bar.hasQuery && !input.activeFocus
                    && !(LibraryController.similarActive && LibraryController.similarMode === "visual-text")) {
                    bar.loadQueryText("")
                }
            }
        }
    }

    implicitHeight: 32
    radius: Theme.radiusSm
    color: input.activeFocus ? Theme.bgInputFocus : (omniHover.hovered ? Theme.bgInputHover : Theme.bgInput)
    border.width: 1
    border.color: input.activeFocus ? Theme.accent : (omniHover.hovered ? Theme.borderStrong : Theme.borderSubtle)

    Behavior on color { ColorAnimation { duration: Theme.animMicro } }
    Behavior on border.color { ColorAnimation { duration: Theme.animMicro } }

    HoverHandler { id: omniHover }

    // 聚焦态极细柔和外环（与 MTextField 保持一致）
    Rectangle {
        anchors { fill: parent; margins: -2 }
        z: -1
        radius: bar.radius + 2
        color: "transparent"
        border.width: 2
        border.color: Theme.accentRing
        opacity: input.activeFocus ? 0.60 : 0.0
        Behavior on opacity { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }
    }

    RowLayout {
        anchors.fill: parent
        anchors.leftMargin: 10
        anchors.rightMargin: 8
        spacing: 6

        MIcon {
            Layout.alignment: Qt.AlignVCenter
            name: (bar.visualQueryMode || bar.visualBusy) ? "smart" : "search"
            size: 16
            color: (bar.visualQueryMode || bar.visualBusy || input.activeFocus) ? Theme.accentText : Theme.textMuted
        }

        // 作用域胶囊（A/ 全局库 · ./ 仅当前层 · B/ 白板）
        MPill {
            Layout.alignment: Qt.AlignVCenter
            visible: bar.scopeRaw.length > 0
            prefix: "域"
            label: bar.scopeRaw === "A/" ? "全局库" : (bar.scopeRaw === "./" ? "仅当前层" : "白板")
            removable: true
            active: true
            onRemoved: bar.clearScope()
        }

        // 已提交胶囊（由 Rust 词法器单一真源产出：支持色点预览与琥珀色语法降级提示）
        Row {
            id: tokenRow
            Layout.alignment: Qt.AlignVCenter
            spacing: 4
            visible: bar.committedTokens.length > 0

            Repeater {
                model: bar.committedTokens
                delegate: Rectangle {
                    id: cap
                    required property var modelData
                    required property int index
                    readonly property bool isIssue: cap.modelData.kind === "issue"
                    readonly property string swatchHex: cap.modelData.colorHex ? String(cap.modelData.colorHex) : ""

                    implicitWidth: capRow.implicitWidth + 12
                    implicitHeight: 20
                    radius: Theme.radiusXs
                    color: cap.isIssue ? Theme.bgChip : Theme.accentSoft
                    border.width: 1
                    border.color: cap.isIssue ? Theme.statusBusy : Theme.accentRing

                    RowLayout {
                        id: capRow
                        anchors.centerIn: parent
                        spacing: 4

                        Rectangle {
                            visible: cap.swatchHex.length > 0
                            implicitWidth: 8
                            implicitHeight: 8
                            radius: 4
                            color: cap.swatchHex.length > 0 ? cap.swatchHex : "transparent"
                            border.width: 1
                            border.color: Theme.borderSubtle
                        }

                        MText {
                            visible: cap.modelData.prefix && String(cap.modelData.prefix).length > 0
                            text: cap.modelData.prefix ? String(cap.modelData.prefix) : ""
                            color: cap.isIssue ? Theme.statusBusy : Theme.syntaxText
                            fontSize: Theme.fontSizeXs
                            fontWeight: Theme.weightRegular
                        }

                        MText {
                            text: cap.modelData.label ? String(cap.modelData.label) : String(cap.modelData.raw || "")
                            color: cap.isIssue ? Theme.statusBusy : Theme.textEmphasis
                            fontSize: Theme.fontSizeXs
                            fontWeight: Theme.weightEmphasis
                        }

                        MText {
                            text: "×"
                            color: rmCap.containsMouse ? Theme.textPrimary : Theme.textMuted
                            fontSize: Theme.fontSizeXs

                            MouseArea {
                                id: rmCap
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: bar.removeTokenAt(cap.index)
                            }
                        }
                    }
                }
            }
        }

        // 活跃 TextInput 永远不被卸载，杜绝中文 IME 与键盘输入焦点丢失
        Item {
            Layout.fillWidth: true
            Layout.fillHeight: true

            TextInput {
                id: input
                anchors.fill: parent
                verticalAlignment: TextInput.AlignVCenter
                selectByMouse: true
                color: Theme.textBody
                selectionColor: Theme.textSelectionBg
                selectedTextColor: Theme.textSelectionFg
                font.family: Theme.fontFamily
                font.pixelSize: Theme.fontSizeMd
                font.weight: Theme.weightRegular
                font.hintingPreference: Font.PreferNoHinting
                clip: true

                onTextEdited: {
                    if (input.preeditText.length > 0) {
                        return
                    }
                    if (bar.visualQueryMode) {
                        liveSearchTimer.stop()
                        return
                    }
                    if (input.text.endsWith(" ") && !bar.hasUnclosedQuote(input.text.trim())) {
                        bar.commitCurrent(false)
                    } else {
                        bar.scheduleLiveSearch(false)
                    }
                }

                Keys.onSpacePressed: (event) => {
                    if (bar.visualQueryMode) {
                        return
                    }
                    if (input.preeditText.length === 0
                        && input.text.trim().length > 0
                        && !bar.hasUnclosedQuote(input.text.trim())) {
                        bar.commitCurrent(false)
                        event.accepted = true
                    }
                }

                Keys.onPressed: (event) => {
                    if ((event.modifiers & Qt.ControlModifier) && event.key === Qt.Key_V
                        && LibraryController.libraryOpen
                        && AiMcpController.clipboardHasImageOrImageFile()) {
                        event.accepted = true
                        input.focus = false
                        AppShellController.requestCanvasFocus()
                        bar.runClipboardImageSearch()
                        return
                    }
                    if (event.key === Qt.Key_Backspace && input.text.length === 0 && input.preeditText.length === 0) {
                        if (bar.committedTokens.length > 0) {
                            const list = bar.committedTokens.slice()
                            const last = list.pop()
                            bar.committedTokens = list
                            input.text = String(last.raw || "")
                            input.cursorPosition = input.text.length
                            bar.scheduleLiveSearch(false)
                            event.accepted = true
                        } else if (bar.scopeRaw.length > 0) {
                            bar.clearScope()
                            event.accepted = true
                        }
                    } else if (event.key === Qt.Key_Return || event.key === Qt.Key_Enter) {
                        if (input.preeditText.length === 0) {
                            if (!bar.visualQueryMode) {
                                bar.commitCurrent(true)
                            } else {
                                liveSearchTimer.stop()
                            }
                            const q = bar.fullQueryText().trim()
                            bar.submitted(q)
                            input.focus = false
                            AppShellController.requestCanvasFocus()
                            event.accepted = true
                        }
                    } else if (event.key === Qt.Key_Escape) {
                        input.focus = false
                        AppShellController.requestCanvasFocus()
                        event.accepted = true
                    }
                }
            }

            MText {
                anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter }
                visible: input.text.length === 0 && input.preeditText.length === 0
                    && bar.committedTokens.length === 0 && bar.scopeRaw.length === 0
                text: "搜索素材、筛选（F=PNG C=暖黄），或输入 ?描述画面搜图…"
                color: Theme.textMuted
                fontSize: Theme.fontSizeXs
                fontWeight: Theme.weightRegular
                elideRight: true
            }
        }

        // 视觉搜图提示胶囊
        Rectangle {
            Layout.alignment: Qt.AlignVCenter
            visible: bar.visualQueryMode || bar.visualBusy
            implicitWidth: Math.ceil(visualModeLbl.implicitWidth) + 10
            implicitHeight: 20
            radius: Theme.radiusXs
            color: Theme.accentSoft
            border.width: 1
            border.color: Theme.accentRing

            MText {
                id: visualModeLbl
                anchors.centerIn: parent
                text: bar.visualBusy ? "搜图中…" : "回车搜图"
                color: Theme.accentText
                fontSize: Theme.fontSizeXs
                fontWeight: Theme.weightEmphasis
            }
        }

        // 快捷键提示胶囊
        Rectangle {
            Layout.alignment: Qt.AlignVCenter
            visible: !bar.hasQuery && !input.activeFocus && !bar.visualBusy
            implicitWidth: Math.ceil(kbdLbl.implicitWidth) + 10
            implicitHeight: 20
            radius: Theme.radiusXs
            color: Theme.bgChip
            border.width: 1
            border.color: Theme.borderSubtle

            MText {
                id: kbdLbl
                anchors.centerIn: parent
                text: "Ctrl K"
                color: Theme.textMuted
                fontSize: Theme.fontSizeXs
            }
        }

        // 以图搜图按钮（选择本地图片或粘贴剪贴板图片）
        MIconButton {
            id: imageSearchBtn
            Layout.alignment: Qt.AlignVCenter
            visible: LibraryController.libraryOpen
            iconName: "image-search"
            iconSize: 15
            buttonSize: 22
            tooltipText: "以图搜图（选择本地图片或粘贴截图）"
            onClicked: imageSearchMenu.popup(imageSearchBtn, 0, imageSearchBtn.height + 6)
        }

        MIconButton {
            Layout.alignment: Qt.AlignVCenter
            visible: bar.hasQuery && !bar.visualQueryMode && LibraryController.libraryOpen && !LibraryController.readOnly
            iconName: "smart"
            tooltipText: "存为智能文件夹"
            buttonSize: 20
            onClicked: bar.requestSaveSmartFolder(bar.fullQueryText())
        }

        MIconButton {
            Layout.alignment: Qt.AlignVCenter
            visible: bar.hasQuery
            iconText: "✕"
            tooltipText: "清空搜索"
            buttonSize: 20
            onClicked: bar.clearAll()
        }
    }

    MContextMenu {
        id: imageSearchMenu
        autoFitWidth: true

        MContextMenuItem {
            text: "选择本地图片搜图…"
            onTriggered: imageSearchFileDialog.open()
        }
        MContextMenuItem {
            text: "使用剪贴板图片搜图"
            shortcutHint: "Ctrl+V"
            onTriggered: bar.runClipboardImageSearch()
        }
    }

    FileDialog {
        id: imageSearchFileDialog
        title: "选择用于以图搜图的图片"
        nameFilters: [
            "图片文件 (*.png *.jpg *.jpeg *.webp *.bmp *.gif *.tif *.tiff *.psd *.psb *.heic *.heif *.avif *.jxl *.dng *.cr2 *.arw *.nef *.hdr *.exr *.tga *.ico *.qoi)",
            "所有文件 (*)"
        ]
        onAccepted: AiMcpController.runImageFileSearch(String(selectedFile), bar.currentOmniFilterText())
    }
}
