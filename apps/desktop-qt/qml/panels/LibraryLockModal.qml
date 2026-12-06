pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

MModal {
    id: lockModal

    open: LibraryController.lockConflictOpen
    title: "检测到素材库占用锁（.miaopic-lock）"
    dialogWidth: 480
    onClosed: LibraryController.dismissLockConflict()

    readonly property var owner: LibraryController.lockConflictOwner

    function formatOwnerSummary(): string {
        if (!lockModal.owner || !lockModal.owner.host) {
            return "无法解析锁文件持有者信息（可能是上次异常退出残留）。"
        }
        const ts = lockModal.owner.lockedAt ? new Date(lockModal.owner.lockedAt).toLocaleString() : "未知时间"
        return "主机：" + lockModal.owner.host
            + " · PID：" + lockModal.owner.pid
            + " · 版本：" + (lockModal.owner.appVersion || "unknown")
            + " · 加锁时间：" + ts
    }

    MText {
        Layout.fillWidth: true
        text: (lockModal.owner && lockModal.owner.host)
            ? ("素材库已被占用（主机 " + lockModal.owner.host + "，PID " + lockModal.owner.pid
                + "）。如需多人同时使用 NAS 素材库，建议改用「素材库管理 → + 连接 NAS 共享库」。")
            : (LibraryController.lockConflictMessage.length > 0
                ? LibraryController.lockConflictMessage
                : "当前素材库可能正被另一实例或另一台设备（网盘/NAS）占用。为防止多端并发写破坏 SQLite WAL，请选择打开方式：")
        color: Theme.textPrimary
        fontSize: Theme.fontSizeSm
        wrap: true
        maxLines: 0
    }

    Rectangle {
        Layout.fillWidth: true
        implicitHeight: infoCol.implicitHeight + 16
        radius: Theme.radiusSm
        color: Theme.bgElevated
        border.width: 1
        border.color: Theme.borderSubtle

        ColumnLayout {
            id: infoCol
            anchors.fill: parent
            anchors.margins: 8
            spacing: 4

            MText {
                Layout.fillWidth: true
                text: "目标库：" + LibraryController.lockConflictPath
                color: Theme.textSecondary
                fontSize: Theme.fontSizeXs
                elideRight: true
            }

            MText {
                Layout.fillWidth: true
                text: lockModal.formatOwnerSummary()
                color: Theme.statusBusy
                fontSize: Theme.fontSizeXs
                wrap: true
                maxLines: 0
            }
        }
    }

    MText {
        Layout.fillWidth: true
        text: "• 只读打开：安全浏览全部素材与文件夹，禁止写入或导入，不修改锁文件。\n• 强制接管：确认无其它实例运行时覆盖旧锁并获取独占写权限。"
        color: Theme.textMuted
        fontSize: Theme.fontSizeXs
        wrap: true
        maxLines: 0
    }

    RowLayout {
        Layout.fillWidth: true
        Layout.topMargin: 6
        spacing: 8

        MButton {
            text: "取消"
            compact: true
            variant: "ghost"
            onClicked: LibraryController.dismissLockConflict()
        }

        Item { Layout.fillWidth: true }

        MButton {
            text: "强制接管"
            compact: true
            variant: "danger"
            onClicked: LibraryController.forceTakeoverAfterConflict()
        }

        MButton {
            text: "以只读模式打开"
            compact: true
            variant: "primary"
            onClicked: LibraryController.openReadOnlyAfterConflict()
        }
    }
}
