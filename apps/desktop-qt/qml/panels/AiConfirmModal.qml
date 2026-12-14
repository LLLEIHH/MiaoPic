// AiConfirmModal.qml — AI / MCP 高危或大批量操作桌面二次确认弹窗
pragma ComponentBehavior: Bound

import QtQuick
import MiaoPic

MConfirmModal {
    id: aiConfirm

    readonly property var info: AiMcpController.pendingConfirm

    open: AiMcpController.confirmOpen
    title: String(aiConfirm.info.title || "AI / MCP 操作确认")
    summaryText: String(aiConfirm.info.summary || "")
    warningTitle: String(aiConfirm.info.riskLevel) === "high"
        ? "高风险操作需要你的明确授权"
        : "批量操作超出免确认阈值"
    bullets: {
        const list = []
        const src = String(aiConfirm.info.source || "mcp")
        list.push("请求来源：" + src + " · 预计影响 " + Number(aiConfirm.info.affectedCount || 0) + " 项")
        const items = aiConfirm.info.previewItems || []
        for (let i = 0; i < items.length && i < 4; ++i) {
            list.push("目标：" + String(items[i]))
        }
        return list
    }
    cancelText: "拒绝此次操作"
    confirmText: "允许执行"
    confirmVariant: String(aiConfirm.info.riskLevel) === "high" ? "danger" : "primary"

    onClosed: {
        if (AiMcpController.confirmOpen) {
            AiMcpController.resolveConfirm(false)
        }
    }
    onPrimaryClicked: AiMcpController.resolveConfirm(true)
}
