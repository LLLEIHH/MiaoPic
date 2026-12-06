// BoardTextDockBar.qml — 白板文字选中态上方悬浮磨砂玻璃 Dock 栏（对标 BottomDock 视觉语言）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: dockRoot

    property Item backdropSource: null
    property real viewportX: 0.0
    property real viewportY: 0.0
    property real canvasZoom: 1.0
    property real topSafeMargin: 72.0

    property string openPopover: "" // "" | "weight" | "textColor" | "bgBox"
    property bool textColorCustomExpanded: false
    property int glassEpoch: 0

    readonly property bool writable: !LibraryController.readOnly && BoardController.hasSelectedTextNode
    readonly property int curFontSize: BoardController.activeTextFontSize
    readonly property bool curBold: BoardController.activeTextBold
    readonly property bool curItalic: BoardController.activeTextItalic
    readonly property bool curUnderline: BoardController.activeTextUnderline
    readonly property int curWeight: BoardController.activeTextFontWeight
    readonly property string curTextColor: BoardController.activeTextColor
    readonly property string curBgColor: BoardController.activeTextBgColor
    readonly property int curBgOpacityPercent: BoardController.activeTextBgOpacityPercent
    readonly property int curBgRadius: BoardController.activeTextBgRadius
    readonly property color effectiveTextColor: curTextColor.length > 0 ? curTextColor : Theme.textPrimary
    readonly property color effectiveBgBase: curBgColor.length > 0 ? curBgColor : Theme.bgElevated
    readonly property color effectiveBgPreview: Qt.rgba(
        effectiveBgBase.r, effectiveBgBase.g, effectiveBgBase.b,
        Math.max(0.0, Math.min(1.0, curBgOpacityPercent / 100.0))
    )

    readonly property var textColorPresets: [
        { name: "纯白", hex: "#F4F4F7" },
        { name: "雾灰", hex: "#A1A1AA" },
        { name: "炭黑", hex: "#18181B" },
        { name: "珊瑚红", hex: "#EF4444" },
        { name: "琥珀橙", hex: "#F59E0B" },
        { name: "翡翠绿", hex: "#10B981" },
        { name: "晴空蓝", hex: "#3B82F6" },
        { name: "靛罗紫", hex: "#8B5CF6" }
    ]

    function weightShortName(w: int): string {
        if (w < 150) return "极细"
        if (w < 250) return "纤细"
        if (w < 350) return "细体"
        if (w < 450) return "常规"
        if (w < 550) return "中等"
        if (w < 650) return "半粗"
        if (w < 750) return "粗体"
        if (w < 850) return "特粗"
        return "黑体"
    }

    function togglePopover(name: string): void {
        if (dockRoot.openPopover === name) {
            dockRoot.closePopovers()
        } else {
            BoardController.commitStyleEdit()
            dockRoot.textColorCustomExpanded = false
            dockRoot.openPopover = name
            dockRoot.glassEpoch += 1
        }
    }

    function closePopovers(): void {
        if (dockRoot.openPopover.length > 0) {
            BoardController.commitStyleEdit()
        }
        dockRoot.openPopover = ""
        dockRoot.textColorCustomExpanded = false
    }

    function commitFontSizeInput(): void {
        const raw = fontSizeInput.text.trim()
        const parsed = parseInt(raw, 10)
        if (!isNaN(parsed)) {
            const clamped = Math.max(8, Math.min(200, parsed))
            if (clamped !== dockRoot.curFontSize) {
                BoardController.setSelectedTextFontSize(clamped)
            }
            fontSizeInput.text = String(clamped)
        } else {
            fontSizeInput.text = String(dockRoot.curFontSize)
        }
    }

    function syncFontSizeInput(): void {
        if (!fontSizeInput.activeFocus) {
            fontSizeInput.text = String(dockRoot.curFontSize)
        }
    }

    onCurFontSizeChanged: syncFontSizeInput()
    onVisibleChanged: {
        if (!visible) {
            dockRoot.closePopovers()
        } else {
            dockRoot.syncFontSizeInput()
            dockRoot.glassEpoch += 1
        }
    }
    onXChanged: if (visible) dockRoot.glassEpoch += 1
    onYChanged: if (visible) dockRoot.glassEpoch += 1

    Connections {
        target: BoardController
        function onActiveTextStyleChanged(): void {
            dockRoot.syncFontSizeInput()
        }
    }

    implicitWidth: dockRow.implicitWidth + 22
    implicitHeight: 46
    width: implicitWidth
    height: implicitHeight

    // 实时跟随选中文字框（默认悬浮于文字框正上方 12px，顶部空间不足时自动翻转至下方）
    readonly property rect worldBox: BoardController.selectedTextWorldRect
    readonly property real screenLeft: dockRoot.viewportX + worldBox.x * dockRoot.canvasZoom
    readonly property real screenTop: dockRoot.viewportY + worldBox.y * dockRoot.canvasZoom
    readonly property real screenWidth: worldBox.width * dockRoot.canvasZoom
    readonly property real screenHeight: worldBox.height * dockRoot.canvasZoom
    readonly property real preferredX: screenLeft + (screenWidth - dockRoot.width) * 0.5
    readonly property real preferredTopY: screenTop - dockRoot.height - 12
    readonly property real preferredBottomY: screenTop + screenHeight + 12
    readonly property real minY: dockRoot.topSafeMargin + 48

    x: parent ? Math.max(12, Math.min(Math.max(12, parent.width - dockRoot.width - 12), Math.round(preferredX))) : 0
    y: {
        if (!parent) return 0
        const maxY = Math.max(dockRoot.minY, parent.height - dockRoot.height - 12)
        const cand = (preferredTopY >= dockRoot.minY) ? preferredTopY : preferredBottomY
        return Math.max(dockRoot.minY, Math.min(maxY, Math.round(cand)))
    }

    // 磨砂玻璃胶囊基座（与 BottomDock 视觉语言保持一致）
    GlassSurface {
        anchors.fill: parent
        backdropSource: dockRoot.backdropSource
        captureEpoch: dockRoot.glassEpoch
        tintColor: Theme.glassHud
        borderColor: Theme.borderHud
        cornerRadius: Theme.radiusDock
        enableShadow: true
        enableHighlight: true
    }

    // 拦截悬浮栏主体点击，避免误触下方画布清除文字框选中态
    MouseArea {
        anchors.fill: parent
        acceptedButtons: Qt.AllButtons
        onPressed: (m) => {
            if (fontSizeInput.activeFocus) {
                dockRoot.commitFontSizeInput()
                dockRoot.forceActiveFocus()
            }
            m.accepted = true
        }
    }

    RowLayout {
        id: dockRow
        anchors.centerIn: parent
        spacing: 7

        // ═══ 1. 字号可编辑数字输入组（− / 输入数字 / +） ═══
        Rectangle {
            id: fontSizeGroup
            implicitWidth: sizeRow.implicitWidth + 6
            implicitHeight: 30
            radius: Theme.radiusSm
            color: Theme.bgChip
            border.width: 1
            border.color: fontSizeInput.activeFocus ? Theme.accent : Theme.borderSubtle

            RowLayout {
                id: sizeRow
                anchors.centerIn: parent
                spacing: 2

                Rectangle {
                    implicitWidth: 22
                    implicitHeight: 24
                    radius: Theme.radiusXs
                    color: (sizeMinusMouse.containsMouse && dockRoot.writable) ? Theme.bgHover : "transparent"

                    MText {
                        anchors.centerIn: parent
                        text: "−"
                        color: dockRoot.writable ? Theme.textPrimary : Theme.textMuted
                        fontSize: Theme.fontSizeSm
                        fontWeight: Theme.weightEmphasis
                    }

                    MouseArea {
                        id: sizeMinusMouse
                        anchors.fill: parent
                        enabled: dockRoot.writable && dockRoot.curFontSize > 8
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: BoardController.setSelectedTextFontSize(dockRoot.curFontSize - 1)
                    }
                }

                Item {
                    implicitWidth: 44
                    implicitHeight: 24

                    TextInput {
                        id: fontSizeInput
                        objectName: "fontSizeInput"
                        anchors.fill: parent
                        anchors.rightMargin: 12
                        horizontalAlignment: TextInput.AlignHCenter
                        verticalAlignment: TextInput.AlignVCenter
                        selectByMouse: true
                        readOnly: !dockRoot.writable
                        maximumLength: 3
                        color: Theme.textPrimary
                        selectionColor: Theme.textSelectionBg
                        selectedTextColor: Theme.textSelectionFg
                        font.family: Theme.fontFamilyUI
                        font.pixelSize: Theme.fontSizeXs
                        font.variableAxes: Theme.fontAxesEmphasis
                        validator: IntValidator { bottom: 8; top: 200 }
                        clip: true

                        Binding {
                            target: fontSizeInput
                            property: "text"
                            value: String(dockRoot.curFontSize)
                            when: !fontSizeInput.activeFocus
                            restoreMode: Binding.RestoreNone
                        }

                        onAccepted: {
                            dockRoot.commitFontSizeInput()
                            focus = false
                        }
                        onEditingFinished: dockRoot.commitFontSizeInput()
                        Keys.onEscapePressed: {
                            text = String(dockRoot.curFontSize)
                            focus = false
                        }
                        Keys.onUpPressed: BoardController.setSelectedTextFontSize(dockRoot.curFontSize + 1)
                        Keys.onDownPressed: BoardController.setSelectedTextFontSize(dockRoot.curFontSize - 1)
                    }

                    MText {
                        anchors.right: parent.right
                        anchors.verticalCenter: parent.verticalCenter
                        text: "px"
                        color: Theme.textMuted
                        fontSize: 10
                        fontWeight: Theme.weightRegular
                    }
                }

                Rectangle {
                    implicitWidth: 22
                    implicitHeight: 24
                    radius: Theme.radiusXs
                    color: (sizePlusMouse.containsMouse && dockRoot.writable) ? Theme.bgHover : "transparent"

                    MText {
                        anchors.centerIn: parent
                        text: "+"
                        color: dockRoot.writable ? Theme.textPrimary : Theme.textMuted
                        fontSize: Theme.fontSizeSm
                        fontWeight: Theme.weightEmphasis
                    }

                    MouseArea {
                        id: sizePlusMouse
                        anchors.fill: parent
                        enabled: dockRoot.writable && dockRoot.curFontSize < 200
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: BoardController.setSelectedTextFontSize(dockRoot.curFontSize + 1)
                    }
                }
            }
        }

        Rectangle { implicitWidth: 1; implicitHeight: 20; color: Theme.borderSubtle }

        // ═══ 2. 字重按钮 + 向上弹出磨砂菜单（预设字重 + 滑块） ═══
        Rectangle {
            id: weightBtn
            objectName: "weightMenuBtn"
            readonly property bool isOpen: dockRoot.openPopover === "weight"

            implicitWidth: weightBtnRow.implicitWidth + 14
            implicitHeight: 30
            radius: Theme.radiusSm
            color: weightBtn.isOpen
                ? Theme.accentSoft
                : ((weightBtnMouse.containsMouse && dockRoot.writable) ? Theme.bgHover : Theme.bgChip)
            border.width: 1
            border.color: weightBtn.isOpen ? Theme.accentRing : Theme.borderSubtle

            Behavior on color { ColorAnimation { duration: Theme.animFast } }

            RowLayout {
                id: weightBtnRow
                anchors.centerIn: parent
                spacing: 4

                MText {
                    id: weightBtnLabel
                    objectName: "weightBtnLabel"
                    text: dockRoot.weightShortName(dockRoot.curWeight) + " " + dockRoot.curWeight
                    color: weightBtn.isOpen ? Theme.accentText : Theme.textPrimary
                    fontSize: Theme.fontSizeXs
                    fontWeight: Theme.weightEmphasis
                }

                MText {
                    text: weightBtn.isOpen ? "▴" : "▾"
                    color: weightBtn.isOpen ? Theme.accentText : Theme.textSecondary
                    fontSize: 10
                }
            }

            MouseArea {
                id: weightBtnMouse
                anchors.fill: parent
                enabled: dockRoot.writable
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                onClicked: dockRoot.togglePopover("weight")
            }

            MTooltip { visible: weightBtnMouse.containsMouse && !weightBtn.isOpen; text: "选择预设字重或滑动微调字重" }

            BoardTextWeightPopover {
                id: weightPopover
                objectName: "weightPopover"
                anchors.horizontalCenter: parent.horizontalCenter
                y: (dockRoot.y >= weightPopover.implicitHeight + 12)
                    ? (-weightPopover.implicitHeight - 2)
                    : (parent.height + 6)
                z: 25
                open: weightBtn.isOpen
                backdropSource: dockRoot.backdropSource
                glassEpoch: dockRoot.glassEpoch
                currentWeight: dockRoot.curWeight
                writable: dockRoot.writable
                onPresetChosen: (w) => {
                    BoardController.setSelectedTextFontWeight(w, false)
                    dockRoot.closePopovers()
                }
                onDragStarted: BoardController.beginSelectedTextStyleEdit()
                onWeightPreviewed: (w) => BoardController.setSelectedTextFontWeight(w, true)
                onDragFinished: BoardController.commitStyleEdit()
            }
        }

        Rectangle { implicitWidth: 1; implicitHeight: 20; color: Theme.borderSubtle }

        // ═══ 3. 加粗 B / 斜体 I / 下划线 U ═══
        RowLayout {
            spacing: 4

            Rectangle {
                implicitWidth: 28
                implicitHeight: 28
                radius: Theme.radiusSm
                color: dockRoot.curBold
                    ? Theme.accentSoft
                    : ((boldMouse.containsMouse && dockRoot.writable) ? Theme.bgHover : "transparent")
                border.width: dockRoot.curBold ? 1 : 0
                border.color: Theme.accentRing

                Behavior on color { ColorAnimation { duration: Theme.animFast } }

                Text {
                    anchors.centerIn: parent
                    text: "B"
                    color: dockRoot.curBold ? Theme.accentText : Theme.textPrimary
                    renderType: Text.NativeRendering
                    font.family: Theme.fontFamilyUI
                    font.pixelSize: Theme.fontSizeSm
                    font.variableAxes: ({ "wght": 750 })
                }

                MouseArea {
                    id: boldMouse
                    anchors.fill: parent
                    enabled: dockRoot.writable
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: BoardController.toggleSelectedTextBold()
                }
                MTooltip { visible: boldMouse.containsMouse; text: "加粗" }
            }

            Rectangle {
                implicitWidth: 28
                implicitHeight: 28
                radius: Theme.radiusSm
                color: dockRoot.curItalic
                    ? Theme.accentSoft
                    : ((italicMouse.containsMouse && dockRoot.writable) ? Theme.bgHover : "transparent")
                border.width: dockRoot.curItalic ? 1 : 0
                border.color: Theme.accentRing

                Behavior on color { ColorAnimation { duration: Theme.animFast } }

                Text {
                    anchors.centerIn: parent
                    text: "I"
                    color: dockRoot.curItalic ? Theme.accentText : Theme.textPrimary
                    renderType: Text.NativeRendering
                    font.family: Theme.fontFamilyUI
                    font.pixelSize: Theme.fontSizeSm
                    font.italic: true
                    font.variableAxes: ({ "wght": 600 })
                }

                MouseArea {
                    id: italicMouse
                    anchors.fill: parent
                    enabled: dockRoot.writable
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: BoardController.toggleSelectedTextItalic()
                }
                MTooltip { visible: italicMouse.containsMouse; text: "斜体" }
            }

            Rectangle {
                implicitWidth: 28
                implicitHeight: 28
                radius: Theme.radiusSm
                color: dockRoot.curUnderline
                    ? Theme.accentSoft
                    : ((underlineMouse.containsMouse && dockRoot.writable) ? Theme.bgHover : "transparent")
                border.width: dockRoot.curUnderline ? 1 : 0
                border.color: Theme.accentRing

                Behavior on color { ColorAnimation { duration: Theme.animFast } }

                Text {
                    anchors.centerIn: parent
                    text: "U"
                    color: dockRoot.curUnderline ? Theme.accentText : Theme.textPrimary
                    renderType: Text.NativeRendering
                    font.family: Theme.fontFamilyUI
                    font.pixelSize: Theme.fontSizeSm
                    font.underline: true
                    font.variableAxes: ({ "wght": 600 })
                }

                MouseArea {
                    id: underlineMouse
                    anchors.fill: parent
                    enabled: dockRoot.writable
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: BoardController.toggleSelectedTextUnderline()
                }
                MTooltip { visible: underlineMouse.containsMouse; text: "下划线" }
            }
        }

        Rectangle { implicitWidth: 1; implicitHeight: 20; color: Theme.borderSubtle }

        // ═══ 4. 文字颜色按钮 + 向上弹出磨砂色板 ═══
        Rectangle {
            id: textColorBtn
            readonly property bool isOpen: dockRoot.openPopover === "textColor"

            implicitWidth: 30
            implicitHeight: 30
            radius: Theme.radiusSm
            color: textColorBtn.isOpen
                ? Theme.accentSoft
                : ((textColorMouse.containsMouse && dockRoot.writable) ? Theme.bgHover : "transparent")
            border.width: textColorBtn.isOpen ? 1 : 0
            border.color: Theme.accentRing

            Behavior on color { ColorAnimation { duration: Theme.animFast } }

            Column {
                anchors.centerIn: parent
                spacing: 1

                MText {
                    anchors.horizontalCenter: parent.horizontalCenter
                    text: "A"
                    color: textColorBtn.isOpen ? Theme.accentText : Theme.textPrimary
                    fontSize: Theme.fontSizeSm
                    fontWeight: Theme.weightEmphasis
                }

                Rectangle {
                    anchors.horizontalCenter: parent.horizontalCenter
                    width: 14
                    height: 3
                    radius: 1.5
                    color: dockRoot.effectiveTextColor
                    border.width: 0.5
                    border.color: Theme.borderSubtle
                }
            }

            MouseArea {
                id: textColorMouse
                anchors.fill: parent
                enabled: dockRoot.writable
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                onClicked: dockRoot.togglePopover("textColor")
            }

            MTooltip { visible: textColorMouse.containsMouse && !textColorBtn.isOpen; text: "文字颜色" }

            // 向上弹出的文字颜色磨砂色板（顶部不足时自动翻转至下方防裁切）
            Item {
                id: textColorPopHost
                anchors.horizontalCenter: parent.horizontalCenter
                y: (dockRoot.y >= textColorPopHost.height + 12)
                    ? (-textColorPopHost.height - 2)
                    : (parent.height + 6)
                width: textColorCard.implicitWidth
                height: textColorCard.implicitHeight + 10
                visible: textColorBtn.isOpen || textColorCard.opacity > 0.01
                z: 25

                Item {
                    id: textColorCard
                    anchors.horizontalCenter: parent.horizontalCenter
                    y: textColorBtn.isOpen ? 0 : 8
                    opacity: textColorBtn.isOpen ? 1 : 0
                    enabled: textColorBtn.isOpen
                    implicitWidth: 274
                    implicitHeight: textColorCol.implicitHeight + 20
                    width: implicitWidth
                    height: implicitHeight

                    Behavior on y { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }
                    Behavior on opacity { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }

                    GlassSurface {
                        anchors.fill: parent
                        backdropSource: dockRoot.backdropSource
                        captureEpoch: dockRoot.glassEpoch + (dockRoot.textColorCustomExpanded ? 200 : 0)
                        tintColor: Theme.glassHud
                        borderColor: Theme.borderHud
                        cornerRadius: Theme.radiusSearch
                        enableShadow: true
                        enableHighlight: true
                    }

                    MouseArea {
                        anchors.fill: parent
                        acceptedButtons: Qt.AllButtons
                    }

                    ColumnLayout {
                        id: textColorCol
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.top: parent.top
                        anchors.margins: 10
                        spacing: 6

                        GlassColorSwatchRow {
                            Layout.fillWidth: true
                            label: "文字颜色"
                            currentColor: dockRoot.curTextColor
                            defaultSeedHex: Theme.isDark ? "#F4F4F7" : "#18181B"
                            swatches: dockRoot.textColorPresets
                            pickerExpanded: dockRoot.textColorCustomExpanded
                            writable: dockRoot.writable
                            onCustomToggleRequested: dockRoot.textColorCustomExpanded = !dockRoot.textColorCustomExpanded
                            onColorSelected: (hex) => BoardController.setSelectedTextColor(hex, false)
                            onDragStarted: BoardController.beginSelectedTextStyleEdit()
                            onColorPreviewed: (hex) => BoardController.setSelectedTextColor(hex, true)
                            onDragFinished: BoardController.commitStyleEdit()
                            onColorCommitted: (hex) => BoardController.setSelectedTextColor(hex, false)
                        }
                    }
                }
            }
        }

        Rectangle { implicitWidth: 1; implicitHeight: 20; color: Theme.borderSubtle }

        // ═══ 5. 文字底框按钮 + 向上弹出磨砂面板（颜色 / 透明度 / 圆角） ═══
        Rectangle {
            id: bgBoxBtn
            objectName: "bgBoxMenuBtn"
            readonly property bool isOpen: dockRoot.openPopover === "bgBox"

            implicitWidth: bgBtnRow.implicitWidth + 14
            implicitHeight: 30
            radius: Theme.radiusSm
            color: bgBoxBtn.isOpen
                ? Theme.accentSoft
                : ((bgBoxMouse.containsMouse && dockRoot.writable) ? Theme.bgHover : Theme.bgChip)
            border.width: 1
            border.color: bgBoxBtn.isOpen ? Theme.accentRing : Theme.borderSubtle

            Behavior on color { ColorAnimation { duration: Theme.animFast } }

            RowLayout {
                id: bgBtnRow
                anchors.centerIn: parent
                spacing: 5

                // 底框颜色/透明度/圆角微型实时预览
                Rectangle {
                    implicitWidth: 14
                    implicitHeight: 14
                    radius: Math.min(7, Math.round(dockRoot.curBgRadius * 0.28))
                    color: dockRoot.effectiveBgPreview
                    border.width: 1
                    border.color: Theme.borderStrong
                }

                MText {
                    text: "底框"
                    color: bgBoxBtn.isOpen ? Theme.accentText : Theme.textPrimary
                    fontSize: Theme.fontSizeXs
                    fontWeight: Theme.weightEmphasis
                }

                MText {
                    text: bgBoxBtn.isOpen ? "▴" : "▾"
                    color: bgBoxBtn.isOpen ? Theme.accentText : Theme.textSecondary
                    fontSize: 10
                }
            }

            MouseArea {
                id: bgBoxMouse
                anchors.fill: parent
                enabled: dockRoot.writable
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                onClicked: dockRoot.togglePopover("bgBox")
            }

            MTooltip { visible: bgBoxMouse.containsMouse && !bgBoxBtn.isOpen; text: "编辑文字底框颜色、透明度与圆角" }

            BoardTextBoxPopover {
                id: bgBoxPopover
                objectName: "bgBoxPopover"
                anchors.horizontalCenter: parent.horizontalCenter
                y: (dockRoot.y >= bgBoxPopover.implicitHeight + 12)
                    ? (-bgBoxPopover.implicitHeight - 2)
                    : (parent.height + 6)
                z: 25
                open: bgBoxBtn.isOpen
                backdropSource: dockRoot.backdropSource
                glassEpoch: dockRoot.glassEpoch
                bgColor: dockRoot.curBgColor
                bgOpacityPercent: dockRoot.curBgOpacityPercent
                bgRadius: dockRoot.curBgRadius
                writable: dockRoot.writable
            }
        }

        Rectangle { implicitWidth: 1; implicitHeight: 20; color: Theme.borderSubtle }

        // ═══ 6. 恢复默认样式 ═══
        MIconButton {
            iconText: "↺"
            tooltipText: "恢复默认文字与底框样式"
            buttonSize: 28
            enabled: dockRoot.writable
            onClicked: {
                dockRoot.closePopovers()
                BoardController.resetSelectedTextStyle()
            }
        }
    }
}
