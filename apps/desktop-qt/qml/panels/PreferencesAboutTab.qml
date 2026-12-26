// PreferencesAboutTab.qml — 偏好设置：关于 MiaoPic（版本、GitHub 链接、GPL-3.0 开源协议与自动/手动版本更新）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: aboutTab
    spacing: 4

    readonly property string updateBadgeLabel: {
        const st = UpdateController.status
        if (st === "checking") return "正在检查…"
        if (st === "available") return "发现 v" + UpdateController.latestVersion
        if (st === "downloading") return "正在下载…"
        if (st === "downloaded") return "更新已就绪"
        if (st === "up_to_date") return "已是最新版本"
        if (st === "error") return "检查失败"
        return "GitHub Releases"
    }

    readonly property color updateBadgeDotColor: {
        const st = UpdateController.status
        if (st === "checking") return Theme.statusBusy
        if (st === "available" || st === "downloading") return Theme.accent
        if (st === "downloaded" || st === "up_to_date") return Theme.statusOk
        if (st === "error") return Theme.statusError
        return Theme.textMuted
    }

    // ═══════════════════════ 1. 品牌与版本摘要卡 ═══════════════════════
    Rectangle {
        Layout.fillWidth: true
        Layout.topMargin: 6
        Layout.bottomMargin: 8
        implicitHeight: heroRow.implicitHeight + 28
        radius: Theme.radiusCard
        antialiasing: true
        color: Theme.bgSurfaceSubtle
        border.width: 1
        border.color: Theme.borderSubtle

        RowLayout {
            id: heroRow
            anchors {
                left: parent.left
                right: parent.right
                verticalCenter: parent.verticalCenter
                leftMargin: 16
                rightMargin: 16
            }
            spacing: 14

            // 应用高分图标
            Rectangle {
                Layout.alignment: Qt.AlignVCenter
                implicitWidth: 52
                implicitHeight: 52
                radius: 13
                antialiasing: true
                color: Theme.bgCard
                border.width: 1
                border.color: Theme.borderSubtle

                Image {
                    anchors.centerIn: parent
                    width: 40
                    height: 40
                    source: "qrc:/qt/qml/MiaoPic/icons/app-icon-64.png"
                    sourceSize.width: 64
                    sourceSize.height: 64
                    smooth: true
                    mipmap: true
                }
            }

            // 软件名称、版本号与平台简介
            ColumnLayout {
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                spacing: 4

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 8

                    MText {
                        text: "MiaoPic"
                        color: Theme.textPrimary
                        fontSize: Theme.fontSizeXl
                        fontWeight: Theme.weightEmphasis
                    }

                    MPill {
                        objectName: "aboutVersionPill"
                        label: "v" + UpdateController.appVersion
                        monospace: true
                        active: true
                        interactive: false
                    }

                    Item { Layout.fillWidth: true }
                }

                MText {
                    Layout.fillWidth: true
                    text: "本地优先的视觉素材管理与自由白板工具"
                    color: Theme.textSecondary
                    fontSize: Theme.fontSizeXs
                    elideRight: true
                }

                MText {
                    Layout.fillWidth: true
                    text: UpdateController.platformSummary
                    color: Theme.textMuted
                    fontFamily: Theme.fontMono
                    fontSize: Theme.fontSize2xs
                    elideRight: true
                }
            }

            MButton {
                Layout.alignment: Qt.AlignVCenter
                text: "复制信息"
                variant: "ghost"
                compact: true
                pill: true
                onClicked: UpdateController.copyDiagnostics()
            }
        }
    }

    // ═══════════════════════ 2. 版本更新（GitHub Releases） ═══════════════════════
    MSettingsRow {
        title: "版本更新"
        description: "从 GitHub 获取最新发行版 · 上次检查：" + UpdateController.lastCheckedLabel

        RowLayout {
            spacing: 8

            MPill {
                label: aboutTab.updateBadgeLabel
                dotColor: aboutTab.updateBadgeDotColor
                active: UpdateController.updateAvailable || UpdateController.status === "downloaded"
                interactive: false
            }

            MButton {
                objectName: "checkUpdateButton"
                text: UpdateController.checking ? "检查中…" : "检查更新"
                variant: UpdateController.updateAvailable ? "default" : "primary"
                compact: true
                pill: true
                enabled: !UpdateController.checking && !UpdateController.downloading
                onClicked: UpdateController.checkForUpdates(true)
            }
        }

        footer: [
            ColumnLayout {
                Layout.fillWidth: true
                visible: UpdateController.updateAvailable
                    || UpdateController.status === "error"
                    || (UpdateController.status === "up_to_date" && !UpdateController.hasRelease)
                spacing: 8

                // 错误提示卡（网络不可达 / GitHub 限流 / 下载异常）
                Rectangle {
                    visible: UpdateController.status === "error" && UpdateController.errorMessage.length > 0
                    Layout.fillWidth: true
                    implicitHeight: errRow.implicitHeight + 18
                    radius: Theme.radiusSm
                    color: Theme.dangerSoft
                    border.width: 1
                    border.color: Theme.dangerRing

                    RowLayout {
                        id: errRow
                        anchors {
                            left: parent.left
                            right: parent.right
                            verticalCenter: parent.verticalCenter
                            leftMargin: 12
                            rightMargin: 10
                        }
                        spacing: 8

                        MText {
                            Layout.fillWidth: true
                            text: UpdateController.errorMessage
                            color: Theme.textPrimary
                            fontSize: Theme.fontSizeXs
                            wrap: true
                        }
                        MButton {
                            text: "前往 Releases"
                            variant: "ghost"
                            compact: true
                            pill: true
                            onClicked: UpdateController.openReleasesUrl()
                        }
                    }
                }

                // 仓库尚无 Release 时的温和说明
                Rectangle {
                    visible: UpdateController.status === "up_to_date" && !UpdateController.hasRelease
                    Layout.fillWidth: true
                    implicitHeight: noRelTxt.implicitHeight + 16
                    radius: Theme.radiusSm
                    color: Theme.bgSurfaceSubtle

                    MText {
                        id: noRelTxt
                        anchors {
                            left: parent.left
                            right: parent.right
                            verticalCenter: parent.verticalCenter
                            leftMargin: 12
                            rightMargin: 12
                        }
                        text: "GitHub 仓库当前尚未发布更高版本的发行包，您正在使用 v" + UpdateController.appVersion + "。"
                        color: Theme.textMuted
                        fontSize: Theme.fontSizeXs
                        wrap: true
                    }
                }

                // 发现新版本详情与手动下载/安装卡片
                Rectangle {
                    visible: UpdateController.updateAvailable
                    Layout.fillWidth: true
                    implicitHeight: relCol.implicitHeight + 24
                    radius: Theme.radiusCard
                    antialiasing: true
                    color: Theme.bgSurfaceSubtle
                    border.width: 1
                    border.color: Theme.accentRing

                    ColumnLayout {
                        id: relCol
                        anchors { left: parent.left; right: parent.right; top: parent.top; margins: 12 }
                        spacing: 10

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 8

                            MText {
                                Layout.fillWidth: true
                                text: UpdateController.releaseName.length > 0
                                    ? UpdateController.releaseName
                                    : ("MiaoPic v" + UpdateController.latestVersion)
                                color: Theme.textPrimary
                                fontSize: Theme.fontSizeSm
                                fontWeight: Theme.weightEmphasis
                                elideRight: true
                            }

                            MText {
                                visible: UpdateController.publishedAt.length > 0
                                text: UpdateController.publishedAt
                                color: Theme.textMuted
                                fontFamily: Theme.fontMono
                                fontSize: Theme.fontSize2xs
                                tabularNums: true
                            }

                            MPill {
                                visible: UpdateController.assetSizeText.length > 0
                                label: UpdateController.assetSizeText
                                monospace: true
                                interactive: false
                            }
                        }

                        // 更新日志预览区（超长可滚动）
                        Rectangle {
                            visible: UpdateController.releaseNotes.length > 0
                            Layout.fillWidth: true
                            implicitHeight: Math.min(132, notesText.implicitHeight + 16)
                            radius: Theme.radiusSm
                            color: Theme.bgCard
                            border.width: 1
                            border.color: Theme.borderSubtle
                            clip: true

                            Flickable {
                                anchors.fill: parent
                                anchors.margins: 8
                                contentWidth: width - (notesBar.visible ? 8 : 0)
                                contentHeight: notesText.implicitHeight
                                clip: true
                                boundsBehavior: Flickable.StopAtBounds
                                ScrollBar.vertical: MScrollBar { id: notesBar }

                                MText {
                                    id: notesText
                                    width: parent.width
                                    text: UpdateController.releaseNotes
                                    color: Theme.textSecondary
                                    fontSize: Theme.fontSizeXs
                                    wrap: true
                                }
                            }
                        }

                        // 下载进度条
                        ColumnLayout {
                            visible: UpdateController.downloading
                            Layout.fillWidth: true
                            spacing: 5

                            RowLayout {
                                Layout.fillWidth: true
                                MText {
                                    Layout.fillWidth: true
                                    text: UpdateController.assetName.length > 0
                                        ? ("正在下载 " + UpdateController.assetName)
                                        : "正在下载更新包…"
                                    color: Theme.textBody
                                    fontSize: Theme.fontSizeXs
                                    elideRight: true
                                }
                                MText {
                                    text: UpdateController.downloadProgressText
                                    color: Theme.accentText
                                    fontFamily: Theme.fontMono
                                    fontSize: Theme.fontSize2xs
                                    tabularNums: true
                                }
                            }

                            Rectangle {
                                Layout.fillWidth: true
                                implicitHeight: 6
                                radius: 3
                                color: Theme.bgTrack
                                clip: true

                                Rectangle {
                                    anchors { left: parent.left; top: parent.top; bottom: parent.bottom }
                                    radius: 3
                                    color: Theme.accent
                                    width: UpdateController.downloadProgress >= 0
                                        ? Math.max(6, Math.round(parent.width * UpdateController.downloadProgress))
                                        : Math.round(parent.width * 0.35)
                                    Behavior on width { NumberAnimation { duration: Theme.animMicro; easing.type: Easing.OutCubic } }
                                }
                            }
                        }

                        // 手动更新动作行
                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 8

                            MButton {
                                visible: UpdateController.status === "downloaded"
                                text: UpdateController.assetIsInstaller ? "立即安装并重启" : "打开更新包目录"
                                variant: "primary"
                                compact: true
                                pill: true
                                onClicked: UpdateController.installDownloadedUpdate()
                            }

                            MButton {
                                visible: !UpdateController.downloading && UpdateController.status !== "downloaded"
                                text: UpdateController.assetDownloadUrl.length > 0 ? "下载更新" : "前往 GitHub 下载"
                                variant: "primary"
                                compact: true
                                pill: true
                                onClicked: UpdateController.downloadUpdate()
                            }

                            MButton {
                                visible: UpdateController.downloading
                                text: "取消下载"
                                variant: "danger"
                                compact: true
                                pill: true
                                onClicked: UpdateController.cancelDownload()
                            }

                            MButton {
                                text: "打开发布页"
                                variant: "ghost"
                                compact: true
                                pill: true
                                onClicked: UpdateController.openReleasePage()
                            }

                            Item { Layout.fillWidth: true }
                        }
                    }
                }
            }
        ]
    }

    // ═══════════════════════ 3. 自动检查更新开关 ═══════════════════════
    MSettingsRow {
        title: "自动检查更新"
        description: "应用启动后在后台静默查询 GitHub 是否有新版本，仅发现新版本时提醒"

        MToggleSwitch {
            objectName: "autoCheckUpdateSwitch"
            checked: UpdateController.autoCheckEnabled
            onToggled: (next) => { UpdateController.autoCheckEnabled = next }
        }
    }

    // ═══════════════════════ 4. GitHub 项目与社区链接 ═══════════════════════
    MSettingsRow {
        title: "GitHub 开源仓库"
        description: UpdateController.repoUrl

        RowLayout {
            spacing: 6

            MButton {
                text: "复制链接"
                variant: "ghost"
                compact: true
                pill: true
                onClicked: AppShellController.copyText(UpdateController.repoUrl, "已复制 GitHub 仓库地址")
            }

            MButton {
                text: "打开主页"
                variant: "default"
                compact: true
                pill: true
                onClicked: UpdateController.openRepoUrl()
            }
        }

        footer: [
            RowLayout {
                Layout.fillWidth: true
                spacing: 8

                MButton {
                    text: "发行版本 (Releases)"
                    variant: "ghost"
                    compact: true
                    pill: true
                    onClicked: UpdateController.openReleasesUrl()
                }

                MButton {
                    text: "问题反馈 (Issues)"
                    variant: "ghost"
                    compact: true
                    pill: true
                    onClicked: UpdateController.openIssuesUrl()
                }

                Item { Layout.fillWidth: true }
            }
        ]
    }

    // ═══════════════════════ 5. 开源协议与第三方致谢 ═══════════════════════
    MSettingsRow {
        title: "开源协议"
        description: UpdateController.licenseName + " · 自由软件，按原样提供，不附带任何明示或默示担保"

        RowLayout {
            spacing: 6

            MButton {
                text: "查看协议"
                variant: "default"
                compact: true
                pill: true
                onClicked: UpdateController.openLicenseFile()
            }

            MButton {
                text: "第三方致谢"
                variant: "ghost"
                compact: true
                pill: true
                onClicked: UpdateController.openThirdPartyNotices()
            }
        }
    }

    // ═══════════════════════ 6. 核心引擎与版权声明 ═══════════════════════
    MSettingsRow {
        showDivider: false
        title: "核心组件与排版引擎"
        description: "Rust FFI v" + UpdateController.ffiVersion + " · " + AppShellController.textEngineSummary

        MPill {
            label: "GPL-3.0"
            monospace: true
            interactive: false
        }
    }
}
