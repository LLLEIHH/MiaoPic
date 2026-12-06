// FloatingInspector.qml — Monolith Glass 右侧 292px 悬浮玻璃检查器 HUD（支持图钉切换为推挤实底侧栏）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import MiaoPic

Item {
    id: inspectorRoot

    property Item backdropSource: null
    property bool pinnedMode: false
    property bool open: AppShellController.inspectorOpen
    property int selectedCount: 0
    property int selectedIndex: -1
    property string previewImageUrl: ""
    property string assetTitle: "未选中素材"
    property string assetDimensions: "—"
    property string assetFormat: "—"

    signal requestOpenLightbox()

    property string hoveredHex: ""
    readonly property var paletteExportModes: [
        { id: "css", lbl: "CSS" },
        { id: "json", lbl: "JSON" },
        { id: "hex", lbl: "HEX" }
    ]

    readonly property var detail: OrganizeController.activeDetail
    readonly property bool hasDetail: inspectorRoot.selectedCount === 1
        && detail !== null && detail !== undefined
        && detail.id !== undefined && String(detail.id).length > 0
    readonly property string detailId: hasDetail ? String(detail.id) : ""
    readonly property int detailRating: hasDetail && detail.rating !== undefined ? Number(detail.rating) : 0
    readonly property var detailPalettes: (hasDetail && detail.palettes) ? detail.palettes : []
    readonly property var detailFolders: (hasDetail && detail.folders) ? detail.folders : []
    readonly property var detailTags: (hasDetail && detail.tags) ? detail.tags : []
    readonly property string resolvedThumbRaw: hasDetail && detail.thumbUrl
        ? String(detail.thumbUrl)
        : (inspectorRoot.selectedCount === 1 ? inspectorRoot.previewImageUrl : "")
    readonly property string resolvedThumb: {
        if (resolvedThumbRaw.length === 0) return ""
        if (resolvedThumbRaw.indexOf("image://miaopic-thumb/") === 0 && resolvedThumbRaw.indexOf("bucket=") < 0) {
            return resolvedThumbRaw + (resolvedThumbRaw.indexOf("?") >= 0 ? "&" : "?") + "tier=speed&bucket=384"
        }
        return resolvedThumbRaw
    }

    function hdrLabel(ht: string): string {
        if (ht === "pq") return "HDR · PQ (ST 2084)"
        if (ht === "hlg") return "HDR · HLG (BT.2100)"
        if (ht === "scene_linear") return "HDR · 场景线性浮点"
        if (ht === "gain_map") return "HDR · 增益图"
        return ""
    }

    function monoMatrixCards(): var {
        if (inspectorRoot.hasDetail) {
            const d = inspectorRoot.detail
            const cm = d.colorMode ? String(d.colorMode) : "RGB"
            const bd = d.bitDepth ? (String(d.bitDepth) + "位") : ""
            return [
                { k: "分辨率", v: d.dimensions ? String(d.dimensions) : "—" },
                { k: "文件大小", v: d.fileSizeText ? String(d.fileSizeText) : "—" },
                { k: "文件格式", v: (d.extUpper ? String(d.extUpper) : "图像") + " · " + cm + (bd ? (" " + bd) : "") },
                { k: "导入时间", v: d.importedAtText ? String(d.importedAtText) : "—" }
            ]
        }
        return [
            { k: "当前选中", v: inspectorRoot.selectedCount > 0 ? (inspectorRoot.selectedCount + " 项") : "—" },
            { k: "分辨率", v: inspectorRoot.assetDimensions },
            { k: "文件格式", v: inspectorRoot.assetFormat },
            { k: "文本引擎", v: AppShellController.textEngineSummary }
        ]
    }

    function extraMetaRows(): var {
        if (!inspectorRoot.hasDetail) return []
        const d = inspectorRoot.detail
        const rows = []
        const hLbl = hdrLabel(d.hdrType ? String(d.hdrType) : "none")
        if (hLbl.length > 0) rows.push({ k: "动态范围", v: hLbl })
        if (d.iccProfile && String(d.iccProfile).length > 0) rows.push({ k: "色彩配置", v: String(d.iccProfile) })
        if (d.rootName && String(d.rootName).length > 0) rows.push({ k: "所属卷", v: String(d.rootName) })
        if (d.absPath && String(d.absPath).length > 0) rows.push({ k: "文件路径", v: String(d.absPath) })
        return rows
    }

    implicitWidth: Theme.inspectorWidth
    width: Theme.inspectorWidth
    visible: opacity > 0.01
    opacity: inspectorRoot.open ? 1.0 : 0.0
    transform: Translate {
        x: inspectorRoot.open ? 0 : 28
        Behavior on x { NumberAnimation { duration: Theme.animNormal; easing.type: Easing.OutCubic } }
    }
    Behavior on opacity { NumberAnimation { duration: Theme.animFast } }

    // 1) 悬浮态：GlassSurface 真磨砂玻璃 HUD（默认不挤压画廊列宽）
    GlassSurface {
        visible: !inspectorRoot.pinnedMode
        anchors.fill: parent
        backdropSource: inspectorRoot.backdropSource
        tintColor: Theme.glassHud
        borderColor: Theme.borderHud
        cornerRadius: Theme.radiusInspector
        enableShadow: true
    }

    // 2) 图钉固定态：实底贴边侧栏
    Rectangle {
        visible: inspectorRoot.pinnedMode
        anchors.fill: parent
        color: Theme.bgHudSolid
        Behavior on color { ColorAnimation { duration: Theme.animNormal } }

        Rectangle {
            anchors.top: parent.top
            anchors.bottom: parent.bottom
            anchors.left: parent.left
            width: 1
            color: Theme.borderSubtle
        }

        Rectangle {
            anchors.top: parent.top
            anchors.left: parent.left
            anchors.right: parent.right
            height: 1
            color: Theme.borderSubtle
        }
    }

    Item {
        anchors.fill: parent

        Flickable {
            id: inspFlick
            anchors.fill: parent
            anchors.margins: 12
            contentWidth: width
            contentHeight: contentCol.implicitHeight + 12
            clip: true
            boundsBehavior: Flickable.StopAtBounds
            ScrollBar.vertical: MScrollBar { id: inspVBar }

            ColumnLayout {
                id: contentCol
                width: inspFlick.width - (inspVBar.visible ? 10 : 0)
                spacing: 10

                // 顶栏：属性检查器标题 + 图钉固定开关 + 关闭
                RowLayout {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    spacing: 6

                    MText {
                        Layout.fillWidth: true
                        Layout.minimumWidth: 0
                        text: inspectorRoot.selectedCount > 1
                            ? ("属性检查器 · 已选 " + inspectorRoot.selectedCount + " 项")
                            : "属性检查器"
                        color: Theme.textEmphasis
                        fontSize: Theme.fontSizeMd
                        fontWeight: Theme.weightEmphasis
                        elideRight: true
                    }

                    // 图钉开关（悬浮玻璃 ↔ 固定实底侧栏）
                    Rectangle {
                        implicitWidth: 28
                        implicitHeight: 28
                        radius: Theme.radiusXs
                        color: AppShellController.inspectorPinned
                            ? Theme.accentSoft
                            : (pinMouse.containsMouse ? Theme.bgHover : "transparent")
                        border.width: AppShellController.inspectorPinned ? 1 : 0
                        border.color: Theme.accentRing

                        MIcon {
                            anchors.centerIn: parent
                            name: "pin"
                            size: 15
                            color: AppShellController.inspectorPinned ? Theme.accentText : Theme.textSecondary
                        }

                        MouseArea {
                            id: pinMouse
                            anchors.fill: parent
                            hoverEnabled: true
                            cursorShape: Qt.PointingHandCursor
                            onClicked: AppShellController.toggleInspectorPinned()
                        }
                        MTooltip {
                            visible: pinMouse.containsMouse
                            text: AppShellController.inspectorPinned ? "取消固定（恢复悬浮玻璃 HUD）" : "图钉固定为右侧贴边栏"
                        }
                    }

                    MIconButton {
                        iconText: "✕"
                        tooltipText: "关闭检查器 (I / Esc)"
                        buttonSize: 28
                        onClicked: AppShellController.inspectorOpen = false
                    }
                }

                // 缩略图预览框（点击即打开全屏灯箱）
                Rectangle {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    implicitHeight: 146
                    radius: Theme.radiusCard
                    color: Theme.bgCardMedia
                    border.width: 1
                    border.color: previewMouse.containsMouse ? Theme.borderStrong : Theme.borderSubtle
                    clip: true

                    Image {
                        anchors.fill: parent
                        anchors.margins: 4
                        asynchronous: true
                        cache: false
                        fillMode: Image.PreserveAspectFit
                        smooth: true
                        mipmap: false
                        sourceSize: Qt.size(384, 384)
                        visible: inspectorRoot.visible && inspectorRoot.resolvedThumb.length > 0
                        source: inspectorRoot.visible ? inspectorRoot.resolvedThumb : ""
                    }

                    MText {
                        anchors.centerIn: parent
                        width: Math.min(implicitWidth, Math.max(0, parent.width - 16))
                        visible: inspectorRoot.resolvedThumb.length === 0
                        text: inspectorRoot.selectedCount > 1
                            ? ("已多选 " + inspectorRoot.selectedCount + " 项，使用底部批处理 HUD")
                            : "点击任意卡片查看详情"
                        color: Theme.textMuted
                        fontSize: Theme.fontSizeXs
                        fontWeight: Theme.weightRegular
                        horizontalAlignment: Qt.AlignHCenter
                        wrap: true
                    }

                    MouseArea {
                        id: previewMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        enabled: inspectorRoot.resolvedThumb.length > 0
                        cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
                        onClicked: inspectorRoot.requestOpenLightbox()
                    }
                }

                // 标题（单选时支持内联点击重命名）+ 1~5 焦橙星标
                ColumnLayout {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    spacing: 4

                    RowLayout {
                        Layout.fillWidth: true
                        Layout.minimumWidth: 0
                        spacing: 4

                        TextInput {
                            id: inlineTitleInput
                            Layout.fillWidth: true
                            Layout.minimumWidth: 0
                            Layout.preferredWidth: 0
                            readOnly: !inspectorRoot.hasDetail || LibraryController.readOnly
                            selectByMouse: true
                            color: Theme.textPrimary
                            selectionColor: Theme.textSelectionBg
                            selectedTextColor: Theme.textSelectionFg
                            font.family: Theme.fontSans
                            font.pixelSize: Theme.fontSizeMd
                            font.variableAxes: Theme.fontAxesEmphasis
                            clip: true
                            Binding {
                                target: inlineTitleInput
                                property: "text"
                                value: inspectorRoot.hasDetail
                                    ? String(inspectorRoot.detail.fileName)
                                    : (inspectorRoot.selectedCount > 1 ? ("共选中 " + inspectorRoot.selectedCount + " 项素材") : inspectorRoot.assetTitle)
                                when: !inlineTitleInput.activeFocus
                                restoreMode: Binding.RestoreNone
                            }
                            onAccepted: {
                                if (!inspectorRoot.hasDetail || LibraryController.readOnly) return
                                const next = text.trim()
                                if (next.length > 0 && next !== String(inspectorRoot.detail.fileName)) {
                                    AssetContextController.renameSingle(inspectorRoot.detailId, next)
                                }
                                focus = false
                            }
                        }

                        MIcon {
                            Layout.alignment: Qt.AlignVCenter
                            visible: inspectorRoot.hasDetail && !LibraryController.readOnly
                            name: "edit"
                            size: 14
                            color: inlineTitleInput.activeFocus ? Theme.accentText : Theme.textMuted
                        }
                    }

                    // 来源链接（支持点击浏览器打开或内联编辑持久化）
                    RowLayout {
                        visible: inspectorRoot.hasDetail
                        Layout.fillWidth: true
                        Layout.minimumWidth: 0
                        spacing: 4

                        Rectangle {
                            Layout.fillWidth: true
                            Layout.minimumWidth: 0
                            implicitHeight: 28
                            radius: Theme.radiusXs
                            color: Theme.bgInput
                            border.width: 1
                            border.color: urlInput.activeFocus ? Theme.accentRing : Theme.borderSubtle

                            TextInput {
                                id: urlInput
                                anchors.fill: parent
                                anchors.leftMargin: 8
                                anchors.rightMargin: 8
                                verticalAlignment: TextInput.AlignVCenter
                                readOnly: LibraryController.readOnly
                                selectByMouse: true
                                color: Theme.syntaxText
                                selectionColor: Theme.textSelectionBg
                                selectedTextColor: Theme.textSelectionFg
                                font.family: Theme.fontMono
                                font.pixelSize: Theme.fontSizeXs
                                font.variableAxes: Theme.fontAxesRegular
                                clip: true
                                Binding {
                                    target: urlInput
                                    property: "text"
                                    value: inspectorRoot.hasDetail && inspectorRoot.detail.sourceUrl
                                        ? String(inspectorRoot.detail.sourceUrl) : ""
                                    when: !urlInput.activeFocus
                                    restoreMode: Binding.RestoreNone
                                }
                                onAccepted: {
                                    OrganizeController.updateSourceUrl(inspectorRoot.detailId, text)
                                    focus = false
                                }
                                MText {
                                    anchors.verticalCenter: parent.verticalCenter
                                    anchors.left: parent.left
                                    anchors.right: parent.right
                                    visible: urlInput.text.length === 0
                                    text: "添加来源 URL（回车保存）..."
                                    color: Theme.textMuted
                                    fontSize: Theme.fontSizeXs
                                    fontWeight: Theme.weightRegular
                                    elideRight: true
                                }
                            }
                        }

                        MIconButton {
                            visible: inspectorRoot.hasDetail && inspectorRoot.detail.sourceUrl && String(inspectorRoot.detail.sourceUrl).length > 0
                            iconText: "↗"
                            tooltipText: "在浏览器打开来源链接"
                            buttonSize: 26
                            onClicked: Qt.openUrlExternally(String(inspectorRoot.detail.sourceUrl))
                        }
                    }

                    RowLayout {
                        Layout.fillWidth: true
                        Layout.minimumWidth: 0
                        spacing: 3

                        Repeater {
                            model: 5
                            delegate: MIconButton {
                                id: inspStar
                                required property int index
                                readonly property int val: index + 1
                                readonly property bool lit: val <= inspectorRoot.detailRating
                                iconName: lit ? "star-filled" : "star"
                                tooltipText: val + " 星（再点清零）"
                                buttonSize: 26
                                iconSize: 16
                                enabled: inspectorRoot.hasDetail && !LibraryController.readOnly
                                onClicked: {
                                    const next = (val === inspectorRoot.detailRating) ? 0 : val
                                    OrganizeController.setRating([inspectorRoot.detailId], next)
                                }
                                contentItem: Item {
                                    MIcon {
                                        anchors.centerIn: parent
                                        name: inspStar.lit ? "star-filled" : "star"
                                        size: 16
                                        color: inspStar.lit ? Theme.starActive : (inspStar.hovered ? Theme.textPrimary : Theme.textMuted)
                                    }
                                }
                            }
                        }

                        Item { Layout.fillWidth: true }

                        MText {
                            visible: inspectorRoot.hasDetail && inspectorRoot.detail.isOffline === true
                            text: "离线卷"
                            color: Theme.statusBusy
                            fontSize: Theme.fontSizeXs
                            fontWeight: Theme.weightEmphasis
                        }
                    }

                    InspectorTransferBar {
                        visible: inspectorRoot.hasDetail
                        assetId: inspectorRoot.detailId
                        isOffline: inspectorRoot.detail.isOffline === true
                        onRequestOpenLightbox: inspectorRoot.requestOpenLightbox()
                    }
                }

                // 交互式主色调条（悬停展开显 #HEX，点击一键复制）
                ColumnLayout {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    spacing: 5

                    RowLayout {
                        Layout.fillWidth: true
                        Layout.minimumWidth: 0
                        spacing: 4

                        MText {
                            Layout.fillWidth: true
                            Layout.minimumWidth: 0
                            text: "主色调色板"
                            color: Theme.textEmphasis
                            fontSize: Theme.fontSizeXs
                            fontWeight: Theme.weightEmphasis
                            elideRight: true
                        }

                        MText {
                            visible: inspectorRoot.hoveredHex.length > 0
                            text: inspectorRoot.hoveredHex
                            color: Theme.accentText
                            fontSize: Theme.fontSizeXs
                            fontWeight: Theme.weightRegular
                        }

                        // 一键多格式色板导出（CSS / JSON / HEX，常驻静态模型避免悬停反复销毁重建）
                        Repeater {
                            model: inspectorRoot.paletteExportModes
                            delegate: Rectangle {
                                id: cpChip
                                required property var modelData
                                visible: inspectorRoot.detailPalettes.length > 0 && inspectorRoot.hoveredHex.length === 0
                                implicitWidth: cpLbl.implicitWidth + 10
                                implicitHeight: 20
                                radius: 4
                                color: cpMouse.containsMouse ? Theme.accentSoft : Theme.bgChip
                                MText {
                                    id: cpLbl
                                    anchors.centerIn: parent
                                    text: String(cpChip.modelData.lbl)
                                    color: cpMouse.containsMouse ? Theme.accentText : Theme.textSecondary
                                    fontSize: Theme.fontSizeXs
                                    fontWeight: Theme.weightRegular
                                }
                                MouseArea {
                                    id: cpMouse
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    cursorShape: Qt.PointingHandCursor
                                    onClicked: StudioController.copyPaletteAs(inspectorRoot.detailPalettes, String(cpChip.modelData.id))
                                }
                            }
                        }
                    }

                    RowLayout {
                        Layout.fillWidth: true
                        Layout.minimumWidth: 0
                        spacing: 3
                        visible: inspectorRoot.detailPalettes.length > 0

                        Repeater {
                            model: inspectorRoot.detailPalettes
                            delegate: Rectangle {
                                id: swRect
                                required property var modelData
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                Layout.preferredWidth: swMouse.containsMouse ? 44 : 20
                                implicitHeight: 22
                                radius: Theme.radiusXs
                                color: swRect.modelData.hex ? String(swRect.modelData.hex) : Theme.bgChip
                                border.width: 1
                                border.color: swMouse.containsMouse ? Theme.textPrimary : Theme.borderSubtle

                                Behavior on Layout.preferredWidth {
                                    NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic }
                                }

                                MouseArea {
                                    id: swMouse
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    cursorShape: Qt.PointingHandCursor
                                    onEntered: {
                                        const pct = Math.round(Number(swRect.modelData.ratio || 0) * 100)
                                        inspectorRoot.hoveredHex = String(swRect.modelData.hex) + (pct > 0 ? (" · " + pct + "%") : "")
                                    }
                                    onExited: inspectorRoot.hoveredHex = ""
                                    onClicked: OrganizeController.copyTextToClipboard(String(swRect.modelData.hex), "色值")
                                }
                            }
                        }
                    }

                    RowLayout {
                        Layout.fillWidth: true
                        Layout.minimumWidth: 0
                        spacing: 3
                        visible: inspectorRoot.detailPalettes.length === 0

                        Repeater {
                            model: Theme.placeholderPalette
                            delegate: Rectangle {
                                required property string modelData
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                implicitHeight: 14
                                radius: Theme.radiusXs
                                color: modelData
                                border.width: 1
                                border.color: Theme.borderSubtle
                            }
                        }
                    }
                }

                Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }

                // 所属文件夹 + 标签 + 备注
                InspectorFolders {
                    visible: inspectorRoot.hasDetail
                    assetId: inspectorRoot.detailId
                    folders: inspectorRoot.detailFolders
                    readOnly: LibraryController.readOnly
                }

                TagEditor {
                    visible: inspectorRoot.hasDetail
                    assetId: inspectorRoot.detailId
                    tags: inspectorRoot.detailTags
                    readOnly: LibraryController.readOnly
                }

                NoteEditor {
                    visible: inspectorRoot.hasDetail
                    assetId: inspectorRoot.detailId
                    noteText: inspectorRoot.hasDetail && inspectorRoot.detail.note
                        ? String(inspectorRoot.detail.note) : ""
                    readOnly: LibraryController.readOnly
                }

                Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }

                // Sidecar 进程隔离插件入口与扩展元数据面板
                InspectorPluginPanel {
                    visible: inspectorRoot.hasDetail
                    assetId: inspectorRoot.detailId
                    assetExt: inspectorRoot.hasDetail && inspectorRoot.detail.ext
                        ? String(inspectorRoot.detail.ext) : ""
                    readOnly: LibraryController.readOnly
                }

                Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }

                // 2×2 JetBrains Mono 元数据矩阵
                GridLayout {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    columns: 2
                    columnSpacing: 6
                    rowSpacing: 6

                    Repeater {
                        model: inspectorRoot.monoMatrixCards()
                        delegate: Rectangle {
                            id: mCell
                            required property var modelData
                            Layout.fillWidth: true
                            Layout.minimumWidth: 0
                            Layout.preferredWidth: 1
                            implicitHeight: 48
                            radius: Theme.radiusSm
                            color: Theme.bgInput
                            border.width: 1
                            border.color: Theme.borderSubtle

                            Column {
                                anchors.fill: parent
                                anchors.leftMargin: 9
                                anchors.rightMargin: 9
                                anchors.topMargin: 6
                                spacing: 3

                                MText {
                                    width: parent.width
                                    text: String(mCell.modelData.k)
                                    color: Theme.textMuted
                                    fontSize: Theme.fontSizeXs
                                    fontWeight: Theme.weightRegular
                                    elideRight: true
                                }

                                MText {
                                    width: parent.width
                                    text: String(mCell.modelData.v)
                                    color: Theme.textBody
                                    fontSize: Theme.fontSizeXs
                                    fontWeight: Theme.weightRegular
                                    elideRight: true
                                }
                            }
                        }
                    }
                }

                // 扩展路径 / 色彩配置 / HDR 明细（可鼠标框选复制）
                ColumnLayout {
                    visible: inspectorRoot.extraMetaRows().length > 0
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    spacing: 5

                    Repeater {
                        model: inspectorRoot.extraMetaRows()
                        delegate: RowLayout {
                            id: extRow
                            required property var modelData
                            Layout.fillWidth: true
                            Layout.minimumWidth: 0
                            spacing: 6

                            MText {
                                Layout.preferredWidth: 54
                                Layout.minimumWidth: 54
                                Layout.alignment: Qt.AlignTop
                                text: String(extRow.modelData.k)
                                color: Theme.textMuted
                                fontSize: Theme.fontSizeXs
                                fontWeight: Theme.weightRegular
                            }

                            TextEdit {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                Layout.preferredWidth: 0
                                Layout.alignment: Qt.AlignTop
                                readOnly: true
                                selectByMouse: true
                                wrapMode: TextEdit.WrapAtWordBoundaryOrAnywhere
                                text: String(extRow.modelData.v)
                                color: Theme.textSecondary
                                selectionColor: Theme.textSelectionBg
                                selectedTextColor: Theme.textSelectionFg
                                font.family: Theme.fontMono
                                font.pixelSize: Theme.fontSizeXs
                                font.variableAxes: Theme.fontAxesRegular
                                clip: true
                            }
                        }
                    }
                }
            }
        }
    }
}
