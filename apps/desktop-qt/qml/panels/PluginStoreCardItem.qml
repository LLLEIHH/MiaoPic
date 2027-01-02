pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

/// 插件商店条目卡片（与 PluginCardItem 共享 Atelier / Monolith Glass 视觉语言，
/// 支持列表/网格双视图、版本升级对比、敏感权限内联确认与实时下载校验进度）。
Rectangle {
    id: sCard

    property var storeData: ({})
    property bool compactGrid: false
    property bool detailsExpanded: false
    property bool managedState: false
    property bool confirmInstallOpen: false

    signal detailsToggled(string pluginId, bool expanded)

    readonly property string pid: String(storeData.id || "")
    readonly property string pName: String(storeData.name || pid)
    readonly property string pVersion: String(storeData.version || "1.0.0")
    readonly property string pInstalledVersion: storeData.installedVersion ? String(storeData.installedVersion) : ""
    readonly property string pAuthor: {
        const raw = storeData.author ? String(storeData.author).trim() : ""
        return raw.length > 0 ? raw : (sCard.pOfficial ? "MiaoPic 官方" : "社区插件")
    }
    readonly property bool pOfficial: storeData.official === true
    readonly property string pSummary: String(storeData.summary || storeData.description || "")
    readonly property string pDescription: String(storeData.description || storeData.summary || "")
    readonly property string pChangelog: String(storeData.changelog || "")
    readonly property string pLicense: String(storeData.license || "")
    readonly property string pMinAppVersion: String(storeData.minAppVersion || "")
    readonly property string pHomepage: String(storeData.homepage || storeData.repository || "")
    readonly property string pSha256: String(storeData.packageSha256 || "")
    readonly property real pSizeBytes: Number(storeData.packageSize || 0)
    readonly property string pRuntimeLabel: ({ python: "Python", node: "Node.js", "native-library": "原生引擎" })[String(storeData.runtime || "")] || "Native"
    readonly property var pPerms: storeData.permissions ? storeData.permissions : []
    readonly property var pHighRiskPerms: storeData.highRiskPerms ? storeData.highRiskPerms : []
    readonly property bool pHasHighRisk: storeData.hasHighRiskPerms === true && pHighRiskPerms.length > 0
    readonly property var pTags: storeData.tags ? storeData.tags : []

    readonly property string installState: String(storeData.installState || "not_installed")
    readonly property bool isInstalled: installState === "installed"
    readonly property bool isUpdate: installState === "update_available"
    readonly property bool isBuiltin: installState === "official_builtin"
    readonly property bool isIncompatible: installState === "incompatible"
    readonly property string incompatReason: String(storeData.incompatibilityReason || "")

    readonly property bool isThisBusy: PluginStoreController.busy && PluginStoreController.activePluginId === sCard.pid
    readonly property string busyStage: sCard.isThisBusy ? PluginStoreController.activeStage : ""
    readonly property bool isBusyOther: PluginStoreController.busy && !sCard.isThisBusy

    readonly property color cardAccent: sCard.isIncompatible ? Theme.statusBusy : Theme.accent
    readonly property color cardAccentText: sCard.isIncompatible ? Theme.statusBusy : Theme.accentText
    readonly property color cardAccentSoft: sCard.isIncompatible ? Theme.statusBusySoft : Theme.accentSoft
    readonly property color cardAccentRing: sCard.isIncompatible ? Theme.statusBusyRing : Theme.accentRing

    readonly property string cardIconName: {
        const declared = String(storeData.icon || "").trim()
        const allowed = ["import", "export", "package", "puzzle", "smart", "code", "search",
                         "cpu", "globe", "download", "zap", "layers", "palette", "sync", "tag",
                         "video", "play"]
        if (declared.length > 0 && allowed.indexOf(declared) >= 0) return declared
        const cat = String(storeData.category || "").toLowerCase()
        if (cat === "media" || sCard.pid.indexOf("video") >= 0) return "video"
        if (cat === "import-export" || sCard.pid.indexOf("convert") >= 0) return "import"
        if (cat === "ai" || cat === "metadata" || sCard.pid.indexOf("exif") >= 0 || sCard.pid.indexOf("ai") >= 0) return "smart"
        const rt = String(storeData.runtime || "")
        if (rt === "native-library") return "cpu"
        if (rt === "python" || rt === "node") return "code"
        return "package"
    }

    readonly property string categoryLabel: {
        const cat = String(storeData.category || "").toLowerCase()
        if (cat === "media") return "媒体解码"
        if (cat === "import-export") return "导入迁移"
        if (cat === "ai" || cat === "metadata") return "元信息 / AI"
        if (cat === "workflow" || cat === "utility") return "效率工具"
        return sCard.pOfficial ? "官方精选" : sCard.pRuntimeLabel
    }

    function formatBytes(bytes: real): string {
        if (bytes >= 1024 * 1024) return (bytes / (1024 * 1024)).toFixed(1) + " MB"
        if (bytes >= 1024) return (bytes / 1024).toFixed(0) + " KB"
        if (bytes > 0) return String(Math.round(bytes)) + " B"
        return ""
    }

    function isHighRiskPerm(perm: string): bool {
        return perm === "library:write" || perm === "fs:write" || perm === "network" || perm === "clipboard"
    }

    function triggerInstallClick(): void {
        if (sCard.isThisBusy || sCard.isBusyOther || sCard.isIncompatible || sCard.isBuiltin) return
        if (sCard.pHasHighRisk) {
            sCard.confirmInstallOpen = !sCard.confirmInstallOpen
        } else {
            PluginStoreController.installPlugin(sCard.pid)
        }
    }

    readonly property string metaLineText: {
        const parts = [sCard.pAuthor, sCard.pRuntimeLabel]
        const sz = sCard.formatBytes(sCard.pSizeBytes)
        if (sz.length > 0) parts.push(sz)
        return parts.join(" · ")
    }

    readonly property string busyStatusText: {
        if (sCard.busyStage === "verifying") return "正在校验安装包…"
        if (sCard.busyStage === "installing") return "正在安装插件…"
        const dl = sCard.formatBytes(PluginStoreController.downloadedBytes)
        const tot = sCard.formatBytes(PluginStoreController.totalBytes)
        if (dl.length > 0 && tot.length > 0) return "正在下载 · " + dl + " / " + tot
        if (dl.length > 0) return "正在下载 · " + dl
        return "正在连接插件商店…"
    }

    onIsThisBusyChanged: {
        if (sCard.isThisBusy) sCard.confirmInstallOpen = false
    }

    Layout.fillWidth: true
    Layout.alignment: Qt.AlignTop
    implicitHeight: cardCol.implicitHeight + 32
    radius: Theme.radiusCard
    antialiasing: true
    color: cardHover.containsMouse ? Theme.bgCardHover : Theme.bgCard
    border.width: 1
    border.color: (sCard.detailsExpanded || sCard.isUpdate || sCard.isThisBusy || sCard.confirmInstallOpen)
        ? sCard.cardAccentRing
        : Theme.borderCard

    Behavior on color { ColorAnimation { duration: Theme.animFast } }
    Behavior on border.color { ColorAnimation { duration: Theme.animFast } }

    Rectangle {
        anchors.fill: parent
        anchors.margins: 1
        radius: Math.max(0, sCard.radius - 1)
        antialiasing: true
        visible: Theme.isDark && (sCard.isUpdate || sCard.isThisBusy || sCard.isInstalled)
        gradient: Gradient {
            orientation: Gradient.Horizontal
            GradientStop { position: 0.0; color: Qt.rgba(sCard.cardAccent.r, sCard.cardAccent.g, sCard.cardAccent.b, 0.08) }
            GradientStop { position: 0.38; color: Qt.rgba(sCard.cardAccent.r, sCard.cardAccent.g, sCard.cardAccent.b, 0.01) }
            GradientStop { position: 1.0; color: Qt.rgba(sCard.cardAccent.r, sCard.cardAccent.g, sCard.cardAccent.b, 0.04) }
        }
    }

    MouseArea {
        id: cardHover
        anchors.fill: parent
        hoverEnabled: true
        cursorShape: Qt.PointingHandCursor
        onClicked: {
            const next = !sCard.detailsExpanded
            if (!sCard.managedState) sCard.detailsExpanded = next
            sCard.detailsToggled(sCard.pid, next)
        }
    }

    ColumnLayout {
        id: cardCol
        anchors { left: parent.left; right: parent.right; top: parent.top; margins: 16 }
        spacing: 12

        // 主信息行
        RowLayout {
            Layout.fillWidth: true
            spacing: 12

            Rectangle {
                Layout.alignment: Qt.AlignVCenter
                implicitWidth: sCard.compactGrid ? 40 : 44
                implicitHeight: sCard.compactGrid ? 40 : 44
                radius: 10
                color: (sCard.isUpdate || sCard.isThisBusy || sCard.pOfficial || sCard.isIncompatible)
                    ? sCard.cardAccentSoft
                    : Theme.bgChip
                border.width: 0

                MIcon {
                    anchors.centerIn: parent
                    name: sCard.cardIconName
                    size: sCard.compactGrid ? 18 : 20
                    color: (sCard.isUpdate || sCard.isThisBusy || sCard.pOfficial || sCard.isIncompatible)
                        ? sCard.cardAccentText
                        : Theme.textSecondary
                }
            }

            ColumnLayout {
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                spacing: 5

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 6

                    MText {
                        Layout.fillWidth: true
                        text: sCard.pName
                        color: sCard.isIncompatible ? Theme.textSecondary : Theme.textPrimary
                        fontSize: Theme.fontSizeMd
                        fontWeight: Theme.weightEmphasis
                        elideRight: true
                    }

                    Rectangle {
                        visible: sCard.pOfficial
                        implicitWidth: offLbl.implicitWidth + 10
                        implicitHeight: 18
                        radius: 9
                        color: Theme.accentSoft
                        MText {
                            id: offLbl
                            anchors.centerIn: parent
                            text: "官方"
                            color: Theme.accentText
                            fontSize: Theme.fontSize2xs
                            fontWeight: Theme.weightEmphasis
                        }
                    }
                }

                MText {
                    Layout.fillWidth: true
                    text: sCard.metaLineText
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    elideRight: true
                }

                RowLayout {
                    Layout.fillWidth: true
                    Layout.topMargin: 2
                    spacing: 6

                    Rectangle {
                        implicitWidth: verTxt.implicitWidth + 12
                        implicitHeight: 20
                        radius: Math.round(implicitHeight * 0.5)
                        color: (sCard.isUpdate || sCard.isThisBusy) ? Theme.accentSoft : Theme.bgChip
                        border.width: 0
                        MText {
                            id: verTxt
                            anchors.centerIn: parent
                            text: (sCard.isUpdate && sCard.pInstalledVersion.length > 0)
                                ? ("v" + sCard.pInstalledVersion + " → v" + sCard.pVersion)
                                : ("v" + sCard.pVersion)
                            color: (sCard.isUpdate || sCard.isThisBusy) ? Theme.accentText : Theme.textMuted
                            fontSize: Theme.fontSize2xs
                            fontFamily: Theme.fontMono
                            tabularNums: true
                        }
                    }

                    MText {
                        visible: !sCard.compactGrid && sCard.pSummary.length > 0
                        Layout.fillWidth: true
                        text: sCard.pSummary
                        color: Theme.textSecondary
                        fontSize: Theme.fontSizeXs
                        elideRight: true
                    }
                }
            }

            // 右侧操作与展开箭头列
            ColumnLayout {
                Layout.alignment: Qt.AlignVCenter
                spacing: 6

                RowLayout {
                    Layout.alignment: Qt.AlignRight
                    spacing: 8

                    MButton {
                        visible: sCard.isThisBusy && sCard.busyStage === "downloading"
                        text: "取消"
                        compact: true
                        variant: "danger"
                        onClicked: PluginStoreController.cancelDownload()
                    }

                    Rectangle {
                        visible: sCard.isThisBusy && sCard.busyStage !== "downloading"
                        implicitWidth: stageTxt.implicitWidth + 14
                        implicitHeight: 22
                        radius: 11
                        color: Theme.accentSoft
                        MText {
                            id: stageTxt
                            anchors.centerIn: parent
                            text: sCard.busyStage === "installing" ? "安装中" : "校验中"
                            color: Theme.accentText
                            fontSize: Theme.fontSizeXs
                            fontWeight: Theme.weightEmphasis
                        }
                    }

                    MButton {
                        visible: !sCard.isThisBusy && (sCard.installState === "not_installed" || sCard.isUpdate)
                        text: sCard.isUpdate ? "更新" : "安装"
                        compact: true
                        variant: "primary"
                        enabled: !sCard.isBusyOther
                        onClicked: sCard.triggerInstallClick()
                    }

                    Rectangle {
                        visible: !sCard.isThisBusy && (sCard.isInstalled || sCard.isBuiltin || sCard.isIncompatible)
                        implicitWidth: statePillTxt.implicitWidth + 14
                        implicitHeight: 22
                        radius: 11
                        color: sCard.isIncompatible ? Theme.statusBusySoft : Theme.bgChip
                        border.width: 0
                        MText {
                            id: statePillTxt
                            anchors.centerIn: parent
                            text: sCard.isIncompatible
                                ? "不兼容"
                                : (sCard.isBuiltin ? "官方内置" : "已安装")
                            color: sCard.isIncompatible ? Theme.statusBusy : Theme.textMuted
                            fontSize: Theme.fontSizeXs
                            fontWeight: Theme.weightEmphasis
                        }
                    }
                }

                RowLayout {
                    Layout.alignment: Qt.AlignRight
                    spacing: 4
                    MText {
                        Layout.alignment: Qt.AlignVCenter
                        text: sCard.categoryLabel
                        color: Theme.textMuted
                        fontSize: Theme.fontSizeXs
                    }
                    MIcon {
                        Layout.alignment: Qt.AlignVCenter
                        name: "chevron-down"
                        size: 12
                        color: Theme.textMuted
                        rotation: sCard.detailsExpanded ? 180 : 0
                        Behavior on rotation { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }
                    }
                }
            }
        }

        // 下载 / 校验 / 安装实时进度条
        ColumnLayout {
            Layout.fillWidth: true
            visible: sCard.isThisBusy
            spacing: 5

            RowLayout {
                Layout.fillWidth: true
                spacing: 8
                MText {
                    Layout.fillWidth: true
                    text: sCard.busyStatusText
                    color: Theme.textSecondary
                    fontSize: Theme.fontSizeXs
                    elideRight: true
                }
                MText {
                    visible: PluginStoreController.downloadProgress >= 0
                    text: Math.round(PluginStoreController.downloadProgress * 100) + "%"
                    color: Theme.accentText
                    fontSize: Theme.fontSizeXs
                    fontFamily: Theme.fontMono
                    tabularNums: true
                }
            }

            Rectangle {
                Layout.fillWidth: true
                implicitHeight: 4
                radius: 2
                color: Theme.bgTrack
                clip: true
                Rectangle {
                    anchors { left: parent.left; top: parent.top; bottom: parent.bottom }
                    width: PluginStoreController.downloadProgress >= 0
                        ? parent.width * Math.min(1.0, Math.max(0.04, PluginStoreController.downloadProgress))
                        : parent.width * 0.25
                    radius: 2
                    color: Theme.accent
                    Behavior on width { NumberAnimation { duration: Theme.animInstant; easing.type: Easing.OutCubic } }
                }
            }
        }

        // 敏感权限内联确认条（安装/更新前展示，后端会二次核验下载包真实 manifest 权限一致性）
        Rectangle {
            Layout.fillWidth: true
            visible: sCard.confirmInstallOpen && !sCard.isThisBusy
            implicitHeight: confirmCol.implicitHeight + 16
            radius: Theme.radiusSm
            color: Theme.statusBusySoft
            border.width: 1
            border.color: Theme.statusBusyRing

            ColumnLayout {
                id: confirmCol
                anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; leftMargin: 12; rightMargin: 12 }
                spacing: 8

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 8

                    MText {
                        Layout.fillWidth: true
                        text: (sCard.isUpdate ? "更新" : "安装") + "「" + sCard.pName + "」前请确认以下敏感权限："
                        color: Theme.textPrimary
                        fontSize: Theme.fontSizeXs
                        fontWeight: Theme.weightEmphasis
                        wrap: true
                    }
                    MButton {
                        text: "取消"
                        compact: true
                        variant: "ghost"
                        onClicked: sCard.confirmInstallOpen = false
                    }
                    MButton {
                        text: sCard.isUpdate ? "确认更新" : "确认安装"
                        compact: true
                        variant: "primary"
                        enabled: !PluginStoreController.busy
                        onClicked: {
                            sCard.confirmInstallOpen = false
                            PluginStoreController.installPlugin(sCard.pid)
                        }
                    }
                }

                Flow {
                    Layout.fillWidth: true
                    spacing: 4
                    Repeater {
                        model: sCard.pHighRiskPerms
                        delegate: Rectangle {
                            id: riskChip
                            required property string modelData
                            implicitWidth: riskTxt.implicitWidth + 12
                            implicitHeight: 20
                            radius: 10
                            color: Theme.isDark ? "#28F59E0B" : "#30D97706"
                            MText {
                                id: riskTxt
                                anchors.centerIn: parent
                                text: riskChip.modelData
                                color: Theme.statusBusy
                                fontSize: Theme.fontSize2xs
                                fontFamily: Theme.fontMono
                            }
                        }
                    }
                }
            }
        }

        // 展开后的插件详情抽屉
        ColumnLayout {
            Layout.fillWidth: true
            visible: sCard.detailsExpanded
            spacing: 10

            Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderDivider }

            MText {
                Layout.fillWidth: true
                visible: sCard.pDescription.length > 0
                text: sCard.pDescription
                color: Theme.textBody
                fontSize: Theme.fontSizeXs
                wrap: true
            }

            MText {
                Layout.fillWidth: true
                visible: sCard.isIncompatible && sCard.incompatReason.length > 0
                text: "不兼容原因：" + sCard.incompatReason
                color: Theme.statusBusy
                fontSize: Theme.fontSizeXs
                wrap: true
            }

            MText {
                Layout.fillWidth: true
                visible: sCard.pChangelog.length > 0
                text: "更新说明：" + sCard.pChangelog
                color: Theme.textSecondary
                fontSize: Theme.fontSizeXs
                wrap: true
            }

            MText {
                Layout.fillWidth: true
                text: {
                    const segs = ["ID: " + sCard.pid]
                    if (sCard.pMinAppVersion.length > 0) segs.push("需 MiaoPic " + sCard.pMinAppVersion)
                    if (sCard.pLicense.length > 0) segs.push(sCard.pLicense)
                    if (sCard.pSha256.length >= 12) segs.push("SHA-256: " + sCard.pSha256.slice(0, 12) + "…")
                    return segs.join(" · ")
                }
                color: Theme.textMuted
                fontSize: Theme.fontSize2xs
                fontFamily: Theme.fontMono
                wrap: true
            }

            RowLayout {
                Layout.fillWidth: true
                visible: sCard.pPerms.length > 0
                spacing: 6
                MText { text: "所需权限"; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
                Flow {
                    Layout.fillWidth: true
                    spacing: 4
                    Repeater {
                        model: sCard.pPerms
                        delegate: Rectangle {
                            id: storePermItem
                            required property string modelData
                            readonly property bool risky: sCard.isHighRiskPerm(storePermItem.modelData)
                            implicitWidth: storePermTxt.implicitWidth + 12
                            implicitHeight: 20
                            radius: 10
                            color: storePermItem.risky ? Theme.statusBusySoft : Theme.bgChip
                            border.width: 0
                            MText {
                                id: storePermTxt
                                anchors.centerIn: parent
                                text: storePermItem.modelData
                                color: storePermItem.risky ? Theme.statusBusy : Theme.textSecondary
                                fontSize: Theme.fontSize2xs
                                fontFamily: Theme.fontMono
                            }
                        }
                    }
                }
            }

            Flow {
                Layout.fillWidth: true
                spacing: 6

                MButton {
                    visible: sCard.isInstalled && !sCard.isThisBusy
                    text: "重新安装"
                    compact: true
                    variant: "ghost"
                    enabled: !sCard.isBusyOther
                    onClicked: sCard.triggerInstallClick()
                }
                MButton {
                    visible: sCard.pHomepage.length > 0
                    text: "查看主页"
                    compact: true
                    variant: "ghost"
                    onClicked: PluginStoreController.openExternalUrl(sCard.pHomepage)
                }
            }
        }
    }
}
