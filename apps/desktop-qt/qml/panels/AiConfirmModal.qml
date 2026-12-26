// AiConfirmModal.qml — AI / MCP 高危操作与浏览器扩展首次连接桌面确认弹窗
pragma ComponentBehavior: Bound

import QtQuick
import MiaoPic

MConfirmModal {
    id: aiConfirm

    readonly property var info: AiMcpController.pendingConfirm
    readonly property bool isBrowserPairing: String(aiConfirm.info.kind || "") === "browser_pairing"
    readonly property bool isHighRisk: !aiConfirm.isBrowserPairing && String(aiConfirm.info.riskLevel) === "high"

    open: AiMcpController.confirmOpen
    title: String(aiConfirm.info.title || (aiConfirm.isBrowserPairing ? "允许浏览器扩展连接 MiaoPic？" : "AI 操作确认"))
    summaryText: String(aiConfirm.info.summary || "")
    warningTitle: aiConfirm.isBrowserPairing
        ? "授权范围仅限素材采集（与高权 MCP 隔离）"
        : (aiConfirm.isHighRisk
            ? "高风险操作，请确认后继续"
            : "此次操作影响较多素材，请确认")
    cardColor: aiConfirm.isBrowserPairing
        ? Theme.accentSoft
        : (aiConfirm.isHighRisk ? Theme.dangerSoft : Theme.statusBusySoft)
    cardBorderColor: aiConfirm.isBrowserPairing
        ? Theme.accentRing
        : (aiConfirm.isHighRisk ? Theme.dangerRing : Theme.statusBusyRing)
    bullets: {
        const list = []
        if (aiConfirm.isBrowserPairing) {
            const browser = String(aiConfirm.info.browser || "浏览器扩展")
            const origin = String(aiConfirm.info.origin || "")
            list.push("浏览器：" + browser)
            if (origin.length > 0) {
                list.push("扩展来源：" + origin)
            }
            list.push("允许操作：读取文件夹列表、新建文件夹、导入网页图片")
            list.push("不可访问高权 MCP 工具，随时可在「设置 → AI 与 MCP」重置密钥撤销")
            return list
        }
        const src = String(aiConfirm.info.source || "mcp")
        list.push("来源：" + src + " · 预计影响 " + Number(aiConfirm.info.affectedCount || 0) + " 项")
        const items = aiConfirm.info.previewItems || []
        for (let i = 0; i < items.length && i < 4; ++i) {
            list.push("目标：" + String(items[i]))
        }
        return list
    }
    cancelText: aiConfirm.isBrowserPairing ? "拒绝" : "取消"
    confirmText: aiConfirm.isBrowserPairing
        ? "允许连接"
        : (aiConfirm.isHighRisk ? "确认执行" : "继续执行")
    confirmVariant: aiConfirm.isHighRisk ? "danger" : "primary"

    onClosed: {
        if (AiMcpController.confirmOpen) {
            AiMcpController.resolveConfirm(false)
        }
    }
    onPrimaryClicked: AiMcpController.resolveConfirm(true)
}
