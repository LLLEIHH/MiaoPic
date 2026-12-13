pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import MiaoPic

Item {
    id: hdrBar

    property bool visibleBar: false
    property string hdrType: "none"
    property string profileLabel: ""
    property bool isRaw: false
    property bool rawLinearDevelop: false
    property real exposureEv: 0.0
    property int toneMapMode: 0
    property string hdrStatus: "idle"
    property bool hdrDisplayActive: false
    property bool simulateSdr: false
    property string displayStatusLabel: "SDR 显示器"
    property string colorBadge: ""
    property bool softProofEnabled: false
    property int softProofIntent: 0
    property bool softProofAvailable: false
    property string softProofProfileName: ""

    readonly property bool hovered: hdrHover.hovered
    readonly property bool isWideSdrOnly: hdrBar.hdrType === "none" && !hdrBar.isRaw
    readonly property bool trueHdrActive: hdrBar.hdrDisplayActive && !hdrBar.simulateSdr && !hdrBar.isWideSdrOnly

    signal exposureEvEdited(real ev)
    signal resetExposureClicked()
    signal cycleToneMapClicked()
    signal toggleRawDevelopClicked()
    signal toggleSimulateSdrClicked()
    signal toggleSoftProofClicked()
    signal cycleSoftProofIntentClicked()

    readonly property var toneMapLabels: ["自动", "AgX", "BT.2390", "ACES", "线性直出"]

    function hdrBadgeText(kind: string): string {
        if (kind === "pq") return "HDR · PQ"
        if (kind === "hlg") return "HDR · HLG"
        if (kind === "gain_map") return "HDR · GAIN"
        if (kind === "scene_linear") return hdrBar.isRaw ? "RAW · HDR" : "HDR · LINEAR"
        if (hdrBar.isRaw) return "RAW"
        return hdrBar.colorBadge.length > 0 ? (hdrBar.colorBadge + " · FP16") : "广色域 · FP16"
    }

    function toneMapLabel(mode: int): string { return toneMapLabels[mode] || "自动" }
    function formatEv(ev: real): string { return (ev > 0.005 ? "+" : "") + ev.toFixed(1) + " EV" }

    implicitWidth: capsule.implicitWidth
    implicitHeight: capsule.implicitHeight
    visible: hdrBar.visibleBar || hdrBar.opacity > 0.01
    enabled: hdrBar.visibleBar
    opacity: hdrBar.visibleBar ? 1.0 : 0.0
    transform: Translate {
        y: hdrBar.visibleBar ? 0 : 8
        Behavior on y { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }
    }
    Behavior on opacity { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }

    Item {
        id: capsule
        implicitWidth: Math.min(1060, row.implicitWidth + 22)
        implicitHeight: 36
        width: implicitWidth
        height: implicitHeight

        GlassSurface {
            anchors.fill: parent
            enableBackdropBlur: false
            tintColor: Theme.glassHud
            borderColor: Theme.borderHud
            cornerRadius: Theme.radiusDock
            enableShadow: true
            enableHighlight: true
            shadowOffsetY: Theme.isDark ? 5.0 : 4.0
            shadowBlur: Theme.isDark ? 14.0 : 11.0
        }

        HoverHandler { id: hdrHover }

        RowLayout {
            id: row
            anchors.centerIn: parent
            spacing: 8

            // HDR 显示输出亮灯徽标（HDR 屏上点击可在「HDR 真彩」与「模拟 SDR 预览」之间 0ms 切换对比）
            Rectangle {
                id: displayBadge
                implicitWidth: badgeRow.implicitWidth + 12
                implicitHeight: 22
                radius: Theme.radiusXs
                color: hdrBar.trueHdrActive ? Theme.accentSoft : Theme.bgChip
                border.width: 1
                border.color: hdrBar.trueHdrActive ? Theme.accentRing : Theme.borderSubtle
                Behavior on color { ColorAnimation { duration: Theme.animMicro } }
                Behavior on border.color { ColorAnimation { duration: Theme.animMicro } }

                RowLayout {
                    id: badgeRow
                    anchors.centerIn: parent
                    spacing: 5

                    Rectangle {
                        implicitWidth: 6; implicitHeight: 6; radius: 3
                        color: hdrBar.trueHdrActive ? Theme.starActive : Theme.textMuted
                    }
                    MText {
                        text: hdrBar.isWideSdrOnly
                            ? (hdrBar.hdrBadgeText(hdrBar.hdrType) + (hdrBar.softProofEnabled ? " · 软打样" : ""))
                            : (hdrBar.hdrBadgeText(hdrBar.hdrType)
                                + (hdrBar.hdrDisplayActive ? (hdrBar.simulateSdr ? " · 模拟SDR" : " · 真彩输出") : " · SDR映射"))
                        color: hdrBar.trueHdrActive ? Theme.starActive : Theme.textSecondary
                        fontSize: Theme.fontSizeXs
                        fontWeight: hdrBar.trueHdrActive ? Theme.weightEmphasis : Theme.weightRegular
                    }
                }

                MouseArea {
                    anchors.fill: parent
                    enabled: hdrBar.hdrDisplayActive
                    cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
                    onClicked: hdrBar.toggleSimulateSdrClicked()
                }
                MTooltip {
                    visible: badgeHover.hovered
                    text: hdrBar.hdrDisplayActive
                        ? (hdrBar.displayStatusLabel + "（点击切换模拟 SDR 对比）")
                        : "当前屏幕未开启系统 HDR，已自动启用 GPU 色调映射"
                }
                HoverHandler { id: badgeHover }
            }

            MText {
                visible: hdrBar.profileLabel.length > 0
                Layout.maximumWidth: 168
                text: hdrBar.profileLabel
                color: Theme.textSecondary; fontSize: Theme.fontSizeXs; elideRight: true
            }

            Rectangle { implicitWidth: 1; implicitHeight: 14; color: Theme.borderSubtle }

            // 实时 GPU 曝光滑块（-3.0 EV ~ +3.0 EV）
            MText { text: "曝光"; color: Theme.textMuted; fontSize: Theme.fontSizeXs }

            Slider {
                id: evSlider
                implicitWidth: 116; implicitHeight: 20
                from: -3.0; to: 3.0; stepSize: 0.1
                value: hdrBar.exposureEv
                onMoved: hdrBar.exposureEvEdited(value)

                background: Rectangle {
                    x: evSlider.leftPadding
                    y: evSlider.topPadding + evSlider.availableHeight / 2 - height / 2
                    implicitWidth: 116; implicitHeight: 3
                    width: evSlider.availableWidth; height: implicitHeight
                    radius: 2; color: Theme.borderStrong
                    Rectangle { width: evSlider.visualPosition * parent.width; height: parent.height; radius: 2; color: Theme.accent }
                }

                handle: Rectangle {
                    x: evSlider.leftPadding + evSlider.visualPosition * (evSlider.availableWidth - width)
                    y: evSlider.topPadding + evSlider.availableHeight / 2 - height / 2
                    implicitWidth: 12; implicitHeight: 12; radius: 6
                    color: evSlider.pressed ? Theme.accent : Theme.textPrimary
                    border.width: 1; border.color: Theme.bgCanvas
                }
            }

            MButton {
                text: hdrBar.formatEv(hdrBar.exposureEv); compact: true; variant: "ghost"
                active: Math.abs(hdrBar.exposureEv) > 0.05
                onClicked: hdrBar.resetExposureClicked()
            }

            Rectangle { implicitWidth: 1; implicitHeight: 14; color: Theme.borderSubtle }

            // 色调映射算子切换（自动 / AgX / BT.2390 / ACES / 线性）
            MButton {
                text: "映射:" + hdrBar.toneMapLabel(hdrBar.toneMapMode)
                compact: true; variant: "ghost"; active: hdrBar.toneMapMode !== 0
                onClicked: hdrBar.cycleToneMapClicked()
            }

            // 相机 RAW 双模式：机内预览 vs 16-bit 线性 HDR 显影
            MButton {
                visible: hdrBar.isRaw
                text: hdrBar.rawLinearDevelop ? "RAW 线性显影" : "RAW 机内预览"
                compact: true; variant: "ghost"; active: hdrBar.rawLinearDevelop
                onClicked: hdrBar.toggleRawDevelopClicked()
            }

            Rectangle { implicitWidth: 1; implicitHeight: 14; color: Theme.borderSubtle }

            // CMYK 印刷软打样实时 3D LUT 切换（0ms 热切，零重解码）
            MButton {
                id: softProofBtn
                text: hdrBar.softProofEnabled ? "软打样:开" : "软打样"
                compact: true; variant: "ghost"
                active: hdrBar.softProofEnabled
                onClicked: hdrBar.toggleSoftProofClicked()
                MTooltip {
                    visible: softProofBtn.hovered
                    text: hdrBar.softProofAvailable
                        ? ("CMYK 印刷软打样 (" + hdrBar.softProofProfileName + ") · 0ms 3D LUT 实时切换")
                        : "未检测到双向印刷 CMYK ICC，请到「偏好设置 → 色彩管理」导入本地 .icc/.icm"
                }
            }

            MButton {
                id: softProofIntentBtn
                visible: hdrBar.softProofEnabled
                text: hdrBar.softProofIntent === 1 ? "相对色度" : "感知意图"
                compact: true; variant: "ghost"; active: true
                onClicked: hdrBar.cycleSoftProofIntentClicked()
                MTooltip {
                    visible: softProofIntentBtn.hovered
                    text: "切换软打样渲染意图（感知 / 相对色度）"
                }
            }

            MText { visible: hdrBar.hdrStatus === "loading"; text: "解码中…"; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
        }
    }
}
