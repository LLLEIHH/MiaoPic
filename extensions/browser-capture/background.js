// Background Service Worker / Firefox MV3 Background Script
// 职责：右键菜单、快捷键、MiaoPic HTTP /ingest/* 通信、高清可视范围/区域截图、画板批量采集与并发队列
if (typeof importScripts === "function" && !globalThis.__MIAOPIC_WEBEXT__) {
  importScripts("shared/webext.js");
}

(function () {
  const {
    api,
    DEFAULT_SETTINGS,
    CONTENT_SCRIPT_FILES,
    isRestrictedUrl,
    normalizeEndpointBase,
    isLoopbackEndpoint,
    buildCandidateEndpointBases,
    detectBrowserName,
    pushRecentFolderId,
    guessFileName,
    parseTagsInput,
    bytesToBase64,
    sanitizeFolderName,
    extractHostname,
  } = globalThis.__MIAOPIC_WEBEXT__;

  const MAX_CAPTURE_BYTES = 24 * 1024 * 1024;
  const BATCH_CONCURRENCY = 3;
  const PING_TIMEOUT_MS = 3500;
  const DISCOVERY_TIMEOUT_MS = 1200;
  const LOCAL_FETCH_TIMEOUT_MS = 10000;
  const CAPTURE_POST_TIMEOUT_MS = 30000;
  const IMAGE_FETCH_TIMEOUT_MS = 20000;
  const PAIR_POLL_INTERVAL_MS = 700;
  const AUTO_PAIR_COOLDOWN_MS = 15000;
  const LOOPBACK_ONLY_ERROR = "安全限制：仅允许连接本机回环地址 (127.0.0.1 / localhost / [::1])";
  const activeJobs = new Map(); // jobId -> { cancelled: boolean }
  let badgeTimer = null;
  let activePairing = null; // { promise, base, requestId, pollSecret, cancelled }
  let pairingSnapshot = { status: "idle", message: "", updatedAt: 0 };
  let lastAutoPairDeniedAt = 0;

  function sleep(ms) {
    return new Promise((resolve) => setTimeout(resolve, ms));
  }

  function getExtensionVersion() {
    try {
      if (api.runtime && typeof api.runtime.getManifest === "function") {
        const m = api.runtime.getManifest();
        if (m && m.version) return String(m.version);
      }
    } catch {}
    return "3.1.0";
  }

  function setPairingSnapshot(status, message, extra) {
    pairingSnapshot = Object.assign(
      {
        status: String(status || "idle"),
        message: String(message || ""),
        updatedAt: Date.now(),
      },
      extra || {}
    );
  }

  function getPairingStateSnapshot() {
    const now = Date.now();
    const cooldownLeftMs = Math.max(0, lastAutoPairDeniedAt + AUTO_PAIR_COOLDOWN_MS - now);
    return Object.assign({}, pairingSnapshot, {
      active: Boolean(activePairing && !activePairing.cancelled),
      inCooldown: cooldownLeftMs > 0,
      cooldownSec: Math.ceil(cooldownLeftMs / 1000),
    });
  }

  async function fetchWithTimeout(url, options, timeoutMs) {
    const ms = Number(timeoutMs) > 0 ? Number(timeoutMs) : LOCAL_FETCH_TIMEOUT_MS;
    const ctrl = typeof AbortController === "function" ? new AbortController() : null;
    const timer = ctrl
      ? setTimeout(() => {
          try { ctrl.abort(); } catch {}
        }, ms)
      : null;
    try {
      const reqOpts = ctrl
        ? Object.assign({}, options || {}, { signal: ctrl.signal })
        : (options || {});
      return await fetch(url, reqOpts);
    } finally {
      if (timer) clearTimeout(timer);
    }
  }

  function registerContextMenus() {
    if (!api.contextMenus) return;
    api.contextMenusRemoveAll().then(() => {
      api.contextMenusCreate({
        id: "miaopic-capture-image-direct",
        title: "存入 MiaoPic 素材库（直接存入）",
        contexts: ["image"],
      });
      api.contextMenusCreate({
        id: "miaopic-capture-image-folder",
        title: "存入 MiaoPic 并选择文件夹...",
        contexts: ["image"],
      });
      api.contextMenusCreate({
        id: "miaopic-sep-1",
        type: "separator",
        contexts: ["page", "image"],
      });
      api.contextMenusCreate({
        id: "miaopic-capture-region",
        title: "MiaoPic：区域截图采集",
        contexts: ["page", "image", "selection"],
      });
      api.contextMenusCreate({
        id: "miaopic-capture-visible",
        title: "MiaoPic：可视范围采集（自动保存）",
        contexts: ["page", "image", "selection"],
      });
      api.contextMenusCreate({
        id: "miaopic-capture-board",
        title: "MiaoPic：保存画板图片",
        contexts: ["page", "image"],
      });
      api.contextMenusCreate({
        id: "miaopic-capture-batch",
        title: "MiaoPic：批量保存网页图片",
        contexts: ["page", "image"],
      });
    }).catch(() => {});
  }

  if (api.runtime && api.runtime.onInstalled) {
    api.runtime.onInstalled.addListener(() => registerContextMenus());
  }
  if (api.runtime && api.runtime.onStartup) {
    api.runtime.onStartup.addListener(() => registerContextMenus());
  }

  function flashBadge(ok, customText) {
    const color = ok ? "#108056" : "#B43030";
    const text = customText || (ok ? "OK" : "ERR");
    api.setBadge(text, color);
    if (badgeTimer) clearTimeout(badgeTimer);
    badgeTimer = setTimeout(() => {
      badgeTimer = null;
      api.setBadge("", "");
    }, 2600);
  }

  async function loadConfig() {
    const cfg = await api.storageGet(DEFAULT_SETTINGS);
    const candidateBase = normalizeEndpointBase(cfg.endpointBase || DEFAULT_SETTINGS.endpointBase);
    const base = isLoopbackEndpoint(candidateBase) ? candidateBase : DEFAULT_SETTINGS.endpointBase;
    return {
      cfg,
      base,
      token: String(cfg.ingestToken || "").trim(),
    };
  }

  async function persistDesktopTheme(themeObj) {
    if (!themeObj || typeof themeObj !== "object") return null;
    const normalized = {
      themeMode: String(themeObj.themeMode || "light").toLowerCase(),
      isDark: Boolean(themeObj.isDark),
      accentPreset: String(themeObj.accentPreset || "orange").toLowerCase(),
    };
    try {
      const cfg = await api.storageGet({ desktopTheme: null });
      const prev = cfg && cfg.desktopTheme;
      if (
        prev &&
        prev.themeMode === normalized.themeMode &&
        Boolean(prev.isDark) === normalized.isDark &&
        prev.accentPreset === normalized.accentPreset
      ) {
        return normalized;
      }
      await api.storageSet({ desktopTheme: normalized });
    } catch {}
    return normalized;
  }

  async function pingSingleEndpoint(base, token, timeoutMs) {
    if (!isLoopbackEndpoint(base)) {
      return { ok: false, error: LOOPBACK_ONLY_ERROR };
    }
    const headers = {};
    if (token) headers.Authorization = `Bearer ${token}`;
    try {
      const resp = await fetchWithTimeout(
        `${base}/ingest/ping`,
        { method: "GET", headers },
        timeoutMs
      );
      const data = await resp.json().catch(() => ({}));
      if (!resp.ok || !data.ok || data.service !== "miaopic-ingest") {
        return { ok: false, error: data.error || `HTTP ${resp.status}` };
      }
      return { ok: true, base, data };
    } catch {
      return { ok: false, error: "未检测到本机 MiaoPic（请启动软件或检查端口配置）" };
    }
  }

  async function discoverDesktop(primaryBase, token, allowFallback) {
    const first = await pingSingleEndpoint(primaryBase, token, PING_TIMEOUT_MS);
    if (first.ok) return first;
    if (!allowFallback) return first;

    const fallbacks = buildCandidateEndpointBases(primaryBase).slice(1);
    if (fallbacks.length === 0) return first;

    const results = await Promise.all(
      fallbacks.map((cand) => pingSingleEndpoint(cand, token, DISCOVERY_TIMEOUT_MS))
    );
    const hit = results.find((r) => r && r.ok);
    if (hit) {
      try {
        await api.storageSet({ endpointBase: hit.base });
      } catch {}
      return hit;
    }
    return first;
  }

  async function pingDesktop(overrideBase, options) {
    const rawOverride = String(overrideBase || "").trim();
    if (rawOverride && !isLoopbackEndpoint(rawOverride)) {
      return { ok: false, error: LOOPBACK_ONLY_ERROR };
    }
    const cfg = await api.storageGet(DEFAULT_SETTINGS);
    const rawSaved = normalizeEndpointBase(cfg.endpointBase || DEFAULT_SETTINGS.endpointBase);
    const savedBase = isLoopbackEndpoint(rawSaved) ? rawSaved : DEFAULT_SETTINGS.endpointBase;
    const primaryBase = rawOverride ? normalizeEndpointBase(rawOverride) : savedBase;
    const token = String(cfg.ingestToken || "").trim();
    const allowFallback =
      options && typeof options.autoDiscover === "boolean"
        ? options.autoDiscover
        : !rawOverride || primaryBase === savedBase;

    const hit = await discoverDesktop(primaryBase, token, allowFallback);
    if (!hit.ok) {
      return { ok: false, error: hit.error || "未检测到本机 MiaoPic（请启动软件或检查端口配置）" };
    }
    if (hit.data.theme) {
      await persistDesktopTheme(hit.data.theme);
    }
    return Object.assign({}, hit.data, {
      endpointBase: hit.base,
      hasLocalToken: Boolean(token),
      paired: Boolean(hit.data.paired),
      autoPairSupported: Boolean(hit.data.autoPairSupported),
    });
  }

  async function cancelAutoPairing() {
    const cur = activePairing;
    if (!cur) {
      setPairingSnapshot("idle", "");
      return { ok: true, cancelled: false };
    }
    cur.cancelled = true;
    const reqId = cur.requestId;
    const secret = cur.pollSecret;
    const base = cur.base;
    activePairing = null;
    setPairingSnapshot("idle", "");
    if (reqId && secret && base && isLoopbackEndpoint(base)) {
      try {
        await fetchWithTimeout(
          `${base}/ingest/pair/cancel`,
          {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({ requestId: reqId, pollSecret: secret }),
          },
          3000
        );
      } catch {}
    }
    return { ok: true, cancelled: true };
  }

  async function startAutoPairing({ overrideBase = "", tabId = null, notifyToast = false } = {}) {
    const rawOverride = String(overrideBase || "").trim();
    if (rawOverride && !isLoopbackEndpoint(rawOverride)) {
      setPairingSnapshot("error", LOOPBACK_ONLY_ERROR);
      return { ok: false, status: "error", error: LOOPBACK_ONLY_ERROR };
    }
    if (activePairing && !activePairing.cancelled) {
      if (notifyToast && tabId !== null && tabId !== undefined) {
        await notifyTabToast(tabId, "首次连接：请在 MiaoPic 桌面端点击「允许连接」…", "info");
      }
      return activePairing.promise;
    }

    const ctx = {
      base: "",
      requestId: "",
      pollSecret: "",
      cancelled: false,
      promise: null,
    };

    const run = async () => {
      try {
        setPairingSnapshot("connecting", "正在检测本机 MiaoPic…");
        const ping = await pingDesktop(overrideBase || undefined, { autoDiscover: true });
        if (ctx.cancelled) {
          return { ok: false, status: "cancelled", error: "已取消连接请求" };
        }
        if (!ping || !ping.ok) {
          const msg = (ping && ping.error) || "未检测到本机 MiaoPic，请先启动桌面端";
          setPairingSnapshot("offline", msg);
          return { ok: false, status: "offline", error: msg };
        }

        const base = normalizeEndpointBase(ping.endpointBase || DEFAULT_SETTINGS.endpointBase);
        ctx.base = base;

        if (ping.paired) {
          const cfg = await loadConfig();
          setPairingSnapshot("approved", "已连接 MiaoPic");
          return { ok: true, status: "approved", token: cfg.token, endpointBase: base };
        }
        if (!ping.autoPairSupported) {
          const msg = "当前桌面端暂不支持自动授权，请展开设置手动粘贴配对码";
          setPairingSnapshot("unsupported", msg);
          return { ok: false, status: "unsupported", error: msg };
        }

        const browserName = detectBrowserName(
          typeof navigator !== "undefined" ? navigator.userAgent : "",
          Boolean(api.isFirefox)
        );
        const reqResp = await fetchWithTimeout(
          `${base}/ingest/pair/request`,
          {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({
              clientName: "MiaoPic 灵感捕获助手",
              browser: browserName,
              extensionVersion: getExtensionVersion(),
            }),
          },
          LOCAL_FETCH_TIMEOUT_MS
        );
        const reqData = await reqResp.json().catch(() => ({}));
        if (!reqResp.ok || !reqData.ok || !reqData.requestId || !reqData.pollSecret) {
          const msg = reqData.error || `发起连接失败（HTTP ${reqResp.status}）`;
          const st = reqResp.status === 429 ? "cooldown" : "error";
          if (reqResp.status === 429 && Number(reqData.retryAfterSec) > 0) {
            lastAutoPairDeniedAt = Date.now() - AUTO_PAIR_COOLDOWN_MS + Number(reqData.retryAfterSec) * 1000;
          }
          setPairingSnapshot(st, msg);
          return { ok: false, status: st, error: msg };
        }

        ctx.requestId = String(reqData.requestId);
        ctx.pollSecret = String(reqData.pollSecret);
        const expiresInSec = Math.max(15, Number(reqData.expiresInSec) || 60);
        const deadline = Date.now() + (expiresInSec + 5) * 1000;

        setPairingSnapshot("waiting", "请在 MiaoPic 桌面端点击「允许连接」…", {
          expiresInSec,
          endpointBase: base,
        });
        flashBadge(true, "…");
        if (notifyToast && tabId !== null && tabId !== undefined) {
          await notifyTabToast(tabId, "首次连接：请在 MiaoPic 桌面端点击「允许连接」…", "info");
        }

        while (!ctx.cancelled && Date.now() < deadline) {
          await sleep(PAIR_POLL_INTERVAL_MS);
          if (ctx.cancelled) break;

          let pollResp;
          try {
            pollResp = await fetchWithTimeout(
              `${base}/ingest/pair/poll`,
              {
                method: "POST",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify({
                  requestId: ctx.requestId,
                  pollSecret: ctx.pollSecret,
                }),
              },
              5000
            );
          } catch {
            continue;
          }

          const pollData = await pollResp.json().catch(() => ({}));
          if (!pollResp.ok || !pollData.ok) {
            continue;
          }

          if (pollData.status === "approved" && pollData.ingestToken) {
            const rawNextBase = normalizeEndpointBase(pollData.endpointBase || base);
            const nextBase = isLoopbackEndpoint(rawNextBase) ? rawNextBase : base;
            const nextToken = String(pollData.ingestToken).trim();
            await api.storageSet({
              ingestToken: nextToken,
              endpointBase: nextBase,
            });
            lastAutoPairDeniedAt = 0;
            setPairingSnapshot("approved", "已自动连接 MiaoPic", { endpointBase: nextBase });
            flashBadge(true, "OK");
            return { ok: true, status: "approved", token: nextToken, endpointBase: nextBase };
          }
          if (pollData.status === "denied") {
            lastAutoPairDeniedAt = Date.now();
            const msg = "桌面端已拒绝连接请求";
            setPairingSnapshot("denied", msg);
            flashBadge(false, "NO");
            return { ok: false, status: "denied", error: msg };
          }
          if (pollData.status === "expired") {
            const msg = "桌面端确认已超时，请重试连接";
            setPairingSnapshot("expired", msg);
            flashBadge(false, "ERR");
            return { ok: false, status: "expired", error: msg };
          }
        }

        if (ctx.cancelled) {
          return { ok: false, status: "cancelled", error: "已取消连接请求" };
        }
        const msg = "等待桌面端确认超时，请重试连接";
        setPairingSnapshot("expired", msg);
        flashBadge(false, "ERR");
        return { ok: false, status: "expired", error: msg };
      } catch (e) {
        const msg = `自动连接失败：${(e && e.message) || e}`;
        setPairingSnapshot("error", msg);
        return { ok: false, status: "error", error: msg };
      } finally {
        if (activePairing === ctx) {
          activePairing = null;
        }
      }
    };

    ctx.promise = run();
    activePairing = ctx;
    return ctx.promise;
  }

  async function ensurePaired({ tabId = null, forceReauth = false, failedToken = "" } = {}) {
    const current = await loadConfig();
    if (!forceReauth && current.token) {
      return { ok: true, base: current.base, token: current.token, cfg: current.cfg };
    }
    if (forceReauth) {
      if (current.token && failedToken && current.token !== failedToken) {
        return { ok: true, base: current.base, token: current.token, cfg: current.cfg };
      }
      if (current.token && (!activePairing || activePairing.cancelled)) {
        try {
          await api.storageSet({ ingestToken: "" });
        } catch {}
      }
    }
    const res = await startAutoPairing({
      tabId,
      notifyToast: tabId !== null && tabId !== undefined,
    });
    if (!res || !res.ok || !res.token) {
      return {
        ok: false,
        error: (res && res.error) || "尚未授权连接 MiaoPic，请在桌面端点击「允许连接」",
      };
    }
    const refreshed = await loadConfig();
    return {
      ok: true,
      base: (res.endpointBase && isLoopbackEndpoint(res.endpointBase)) ? res.endpointBase : refreshed.base,
      token: res.token,
      cfg: refreshed.cfg,
    };
  }

  async function fetchFolders(tabId = null, retryState = { auth: false, port: false }) {
    const auth = await ensurePaired({ tabId, forceReauth: false });
    if (!auth.ok) {
      return { ok: false, error: auth.error };
    }
    const { base, token } = auth;
    if (!isLoopbackEndpoint(base)) {
      return { ok: false, error: LOOPBACK_ONLY_ERROR };
    }
    try {
      const resp = await fetchWithTimeout(
        `${base}/ingest/folders`,
        {
          method: "GET",
          headers: { Authorization: `Bearer ${token}` },
        },
        LOCAL_FETCH_TIMEOUT_MS
      );
      const data = await resp.json().catch(() => ({}));
      if (!resp.ok) {
        if (resp.status === 401 && !retryState.auth) {
          const re = await ensurePaired({ tabId, forceReauth: true, failedToken: token });
          if (re.ok) return fetchFolders(tabId, { auth: true, port: retryState.port });
          return { ok: false, error: re.error || "采集密钥已失效，请重新授权连接" };
        }
        if (resp.status === 401) return { ok: false, error: "采集密钥已失效，请重新授权连接" };
        if (resp.status === 409) return { ok: false, error: data.error || "桌面端尚未打开素材库" };
        return { ok: false, error: data.error || `HTTP ${resp.status}` };
      }
      if (data.theme) {
        await persistDesktopTheme(data.theme);
      }
      return data;
    } catch {
      if (!retryState.port) {
        const rediscovered = await pingDesktop(undefined, { autoDiscover: true });
        if (rediscovered && rediscovered.ok && rediscovered.endpointBase && rediscovered.endpointBase !== base) {
          return fetchFolders(tabId, { auth: retryState.auth, port: true });
        }
      }
      return { ok: false, error: "无法连接本机 MiaoPic，请确认软件已启动" };
    }
  }

  async function createFolder({ name, parentId, reuseIfExists }, tabId = null, retryState = { auth: false, port: false }) {
    const auth = await ensurePaired({ tabId, forceReauth: false });
    if (!auth.ok) {
      return { ok: false, error: auth.error };
    }
    const { base, token } = auth;
    if (!isLoopbackEndpoint(base)) {
      return { ok: false, error: LOOPBACK_ONLY_ERROR };
    }
    try {
      const resp = await fetchWithTimeout(
        `${base}/ingest/folders`,
        {
          method: "POST",
          headers: {
            "Content-Type": "application/json",
            Authorization: `Bearer ${token}`,
          },
          body: JSON.stringify({
            name: String(name || "").trim(),
            parentId: parentId || null,
            reuseIfExists: Boolean(reuseIfExists),
          }),
        },
        LOCAL_FETCH_TIMEOUT_MS
      );
      const data = await resp.json().catch(() => ({}));
      if (!resp.ok) {
        if (resp.status === 401 && !retryState.auth) {
          const re = await ensurePaired({ tabId, forceReauth: true, failedToken: token });
          if (re.ok) return createFolder({ name, parentId, reuseIfExists }, tabId, { auth: true, port: retryState.port });
          return { ok: false, error: re.error || "采集密钥已失效，请重新授权连接" };
        }
        if (resp.status === 401) return { ok: false, error: "采集密钥已失效，请重新授权连接" };
        return { ok: false, error: data.error || `HTTP ${resp.status}` };
      }
      return data;
    } catch {
      if (!retryState.port) {
        const rediscovered = await pingDesktop(undefined, { autoDiscover: true });
        if (rediscovered && rediscovered.ok && rediscovered.endpointBase && rediscovered.endpointBase !== base) {
          return createFolder({ name, parentId, reuseIfExists }, tabId, { auth: retryState.auth, port: true });
        }
      }
      return { ok: false, error: "无法连接本机 MiaoPic，请确认软件已启动" };
    }
  }

  async function fetchImageAsBase64(imageUrl) {
    if (!imageUrl || imageUrl.startsWith("data:image/")) return imageUrl || null;
    const ctrl = typeof AbortController === "function" ? new AbortController() : null;
    const timer = ctrl
      ? setTimeout(() => {
          try { ctrl.abort(); } catch {}
        }, IMAGE_FETCH_TIMEOUT_MS)
      : null;
    try {
      const opts = { credentials: "include" };
      if (ctrl) opts.signal = ctrl.signal;
      const resp = await fetch(imageUrl, opts);
      if (!resp.ok) return null;
      const contentLen = Number(resp.headers.get("content-length") || 0);
      if (contentLen > MAX_CAPTURE_BYTES) return null;
      const blob = await resp.blob();
      if (!blob || blob.size === 0 || blob.size > MAX_CAPTURE_BYTES) return null;
      if (blob.type && !blob.type.startsWith("image/") && blob.type !== "application/octet-stream") {
        return null;
      }
      const buf = await blob.arrayBuffer();
      const mime = blob.type && blob.type.startsWith("image/") ? blob.type : "image/png";
      return `data:${mime};base64,${bytesToBase64(new Uint8Array(buf))}`;
    } catch {
      return null;
    } finally {
      if (timer) clearTimeout(timer);
    }
  }

  async function recordRecentFolders(folderIds) {
    if (!Array.isArray(folderIds) || folderIds.length === 0) return;
    const cfg = await api.storageGet(DEFAULT_SETTINGS);
    let recent = Array.isArray(cfg.recentFolderIds) ? cfg.recentFolderIds.slice() : [];
    for (let i = folderIds.length - 1; i >= 0; i--) {
      recent = pushRecentFolderId(recent, folderIds[i]);
    }
    await api.storageSet({ recentFolderIds: recent });
  }

  async function resolveTabBlobAsDataUri(blobUrl, originTabId) {
    if (!blobUrl || !String(blobUrl).startsWith("blob:")) return null;
    if (originTabId === undefined || originTabId === null) return null;
    try {
      const reply = await sendToTabSafe(originTabId, {
        type: "MIAOPIC_RESOLVE_BLOB_URL",
        blobUrl,
      });
      if (reply && reply.ok && typeof reply.dataUri === "string" && reply.dataUri.startsWith("data:")) {
        return reply.dataUri;
      }
    } catch {}
    return null;
  }

  async function captureImage(payload, originTabId = null) {
    let auth = await ensurePaired({ tabId: originTabId, forceReauth: false });
    if (!auth.ok) {
      return { ok: false, error: auth.error };
    }
    let { cfg, base, token } = auth;

    let imageBase64 = payload.imageBase64 || null;
    let resolvedUrl = payload.imageUrl || null;
    if (!imageBase64 && payload.imageUrl) {
      if (String(payload.imageUrl).startsWith("blob:")) {
        imageBase64 = await resolveTabBlobAsDataUri(payload.imageUrl, originTabId);
        if (!imageBase64 && !payload.fallbackUrl) {
          return { ok: false, error: "无法在页面上下文中读取 blob: 临时图片，请尝试使用区域截图采集" };
        }
      } else {
        imageBase64 = await fetchImageAsBase64(payload.imageUrl, payload.sourceUrl);
      }
      if (!imageBase64 && payload.fallbackUrl) {
        if (String(payload.fallbackUrl).startsWith("blob:")) {
          imageBase64 = await resolveTabBlobAsDataUri(payload.fallbackUrl, originTabId);
        } else {
          imageBase64 = await fetchImageAsBase64(payload.fallbackUrl, payload.sourceUrl);
        }
        if (!imageBase64) resolvedUrl = payload.fallbackUrl;
      }
    }

    const tags = Array.isArray(payload.tags)
      ? payload.tags.map((s) => String(s || "").trim()).filter(Boolean)
      : parseTagsInput(cfg.defaultTags);

    const targetFolderIds = [];
    const addFid = (id) => {
      const s = String(id || "").trim();
      if (s && !targetFolderIds.includes(s)) targetFolderIds.push(s);
    };
    if (payload.targetFolderId) addFid(payload.targetFolderId);
    if (Array.isArray(payload.targetFolderIds)) {
      for (const fid of payload.targetFolderIds) addFid(fid);
    }

    const body = {
      imageBase64,
      imageUrl: imageBase64 ? null : resolvedUrl,
      fileName: payload.fileName || null,
      sourceUrl: payload.sourceUrl || null,
      targetFolderId: targetFolderIds[0] || null,
      targetFolderIds,
      quiet: Boolean(payload.quiet),
      tags,
      note: payload.note || null,
      aiMetadata: payload.aiMetadata || null,
    };

    const sendCaptureOnce = async (targetBase, targetToken) => {
      if (!isLoopbackEndpoint(targetBase)) {
        throw new Error(LOOPBACK_ONLY_ERROR);
      }
      const resp = await fetchWithTimeout(
        `${targetBase}/ingest/web-capture`,
        {
          method: "POST",
          headers: {
            "Content-Type": "application/json",
            Authorization: `Bearer ${targetToken}`,
          },
          body: JSON.stringify(body),
        },
        CAPTURE_POST_TIMEOUT_MS
      );
      const data = await resp.json().catch(() => ({}));
      return { resp, data };
    };

    try {
      if (!isLoopbackEndpoint(base)) {
        return { ok: false, error: LOOPBACK_ONLY_ERROR };
      }
      let attempt;
      try {
        attempt = await sendCaptureOnce(base, token);
      } catch (firstErr) {
        const rediscovered = await pingDesktop(undefined, { autoDiscover: true });
        if (rediscovered && rediscovered.ok && rediscovered.endpointBase && rediscovered.endpointBase !== base) {
          base = rediscovered.endpointBase;
          attempt = await sendCaptureOnce(base, token);
        } else {
          throw firstErr;
        }
      }

      if (attempt.resp.status === 401) {
        const re = await ensurePaired({ tabId: originTabId, forceReauth: true, failedToken: token });
        if (!re.ok) {
          return { ok: false, error: re.error || "采集密钥已失效，请重新授权连接" };
        }
        base = re.base;
        token = re.token;
        attempt = await sendCaptureOnce(base, token);
      }

      const { resp, data } = attempt;
      if (!resp.ok) {
        if (resp.status === 401) return { ok: false, error: "采集密钥已失效，请重新授权连接" };
        if (resp.status === 413) return { ok: false, error: "图片超过 32MB 采集上限" };
        return { ok: false, error: data.error || `HTTP ${resp.status}` };
      }
      if (targetFolderIds.length > 0 && !payload.skipRecentRecord) {
        await recordRecentFolders(targetFolderIds);
      }
      return data;
    } catch (e) {
      return { ok: false, error: `无法连接本机 MiaoPic（${(e && e.message) || e}）` };
    }
  }

  async function resolveActiveTab(tab) {
    if (tab && tab.id !== undefined) return tab;
    const tabs = await api.tabsQuery({ active: true, currentWindow: true });
    return (tabs && tabs[0]) || null;
  }

  async function ensureContentScripts(tabId) {
    try {
      const ping = await api.tabsSendMessage(tabId, { type: "MIAOPIC_PING_CONTENT" });
      if (ping && ping.ok) return true;
    } catch {}
    await api.executeScript({
      target: { tabId },
      files: CONTENT_SCRIPT_FILES.slice(),
    });
    return true;
  }

  async function sendToTabSafe(tabId, message) {
    try {
      return await api.tabsSendMessage(tabId, message);
    } catch {
      try {
        await ensureContentScripts(tabId);
        return await api.tabsSendMessage(tabId, message);
      } catch (e) {
        return { ok: false, error: (e && e.message) || "当前页面不支持注入采集界面" };
      }
    }
  }

  async function notifyTabToast(tabId, text, kind) {
    if (tabId === undefined || tabId === null) return;
    await api.tabsSendMessage(tabId, { type: "MIAOPIC_SHOW_TOAST", text, kind }).catch(() => {});
  }

  async function startRegionCapture(tabInput) {
    const tab = await resolveActiveTab(tabInput);
    if (!tab || isRestrictedUrl(tab.url)) {
      return { ok: false, error: "浏览器内置页面不支持区域截图，请切换到普通网页" };
    }
    try {
      void pingDesktop();
      const screenshotDataUrl = await api.captureVisibleTab(tab.windowId, { format: "png" });
      if (!screenshotDataUrl) {
        return { ok: false, error: "未能截取当前网页画面" };
      }
      await ensureContentScripts(tab.id);
      const res = await sendToTabSafe(tab.id, {
        type: "MIAOPIC_START_REGION_CAPTURE",
        screenshotDataUrl,
        sourceUrl: tab.url || "",
        title: tab.title || "",
      });
      return res || { ok: true };
    } catch (e) {
      return { ok: false, error: `截图失败：${(e && e.message) || e}` };
    }
  }

  async function captureVisibleViewport(tabInput) {
    const tab = await resolveActiveTab(tabInput);
    if (!tab || isRestrictedUrl(tab.url)) {
      return { ok: false, error: "浏览器内置页面不支持可视范围采集，请切换到普通网页" };
    }
    try {
      void pingDesktop();
      const screenshotDataUrl = await api.captureVisibleTab(tab.windowId, { format: "png" });
      if (!screenshotDataUrl) {
        return { ok: false, error: "未能截取网页可视范围" };
      }
      const host = extractHostname(tab.url) || "page";
      const fileName = `viewport_${host.replace(/^www\./, "")}_${Date.now()}.png`;
      const res = await captureImage(
        {
          imageBase64: screenshotDataUrl,
          fileName,
          sourceUrl: tab.url || "",
          note: tab.title ? `${tab.title}（可视范围截图）` : "可视范围截图",
          quiet: false,
        },
        tab.id
      );
      flashBadge(Boolean(res && res.ok));
      if (res && res.ok) {
        await notifyTabToast(
          tab.id,
          res.duplicate ? "当前视口截图已在素材库中" : "已将可视范围截图存入 MiaoPic",
          "ok"
        );
      } else {
        await notifyTabToast(tab.id, (res && res.error) || "可视范围采集失败", "error");
      }
      return res;
    } catch (e) {
      const msg = `可视范围采集失败：${(e && e.message) || e}`;
      flashBadge(false);
      await notifyTabToast(tab.id, msg, "error");
      return { ok: false, error: msg };
    }
  }

  async function runBatchCaptureQueue({ tabId, items, targetFolderIds, tags, title, onProgress }) {
    const jobId = `job_${Date.now()}_${Math.random().toString(36).slice(2, 7)}`;
    const jobState = { cancelled: false };
    activeJobs.set(jobId, jobState);

    const list = Array.isArray(items) ? items : [];
    const total = list.length;
    let current = 0;
    let saved = 0;
    let duplicates = 0;
    let failed = 0;
    let cursor = 0;

    const report = (done) => {
      const payload = {
        jobId,
        title: title || "批量采集",
        total,
        current,
        saved,
        duplicates,
        failed,
        done: Boolean(done),
        cancelled: jobState.cancelled,
      };
      if (typeof onProgress === "function") onProgress(payload);
      if (tabId !== undefined && tabId !== null) {
        api.tabsSendMessage(tabId, { type: "MIAOPIC_BATCH_PROGRESS", progress: payload }).catch(() => {});
      }
    };

    if (total === 0) {
      activeJobs.delete(jobId);
      return { ok: false, jobId, error: "没有可采集的图片" };
    }

    const preAuth = await ensurePaired({ tabId, forceReauth: false });
    if (!preAuth.ok) {
      activeJobs.delete(jobId);
      return { ok: false, jobId, error: preAuth.error };
    }

    report(false);

    async function captureOne(item, quiet) {
      try {
        const res = await captureImage(
          {
            imageBase64: item.imageBase64 || null,
            imageUrl: item.imageUrl || item.url || null,
            fallbackUrl: item.fallbackUrl || "",
            fileName: item.fileName || guessFileName(item.imageUrl || item.url, "batch", item.format),
            sourceUrl: item.sourceUrl || "",
            note: item.note || "",
            aiMetadata: item.aiMetadata || null,
            targetFolderIds: Array.isArray(targetFolderIds) ? targetFolderIds : [],
            tags: Array.isArray(tags) ? tags : undefined,
            quiet,
            skipRecentRecord: true,
          },
          tabId
        );
        if (res && res.ok) {
          if (res.duplicate) duplicates++;
          else saved++;
        } else {
          failed++;
        }
      } catch {
        failed++;
      } finally {
        current++;
        report(false);
      }
    }

    try {
      // 前 total - 1 项并发静默入库，待所有并发 worker 完成后再顺序发送末项触发非静默桌面通知
      const headCount = Math.max(0, total - 1);
      async function worker() {
        while (true) {
          if (jobState.cancelled) return;
          const idx = cursor++;
          if (idx >= headCount) return;
          await captureOne(list[idx], true);
        }
      }

      const workers = [];
      const n = Math.min(BATCH_CONCURRENCY, headCount);
      for (let i = 0; i < n; i++) workers.push(worker());
      await Promise.all(workers);

      if (!jobState.cancelled && total > 0) {
        await captureOne(list[total - 1], false);
      }

      if (Array.isArray(targetFolderIds) && targetFolderIds.length > 0 && (saved > 0 || duplicates > 0)) {
        await recordRecentFolders(targetFolderIds);
      }

      report(true);
      flashBadge(saved > 0 || duplicates > 0 || failed === 0, saved > 0 ? String(saved) : undefined);
      return { ok: true, jobId, total, saved, duplicates, failed, cancelled: jobState.cancelled };
    } finally {
      activeJobs.delete(jobId);
    }
  }

  async function startBoardCapture(tabInput) {
    const tab = await resolveActiveTab(tabInput);
    if (!tab || isRestrictedUrl(tab.url)) {
      return { ok: false, error: "浏览器内置页面不支持画板采集，请切换到普通网页" };
    }
    try {
      await ensureContentScripts(tab.id);
      const scan = await sendToTabSafe(tab.id, { type: "MIAOPIC_SCAN_BOARD_IMAGES", minEdge: 150 });
      if (!scan || !scan.ok) {
        return { ok: false, error: (scan && scan.error) || "扫描画板图片失败" };
      }
      const images = Array.isArray(scan.images) ? scan.images : [];
      if (images.length === 0) {
        await notifyTabToast(tab.id, "当前页面未检测到符合尺寸（≥150px）的画板图片", "info");
        return { ok: false, error: "当前页面未检测到 ≥150px 的画板图片" };
      }

      const folderName = sanitizeFolderName(scan.pageTitle || tab.title, extractHostname(tab.url));
      const folderRes = await createFolder(
        {
          name: folderName,
          parentId: null,
          reuseIfExists: true,
        },
        tab.id
      );
      if (!folderRes || !folderRes.ok || !folderRes.folder) {
        const msg = (folderRes && folderRes.error) || "创建画板文件夹失败";
        await notifyTabToast(tab.id, msg, "error");
        return { ok: false, error: msg };
      }

      const folder = folderRes.folder;
      const label = folderRes.created
        ? `画板采集 → 新建「${folder.name}」`
        : `画板采集 → 复用「${folder.name}」`;

      // 等待队列完成以保持 MV3 Service Worker 生命周期存活并正确传播状态
      const batchRes = await runBatchCaptureQueue({
        tabId: tab.id,
        items: images,
        targetFolderIds: [folder.id],
        title: label,
      });
      return {
        ok: Boolean(batchRes && batchRes.ok),
        count: images.length,
        folder,
        saved: batchRes ? batchRes.saved : 0,
        duplicates: batchRes ? batchRes.duplicates : 0,
        failed: batchRes ? batchRes.failed : 0,
        cancelled: Boolean(batchRes && batchRes.cancelled),
        error: batchRes && !batchRes.ok ? batchRes.error : undefined,
      };
    } catch (e) {
      return { ok: false, error: `画板采集失败：${(e && e.message) || e}` };
    }
  }

  async function openBatchModal(tabInput) {
    const tab = await resolveActiveTab(tabInput);
    if (!tab || isRestrictedUrl(tab.url)) {
      return { ok: false, error: "浏览器内置页面不支持批量保存，请切换到普通网页" };
    }
    try {
      void pingDesktop();
      await ensureContentScripts(tab.id);
      const res = await sendToTabSafe(tab.id, { type: "MIAOPIC_OPEN_BATCH_MODAL" });
      return res || { ok: true };
    } catch (e) {
      return { ok: false, error: `无法打开批量保存弹窗：${(e && e.message) || e}` };
    }
  }

  if (api.contextMenus && api.contextMenus.onClicked) {
    api.contextMenus.onClicked.addListener(async (info, tab) => {
      if (info.menuItemId === "miaopic-capture-region") {
        const r = await startRegionCapture(tab);
        if (!r || !r.ok) flashBadge(false);
        return;
      }
      if (info.menuItemId === "miaopic-capture-visible") {
        await captureVisibleViewport(tab);
        return;
      }
      if (info.menuItemId === "miaopic-capture-board") {
        const r = await startBoardCapture(tab);
        if (!r || !r.ok) flashBadge(false);
        return;
      }
      if (info.menuItemId === "miaopic-capture-batch") {
        const r = await openBatchModal(tab);
        if (!r || !r.ok) flashBadge(false);
        return;
      }

      if (!info.srcUrl) return;
      let ctx = { sourceUrl: info.pageUrl || "", note: (tab && tab.title) || "", aiMetadata: null };
      if (tab && tab.id !== undefined) {
        try {
          const reply = await sendToTabSafe(tab.id, {
            type: "MIAOPIC_EXTRACT_FOR_URL",
            srcUrl: info.srcUrl,
          });
          if (reply && reply.ok && reply.context) ctx = reply.context;
        } catch {}
      }

      if (info.menuItemId === "miaopic-capture-image-folder" && tab && tab.id !== undefined) {
        const payload = {
          imageUrl: info.srcUrl,
          previewUrl: info.srcUrl,
          fileName: guessFileName(info.srcUrl, (ctx.aiMetadata && ctx.aiMetadata.generator) || "web_capture"),
          sourceUrl: ctx.sourceUrl || info.pageUrl || "",
          note: ctx.note || "",
          aiMetadata: ctx.aiMetadata || null,
        };
        await sendToTabSafe(tab.id, { type: "MIAOPIC_OPEN_FOLDER_PICKER", payload });
        return;
      }

      if (info.menuItemId === "miaopic-capture-image-direct") {
        const originTabId = tab && tab.id !== undefined ? tab.id : null;
        const res = await captureImage(
          {
            imageUrl: info.srcUrl,
            fileName: guessFileName(info.srcUrl, (ctx.aiMetadata && ctx.aiMetadata.generator) || "web_capture"),
            sourceUrl: ctx.sourceUrl || info.pageUrl || "",
            note: ctx.note || "",
            aiMetadata: ctx.aiMetadata || null,
          },
          originTabId
        );
        flashBadge(Boolean(res && res.ok));
        if (tab && tab.id !== undefined) {
          if (res && res.ok) {
            await notifyTabToast(tab.id, res.duplicate ? "图片已在 MiaoPic 素材库中" : "已存入 MiaoPic 素材库", "ok");
          } else {
            await notifyTabToast(tab.id, (res && res.error) || "采集失败", "error");
          }
        }
      }
    });
  }

  if (api.commands && api.commands.onCommand) {
    api.commands.onCommand.addListener(async (command) => {
      if (command === "capture-region") await startRegionCapture(null);
      else if (command === "capture-visible") await captureVisibleViewport(null);
      else if (command === "capture-board") await startBoardCapture(null);
      else if (command === "capture-batch") await openBatchModal(null);
    });
  }

  if (api.runtime && api.runtime.onMessage) {
    api.runtime.onMessage.addListener((msg, sender, sendResponse) => {
      if (!msg || !msg.type) return false;

      if (msg.type === "MIAOPIC_PING_DESKTOP") {
        pingDesktop(msg.endpointBase, {
          autoDiscover: msg.autoDiscover !== false,
        }).then(sendResponse);
        return true;
      }
      if (msg.type === "MIAOPIC_GET_PAIRING_STATE") {
        sendResponse(getPairingStateSnapshot());
        return false;
      }
      if (msg.type === "MIAOPIC_START_AUTO_PAIR") {
        startAutoPairing({
          overrideBase: msg.endpointBase || "",
          tabId: sender && sender.tab ? sender.tab.id : null,
          notifyToast: Boolean(msg.notifyToast),
        }).then(sendResponse);
        return true;
      }
      if (msg.type === "MIAOPIC_CANCEL_PAIRING") {
        cancelAutoPairing().then(sendResponse);
        return true;
      }
      if (msg.type === "MIAOPIC_SYNC_THEME") {
        pingDesktop().then((res) => {
          sendResponse({
            ok: Boolean(res && res.ok),
            theme: res && res.theme ? res.theme : null,
          });
        });
        return true;
      }
      if (msg.type === "MIAOPIC_GET_FOLDERS") {
        const tabId = sender && sender.tab ? sender.tab.id : null;
        fetchFolders(tabId).then(sendResponse);
        return true;
      }
      if (msg.type === "MIAOPIC_CREATE_FOLDER") {
        const tabId = sender && sender.tab ? sender.tab.id : null;
        createFolder(msg.payload || {}, tabId).then(sendResponse);
        return true;
      }
      if (msg.type === "MIAOPIC_CAPTURE_IMAGE") {
        const tabId = sender && sender.tab ? sender.tab.id : null;
        captureImage(msg.payload || {}, tabId).then(sendResponse);
        return true;
      }
      if (msg.type === "MIAOPIC_ACTION_REGION") {
        startRegionCapture(msg.tab || null).then(sendResponse);
        return true;
      }
      if (msg.type === "MIAOPIC_ACTION_VISIBLE") {
        captureVisibleViewport(msg.tab || null).then(sendResponse);
        return true;
      }
      if (msg.type === "MIAOPIC_ACTION_BOARD") {
        startBoardCapture(msg.tab || null).then(sendResponse);
        return true;
      }
      if (msg.type === "MIAOPIC_ACTION_BATCH") {
        openBatchModal(msg.tab || null).then(sendResponse);
        return true;
      }
      if (msg.type === "MIAOPIC_RUN_BATCH_CAPTURE") {
        const tabId = sender && sender.tab ? sender.tab.id : null;
        runBatchCaptureQueue({
          tabId,
          items: msg.items || [],
          targetFolderIds: msg.targetFolderIds || [],
          tags: msg.tags,
          title: msg.title || "批量保存图片",
        }).then(sendResponse);
        return true;
      }
      if (msg.type === "MIAOPIC_CANCEL_JOB") {
        const st = activeJobs.get(msg.jobId);
        if (st) st.cancelled = true;
        sendResponse({ ok: true });
        return false;
      }
      return false;
    });
  }
})();
