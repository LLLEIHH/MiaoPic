pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Rectangle {
    id: barRoot

    visible: ImportController.barVisible
    implicitWidth: 360
    implicitHeight: barCol.implicitHeight + 18
    radius: Theme.radiusMd
    color: Theme.bgChrome
    border.width: 1
    border.color: ImportController.importStatus === "failed"
        ? Theme.statusError
        : (ImportController.importStatus === "completed" ? Theme.statusOk : Theme.borderStrong)

    ColumnLayout {
        id: barCol
        anchors.fill: parent
        anchors.margins: 10
        spacing: 6

        RowLayout {
            Layout.fillWidth: true
            spacing: 8

            MText {
                Layout.fillWidth: true
                text: {
                    if (ImportController.importing) {
                        return ImportController.totalCount > 0
                            ? ("导入中 " + ImportController.doneCount + " / " + ImportController.totalCount)
                            : "正在准备导入..."
                    }
                    if (ImportController.importStatus === "cancelled") return "已取消（已导入项已保留）"
                    if (ImportController.importStatus === "failed") return "导入失败"
                    return "导入完成"
                }
                color: Theme.textEmphasis
                fontSize: Theme.fontSizeMd
                fontWeight: Theme.weightEmphasis
                elideRight: true
            }

            MButton {
                visible: ImportController.importing
                text: "取消"
                compact: true
                variant: "danger"
                onClicked: ImportController.cancelImport()
            }

            MIconButton {
                visible: !ImportController.importing
                iconText: "✕"
                tooltipText: "关闭进度条"
                buttonSize: 22
                onClicked: ImportController.dismissBar()
            }
        }

        // 100ms 节流确定性进度轨
        Rectangle {
            Layout.fillWidth: true
            implicitHeight: 5
            radius: 3
            color: Theme.bgElevated
            clip: true

            Rectangle {
                anchors.left: parent.left
                anchors.top: parent.top
                anchors.bottom: parent.bottom
                width: ImportController.totalCount > 0
                    ? parent.width * ImportController.progressRatio
                    : (ImportController.importing ? parent.width * 0.25 : parent.width)
                radius: 3
                color: {
                    if (ImportController.importStatus === "failed") return Theme.statusError
                    if (ImportController.importStatus === "cancelled") return Theme.statusBusy
                    if (ImportController.importStatus === "completed") return Theme.statusOk
                    return Theme.accent
                }

                Behavior on width {
                    NumberAnimation { duration: 90; easing.type: Easing.OutCubic }
                }
            }
        }

        MText {
            Layout.fillWidth: true
            text: ImportController.importing
                ? (ImportController.currentFile.length > 0 ? ImportController.currentFile : "处理中...")
                : ImportController.lastSummary
            color: Theme.textSecondary
            fontSize: Theme.fontSizeXs
            elideRight: true
        }

        MText {
            visible: ImportController.duplicateCount > 0 || ImportController.failedCount > 0
            Layout.fillWidth: true
            text: "重复跳过：" + ImportController.duplicateCount + " · 跳过/失败：" + ImportController.failedCount
            color: Theme.textMuted
            fontSize: Theme.fontSizeXs
            elideRight: true
        }
    }
}
