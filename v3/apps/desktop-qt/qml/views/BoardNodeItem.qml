pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: nodeRoot

    required property var nodeData
    property real canvasZoom: 1.0
    property bool spaceHeld: false

    readonly property string nodeId: String(nodeData.id || "")
    readonly property string nodeType: String(nodeData.nodeType || "image")
    readonly property bool isFrame: nodeType === "frame"
    readonly property bool isImage: nodeType === "image"
    readonly property bool isText: nodeType === "text"
    readonly property bool isSelected: BoardController.selectedNodeIds.indexOf(nodeRoot.nodeId) >= 0
    readonly property bool isMissingAsset: nodeData.missingAsset === true
    readonly property bool isOffline: nodeData.isOffline === true

    property bool editingText: false

    x: Number(nodeData.wx || 0)
    y: Number(nodeData.wy || 0)
    width: Math.max(40, Number(nodeData.width || 200))
    height: Math.max(40, Number(nodeData.height || 200))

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

    // 节点底板（Frame / Image / Text）
    Rectangle {
        anchors.fill: parent
        radius: nodeRoot.isFrame ? Theme.radiusMd : Theme.radiusSm
        color: nodeRoot.isFrame
            ? Theme.bgChrome
            : (nodeRoot.isText ? Theme.bgElevated : Theme.bgCanvas)
        opacity: nodeRoot.isFrame ? 0.72 : 1.0
        border.width: nodeRoot.isSelected ? 2 : 1
        border.color: nodeRoot.isSelected
            ? Theme.accent
            : (nodeRoot.isMissingAsset ? Theme.statusError : Theme.borderStrong)
        clip: true

        // 1) Frame 小画板顶栏（标题同步 board_text_fts）
        Rectangle {
            visible: nodeRoot.isFrame
            anchors.top: parent.top
            anchors.left: parent.left
            anchors.right: parent.right
            height: 28
            color: Theme.bgElevated

            MText {
                visible: !nodeRoot.editingText
                anchors.fill: parent
                anchors.leftMargin: 10
                anchors.rightMargin: 10
                verticalAlignment: Text.AlignVCenter
                text: String(nodeRoot.nodeData.title || "小画板")
                color: Theme.textPrimary
                fontSize: Theme.fontSizeSm
                fontWeight: Theme.weightLabel
                elideRight: true
            }

            TextInput {
                id: frameTitleInput
                visible: nodeRoot.isFrame && nodeRoot.editingText
                anchors.fill: parent
                anchors.leftMargin: 10
                anchors.rightMargin: 10
                verticalAlignment: TextInput.AlignVCenter
                selectByMouse: true
                color: Theme.textPrimary
                selectionColor: Theme.textSelectionBg
                selectedTextColor: Theme.textSelectionFg
                font.family: Theme.fontFamily
                font.pixelSize: Theme.fontSizeSm
                onAccepted: nodeRoot.commitEdit()
                onActiveFocusChanged: if (!activeFocus) nodeRoot.commitEdit()
            }
        }

        // 2) Image 素材节点（正常渲染 / 离线卷 / ON DELETE SET NULL 安全占位降级）
        Image {
            visible: nodeRoot.isImage && !nodeRoot.isMissingAsset && !nodeRoot.isOffline
            anchors.fill: parent
            anchors.margins: 1
            asynchronous: true
            cache: true
            smooth: true
            fillMode: Image.PreserveAspectFit
            source: nodeRoot.nodeData.thumbUrl ? String(nodeRoot.nodeData.thumbUrl) : ""
        }

        ColumnLayout {
            visible: nodeRoot.isImage && (nodeRoot.isMissingAsset || nodeRoot.isOffline)
            anchors.centerIn: parent
            width: parent.width - 16
            spacing: 4

            MText {
                Layout.alignment: Qt.AlignHCenter
                text: nodeRoot.isMissingAsset ? "⚠ 原素材已移除" : "⚠ 磁盘卷离线"
                color: nodeRoot.isMissingAsset ? Theme.statusError : Theme.statusBusy
                fontSize: Theme.fontSizeXs
                fontWeight: Theme.weightLabel
            }

            MText {
                Layout.fillWidth: true
                horizontalAlignment: Text.AlignHCenter
                text: nodeRoot.isMissingAsset ? "节点已安全降级为占位符" : String(nodeRoot.nodeData.fileName || "")
                color: Theme.textMuted
                fontSize: 10
                wrap: true
                maxLines: 2
            }
        }

        // 3) Text 文字注释节点（双击原生 IME 编辑并同步 board_text_fts）
        MText {
            visible: nodeRoot.isText && !nodeRoot.editingText
            anchors.fill: parent
            anchors.margins: 10
            text: String(nodeRoot.nodeData.text || "双击编辑文字注释...")
            color: Theme.textPrimary
            fontSize: Theme.fontSizeSm
            wrap: true
            maxLines: 0
        }

        TextEdit {
            id: textNoteEdit
            visible: nodeRoot.isText && nodeRoot.editingText
            anchors.fill: parent
            anchors.margins: 10
            wrapMode: TextEdit.Wrap
            selectByMouse: true
            color: Theme.textPrimary
            selectionColor: Theme.textSelectionBg
            selectedTextColor: Theme.textSelectionFg
            font.family: Theme.fontFamily
            font.pixelSize: Theme.fontSizeSm
            onActiveFocusChanged: if (!activeFocus) nodeRoot.commitEdit()
        }
    }

    // 60fps 节点选择与拖拽交互（空格按住时透传给画布平移）
    MouseArea {
        anchors.fill: parent
        enabled: !nodeRoot.spaceHeld && !nodeRoot.editingText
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

        onDoubleClicked: nodeRoot.startEdit()
    }

    // 右下角 60fps 缩放手柄
    Rectangle {
        visible: nodeRoot.isSelected && !LibraryController.readOnly && !nodeRoot.editingText
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        anchors.rightMargin: -4
        anchors.bottomMargin: -4
        width: 10
        height: 10
        radius: 2
        color: Theme.accent
        border.width: 1
        border.color: Theme.bgCanvas

        MouseArea {
            anchors.fill: parent
            anchors.margins: -3
            cursorShape: Qt.SizeFDiagCursor
            property point startGlobal: Qt.point(0, 0)
            property real startW: 200
            property real startH: 200

            onPressed: (m) => {
                startGlobal = mapToGlobal(m.x, m.y)
                startW = nodeRoot.width
                startH = nodeRoot.height
                BoardController.beginTransform([nodeRoot.nodeId])
            }
            onPositionChanged: (m) => {
                if (!pressed) return
                const cur = mapToGlobal(m.x, m.y)
                const dw = (cur.x - startGlobal.x) / Math.max(0.1, nodeRoot.canvasZoom)
                const dh = (cur.y - startGlobal.y) / Math.max(0.1, nodeRoot.canvasZoom)
                BoardController.resizeNodeInMemory(nodeRoot.nodeId, startW + dw, startH + dh)
            }
            onReleased: BoardController.finishTransform(false)
        }
    }
}
