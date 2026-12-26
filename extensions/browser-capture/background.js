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
    pushRecentFolderId,
    guessFileName,
    parseTagsInput,
    bytesToBase64,
    sanitizeFolderName,
    extractHostname,
  } = globalThis.__MIAOPIC_WEBEXT__;

  const MAX_CAPTURE_BYTES = 24 * 1024 * 1024;
  const BATCH_CONCURRENCY = 3;
  const PING_TIMEOUT_MS = 5000;
  const LOCAL_FETCH_TIMEOUT_MS = 10000;
  const CAPTURE_POST_TIMEOUT_MS = 30000;
  const IMAGE_FETCH_TIMEOUT_MS = 20000;
  const activeJobs = new Map(); // jobId -> { cancelled: boolean }
  let badgeTimer = null;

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
    return {
      cfg,
      base: normalizeEndpointBase(cfg.endpointBase || DEFAULT_SETTINGS.endpointBase),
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

  async function pingDesktop(overrideBase) {
    const cfg = await api.storageGet(DEFAULT_SETTINGS);
    const base = normalizeEndpointBase(overrideBase || cfg.endpointBase || DEFAULT_SETTINGS.endpointBase);
    try {
      const resp = await fetchWithTimeout(`${base}/ingest/ping`, { method: "GET" }, PING_TIMEOUT_MS);
      const data = await resp.json().catch(() => ({}));
      if (!resp.ok || !data.ok) {
        return { ok: false, error: data.error || `HTTP ${resp.status}` };
      }
      if (data.theme) {
        await persistDesktopTheme(data.theme);
      }
      return data;
    } catch {
      return { ok: false, error: "未检测到本机 MiaoPic（请启动软件或检查端口配置）" };
    }
  }

  async function fetchFolders() {
    const { base, token } = await loadConfig();
    if (!token) {
      return { ok: false, error: "尚未配对，请在扩展弹窗粘贴 MiaoPic 配对码或采集密钥" };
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
        if (resp.status === 401) return { ok: false, error: "采集密钥无效，请重新复制配对码" };
        if (resp.status === 409) return { ok: false, error: data.error || "桌面端尚未打开素材库" };
        return { ok: false, error: data.error || `HTTP ${resp.status}` };
      }
      if (data.theme) {
        await persistDesktopTheme(data.theme);
      }
      return data;
    } catch {
      return { ok: false, error: "无法连接本机 MiaoPic，请确认软件已启动" };
    }
  }

  async function createFolder({ name, parentId, reuseIfExists }) {
    const { base, token } = await loadConfig();
    if (!token) {
      return { ok: false, error: "尚未配对，请先在扩展弹窗完成配对" };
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
        if (resp.status === 401) return { ok: false, error: "采集密钥无效，请重新配对" };
        return { ok: false, error: data.error || `HTTP ${resp.status}` };
      }
      return data;
    } catch {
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
    const { cfg, base, token } = await loadConfig();
    if (!token) {
      return { ok: false, error: "尚未配置采集密钥，请点击扩展图标粘贴 MiaoPic 配对码" };
    }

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

    try {
      const resp = await fetchWithTimeout(
        `${base}/ingest/web-capture`,
        {
          method: "POST",
          headers: {
            "Content-Type": "application/json",
            Authorization: `Bearer ${token}`,
          },
          body: JSON.stringify(body),
        },
        CAPTURE_POST_TIMEOUT_MS
      );
      const data = await resp.json().catch(() => ({}));
      if (!resp.ok) {
        if (resp.status === 401) return { ok: false, error: "采集密钥无效，请重新复制配对码" };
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
      const res = await captureImage({
        imageBase64: screenshotDataUrl,
        fileName,
        sourceUrl: tab.url || "",
        note: tab.title ? `${tab.title}（可视范围截图）` : "可视范围截图",
        quiet: false,
      });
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
      const folderRes = await createFolder({
        name: folderName,
        parentId: null,
        reuseIfExists: true,
      });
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
        pingDesktop(msg.endpointBase).then(sendResponse);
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
        fetchFolders().then(sendResponse);
        return true;
      }
      if (msg.type === "MIAOPIC_CREATE_FOLDER") {
        createFolder(msg.payload || {}).then(sendResponse);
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
