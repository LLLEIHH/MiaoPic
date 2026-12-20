// FloatingInspector.qml — 右侧 312px 纯色圆角悬浮属性检查器面板（无底层阴影，固定态同样保持非贴边圆角悬浮）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import MiaoPic

Item {
    id: inspectorRoot

    property bool open: AppShellController.inspectorOpen
    property real externalReveal: -1
    property real externalSlideDistance: Theme.inspectorWidth + 12
    readonly property bool usingExternalReveal: inspectorRoot.externalReveal >= 0
    property int selectedCount: 0
    property string previewImageUrl: ""
    property string assetTitle: "未选中素材"
    property string assetDimensions: "—"
    property string assetFormat: "—"

    signal requestOpenLightbox()

    property string hoveredHex: ""
    readonly property var paletteExportModes: [{ id: "css", lbl: "CSS" }, { id: "json", lbl: "JSON" }, { id: "hex", lbl: "HEX" }]
    readonly property var hdrLabels: ({ pq: "HDR (PQ)", hlg: "HDR (HLG)", scene_linear: "HDR (线性)", gain_map: "HDR (增益图)" })

    readonly property var detail: OrganizeController.activeDetail
    readonly property bool hasDetail: inspectorRoot.selectedCount === 1 && detail && detail.id !== undefined && String(detail.id).length > 0
    readonly property string detailId: hasDetail ? String(detail.id) : ""
    readonly property int detailRating: hasDetail && detail.rating !== undefined ? Number(detail.rating) : 0
    readonly property var detailPalettes: (hasDetail && detail.palettes) ? detail.palettes : []
    readonly property var detailFolders: (hasDetail && detail.folders) ? detail.folders : []
    readonly property var detailTags: (hasDetail && detail.tags) ? detail.tags : []
    readonly property string resolvedThumbRaw: hasDetail && detail.thumbUrl ? String(detail.thumbUrl) : (inspectorRoot.selectedCount === 1 ? inspectorRoot.previewImageUrl : "")
    readonly property string resolvedThumb: {
        if (resolvedThumbRaw.length === 0) return ""
        if (resolvedThumbRaw.indexOf("image://miaopic-thumb/") === 0 && resolvedThumbRaw.indexOf("bucket=") < 0) {
            return resolvedThumbRaw + (resolvedThumbRaw.indexOf("?") >= 0 ? "&" : "?") + "tier=speed&bucket=384"
        }
        return resolvedThumbRaw
    }

    function monoMatrixCards(): var {
        if (inspectorRoot.hasDetail) {
            const d = inspectorRoot.detail
            const cm = d.colorMode ? String(d.colorMode) : "RGB"
            const bd = d.bitDepth ? (" " + String(d.bitDepth) + "位") : ""
            return [
                { k: "分辨率", v: d.dimensions ? String(d.dimensions) : "—" },
                { k: "文件大小", v: d.fileSizeText ? String(d.fileSizeText) : "—" },
                { k: "文件格式", v: (d.extUpper ? String(d.extUpper) : "图像") + " · " + cm + bd },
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

    readonly property var cachedExtraMetaRows: {
        if (!inspectorRoot.hasDetail) return []
        const d = inspectorRoot.detail
        const rows = []
        const hLbl = inspectorRoot.hdrLabels[d.hdrType ? String(d.hdrType) : ""] || ""
        if (hLbl.length > 0) rows.push({ k: "动态范围", v: hLbl })
        if (d.iccProfile && String(d.iccProfile).length > 0) rows.push({ k: "色彩配置", v: String(d.iccProfile) })
        if (d.rootName && String(d.rootName).length > 0) rows.push({ k: "所属卷", v: String(d.rootName) })
        if (d.absPath && String(d.absPath).length > 0) rows.push({ k: "文件路径", v: String(d.absPath) })
        return rows
    }

    implicitWidth: Theme.inspectorWidth
    width: Theme.inspectorWidth
    visible: inspectorRoot.usingExternalReveal
        ? (inspectorRoot.open || inspectorRoot.externalReveal > 0.005)
        : (inspectorRoot.open || opacity > 0.01)
    enabled: inspectorRoot.open
    opacity: inspectorRoot.usingExternalReveal
        ? Math.min(1.0, inspectorRoot.externalReveal * 1.6)
        : (inspectorRoot.open ? 1.0 : 0.0)
    transform: Translate {
        x: inspectorRoot.usingExternalReveal
            ? ((1.0 - inspectorRoot.externalReveal) * inspectorRoot.externalSlideDistance)
            : (inspectorRoot.open ? 0 : 28)
        Behavior on x { enabled: !inspectorRoot.usingExternalReveal; NumberAnimation { duration: Theme.animNormal; easing.type: Easing.OutCubic } }
    }
    Behavior on opacity { enabled: !inspectorRoot.usingExternalReveal; NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }

    // 纯色实体圆角悬浮底板（高可读精密底板，配柔和顶部微光边与 1px 玻璃界线）
    Rectangle {
        anchors.fill: parent
        radius: Theme.radiusInspector
        color: Theme.bgHudSolid
        border.width: 1
        border.color: Theme.borderHud
        antialiasing: true
        Behavior on color { ColorAnimation { duration: Theme.animNormal } }
        Behavior on border.color { ColorAnimation { duration: Theme.animNormal } }

        Rectangle {
            anchors { left: parent.left; right: parent.right; top: parent.top; leftMargin: Theme.radiusInspector; rightMargin: Theme.radiusInspector; topMargin: 1 }
            height: 1
            color: Theme.highlightTop
            opacity: Theme.isDark ? 0.25 : 0.75
        }
    }

    // 拦截面板空白区域的点击、悬停与滚轮穿透至下层视图
    MouseArea {
        anchors.fill: parent
        hoverEnabled: true
        acceptedButtons: Qt.AllButtons
        onWheel: (w) => { w.accepted = true }
    }

    Flickable {
        id: inspFlick
        anchors { fill: parent; leftMargin: 16; rightMargin: 12; topMargin: 14; bottomMargin: 14 }
        contentWidth: width
        contentHeight: contentCol.implicitHeight + 16
        clip: true
        boundsBehavior: Flickable.StopAtBounds
        ScrollBar.vertical: MScrollBar { id: inspVBar }

        ColumnLayout {
            id: contentCol
            width: Math.max(0, inspFlick.width - 10)
            spacing: 15

            // 顶栏
            RowLayout {
                Layout.fillWidth: true; Layout.minimumWidth: 0; spacing: 6
                MText {
                    Layout.fillWidth: true; Layout.minimumWidth: 0
                    text: inspectorRoot.selectedCount > 1 ? ("属性检查器 · 已选 " + inspectorRoot.selectedCount + " 项") : "属性检查器"
                    color: Theme.textEmphasis; fontSize: Theme.fontSizeMd; fontWeight: Theme.weightEmphasis; elideRight: true
                }
                MIconButton {
                    iconName: "pin"; buttonSize: 28; iconSize: 16
                    active: AppShellController.inspectorPinned
                    tooltipText: AppShellController.inspectorPinned ? "取消固定" : "固定面板"
                    onClicked: AppShellController.toggleInspectorPinned()
                }
                MIconButton { iconText: "✕"; tooltipText: "关闭 (I)"; buttonSize: 28; onClicked: AppShellController.inspectorOpen = false }
            }

            // 缩略图预览框
            Rectangle {
                Layout.fillWidth: true; Layout.minimumWidth: 0; implicitHeight: 146
                radius: Theme.radiusCard; color: Theme.bgCardMedia
                border.width: 1; border.color: previewMouse.containsMouse ? Theme.borderStrong : Theme.borderSubtle; clip: true
                Behavior on border.color { ColorAnimation { duration: Theme.animMicro } }

                Image {
                    anchors { fill: parent; margins: 4 }
                    asynchronous: true; cache: false; fillMode: Image.PreserveAspectFit; smooth: true; mipmap: false
                    sourceSize: Qt.size(384, 384)
                    visible: inspectorRoot.visible && inspectorRoot.resolvedThumb.length > 0
                    source: inspectorRoot.visible ? inspectorRoot.resolvedThumb : ""
                }
                MText {
                    anchors.centerIn: parent; width: Math.min(implicitWidth, Math.max(0, parent.width - 16))
                    visible: inspectorRoot.resolvedThumb.length === 0
                    text: inspectorRoot.selectedCount > 1 ? ("已选 " + inspectorRoot.selectedCount + " 项，可在底部栏批量操作") : "点击图片查看详情"
                    color: Theme.textMuted; fontSize: Theme.fontSizeXs; horizontalAlignment: Qt.AlignHCenter; wrap: true
                }
                // 悬停轻盈大图预览提示胶囊
                Rectangle {
                    anchors { right: parent.right; bottom: parent.bottom; margins: 7 }
                    implicitWidth: previewHintLbl.implicitWidth + 12; implicitHeight: 20; radius: Theme.radiusXs
                    color: Theme.glassBadge; border.width: 1; border.color: Theme.borderHud
                    opacity: (previewMouse.containsMouse && inspectorRoot.resolvedThumb.length > 0) ? 1.0 : 0.0
                    Behavior on opacity { NumberAnimation { duration: Theme.animMicro; easing.type: Easing.OutCubic } }
                    MText { id: previewHintLbl; anchors.centerIn: parent; text: "点击大图预览"; color: Theme.textPrimary; fontSize: Theme.fontSizeXs }
                }
                MouseArea {
                    id: previewMouse
                    anchors.fill: parent; hoverEnabled: true; enabled: inspectorRoot.resolvedThumb.length > 0
                    cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
                    onClicked: inspectorRoot.requestOpenLightbox()
                }
            }

            // 标题 + 来源 URL + 星标 + 流转条
            ColumnLayout {
                Layout.fillWidth: true; Layout.minimumWidth: 0; spacing: 6

                Rectangle {
                    Layout.fillWidth: true; Layout.minimumWidth: 0; implicitHeight: 30
                    radius: Theme.radiusXs
                    color: inlineTitleInput.activeFocus ? Theme.bgInputFocus : (titleHover.hovered && inspectorRoot.hasDetail && !LibraryController.readOnly ? Theme.bgSurfaceSubtle : "transparent")
                    border.width: 1
                    border.color: inlineTitleInput.activeFocus ? Theme.accent : (titleHover.hovered && inspectorRoot.hasDetail && !LibraryController.readOnly ? Theme.borderSubtle : "transparent")
                    Behavior on color { ColorAnimation { duration: Theme.animMicro } }
                    Behavior on border.color { ColorAnimation { duration: Theme.animMicro } }

                    HoverHandler { id: titleHover }

                    RowLayout {
                        anchors { fill: parent; leftMargin: 6; rightMargin: 6 }
                        spacing: 4
                        TextInput {
                            id: inlineTitleInput
                            Layout.fillWidth: true; Layout.fillHeight: true; Layout.minimumWidth: 0; Layout.preferredWidth: 0
                            verticalAlignment: TextInput.AlignVCenter
                            readOnly: !inspectorRoot.hasDetail || LibraryController.readOnly; selectByMouse: true
                            color: Theme.textPrimary; selectionColor: Theme.textSelectionBg; selectedTextColor: Theme.textSelectionFg
                            font.family: Theme.fontSans; font.pixelSize: Theme.fontSizeMd; font.weight: Theme.weightEmphasis; font.hintingPreference: Font.PreferNoHinting; clip: true
                            Binding {
                                target: inlineTitleInput; property: "text"
                                value: inspectorRoot.hasDetail ? String(inspectorRoot.detail.fileName)
                                    : (inspectorRoot.selectedCount > 1 ? ("共选中 " + inspectorRoot.selectedCount + " 项素材") : inspectorRoot.assetTitle)
                                when: !inlineTitleInput.activeFocus; restoreMode: Binding.RestoreNone
                            }
                            onAccepted: {
                                if (!inspectorRoot.hasDetail || LibraryController.readOnly) return
                                const next = text.trim()
                                if (next.length > 0 && next !== String(inspectorRoot.detail.fileName)) AssetContextController.renameSingle(inspectorRoot.detailId, next)
                                focus = false
                            }
                        }
                        MIcon { Layout.alignment: Qt.AlignVCenter; visible: inspectorRoot.hasDetail && !LibraryController.readOnly; name: "edit"; size: 14; color: inlineTitleInput.activeFocus ? Theme.accentText : (titleHover.hovered ? Theme.textSecondary : Theme.textMuted) }
                    }
                }

                RowLayout {
                    visible: inspectorRoot.hasDetail
                    Layout.fillWidth: true; Layout.minimumWidth: 0; spacing: 4

                    MTextField {
                        id: urlInput
                        fieldHeight: 28; radius: Theme.radiusXs; bgColor: Theme.bgInput
                        focusBorderColor: Theme.accentRing; textColor: Theme.syntaxText
                        monospace: true; fontSize: Theme.fontSizeXs; readOnly: LibraryController.readOnly
                        placeholder: "添加来源链接，回车保存..."
                        Binding {
                            target: urlInput; property: "text"
                            value: inspectorRoot.hasDetail && inspectorRoot.detail.sourceUrl ? String(inspectorRoot.detail.sourceUrl) : ""
                            when: !urlInput.inputFocused; restoreMode: Binding.RestoreNone
                        }
                        onAccepted: { OrganizeController.updateSourceUrl(inspectorRoot.detailId, urlInput.text); urlInput.inputItem.focus = false }
                    }
                    MIconButton {
                        visible: inspectorRoot.hasDetail && inspectorRoot.detail.sourceUrl && String(inspectorRoot.detail.sourceUrl).length > 0
                        iconText: "↗"; tooltipText: "在浏览器打开"; buttonSize: 26
                        onClicked: Qt.openUrlExternally(String(inspectorRoot.detail.sourceUrl))
                    }
                }

                RowLayout {
                    Layout.fillWidth: true; Layout.minimumWidth: 0; spacing: 3
                    MStarRatingRow {
                        rating: inspectorRoot.detailRating
                        interactive: inspectorRoot.hasDetail && !LibraryController.readOnly
                        buttonSize: 26; iconSize: 16; spacing: 3
                        onStarClicked: (stars) => OrganizeController.setRating([inspectorRoot.detailId], stars === inspectorRoot.detailRating ? 0 : stars)
                    }
                    Item { Layout.fillWidth: true }
                    MText { visible: inspectorRoot.hasDetail && inspectorRoot.detail.isOffline === true; text: "离线卷"; color: Theme.statusBusy; fontSize: Theme.fontSizeXs; fontWeight: Theme.weightEmphasis }
                }

                InspectorTransferBar {
                    visible: inspectorRoot.hasDetail
                    assetId: inspectorRoot.detailId
                    isOffline: inspectorRoot.hasDetail && inspectorRoot.detail.isOffline === true
                    onRequestOpenLightbox: inspectorRoot.requestOpenLightbox()
                }
            }

            // 交互式主色调条
            ColumnLayout {
                Layout.fillWidth: true; Layout.minimumWidth: 0; spacing: 5

                RowLayout {
                    Layout.fillWidth: true; Layout.minimumWidth: 0; spacing: 4
                    MText { Layout.fillWidth: true; Layout.minimumWidth: 0; text: "主色调"; color: Theme.textEmphasis; fontSize: Theme.fontSizeXs; fontWeight: Theme.weightEmphasis; elideRight: true }
                    MText { visible: inspectorRoot.hoveredHex.length > 0; text: inspectorRoot.hoveredHex; color: Theme.accentText; fontSize: Theme.fontSizeXs }
                    // 常驻静态模型避免悬停反复销毁重建
                    Repeater {
                        model: inspectorRoot.paletteExportModes
                        delegate: Rectangle {
                            id: cpChip
                            required property var modelData
                            visible: inspectorRoot.detailPalettes.length > 0 && inspectorRoot.hoveredHex.length === 0
                            implicitWidth: cpLbl.implicitWidth + 10; implicitHeight: 20; radius: 10
                            color: cpMouse.pressed ? Theme.accentRing : (cpMouse.containsMouse ? Theme.accentSoft : "transparent")
                            border.width: 0
                            Behavior on color { ColorAnimation { duration: Theme.animMicro } }
                            MText { id: cpLbl; anchors.centerIn: parent; text: String(cpChip.modelData.lbl); color: cpMouse.containsMouse ? Theme.accentText : Theme.textSecondary; fontSize: Theme.fontSizeXs }
                            MouseArea { id: cpMouse; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor; onClicked: StudioController.copyPaletteAs(inspectorRoot.detailPalettes, String(cpChip.modelData.id)) }
                        }
                    }
                }

                RowLayout {
                    Layout.fillWidth: true; Layout.minimumWidth: 0; spacing: 3; visible: inspectorRoot.detailPalettes.length > 0
                    Repeater {
                        model: inspectorRoot.detailPalettes
                        delegate: Rectangle {
                            id: swRect
                            required property var modelData
                            Layout.fillWidth: true; Layout.minimumWidth: 0; Layout.preferredWidth: swMouse.containsMouse ? 44 : 20
                            implicitHeight: 22; radius: Theme.radiusXs
                            color: swRect.modelData.hex ? String(swRect.modelData.hex) : Theme.bgChip
                            border.width: 1; border.color: swMouse.containsMouse ? Theme.textPrimary : Theme.borderSubtle
                            Behavior on Layout.preferredWidth { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }
                            MouseArea {
                                id: swMouse
                                anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor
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
                    Layout.fillWidth: true; Layout.minimumWidth: 0; spacing: 3; visible: inspectorRoot.detailPalettes.length === 0
                    Repeater {
                        model: Theme.placeholderPalette
                        delegate: Rectangle { required property string modelData; Layout.fillWidth: true; Layout.minimumWidth: 0; implicitHeight: 14; radius: Theme.radiusXs; color: modelData; border.width: 1; border.color: Theme.borderSubtle }
                    }
                }
            }

            Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }
            InspectorFolders { visible: inspectorRoot.hasDetail; assetId: inspectorRoot.detailId; folders: inspectorRoot.detailFolders; readOnly: LibraryController.readOnly; inspectorItem: inspectorRoot }
            TagEditor { visible: inspectorRoot.hasDetail; assetId: inspectorRoot.detailId; tags: inspectorRoot.detailTags; readOnly: LibraryController.readOnly }
            NoteEditor { visible: inspectorRoot.hasDetail; assetId: inspectorRoot.detailId; noteText: inspectorRoot.hasDetail && inspectorRoot.detail.note ? String(inspectorRoot.detail.note) : ""; readOnly: LibraryController.readOnly }
            Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }
            InspectorExifPanel {
                id: exifPanel
                visible: inspectorRoot.hasDetail && exifPanel.hasExif
                exifMeta: inspectorRoot.hasDetail ? inspectorRoot.detail.exifMeta : null
            }
            Rectangle { visible: exifPanel.visible; Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }
            InspectorAiMetaPanel {
                visible: inspectorRoot.hasDetail
                assetId: inspectorRoot.detailId
                aiMeta: inspectorRoot.hasDetail ? inspectorRoot.detail.aiMeta : null
                stackInfo: inspectorRoot.hasDetail ? inspectorRoot.detail.stack : null
                readOnly: LibraryController.readOnly
            }
            Rectangle { visible: pluginPanel.visible; Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }
            InspectorPluginPanel {
                id: pluginPanel
                visible: inspectorRoot.hasDetail && pluginPanel.hasContent
                assetId: inspectorRoot.detailId
                assetExt: inspectorRoot.hasDetail && inspectorRoot.detail.ext ? String(inspectorRoot.detail.ext) : ""
                readOnly: LibraryController.readOnly
            }
            Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }

            // 2×2 元数据矩阵
            GridLayout {
                Layout.fillWidth: true; Layout.minimumWidth: 0; columns: 2; columnSpacing: 8; rowSpacing: 8
                Repeater {
                    model: inspectorRoot.monoMatrixCards()
                    delegate: Rectangle {
                        id: mCell
                        required property var modelData
                        Layout.fillWidth: true; Layout.minimumWidth: 0; Layout.preferredWidth: 1; implicitHeight: 54
                        radius: Theme.radiusSm; color: Theme.bgSurfaceSubtle; border.width: 0
                        Column {
                            anchors { fill: parent; leftMargin: 10; rightMargin: 10; topMargin: 8 }
                            spacing: 4
                            MText { width: parent.width; text: String(mCell.modelData.k); color: Theme.textMuted; fontSize: Theme.fontSizeXs; elideRight: true }
                            MText { width: parent.width; text: String(mCell.modelData.v); color: Theme.textEmphasis; fontSize: Theme.fontSizeXs; fontWeight: Theme.weightEmphasis; elideRight: true }
                        }
                    }
                }
            }

            // 扩展路径 / 色彩配置 / HDR 明细
            ColumnLayout {
                visible: inspectorRoot.cachedExtraMetaRows.length > 0
                Layout.fillWidth: true; Layout.minimumWidth: 0; spacing: 8
                Repeater {
                    model: inspectorRoot.cachedExtraMetaRows
                    delegate: RowLayout {
                        id: extRow
                        required property var modelData
                        Layout.fillWidth: true; Layout.minimumWidth: 0; spacing: 6
                        MText { Layout.preferredWidth: 54; Layout.minimumWidth: 54; Layout.alignment: Qt.AlignTop; text: String(extRow.modelData.k); color: Theme.textMuted; fontSize: Theme.fontSizeXs }
                        TextEdit {
                            Layout.fillWidth: true; Layout.minimumWidth: 0; Layout.preferredWidth: 0; Layout.alignment: Qt.AlignTop
                            readOnly: true; selectByMouse: true; wrapMode: TextEdit.WrapAtWordBoundaryOrAnywhere
                            text: String(extRow.modelData.v); color: Theme.textSecondary; selectionColor: Theme.textSelectionBg; selectedTextColor: Theme.textSelectionFg
                            font.family: Theme.fontMono; font.pixelSize: Theme.fontSizeXs; font.weight: Theme.weightRegular; font.hintingPreference: Font.PreferNoHinting; clip: true
                        }
                    }
                }
            }
        }
    }
}
