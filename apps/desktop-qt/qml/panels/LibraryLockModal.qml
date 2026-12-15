pragma ComponentBehavior: Bound

import QtQuick
import MiaoPic

MConfirmModal {
    id: lockModal

    readonly property var owner: LibraryController.lockConflictOwner

    function formatOwnerSummary(): string {
        if (!lockModal.owner || !lockModal.owner.host) {
            return "未知占用来源（可能是上次异常退出残留）。"
        }
        const ts = lockModal.owner.lockedAt ? new Date(lockModal.owner.lockedAt).toLocaleString() : "未知时间"
        return "设备：" + lockModal.owner.host + " · 进程 " + lockModal.owner.pid + " · " + ts
    }

    open: LibraryController.lockConflictOpen
    title: "素材库正被占用"
    dialogWidth: 480
    summaryText: (lockModal.owner && lockModal.owner.host)
        ? ("素材库正被「" + lockModal.owner.host + "」占用。多人共用 NAS 建议使用「连接 NAS 共享库」。")
        : (LibraryController.lockConflictMessage.length > 0
            ? LibraryController.lockConflictMessage
            : "素材库可能正被另一窗口或其他设备占用。为避免同时写入损坏数据，请选择打开方式：")
    cardColor: Theme.bgElevated
    cardBorderColor: Theme.borderSubtle
    bullets: [
        { text: "路径：" + LibraryController.lockConflictPath },
        { text: lockModal.formatOwnerSummary(), tone: "busy" }
    ]
    cancelOnLeft: true
    compactButtons: true
    secondaryText: "强制接管"
    secondaryVariant: "danger"
    confirmText: "只读打开"
    confirmVariant: "primary"
    footnoteText: "• 只读打开：仅浏览，不可修改。\n• 强制接管：确认无其他程序使用时接管写入权限。"
    onClosed: LibraryController.dismissLockConflict()
    onSecondaryClicked: LibraryController.forceTakeoverAfterConflict()
    onPrimaryClicked: LibraryController.openReadOnlyAfterConflict()
}
