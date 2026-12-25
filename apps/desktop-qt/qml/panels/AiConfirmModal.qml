// AiConfirmModal.qml — AI / MCP 高危或大批量操作桌面二次确认弹窗
pragma ComponentBehavior: Bound

import QtQuick
import MiaoPic

MConfirmModal {
    id: aiConfirm

    readonly property var info: AiMcpController.pendingConfirm
    readonly property bool isHighRisk: String(aiConfirm.info.riskLevel) === "high"

    open: AiMcpController.confirmOpen
    title: String(aiConfirm.info.title || "AI 操作确认")
    summaryText: String(aiConfirm.info.summary || "")
    warningTitle: aiConfirm.isHighRisk
        ? "高风险操作，请确认后继续"
        : "此次操作影响较多素材，请确认"
    cardColor: aiConfirm.isHighRisk ? Theme.dangerSoft : Theme.statusBusySoft
    cardBorderColor: aiConfirm.isHighRisk ? Theme.dangerRing : Theme.statusBusyRing
    bullets: {
        const list = []
        const src = String(aiConfirm.info.source || "mcp")
        list.push("来源：" + src + " · 预计影响 " + Number(aiConfirm.info.affectedCount || 0) + " 项")
        const items = aiConfirm.info.previewItems || []
        for (let i = 0; i < items.length && i < 4; ++i) {
            list.push("目标：" + String(items[i]))
        }
        return list
    }
    cancelText: "取消"
    confirmText: aiConfirm.isHighRisk ? "确认执行" : "继续执行"
    confirmVariant: aiConfirm.isHighRisk ? "danger" : "primary"

    onClosed: {
        if (AiMcpController.confirmOpen) {
            AiMcpController.resolveConfirm(false)
        }
    }
    onPrimaryClicked: AiMcpController.resolveConfirm(true)
}
