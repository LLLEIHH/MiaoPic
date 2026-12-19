// Background Service Worker：右键菜单「存入 MiaoPic」+ 向本机 127.0.0.1 发送 Web Capture 请求
const DEFAULT_SETTINGS = {
  endpointBase: "http://127.0.0.1:47821",
  ingestToken: "",
  defaultTags: "参考",
};

chrome.runtime.onInstalled.addListener(() => {
  chrome.contextMenus.removeAll(() => {
    chrome.contextMenus.create({
      id: "miaopic-capture-image",
      title: "存入 MiaoPic 素材库",
      contexts: ["image"],
    });
  });
});

async function loadSettings() {
  return new Promise((resolve) => {
    chrome.storage.local.get(DEFAULT_SETTINGS, (items) => resolve(items || DEFAULT_SETTINGS));
  });
}

const MAX_CAPTURE_BYTES = 20 * 1024 * 1024;

async function fetchImageAsBase64(imageUrl) {
  try {
    const resp = await fetch(imageUrl, { credentials: "include" });
    if (!resp.ok) return null;
    const contentLen = Number(resp.headers.get("content-length") || 0);
    if (contentLen > MAX_CAPTURE_BYTES) return null;
    const blob = await resp.blob();
    if (!blob || blob.size === 0 || blob.size > MAX_CAPTURE_BYTES) return null;
    if (blob.type && !blob.type.startsWith("image/") && blob.type !== "application/octet-stream") {
      return null;
    }
    const buf = await blob.arrayBuffer();
    const bytes = new Uint8Array(buf);
    let binary = "";
    const chunk = 0x8000;
    for (let i = 0; i < bytes.length; i += chunk) {
      binary += String.fromCharCode.apply(null, bytes.subarray(i, i + chunk));
    }
    const mime = (blob.type && blob.type.startsWith("image/")) ? blob.type : "image/png";
    return `data:${mime};base64,${btoa(binary)}`;
  } catch {
    return null;
  }
}

async function sendToMiaoPic(payload) {
  const cfg = await loadSettings();
  const base = (cfg.endpointBase || DEFAULT_SETTINGS.endpointBase).trim().replace(/\/+$/, "");
  const token = (cfg.ingestToken || "").trim();
  if (!token) {
    return { ok: false, error: "尚未配置采集令牌，请点击扩展图标粘贴 MiaoPic 采集令牌" };
  }

  let imageBase64 = payload.imageBase64 || null;
  if (!imageBase64 && payload.imageUrl) {
    // 优先在浏览器上下文内拉取图片字节（带登录 Cookie / 防盗链 Referer），失败再回退给桌面端拉取 imageUrl
    imageBase64 = await fetchImageAsBase64(payload.imageUrl);
  }

  const tags = (cfg.defaultTags || "")
    .split(/[,，\s]+/)
    .map((s) => s.trim())
    .filter(Boolean);

  const body = {
    imageBase64,
    imageUrl: imageBase64 ? null : payload.imageUrl || null,
    fileName: payload.fileName || null,
    sourceUrl: payload.sourceUrl || null,
    note: payload.note || null,
    tags,
    aiMetadata: payload.aiMetadata || null,
  };

  try {
    const resp = await fetch(`${base}/ingest/web-capture`, {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${token}`,
      },
      body: JSON.stringify(body),
    });
    const data = await resp.json().catch(() => ({}));
    if (!resp.ok) {
      return { ok: false, error: data.error || `HTTP ${resp.status}` };
    }
    return data;
  } catch (e) {
    return { ok: false, error: `无法连接本机 MiaoPic (${e.message || e})` };
  }
}

chrome.contextMenus.onClicked.addListener(async (info, tab) => {
  if (info.menuItemId !== "miaopic-capture-image" || !info.srcUrl) return;
  let ctx = { sourceUrl: info.pageUrl || "", note: (tab && tab.title) || "", aiMetadata: null };
  if (tab && tab.id !== undefined) {
    try {
      const reply = await chrome.tabs.sendMessage(tab.id, {
        type: "MIAOPIC_EXTRACT_FOR_URL",
        srcUrl: info.srcUrl,
      });
      if (reply && reply.ok && reply.context) ctx = reply.context;
    } catch {}
  }

  const res = await sendToMiaoPic({
    imageUrl: info.srcUrl,
    sourceUrl: ctx.sourceUrl || info.pageUrl || "",
    note: ctx.note || "",
    aiMetadata: ctx.aiMetadata || null,
  });
  if (chrome.action && chrome.action.setBadgeText) {
    const ok = Boolean(res && res.ok);
    chrome.action.setBadgeBackgroundColor({ color: ok ? "#108056" : "#B43030" });
    chrome.action.setBadgeText({ text: ok ? "OK" : "ERR" });
    setTimeout(() => chrome.action.setBadgeText({ text: "" }), 2500);
  }
  if (!res || !res.ok) {
    console.warn("[MiaoPic Capture]", (res && res.error) || "采集失败");
  }
});

chrome.runtime.onMessage.addListener((msg, _sender, sendResponse) => {
  if (msg && msg.type === "MIAOPIC_CAPTURE_IMAGE") {
    sendToMiaoPic(msg.payload || {}).then(sendResponse);
    return true;
  }
  return false;
});
