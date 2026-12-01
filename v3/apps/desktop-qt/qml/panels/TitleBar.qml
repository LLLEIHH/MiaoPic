pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Rectangle {
    id: titleBar

    signal openShortcutsModal()
    signal openPluginModal()
    signal openSyncModal()
    signal omniSubmitted(string query)
    signal omniSaveSmartFolder(string query)

    readonly property bool omniFocused: omniBar.inputFocused
    readonly property string omniPendingText: omniBar.pendingText
    readonly property string omniFullQuery: omniBar.fullQueryText()
    readonly property real omniBarX: omniBar.x
    readonly property real omniBarWidth: omniBar.width

    function focusOmniBar(): void {
        omniBar.focusInput()
    }

    function blurOmniBar(): void {
        omniBar.blurInput()
    }

    function applyOmniHint(insertText: string): void {
        omniBar.applyHint(insertText)
    }

    function clearOmniBar(): void {
        omniBar.clearAll()
    }

    function syncHitTestRegions(): void {
        AppShellController.setTitleBarHeight(titleBar.height)
        const maxPos = maxBtn.mapToItem(titleBar, 0, 0)
        AppShellController.setMaximizeButtonRect(maxPos.x, maxPos.y, maxBtn.width, maxBtn.height)

        const interactive = [
            leftControls,
            omniBar,
            rightControls
        ]
        const rects = []
        for (let i = 0; i < interactive.length; ++i) {
            const item = interactive[i]
            const p = item.mapToItem(titleBar, 0, 0)
            rects.push({ x: p.x, y: p.y, w: item.width, h: item.height })
        }
        AppShellController.setTitleBarInteractiveRects(rects)
    }

    implicitHeight: Theme.titleBarHeight
    color: Theme.bgChrome

    onWidthChanged: syncTimer.restart()
    onHeightChanged: syncTimer.restart()
    Component.onCompleted: syncTimer.restart()

    Connections {
        target: AppShellController
        function onWindowStateChanged(): void {
            syncTimer.restart()
        }
    }

    Timer {
        id: syncTimer
        interval: 30
        repeat: false
        onTriggered: titleBar.syncHitTestRegions()
    }

    // 底部 1px 弱分割线
    Rectangle {
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        height: 1
        color: Theme.borderDivider
    }

    // 左侧：品牌标识 + 侧栏折叠开关
    RowLayout {
        id: leftControls
        anchors.left: parent.left
        anchors.leftMargin: 10
        anchors.verticalCenter: parent.verticalCenter
        spacing: 8

        Image {
            Layout.preferredWidth: 22
            Layout.preferredHeight: 22
            source: "qrc:/qt/qml/MiaoPic/icons/app-icon-64.png"
            sourceSize: Qt.size(64, 64)
            fillMode: Image.PreserveAspectFit
            smooth: true
            mipmap: true
        }

        MText {
            text: "MiaoPic"
            color: Theme.textPrimary
            fontSize: Theme.fontSizeLg
            fontWeight: Theme.weightEmphasis
        }

        MIconButton {
            iconText: AppShellController.sidebarCollapsed ? "⇥" : "⇤"
            tooltipText: AppShellController.sidebarCollapsed ? "展开左侧栏 ([)" : "折叠左侧栏 ([)"
            active: !AppShellController.sidebarCollapsed
            buttonSize: 26
            onClicked: AppShellController.toggleSidebar()
        }
    }

    // 严格视口居中 Omni-Bar（绝对居中，不受左右宽度不对称挤压偏移）
    OmniBarShell {
        id: omniBar
        anchors.centerIn: parent
        width: Math.max(260, Math.min(560, titleBar.width - 420))
        onSubmitted: (q) => titleBar.omniSubmitted(q)
        onRequestSaveSmartFolder: (q) => titleBar.omniSaveSmartFolder(q)
    }

    // 右侧：检查器、快捷键与 Windows 11 原生风格三键
    RowLayout {
        id: rightControls
        anchors.right: parent.right
        anchors.top: parent.top
        anchors.bottom: parent.bottom
        spacing: 2

        MIconButton {
            iconText: SyncController.syncing ? "⋯" : "⇅"
            tooltipText: "多库切换与增量同步"
            active: SyncController.isManagedLibrary && SyncController.remotePath.length > 0
            buttonSize: 26
            onClicked: titleBar.openSyncModal()
        }

        MIconButton {
            iconText: "⊞"
            tooltipText: "Sidecar 插件与 Tier 2 引擎"
            buttonSize: 26
            onClicked: titleBar.openPluginModal()
        }

        MIconButton {
            iconText: "ℹ"
            tooltipText: "切换右侧检查器 (I)"
            active: AppShellController.inspectorOpen
            buttonSize: 26
            onClicked: AppShellController.toggleInspector()
        }

        MIconButton {
            iconText: "?"
            tooltipText: "快捷键与状态"
            buttonSize: 26
            onClicked: titleBar.openShortcutsModal()
        }

        Rectangle {
            implicitWidth: 1
            implicitHeight: 16
            Layout.leftMargin: 4
            Layout.rightMargin: 4
            color: Theme.borderDivider
        }

        // 最小化
        Rectangle {
            id: minBtn
            implicitWidth: 44
            implicitHeight: titleBar.height - 1
            color: minMouse.containsMouse ? Theme.bgHover : "transparent"

            Text {
                anchors.centerIn: parent
                text: "─"
                color: Theme.textSecondary
                font.pixelSize: Theme.fontSizeXs
            }

            MouseArea {
                id: minMouse
                anchors.fill: parent
                hoverEnabled: true
                onClicked: AppShellController.minimizeWindow()
            }
        }

        // 最大化 / 还原（由 Win32 WM_NCHITTEST 上报 HTMAXBUTTON 激活原生 Snap Layout）
        Rectangle {
            id: maxBtn
            implicitWidth: 44
            implicitHeight: titleBar.height - 1
            color: (AppShellController.maxButtonHovered || maxMouse.containsMouse)
                   ? Theme.bgHover : "transparent"

            Text {
                anchors.centerIn: parent
                text: AppShellController.windowMaximized ? "❐" : "□"
                color: (AppShellController.maxButtonHovered || maxMouse.containsMouse)
                       ? Theme.textPrimary : Theme.textSecondary
                font.pixelSize: Theme.fontSizeXs
            }

            MouseArea {
                id: maxMouse
                anchors.fill: parent
                hoverEnabled: true
                onClicked: AppShellController.toggleMaximizeWindow()
            }
        }

        // 关闭
        Rectangle {
            id: closeBtn
            implicitWidth: 46
            implicitHeight: titleBar.height - 1
            color: closeMouse.containsMouse ? Theme.closeHover : "transparent"

            Text {
                anchors.centerIn: parent
                text: "✕"
                color: closeMouse.containsMouse ? Theme.textOnAccent : Theme.textSecondary
                font.pixelSize: Theme.fontSizeXs
            }

            MouseArea {
                id: closeMouse
                anchors.fill: parent
                hoverEnabled: true
                onClicked: AppShellController.closeWindow()
            }
        }
    }
}
