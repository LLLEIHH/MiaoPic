// LibraryInsightsModal.qml — MiaoPic v3 素材库健康度、存储分布与创作资产洞察仪表盘
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

MModal {
    id: insModal

    title: "素材库存储与健康洞察仪表盘"
    dialogWidth: 680

    signal jumpToSection(string section)
    signal openDuplicateStudio()

    readonly property var d: StudioController.insights || ({})

    function openInsights(): void { insModal.open = true; StudioController.loadInsights() }
    Component.onCompleted: if (insModal.open) StudioController.loadInsights()

    component DistBarColumn: ColumnLayout {
        id: distCol
        property string heading: ""
        property var entries: []
        property int labelWidth: 42
        property color barColor: Theme.accent

        Layout.fillWidth: true
        Layout.alignment: Qt.AlignTop
        spacing: 6

        MText {
            text: distCol.heading
            color: Theme.textEmphasis
            fontSize: Theme.fontSizeXs
            fontWeight: Theme.weightEmphasis
        }

        Repeater {
            model: distCol.entries ? distCol.entries : []
            delegate: RowLayout {
                id: distRow
                required property var modelData
                readonly property real ratio: Math.max(0.03, Math.min(1.0,
                    Number(distRow.modelData.count || 0) / Math.max(1, Number(insModal.d.totalAssets || 1))))
                Layout.fillWidth: true
                spacing: 6

                MText {
                    Layout.preferredWidth: distCol.labelWidth
                    text: String(distRow.modelData.label)
                    color: Theme.textBody; fontSize: Theme.fontSizeXs
                }
                Rectangle {
                    Layout.fillWidth: true; implicitHeight: 8; radius: 4; color: Theme.bgChip
                    Rectangle {
                        anchors { left: parent.left; top: parent.top; bottom: parent.bottom }
                        width: Math.max(4, parent.width * distRow.ratio); radius: 4
                        color: distCol.barColor
                        Behavior on width { NumberAnimation { duration: Theme.animNormal; easing.type: Easing.OutCubic } }
                    }
                }
                MText {
                    Layout.preferredWidth: 42; horizontalAlignment: Qt.AlignRight
                    text: String(distRow.modelData.count)
                    color: Theme.textSecondary; fontSize: Theme.fontSizeXs
                }
            }
        }
    }

    // 1. 顶部 4 枚核心指标卡片
    GridLayout {
        Layout.fillWidth: true
        columns: 4; columnSpacing: 8; rowSpacing: 8

        Repeater {
            model: [
                { k: "素材总数", v: String(insModal.d.totalAssets || 0), sub: String(insModal.d.totalBytesText || "0 B") },
                { k: "高动态 / 印刷色彩", v: String(insModal.d.hdrCount || 0) + " / " + String(insModal.d.cmykCount || 0), sub: "专业广色域资产" },
                { k: "五星精选", v: String(insModal.d.fiveStarCount || 0), sub: "已评星 " + String(insModal.d.ratedCount || 0) + " 项" },
                { k: "白板 / 批注", v: String(insModal.d.totalBoards || 0) + " / " + String(insModal.d.totalAnnotations || 0), sub: "灵感白板与图钉" }
            ]
            delegate: Rectangle {
                id: kpiCard
                required property var modelData
                Layout.fillWidth: true; implicitHeight: 70; radius: Theme.radiusCard
                color: Theme.bgSurfaceSubtle; border.width: 1; border.color: Theme.borderSubtle

                Rectangle {
                    anchors { left: parent.left; right: parent.right; top: parent.top; leftMargin: Theme.radiusCard; rightMargin: Theme.radiusCard; topMargin: 1 }
                    height: 1; color: Theme.highlightTop; opacity: Theme.isDark ? 0.2 : 0.65
                }

                Column {
                    anchors { fill: parent; margins: 10 }
                    spacing: 3
                    MText { text: String(kpiCard.modelData.k); color: Theme.textMuted; fontSize: Theme.fontSizeXs }
                    MText { text: String(kpiCard.modelData.v); color: Theme.textPrimary; fontSize: Theme.fontSizeLg; fontWeight: Theme.weightEmphasis }
                    MText { text: String(kpiCard.modelData.sub); color: Theme.textSecondary; fontSize: Theme.fontSizeXs }
                }
            }
        }
    }

    // 2. 素材库健康度一键整理入口
    RowLayout {
        Layout.fillWidth: true
        spacing: 8

        MButton {
            Layout.fillWidth: true; compact: true
            text: "未分类 " + String(insModal.d.orphanCount || 0) + " 项 → 去整理"
            onClicked: { insModal.jumpToSection("orphans"); insModal.closed() }
        }
        MButton {
            Layout.fillWidth: true; compact: true
            text: "未打标 " + String(insModal.d.untaggedCount || 0) + " 项 → 去打标"
            onClicked: { insModal.jumpToSection("untagged"); insModal.closed() }
        }
        MButton {
            Layout.fillWidth: true; compact: true
            text: "重复副本 " + String(insModal.d.duplicateExtraCount || 0) + " 项 ("
                + String(insModal.d.duplicateReclaimableText || "0 B") + ")"
            variant: Number(insModal.d.duplicateExtraCount || 0) > 0 ? "primary" : "default"
            onClicked: { insModal.openDuplicateStudio(); insModal.closed() }
        }
    }

    Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }

    // 3. 左右双栏分布条形图：格式分布 + 分辨率分层
    RowLayout {
        Layout.fillWidth: true
        spacing: 12

        DistBarColumn { heading: "格式分布"; entries: insModal.d.formats; labelWidth: 42; barColor: Theme.accent }
        DistBarColumn { heading: "分辨率分层"; entries: insModal.d.resolutions; labelWidth: 56; barColor: Theme.statusOk }
    }

    RowLayout {
        Layout.fillWidth: true
        Layout.topMargin: 4
        MText {
            Layout.fillWidth: true
            text: "文件夹 " + String(insModal.d.totalFolders || 0)
                + " · 标签 " + String(insModal.d.totalTags || 0)
                + " · 智能集合 " + String(insModal.d.totalSmartFolders || 0)
                + " · 回收站 " + String(insModal.d.trashedCount || 0)
            color: Theme.textMuted; fontSize: Theme.fontSizeXs
        }
        MButton { text: "刷新"; compact: true; variant: "ghost"; onClicked: StudioController.loadInsights() }
        MButton { text: "完成"; compact: true; variant: "primary"; onClicked: insModal.closed() }
    }
}
