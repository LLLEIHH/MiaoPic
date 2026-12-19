// VisualFilterBar.qml — MiaoPic v3 多维视觉分面筛选条（格式 / 画幅形态 / 分辨率 / 评分 / HDR·CMYK）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: filterBar

    property Item backdropSource: null
    property bool scrollThrottled: false

    implicitHeight: 46
    height: 46

    GlassSurface {
        anchors.fill: parent
        backdropSource: filterBar.backdropSource
        throttleActive: filterBar.scrollThrottled
        tintColor: Theme.glassPopover
        borderColor: Theme.borderHud
        cornerRadius: Theme.radiusSearch
        enableShadow: true
        shadowOffsetY: Theme.isDark ? 5.0 : 4.0
        shadowBlur: Theme.isDark ? 14.0 : 11.0
    }

    Flickable {
        anchors { fill: parent; leftMargin: 12; rightMargin: 12 }
        contentWidth: contentRow.implicitWidth
        contentHeight: height
        clip: true
        boundsBehavior: Flickable.StopAtBounds

        RowLayout {
            id: contentRow
            height: parent.height
            spacing: 8

            MText { text: "格式"; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
            MOptionChipsRow {
                chipStyle: true; multiSelect: true
                model: [
                    { id: "png", label: "PNG" }, { id: "jpg", label: "JPG" }, { id: "webp", label: "WEBP" },
                    { id: "psd", label: "PSD" }, { id: "svg", label: "SVG" }, { id: "hdr", label: "HDR" }, { id: "raw", label: "RAW" }
                ]
                selectedValues: LibraryController.filterExtensions
                onSelected: (v) => LibraryController.toggleExtensionFilter(String(v))
            }

            Rectangle { implicitWidth: 1; implicitHeight: 16; color: Theme.borderSubtle }

            MText { text: "画幅"; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
            MOptionChipsRow {
                chipStyle: true
                model: [
                    { id: "landscape", label: "横版" }, { id: "portrait", label: "竖版" },
                    { id: "square", label: "方形" }, { id: "ultrawide", label: "超宽" }, { id: "tall", label: "长图" }
                ]
                currentValue: LibraryController.filterOrientation
                onSelected: (v) => LibraryController.setFilterOrientation(String(v))
            }

            Rectangle { implicitWidth: 1; implicitHeight: 16; color: Theme.borderSubtle }

            MText { text: "分辨率"; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
            MOptionChipsRow {
                chipStyle: true
                model: [{ px: 3840, label: "4K+" }, { px: 2048, label: "2K+" }, { px: 1280, label: "HD+" }]
                currentValue: LibraryController.filterMinWidth
                onSelected: (v) => LibraryController.setFilterMinWidth(Number(v))
            }

            Rectangle { implicitWidth: 1; implicitHeight: 16; color: Theme.borderSubtle }

            MOptionChipsRow {
                chipStyle: true; multiSelect: true
                model: [{ id: "hdr", label: "真 HDR" }, { id: "cmyk", label: "CMYK" }, { id: "stack", label: "叠放折叠" }]
                selectedValues: {
                    const out = []
                    if (LibraryController.filterOnlyHdr) out.push("hdr")
                    if (LibraryController.filterColorMode === "CMYK") out.push("cmyk")
                    if (LibraryController.collapseStacks) out.push("stack")
                    return out
                }
                onSelected: (v) => {
                    if (String(v) === "hdr") LibraryController.setFilterOnlyHdr(!LibraryController.filterOnlyHdr)
                    else if (String(v) === "stack") LibraryController.setCollapseStacks(!LibraryController.collapseStacks)
                    else LibraryController.setFilterColorMode("CMYK")
                }
            }

            Rectangle { implicitWidth: 1; implicitHeight: 16; color: Theme.borderSubtle }

            MOptionChipsRow {
                chipStyle: true; chipHeight: 24
                model: [3, 4, 5]
                labelPrefix: "≥"; labelSuffix: "★"
                currentValue: LibraryController.minRating
                onSelected: (v) => { const n = Number(v); LibraryController.setMinRating(LibraryController.minRating === n ? 0 : n) }
            }

            MButton {
                visible: LibraryController.activeFacetCount > 0
                text: "重置 (" + LibraryController.activeFacetCount + ")"
                compact: true; variant: "ghost"
                onClicked: LibraryController.clearVisualFacets()
            }
        }
    }
}
