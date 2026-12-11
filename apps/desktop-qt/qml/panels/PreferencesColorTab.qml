// PreferencesColorTab.qml — 偏好设置：色彩管理与 CMYK ICC 配置标签页
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Dialogs
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: colorTab
    spacing: 8

    Component.onCompleted: ColorController.refreshCmykProfiles()

    function sourceTagLabel(src: string): string {
        if (src === "user") return "本地导入"
        if (src === "system") return "本机系统"
        return "内置自由 (CC0)"
    }

    FileDialog {
        id: cmykIccDialog
        title: "选择 CMYK 印刷色彩配置文件（.icc / .icm）"
        nameFilters: ["ICC 色彩配置文件 (*.icc *.icm)", "所有文件 (*)"]
        onAccepted: ColorController.importCmykIcc(selectedFile.toString())
    }

    // 1. 当前显示器 ICC 与广色域防过饱和 3D LUT 校准
    MSettingsRow {
        title: "显示器广色域防过饱和（3D LUT）"
        description: ColorController.displayStatusSummary
        showFooterDivider: ColorController.displayIccPath.length > 0

        MOptionChipsRow {
            itemsEnabled: !ColorController.displayOsManaged && !HdrDisplayMonitor.hdrDisplayActive
            model: [
                { id: true, label: "自动校准" },
                { id: false, label: "关闭" }
            ]
            currentValue: ColorController.gridLutUserEnabled
            onSelected: (v) => {
                const next = Boolean(v)
                ColorController.gridLutUserEnabled = next
                AppShellController.showToast(
                    next ? "已开启画廊广色域 3D LUT 防过饱和校准" : "已关闭画廊软件 3D LUT 校准",
                    "info"
                )
            }
        }

        MButton {
            text: "重新检测"
            variant: "ghost"
            compact: true
            onClicked: {
                ColorController.refreshDisplayProfile()
                AppShellController.showToast("已重新探测当前显示器 ICC 与系统色彩托管状态", "info")
            }
        }

        footer: [
            RowLayout {
                visible: ColorController.displayIccPath.length > 0
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                spacing: 8

                Rectangle {
                    implicitWidth: 7
                    implicitHeight: 7
                    radius: 4
                    color: {
                        if (ColorController.gridLutActive) return Theme.statusOk
                        if (ColorController.displayOsManaged || HdrDisplayMonitor.hdrDisplayActive) return Theme.accent
                        return Theme.textMuted
                    }
                }

                MText {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    text: "当前屏幕配置文件：" + ColorController.displayIccPath
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    elideRight: true
                }
            }
        ]
    }

    // 2. CMYK 印刷兜底配置（未内嵌 ICC 的 PSD / JPEG / TIFF）
    MSettingsRow {
        title: "默认 CMYK 印刷配置（无内嵌 ICC 时）"
        description: "当前生效：" + (ColorController.activeCmykName.length > 0 ? ColorController.activeCmykName : "内置 CC0-1.0")
            + " · " + colorTab.sourceTagLabel(ColorController.activeCmykSource)
        showFooterDivider: true
        controlSpacing: 6

        MButton {
            text: "导入本地 ICC/ICM..."
            variant: "primary"
            compact: true
            onClicked: cmykIccDialog.open()
        }

        MButton {
            text: "刷新列表"
            variant: "ghost"
            compact: true
            onClicked: {
                ColorController.refreshCmykProfiles()
                AppShellController.showToast("已重新扫描系统与个人目录中的 CMYK ICC", "info")
            }
        }

        footer: [
            ColumnLayout {
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                spacing: 4

                Repeater {
                    model: ColorController.cmykProfiles
                    delegate: Rectangle {
                        id: profRow
                        required property var modelData
                        readonly property bool isActive: Boolean(profRow.modelData.active)
                        readonly property string profId: String(profRow.modelData.id || "")
                        readonly property string profName: String(profRow.modelData.name || "")
                        readonly property string profSource: String(profRow.modelData.source || "builtin")
                        readonly property string profPath: String(profRow.modelData.path || "")
                        readonly property bool canSoftProof: Boolean(profRow.modelData.canSoftProof)

                        Layout.fillWidth: true
                        Layout.minimumWidth: 0
                        implicitHeight: 34
                        radius: Theme.radiusXs
                        color: profRow.isActive ? Theme.accentSoft : (profMouse.containsMouse ? Theme.bgHover : "transparent")
                        border.width: 1
                        border.color: profRow.isActive ? Theme.accentRing : (Theme.isDark ? "#24FFFFFF" : "#1F0F172A")
                        Behavior on color { ColorAnimation { duration: Theme.animFast } }

                        RowLayout {
                            anchors { fill: parent; leftMargin: 10; rightMargin: 10 }
                            spacing: 8

                            Rectangle {
                                implicitWidth: 7
                                implicitHeight: 7
                                radius: 4
                                color: profRow.isActive ? Theme.accent : Theme.borderStrong
                            }

                            MText {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                text: profRow.profName
                                color: profRow.isActive ? Theme.textPrimary : Theme.textBody
                                fontSize: Theme.fontSizeXs
                                fontWeight: profRow.isActive ? Theme.weightEmphasis : Theme.weightRegular
                                elideRight: true
                            }

                            Rectangle {
                                visible: profRow.canSoftProof
                                implicitWidth: spTagLbl.implicitWidth + 10
                                implicitHeight: 20
                                radius: Theme.radiusXs
                                color: Theme.accentSoft
                                border.width: 1
                                border.color: Theme.accentRing

                                MText {
                                    id: spTagLbl
                                    anchors.centerIn: parent
                                    text: "支持软打样"
                                    color: Theme.accentText
                                    fontSize: Theme.fontSizeXs
                                }
                            }

                            Rectangle {
                                implicitWidth: srcTagLbl.implicitWidth + 10
                                implicitHeight: 20
                                radius: Theme.radiusXs
                                color: Theme.bgElevated
                                border.width: 1
                                border.color: Theme.borderSubtle

                                MText {
                                    id: srcTagLbl
                                    anchors.centerIn: parent
                                    text: colorTab.sourceTagLabel(profRow.profSource)
                                    color: Theme.textSecondary
                                    fontSize: Theme.fontSizeXs
                                }
                            }
                        }

                        MouseArea {
                            id: profMouse
                            anchors.fill: parent
                            hoverEnabled: true
                            cursorShape: Qt.PointingHandCursor
                            onClicked: {
                                if (!profRow.isActive) {
                                    ColorController.selectCmykProfile(profRow.profId, profRow.profPath, profRow.profSource)
                                }
                            }
                        }

                        MTooltip {
                            visible: profMouse.containsMouse && profRow.profPath.length > 0
                            text: profRow.profPath
                        }
                    }
                }
            }
        ]
    }

    // 3. 色彩引擎架构与开源合规说明
    Rectangle {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        implicitHeight: infoText.implicitHeight + 20
        radius: 12
        antialiasing: true
        color: "transparent"
        border.width: 1
        border.color: Theme.isDark ? "#24FFFFFF" : "#220F172A"

        MText {
            id: infoText
            anchors { fill: parent; margins: 10 }
            wrap: true
            text: "色彩引擎：纯 Rust moxcms 四面体插值 · 广色域 OkLCh 保色相软膝压缩 · HDR 1 LSB TPDF 防色带抖动。"
                + "安装包仅内置 CC0-1.0 微型自由 CMYK 配置；本机系统印刷 ICC 与您导入的配置文件仅本地只读使用。"
            color: Theme.textMuted
            fontSize: Theme.fontSizeXs
        }
    }
}
