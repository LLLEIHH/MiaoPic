// VisualFilterBar.qml — Atelier 多维分面筛选条（零冗余分组文字，以布局分组与丝滑滑出动效传达层级）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: filterBar

    property bool open: true
    property bool _appeared: false
    readonly property bool visualOpen: filterBar.open && filterBar._appeared
    property Item backdropSource: null
    property bool scrollThrottled: false
    property bool backdropFrozen: false

    Component.onCompleted: Qt.callLater(() => { filterBar._appeared = true })

    implicitHeight: 42
    height: 42
    opacity: filterBar.visualOpen ? 1.0 : 0.0
    transform: Translate {
        id: slideTransform
        y: filterBar.visualOpen ? 0 : -10
        Behavior on y { NumberAnimation { duration: filterBar.visualOpen ? Theme.animFast : Theme.animExit; easing.type: Easing.OutQuart } }
    }
    Behavior on opacity { NumberAnimation { duration: filterBar.visualOpen ? Theme.animFast : Theme.animExit; easing.type: Easing.OutCubic } }

    GlassSurface {
        anchors.fill: parent
        backdropSource: filterBar.backdropSource
        captureEpoch: Math.round(slideTransform.y * 10)
        throttleActive: filterBar.scrollThrottled
        freezeBackdrop: filterBar.backdropFrozen
        tintColor: Theme.glassHud
        borderColor: Theme.borderHud
        cornerRadius: Theme.radiusHud
        enableShadow: true
        shadowOffsetY: Theme.isDark ? 6.0 : 4.0
        shadowBlur: Theme.isDark ? 14.0 : 12.0
    }

    RowLayout {
        anchors { fill: parent; leftMargin: 12; rightMargin: 8 }
        spacing: 6

        Flickable {
            id: filterFlick
            Layout.fillWidth: true
            Layout.fillHeight: true
            contentWidth: contentRow.implicitWidth
            contentHeight: height
            clip: true
            boundsBehavior: Flickable.StopAtBounds
            flickableDirection: Flickable.HorizontalFlick

            WheelHandler {
                acceptedDevices: PointerDevice.Mouse | PointerDevice.TouchPad
                onWheel: (ev) => {
                    const delta = ev.angleDelta.x !== 0 ? ev.angleDelta.x : ev.angleDelta.y
                    const maxX = Math.max(0, filterFlick.contentWidth - filterFlick.width)
                    filterFlick.contentX = Math.max(0, Math.min(maxX, filterFlick.contentX - delta * 0.5))
                    ev.accepted = true
                }
            }

            RowLayout {
                id: contentRow
                height: parent.height
                spacing: 6

                MOptionChipsRow {
                    chipStyle: true; multiSelect: true; chipHeight: 26; chipPaddingX: 7; spacing: 2
                    model: [
                        { id: "png", label: "PNG" }, { id: "jpg", label: "JPG" }, { id: "webp", label: "WEBP" },
                        { id: "psd", label: "PSD" }, { id: "svg", label: "SVG" }, { id: "hdr", label: ".HDR" }, { id: "raw", label: "RAW" },
                        { id: "video", label: "视频" }
                    ]
                    selectedValues: LibraryController.filterExtensions
                    onSelected: (v) => LibraryController.toggleExtensionFilter(String(v))
                }

                Rectangle { implicitWidth: 1; implicitHeight: 16; color: Theme.borderSubtle }

                MOptionChipsRow {
                    chipStyle: true; chipHeight: 26; chipPaddingX: 7; spacing: 2
                    model: [
                        { id: "landscape", label: "横版" }, { id: "portrait", label: "竖版" },
                        { id: "square", label: "方形" }, { id: "ultrawide", label: "超宽" }, { id: "tall", label: "长图" }
                    ]
                    currentValue: LibraryController.filterOrientation
                    onSelected: (v) => LibraryController.setFilterOrientation(String(v))
                }

                Rectangle { implicitWidth: 1; implicitHeight: 16; color: Theme.borderSubtle }

                MOptionChipsRow {
                    chipStyle: true; chipHeight: 26; chipPaddingX: 7; spacing: 2
                    model: [{ px: 3840, label: "4K+" }, { px: 2048, label: "2K+" }, { px: 1280, label: "HD+" }]
                    currentValue: LibraryController.filterMinWidth
                    onSelected: (v) => LibraryController.setFilterMinWidth(Number(v))
                }

                Rectangle { implicitWidth: 1; implicitHeight: 16; color: Theme.borderSubtle }

                MOptionChipsRow {
                    chipStyle: true; multiSelect: true; chipHeight: 26; chipPaddingX: 7; spacing: 2
                    model: [{ id: "hdr", label: "高动态 HDR" }, { id: "cmyk", label: "CMYK" }, { id: "stack", label: "收拢叠放" }]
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
                    chipStyle: true; chipHeight: 26; chipPaddingX: 7; spacing: 2
                    model: [1, 2, 3, 4, 5]
                    labelSuffix: "★+"
                    currentValue: LibraryController.minRating
                    onSelected: (v) => { const n = Number(v); LibraryController.setMinRating(LibraryController.minRating === n ? 0 : n) }
                }

                MButton {
                    visible: LibraryController.activeFacetCount > 0
                    text: "重置 (" + LibraryController.activeFacetCount + ")"
                    compact: true; pill: true; variant: "ghost"
                    onClicked: LibraryController.clearVisualFacets()
                }
            }
        }

        MIconButton {
            Layout.alignment: Qt.AlignVCenter
            iconName: "close"
            iconSize: 12
            buttonSize: 24
            circular: true
            tooltipText: "收起筛选条 (F)"
            onClicked: AppShellController.filterBarOpen = false
        }
    }
}
