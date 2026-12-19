const DEFAULT_SETTINGS = {
  endpointBase: "http://127.0.0.1:47821",
  ingestToken: "",
  defaultTags: "参考",
};

const endpointInput = document.getElementById("endpointBase");
const tokenInput = document.getElementById("ingestToken");
const tagsInput = document.getElementById("defaultTags");
const statusEl = document.getElementById("status");

function setStatus(text, color) {
  statusEl.textContent = text;
  statusEl.style.color = color || "#9aa7bd";
}

chrome.storage.local.get(DEFAULT_SETTINGS, (cfg) => {
  endpointInput.value = cfg.endpointBase || DEFAULT_SETTINGS.endpointBase;
  tokenInput.value = cfg.ingestToken || "";
  tagsInput.value = cfg.defaultTags || "";
  pingDesktop();
});

document.getElementById("saveBtn").addEventListener("click", () => {
  chrome.storage.local.set(
    {
      endpointBase: endpointInput.value.trim() || DEFAULT_SETTINGS.endpointBase,
      ingestToken: tokenInput.value.trim(),
      defaultTags: tagsInput.value.trim(),
    },
    () => {
      setStatus("配对配置已保存", "#34d399");
      pingDesktop();
    }
  );
});

document.getElementById("pingBtn").addEventListener("click", pingDesktop);

async function pingDesktop() {
  const base = (endpointInput.value.trim() || DEFAULT_SETTINGS.endpointBase).replace(/\/+$/, "");
  setStatus("正在连接 MiaoPic...", "#9aa7bd");
  try {
    const resp = await fetch(`${base}/ingest/ping`);
    const data = await resp.json();
    if (resp.ok && data.ok) {
      const lib = data.libraryOpen
        ? `当前库：${data.libraryName || "已打开"}${data.readOnly ? "（只读）" : ""}`
        : "桌面在线，但尚未打开素材库";
      setStatus(`✓ 连接成功 (v${data.version}) · ${lib}`, "#34d399");
    } else {
      setStatus(`连接异常: HTTP ${resp.status}`, "#f87171");
    }
  } catch (e) {
    setStatus("未检测到本机 MiaoPic（请在偏好设置 → MCP / AI 中启动本机服务）", "#f87171");
  }
}
