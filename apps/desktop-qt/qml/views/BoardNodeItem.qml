pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: nodeRoot

    property bool omniBarFocusContainer: true
    property bool boardActive: true
    required property var nodeData
    property real viewportX: 0.0
    property real viewportY: 0.0
    property real viewportWidth: 1920.0
    property real viewportHeight: 1080.0
    property real canvasZoom: 1.0
    property real settledZoom: 1.0
    property bool spaceHeld: false

    signal marqueeUpdated(bool active, real sx, real sy, real sw, real sh)
    signal marqueeCommitted(real sx, real sy, real sw, real sh, bool additive, string excludeFrameId)

    readonly property string nodeId: String(nodeData.id || "")
    readonly property string nodeType: String(nodeData.nodeType || "image")
    readonly property bool isFrame: nodeType === "frame"
    readonly property bool isImage: nodeType === "image"
    readonly property bool isText: nodeType === "text"
    readonly property bool isSelected: BoardController.selectedNodeIds.indexOf(nodeRoot.nodeId) >= 0
    readonly property bool isMissingAsset: nodeData.missingAsset === true
    readonly property bool isOffline: nodeData.isOffline === true

    readonly property real worldX: Number(nodeData.wx || 0)
    readonly property real worldY: Number(nodeData.wy || 0)
    readonly property real worldWidth: Math.max(40, Number(nodeData.width || 200))
    readonly property real worldHeight: Math.max(40, Number(nodeData.height || 200))

    readonly property string thumbUrl: nodeData.thumbUrl ? String(nodeData.thumbUrl) : ""
    readonly property string previewUrl: nodeData.previewUrl ? String(nodeData.previewUrl) : ""
    readonly property string fileUrl: nodeData.fileUrl ? String(nodeData.fileUrl) : ""
    readonly property string assetExt: nodeData.ext ? String(nodeData.ext).toLowerCase() : ""
    readonly property real naturalMaxEdge: Math.max(Number(nodeData.naturalWidth || 0), Number(nodeData.naturalHeight || 0))
    readonly property bool isQtNativeRaster: assetExt === "png" || assetExt === "jpg" || assetExt === "jpeg"
        || assetExt === "webp" || assetExt === "bmp"

    // 屏幕物理像素尺寸与视口可见性（渐进式 LOD：400px 缩略图 -> 2560px 高清预览 -> 动态封顶 3072px 超清原图）
    readonly property real screenMaxEdgePx: Math.max(nodeRoot.width, nodeRoot.height) * AppShellController.windowDpr
    readonly property bool inViewport: nodeRoot.boardActive
        && (nodeRoot.x + nodeRoot.width >= -64)
        && (nodeRoot.x <= nodeRoot.viewportWidth + 64)
        && (nodeRoot.y + nodeRoot.height >= -64)
        && (nodeRoot.y <= nodeRoot.viewportHeight + 64)
    readonly property bool wantPreviewLod: nodeRoot.isImage && !nodeRoot.isMissingAsset && !nodeRoot.isOffline
        && nodeRoot.previewUrl.length > 0 && nodeRoot.inViewport && nodeRoot.screenMaxEdgePx > 340
    readonly property bool wantUltraLod: nodeRoot.wantPreviewLod && nodeRoot.isQtNativeRaster
        && nodeRoot.fileUrl.length > 0 && nodeRoot.naturalMaxEdge > 2560 && nodeRoot.screenMaxEdgePx > 2200
    readonly property int ultraMaxEdge: Math.max(1024, Math.min(3072,
        Math.ceil(Math.max(nodeRoot.viewportWidth, nodeRoot.viewportHeight) * AppShellController.windowDpr)))

    // 文本缩放比：滚轮过程中临时平滑缩放，停稳 80ms 后以 1:1 真实屏幕字号重光栅化
    readonly property real effectiveTextZoom: Math.max(0.25, Math.min(8.0, nodeRoot.settledZoom))
    readonly property real liveTextScale: Math.max(0.25, Math.min(4.0, nodeRoot.canvasZoom / nodeRoot.effectiveTextZoom))
    readonly property real frameHeaderHeight: Math.max(20, Math.round(28 * nodeRoot.canvasZoom))
    readonly property bool isPlainImage: nodeRoot.isImage && !nodeRoot.isMissingAsset && !nodeRoot.isOffline

    // 文字样式与文字底框属性（均由 Rust props_json 持久化并支持 Undo/Redo）
    readonly property real textFontSize: (nodeData.fontSize !== undefined)
        ? Math.max(8, Math.min(200, Number(nodeData.fontSize))) : Theme.fontSizeMd
    readonly property bool textBold: nodeData.bold === true
    readonly property bool textItalic: nodeData.italic === true
    readonly property bool textUnderline: nodeData.underline === true
    readonly property int textRawWeight: (nodeData.fontWeight !== undefined) ? Number(nodeData.fontWeight) : 0
    readonly property int effectiveTextWeight: nodeRoot.textRawWeight > 0
        ? Math.max(100, Math.min(900, nodeRoot.textRawWeight))
        : (nodeRoot.textBold ? 700 : Theme.weightRegular)
    readonly property string textColorStr: nodeData.textColor ? String(nodeData.textColor) : ""
    readonly property color effectiveTextColor: nodeRoot.textColorStr.length > 0 ? nodeRoot.textColorStr : Theme.textBody
    readonly property string textBgColorStr: nodeData.bgColor ? String(nodeData.bgColor) : ""
    readonly property color effectiveTextBgBase: nodeRoot.textBgColorStr.length > 0 ? nodeRoot.textBgColorStr : Theme.bgElevated
    readonly property real textBgOpacity: (nodeData.bgOpacity !== undefined)
        ? Math.max(0.0, Math.min(1.0, Number(nodeData.bgOpacity))) : 1.0
    readonly property real textBgRadius: (nodeData.bgRadius !== undefined)
        ? Math.max(0.0, Math.min(64.0, Number(nodeData.bgRadius))) : Theme.radiusSm

    // 图片实际渲染矩形（严格紧贴 PreserveAspectFit 后的图片像素，确保选中边框、点击热区与缩放手柄严丝合缝）
    readonly property real contentW: {
        if (!nodeRoot.isPlainImage) return nodeRoot.width
        if (ultraImg.visible && ultraImg.paintedWidth > 0 && ultraImg.paintedHeight > 0) return ultraImg.paintedWidth
        if (previewImg.visible && previewImg.paintedWidth > 0 && previewImg.paintedHeight > 0) return previewImg.paintedWidth
        if (thumbImg.status === Image.Ready && thumbImg.paintedWidth > 0 && thumbImg.paintedHeight > 0) return thumbImg.paintedWidth
        const nw = Number(nodeData.naturalWidth || 0)
        const nh = Number(nodeData.naturalHeight || 0)
        if (nw > 0 && nh > 0 && nodeRoot.width > 0 && nodeRoot.height > 0) {
            const aspect = nw / nh
            const boxAspect = nodeRoot.width / nodeRoot.height
            return boxAspect > aspect ? (nodeRoot.height * aspect) : nodeRoot.width
        }
        return nodeRoot.width
    }
    readonly property real contentH: {
        if (!nodeRoot.isPlainImage) return nodeRoot.height
        if (ultraImg.visible && ultraImg.paintedWidth > 0 && ultraImg.paintedHeight > 0) return ultraImg.paintedHeight
        if (previewImg.visible && previewImg.paintedWidth > 0 && previewImg.paintedHeight > 0) return previewImg.paintedHeight
        if (thumbImg.status === Image.Ready && thumbImg.paintedWidth > 0 && thumbImg.paintedHeight > 0) return thumbImg.paintedHeight
        const nw = Number(nodeData.naturalWidth || 0)
        const nh = Number(nodeData.naturalHeight || 0)
        if (nw > 0 && nh > 0 && nodeRoot.width > 0 && nodeRoot.height > 0) {
            const aspect = nw / nh
            const boxAspect = nodeRoot.width / nodeRoot.height
            return boxAspect > aspect ? nodeRoot.height : (nodeRoot.width / aspect)
        }
        return nodeRoot.height
    }
    readonly property real contentX: nodeRoot.isPlainImage ? (nodeRoot.width - nodeRoot.contentW) * 0.5 : 0
    readonly property real contentY: nodeRoot.isPlainImage ? (nodeRoot.height - nodeRoot.contentH) * 0.5 : 0

    property bool editingText: false

    x: nodeRoot.viewportX + nodeRoot.worldX * nodeRoot.canvasZoom
    y: nodeRoot.viewportY + nodeRoot.worldY * nodeRoot.canvasZoom
    width: Math.max(8, nodeRoot.worldWidth * nodeRoot.canvasZoom)
    height: Math.max(8, nodeRoot.worldHeight * nodeRoot.canvasZoom)
    rotation: Number(nodeData.rotation || 0)

    function startEdit(): void {
        if (LibraryController.readOnly || (!nodeRoot.isFrame && !nodeRoot.isText)) return
        nodeRoot.editingText = true
        if (nodeRoot.isFrame) {
            frameTitleInput.text = String(nodeRoot.nodeData.title || "小画板")
            frameTitleInput.forceActiveFocus()
            frameTitleInput.selectAll()
        } else {
            textNoteEdit.text = String(nodeRoot.nodeData.text || "")
            textNoteEdit.forceActiveFocus()
        }
    }

    function commitEdit(): void {
        if (!nodeRoot.editingText) return
        nodeRoot.editingText = false
        if (nodeRoot.isFrame) {
            BoardController.updateNodeText(nodeRoot.nodeId, frameTitleInput.text.trim() || "小画板")
        } else if (nodeRoot.isText) {
            BoardController.updateNodeText(nodeRoot.nodeId, textNoteEdit.text)
        }
    }

    // 节点底板（Frame / Text 保留圆角底框；Image 去除圆角底框，选中态以顶层高亮直角矩形边框紧贴图片）
    Rectangle {
        id: nodeFrameRect
        anchors.fill: parent
        radius: {
            if (nodeRoot.isImage) return 0
            if (nodeRoot.isText) {
                const maxR = Math.min(nodeRoot.width, nodeRoot.height) * 0.5
                return Math.max(0, Math.min(maxR, Math.round(nodeRoot.textBgRadius * nodeRoot.canvasZoom)))
            }
            return Math.max(2, Math.min(16, Math.round(Theme.radiusMd * Math.min(2.0, nodeRoot.canvasZoom))))
        }
        color: {
            if (nodeRoot.isFrame) return Theme.bgChrome
            if (nodeRoot.isText) {
                return Qt.rgba(nodeRoot.effectiveTextBgBase.r,
                               nodeRoot.effectiveTextBgBase.g,
                               nodeRoot.effectiveTextBgBase.b,
                               nodeRoot.textBgOpacity)
            }
            return nodeRoot.isPlainImage ? "transparent" : Theme.bgCanvas
        }
        opacity: nodeRoot.isFrame ? 0.72 : 1.0
        border.width: {
            if (nodeRoot.isPlainImage) return 0
            if (nodeRoot.isText) {
                if (nodeRoot.isSelected || nodeRoot.editingText) return 2
                if (nodeMouseArea.containsMouse) return 1
                return nodeRoot.textBgOpacity > 0.01 ? 1 : 0
            }
            return nodeRoot.isSelected ? 2 : 1
        }
        border.color: {
            if (nodeRoot.isSelected || (nodeRoot.isText && nodeRoot.editingText)) return Theme.accent
            if (nodeRoot.isMissingAsset) return Theme.statusError
            if (nodeRoot.isText) {
                if (nodeMouseArea.containsMouse) return Theme.borderStrong
                return Qt.rgba(Theme.borderStrong.r, Theme.borderStrong.g, Theme.borderStrong.b,
                               Theme.borderStrong.a * nodeRoot.textBgOpacity)
            }
            return Theme.borderStrong
        }
        clip: true

        // 1) Frame 小画板顶栏（内嵌于小画板边框内，顶部随内圆角贴合、底部平直分隔，绝不溢出直角）
        Item {
            id: frameHeader
            visible: nodeRoot.isFrame
            anchors.top: parent.top
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.topMargin: nodeFrameRect.border.width
            anchors.leftMargin: nodeFrameRect.border.width
            anchors.rightMargin: nodeFrameRect.border.width
            height: Math.max(0, Math.min(nodeFrameRect.height - nodeFrameRect.border.width * 2,
                                         nodeRoot.frameHeaderHeight - nodeFrameRect.border.width))
            clip: true

            Rectangle {
                readonly property real innerRadius: Math.max(0, nodeFrameRect.radius - nodeFrameRect.border.width)
                anchors.top: parent.top
                anchors.left: parent.left
                anchors.right: parent.right
                height: parent.height + innerRadius
                radius: innerRadius
                color: Theme.bgElevated
            }

            Rectangle {
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.bottom: parent.bottom
                height: 1
                color: Theme.borderSubtle
            }

            MText {
                visible: nodeRoot.inViewport && !nodeRoot.editingText
                x: Math.max(4, Math.round(10 * nodeRoot.canvasZoom))
                y: 0
                width: Math.max(0, (parent.width - x * 2) / nodeRoot.liveTextScale)
                height: parent.height / nodeRoot.liveTextScale
                transformOrigin: Item.TopLeft
                scale: nodeRoot.liveTextScale
                verticalAlignment: Qt.AlignVCenter
                text: String(nodeRoot.nodeData.title || "小画板")
                color: Theme.textEmphasis
                fontSize: Math.max(6, Math.min(120, Theme.fontSizeMd * nodeRoot.effectiveTextZoom))
                fontWeight: Theme.weightEmphasis
                elideRight: true
            }

            TextInput {
                id: frameTitleInput
                visible: nodeRoot.isFrame && nodeRoot.editingText
                anchors.fill: parent
                anchors.leftMargin: Math.max(4, Math.round(10 * nodeRoot.canvasZoom))
                anchors.rightMargin: Math.max(4, Math.round(10 * nodeRoot.canvasZoom))
                verticalAlignment: TextInput.AlignVCenter
                selectByMouse: true
                color: Theme.textEmphasis
                selectionColor: Theme.textSelectionBg
                selectedTextColor: Theme.textSelectionFg
                font.family: Theme.fontFamily
                font.pixelSize: Math.max(6, Math.min(120, Math.round(Theme.fontSizeMd * nodeRoot.canvasZoom)))
                font.variableAxes: Theme.fontAxesEmphasis
                onAccepted: nodeRoot.commitEdit()
                onActiveFocusChanged: if (!activeFocus) nodeRoot.commitEdit()
                Keys.onEscapePressed: nodeRoot.commitEdit()
            }
        }

        // 2) Image 素材节点（三级互斥 LOD：高一级就绪后立刻清空低一级 source 释放重复显存）
        Image {
            id: thumbImg
            visible: nodeRoot.isImage && !nodeRoot.isMissingAsset && !nodeRoot.isOffline
                && !(nodeRoot.wantPreviewLod && previewImg.status === Image.Ready)
                && !(nodeRoot.wantUltraLod && ultraImg.status === Image.Ready)
            anchors.fill: parent
            asynchronous: true
            cache: false
            smooth: true
            mipmap: AppShellController.thumbMode === "quality"
            fillMode: Image.PreserveAspectFit
            source: (nodeRoot.isImage && nodeRoot.inViewport && !nodeRoot.isMissingAsset && !nodeRoot.isOffline
                && !(nodeRoot.wantPreviewLod && previewImg.status === Image.Ready)
                && !(nodeRoot.wantUltraLod && ultraImg.status === Image.Ready))
                ? nodeRoot.thumbUrl : ""
        }

        Image {
            id: previewImg
            visible: nodeRoot.wantPreviewLod && status === Image.Ready
                && !(nodeRoot.wantUltraLod && ultraImg.status === Image.Ready)
            anchors.fill: parent
            asynchronous: true
            cache: false
            smooth: true
            mipmap: false
            fillMode: Image.PreserveAspectFit
            source: (nodeRoot.wantPreviewLod && !(nodeRoot.wantUltraLod && ultraImg.status === Image.Ready))
                ? nodeRoot.previewUrl : ""
        }

        Image {
            id: ultraImg
            visible: nodeRoot.wantUltraLod && status === Image.Ready
            anchors.fill: parent
            asynchronous: true
            autoTransform: true
            cache: false
            smooth: true
            mipmap: false
            sourceSize: Qt.size(nodeRoot.ultraMaxEdge, nodeRoot.ultraMaxEdge)
            fillMode: Image.PreserveAspectFit
            source: nodeRoot.wantUltraLod ? nodeRoot.fileUrl : ""
        }

        // 选中图片的高亮直角矩形边框（紧贴实际渲染图片边缘，而非外框比例）
        Rectangle {
            visible: nodeRoot.isPlainImage && nodeRoot.isSelected
            x: nodeRoot.contentX
            y: nodeRoot.contentY
            width: nodeRoot.contentW
            height: nodeRoot.contentH
            radius: 0
            color: "transparent"
            border.width: 2
            border.color: Theme.accent
            z: 3
        }

        ColumnLayout {
            visible: nodeRoot.isImage && (nodeRoot.isMissingAsset || nodeRoot.isOffline)
            anchors.centerIn: parent
            width: Math.max(20, parent.width - 16)
            spacing: 4

            MText {
                Layout.alignment: Qt.AlignHCenter
                text: nodeRoot.isMissingAsset ? "⚠ 原素材已移除" : "⚠ 磁盘卷离线"
                color: nodeRoot.isMissingAsset ? Theme.statusError : Theme.statusBusy
                fontSize: Math.max(8, Math.min(36, Theme.fontSizeXs * nodeRoot.effectiveTextZoom))
                fontWeight: Theme.weightEmphasis
            }

            MText {
                Layout.fillWidth: true
                horizontalAlignment: Qt.AlignHCenter
                text: nodeRoot.isMissingAsset ? "节点已安全降级为占位符" : String(nodeRoot.nodeData.fileName || "")
                color: Theme.textMuted
                fontSize: Math.max(8, Math.min(28, Theme.fontSizeXs * nodeRoot.effectiveTextZoom))
                wrap: true
                maxLines: 2
            }
        }

        // 3) Text 文字注释节点（1:1 物理像素渲染，可拖拽移动与八方向调大小，双击原生 IME 编辑）
        Item {
            id: textEditDragBar
            visible: nodeRoot.isText && nodeRoot.editingText
            anchors.top: parent.top
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.topMargin: nodeFrameRect.border.width
            anchors.leftMargin: nodeFrameRect.border.width
            anchors.rightMargin: nodeFrameRect.border.width
            height: 22
            clip: true

            Rectangle {
                readonly property real innerRadius: Math.max(0, nodeFrameRect.radius - nodeFrameRect.border.width)
                anchors.top: parent.top
                anchors.left: parent.left
                anchors.right: parent.right
                height: parent.height + innerRadius
                radius: innerRadius
                color: Theme.bgChrome
            }

            RowLayout {
                anchors.fill: parent
                anchors.leftMargin: 8
                anchors.rightMargin: 8
                spacing: 6

                MText {
                    text: "⋮⋮ 拖动移动"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    fontWeight: Theme.weightRegular
                }

                Item { Layout.fillWidth: true }

                MText {
                    text: "Esc 完成"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    fontWeight: Theme.weightRegular
                }
            }

            MouseArea {
                anchors.fill: parent
                enabled: !nodeRoot.spaceHeld && !LibraryController.readOnly
                acceptedButtons: Qt.LeftButton
                cursorShape: pressed ? Qt.ClosedHandCursor : Qt.OpenHandCursor
                property point lastGlobal: Qt.point(0, 0)
                property bool dragged: false

                onPressed: (m) => {
                    if (!nodeRoot.isSelected) BoardController.selectNode(nodeRoot.nodeId, false)
                    lastGlobal = mapToGlobal(m.x, m.y)
                    dragged = false
                    BoardController.beginTransform([nodeRoot.nodeId])
                }
                onPositionChanged: (m) => {
                    if (!pressed) return
                    const cur = mapToGlobal(m.x, m.y)
                    const dxW = (cur.x - lastGlobal.x) / Math.max(0.1, nodeRoot.canvasZoom)
                    const dyW = (cur.y - lastGlobal.y) / Math.max(0.1, nodeRoot.canvasZoom)
                    if (Math.abs(dxW) > 0.01 || Math.abs(dyW) > 0.01) {
                        dragged = true
                        lastGlobal = cur
                        BoardController.moveNodesInMemory([nodeRoot.nodeId], dxW, dyW)
                    }
                }
                onReleased: {
                    if (dragged) BoardController.finishTransform(true)
                }
                onCanceled: {
                    if (dragged) BoardController.finishTransform(false)
                }
            }
        }

        MText {
            visible: nodeRoot.inViewport && nodeRoot.isText && !nodeRoot.editingText
            x: Math.max(4, Math.round(10 * nodeRoot.canvasZoom))
            y: Math.max(4, Math.round(10 * nodeRoot.canvasZoom))
            width: Math.max(0, (parent.width - x * 2) / nodeRoot.liveTextScale)
            height: Math.max(0, (parent.height - y * 2) / nodeRoot.liveTextScale)
            transformOrigin: Item.TopLeft
            scale: nodeRoot.liveTextScale
            verticalAlignment: Qt.AlignTop
            text: String(nodeRoot.nodeData.text || "双击编辑文字注释...")
            color: nodeRoot.effectiveTextColor
            fontSize: Math.max(6, Math.min(320, nodeRoot.textFontSize * nodeRoot.effectiveTextZoom))
            fontWeight: nodeRoot.effectiveTextWeight
            font.italic: nodeRoot.textItalic
            font.underline: nodeRoot.textUnderline
            wrap: true
            maxLines: 0
        }

        TextEdit {
            id: textNoteEdit
            visible: nodeRoot.isText && nodeRoot.editingText
            anchors.top: textEditDragBar.bottom
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.bottom: parent.bottom
            anchors.margins: Math.max(4, Math.round(8 * nodeRoot.canvasZoom))
            wrapMode: TextEdit.Wrap
            selectByMouse: true
            color: nodeRoot.effectiveTextColor
            selectionColor: Theme.textSelectionBg
            selectedTextColor: Theme.textSelectionFg
            font.family: Theme.fontFamily
            font.pixelSize: Math.max(6, Math.min(320, Math.round(nodeRoot.textFontSize * nodeRoot.canvasZoom)))
            font.variableAxes: ({ "wght": nodeRoot.effectiveTextWeight })
            font.italic: nodeRoot.textItalic
            font.underline: nodeRoot.textUnderline
            onActiveFocusChanged: if (!activeFocus) nodeRoot.commitEdit()
            Keys.onEscapePressed: nodeRoot.commitEdit()
        }
    }

    // 小画板标题栏交互：按住标题栏才可拖动整个小画板（双击重命名）
    MouseArea {
        id: frameHeaderDragArea
        visible: nodeRoot.isFrame
        anchors.top: parent.top
        anchors.left: parent.left
        anchors.right: parent.right
        height: Math.min(parent.height, nodeRoot.frameHeaderHeight)
        z: 6
        enabled: nodeRoot.isFrame && !nodeRoot.spaceHeld && !nodeRoot.editingText
        acceptedButtons: Qt.LeftButton
        cursorShape: pressed ? Qt.ClosedHandCursor : Qt.OpenHandCursor

        property point lastGlobal: Qt.point(0, 0)
        property bool dragged: false

        onPressed: (m) => {
            const additive = (m.modifiers & Qt.ControlModifier) !== 0 || (m.modifiers & Qt.ShiftModifier) !== 0
            if (!nodeRoot.isSelected || additive) {
                BoardController.selectNode(nodeRoot.nodeId, additive)
            }
            lastGlobal = mapToGlobal(m.x, m.y)
            dragged = false
            BoardController.beginTransform(BoardController.selectedNodeIds)
        }

        onPositionChanged: (m) => {
            if (!pressed || LibraryController.readOnly) return
            const cur = mapToGlobal(m.x, m.y)
            const dxW = (cur.x - lastGlobal.x) / Math.max(0.1, nodeRoot.canvasZoom)
            const dyW = (cur.y - lastGlobal.y) / Math.max(0.1, nodeRoot.canvasZoom)
            if (Math.abs(dxW) > 0.01 || Math.abs(dyW) > 0.01) {
                dragged = true
                lastGlobal = cur
                BoardController.moveNodesInMemory(BoardController.selectedNodeIds, dxW, dyW)
            }
        }

        onReleased: {
            if (dragged) {
                BoardController.finishTransform(true)
            }
        }
        onCanceled: {
            if (dragged) {
                BoardController.finishTransform(false)
            }
        }

        onDoubleClicked: nodeRoot.startEdit()
    }

    // 小画板空白主体交互：单击仅选中小画板；按下拖动可在小画板内部框选多张图片/文字
    MouseArea {
        id: frameBodyArea
        visible: nodeRoot.isFrame
        anchors.top: frameHeaderDragArea.bottom
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        z: 5
        enabled: nodeRoot.isFrame && !nodeRoot.spaceHeld && !nodeRoot.editingText
        acceptedButtons: Qt.LeftButton
        cursorShape: marqueeStarted ? Qt.CrossCursor : Qt.ArrowCursor

        property point startScene: Qt.point(0, 0)
        property point curScene: Qt.point(0, 0)
        property bool marqueeStarted: false
        property bool marqueeAdditive: false

        onPressed: (m) => {
            startScene = mapToItem(nodeRoot.parent, m.x, m.y)
            curScene = startScene
            marqueeStarted = false
            marqueeAdditive = (m.modifiers & Qt.ControlModifier) !== 0 || (m.modifiers & Qt.ShiftModifier) !== 0
        }

        onPositionChanged: (m) => {
            if (!pressed) return
            curScene = mapToItem(nodeRoot.parent, m.x, m.y)
            if (!marqueeStarted &&
                (Math.abs(curScene.x - startScene.x) >= 4 || Math.abs(curScene.y - startScene.y) >= 4)) {
                marqueeStarted = true
            }
            if (marqueeStarted) {
                const sx = Math.min(startScene.x, curScene.x)
                const sy = Math.min(startScene.y, curScene.y)
                const sw = Math.abs(curScene.x - startScene.x)
                const sh = Math.abs(curScene.y - startScene.y)
                nodeRoot.marqueeUpdated(true, sx, sy, sw, sh)
            }
        }

        onReleased: {
            if (marqueeStarted) {
                marqueeStarted = false
                const sx = Math.min(startScene.x, curScene.x)
                const sy = Math.min(startScene.y, curScene.y)
                const sw = Math.abs(curScene.x - startScene.x)
                const sh = Math.abs(curScene.y - startScene.y)
                nodeRoot.marqueeCommitted(sx, sy, sw, sh, marqueeAdditive, nodeRoot.nodeId)
            } else {
                BoardController.selectNode(nodeRoot.nodeId, marqueeAdditive)
            }
        }

        onCanceled: {
            if (marqueeStarted) {
                marqueeStarted = false
                nodeRoot.marqueeUpdated(false, 0, 0, 0, 0)
            }
        }
    }

    // 60fps 非小画板节点（图片/文字）选择与拖拽交互（图片热区紧贴实际图片像素；空格按住时透传给画布平移）
    MouseArea {
        id: nodeMouseArea
        visible: !nodeRoot.isFrame
        x: nodeRoot.contentX
        y: nodeRoot.contentY
        width: nodeRoot.contentW
        height: nodeRoot.contentH
        z: 5
        enabled: !nodeRoot.isFrame && !nodeRoot.spaceHeld && !nodeRoot.editingText
        hoverEnabled: nodeRoot.isText
        acceptedButtons: Qt.LeftButton
        cursorShape: pressed ? Qt.ClosedHandCursor : Qt.OpenHandCursor

        property point lastGlobal: Qt.point(0, 0)
        property bool dragged: false

        onPressed: (m) => {
            const additive = (m.modifiers & Qt.ControlModifier) !== 0 || (m.modifiers & Qt.ShiftModifier) !== 0
            if (!nodeRoot.isSelected || additive) {
                BoardController.selectNode(nodeRoot.nodeId, additive)
            }
            lastGlobal = mapToGlobal(m.x, m.y)
            dragged = false
            BoardController.beginTransform(BoardController.selectedNodeIds)
        }

        onPositionChanged: (m) => {
            if (!pressed || LibraryController.readOnly) return
            const cur = mapToGlobal(m.x, m.y)
            const dxW = (cur.x - lastGlobal.x) / Math.max(0.1, nodeRoot.canvasZoom)
            const dyW = (cur.y - lastGlobal.y) / Math.max(0.1, nodeRoot.canvasZoom)
            if (Math.abs(dxW) > 0.01 || Math.abs(dyW) > 0.01) {
                dragged = true
                lastGlobal = cur
                BoardController.moveNodesInMemory(BoardController.selectedNodeIds, dxW, dyW)
            }
        }

        onReleased: {
            if (dragged) {
                BoardController.finishTransform(true)
            }
        }
        onCanceled: {
            if (dragged) {
                BoardController.finishTransform(false)
            }
        }

        onDoubleClicked: nodeRoot.startEdit()
    }

    // 八方向 60fps 尺寸调整手柄（按需 Loader 挂载：未选中节点零手柄 Item/MouseArea 内存开销）
    Loader {
        anchors.fill: parent
        z: 10
        active: nodeRoot.isSelected && !LibraryController.readOnly && !nodeRoot.spaceHeld
        sourceComponent: Component {
            Item {
                anchors.fill: parent
                Repeater {
                    model: [
                        { dir: "e",  corner: false, cur: Qt.SizeHorCursor },
                        { dir: "w",  corner: false, cur: Qt.SizeHorCursor },
                        { dir: "s",  corner: false, cur: Qt.SizeVerCursor },
                        { dir: "n",  corner: false, cur: Qt.SizeVerCursor },
                        { dir: "nw", corner: true,  cur: Qt.SizeFDiagCursor },
                        { dir: "se", corner: true,  cur: Qt.SizeFDiagCursor },
                        { dir: "ne", corner: true,  cur: Qt.SizeBDiagCursor },
                        { dir: "sw", corner: true,  cur: Qt.SizeBDiagCursor }
                    ]

                    delegate: Item {
                        id: handleWrap
                        required property var modelData
                        readonly property string dir: String(modelData.dir)
                        readonly property bool isCorner: modelData.corner === true

                        z: isCorner ? 12 : 10
                        x: {
                            if (dir === "w" || dir === "nw" || dir === "sw") return nodeRoot.contentX - 5
                            if (dir === "e" || dir === "ne" || dir === "se") return nodeRoot.contentX + nodeRoot.contentW - 5
                            return nodeRoot.contentX + 6
                        }
                        y: {
                            if (dir === "n" || dir === "nw" || dir === "ne") return nodeRoot.contentY - 5
                            if (dir === "s" || dir === "sw" || dir === "se") return nodeRoot.contentY + nodeRoot.contentH - 5
                            return nodeRoot.contentY + 6
                        }
                        width: isCorner ? 10 : ((dir === "n" || dir === "s") ? Math.max(0, nodeRoot.contentW - 12) : 10)
                        height: isCorner ? 10 : ((dir === "w" || dir === "e") ? Math.max(0, nodeRoot.contentH - 12) : 10)

                        Rectangle {
                            visible: handleWrap.isCorner
                            anchors.centerIn: parent
                            width: 9
                            height: 9
                            radius: 2
                            color: Theme.accent
                            border.width: 1.5
                            border.color: Theme.bgCanvas
                        }

                        MouseArea {
                            anchors.fill: parent
                            anchors.margins: handleWrap.isCorner ? -3 : 0
                            cursorShape: handleWrap.modelData.cur
                            property point startGlobal: Qt.point(0, 0)
                            property real startWx: 0
                            property real startWy: 0
                            property real startW: 200
                            property real startH: 200
                            property bool lockAspect: false

                            onPressed: (m) => {
                                const z = Math.max(0.1, nodeRoot.canvasZoom)
                                startGlobal = mapToGlobal(m.x, m.y)
                                lockAspect = nodeRoot.isPlainImage && nodeRoot.contentW > 1 && nodeRoot.contentH > 1
                                if (lockAspect) {
                                    startWx = nodeRoot.worldX + nodeRoot.contentX / z
                                    startWy = nodeRoot.worldY + nodeRoot.contentY / z
                                    startW = nodeRoot.contentW / z
                                    startH = nodeRoot.contentH / z
                                } else {
                                    startWx = nodeRoot.worldX
                                    startWy = nodeRoot.worldY
                                    startW = nodeRoot.worldWidth
                                    startH = nodeRoot.worldHeight
                                }
                                BoardController.beginTransform([nodeRoot.nodeId])
                            }
                            onPositionChanged: (m) => {
                                if (!pressed) return
                                const cur = mapToGlobal(m.x, m.y)
                                const z = Math.max(0.1, nodeRoot.canvasZoom)
                                const dx = (cur.x - startGlobal.x) / z
                                const dy = (cur.y - startGlobal.y) / z
                                const minW = nodeRoot.isFrame ? 120 : 40
                                const minH = nodeRoot.isFrame ? 80 : 40
                                let nx = startWx
                                let ny = startWy
                                let nw = startW
                                let nh = startH

                                if (lockAspect && startH > 0.001 && startW > 0.001) {
                                    const minScale = Math.max(minW / startW, minH / startH)
                                    if (handleWrap.isCorner) {
                                        const candW = handleWrap.dir.indexOf("e") >= 0 ? (startW + dx) : (startW - dx)
                                        const candH = handleWrap.dir.indexOf("s") >= 0 ? (startH + dy) : (startH - dy)
                                        const sw = candW / startW
                                        const sh = candH / startH
                                        const scale = Math.max(minScale, Math.abs(sw - 1) >= Math.abs(sh - 1) ? sw : sh)
                                        nw = startW * scale
                                        nh = startH * scale
                                        nx = handleWrap.dir.indexOf("w") >= 0 ? (startWx + startW - nw) : startWx
                                        ny = handleWrap.dir.indexOf("n") >= 0 ? (startWy + startH - nh) : startWy
                                    } else if (handleWrap.dir === "e" || handleWrap.dir === "w") {
                                        const candW = handleWrap.dir === "e" ? (startW + dx) : (startW - dx)
                                        const scale = Math.max(minScale, candW / startW)
                                        nw = startW * scale
                                        nh = startH * scale
                                        nx = handleWrap.dir === "w" ? (startWx + startW - nw) : startWx
                                        ny = startWy + (startH - nh) * 0.5
                                    } else {
                                        const candH = handleWrap.dir === "s" ? (startH + dy) : (startH - dy)
                                        const scale = Math.max(minScale, candH / startH)
                                        nw = startW * scale
                                        nh = startH * scale
                                        nx = startWx + (startW - nw) * 0.5
                                        ny = handleWrap.dir === "n" ? (startWy + startH - nh) : startWy
                                    }
                                } else {
                                    if (handleWrap.dir.indexOf("e") >= 0) {
                                        nw = Math.max(minW, startW + dx)
                                    }
                                    if (handleWrap.dir.indexOf("s") >= 0) {
                                        nh = Math.max(minH, startH + dy)
                                    }
                                    if (handleWrap.dir.indexOf("w") >= 0) {
                                        nw = Math.max(minW, startW - dx)
                                        nx = startWx + (startW - nw)
                                    }
                                    if (handleWrap.dir.indexOf("n") >= 0) {
                                        nh = Math.max(minH, startH - dy)
                                        ny = startWy + (startH - nh)
                                    }
                                }
                                BoardController.setNodeRectInMemory(nodeRoot.nodeId, nx, ny, nw, nh)
                            }
                            onReleased: BoardController.finishTransform(false)
                            onCanceled: BoardController.finishTransform(false)
                        }
                    }
                }
            }
        }
    }
}
