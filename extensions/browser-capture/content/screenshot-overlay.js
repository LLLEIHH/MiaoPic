// 高品质区域截图采集（基于冻结无损 PNG 帧 + 物理像素比例精确裁剪 + 8 手柄微调 + 直接存入/选文件夹存入）
(function (root) {
  if (root.__MIAOPIC_SCREENSHOT_OVERLAY__) return;

  const { api, extractHostname } = root.__MIAOPIC_WEBEXT__;
  const themeApi = root.__MIAOPIC_THEME__ || null;
  const { showToast } = root.__MIAOPIC_TOAST__;

  let hostEl = null;
  let shadow = null;
  let bgEl = null;
  let loadedImg = null;
  let currentMeta = { sourceUrl: "", title: "" };
  let sel = null; // { x, y, w, h } CSS px relative to viewport
  let dragOp = null; // { kind: "new"|"move"|"handle", dir, startX, startY, orig }
  let unbindTheme = null;

  const OVERLAY_STYLES = `
    :host { all: initial; }
    .mp-ss-root {
      position: fixed;
      inset: 0;
      z-index: 2147483647;
      user-select: none;
      cursor: crosshair;
      font-family: system-ui, -apple-system, "Segoe UI", "PingFang SC", "Microsoft YaHei", sans-serif;
    }
    .mp-ss-root *, .mp-ss-root *::before, .mp-ss-root *::after {
      box-sizing: border-box;
    }
    .mp-ss-bg {
      position: fixed;
      inset: 0;
      width: 100vw;
      height: 100vh;
      object-fit: fill;
      pointer-events: none;
    }
    .mp-ss-shade {
      position: fixed;
      inset: 0;
      background: rgba(8, 11, 18, 0.45);
      pointer-events: none;
    }
    .mp-ss-hint {
      position: fixed;
      top: 16px;
      left: 50%;
      transform: translateX(-50%);
      padding: 6px 14px;
      border-radius: 999px;
      background: var(--mp-bg-glass, rgba(15, 20, 30, 0.9));
      border: 1px solid var(--mp-border-hud, rgba(255, 255, 255, 0.16));
      color: var(--mp-text-primary, #f8fafc);
      font-size: 12.5px;
      font-weight: 500;
      pointer-events: none;
      box-shadow: var(--mp-shadow-pop, 0 8px 24px rgba(0, 0, 0, 0.42));
      backdrop-filter: blur(12px);
    }
    .mp-ss-box {
      position: fixed;
      display: none;
      border: 2px solid var(--mp-accent, #60a5fa);
      box-shadow: 0 0 0 9999px rgba(8, 11, 18, 0.48);
      cursor: move;
    }
    .mp-ss-dim {
      position: absolute;
      left: 0;
      top: -26px;
      padding: 2px 7px;
      border-radius: 5px;
      background: var(--mp-bg-glass, rgba(15, 23, 42, 0.92));
      color: var(--mp-text-primary, #e0f2fe);
      font-size: 11px;
      font-weight: 600;
      white-space: nowrap;
      pointer-events: none;
      border: 1px solid var(--mp-accent-ring, rgba(96, 165, 250, 0.45));
      backdrop-filter: blur(10px);
    }
    .mp-ss-handle {
      position: absolute;
      width: 10px;
      height: 10px;
      border-radius: 50%;
      background: #FFFFFF;
      border: 2px solid var(--mp-accent, #2563eb);
      transform: translate(-50%, -50%);
    }
    .mp-ss-handle[data-dir="nw"] { left: 0; top: 0; cursor: nwse-resize; }
    .mp-ss-handle[data-dir="n"]  { left: 50%; top: 0; cursor: ns-resize; }
    .mp-ss-handle[data-dir="ne"] { left: 100%; top: 0; cursor: nesw-resize; }
    .mp-ss-handle[data-dir="e"]  { left: 100%; top: 50%; cursor: ew-resize; }
    .mp-ss-handle[data-dir="se"] { left: 100%; top: 100%; cursor: nwse-resize; }
    .mp-ss-handle[data-dir="s"]  { left: 50%; top: 100%; cursor: ns-resize; }
    .mp-ss-handle[data-dir="sw"] { left: 0; top: 100%; cursor: nesw-resize; }
    .mp-ss-handle[data-dir="w"]  { left: 0; top: 50%; cursor: ew-resize; }
    .mp-ss-bar {
      position: fixed;
      display: none;
      align-items: center;
      gap: 6px;
      padding: 6px;
      border-radius: 10px;
      background: var(--mp-bg-glass, rgba(15, 20, 30, 0.96));
      border: 1px solid var(--mp-border-hud, rgba(255, 255, 255, 0.16));
      box-shadow: var(--mp-shadow-pop, 0 12px 30px rgba(0, 0, 0, 0.5));
      backdrop-filter: blur(14px);
      cursor: default;
    }
    .mp-ss-btn {
      padding: 6px 11px;
      border-radius: 7px;
      border: 1px solid var(--mp-border-input, rgba(255, 255, 255, 0.14));
      background: var(--mp-bg-chip, rgba(255, 255, 255, 0.08));
      color: var(--mp-text-primary, #f1f5f9);
      font-size: 12px;
      font-weight: 600;
      font-family: inherit;
      cursor: pointer;
      white-space: nowrap;
    }
    .mp-ss-btn:hover {
      background: var(--mp-bg-hover, rgba(255, 255, 255, 0.16));
    }
    .mp-ss-btn.primary {
      background: var(--mp-accent, #2563eb);
      border-color: var(--mp-accent, #3b82f6);
      color: var(--mp-text-on-accent, #fff);
    }
    .mp-ss-btn.primary:hover {
      background: var(--mp-accent-hover, #1d4ed8);
    }
    .mp-ss-btn.cancel {
      background: transparent;
      border-color: var(--mp-border-subtle, rgba(255, 255, 255, 0.12));
      color: var(--mp-text-secondary, #cbd5e1);
    }
    .mp-ss-btn:disabled {
      opacity: 0.45;
      cursor: wait;
    }
  `;

  function clamp(v, lo, hi) {
    return Math.min(Math.max(v, lo), hi);
  }

  function closeOverlay() {
    document.removeEventListener("keydown", onKeyDown, true);
    if (unbindTheme) {
      unbindTheme();
      unbindTheme = null;
    }
    if (bgEl) {
      bgEl.onload = null;
      bgEl.onerror = null;
      bgEl.src = "";
      bgEl = null;
    }
    if (hostEl) {
      hostEl.remove();
      hostEl = null;
      shadow = null;
    }
    loadedImg = null;
    sel = null;
    dragOp = null;
  }

  function onKeyDown(e) {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      closeOverlay();
    } else if (e.key === "Enter" && sel && sel.w >= 8 && sel.h >= 8) {
      e.preventDefault();
      e.stopPropagation();
      commitDirectSave();
    }
  }

  function cropSelectionToDataUrl() {
    if (!loadedImg || !sel || sel.w < 4 || sel.h < 4) return null;
    const vw = Math.max(1, window.innerWidth);
    const vh = Math.max(1, window.innerHeight);
    // 严格按冻结位图真实像素 / 视口 CSS 尺寸换算（避免缩放与 DPI 误差）
    const scaleX = loadedImg.naturalWidth / vw;
    const scaleY = loadedImg.naturalHeight / vh;

    const sx = clamp(Math.round(sel.x * scaleX), 0, loadedImg.naturalWidth - 1);
    const sy = clamp(Math.round(sel.y * scaleY), 0, loadedImg.naturalHeight - 1);
    const sw = clamp(Math.round(sel.w * scaleX), 1, loadedImg.naturalWidth - sx);
    const sh = clamp(Math.round(sel.h * scaleY), 1, loadedImg.naturalHeight - sy);

    const canvas = document.createElement("canvas");
    canvas.width = sw;
    canvas.height = sh;
    const ctx = canvas.getContext("2d");
    ctx.drawImage(loadedImg, sx, sy, sw, sh, 0, 0, sw, sh);
    return {
      dataUrl: canvas.toDataURL("image/png"),
      width: sw,
      height: sh,
    };
  }

  function buildPayload(cropped) {
    const host = extractHostname(currentMeta.sourceUrl || location.href) || "page";
    return {
      imageBase64: cropped.dataUrl,
      imageUrl: null,
      previewUrl: cropped.dataUrl,
      width: cropped.width,
      height: cropped.height,
      format: "PNG",
      fileName: `region_${host.replace(/^www\./, "")}_${Date.now()}.png`,
      sourceUrl: currentMeta.sourceUrl || location.href,
      note: currentMeta.title ? `${currentMeta.title}（区域截图）` : "区域截图",
      aiMetadata: null,
    };
  }

  async function commitDirectSave() {
    if (!loadedImg) {
      showToast("截图仍在加载，请稍候重试", "info", 1600);
      return;
    }
    const cropped = cropSelectionToDataUrl();
    if (!cropped) return;
    const payload = buildPayload(cropped);
    closeOverlay();
    showToast("正在保存高清区域截图...", "info", 1800);
    try {
      const res = await api.sendMessage({ type: "MIAOPIC_CAPTURE_IMAGE", payload });
      if (res && res.ok) {
        showToast(res.duplicate ? "截图已存在于素材库" : "已保存高清区域截图到 MiaoPic", "ok");
      } else {
        showToast((res && res.error) || "保存截图失败", "error");
      }
    } catch (e) {
      showToast((e && e.message) || "保存截图失败", "error");
    }
  }

  function commitPickFolderSave() {
    if (!loadedImg) {
      showToast("截图仍在加载，请稍候重试", "info", 1600);
      return;
    }
    const cropped = cropSelectionToDataUrl();
    if (!cropped) return;
    const anchor = sel ? { x: sel.x + sel.w, y: sel.y + sel.h / 2, deltaX: 1, deltaY: 0 } : null;
    const payload = buildPayload(cropped);
    closeOverlay();
    if (root.__MIAOPIC_DRAG_CAPTURE__) {
      root.__MIAOPIC_DRAG_CAPTURE__.openFolderPickerForImage(payload, "区域截图 → 选择文件夹存入", anchor);
    }
  }

  function startRegionCapture(screenshotDataUrl, sourceUrl, title) {
    closeOverlay();
    currentMeta = { sourceUrl: sourceUrl || location.href, title: title || document.title || "" };

    hostEl = document.createElement("div");
    hostEl.setAttribute("data-miaopic-ui", "true");
    shadow = hostEl.attachShadow({ mode: "open" });

    if (themeApi) {
      unbindTheme = themeApi.bindThemeTarget(shadow);
      void themeApi.syncThemeFromDesktop();
    }

    const style = document.createElement("style");
    style.textContent = OVERLAY_STYLES;
    shadow.appendChild(style);

    const container = document.createElement("div");
    container.className = "mp-ss-root";

    const bg = document.createElement("img");
    bg.className = "mp-ss-bg";
    bg.alt = "";
    bgEl = bg;

    const shade = document.createElement("div");
    shade.className = "mp-ss-shade";

    const hint = document.createElement("div");
    hint.className = "mp-ss-hint";
    hint.textContent = "拖拽框选高清区域 · 可微调边角 · Esc 取消";

    const box = document.createElement("div");
    box.className = "mp-ss-box";
    const dimLabel = document.createElement("div");
    dimLabel.className = "mp-ss-dim";
    box.appendChild(dimLabel);

    for (const dir of ["nw", "n", "ne", "e", "se", "s", "sw", "w"]) {
      const h = document.createElement("div");
      h.className = "mp-ss-handle";
      h.dataset.dir = dir;
      box.appendChild(h);
    }

    const bar = document.createElement("div");
    bar.className = "mp-ss-bar";
    const directBtn = document.createElement("button");
    directBtn.type = "button";
    directBtn.className = "mp-ss-btn primary";
    directBtn.textContent = "直接存入";
    directBtn.addEventListener("click", (e) => {
      e.stopPropagation();
      commitDirectSave();
    });

    const folderBtn = document.createElement("button");
    folderBtn.type = "button";
    folderBtn.className = "mp-ss-btn";
    folderBtn.textContent = "选文件夹存入";
    folderBtn.addEventListener("click", (e) => {
      e.stopPropagation();
      commitPickFolderSave();
    });

    const cancelBtn = document.createElement("button");
    cancelBtn.type = "button";
    cancelBtn.className = "mp-ss-btn cancel";
    cancelBtn.textContent = "取消";
    cancelBtn.addEventListener("click", (e) => {
      e.stopPropagation();
      closeOverlay();
    });
    bar.append(directBtn, folderBtn, cancelBtn);

    container.append(bg, shade, hint, box, bar);
    shadow.appendChild(container);
    document.documentElement.appendChild(hostEl);
    document.addEventListener("keydown", onKeyDown, true);

    function syncVisual() {
      if (!sel || sel.w < 2 || sel.h < 2) {
        box.style.display = "none";
        bar.style.display = "none";
        shade.style.display = "block";
        return;
      }
      shade.style.display = "none";
      box.style.display = "block";
      box.style.left = sel.x + "px";
      box.style.top = sel.y + "px";
      box.style.width = sel.w + "px";
      box.style.height = sel.h + "px";

      const sx = loadedImg ? loadedImg.naturalWidth / Math.max(1, window.innerWidth) : (window.devicePixelRatio || 1);
      const sy = loadedImg ? loadedImg.naturalHeight / Math.max(1, window.innerHeight) : (window.devicePixelRatio || 1);
      dimLabel.textContent = `${Math.round(sel.w * sx)} × ${Math.round(sel.h * sy)} px`;
      dimLabel.style.top = sel.y < 32 ? "6px" : "-26px";
      dimLabel.style.left = sel.y < 32 ? "6px" : "0px";

      if (!dragOp && sel.w >= 8 && sel.h >= 8) {
        directBtn.disabled = !loadedImg;
        folderBtn.disabled = !loadedImg;
        bar.style.display = "flex";
        const barW = 248;
        const barH = 42;
        const left = clamp(sel.x + sel.w - barW, 8, Math.max(8, window.innerWidth - barW - 8));
        const below = sel.y + sel.h + 8;
        const top = below + barH <= window.innerHeight - 8 ? below : Math.max(8, sel.y - barH - 8);
        bar.style.left = left + "px";
        bar.style.top = top + "px";
      } else {
        bar.style.display = "none";
      }
    }

    container.addEventListener("pointerdown", (e) => {
      if (e.button !== 0) return;
      if (e.target.closest && e.target.closest(".mp-ss-bar")) return;
      e.preventDefault();
      container.setPointerCapture(e.pointerId);

      const handleEl = e.target.closest ? e.target.closest(".mp-ss-handle") : null;
      if (handleEl && sel) {
        dragOp = {
          kind: "handle",
          dir: handleEl.dataset.dir,
          startX: e.clientX,
          startY: e.clientY,
          orig: Object.assign({}, sel),
        };
      } else if (sel && e.target === box) {
        dragOp = {
          kind: "move",
          startX: e.clientX,
          startY: e.clientY,
          orig: Object.assign({}, sel),
        };
      } else {
        dragOp = {
          kind: "new",
          startX: e.clientX,
          startY: e.clientY,
          orig: { x: e.clientX, y: e.clientY, w: 0, h: 0 },
        };
        sel = { x: e.clientX, y: e.clientY, w: 0, h: 0 };
      }
      hint.style.display = "none";
      syncVisual();
    });

    container.addEventListener("pointermove", (e) => {
      if (!dragOp) return;
      const vw = window.innerWidth;
      const vh = window.innerHeight;
      const dx = e.clientX - dragOp.startX;
      const dy = e.clientY - dragOp.startY;
      const o = dragOp.orig;

      if (dragOp.kind === "new") {
        const x1 = clamp(dragOp.startX, 0, vw);
        const y1 = clamp(dragOp.startY, 0, vh);
        const x2 = clamp(e.clientX, 0, vw);
        const y2 = clamp(e.clientY, 0, vh);
        sel = {
          x: Math.min(x1, x2),
          y: Math.min(y1, y2),
          w: Math.abs(x2 - x1),
          h: Math.abs(y2 - y1),
        };
      } else if (dragOp.kind === "move") {
        sel = {
          x: clamp(o.x + dx, 0, Math.max(0, vw - o.w)),
          y: clamp(o.y + dy, 0, Math.max(0, vh - o.h)),
          w: o.w,
          h: o.h,
        };
      } else if (dragOp.kind === "handle") {
        let left = o.x;
        let top = o.y;
        let right = o.x + o.w;
        let bottom = o.y + o.h;
        if (dragOp.dir.includes("w")) left = clamp(o.x + dx, 0, right - 8);
        if (dragOp.dir.includes("e")) right = clamp(o.x + o.w + dx, left + 8, vw);
        if (dragOp.dir.includes("n")) top = clamp(o.y + dy, 0, bottom - 8);
        if (dragOp.dir.includes("s")) bottom = clamp(o.y + o.h + dy, top + 8, vh);
        sel = { x: left, y: top, w: right - left, h: bottom - top };
      }
      syncVisual();
    });

    const endDrag = () => {
      if (!dragOp) return;
      dragOp = null;
      if (!sel || sel.w < 8 || sel.h < 8) {
        sel = null;
        hint.style.display = "block";
      }
      syncVisual();
    };
    container.addEventListener("pointerup", endDrag);
    container.addEventListener("pointercancel", endDrag);

    // 直接复用背景展示 <img> 作为裁剪源，避免额外 new Image() 解码双份 4K 无损位图（节省 ~32-64MB 峰值内存）
    bg.onload = () => {
      if (bgEl !== bg) return;
      loadedImg = bg;
      syncVisual();
    };
    bg.onerror = () => {
      if (bgEl !== bg) return;
      closeOverlay();
      showToast("加载截图帧失败，请重试", "error");
    };
    bg.src = screenshotDataUrl;
  }

  root.__MIAOPIC_SCREENSHOT_OVERLAY__ = {
    startRegionCapture,
    closeOverlay,
  };
})(typeof globalThis !== "undefined" ? globalThis : self);
