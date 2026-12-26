// 网页图片扫描器：提取 <img>、srcset 最高清候选、懒加载属性、CSS 背景大图及常见图床高清原图升级
(function (root) {
  if (root.__MIAOPIC_SCANNER__) return;

  const WEBEXT = root.__MIAOPIC_WEBEXT__ || {};
  const LAZY_ATTRS = [
    "data-hi-res-src",
    "data-original",
    "data-actualsrc",
    "data-src",
    "data-lazy-src",
    "data-url",
    "data-echo",
  ];

  function resolveAbsoluteUrl(raw, baseHref) {
    const s = String(raw || "").trim();
    if (!s || s === "#" || /^javascript:/i.test(s)) return "";
    if (s.startsWith("data:") || s.startsWith("blob:")) return s;
    try {
      const u = new URL(s, baseHref || (root.location ? root.location.href : "https://example.invalid"));
      if (u.protocol !== "http:" && u.protocol !== "https:") return "";
      return u.href;
    } catch {
      return "";
    }
  }

  function parseBestSrcset(srcset, baseHref) {
    const raw = String(srcset || "").trim();
    if (!raw) return { url: "", score: 0 };
    const len = raw.length;
    const isSpace = (ch) => ch === " " || ch === "\t" || ch === "\n" || ch === "\r" || ch === "\f";
    let i = 0;
    let bestUrl = "";
    let bestScore = -1;

    // 遵循 WHATWG HTML srcset 词法扫描规范：URL 内部逗号（如 /width=1920,quality=85/ 或 auto=format,compress）不截断
    while (i < len) {
      while (i < len && (isSpace(raw[i]) || raw[i] === ",")) i++;
      if (i >= len) break;

      const urlStart = i;
      while (i < len && !isSpace(raw[i])) i++;
      let rawUrl = raw.slice(urlStart, i);
      let hasTrailingSep = false;
      while (rawUrl.endsWith(",")) {
        rawUrl = rawUrl.slice(0, -1);
        hasTrailingSep = true;
      }

      const descriptors = [];
      if (!hasTrailingSep) {
        while (i < len && isSpace(raw[i])) i++;
        let descStart = i;
        let inParens = false;
        while (i < len) {
          const ch = raw[i];
          if (inParens) {
            if (ch === ")") inParens = false;
            i++;
          } else if (ch === "(") {
            inParens = true;
            i++;
          } else if (ch === ",") {
            const tok = raw.slice(descStart, i).trim();
            if (tok) descriptors.push(tok);
            i++;
            break;
          } else if (isSpace(ch)) {
            const tok = raw.slice(descStart, i).trim();
            if (tok) descriptors.push(tok);
            while (i < len && isSpace(raw[i])) i++;
            descStart = i;
          } else {
            i++;
          }
        }
        if (i >= len && descStart < len) {
          const tok = raw.slice(descStart, len).trim();
          if (tok) descriptors.push(tok);
        }
      }

      const url = resolveAbsoluteUrl(rawUrl, baseHref);
      if (!url) continue;
      let score = 1;
      for (const rawDesc of descriptors) {
        const desc = rawDesc.toLowerCase();
        if (/^\d+(?:\.\d+)?w$/.test(desc)) {
          score = parseFloat(desc) || 1;
          break;
        }
        if (/^\d+(?:\.\d+)?x$/.test(desc)) {
          score = (parseFloat(desc) || 1) * 1000;
          break;
        }
      }
      if (score >= bestScore) {
        bestScore = score;
        bestUrl = url;
      }
    }
    return { url: bestUrl, score: Math.max(0, bestScore) };
  }

  function upgradeHighResUrl(rawUrl) {
    const urlStr = String(rawUrl || "").trim();
    if (!urlStr || urlStr.startsWith("data:") || urlStr.startsWith("blob:")) {
      return { url: urlStr, fallbackUrl: "" };
    }
    try {
      const u = new URL(urlStr);
      const host = u.hostname.toLowerCase();

      // 花瓣网：去除 _fw236 / _fw480 / _fw658webp / _sq75 等缩略后缀
      if (/(hbimg\.huabanimg\.com|gd-hbimg\.huaban\.com|hbimg\.huaban\.com)$/i.test(host)) {
        const stripped = u.pathname.replace(/_(?:fw|sq|sf|sm)\d+(?:webp|jpg|png)?$/i, "");
        if (stripped !== u.pathname) {
          const next = new URL(u.href);
          next.pathname = stripped;
          return { url: next.href, fallbackUrl: urlStr };
        }
      }

      // Pinterest：236x / 474x / 564x / 736x -> originals
      if (host === "i.pinimg.com") {
        const upgraded = u.pathname.replace(/^\/(?:\d+x(?:\d+)?|originals_preview)\//i, "/originals/");
        if (upgraded !== u.pathname) {
          const next = new URL(u.href);
          next.pathname = upgraded;
          return { url: next.href, fallbackUrl: urlStr };
        }
      }

      // Twitter / X：name=small|medium|large|900x900|... -> name=orig
      if (host === "pbs.twimg.com" && u.pathname.startsWith("/media/")) {
        const curName = (u.searchParams.get("name") || "").toLowerCase();
        if (curName !== "orig") {
          const next = new URL(u.href);
          next.searchParams.set("name", "orig");
          return { url: next.href, fallbackUrl: urlStr };
        }
      }
    } catch {}
    return { url: urlStr, fallbackUrl: "" };
  }

  function isLikelyImageLink(href) {
    return /\.(png|jpe?g|webp|gif|avif)(?:[?#]|$)/i.test(String(href || ""));
  }

  function isTinyPlaceholderDataUri(urlStr) {
    const s = String(urlStr || "");
    if (!s.startsWith("data:")) return false;
    if (s.startsWith("data:image/svg+xml") && s.length < 600) return true;
    if (s.length < 180) return true;
    return false;
  }

  function extractCssBgUrls(bgValue, baseHref) {
    const out = [];
    const re = /url\(\s*(['"]?)(.*?)\1\s*\)/gi;
    let m;
    while ((m = re.exec(String(bgValue || ""))) !== null) {
      const url = resolveAbsoluteUrl(m[2], baseHref);
      if (url && !isTinyPlaceholderDataUri(url)) out.push(url);
    }
    return out;
  }

  function normalizeDedupKey(urlStr) {
    const s = String(urlStr || "").trim();
    if (s.startsWith("data:")) return s.slice(0, 160) + ":" + s.length;
    try {
      const u = new URL(s);
      u.hash = "";
      return u.href;
    } catch {
      return s;
    }
  }

  function bestUrlForImgElement(img, baseHref) {
    let candidates = [];

    // 1. <picture><source srcset>
    const picture = img.closest ? img.closest("picture") : null;
    if (picture) {
      for (const source of picture.querySelectorAll("source[srcset]")) {
        const best = parseBestSrcset(source.getAttribute("srcset"), baseHref);
        if (best.url) candidates.push({ url: best.url, priority: 4, score: best.score });
      }
    }

    // 2. img[srcset]
    const imgBest = parseBestSrcset(img.getAttribute("srcset"), baseHref);
    if (imgBest.url) candidates.push({ url: imgBest.url, priority: 3, score: imgBest.score });

    // 3. 懒加载高清属性
    for (let i = 0; i < LAZY_ATTRS.length; i++) {
      const val = img.getAttribute(LAZY_ATTRS[i]);
      const url = resolveAbsoluteUrl(val, baseHref);
      if (url && !isTinyPlaceholderDataUri(url)) {
        candidates.push({ url, priority: 2.5 - i * 0.05, score: 0 });
      }
    }

    // 4. 父级 <a> 图片直链
    const anchor = img.closest ? img.closest("a[href]") : null;
    if (anchor) {
      const href = resolveAbsoluteUrl(anchor.getAttribute("href"), baseHref);
      if (href && isLikelyImageLink(href)) {
        candidates.push({ url: href, priority: 2.8, score: 0 });
      }
    }

    // 5. currentSrc / src
    const cur = resolveAbsoluteUrl(img.currentSrc || img.getAttribute("src") || img.src, baseHref);
    if (cur && !isTinyPlaceholderDataUri(cur)) {
      candidates.push({ url: cur, priority: 1, score: 0 });
    }

    if (!candidates.length) return { url: "", fallbackUrl: "", previewUrl: "" };
    candidates.sort((a, b) => (b.priority - a.priority) || (b.score - a.score));
    const chosen = candidates[0].url;
    const upgraded = upgradeHighResUrl(chosen);
    const previewUrl = cur || upgraded.fallbackUrl || upgraded.url;
    return {
      url: upgraded.url,
      fallbackUrl: upgraded.fallbackUrl || (cur && cur !== upgraded.url ? cur : ""),
      previewUrl,
    };
  }

  function scanPageImages(options) {
    if (typeof document === "undefined") return [];
    const opts = Object.assign({ minEdge: 0, includeBackground: true }, options || {});
    const minEdge = Number(opts.minEdge || 0);
    const baseHref = root.location ? root.location.href : "";
    const map = new Map();
    let seq = 0;

    const addEntry = (info, imgEl) => {
      if (!info.url || isTinyPlaceholderDataUri(info.url)) return;
      const key = normalizeDedupKey(info.url);
      const w = Math.max(0, Math.round(Number(info.width || 0)));
      const h = Math.max(0, Math.round(Number(info.height || 0)));
      const area = w * h;

      if (map.has(key)) {
        const prev = map.get(key);
        if (area > prev.width * prev.height) {
          prev.width = w;
          prev.height = h;
        }
        if (!prev.fallbackUrl && info.fallbackUrl) prev.fallbackUrl = info.fallbackUrl;
        if (!prev.aiMetadata && info.aiMetadata) prev.aiMetadata = info.aiMetadata;
        if (!prev.alt && info.alt) prev.alt = info.alt;
        return;
      }

      // 若已明确是 1x1 追踪像素或小于过滤阈值，则直接跳过
      if (w > 0 && h > 0) {
        if (w <= 2 && h <= 2) return;
        if (minEdge > 0 && Math.max(w, h) < minEdge) return;
      } else if (minEdge > 0 && info.renderedMaxEdge > 0 && info.renderedMaxEdge < minEdge) {
        return;
      }

      const format = WEBEXT.formatFromUrlOrMime
        ? WEBEXT.formatFromUrlOrMime(info.url)
        : "IMG";
      const fileName = WEBEXT.guessFileName
        ? WEBEXT.guessFileName(info.url, (info.aiMetadata && info.aiMetadata.generator) || "web", format)
        : `web_${Date.now()}_${++seq}.png`;

      map.set(key, {
        id: key,
        url: info.url,
        fallbackUrl: info.fallbackUrl || "",
        previewUrl: info.previewUrl || info.fallbackUrl || info.url,
        width: w,
        height: h,
        renderedMaxEdge: info.renderedMaxEdge || 0,
        format,
        alt: String(info.alt || "").slice(0, 140),
        fileName,
        sourceUrl: info.sourceUrl || baseHref,
        note: info.note || (document.title || ""),
        aiMetadata: info.aiMetadata || null,
        _isBg: Boolean(info.isBg),
      });
      void imgEl;
    };

    const uiRoots = document.querySelectorAll
      ? Array.from(document.querySelectorAll("[data-miaopic-ui='true']"))
      : [];
    const isInsideUi = (el) => {
      if (uiRoots.length === 0) return false;
      for (const r of uiRoots) {
        if (r === el || (r.contains && r.contains(el))) return true;
      }
      return false;
    };

    const imgs = document.querySelectorAll("img");
    for (const img of imgs) {
      if (isInsideUi(img)) continue;
      const picked = bestUrlForImgElement(img, baseHref);
      if (!picked.url) continue;
      const rect = img.getBoundingClientRect();
      const nw = img.naturalWidth || 0;
      const nh = img.naturalHeight || 0;
      const rw = Math.round(rect.width || 0);
      const rh = Math.round(rect.height || 0);
      const width = nw || rw;
      const height = nh || rh;
      const renderedMaxEdge = Math.max(rw, rh);
      const ctx = typeof root.__MIAOPIC_EXTRACT_CONTEXT__ === "function"
        ? root.__MIAOPIC_EXTRACT_CONTEXT__(img)
        : { sourceUrl: baseHref, note: document.title || "", aiMetadata: null };

      addEntry({
        url: picked.url,
        fallbackUrl: picked.fallbackUrl,
        previewUrl: picked.previewUrl,
        width,
        height,
        renderedMaxEdge,
        alt: img.getAttribute("alt") || img.getAttribute("title") || "",
        sourceUrl: ctx.sourceUrl || baseHref,
        note: ctx.note || document.title || "",
        aiMetadata: ctx.aiMetadata || null,
        isBg: false,
      }, img);
    }

    if (opts.includeBackground) {
      const bgThreshold = Math.max(150, minEdge);
      const els = document.querySelectorAll("div, section, article, figure, a, span, li, header, main");
      let inspected = 0;
      for (const el of els) {
        if (++inspected > 1800) break;
        if (el.hidden) continue;
        if (el.style && (el.style.display === "none" || el.style.visibility === "hidden")) continue;
        const hasOffsetDims = typeof el.offsetWidth === "number" && typeof el.offsetHeight === "number";
        if (hasOffsetDims && (el.offsetWidth < bgThreshold || el.offsetHeight < bgThreshold)) continue;
        if (isInsideUi(el)) continue;
        const w = hasOffsetDims ? el.offsetWidth : el.getBoundingClientRect().width;
        const h = hasOffsetDims ? el.offsetHeight : el.getBoundingClientRect().height;
        if (w < bgThreshold || h < bgThreshold) continue;
        const style = root.getComputedStyle(el);
        const bg = style ? style.backgroundImage : "";
        if (!bg || bg === "none" || !bg.includes("url(")) continue;
        for (const rawUrl of extractCssBgUrls(bg, baseHref)) {
          const upgraded = upgradeHighResUrl(rawUrl);
          addEntry({
            url: upgraded.url,
            fallbackUrl: upgraded.fallbackUrl || (rawUrl !== upgraded.url ? rawUrl : ""),
            previewUrl: rawUrl,
            width: 0,
            height: 0,
            renderedMaxEdge: Math.round(Math.max(w, h)),
            alt: el.getAttribute("aria-label") || el.getAttribute("title") || "",
            sourceUrl: baseHref,
            note: document.title || "",
            aiMetadata: null,
            isBg: true,
          }, null);
        }
      }
    }

    return Array.from(map.values());
  }

  function extractSingleImagePayload(imgEl, overrideSrc) {
    const baseHref = root.location ? root.location.href : "";
    let picked = { url: "", fallbackUrl: "", previewUrl: "" };
    if (imgEl && imgEl.tagName === "IMG") {
      picked = bestUrlForImgElement(imgEl, baseHref);
    }
    if (!picked.url && overrideSrc) {
      const abs = resolveAbsoluteUrl(overrideSrc, baseHref);
      const up = upgradeHighResUrl(abs);
      picked = { url: up.url, fallbackUrl: up.fallbackUrl || (abs !== up.url ? abs : ""), previewUrl: abs };
    }
    if (!picked.url) return null;

    const ctx = typeof root.__MIAOPIC_EXTRACT_CONTEXT__ === "function"
      ? root.__MIAOPIC_EXTRACT_CONTEXT__(imgEl || null)
      : { sourceUrl: baseHref, note: (typeof document !== "undefined" && document.title) || "", aiMetadata: null };

    const isData = picked.url.startsWith("data:image/");
    const width = imgEl ? (imgEl.naturalWidth || Math.round(imgEl.getBoundingClientRect().width || 0)) : 0;
    const height = imgEl ? (imgEl.naturalHeight || Math.round(imgEl.getBoundingClientRect().height || 0)) : 0;
    const format = WEBEXT.formatFromUrlOrMime ? WEBEXT.formatFromUrlOrMime(picked.url) : "IMG";
    const fileName = WEBEXT.guessFileName
      ? WEBEXT.guessFileName(picked.url, (ctx.aiMetadata && ctx.aiMetadata.generator) || "web_capture", format)
      : `web_capture_${Date.now()}.png`;

    return {
      imageBase64: isData ? picked.url : null,
      imageUrl: isData ? null : picked.url,
      fallbackUrl: isData ? "" : picked.fallbackUrl,
      previewUrl: picked.previewUrl || picked.url,
      width,
      height,
      format,
      fileName,
      sourceUrl: ctx.sourceUrl || baseHref,
      note: ctx.note || "",
      aiMetadata: ctx.aiMetadata || null,
    };
  }

  function canvasDataUriFromImg(imgEl) {
    try {
      if (!imgEl || !imgEl.naturalWidth || !imgEl.naturalHeight || typeof document === "undefined") {
        return null;
      }
      const canvas = document.createElement("canvas");
      canvas.width = imgEl.naturalWidth;
      canvas.height = imgEl.naturalHeight;
      const ctx2d = canvas.getContext("2d");
      if (!ctx2d) return null;
      ctx2d.drawImage(imgEl, 0, 0);
      const uri = canvas.toDataURL("image/png");
      return typeof uri === "string" && uri.startsWith("data:image/") ? uri : null;
    } catch {
      return null;
    }
  }

  async function resolveBlobUrlToDataUri(blobUrl, maxBytes = 32 * 1024 * 1024, imgHint = null) {
    if (!blobUrl || !String(blobUrl).startsWith("blob:")) return null;
    try {
      if (typeof fetch === "function") {
        const resp = await fetch(blobUrl);
        if (resp && resp.ok) {
          const blob = await resp.blob();
          if (blob && blob.size > 0 && blob.size <= maxBytes) {
            if (typeof FileReader === "function") {
              const fromReader = await new Promise((resolve) => {
                const reader = new FileReader();
                reader.onload = () =>
                  resolve(typeof reader.result === "string" ? reader.result : null);
                reader.onerror = () => resolve(null);
                reader.readAsDataURL(blob);
              });
              if (fromReader && fromReader.startsWith("data:")) return fromReader;
            } else if (typeof blob.arrayBuffer === "function" && typeof Buffer !== "undefined") {
              const ab = await blob.arrayBuffer();
              const mime = blob.type && blob.type.startsWith("image/") ? blob.type : "image/png";
              return `data:${mime};base64,${Buffer.from(ab).toString("base64")}`;
            }
          }
        }
      }
    } catch {}

    let targetImg = imgHint;
    if (!targetImg && typeof document !== "undefined" && document.querySelectorAll) {
      const imgs = document.querySelectorAll("img");
      for (const el of imgs) {
        if (el.currentSrc === blobUrl || el.src === blobUrl) {
          targetImg = el;
          break;
        }
      }
    }
    return canvasDataUriFromImg(targetImg);
  }

  async function hydrateBlobPayload(payload, imgHint = null) {
    if (!payload || payload.imageBase64 || !payload.imageUrl) return payload;
    if (!String(payload.imageUrl).startsWith("blob:")) return payload;
    const dataUri = await resolveBlobUrlToDataUri(payload.imageUrl, 32 * 1024 * 1024, imgHint);
    if (!dataUri) return payload;
    return Object.assign({}, payload, {
      imageBase64: dataUri,
      imageUrl: null,
      fallbackUrl: "",
    });
  }

  const exported = {
    resolveAbsoluteUrl,
    parseBestSrcset,
    upgradeHighResUrl,
    normalizeDedupKey,
    scanPageImages,
    extractSingleImagePayload,
    resolveBlobUrlToDataUri,
    hydrateBlobPayload,
  };

  root.__MIAOPIC_SCANNER__ = exported;
  if (typeof module !== "undefined" && module.exports) {
    module.exports = exported;
  }
})(typeof globalThis !== "undefined" ? globalThis : self);
