// LightboxVideoBar.qml — Atelier 极境画室灯箱视频悬浮播控胶囊（与 LightboxHdrBar / LightboxBottomBar 同源玻璃语言）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import MiaoPic

Item {
    id: videoBar

    property bool visibleBar: false
    property real maxAvailableWidth: 820
    property bool playing: false
    property bool scrubbing: false
    property bool hasAudio: true
    property bool muted: false
    property real volume: 1.0
    property real speed: 1.0
    property bool loop: true
    property real positionMs: 0
    property real durationMs: 0
    property int currentFrame: 0
    property int frameCount: 0
    property real fps: 30.0
    property string status: "idle"
    property bool readOnly: false
    property bool isHdrVideo: false
    property string hdrKind: "none"
    property real maxNits: 1000.0
    property int bitDepth: 8
    property string colorPrimariesLabel: "BT.709"
    property bool hdrEngineSupported: true
    property bool hdrDisplayActive: false
    property bool simulateSdr: false
    property bool nativeHdrWindowActive: false
    property real exposureEv: 0.0
    property int toneMapMode: 0
    property string displayStatusLabel: "SDR 显示器"

    readonly property bool popupOpen: speedPopup.opened || capturePopup.opened || hdrPopup.opened
    readonly property bool hovered: barHover.hovered || scrubMouse.containsMouse || scrubMouse.pressed || videoBar.popupOpen
    readonly property bool trueHdrActive: videoBar.isHdrVideo && videoBar.hdrDisplayActive && !videoBar.simulateSdr
    readonly property bool hdrCaptureReady: videoBar.isHdrVideo && videoBar.hdrEngineSupported
    readonly property var toneMapLabels: ["自动", "AgX", "BT.2390", "ACES", "线性直出"]
    readonly property var speedPresets: [0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0]
    readonly property real progressRatio: videoBar.durationMs > 0
        ? Math.max(0.0, Math.min(1.0, (scrubMouse.pressed ? videoBar.dragTargetMs : videoBar.positionMs) / videoBar.durationMs))
        : 0.0

    property real dragTargetMs: 0
    property real hoverRatio: 0.0

    signal togglePlayClicked()
    signal stepBackwardClicked()
    signal stepForwardClicked()
    signal beginScrubRequested()
    signal scrubToMsRequested(real targetMs)
    signal endScrubRequested(real targetMs)
    signal speedSelected(real rate)
    signal toggleLoopClicked()
    signal toggleMuteClicked()
    signal volumeEdited(real vol)
    signal exposureEvEdited(real ev)
    signal resetExposureClicked()
    signal cycleToneMapClicked()
    signal toggleSimulateSdrClicked()
    signal openPluginStoreClicked()
    signal captureToLibraryClicked(string format)
    signal copyFrameClicked()
    signal saveFrameAsClicked(string format)

    function hdrShortLabel(): string {
        if (videoBar.hdrKind === "hlg") return "HLG"
        if (videoBar.hdrKind === "pq") return "HDR10"
        return "HDR"
    }

    function toneMapLabel(mode: int): string { return toneMapLabels[mode] || "自动" }
    function formatEv(ev: real): string { return (ev > 0.005 ? "+" : "") + ev.toFixed(1) + " EV" }

    function formatTime(ms: real, withTenths: bool): string {
        const clamped = Math.max(0, Math.round(ms))
        const totalSec = Math.floor(clamped / 1000)
        const hrs = Math.floor(totalSec / 3600)
        const mins = Math.floor((totalSec % 3600) / 60)
        const secs = totalSec % 60
        const pad2 = (n) => (n < 10 ? ("0" + n) : String(n))
        const base = hrs > 0
            ? (hrs + ":" + pad2(mins) + ":" + pad2(secs))
            : (pad2(mins) + ":" + pad2(secs))
        if (!withTenths) return base
        const tenths = Math.floor((clamped % 1000) / 100)
        return base + "." + tenths
    }

    function formatSpeed(rate: real): string {
        if (Math.abs(rate - Math.round(rate)) < 0.01) return rate.toFixed(1) + "×"
        const s = rate.toFixed(2)
        return (s.endsWith("0") ? s.slice(0, -1) : s) + "×"
    }

    implicitWidth: capsule.implicitWidth
    implicitHeight: capsule.implicitHeight
    visible: videoBar.visibleBar || videoBar.opacity > 0.01
    enabled: videoBar.visibleBar
    opacity: videoBar.visibleBar ? 1.0 : 0.0
    transform: Translate {
        y: videoBar.visibleBar ? 0 : 10
        Behavior on y { NumberAnimation { duration: videoBar.visibleBar ? Theme.animFast : Theme.animExit; easing.type: Easing.OutQuart } }
    }
    Behavior on opacity { NumberAnimation { duration: videoBar.visibleBar ? Theme.animFast : Theme.animExit; easing.type: Easing.OutCubic } }

    Item {
        id: capsule
        implicitWidth: Math.min(Math.max(420, videoBar.maxAvailableWidth), 840)
        implicitHeight: 66
        width: implicitWidth
        height: implicitHeight

        GlassSurface {
            anchors.fill: parent
            enableBackdropBlur: false
            tintColor: Theme.glassHud
            borderColor: Theme.borderHud
            cornerRadius: Theme.radiusHud
            enableShadow: true
            enableHighlight: true
            shadowOffsetY: Theme.isDark ? 6.0 : 4.5
            shadowBlur: Theme.isDark ? 16.0 : 12.0
        }

        HoverHandler { id: barHover }

        ColumnLayout {
            anchors { fill: parent; leftMargin: 14; rightMargin: 14; topMargin: 7; bottomMargin: 7 }
            spacing: 4

            // 顶行：精密可拖拽时间轴进度条 + 悬停时间码/帧号微气泡
            Item {
                id: scrubArea
                Layout.fillWidth: true
                implicitHeight: 16

                readonly property real trackInset: 6
                readonly property real trackSpan: Math.max(1, width - trackInset * 2)
                readonly property bool interactiveHot: scrubMouse.containsMouse || scrubMouse.pressed

                // 悬停/拖拽实时时间码浮标
                Rectangle {
                    visible: (scrubMouse.containsMouse || scrubMouse.pressed) && videoBar.durationMs > 0
                    z: 20
                    readonly property real previewMs: scrubMouse.pressed
                        ? videoBar.dragTargetMs
                        : (videoBar.hoverRatio * videoBar.durationMs)
                    readonly property int previewFrame: Math.max(0, Math.round((previewMs / 1000.0) * Math.max(1.0, videoBar.fps)))
                    readonly property real anchorX: scrubArea.trackInset + (scrubMouse.pressed ? videoBar.progressRatio : videoBar.hoverRatio) * scrubArea.trackSpan
                    x: Math.max(0, Math.min(scrubArea.width - width, anchorX - width * 0.5))
                    y: -height - 8
                    implicitWidth: scrubTipText.implicitWidth + 14
                    implicitHeight: 22
                    radius: Theme.radiusXs
                    color: Theme.bgPopover
                    border.width: 1
                    border.color: Theme.borderHud

                    MText {
                        id: scrubTipText
                        anchors.centerIn: parent
                        text: videoBar.formatTime(parent.previewMs, true) + " · #" + parent.previewFrame
                        color: Theme.textPrimary
                        fontSize: Theme.fontSize2xs
                        fontFamily: Theme.fontMono
                        fontWeight: Theme.weightEmphasis
                        tabularNums: true
                    }
                }

                // 轨道底条
                Rectangle {
                    id: trackBg
                    x: scrubArea.trackInset
                    width: scrubArea.trackSpan
                    anchors.verticalCenter: parent.verticalCenter
                    height: scrubArea.interactiveHot ? 5 : 3
                    radius: height * 0.5
                    color: Theme.sliderTrack
                    Behavior on height { NumberAnimation { duration: Theme.animInstant; easing.type: Easing.OutCubic } }

                    // 悬停预定位幽灵高亮条
                    Rectangle {
                        visible: scrubMouse.containsMouse && !scrubMouse.pressed && videoBar.durationMs > 0
                        width: Math.max(0, Math.min(parent.width, videoBar.hoverRatio * parent.width))
                        height: parent.height
                        radius: parent.radius
                        color: Theme.bgHover
                    }

                    // 已播放进度条
                    Rectangle {
                        width: Math.max(0, Math.min(parent.width, videoBar.progressRatio * parent.width))
                        height: parent.height
                        radius: parent.radius
                        color: Theme.accent
                    }
                }

                // 精确圆点手柄
                Rectangle {
                    readonly property real knobSize: scrubMouse.pressed ? 13 : (scrubMouse.containsMouse ? 12 : 9)
                    width: knobSize
                    height: knobSize
                    radius: knobSize * 0.5
                    x: scrubArea.trackInset + videoBar.progressRatio * scrubArea.trackSpan - width * 0.5
                    anchors.verticalCenter: parent.verticalCenter
                    color: scrubMouse.pressed ? Theme.accent : Theme.sliderThumb
                    border.width: 2
                    border.color: Theme.accent
                    opacity: videoBar.durationMs > 0 ? 1.0 : 0.35
                    Behavior on width { NumberAnimation { duration: Theme.animInstant; easing.type: Easing.OutCubic } }
                    Behavior on height { NumberAnimation { duration: Theme.animInstant; easing.type: Easing.OutCubic } }
                }

                MouseArea {
                    id: scrubMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    enabled: videoBar.durationMs > 0
                    cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor

                    function ratioFromX(mx: real): real {
                        return Math.max(0.0, Math.min(1.0, (mx - scrubArea.trackInset) / scrubArea.trackSpan))
                    }

                    onEntered: videoBar.hoverRatio = ratioFromX(mouseX)
                    onPositionChanged: (m) => {
                        const r = ratioFromX(m.x)
                        videoBar.hoverRatio = r
                        if (pressed) {
                            videoBar.dragTargetMs = Math.round(r * videoBar.durationMs)
                            videoBar.scrubToMsRequested(videoBar.dragTargetMs)
                        }
                    }
                    onPressed: (m) => {
                        if (m.button !== Qt.LeftButton) return
                        const r = ratioFromX(m.x)
                        videoBar.hoverRatio = r
                        videoBar.dragTargetMs = Math.round(r * videoBar.durationMs)
                        videoBar.beginScrubRequested()
                        videoBar.scrubToMsRequested(videoBar.dragTargetMs)
                    }
                    onReleased: (m) => {
                        if (m.button !== Qt.LeftButton) return
                        const r = ratioFromX(m.x)
                        videoBar.dragTargetMs = Math.round(r * videoBar.durationMs)
                        videoBar.endScrubRequested(videoBar.dragTargetMs)
                    }
                }
            }

            // 底行：播控 / 逐帧 / 时间码 / 倍速 / 循环 / 音量 / 截图当前帧
            RowLayout {
                Layout.fillWidth: true
                spacing: 4

                MIconButton {
                    iconName: videoBar.playing ? "pause" : "play"
                    tooltipText: videoBar.playing ? "暂停 (Space / K)" : "播放 (Space / K)"
                    buttonSize: 28; iconSize: 15; circular: true
                    active: videoBar.playing
                    onClicked: videoBar.togglePlayClicked()
                }
                MIconButton {
                    iconName: "step-back"
                    tooltipText: "上一帧 (,)"
                    buttonSize: 26; iconSize: 14; circular: true
                    onClicked: videoBar.stepBackwardClicked()
                }
                MIconButton {
                    iconName: "step-forward"
                    tooltipText: "下一帧 (.)"
                    buttonSize: 26; iconSize: 14; circular: true
                    onClicked: videoBar.stepForwardClicked()
                }

                Rectangle { implicitWidth: 1; implicitHeight: 14; color: Theme.borderSubtle; Layout.leftMargin: 3; Layout.rightMargin: 3 }

                // 等宽数字时间码与帧号
                RowLayout {
                    spacing: 4
                    MText {
                        text: videoBar.formatTime(scrubMouse.pressed ? videoBar.dragTargetMs : videoBar.positionMs, true)
                        color: Theme.textPrimary
                        fontSize: Theme.fontSizeXs
                        fontFamily: Theme.fontMono
                        fontWeight: Theme.weightEmphasis
                        tabularNums: true
                    }
                    MText {
                        text: "/"
                        color: Theme.textMuted
                        fontSize: Theme.fontSize2xs
                        fontFamily: Theme.fontMono
                    }
                    MText {
                        text: videoBar.formatTime(videoBar.durationMs, false)
                        color: Theme.textSecondary
                        fontSize: Theme.fontSizeXs
                        fontFamily: Theme.fontMono
                        tabularNums: true
                    }
                    Rectangle {
                        implicitWidth: frameBadgeText.implicitWidth + 10
                        implicitHeight: 18
                        radius: Theme.radiusXs
                        color: Theme.bgChip
                        Layout.leftMargin: 3
                        MText {
                            id: frameBadgeText
                            anchors.centerIn: parent
                            text: videoBar.frameCount > 0
                                ? ("#" + (videoBar.currentFrame + 1) + "/" + videoBar.frameCount)
                                : ("#" + (videoBar.currentFrame + 1))
                            color: Theme.textMuted
                            fontSize: Theme.fontSize2xs
                            fontFamily: Theme.fontMono
                            tabularNums: true
                        }
                    }
                }

                Item { Layout.fillWidth: true }

                // HDR 视频紧凑状态徽标 + 向上玻璃调参弹层（不额外堆叠第三条悬浮栏）
                Rectangle {
                    id: hdrPillBtn
                    visible: videoBar.isHdrVideo
                    implicitWidth: hdrPillRow.implicitWidth + 12
                    implicitHeight: 22
                    radius: Theme.radiusXs
                    color: videoBar.trueHdrActive ? Theme.accentSoft : Theme.bgChip
                    border.width: 1
                    border.color: (hdrPillMouse.containsMouse || hdrPopup.opened)
                        ? Theme.borderStrong
                        : (videoBar.trueHdrActive ? Theme.accentRing : Theme.borderSubtle)
                    Behavior on color { ColorAnimation { duration: Theme.animMicro } }
                    Behavior on border.color { ColorAnimation { duration: Theme.animMicro } }

                    RowLayout {
                        id: hdrPillRow
                        anchors.centerIn: parent
                        spacing: 5
                        Rectangle {
                            implicitWidth: 6; implicitHeight: 6; radius: 3
                            color: videoBar.trueHdrActive ? Theme.starActive : Theme.textMuted
                        }
                        MText {
                            text: videoBar.hdrShortLabel() + (videoBar.simulateSdr ? " · SDR" : "")
                            color: videoBar.trueHdrActive ? Theme.starActive : Theme.textSecondary
                            fontSize: Theme.fontSize2xs
                            fontFamily: Theme.fontMono
                            fontWeight: Theme.weightEmphasis
                        }
                    }

                    MouseArea {
                        id: hdrPillMouse
                        anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor
                        onClicked: hdrPopup.opened ? hdrPopup.close() : hdrPopup.open()
                    }
                    MTooltip {
                        visible: hdrPillMouse.containsMouse && !hdrPopup.opened
                        text: videoBar.trueHdrActive
                            ? (videoBar.hdrShortLabel() + " · " + videoBar.displayStatusLabel + "（点击调节 HDR 显示）")
                            : (videoBar.hdrShortLabel() + " · " + (videoBar.simulateSdr ? "模拟 SDR 对比中" : "SDR 色调映射") + "（点击调节曝光与映射）")
                    }

                    Popup {
                        id: hdrPopup
                        x: Math.round((hdrPillBtn.width - width) * 0.5)
                        y: -implicitHeight - 10
                        width: 264; padding: 10; modal: false; focus: true; popupType: Popup.Item
                        closePolicy: Popup.CloseOnEscape | Popup.CloseOnPressOutsideParent

                        background: GlassSurface {
                            enableBackdropBlur: false
                            tintColor: Theme.bgPopover; borderColor: Theme.borderHud
                            cornerRadius: Theme.radiusMd; enableShadow: true; enableHighlight: true
                        }

                        contentItem: ColumnLayout {
                            spacing: 8

                            RowLayout {
                                Layout.fillWidth: true
                                spacing: 6
                                Rectangle {
                                    implicitWidth: 6; implicitHeight: 6; radius: 3
                                    color: videoBar.trueHdrActive ? Theme.starActive : Theme.textMuted
                                }
                                MText {
                                    Layout.fillWidth: true
                                    text: videoBar.hdrShortLabel() + " · " + videoBar.bitDepth + "-bit · " + videoBar.colorPrimariesLabel
                                    color: Theme.textPrimary
                                    fontSize: Theme.fontSizeXs
                                    fontWeight: Theme.weightEmphasis
                                    elideRight: true
                                }
                                MText {
                                    text: Math.round(videoBar.maxNits) + " nits"
                                    color: Theme.textMuted
                                    fontSize: Theme.fontSize2xs
                                    fontFamily: Theme.fontMono
                                    tabularNums: true
                                }
                            }

                            MText {
                                Layout.fillWidth: true
                                text: videoBar.hdrDisplayActive
                                    ? (videoBar.simulateSdr ? "当前为模拟 SDR 预览（点击下方按钮切回真彩）" : ("正在输出真彩 HDR · " + videoBar.displayStatusLabel))
                                    : "当前显示器未启用系统 HDR，已实时执行 BT.2390 色调映射"
                                color: Theme.textSecondary
                                fontSize: Theme.fontSize2xs
                                wrapMode: Text.WordWrap
                            }

                            MButton {
                                visible: videoBar.hdrDisplayActive
                                Layout.fillWidth: true
                                text: videoBar.simulateSdr ? "切回真彩 HDR 输出" : "切换模拟 SDR 对比"
                                compact: true; variant: "ghost"
                                active: videoBar.simulateSdr
                                onClicked: videoBar.toggleSimulateSdrClicked()
                            }

                            Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }

                            // 曝光补偿滑块
                            RowLayout {
                                Layout.fillWidth: true
                                spacing: 6
                                MText { text: "曝光"; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
                                Slider {
                                    id: videoEvSlider
                                    Layout.fillWidth: true; implicitHeight: 20
                                    from: -3.0; to: 3.0; stepSize: 0.1
                                    value: videoBar.exposureEv
                                    onMoved: videoBar.exposureEvEdited(value)
                                    background: Rectangle {
                                        x: videoEvSlider.leftPadding
                                        y: videoEvSlider.topPadding + videoEvSlider.availableHeight / 2 - height / 2
                                        implicitWidth: 110; implicitHeight: 3
                                        width: videoEvSlider.availableWidth; height: implicitHeight
                                        radius: 1.5; color: Theme.sliderTrack
                                        Rectangle { width: videoEvSlider.visualPosition * parent.width; height: parent.height; radius: 1.5; color: Theme.accent }
                                    }
                                    handle: Rectangle {
                                        x: videoEvSlider.leftPadding + videoEvSlider.visualPosition * (videoEvSlider.availableWidth - width)
                                        y: videoEvSlider.topPadding + videoEvSlider.availableHeight / 2 - height / 2
                                        implicitWidth: 11; implicitHeight: 11; radius: 5.5
                                        color: videoEvSlider.pressed ? Theme.accent : Theme.sliderThumb
                                        border.width: 2; border.color: Theme.accent
                                    }
                                }
                                MButton {
                                    text: videoBar.formatEv(videoBar.exposureEv)
                                    compact: true; variant: "ghost"
                                    active: Math.abs(videoBar.exposureEv) > 0.05
                                    onClicked: videoBar.resetExposureClicked()
                                }
                            }

                            // 色调映射算子
                            RowLayout {
                                Layout.fillWidth: true
                                spacing: 6
                                MText { Layout.fillWidth: true; text: "色调映射"; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
                                MButton {
                                    text: videoBar.toneMapLabel(videoBar.toneMapMode)
                                    compact: true; variant: "ghost"
                                    active: videoBar.toneMapMode !== 0
                                    onClicked: videoBar.cycleToneMapClicked()
                                }
                            }

                            // 旧版 v1.0.0 ABI v2 插件升级提示
                            Rectangle {
                                visible: !videoBar.hdrEngineSupported
                                Layout.fillWidth: true
                                implicitHeight: upgradeCol.implicitHeight + 12
                                radius: Theme.radiusSm
                                color: Theme.bgChip
                                border.width: 1
                                border.color: Theme.borderSubtle

                                ColumnLayout {
                                    id: upgradeCol
                                    anchors { fill: parent; margins: 6 }
                                    spacing: 6
                                    MText {
                                        Layout.fillWidth: true
                                        text: "当前视频引擎插件版本较低，升级至 v1.1.0 可解锁 10-bit P010 直出与 UltraHDR JPG 截帧。"
                                        color: Theme.textSecondary
                                        fontSize: Theme.fontSize2xs
                                        wrapMode: Text.WordWrap
                                    }
                                    MButton {
                                        Layout.fillWidth: true
                                        text: "前往插件商店更新引擎"
                                        compact: true; variant: "primary"
                                        onClicked: {
                                            hdrPopup.close()
                                            videoBar.openPluginStoreClicked()
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                // 倍速选择胶囊（向上弹出 Atelier 玻璃菜单）
                MButton {
                    id: speedBtn
                    text: videoBar.formatSpeed(videoBar.speed)
                    compact: true; pill: true; variant: "ghost"
                    active: Math.abs(videoBar.speed - 1.0) > 0.01 || speedPopup.opened
                    onClicked: speedPopup.opened ? speedPopup.close() : speedPopup.open()
                    MTooltip { visible: speedBtn.hovered && !speedPopup.opened; text: "倍速播放（变速不变调 · [ / ]）" }

                    Popup {
                        id: speedPopup
                        x: Math.round((speedBtn.width - width) * 0.5)
                        y: -implicitHeight - 10
                        width: 96; padding: 5; modal: false; focus: true; popupType: Popup.Item
                        closePolicy: Popup.CloseOnEscape | Popup.CloseOnPressOutsideParent

                        background: GlassSurface {
                            enableBackdropBlur: false
                            tintColor: Theme.bgPopover; borderColor: Theme.borderHud
                            cornerRadius: Theme.radiusMd; enableShadow: true; enableHighlight: true
                        }

                        contentItem: ColumnLayout {
                            spacing: 2
                            Repeater {
                                model: videoBar.speedPresets
                                delegate: Rectangle {
                                    id: spRow
                                    required property real modelData
                                    readonly property bool isCurrent: Math.abs(videoBar.speed - spRow.modelData) < 0.01
                                    Layout.fillWidth: true; implicitHeight: 26; radius: Theme.radiusSm
                                    color: spMouse.pressed ? Theme.bgPressed
                                        : (spRow.isCurrent ? Theme.accentSoft : (spMouse.containsMouse ? Theme.bgHover : "transparent"))
                                    Behavior on color { ColorAnimation { duration: Theme.animMicro } }

                                    RowLayout {
                                        anchors { fill: parent; leftMargin: 8; rightMargin: 8 }
                                        spacing: 4
                                        MText {
                                            Layout.fillWidth: true
                                            text: videoBar.formatSpeed(spRow.modelData)
                                            color: spRow.isCurrent ? Theme.accentText : Theme.textBody
                                            fontSize: Theme.fontSizeXs
                                            fontFamily: Theme.fontMono
                                            fontWeight: spRow.isCurrent ? Theme.weightEmphasis : Theme.weightRegular
                                            tabularNums: true
                                        }
                                        MIcon {
                                            visible: spRow.isCurrent
                                            name: "check"; size: 12; color: Theme.accentText
                                        }
                                    }
                                    MouseArea {
                                        id: spMouse
                                        anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor
                                        onClicked: {
                                            speedPopup.close()
                                            videoBar.speedSelected(spRow.modelData)
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                MIconButton {
                    iconName: "repeat"
                    tooltipText: videoBar.loop ? "循环播放：开" : "循环播放：关"
                    buttonSize: 26; iconSize: 14; circular: true
                    active: videoBar.loop
                    onClicked: videoBar.toggleLoopClicked()
                }

                // 静音与紧凑音量滑块（无音轨时自动克制禁用）
                MIconButton {
                    iconName: (videoBar.muted || videoBar.volume <= 0.005 || !videoBar.hasAudio) ? "volume-mute" : "volume"
                    tooltipText: !videoBar.hasAudio ? "无音轨" : (videoBar.muted ? "取消静音 (M)" : "静音 (M)")
                    buttonSize: 26; iconSize: 14; circular: true
                    enabled: videoBar.hasAudio
                    active: videoBar.muted && videoBar.hasAudio
                    onClicked: videoBar.toggleMuteClicked()
                }

                Slider {
                    id: volSlider
                    visible: videoBar.hasAudio
                    implicitWidth: 56; implicitHeight: 20
                    from: 0.0; to: 1.0; stepSize: 0.02
                    value: videoBar.muted ? 0.0 : videoBar.volume
                    onMoved: {
                        if (videoBar.muted && value > 0.01) videoBar.toggleMuteClicked()
                        videoBar.volumeEdited(value)
                    }

                    background: Rectangle {
                        x: volSlider.leftPadding
                        y: volSlider.topPadding + volSlider.availableHeight / 2 - height / 2
                        implicitWidth: 56; implicitHeight: 3
                        width: volSlider.availableWidth; height: implicitHeight
                        radius: 1.5; color: Theme.sliderTrack
                        Rectangle { width: volSlider.visualPosition * parent.width; height: parent.height; radius: 1.5; color: Theme.accent }
                    }
                    handle: Rectangle {
                        x: volSlider.leftPadding + volSlider.visualPosition * (volSlider.availableWidth - width)
                        y: volSlider.topPadding + volSlider.availableHeight / 2 - height / 2
                        implicitWidth: 10; implicitHeight: 10; radius: 5
                        color: volSlider.pressed ? Theme.accent : Theme.sliderThumb
                        border.width: 1.5; border.color: Theme.accent
                    }
                }

                Rectangle { implicitWidth: 1; implicitHeight: 14; color: Theme.borderSubtle; Layout.leftMargin: 3; Layout.rightMargin: 3 }

                // 截取当前帧组合胶囊：主点击直接入库到当前文件夹（带血缘），右侧箭头展开复制/另存菜单
                Rectangle {
                    id: captureSplitPill
                    implicitWidth: captureSplitRow.implicitWidth + 4
                    implicitHeight: 26
                    radius: Math.round(implicitHeight * 0.5)
                    color: Theme.bgChip
                    border.width: 1
                    border.color: (capturePrimaryMouse.containsMouse || captureMenuMouse.containsMouse || capturePopup.opened)
                        ? Theme.borderStrong : Theme.borderSubtle
                    Behavior on border.color { ColorAnimation { duration: Theme.animMicro } }

                    RowLayout {
                        id: captureSplitRow
                        anchors.fill: parent
                        anchors.leftMargin: 2; anchors.rightMargin: 2
                        spacing: 0

                        // 主操作：截帧直接入库
                        Rectangle {
                            id: capturePrimaryArea
                            implicitWidth: capPrimaryRow.implicitWidth + 14
                            implicitHeight: 22
                            radius: 11
                            color: capturePrimaryMouse.pressed ? Theme.bgPressed
                                : (capturePrimaryMouse.containsMouse ? Theme.bgHover : "transparent")
                            opacity: videoBar.readOnly ? Theme.disabledOpacity : 1.0
                            Behavior on color { ColorAnimation { duration: Theme.animMicro } }

                            RowLayout {
                                id: capPrimaryRow
                                anchors.centerIn: parent
                                spacing: 4
                                MIcon {
                                    Layout.alignment: Qt.AlignVCenter
                                    name: "camera"; size: 12
                                    color: capturePrimaryMouse.containsMouse ? Theme.accentText : Theme.textSecondary
                                }
                                MText {
                                    Layout.alignment: Qt.AlignVCenter
                                    text: videoBar.hdrCaptureReady ? "截 HDR 帧" : "截帧入库"
                                    color: capturePrimaryMouse.containsMouse ? Theme.textPrimary : Theme.textBody
                                    fontSize: Theme.fontSizeXs
                                    fontWeight: Theme.weightMedium
                                }
                            }

                            MouseArea {
                                id: capturePrimaryMouse
                                anchors.fill: parent; hoverEnabled: true
                                enabled: !videoBar.readOnly
                                cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
                                onClicked: videoBar.captureToLibraryClicked("auto")
                            }
                            MTooltip {
                                visible: capturePrimaryMouse.containsMouse && !capturePopup.opened
                                text: videoBar.readOnly
                                    ? "只读模式不可入库（可展开菜单复制或另存当前帧）"
                                    : (videoBar.hdrCaptureReady
                                        ? "截取当前帧为 UltraHDR JPG 并直接入库（记录血缘 · Ctrl+Shift+S）"
                                        : "截取当前帧并直接入库到当前文件夹（记录血缘 · Ctrl+Shift+S）")
                            }
                        }

                        Rectangle { implicitWidth: 1; implicitHeight: 12; color: Theme.borderSubtle }

                        // 下拉更多截帧动作
                        Rectangle {
                            id: captureMenuBtn
                            implicitWidth: 22; implicitHeight: 22; radius: 11
                            color: captureMenuMouse.pressed ? Theme.bgPressed
                                : ((captureMenuMouse.containsMouse || capturePopup.opened) ? Theme.bgHover : "transparent")
                            Behavior on color { ColorAnimation { duration: Theme.animMicro } }

                            MIcon {
                                anchors.centerIn: parent
                                name: "chevron-down"; size: 11
                                color: captureMenuMouse.containsMouse ? Theme.textPrimary : Theme.textSecondary
                            }
                            MouseArea {
                                id: captureMenuMouse
                                anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor
                                onClicked: capturePopup.opened ? capturePopup.close() : capturePopup.open()
                            }

                            Popup {
                                id: capturePopup
                                x: width > 0 ? (captureMenuBtn.width - width) : -180
                                y: -implicitHeight - 10
                                width: videoBar.hdrCaptureReady ? 236 : 204
                                padding: 5; modal: false; focus: true; popupType: Popup.Item
                                closePolicy: Popup.CloseOnEscape | Popup.CloseOnPressOutsideParent

                                background: GlassSurface {
                                    enableBackdropBlur: false
                                    tintColor: Theme.bgPopover; borderColor: Theme.borderHud
                                    cornerRadius: Theme.radiusMd; enableShadow: true; enableHighlight: true
                                }

                                contentItem: ColumnLayout {
                                    spacing: 2

                                    Repeater {
                                        model: videoBar.hdrCaptureReady ? [
                                            { id: "lib_ultrahdr", icon: "camera", label: "入库 · UltraHDR JPG（默认）", disabled: videoBar.readOnly, divider: false },
                                            { id: "lib_exr", icon: "layers", label: "入库 · OpenEXR 16-bit HDR", disabled: videoBar.readOnly, divider: false },
                                            { id: "lib_png", icon: "camera", label: "入库 · SDR PNG（色调映射）", disabled: videoBar.readOnly, divider: false },
                                            { id: "div1", icon: "", label: "", disabled: true, divider: true },
                                            { id: "save_ultrahdr", icon: "download", label: "另存为 UltraHDR JPG…", disabled: false, divider: false },
                                            { id: "save_exr", icon: "download", label: "另存为 OpenEXR 16-bit…", disabled: false, divider: false },
                                            { id: "save_png", icon: "download", label: "另存为 SDR PNG…", disabled: false, divider: false },
                                            { id: "div2", icon: "", label: "", disabled: true, divider: true },
                                            { id: "copy", icon: "copy", label: "复制当前帧位图 (SDR)", disabled: false, divider: false }
                                        ] : [
                                            { id: "library", icon: "camera", label: "截取并入库（记录血缘）", disabled: videoBar.readOnly, divider: false },
                                            { id: "copy", icon: "copy", label: "复制当前帧到剪贴板", disabled: false, divider: false },
                                            { id: "save", icon: "download", label: "另存当前帧为 PNG…", disabled: false, divider: false }
                                        ]
                                        delegate: Item {
                                            id: capOpt
                                            required property var modelData
                                            Layout.fillWidth: true
                                            implicitHeight: capOpt.modelData.divider ? 7 : 28

                                            Rectangle {
                                                visible: capOpt.modelData.divider
                                                anchors { left: parent.left; right: parent.right; leftMargin: 6; rightMargin: 6; verticalCenter: parent.verticalCenter }
                                                height: 1; color: Theme.borderSubtle
                                            }

                                            Rectangle {
                                                visible: !capOpt.modelData.divider
                                                anchors.fill: parent
                                                radius: Theme.radiusSm
                                                opacity: capOpt.modelData.disabled ? Theme.disabledOpacity : 1.0
                                                color: capOptMouse.pressed ? Theme.bgPressed
                                                    : (capOptMouse.containsMouse ? Theme.bgHover : "transparent")
                                                Behavior on color { ColorAnimation { duration: Theme.animMicro } }

                                                RowLayout {
                                                    anchors { fill: parent; leftMargin: 8; rightMargin: 8 }
                                                    spacing: 7
                                                    MIcon { name: String(capOpt.modelData.icon); size: 13; color: Theme.textSecondary }
                                                    MText { Layout.fillWidth: true; text: String(capOpt.modelData.label); color: Theme.textBody; fontSize: Theme.fontSizeXs; elideRight: true }
                                                }
                                                MouseArea {
                                                    id: capOptMouse
                                                    anchors.fill: parent; hoverEnabled: true
                                                    enabled: !capOpt.modelData.disabled
                                                    cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
                                                    onClicked: {
                                                        capturePopup.close()
                                                        const id = String(capOpt.modelData.id)
                                                        if (id === "library") videoBar.captureToLibraryClicked("auto")
                                                        else if (id === "lib_ultrahdr") videoBar.captureToLibraryClicked("ultrahdr")
                                                        else if (id === "lib_exr") videoBar.captureToLibraryClicked("exr")
                                                        else if (id === "lib_png") videoBar.captureToLibraryClicked("png")
                                                        else if (id === "copy") videoBar.copyFrameClicked()
                                                        else if (id === "save") videoBar.saveFrameAsClicked("auto")
                                                        else if (id === "save_ultrahdr") videoBar.saveFrameAsClicked("ultrahdr")
                                                        else if (id === "save_exr") videoBar.saveFrameAsClicked("exr")
                                                        else if (id === "save_png") videoBar.saveFrameAsClicked("png")
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
