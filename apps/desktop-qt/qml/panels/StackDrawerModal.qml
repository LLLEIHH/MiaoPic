// StackDrawerModal.qml — 堆叠素材详情、成员选择预览与衍生血缘 DAG 抽屉弹窗
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import MiaoPic

MModal {
    id: drawerModal
    objectName: "stackDrawerModal"

    property var stackDetail: AiMcpController.activeStackDetail
    property string activeTab: "timeline" // "timeline" | "dag"
    property string selectedAssetId: ""
    property bool shortcutsEnabled: true
    property bool pausedForLightbox: false

    signal requestCompare(var assetIds)
    signal requestLocateAsset(string assetId)
    signal requestOpenLightbox(var items, int index)
    signal requestRenameStack(string stackId, string currentTitle)

    readonly property var stackMeta: (stackDetail && stackDetail.stack) ? stackDetail.stack : ({})
    readonly property var stackItems: (stackDetail && stackDetail.items) ? stackDetail.items : []
    readonly property var lineageEdges: (stackDetail && stackDetail.lineageEdges) ? stackDetail.lineageEdges : []
    readonly property string stackId: stackMeta.id ? String(stackMeta.id) : ""
    readonly property string coverId: stackMeta.coverAssetId ? String(stackMeta.coverAssetId) : ""
    readonly property string customTitle: {
        const t = stackMeta.title ? String(stackMeta.title).trim() : ""
        return (t.length > 0 && t !== "素材叠详情") ? t : ""
    }
    readonly property int selectedIndex: {
        if (drawerModal.selectedAssetId.length === 0) return -1
        for (let i = 0; i < drawerModal.stackItems.length; ++i) {
            if (String(drawerModal.stackItems[i].id || "") === drawerModal.selectedAssetId) return i
        }
        return -1
    }
    readonly property bool keyboardReady: drawerModal.open && !drawerModal.pausedForLightbox
        && drawerModal.shortcutsEnabled && drawerModal.activeTab === "timeline"
        && !AppShellController.shortcutRecording
    readonly property bool canSpacePreview: drawerModal.keyboardReady && drawerModal.stackItems.length > 0

    function fileNameForId(aid: string): string {
        for (let i = 0; i < stackItems.length; ++i) {
            if (String(stackItems[i].id) === aid) return String(stackItems[i].fileName || aid)
        }
        return aid
    }

    function formatDuration(msVal: real): string {
        const ms = Math.max(0, Math.round(msVal || 0))
        if (ms <= 0) return ""
        const totalSec = Math.floor(ms / 1000)
        const hrs = Math.floor(totalSec / 3600)
        const mins = Math.floor((totalSec % 3600) / 60)
        const secs = totalSec % 60
        const pad2 = (n) => (n < 10 ? ("0" + n) : String(n))
        return hrs > 0 ? (hrs + ":" + pad2(mins) + ":" + pad2(secs)) : (pad2(mins) + ":" + pad2(secs))
    }

    function compareTopIds(): var {
        const out = []
        for (let i = 0; i < Math.min(4, stackItems.length); ++i) {
            out.push(String(stackItems[i].id))
        }
        return out
    }

    function syncSelectionToItems(): void {
        if (drawerModal.stackItems.length === 0) {
            drawerModal.selectedAssetId = ""
            return
        }
        if (drawerModal.selectedIndex >= 0) return
        if (drawerModal.coverId.length > 0) {
            for (let i = 0; i < drawerModal.stackItems.length; ++i) {
                if (String(drawerModal.stackItems[i].id || "") === drawerModal.coverId) {
                    drawerModal.selectedAssetId = drawerModal.coverId
                    return
                }
            }
        }
        drawerModal.selectedAssetId = String(drawerModal.stackItems[0].id || "")
    }

    function selectAssetById(assetId: string): void {
        const aid = String(assetId || "")
        if (aid.length === 0) return
        for (let i = 0; i < drawerModal.stackItems.length; ++i) {
            if (String(drawerModal.stackItems[i].id || "") === aid) {
                drawerModal.selectedAssetId = aid
                memberGrid.positionViewAtIndex(i, GridView.Contain)
                return
            }
        }
    }

    function selectIndex(idx: int): void {
        if (drawerModal.stackItems.length === 0) return
        const clamped = Math.max(0, Math.min(drawerModal.stackItems.length - 1, idx))
        drawerModal.selectedAssetId = String(drawerModal.stackItems[clamped].id || "")
        memberGrid.positionViewAtIndex(clamped, GridView.Contain)
    }

    function openIndexInLightbox(idx: int): void {
        if (idx < 0 || idx >= drawerModal.stackItems.length) return
        drawerModal.selectIndex(idx)
        drawerModal.requestOpenLightbox(drawerModal.stackItems, idx)
    }

    function openSelectedInLightbox(): void {
        if (drawerModal.stackItems.length === 0) return
        const idx = drawerModal.selectedIndex >= 0 ? drawerModal.selectedIndex : 0
        drawerModal.openIndexInLightbox(idx)
    }

    Component.onCompleted: {
        drawerModal.syncSelectionToItems()
        if (drawerModal.open && !drawerModal.pausedForLightbox) {
            Qt.callLater(() => drawerModal.forceActiveFocus())
        }
    }
    onStackItemsChanged: drawerModal.syncSelectionToItems()
    onOpenChanged: {
        if (drawerModal.open) {
            drawerModal.syncSelectionToItems()
            if (!drawerModal.pausedForLightbox) Qt.callLater(() => drawerModal.forceActiveFocus())
        }
    }
    onPausedForLightboxChanged: {
        if (!drawerModal.pausedForLightbox && drawerModal.open) {
            Qt.callLater(() => drawerModal.forceActiveFocus())
        }
    }

    open: AiMcpController.stackDrawerOpen
    resizable: true
    draggable: true
    dialogWidth: 760
    dialogHeight: 540
    minDialogWidth: 520
    minDialogHeight: 380
    title: (drawerModal.customTitle.length > 0 ? drawerModal.customTitle : "堆叠素材")
        + " (" + drawerModal.stackItems.length + " 项)"
    onClosed: AiMcpController.closeStackDrawer()

    Keys.onPressed: (ev) => {
        if (!drawerModal.keyboardReady || drawerModal.stackItems.length === 0) return
        const cols = Math.max(1, memberGrid.gridColumns)
        const cur = drawerModal.selectedIndex >= 0 ? drawerModal.selectedIndex : 0
        if (ev.key === Qt.Key_Left) {
            drawerModal.selectIndex(cur - 1)
            ev.accepted = true
        } else if (ev.key === Qt.Key_Right) {
            drawerModal.selectIndex(cur + 1)
            ev.accepted = true
        } else if (ev.key === Qt.Key_Up) {
            drawerModal.selectIndex(cur - cols)
            ev.accepted = true
        } else if (ev.key === Qt.Key_Down) {
            drawerModal.selectIndex(cur + cols)
            ev.accepted = true
        }
    }

    ColumnLayout {
        Layout.fillWidth: true
        Layout.fillHeight: true
        spacing: 12

        // 顶栏：视图切换 + 解散/对比
        RowLayout {
            Layout.fillWidth: true
            spacing: 8

            MOptionChipsRow {
                model: [
                    { id: "timeline", label: "成员变体" },
                    { id: "dag", label: "衍生 DAG (" + drawerModal.lineageEdges.length + ")" }
                ]
                currentValue: drawerModal.activeTab
                onSelected: (v) => drawerModal.activeTab = String(v)
            }
            Item { Layout.fillWidth: true }
            MButton {
                objectName: "stackDrawerRenameBtn"
                text: drawerModal.customTitle.length > 0 ? "重命名" : "命名"
                compact: true; variant: "ghost"
                enabled: !LibraryController.readOnly && drawerModal.stackId.length > 0
                onClicked: drawerModal.requestRenameStack(drawerModal.stackId, drawerModal.customTitle)
            }
            MButton {
                visible: drawerModal.stackItems.length >= 2
                text: "并排对比"; compact: true
                onClicked: {
                    const ids = drawerModal.compareTopIds()
                    drawerModal.requestCompare(ids)
                    AiMcpController.closeStackDrawer()
                }
            }
            MButton {
                id: dissolveBtn
                property bool armed: false
                text: armed ? "确认解散叠放" : "解散叠放…"
                compact: true; pill: true; variant: "danger"
                enabled: !LibraryController.readOnly && drawerModal.stackId.length > 0
                Timer {
                    id: dissolveArmTimer
                    interval: 4000
                    repeat: false
                    onTriggered: dissolveBtn.armed = false
                }
                onClicked: {
                    if (!armed) { armed = true; dissolveArmTimer.restart(); return }
                    dissolveArmTimer.stop()
                    armed = false
                    AiMcpController.dissolveStack(drawerModal.stackId)
                }
            }
        }

        Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }

        // Tab 1: 成员卡片响应式网格（单击选中、双击或空格打开大图预览 / 视频播放）
        GridView {
            id: memberGrid
            objectName: "stackMemberGrid"
            visible: drawerModal.activeTab === "timeline"
            Layout.fillWidth: true
            Layout.fillHeight: true
            clip: true
            readonly property int gridColumns: Math.max(2, Math.floor(Math.max(1, width) / 220))
            cellWidth: Math.floor(Math.max(1, width) / gridColumns)
            cellHeight: Math.round(Math.max(196, Math.min(280, cellWidth * 0.94)))
            model: drawerModal.stackItems
            ScrollBar.vertical: MScrollBar {}

            // 成员网格空白区域左键拖拽窗口（置于 contentItem 内 z=-1，卡片与滚动条优先响应，滚轮透传给 GridView）
            MouseArea {
                id: gridEmptyDragArea
                objectName: "stackGridEmptyDragArea"
                parent: memberGrid.contentItem
                x: 0
                y: memberGrid.contentY
                width: memberGrid.width
                height: memberGrid.height
                z: -1
                enabled: drawerModal.open && drawerModal.draggable
                acceptedButtons: Qt.LeftButton
                preventStealing: true
                cursorShape: drawerModal.dragging ? Qt.ClosedHandCursor : Qt.ArrowCursor
                onPressed: (mouse) => {
                    drawerModal.forceActiveFocus()
                    const p = gridEmptyDragArea.mapToItem(drawerModal, mouse.x, mouse.y)
                    drawerModal.beginCardDrag(p.x, p.y)
                    mouse.accepted = true
                }
                onPositionChanged: (mouse) => {
                    if (!pressed) return
                    const p = gridEmptyDragArea.mapToItem(drawerModal, mouse.x, mouse.y)
                    drawerModal.updateCardDrag(p.x, p.y)
                }
                onReleased: drawerModal.endCardDrag()
                onCanceled: drawerModal.endCardDrag()
            }

            delegate: Item {
                id: mWrap
                required property var modelData
                required property int index
                width: GridView.view.cellWidth
                height: GridView.view.cellHeight

                readonly property string itemId: String(modelData.id || "")
                readonly property bool isCover: itemId === drawerModal.coverId
                readonly property bool isSelected: itemId.length > 0 && itemId === drawerModal.selectedAssetId
                readonly property bool isOffline: modelData.isOffline === true
                readonly property string itemExt: String(modelData.ext || "").toUpperCase()
                readonly property bool isVideo: modelData.isVideo === true
                    || String(modelData.mediaKind || "") === "video"
                    || ["MP4", "M4V", "MOV", "MKV", "WEBM", "AVI", "WMV", "FLV", "TS", "M2TS", "MTS", "MPG", "MPEG", "OGV", "3GP"].indexOf(itemExt) >= 0
                readonly property string durationLabel: isVideo ? drawerModal.formatDuration(Number(modelData.durationMs || 0)) : ""
                readonly property string thumbSource: {
                    if (!drawerModal.open || mWrap.isOffline || mWrap.itemId.length === 0) return ""
                    const base = (modelData.thumbUrl && String(modelData.thumbUrl).length > 0)
                        ? String(modelData.thumbUrl)
                        : ("image://miaopic-thumb/asset/" + mWrap.itemId)
                    if (base.indexOf("edge=") >= 0) return base
                    return base + (base.indexOf("?") >= 0 ? "&" : "?") + "edge=512&prio=med"
                }

                Rectangle {
                    id: cardFrame
                    anchors { fill: parent; margins: 6 }
                    radius: Theme.radiusCard
                    color: mWrap.isSelected ? Theme.bgCardHover : (cardMouse.containsMouse ? Theme.bgCardHover : Theme.bgCard)
                    border.width: mWrap.isSelected ? 2 : 1
                    border.color: mWrap.isSelected ? Theme.accent : (cardMouse.containsMouse ? Theme.borderStrong : Theme.borderSubtle)
                    Behavior on border.color { ColorAnimation { duration: Theme.animMicro } }
                    Behavior on color { ColorAnimation { duration: Theme.animMicro } }

                    // 选中态外发光轻环（与主画廊卡片语义一致）
                    Rectangle {
                        anchors { fill: parent; margins: -2 }
                        z: -1
                        radius: Theme.radiusCard + 2
                        color: "transparent"
                        border.width: 2
                        border.color: Theme.accentRing
                        opacity: mWrap.isSelected ? 1.0 : 0.0
                        Behavior on opacity { NumberAnimation { duration: Theme.animMicro; easing.type: Easing.OutCubic } }
                    }

                    MouseArea {
                        id: cardMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: {
                            drawerModal.selectIndex(mWrap.index)
                            drawerModal.forceActiveFocus()
                        }
                        onDoubleClicked: drawerModal.openIndexInLightbox(mWrap.index)
                    }

                    ColumnLayout {
                        anchors { fill: parent; margins: 8 }
                        spacing: 6

                        Rectangle {
                            Layout.fillWidth: true; Layout.fillHeight: true
                            radius: Theme.radiusSm; color: Theme.bgCardMedia; clip: true

                            Image {
                                anchors.fill: parent
                                asynchronous: true; cache: false; fillMode: Image.PreserveAspectFit
                                smooth: true
                                source: mWrap.thumbSource
                            }

                            MText {
                                anchors.centerIn: parent
                                visible: mWrap.isOffline
                                text: "离线文件"
                                color: Theme.textMuted
                                fontSize: Theme.fontSizeXs
                            }

                            Rectangle {
                                visible: mWrap.isCover
                                anchors { top: parent.top; left: parent.left; margins: 6 }
                                width: covLbl.implicitWidth + 10; height: 20; radius: Theme.radiusXs
                                color: Theme.accent; border.width: 1; border.color: Theme.accentRing
                                MText { id: covLbl; anchors.centerIn: parent; text: "封面"; color: Theme.textOnAccent; fontSize: Theme.fontSize2xs; fontWeight: Theme.weightEmphasis }
                            }

                            Rectangle {
                                visible: mWrap.isVideo && !mWrap.isOffline
                                anchors { right: parent.right; bottom: parent.bottom; margins: 6 }
                                width: vidRow.implicitWidth + 12; height: 18; radius: Math.round(height * 0.5)
                                color: Theme.glassBadge
                                Row {
                                    id: vidRow
                                    anchors.centerIn: parent
                                    spacing: 3
                                    MIcon { anchors.verticalCenter: parent.verticalCenter; name: "play"; size: 9; forceMonochrome: true; color: Theme.textPrimary }
                                    MText {
                                        anchors.verticalCenter: parent.verticalCenter
                                        text: mWrap.durationLabel.length > 0 ? mWrap.durationLabel : "视频"
                                        color: Theme.textPrimary; fontSize: Theme.fontSize2xs; fontWeight: Theme.weightEmphasis
                                        fontFamily: Theme.fontMono; tabularNums: true
                                    }
                                }
                            }
                        }

                        MText {
                            Layout.fillWidth: true; elideRight: true
                            text: String(mWrap.modelData.fileName || "")
                            color: Theme.textPrimary; fontSize: Theme.fontSizeXs; fontWeight: Theme.weightEmphasis
                        }

                        RowLayout {
                            Layout.fillWidth: true; spacing: 4
                            MButton {
                                visible: !mWrap.isCover
                                text: "设封面"; compact: true; enabled: !LibraryController.readOnly
                                onClicked: AiMcpController.setStackCover(drawerModal.stackId, mWrap.itemId)
                            }
                            MButton {
                                text: "定位"; compact: true; variant: "ghost"
                                onClicked: {
                                    const targetId = mWrap.itemId
                                    drawerModal.requestLocateAsset(targetId)
                                    AiMcpController.closeStackDrawer()
                                }
                            }
                            Item { Layout.fillWidth: true }
                            MButton {
                                text: "移出"; compact: true; variant: "ghost"
                                enabled: !LibraryController.readOnly
                                onClicked: AiMcpController.removeAssetsFromStacks([mWrap.itemId])
                            }
                        }
                    }
                }
            }
        }

        // Tab 2: 衍生血缘 DAG 关系链
        ListView {
            id: dagList
            visible: drawerModal.activeTab === "dag"
            Layout.fillWidth: true
            Layout.fillHeight: true
            clip: true
            spacing: 8
            model: drawerModal.lineageEdges
            ScrollBar.vertical: MScrollBar {}

            MouseArea {
                id: dagEmptyDragArea
                objectName: "stackDagEmptyDragArea"
                parent: dagList.contentItem
                x: 0
                y: dagList.contentY
                width: dagList.width
                height: dagList.height
                z: -1
                enabled: drawerModal.open && drawerModal.draggable
                acceptedButtons: Qt.LeftButton
                preventStealing: true
                cursorShape: drawerModal.dragging ? Qt.ClosedHandCursor : Qt.ArrowCursor
                onPressed: (mouse) => {
                    drawerModal.forceActiveFocus()
                    const p = dagEmptyDragArea.mapToItem(drawerModal, mouse.x, mouse.y)
                    drawerModal.beginCardDrag(p.x, p.y)
                    mouse.accepted = true
                }
                onPositionChanged: (mouse) => {
                    if (!pressed) return
                    const p = dagEmptyDragArea.mapToItem(drawerModal, mouse.x, mouse.y)
                    drawerModal.updateCardDrag(p.x, p.y)
                }
                onReleased: drawerModal.endCardDrag()
                onCanceled: drawerModal.endCardDrag()
            }

            MText {
                anchors.centerIn: parent
                visible: drawerModal.lineageEdges.length === 0
                text: "当前素材叠暂无父子衍生血缘记录（由 AI 生图/重绘/超分产生的衍生图将自动记录血缘 DAG）"
                color: Theme.textMuted; fontSize: Theme.fontSizeSm; wrap: true
                width: Math.min(implicitWidth, parent.width - 40); horizontalAlignment: Qt.AlignHCenter
            }

            delegate: Rectangle {
                id: edgeCard
                required property var modelData
                width: ListView.view.width
                height: edgeCol.implicitHeight + 16
                radius: Theme.radiusSm
                color: Theme.bgSurfaceSubtle
                border.width: 1; border.color: Theme.borderSubtle

                ColumnLayout {
                    id: edgeCol
                    anchors { fill: parent; margins: 8 }
                    spacing: 6

                    RowLayout {
                        Layout.fillWidth: true; spacing: 8
                        MPill { label: drawerModal.fileNameForId(String(edgeCard.modelData.parentAssetId || "")) }
                        MText {
                            text: "── " + String(edgeCard.modelData.relationType || "derived") + " ──▶"
                            color: Theme.accentText; fontSize: Theme.fontSizeXs; fontWeight: Theme.weightEmphasis
                        }
                        MPill { label: drawerModal.fileNameForId(String(edgeCard.modelData.childAssetId || "")); active: true }
                        Item { Layout.fillWidth: true }
                        MText {
                            visible: edgeCard.modelData.model && String(edgeCard.modelData.model).length > 0
                            text: String(edgeCard.modelData.model || "")
                            color: Theme.textMuted; fontSize: Theme.fontSizeXs
                        }
                    }

                    MText {
                        visible: edgeCard.modelData.prompt && String(edgeCard.modelData.prompt).length > 0
                        Layout.fillWidth: true; wrap: true
                        text: "Prompt: " + String(edgeCard.modelData.prompt || "")
                        color: Theme.textSecondary; fontSize: Theme.fontSizeXs
                    }
                }
            }
        }
    }
}
