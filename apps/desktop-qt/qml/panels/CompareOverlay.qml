// CompareOverlay.qml — MiaoPic v3 三模式专业对比工作室（并排同步缩放平移 / 卷帘擦除 / 叠图透视）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: cmpRoot

    property bool open: false
    property var assetIds: []
    property string compareMode: "side" // "side" | "curtain" | "overlay"
    property real syncZoom: 1.0
    property real syncPanX: 0.0
    property real syncPanY: 0.0
    property bool linkZoom: true
    property real splitRatio: 0.5
    property real overlayAlpha: 0.5

    readonly property var metaA: (cmpRoot.open && cmpRoot.assetIds && cmpRoot.assetIds.length >= 1)
        ? LibraryController.assetById(String(cmpRoot.assetIds[0])) : ({})
    readonly property var metaB: (cmpRoot.open && cmpRoot.assetIds && cmpRoot.assetIds.length >= 2)
        ? LibraryController.assetById(String(cmpRoot.assetIds[1])) : ({})

    signal closed()

    function openWithAssets(ids: var): void {
        if (!ids || ids.length < 2) return
        cmpRoot.assetIds = ids.slice(0, 4)
        cmpRoot.syncZoom = 1.0
        cmpRoot.syncPanX = 0.0
        cmpRoot.syncPanY = 0.0
        cmpRoot.splitRatio = 0.5
        cmpRoot.overlayAlpha = 0.5
        cmpRoot.compareMode = ids.length === 2 ? "curtain" : "side"
        cmpRoot.open = true
    }

    function resetView(): void {
        cmpRoot.syncZoom = 1.0
        cmpRoot.syncPanX = 0.0
        cmpRoot.syncPanY = 0.0
    }

    function close(): void {
        if (!cmpRoot.open) return
        cmpRoot.open = false
        cmpRoot.closed()
    }

    visible: opacity > 0.01
    opacity: cmpRoot.open ? 1.0 : 0.0
    Behavior on opacity { NumberAnimation { duration: 140 } }

    Rectangle {
        anchors.fill: parent
        color: Theme.lightboxBgDark

        ColumnLayout {
            anchors.fill: parent
            anchors.margins: 12
            spacing: 10

            // 顶部专业对比控制栏
            RowLayout {
                Layout.fillWidth: true
                spacing: 8

                MText {
                    text: "对比工作室（" + (cmpRoot.assetIds ? cmpRoot.assetIds.length : 0) + " 张）"
                    color: Theme.textPrimary
                    fontSize: Theme.fontSizeLg
                    fontWeight: Theme.weightEmphasis
                }

                // 三模式切换胶囊
                Repeater {
                    model: [
                        { id: "side", label: "并排同步" },
                        { id: "curtain", label: "卷帘擦除" },
                        { id: "overlay", label: "叠图透视" }
                    ]
                    delegate: MButton {
                        id: modeBtn
                        required property var modelData
                        text: String(modeBtn.modelData.label)
                        compact: true
                        active: cmpRoot.compareMode === String(modeBtn.modelData.id)
                        onClicked: cmpRoot.compareMode = String(modeBtn.modelData.id)
                    }
                }

                MPill { label: Math.round(cmpRoot.syncZoom * 100) + "%" }

                MButton {
                    visible: cmpRoot.compareMode === "side"
                    text: cmpRoot.linkZoom ? "✓ 同步缩放平移" : "独立缩放平移"
                    compact: true
                    active: cmpRoot.linkZoom
                    onClicked: cmpRoot.linkZoom = !cmpRoot.linkZoom
                }

                // 叠图透明度滑轨
                RowLayout {
                    visible: cmpRoot.compareMode === "overlay"
                    spacing: 6
                    MText { text: "B图透明度"; color: Theme.textSecondary; fontSize: Theme.fontSizeXs }
                    Rectangle {
                        id: alphaTrack
                        implicitWidth: 110
                        implicitHeight: 20
                        color: "transparent"
                        Rectangle {
                            anchors.left: parent.left; anchors.right: parent.right; anchors.verticalCenter: parent.verticalCenter
                            height: 4; radius: 2; color: Theme.borderStrong
                            Rectangle {
                                anchors.left: parent.left; anchors.top: parent.top; anchors.bottom: parent.bottom
                                width: parent.width * cmpRoot.overlayAlpha; radius: 2; color: Theme.accent
                            }
                        }
                        Rectangle {
                            x: Math.round((alphaTrack.width - width) * cmpRoot.overlayAlpha)
                            anchors.verticalCenter: parent.verticalCenter
                            width: 12; height: 12; radius: 6; color: Theme.accent
                        }
                        MouseArea {
                            anchors.fill: parent
                            cursorShape: Qt.PointingHandCursor
                            onPressed: (m) => cmpRoot.overlayAlpha = Math.max(0, Math.min(1, m.x / alphaTrack.width))
                            onPositionChanged: (m) => { if (pressed) cmpRoot.overlayAlpha = Math.max(0, Math.min(1, m.x / alphaTrack.width)) }
                        }
                    }
                    Text {
                        text: Math.round(cmpRoot.overlayAlpha * 100) + "%"
                        color: Theme.accentText
                        font.family: Theme.fontMono
                        font.pixelSize: Theme.fontSizeXs
                    }
                }

                MButton {
                    text: "重置视图"
                    compact: true
                    onClicked: cmpRoot.resetView()
                }

                Item { Layout.fillWidth: true }
                MButton { text: "关闭 (Esc)"; compact: true; variant: "ghost"; onClicked: cmpRoot.close() }
            }

            // 模式 1：2~4 栏并排同步缩放 + 同步拖拽平移
            RowLayout {
                visible: cmpRoot.compareMode === "side"
                Layout.fillWidth: true
                Layout.fillHeight: true
                spacing: 8

                Repeater {
                    model: (cmpRoot.open && cmpRoot.compareMode === "side") ? cmpRoot.assetIds : []
                    delegate: Rectangle {
                        id: pane
                        required property string modelData
                        readonly property var meta: LibraryController.assetById(pane.modelData)
                        property real localZoom: 1.0
                        property real localPanX: 0.0
                        property real localPanY: 0.0
                        readonly property real effZoom: cmpRoot.linkZoom ? cmpRoot.syncZoom : pane.localZoom
                        readonly property real effPanX: cmpRoot.linkZoom ? cmpRoot.syncPanX : pane.localPanX
                        readonly property real effPanY: cmpRoot.linkZoom ? cmpRoot.syncPanY : pane.localPanY

                        Layout.fillWidth: true
                        Layout.fillHeight: true
                        radius: Theme.radiusSm
                        color: Theme.bgChrome
                        border.width: 1
                        border.color: Theme.borderSubtle
                        clip: true

                        ColumnLayout {
                            anchors.fill: parent
                            spacing: 0

                            Item {
                                Layout.fillWidth: true
                                Layout.fillHeight: true
                                clip: true

                                Image {
                                    x: (parent.width - width) * 0.5 + pane.effPanX
                                    y: (parent.height - height) * 0.5 + pane.effPanY
                                    width: parent.width * pane.effZoom
                                    height: parent.height * pane.effZoom
                                    asynchronous: true
                                    cache: false
                                    smooth: true
                                    fillMode: Image.PreserveAspectFit
                                    source: (pane.meta && pane.meta.previewUrl) ? String(pane.meta.previewUrl) : ""
                                }

                                MouseArea {
                                    anchors.fill: parent
                                    cursorShape: pane.effZoom > 1.01 ? (pressed ? Qt.ClosedHandCursor : Qt.OpenHandCursor) : Qt.ArrowCursor
                                    property real sx: 0
                                    property real sy: 0
                                    property real px0: 0
                                    property real py0: 0
                                    onPressed: (m) => { sx = m.x; sy = m.y; px0 = pane.effPanX; py0 = pane.effPanY }
                                    onPositionChanged: (m) => {
                                        if (!pressed || pane.effZoom <= 1.01) return
                                        const nx = px0 + (m.x - sx)
                                        const ny = py0 + (m.y - sy)
                                        if (cmpRoot.linkZoom) { cmpRoot.syncPanX = nx; cmpRoot.syncPanY = ny }
                                        else { pane.localPanX = nx; pane.localPanY = ny }
                                    }
                                    onWheel: (w) => {
                                        const f = w.angleDelta.y > 0 ? 1.16 : (1.0 / 1.16)
                                        if (cmpRoot.linkZoom) {
                                            cmpRoot.syncZoom = Math.max(0.5, Math.min(10.0, cmpRoot.syncZoom * f))
                                            if (cmpRoot.syncZoom <= 1.01) { cmpRoot.syncPanX = 0; cmpRoot.syncPanY = 0 }
                                        } else {
                                            pane.localZoom = Math.max(0.5, Math.min(10.0, pane.localZoom * f))
                                            if (pane.localZoom <= 1.01) { pane.localPanX = 0; pane.localPanY = 0 }
                                        }
                                    }
                                    onDoubleClicked: {
                                        if (cmpRoot.linkZoom) cmpRoot.resetView()
                                        else { pane.localZoom = 1.0; pane.localPanX = 0; pane.localPanY = 0 }
                                    }
                                }
                            }

                            Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderDivider }

                            RowLayout {
                                Layout.fillWidth: true
                                Layout.margins: 8
                                spacing: 6
                                MText {
                                    Layout.fillWidth: true
                                    text: pane.meta && pane.meta.fileName ? String(pane.meta.fileName) : ""
                                    color: Theme.textBody; fontSize: Theme.fontSizeXs; elideRight: true
                                }
                                Text {
                                    text: pane.meta && pane.meta.dimensions ? String(pane.meta.dimensions) : ""
                                    color: Theme.textMuted; font.family: Theme.fontMono; font.pixelSize: Theme.fontSizeXs
                                }
                                MButton {
                                    text: "复制"
                                    compact: true; variant: "ghost"
                                    onClicked: TransferController.copyBitmapToClipboard(pane.modelData)
                                }
                            }
                        }
                    }
                }
            }

            // 模式 2 & 3：卷帘擦除对比（Curtain Wipe）与 叠图透视对比（Onion-Skin Overlay）
            Rectangle {
                id: abStage
                visible: cmpRoot.compareMode === "curtain" || cmpRoot.compareMode === "overlay"
                Layout.fillWidth: true
                Layout.fillHeight: true
                radius: Theme.radiusSm
                color: Theme.bgChrome
                border.width: 1
                border.color: Theme.borderSubtle
                clip: true

                // 叠图模式底图 A（先于图 B 绘制，绝不可用 z: -1 否则被父 Rectangle 遮挡）
                Image {
                    visible: cmpRoot.compareMode === "overlay"
                    x: (abStage.width - width) * 0.5 + cmpRoot.syncPanX
                    y: (abStage.height - height) * 0.5 + cmpRoot.syncPanY
                    width: abStage.width * cmpRoot.syncZoom
                    height: abStage.height * cmpRoot.syncZoom
                    asynchronous: true
                    cache: false
                    smooth: true
                    fillMode: Image.PreserveAspectFit
                    source: (cmpRoot.open && cmpRoot.compareMode === "overlay"
                        && cmpRoot.metaA && cmpRoot.metaA.previewUrl) ? String(cmpRoot.metaA.previewUrl) : ""
                }

                // 图 B（卷帘模式作为右侧底层 / 叠图模式作为半透明上层）
                Image {
                    x: (abStage.width - width) * 0.5 + cmpRoot.syncPanX
                    y: (abStage.height - height) * 0.5 + cmpRoot.syncPanY
                    width: abStage.width * cmpRoot.syncZoom
                    height: abStage.height * cmpRoot.syncZoom
                    asynchronous: true
                    cache: false
                    smooth: true
                    fillMode: Image.PreserveAspectFit
                    opacity: cmpRoot.compareMode === "overlay" ? cmpRoot.overlayAlpha : 1.0
                    source: (cmpRoot.open && (cmpRoot.compareMode === "curtain" || cmpRoot.compareMode === "overlay")
                        && cmpRoot.metaB && cmpRoot.metaB.previewUrl) ? String(cmpRoot.metaB.previewUrl) : ""
                }

                // 卷帘裁切图 A（左侧，宽度严格跟随 splitRatio）
                Item {
                    visible: cmpRoot.compareMode === "curtain"
                    anchors.top: parent.top
                    anchors.bottom: parent.bottom
                    anchors.left: parent.left
                    width: Math.round(abStage.width * cmpRoot.splitRatio)
                    clip: true

                    Image {
                        x: (abStage.width - width) * 0.5 + cmpRoot.syncPanX
                        y: (abStage.height - height) * 0.5 + cmpRoot.syncPanY
                        width: abStage.width * cmpRoot.syncZoom
                        height: abStage.height * cmpRoot.syncZoom
                        asynchronous: true
                        cache: false
                        smooth: true
                        fillMode: Image.PreserveAspectFit
                        source: (cmpRoot.open && cmpRoot.compareMode === "curtain"
                            && cmpRoot.metaA && cmpRoot.metaA.previewUrl) ? String(cmpRoot.metaA.previewUrl) : ""
                    }
                }

                // 画布缩放平移交互
                MouseArea {
                    anchors.fill: parent
                    property real sx: 0; property real sy: 0; property real px0: 0; property real py0: 0
                    onPressed: (m) => { sx = m.x; sy = m.y; px0 = cmpRoot.syncPanX; py0 = cmpRoot.syncPanY }
                    onPositionChanged: (m) => {
                        if (!pressed || cmpRoot.syncZoom <= 1.01) return
                        cmpRoot.syncPanX = px0 + (m.x - sx)
                        cmpRoot.syncPanY = py0 + (m.y - sy)
                    }
                    onWheel: (w) => {
                        const f = w.angleDelta.y > 0 ? 1.16 : (1.0 / 1.16)
                        cmpRoot.syncZoom = Math.max(0.5, Math.min(10.0, cmpRoot.syncZoom * f))
                        if (cmpRoot.syncZoom <= 1.01) { cmpRoot.syncPanX = 0; cmpRoot.syncPanY = 0 }
                    }
                    onDoubleClicked: cmpRoot.resetView()
                }

                // 可拖拽卷帘分割线与发光抓手
                Item {
                    visible: cmpRoot.compareMode === "curtain"
                    x: Math.round(abStage.width * cmpRoot.splitRatio) - 14
                    y: 0
                    width: 28
                    height: abStage.height
                    z: 10

                    Rectangle {
                        anchors.horizontalCenter: parent.horizontalCenter
                        width: 2
                        height: parent.height
                        color: Theme.accent
                    }

                    Rectangle {
                        anchors.centerIn: parent
                        width: 26
                        height: 26
                        radius: 13
                        color: Theme.accent
                        border.width: 2
                        border.color: "#FFFFFF"
                        Text {
                            anchors.centerIn: parent
                            text: "⇄"
                            color: "#FFFFFF"
                            font.pixelSize: Theme.fontSizeXs
                            font.variableAxes: Theme.fontAxesEmphasis
                        }
                    }

                    MouseArea {
                        anchors.fill: parent
                        cursorShape: Qt.SizeHorCursor
                        onPositionChanged: (m) => {
                            if (!pressed || abStage.width <= 1) return
                            const gx = mapToItem(abStage, m.x, m.y).x
                            cmpRoot.splitRatio = Math.max(0.02, Math.min(0.98, gx / abStage.width))
                        }
                    }
                }

                // A / B 左上与右上角标
                Rectangle {
                    anchors.top: parent.top; anchors.left: parent.left; anchors.margins: 10; z: 12
                    width: lblA.implicitWidth + 16; height: 24; radius: Theme.radiusXs
                    color: Theme.glassPopover; border.width: 1; border.color: Theme.borderHud
                    MText {
                        id: lblA; anchors.centerIn: parent
                        text: "A · " + (cmpRoot.metaA && cmpRoot.metaA.fileName ? String(cmpRoot.metaA.fileName) : "")
                        color: Theme.textEmphasis; fontSize: Theme.fontSizeXs; fontWeight: Theme.weightEmphasis
                    }
                }
                Rectangle {
                    anchors.top: parent.top; anchors.right: parent.right; anchors.margins: 10; z: 12
                    width: lblB.implicitWidth + 16; height: 24; radius: Theme.radiusXs
                    color: Theme.glassPopover; border.width: 1; border.color: Theme.borderHud
                    MText {
                        id: lblB; anchors.centerIn: parent
                        text: "B · " + (cmpRoot.metaB && cmpRoot.metaB.fileName ? String(cmpRoot.metaB.fileName) : "")
                        color: Theme.textEmphasis; fontSize: Theme.fontSizeXs; fontWeight: Theme.weightEmphasis
                    }
                }
            }
        }
    }
}
