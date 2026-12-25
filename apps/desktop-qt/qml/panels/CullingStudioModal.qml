// CullingStudioModal.qml — E3: 近似废片聚类与纯本地拉普拉斯清晰度选优工作室（安全处置，绝不自动删原文件）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import MiaoPic

MModal {
    id: cullModal

    title: "近似废片选优工作室"
    dialogWidth: 840
    open: AiMcpController.cullingModalOpen

    property real similarityThreshold: 0.92
    property int maxHamming: 10
    property bool includePhashFallback: true

    function rescan(): void {
        AiMcpController.scanCullingClusters(
            cullModal.similarityThreshold,
            cullModal.maxHamming,
            cullModal.includePhashFallback
        )
    }

    function collectIds(items: var, excludeAssetId: string): var {
        const out = []
        if (!Array.isArray(items)) return out
        for (let i = 0; i < items.length; ++i) {
            const aid = String(items[i].assetId || "")
            if (aid.length > 0 && aid !== excludeAssetId) out.push(aid)
        }
        return out
    }

    onClosed: AiMcpController.setCullingModalOpen(false)

    // 顶栏：相似度阈值 + pHash 补充开关 + 重新扫描
    RowLayout {
        Layout.fillWidth: true
        spacing: 8

        MText { text: "视觉相似度:"; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
        MOptionChipsRow {
            spacing: 4
            model: [
                { id: 0.88, label: "≥0.88" },
                { id: 0.92, label: "≥0.92" },
                { id: 0.95, label: "≥0.95" },
                { id: 0.97, label: "≥0.97" }
            ]
            currentValue: cullModal.similarityThreshold
            onSelected: (v) => { cullModal.similarityThreshold = Number(v); cullModal.rescan() }
        }

        MToggleSwitch {
            compact: true
            label: "pHash 兜底"
            checked: cullModal.includePhashFallback
            onToggled: (next) => { cullModal.includePhashFallback = next; cullModal.rescan() }
        }

        Item { Layout.fillWidth: true }

        MButton {
            text: AiMcpController.cullingScanning ? "扫描计算清晰度中..." : "重新扫描"
            compact: true
            variant: "primary"
            enabled: !AiMcpController.cullingScanning && LibraryController.libraryOpen
            onClicked: cullModal.rescan()
        }
    }

    // 统计与安全承诺横幅
    Rectangle {
        Layout.fillWidth: true
        implicitHeight: 42
        radius: Theme.radiusSm
        color: Theme.bgSurfaceSubtle
        border.width: 0

        RowLayout {
            anchors { fill: parent; leftMargin: 12; rightMargin: 12 }
            spacing: 8

            Rectangle {
                implicitWidth: 7; implicitHeight: 7; radius: 3.5
                color: AiMcpController.cullingScanning ? Theme.statusBusy
                    : (AiMcpController.cullingClusters.length > 0 ? Theme.accent : Theme.statusOk)
            }

            MText {
                Layout.fillWidth: true
                text: AiMcpController.cullingScanning
                    ? "正在执行视觉向量聚类与本地拉普拉斯清晰度评估（零 Token 消耗）..."
                    : ("已扫 " + Number(AiMcpController.cullingReport.totalScannedAssets || 0) + " 项（视觉索引 "
                        + Number(AiMcpController.cullingReport.visualIndexedCount || 0) + " 项）· 发现 "
                        + AiMcpController.cullingClusters.length + " 组相似簇 · 次选变体 "
                        + Number(AiMcpController.cullingReport.redundantCount || 0) + " 项 · 所有操作绝不自动删原文件")
                color: Theme.textEmphasis
                fontSize: Theme.fontSizeXs
                elideRight: true
            }
        }
    }

    // 空状态
    Rectangle {
        Layout.fillWidth: true
        Layout.preferredHeight: 160
        visible: !AiMcpController.cullingScanning && AiMcpController.cullingClusters.length === 0
        radius: Theme.radiusCard
        color: Theme.bgSurfaceSubtle
        border.width: 1
        border.color: Theme.borderSubtle

        ColumnLayout {
            anchors.centerIn: parent
            width: parent.width - 40
            spacing: 6
            MText {
                Layout.fillWidth: true
                horizontalAlignment: Text.AlignHCenter
                text: "未发现满足当前阈值的近似废片抽卡簇"
                color: Theme.textPrimary
                fontSize: Theme.fontSizeSm
                fontWeight: Theme.weightEmphasis
                wrap: true
            }
            MText {
                Layout.fillWidth: true
                horizontalAlignment: Text.AlignHCenter
                text: "可适当调低相似度阈值，或先在「设置 → 本地离线 AI」中建立视觉向量索引"
                color: Theme.textMuted
                fontSize: Theme.fontSizeXs
                wrap: true
            }
        }
    }

    // 近似废片簇列表
    ListView {
        id: clusterList
        visible: AiMcpController.cullingClusters.length > 0
        Layout.fillWidth: true
        Layout.preferredHeight: 410
        spacing: 10
        clip: true
        boundsBehavior: Flickable.StopAtBounds
        ScrollBar.vertical: MScrollBar {}
        model: cullModal.open ? AiMcpController.cullingClusters : []

        delegate: Rectangle {
            id: clusterCard
            required property int index
            required property var modelData
            readonly property var itemsArr: Array.isArray(clusterCard.modelData.items) ? clusterCard.modelData.items : []
            readonly property string keeperId: String(clusterCard.modelData.recommendedAssetId || "")

            width: Math.max(0, clusterList.width - 10)
            height: cCol.implicitHeight + 16
            radius: Theme.radiusCard
            color: Theme.bgCard
            border.width: 1
            border.color: Theme.borderCard

            ColumnLayout {
                id: cCol
                anchors { left: parent.left; right: parent.right; top: parent.top; margins: 8 }
                spacing: 8

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 6

                    MPill { label: "簇 #" + (clusterCard.index + 1); active: true; interactive: false; tabularNums: true }
                    MText {
                        Layout.fillWidth: true
                        text: clusterCard.itemsArr.length + " 张 · 相似度 "
                            + Math.round(Number(clusterCard.modelData.avgSimilarity || 0) * 100) + "% · "
                            + String(clusterCard.modelData.signal || "visual")
                        color: Theme.textSecondary
                        fontSize: Theme.fontSizeXs
                        tabularNums: true
                    }

                    MButton {
                        text: "设为 Stack 封面并收拢"
                        compact: true
                        variant: "primary"
                        enabled: !LibraryController.readOnly && clusterCard.itemsArr.length >= 2
                        onClicked: {
                            const allIds = cullModal.collectIds(clusterCard.itemsArr, "")
                            AiMcpController.applyCullingStackCover(
                                allIds,
                                clusterCard.keeperId,
                                "选优抽卡叠 #" + (clusterCard.index + 1)
                            )
                        }
                    }

                    MButton {
                        text: "次选打标 AI-待清理"
                        compact: true
                        enabled: !LibraryController.readOnly && clusterCard.itemsArr.length >= 2
                        onClicked: {
                            const nonKeepers = cullModal.collectIds(clusterCard.itemsArr, clusterCard.keeperId)
                            if (nonKeepers.length > 0) {
                                AiMcpController.applyCullingTagCleanup(nonKeepers, "AI-待清理", "")
                            }
                        }
                    }
                }

                Flow {
                    Layout.fillWidth: true
                    spacing: 8

                    Repeater {
                        model: clusterCard.itemsArr
                        delegate: Rectangle {
                            id: tile
                            required property var modelData
                            readonly property bool keep: tile.modelData.recommendedKeep === true

                            width: 184; height: 174; radius: Theme.radiusSm; clip: true
                            color: Theme.bgInput
                            border.width: tile.keep ? 2 : 1
                            border.color: tile.keep ? Theme.statusOk : Theme.borderSubtle

                            ColumnLayout {
                                anchors { fill: parent; margins: 6 }
                                spacing: 4

                                Item {
                                    Layout.fillWidth: true
                                    Layout.preferredHeight: 96

                                    Image {
                                        anchors.fill: parent
                                        asynchronous: true; cache: false; smooth: true; mipmap: false
                                        fillMode: Image.PreserveAspectFit
                                        sourceSize: Qt.size(360, 200)
                                        source: {
                                            if (!cullModal.open) return ""
                                            const aid = String(tile.modelData.assetId || "")
                                            return aid.length > 0 ? ("image://miaopic-thumb/asset/" + aid + "?edge=384&prio=med") : ""
                                        }
                                    }

                                    Rectangle {
                                        visible: tile.keep
                                        anchors { top: parent.top; left: parent.left }
                                        width: keepTxt.implicitWidth + 10; height: 20; radius: Theme.radiusXs
                                        color: Theme.statusOk
                                        MText {
                                            id: keepTxt; anchors.centerIn: parent; text: "推荐保留"
                                            color: Theme.textOnStatusOk; fontSize: Theme.fontSize2xs; fontWeight: Theme.weightEmphasis
                                        }
                                    }

                                    Rectangle {
                                        anchors { top: parent.top; right: parent.right }
                                        width: sharpTxt.implicitWidth + 10; height: 20; radius: Theme.radiusXs
                                        color: Theme.glassBadge
                                        border.width: 1; border.color: Theme.borderSubtle
                                        MText {
                                            id: sharpTxt; anchors.centerIn: parent
                                            text: "锐度 " + Number(tile.modelData.sharpnessScore || 0).toFixed(1)
                                            color: Theme.textPrimary; fontFamily: Theme.fontMono; tabularNums: true; fontSize: Theme.fontSize2xs
                                        }
                                    }
                                }

                                MText {
                                    Layout.fillWidth: true
                                    text: String(tile.modelData.fileName || "")
                                    color: Theme.textEmphasis
                                    fontSize: Theme.fontSizeXs
                                    elideRight: true
                                }
                                MText {
                                    Layout.fillWidth: true
                                    text: Number(tile.modelData.width || 0) + "×" + Number(tile.modelData.height || 0)
                                        + " · 综合分 " + Number(tile.modelData.qualityRankScore || 0).toFixed(1)
                                    color: Theme.textMuted
                                    fontSize: Theme.fontSizeXs
                                    elideRight: true
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
