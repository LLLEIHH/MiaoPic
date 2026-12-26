// 跨浏览器 WebExtension 兼容层 + 纯工具函数（同时支持 Chrome/Edge MV3 Service Worker、Firefox MV3 Background、Content Script 与 Popup）
(function (root) {
  if (root.__MIAOPIC_WEBEXT__) return;

  const hasBrowserNs = typeof root.browser !== "undefined" && root.browser && root.browser.runtime;
  const raw = hasBrowserNs ? root.browser : (typeof root.chrome !== "undefined" ? root.chrome : null);

  const DEFAULT_SETTINGS = Object.freeze({
    endpointBase: "http://127.0.0.1:47821",
    ingestToken: "",
    defaultTags: "参考",
    dragCaptureGlobalEnabled: true,
    dragDisabledHosts: [],
    hoverBadgeEnabled: false,
    recentFolderIds: [],
    desktopTheme: null,
  });

  const DISCOVERY_PORTS = Object.freeze([47821, 47822, 47823, 47824, 47825]);

  const CONTENT_SCRIPT_FILES = Object.freeze([
    "shared/webext.js",
    "shared/theme.js",
    "adapters/midjourney.js",
    "adapters/jimeng.js",
    "adapters/keling.js",
    "adapters/generic.js",
    "adapters/registry.js",
    "shared/image-scanner.js",
    "shared/folder-tree-ui.js",
    "content/toast.js",
    "content/drag-capture.js",
    "content/screenshot-overlay.js",
    "content/batch-modal.js",
    "content/main.js",
  ]);

  const MAX_RECENT_FOLDERS = 6;

  function lastErrorMessage() {
    const err = raw && raw.runtime && raw.runtime.lastError;
    return err ? String(err.message || err) : "";
  }

  function invoke(fn, ctx, args) {
    if (typeof fn !== "function") {
      return Promise.reject(new Error("WebExtension API 不可用"));
    }
    if (hasBrowserNs) {
      try {
        return Promise.resolve(fn.apply(ctx, args));
      } catch (e) {
        return Promise.reject(e);
      }
    }
    return new Promise((resolve, reject) => {
      try {
        let settled = false;
        const cb = (res) => {
          if (settled) return;
          settled = true;
          const errMsg = lastErrorMessage();
          if (errMsg) reject(new Error(errMsg));
          else resolve(res);
        };
        const ret = fn.apply(ctx, args.concat(cb));
        if (ret && typeof ret.then === "function") {
          ret.then(
            (v) => {
              if (!settled) {
                settled = true;
                resolve(v);
              }
            },
            (e) => {
              if (!settled) {
                settled = true;
                reject(e);
              }
            }
          );
        }
      } catch (e) {
        reject(e);
      }
    });
  }

  const api = {
    raw,
    isFirefox: hasBrowserNs,
    get runtime() {
      return raw ? raw.runtime : null;
    },
    get contextMenus() {
      return raw ? raw.contextMenus : null;
    },
    get commands() {
      return raw ? raw.commands : null;
    },
    get action() {
      return raw ? raw.action : null;
    },
    storageGet(defaults) {
      if (!raw || !raw.storage || !raw.storage.local) {
        return Promise.resolve(Object.assign({}, DEFAULT_SETTINGS, defaults || {}));
      }
      return invoke(raw.storage.local.get, raw.storage.local, [defaults ?? DEFAULT_SETTINGS]).then(
        (items) => Object.assign({}, DEFAULT_SETTINGS, items || {})
      );
    },
    storageSet(patch) {
      if (!raw || !raw.storage || !raw.storage.local) {
        return Promise.resolve();
      }
      return invoke(raw.storage.local.set, raw.storage.local, [patch || {}]);
    },
    storageOnChanged(listener) {
      if (raw && raw.storage && raw.storage.onChanged) {
        raw.storage.onChanged.addListener(listener);
      }
    },
    sendMessage(message) {
      if (!raw || !raw.runtime) {
        return Promise.reject(new Error("扩展后台未就绪"));
      }
      return invoke(raw.runtime.sendMessage, raw.runtime, [message]);
    },
    tabsQuery(queryInfo) {
      if (!raw || !raw.tabs) return Promise.resolve([]);
      return invoke(raw.tabs.query, raw.tabs, [queryInfo || { active: true, currentWindow: true }]);
    },
    tabsSendMessage(tabId, message) {
      if (!raw || !raw.tabs) return Promise.reject(new Error("Tabs API 不可用"));
      return invoke(raw.tabs.sendMessage, raw.tabs, [tabId, message]);
    },
    captureVisibleTab(windowId, options) {
      if (!raw || !raw.tabs || typeof raw.tabs.captureVisibleTab !== "function") {
        return Promise.reject(new Error("当前浏览器不支持 captureVisibleTab"));
      }
      return invoke(raw.tabs.captureVisibleTab, raw.tabs, [windowId, options || { format: "png" }]);
    },
    executeScript(injection) {
      if (!raw || !raw.scripting || typeof raw.scripting.executeScript !== "function") {
        return Promise.reject(new Error("Scripting API 不可用"));
      }
      return invoke(raw.scripting.executeScript, raw.scripting, [injection]);
    },
    contextMenusRemoveAll() {
      if (!raw || !raw.contextMenus) return Promise.resolve();
      return invoke(raw.contextMenus.removeAll, raw.contextMenus, []);
    },
    contextMenusCreate(props) {
      if (!raw || !raw.contextMenus) return;
      try {
        raw.contextMenus.create(props, () => {
          void lastErrorMessage();
        });
      } catch {}
    },
    setBadge(text, color) {
      if (!raw || !raw.action) return;
      try {
        if (color && raw.action.setBadgeBackgroundColor) {
          raw.action.setBadgeBackgroundColor({ color });
        }
        if (raw.action.setBadgeText) {
          raw.action.setBadgeText({ text: text || "" });
        }
      } catch {}
    },
  };

  function normalizeHostname(rawHost) {
    return String(rawHost || "")
      .trim()
      .toLowerCase()
      .replace(/\.+$/, "");
  }

  function extractHostname(urlStr) {
    try {
      return normalizeHostname(new URL(urlStr).hostname);
    } catch {
      return "";
    }
  }

  function isRestrictedUrl(urlStr) {
    const s = String(urlStr || "").trim().toLowerCase();
    if (!s) return true;
    if (!s.startsWith("http://") && !s.startsWith("https://")) return true;
    if (
      s.startsWith("https://chrome.google.com/webstore") ||
      s.startsWith("https://chromewebstore.google.com") ||
      s.startsWith("https://microsoftedge.microsoft.com/addons") ||
      s.startsWith("https://addons.mozilla.org")
    ) {
      return true;
    }
    return false;
  }

  function normalizeEndpointBase(rawUrl) {
    const trimmed = String(rawUrl || "").trim().replace(/\/+$/, "");
    if (!trimmed) return DEFAULT_SETTINGS.endpointBase;
    return trimmed.replace(/\/ingest\/(web-capture|ping|folders|pair\/(request|poll|cancel))$/i, "");
  }

  function isLoopbackEndpoint(rawUrl) {
    const trimmed = String(rawUrl || "").trim();
    if (!trimmed) return false;
    try {
      const u = new URL(normalizeEndpointBase(trimmed));
      if (u.username || u.password) return false;
      const host = String(u.hostname || "").toLowerCase();
      return (u.protocol === "http:" || u.protocol === "https:") &&
        (host === "127.0.0.1" || host === "localhost" || host === "::1" || host === "[::1]");
    } catch {
      return false;
    }
  }

  function buildCandidateEndpointBases(preferredBase) {
    const primary = normalizeEndpointBase(preferredBase || DEFAULT_SETTINGS.endpointBase);
    const list = [primary];
    if (!isLoopbackEndpoint(primary)) return list;
    for (const port of DISCOVERY_PORTS) {
      const cand = `http://127.0.0.1:${port}`;
      if (!list.includes(cand)) list.push(cand);
    }
    return list;
  }

  function detectBrowserName(userAgent, isFirefox) {
    const ua = String(userAgent || "");
    if (isFirefox || /firefox\//i.test(ua)) return "Mozilla Firefox";
    if (/edg(?:e|a|ios)?\//i.test(ua)) return "Microsoft Edge";
    if (/opr\/|opera/i.test(ua)) return "Opera";
    if (/vivaldi\//i.test(ua)) return "Vivaldi";
    if (/brave/i.test(ua)) return "Brave";
    if (/chrome\//i.test(ua)) return "Google Chrome";
    return "浏览器扩展";
  }

  function parsePairingCode(rawInput) {
    const s = String(rawInput || "").trim();
    if (!s) return null;

    if (s.toLowerCase().startsWith("miaopic-pair://")) {
      try {
        const u = new URL(s);
        const ep = u.searchParams.get("endpoint") || u.searchParams.get("endpointBase") || "";
        const tok = u.searchParams.get("token") || u.searchParams.get("ingestToken") || "";
        if (!tok.trim()) return null;
        const endpointBase = normalizeEndpointBase(ep || DEFAULT_SETTINGS.endpointBase);
        if (!isLoopbackEndpoint(endpointBase)) return null;
        return {
          endpointBase,
          ingestToken: tok.trim(),
        };
      } catch {
        return null;
      }
    }

    if (s.startsWith("{")) {
      try {
        const obj = JSON.parse(s);
        const tok = String(obj.ingestToken || obj.token || "").trim();
        if (!tok) return null;
        const ep = String(obj.endpointBase || obj.endpoint || DEFAULT_SETTINGS.endpointBase);
        const endpointBase = normalizeEndpointBase(ep);
        if (!isLoopbackEndpoint(endpointBase)) return null;
        return {
          endpointBase,
          ingestToken: tok,
        };
      } catch {
        return null;
      }
    }

    if (/^mp_ing_[a-zA-Z0-9_-]{6,}$/.test(s)) {
      return {
        endpointBase: null,
        ingestToken: s,
      };
    }

    return null;
  }

  function getDragMode(settings, hostname) {
    const cfg = settings || DEFAULT_SETTINGS;
    if (cfg.dragCaptureGlobalEnabled === false) return "global_off";
    const host = normalizeHostname(hostname);
    if (!host) return "on";
    const disabled = Array.isArray(cfg.dragDisabledHosts) ? cfg.dragDisabledHosts : [];
    const hit = disabled.some((h) => normalizeHostname(h) === host);
    return hit ? "site_off" : "on";
  }

  function applyDragMode(settings, hostname, mode) {
    const cfg = settings || DEFAULT_SETTINGS;
    const host = normalizeHostname(hostname);
    const list = Array.isArray(cfg.dragDisabledHosts)
      ? cfg.dragDisabledHosts.map(normalizeHostname).filter(Boolean)
      : [];
    const uniqueSet = new Set(list);

    if (mode === "global_off") {
      return {
        dragCaptureGlobalEnabled: false,
        dragDisabledHosts: Array.from(uniqueSet),
      };
    }
    if (mode === "site_off") {
      if (host) uniqueSet.add(host);
      return {
        dragCaptureGlobalEnabled: true,
        dragDisabledHosts: Array.from(uniqueSet),
      };
    }
    if (host) uniqueSet.delete(host);
    return {
      dragCaptureGlobalEnabled: true,
      dragDisabledHosts: Array.from(uniqueSet),
    };
  }

  function pushRecentFolderId(existingIds, folderId) {
    const id = String(folderId || "").trim();
    if (!id) return Array.isArray(existingIds) ? existingIds.slice(0, MAX_RECENT_FOLDERS) : [];
    const next = [id];
    for (const item of Array.isArray(existingIds) ? existingIds : []) {
      const s = String(item || "").trim();
      if (s && s !== id) next.push(s);
      if (next.length >= MAX_RECENT_FOLDERS) break;
    }
    return next;
  }

  function sanitizeFolderName(title, hostname) {
    let cleaned = String(title || "")
      .replace(/[\u0000-\u001f\u007f]/g, " ")
      .replace(/[\\/:*?"<>|]/g, " ")
      .replace(/\s+/g, " ")
      .trim()
      .replace(/^\.+|\.+$/g, "")
      .trim();

    if (cleaned.length > 80) {
      cleaned = cleaned.slice(0, 80).trim().replace(/\.+$/, "");
    }
    if (cleaned) return cleaned;

    const host = normalizeHostname(hostname).replace(/^www\./, "");
    const hostClean = host.replace(/[\\/:*?"<>|]/g, "_").slice(0, 64);
    return hostClean || "网页画板";
  }

  function formatFromUrlOrMime(urlStr, mime) {
    const m = String(mime || "").toLowerCase();
    if (m.includes("png")) return "PNG";
    if (m.includes("jpeg") || m.includes("jpg")) return "JPG";
    if (m.includes("webp")) return "WEBP";
    if (m.includes("gif")) return "GIF";
    if (m.includes("avif")) return "AVIF";
    if (m.includes("svg")) return "SVG";

    const s = String(urlStr || "");
    if (s.startsWith("data:image/")) {
      const dm = s.slice(11, 32).split(/[;,]/)[0].toLowerCase();
      if (dm === "jpeg") return "JPG";
      if (dm === "svg+xml") return "SVG";
      if (dm) return dm.toUpperCase();
    }
    try {
      const u = new URL(s, "https://example.invalid");
      const fmtParam = (u.searchParams.get("format") || u.searchParams.get("fm") || "").toLowerCase();
      if (fmtParam) {
        if (fmtParam === "jpeg") return "JPG";
        if (/^(png|jpg|webp|gif|avif|svg)$/.test(fmtParam)) return fmtParam.toUpperCase();
      }
      const match = u.pathname.match(/\.([a-z0-9]{2,5})$/i);
      if (match) {
        const ext = match[1].toLowerCase();
        if (ext === "jpeg" || ext === "jpg" || ext === "jfif") return "JPG";
        if (ext === "png" || ext === "webp" || ext === "gif" || ext === "avif" || ext === "svg") {
          return ext.toUpperCase();
        }
      }
    } catch {}
    return "IMG";
  }

  function guessFileName(urlStr, fallbackPrefix, extHint) {
    const prefix = String(fallbackPrefix || "web_capture").replace(/[\\/:*?"<>|\s]+/g, "_");
    try {
      if (urlStr && !String(urlStr).startsWith("data:")) {
        const u = new URL(urlStr);
        const last = decodeURIComponent(u.pathname.split("/").filter(Boolean).pop() || "");
        if (/\.(png|jpe?g|webp|gif|avif|svg)$/i.test(last)) {
          return last.replace(/[\\/:*?"<>|]/g, "_").slice(0, 120);
        }
      }
    } catch {}
    const fmt = String(extHint || formatFromUrlOrMime(urlStr)).toLowerCase();
    const ext = fmt === "img" ? "png" : (fmt === "jpeg" ? "jpg" : fmt);
    return `${prefix}_${Date.now()}.${ext}`;
  }

  function compareFolders(a, b) {
    const sa = String(a.sortOrder || "");
    const sb = String(b.sortOrder || "");
    if (sa !== sb) return sa < sb ? -1 : 1;
    return String(a.name || "").localeCompare(String(b.name || ""), "zh-CN");
  }

  function buildFolderTree(flatFolders) {
    const list = Array.isArray(flatFolders) ? flatFolders : [];
    const byId = new Map();
    for (const f of list) {
      if (!f || !f.id) continue;
      byId.set(f.id, {
        id: f.id,
        parentId: f.parentId || null,
        name: String(f.name || ""),
        path: String(f.path || "/"),
        sortOrder: String(f.sortOrder || ""),
        color: f.color || null,
        icon: f.icon || null,
        assetCount: Number(f.assetCount || 0),
        children: [],
        depth: 0,
      });
    }

    const roots = [];
    for (const node of byId.values()) {
      if (node.parentId && byId.has(node.parentId) && node.parentId !== node.id) {
        byId.get(node.parentId).children.push(node);
      } else {
        roots.push(node);
      }
    }

    const sortRec = (nodes, depth) => {
      nodes.sort(compareFolders);
      for (const n of nodes) {
        n.depth = depth;
        sortRec(n.children, depth + 1);
      }
    };
    sortRec(roots, 0);
    return roots;
  }

  function filterFolderTree(tree, query) {
    const trimmedQuery = String(query || "").trim();
    const lowerQuery = trimmedQuery.toLowerCase();
    let hasExactMatch = false;
    const expandedIds = new Set();

    const scanExact = (nodes) => {
      for (const n of nodes || []) {
        if (lowerQuery && String(n.name || "").trim().toLowerCase() === lowerQuery) {
          hasExactMatch = true;
        }
        if (n.children && n.children.length) scanExact(n.children);
      }
    };
    scanExact(tree);

    if (!lowerQuery) {
      return {
        nodes: Array.isArray(tree) ? tree : [],
        hasExactMatch: false,
        trimmedQuery: "",
        expandedIds,
      };
    }

    const filterRec = (nodes) => {
      const out = [];
      for (const n of nodes || []) {
        const selfMatch = String(n.name || "").toLowerCase().includes(lowerQuery);
        const matchedChildren = filterRec(n.children || []);
        if (selfMatch || matchedChildren.length > 0) {
          if (matchedChildren.length > 0) {
            expandedIds.add(n.id);
          }
          out.push(Object.assign({}, n, {
            children: selfMatch && matchedChildren.length === 0 ? (n.children || []) : matchedChildren,
            _matched: selfMatch,
          }));
        }
      }
      return out;
    };

    return {
      nodes: filterRec(tree),
      hasExactMatch,
      trimmedQuery,
      expandedIds,
    };
  }

  function parseTagsInput(raw) {
    return String(raw || "")
      .split(/[,，;\n]+/)
      .map((s) => s.trim())
      .filter(Boolean);
  }

  const B64_ALPHABET = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  const B64_CODES = new Uint8Array(64);
  for (let i = 0; i < 64; i++) B64_CODES[i] = B64_ALPHABET.charCodeAt(i);
  const ASCII_DECODER = typeof TextDecoder === "function" ? new TextDecoder("ascii") : null;

  function bytesToBase64(input) {
    if (!input) return "";
    const bytes = input instanceof Uint8Array
      ? input
      : (ArrayBuffer.isView(input)
          ? new Uint8Array(input.buffer, input.byteOffset, input.byteLength)
          : new Uint8Array(input));
    const len = bytes.length;
    if (len === 0) return "";

    const outLen = Math.ceil(len / 3) * 4;
    const out = new Uint8Array(outLen);
    let i = 0;
    let o = 0;
    const fullEnd = len - (len % 3);
    for (; i < fullEnd; i += 3) {
      const n = (bytes[i] << 16) | (bytes[i + 1] << 8) | bytes[i + 2];
      out[o++] = B64_CODES[(n >>> 18) & 63];
      out[o++] = B64_CODES[(n >>> 12) & 63];
      out[o++] = B64_CODES[(n >>> 6) & 63];
      out[o++] = B64_CODES[n & 63];
    }
    const rem = len - fullEnd;
    if (rem === 1) {
      const n = bytes[i];
      out[o++] = B64_CODES[n >>> 2];
      out[o++] = B64_CODES[(n & 3) << 4];
      out[o++] = 61;
      out[o++] = 61;
    } else if (rem === 2) {
      const n = (bytes[i] << 8) | bytes[i + 1];
      out[o++] = B64_CODES[n >>> 10];
      out[o++] = B64_CODES[(n >>> 4) & 63];
      out[o++] = B64_CODES[(n & 15) << 2];
      out[o++] = 61;
    }
    if (ASCII_DECODER) {
      return ASCII_DECODER.decode(out);
    }
    const parts = [];
    const chunk = 8192;
    for (let j = 0; j < outLen; j += chunk) {
      parts.push(String.fromCharCode.apply(null, out.subarray(j, Math.min(j + chunk, outLen))));
    }
    return parts.join("");
  }

  function computeFloatingPanelPosition(opts) {
    const cfg = opts || {};
    const vw = Math.max(180, Number.isFinite(cfg.viewportWidth) ? cfg.viewportWidth : 1280);
    const vh = Math.max(220, Number.isFinite(cfg.viewportHeight) ? cfg.viewportHeight : 720);
    const margin = Number.isFinite(cfg.margin) ? cfg.margin : 12;
    const gap = Number.isFinite(cfg.gap) ? cfg.gap : 18;
    const allowFullHeight = Boolean(cfg.allowFullHeight);
    const preserveTop = Boolean(cfg.preserveTop);
    const rawW = Number.isFinite(cfg.panelWidth) ? cfg.panelWidth : 304;
    const rawH = Number.isFinite(cfg.panelHeight) ? cfg.panelHeight : 540;
    const panelW = Math.min(rawW, Math.max(160, vw - margin * 2));
    const maxHeight = allowFullHeight ? vh : Math.max(200, vh - margin * 2);
    const panelH = Math.min(rawH, maxHeight);
    const marginY = allowFullHeight
      ? Math.min(margin, Math.max(0, Math.floor((vh - panelH) / 2)))
      : margin;

    const maxLeft = Math.max(margin, vw - panelW - margin);
    const maxTop = Math.max(marginY, vh - panelH - marginY);
    const minPinnedTop = allowFullHeight ? 0 : marginY;
    const clamp = (v, lo, hi) => Math.min(Math.max(v, lo), hi);

    if (!Number.isFinite(cfg.anchorX) || !Number.isFinite(cfg.anchorY)) {
      const top =
        preserveTop && Number.isFinite(cfg.currentTop)
          ? clamp(cfg.currentTop, minPinnedTop, maxTop)
          : clamp((vh - panelH) / 2, marginY, maxTop);
      return {
        left: Math.round(clamp((vw - panelW) / 2, margin, maxLeft)),
        top: Math.round(top),
        width: Math.round(panelW),
        height: Math.round(panelH),
        placement: "center",
      };
    }

    const ax = cfg.anchorX;
    const ay = cfg.anchorY;
    const dx = Number.isFinite(cfg.deltaX) ? cfg.deltaX : 0;

    let left;
    let placement;
    if (dx < -6) {
      const leftCand = ax - gap - panelW;
      if (leftCand >= margin) {
        left = leftCand;
        placement = "left";
      } else {
        left = ax + gap;
        placement = "right";
      }
    } else {
      const rightCand = ax + gap;
      if (rightCand + panelW <= vw - margin) {
        left = rightCand;
        placement = "right";
      } else {
        left = ax - gap - panelW;
        placement = "left";
      }
    }

    left = clamp(left, margin, maxLeft);
    const preferredTop = ay - Math.min(150, Math.round(panelH * 0.34));
    const top =
      preserveTop && Number.isFinite(cfg.currentTop)
        ? clamp(cfg.currentTop, minPinnedTop, maxTop)
        : clamp(preferredTop, marginY, maxTop);

    return {
      left: Math.round(left),
      top: Math.round(top),
      width: Math.round(panelW),
      height: Math.round(panelH),
      placement,
    };
  }

  const exported = {
    api,
    DEFAULT_SETTINGS,
    DISCOVERY_PORTS,
    CONTENT_SCRIPT_FILES,
    MAX_RECENT_FOLDERS,
    normalizeHostname,
    extractHostname,
    isRestrictedUrl,
    normalizeEndpointBase,
    isLoopbackEndpoint,
    buildCandidateEndpointBases,
    detectBrowserName,
    parsePairingCode,
    getDragMode,
    applyDragMode,
    pushRecentFolderId,
    sanitizeFolderName,
    formatFromUrlOrMime,
    guessFileName,
    buildFolderTree,
    filterFolderTree,
    parseTagsInput,
    bytesToBase64,
    computeFloatingPanelPosition,
  };

  root.__MIAOPIC_WEBEXT__ = exported;
  if (typeof module !== "undefined" && module.exports) {
    module.exports = exported;
  }
})(typeof globalThis !== "undefined" ? globalThis : self);
