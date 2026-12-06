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

    readonly property bool hovered: hdrHover.hovered

    signal exposureEvEdited(real ev)
    signal resetExposureClicked()
    signal cycleToneMapClicked()
    signal toggleRawDevelopClicked()
    signal toggleSimulateSdrClicked()

    function hdrBadgeText(kind: string): string {
        if (kind === "pq") return "HDR · PQ"
        if (kind === "hlg") return "HDR · HLG"
        if (kind === "gain_map") return "HDR · GAIN"
        if (kind === "scene_linear") return hdrBar.isRaw ? "RAW · HDR" : "HDR · LINEAR"
        return hdrBar.isRaw ? "RAW" : "HDR"
    }

    function toneMapLabel(mode: int): string {
        if (mode === 1) return "AgX"
        if (mode === 2) return "BT.2390"
        if (mode === 3) return "ACES"
        if (mode === 4) return "线性直出"
        return "自动"
    }

    function formatEv(ev: real): string {
        const sign = ev > 0.005 ? "+" : ""
        return sign + ev.toFixed(1) + " EV"
    }

    implicitWidth: capsule.implicitWidth
    implicitHeight: capsule.implicitHeight
    visible: hdrBar.visibleBar
    opacity: hdrBar.visibleBar ? 1.0 : 0.0
    Behavior on opacity { NumberAnimation { duration: 140 } }

    Rectangle {
        id: capsule
        implicitWidth: Math.min(920, row.implicitWidth + 20)
        implicitHeight: 34
        radius: Theme.radiusLg
        color: Theme.bgChrome
        border.width: 1
        border.color: Theme.borderStrong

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
                radius: 4
                color: (hdrBar.hdrDisplayActive && !hdrBar.simulateSdr)
                    ? Theme.bgHover : Theme.bgElevated
                border.width: 1
                border.color: (hdrBar.hdrDisplayActive && !hdrBar.simulateSdr)
                    ? Theme.starActive : Theme.borderStrong

                RowLayout {
                    id: badgeRow
                    anchors.centerIn: parent
                    spacing: 5

                    Rectangle {
                        implicitWidth: 6
                        implicitHeight: 6
                        radius: 3
                        color: (hdrBar.hdrDisplayActive && !hdrBar.simulateSdr)
                            ? Theme.starActive : Theme.textMuted
                    }

                    MText {
                        text: hdrBar.hdrBadgeText(hdrBar.hdrType)
                            + (hdrBar.hdrDisplayActive
                                ? (hdrBar.simulateSdr ? " · 模拟SDR" : " · 真彩输出")
                                : " · SDR映射")
                        color: (hdrBar.hdrDisplayActive && !hdrBar.simulateSdr)
                            ? Theme.starActive : Theme.textSecondary
                        fontSize: Theme.fontSizeXs
                        fontWeight: (hdrBar.hdrDisplayActive && !hdrBar.simulateSdr) ? Theme.weightEmphasis : Theme.weightRegular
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
                color: Theme.textSecondary
                fontSize: Theme.fontSizeXs
                elideRight: true
            }

            Rectangle { implicitWidth: 1; implicitHeight: 14; color: Theme.borderSubtle }

            // 实时 GPU 曝光滑块（-3.0 EV ~ +3.0 EV）
            MText {
                text: "曝光"
                color: Theme.textMuted
                fontSize: Theme.fontSizeXs
            }

            Slider {
                id: evSlider
                implicitWidth: 116
                implicitHeight: 20
                from: -3.0
                to: 3.0
                stepSize: 0.1
                value: hdrBar.exposureEv
                onMoved: hdrBar.exposureEvEdited(value)

                background: Rectangle {
                    x: evSlider.leftPadding
                    y: evSlider.topPadding + evSlider.availableHeight / 2 - height / 2
                    implicitWidth: 116
                    implicitHeight: 3
                    width: evSlider.availableWidth
                    height: implicitHeight
                    radius: 2
                    color: Theme.borderStrong

                    Rectangle {
                        width: evSlider.visualPosition * parent.width
                        height: parent.height
                        radius: 2
                        color: Theme.accent
                    }
                }

                handle: Rectangle {
                    x: evSlider.leftPadding + evSlider.visualPosition * (evSlider.availableWidth - width)
                    y: evSlider.topPadding + evSlider.availableHeight / 2 - height / 2
                    implicitWidth: 12
                    implicitHeight: 12
                    radius: 6
                    color: evSlider.pressed ? Theme.accent : Theme.textPrimary
                    border.width: 1
                    border.color: Theme.bgCanvas
                }
            }

            MButton {
                text: hdrBar.formatEv(hdrBar.exposureEv)
                compact: true
                variant: "ghost"
                active: Math.abs(hdrBar.exposureEv) > 0.05
                onClicked: hdrBar.resetExposureClicked()
            }

            Rectangle { implicitWidth: 1; implicitHeight: 14; color: Theme.borderSubtle }

            // 色调映射算子切换（自动 / AgX / BT.2390 / ACES / 线性）
            MButton {
                text: "映射:" + hdrBar.toneMapLabel(hdrBar.toneMapMode)
                compact: true
                variant: "ghost"
                active: hdrBar.toneMapMode !== 0
                onClicked: hdrBar.cycleToneMapClicked()
            }

            // 相机 RAW 双模式：机内预览 vs 16-bit 线性 HDR 显影
            MButton {
                visible: hdrBar.isRaw
                text: hdrBar.rawLinearDevelop ? "RAW 线性显影" : "RAW 机内预览"
                compact: true
                variant: "ghost"
                active: hdrBar.rawLinearDevelop
                onClicked: hdrBar.toggleRawDevelopClicked()
            }

            MText {
                visible: hdrBar.hdrStatus === "loading"
                text: "解码中…"
                color: Theme.textMuted
                fontSize: Theme.fontSizeXs
            }
        }
    }
}
