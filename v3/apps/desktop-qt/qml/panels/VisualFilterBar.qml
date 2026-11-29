// VisualFilterBar.qml — MiaoPic v3 多维视觉分面筛选条（格式 / 画幅形态 / 分辨率 / 评分 / HDR·CMYK）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: filterBar

    property Item backdropSource: null

    implicitHeight: 46
    height: 46

    GlassSurface {
        anchors.fill: parent
        backdropSource: filterBar.backdropSource
        tintColor: Theme.glassPopover
        borderColor: Theme.borderHud
        cornerRadius: Theme.radiusSearch
        enableShadow: true
    }

    Flickable {
        anchors.fill: parent
        anchors.leftMargin: 12
        anchors.rightMargin: 12
        contentWidth: contentRow.implicitWidth
        contentHeight: height
        clip: true
        boundsBehavior: Flickable.StopAtBounds

        RowLayout {
            id: contentRow
            height: parent.height
            spacing: 8

            // 1. 格式分面（支持多选叠加）
            MText {
                text: "格式"
                color: Theme.textMuted
                fontSize: 11
                fontWeight: 600
            }

            Repeater {
                model: [
                    { id: "png", label: "PNG" },
                    { id: "jpg", label: "JPG" },
                    { id: "webp", label: "WEBP" },
                    { id: "psd", label: "PSD" },
                    { id: "svg", label: "SVG" },
                    { id: "hdr", label: "HDR" },
                    { id: "raw", label: "RAW" }
                ]
                delegate: Rectangle {
                    id: fmtChip
                    required property var modelData
                    readonly property string extId: String(fmtChip.modelData.id)
                    readonly property bool active: LibraryController.filterExtensions.indexOf(extId) >= 0

                    implicitWidth: fmtLbl.implicitWidth + 14
                    implicitHeight: 26
                    radius: Theme.radiusXs
                    color: fmtChip.active ? Theme.accentSoft : (fmtMouse.containsMouse ? Theme.bgHover : Theme.bgChip)
                    border.width: 1
                    border.color: fmtChip.active ? Theme.accentRing : Theme.borderSubtle

                    Text {
                        id: fmtLbl
                        anchors.centerIn: parent
                        text: String(fmtChip.modelData.label)
                        color: fmtChip.active ? Theme.accentText : Theme.textSecondary
                        font.family: Theme.fontMono
                        font.pixelSize: 11
                        font.weight: fmtChip.active ? Font.DemiBold : Font.Normal
                    }

                    MouseArea {
                        id: fmtMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: LibraryController.toggleExtensionFilter(fmtChip.extId)
                    }
                }
            }

            Rectangle { implicitWidth: 1; implicitHeight: 16; color: Theme.borderSubtle }

            // 2. 画幅形态分面
            MText {
                text: "画幅"
                color: Theme.textMuted
                fontSize: 11
                fontWeight: 600
            }

            Repeater {
                model: [
                    { id: "landscape", label: "横版" },
                    { id: "portrait", label: "竖版" },
                    { id: "square", label: "方形" },
                    { id: "ultrawide", label: "超宽" },
                    { id: "tall", label: "长图" }
                ]
                delegate: Rectangle {
                    id: shapeChip
                    required property var modelData
                    readonly property string sid: String(shapeChip.modelData.id)
                    readonly property bool active: LibraryController.filterOrientation === sid

                    implicitWidth: shapeLbl.implicitWidth + 14
                    implicitHeight: 26
                    radius: Theme.radiusXs
                    color: shapeChip.active ? Theme.accentSoft : (shapeMouse.containsMouse ? Theme.bgHover : Theme.bgChip)
                    border.width: 1
                    border.color: shapeChip.active ? Theme.accentRing : Theme.borderSubtle

                    MText {
                        id: shapeLbl
                        anchors.centerIn: parent
                        text: String(shapeChip.modelData.label)
                        color: shapeChip.active ? Theme.accentText : Theme.textSecondary
                        fontSize: Theme.fontSizeXs
                        fontWeight: shapeChip.active ? 600 : 400
                    }

                    MouseArea {
                        id: shapeMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: LibraryController.setFilterOrientation(shapeChip.sid)
                    }
                }
            }

            Rectangle { implicitWidth: 1; implicitHeight: 16; color: Theme.borderSubtle }

            // 3. 分辨率档位
            MText {
                text: "分辨率"
                color: Theme.textMuted
                fontSize: 11
                fontWeight: 600
            }

            Repeater {
                model: [
                    { px: 3840, label: "4K+" },
                    { px: 2048, label: "2K+" },
                    { px: 1280, label: "HD+" }
                ]
                delegate: Rectangle {
                    id: resChip
                    required property var modelData
                    readonly property int minPx: Number(resChip.modelData.px)
                    readonly property bool active: LibraryController.filterMinWidth === minPx

                    implicitWidth: resLbl.implicitWidth + 14
                    implicitHeight: 26
                    radius: Theme.radiusXs
                    color: resChip.active ? Theme.accentSoft : (resMouse.containsMouse ? Theme.bgHover : Theme.bgChip)
                    border.width: 1
                    border.color: resChip.active ? Theme.accentRing : Theme.borderSubtle

                    Text {
                        id: resLbl
                        anchors.centerIn: parent
                        text: String(resChip.modelData.label)
                        color: resChip.active ? Theme.accentText : Theme.textSecondary
                        font.family: Theme.fontMono
                        font.pixelSize: 11
                        font.weight: resChip.active ? Font.DemiBold : Font.Normal
                    }

                    MouseArea {
                        id: resMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: LibraryController.setFilterMinWidth(resChip.minPx)
                    }
                }
            }

            Rectangle { implicitWidth: 1; implicitHeight: 16; color: Theme.borderSubtle }

            // 4. 动态范围与专业色彩空间
            Rectangle {
                implicitWidth: hdrOnlyLbl.implicitWidth + 14
                implicitHeight: 26
                radius: Theme.radiusXs
                color: LibraryController.filterOnlyHdr ? Theme.accentSoft : (hdrOnlyMouse.containsMouse ? Theme.bgHover : Theme.bgChip)
                border.width: 1
                border.color: LibraryController.filterOnlyHdr ? Theme.accentRing : Theme.borderSubtle

                Text {
                    id: hdrOnlyLbl
                    anchors.centerIn: parent
                    text: "真 HDR"
                    color: LibraryController.filterOnlyHdr ? Theme.accentText : Theme.textSecondary
                    font.family: Theme.fontMono
                    font.pixelSize: 11
                    font.weight: LibraryController.filterOnlyHdr ? Font.DemiBold : Font.Normal
                }
                MouseArea {
                    id: hdrOnlyMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: LibraryController.setFilterOnlyHdr(!LibraryController.filterOnlyHdr)
                }
            }

            Rectangle {
                implicitWidth: cmykLbl.implicitWidth + 14
                implicitHeight: 26
                radius: Theme.radiusXs
                color: LibraryController.filterColorMode === "CMYK" ? Theme.accentSoft : (cmykMouse.containsMouse ? Theme.bgHover : Theme.bgChip)
                border.width: 1
                border.color: LibraryController.filterColorMode === "CMYK" ? Theme.accentRing : Theme.borderSubtle

                Text {
                    id: cmykLbl
                    anchors.centerIn: parent
                    text: "CMYK"
                    color: LibraryController.filterColorMode === "CMYK" ? Theme.accentText : Theme.textSecondary
                    font.family: Theme.fontMono
                    font.pixelSize: 11
                    font.weight: LibraryController.filterColorMode === "CMYK" ? Font.DemiBold : Font.Normal
                }
                MouseArea {
                    id: cmykMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: LibraryController.setFilterColorMode("CMYK")
                }
            }

            Rectangle { implicitWidth: 1; implicitHeight: 16; color: Theme.borderSubtle }

            // 5. 星级快速筛选
            Repeater {
                model: [3, 4, 5]
                delegate: Rectangle {
                    id: rateChip
                    required property int modelData
                    readonly property bool active: LibraryController.minRating === rateChip.modelData

                    implicitWidth: rateLbl.implicitWidth + 12
                    implicitHeight: 24
                    radius: Theme.radiusXs
                    color: rateChip.active ? Theme.accentSoft : (rateMouse.containsMouse ? Theme.bgHover : Theme.bgChip)
                    border.width: 1
                    border.color: rateChip.active ? Theme.accentRing : Theme.borderSubtle

                    Text {
                        id: rateLbl
                        anchors.centerIn: parent
                        text: "≥" + rateChip.modelData + "★"
                        color: rateChip.active ? Theme.accentText : Theme.textSecondary
                        font.family: Theme.fontMono
                        font.pixelSize: 10
                        font.weight: rateChip.active ? Font.DemiBold : Font.Normal
                    }
                    MouseArea {
                        id: rateMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: LibraryController.setMinRating(rateChip.active ? 0 : rateChip.modelData)
                    }
                }
            }

            MButton {
                visible: LibraryController.activeFacetCount > 0
                text: "重置 (" + LibraryController.activeFacetCount + ")"
                compact: true
                variant: "ghost"
                onClicked: LibraryController.clearVisualFacets()
            }
        }
    }
}
