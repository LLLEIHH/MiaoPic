// 拖动图片采集（拖动超过 24px 在鼠标点击/拖动位置附近弹出文件夹树浮窗；松手在目录上直接存入，其他位置松手进入交互态）+ 可选悬停角标
(function (root) {
  if (root.__MIAOPIC_DRAG_CAPTURE__) return;

  const {
    api,
    DEFAULT_SETTINGS,
    getDragMode,
    applyDragMode,
    extractHostname,
    computeFloatingPanelPosition,
  } = root.__MIAOPIC_WEBEXT__;
  const themeApi = root.__MIAOPIC_THEME__ || null;
  const { extractSingleImagePayload, hydrateBlobPayload } = root.__MIAOPIC_SCANNER__;
  const { createFolderTreeUI, injectStyle } = root.__MIAOPIC_FOLDER_TREE_UI__;
  const { showToast } = root.__MIAOPIC_TOAST__;

  const DRAG_THRESHOLD_PX = 24;
  const MIN_BADGE_EDGE = 140;
  const PANEL_WIDTH = 304;
  const PANEL_MIN_HEIGHT = 540;

  let settings = Object.assign({}, DEFAULT_SETTINGS);
  let activeDrag = null; // { payload, startX, startY, opened, dropped, saving }
  let interactiveOpen = false;
  let currentPayload = null;
  let saving = false;
  let lastPointerDown = null; // { x, y, time }
  let lastContextMenu = null; // { x, y, time }
  let lastAnchor = null; // { x, y, deltaX, deltaY }
  let currentTop = NaN;
  let pinTopOnReflow = false;
  let panelResizeObserver = null;

  let hostEl = null;
  let shadow = null;
  let backdropEl = null;
  let panelEl = null;
  let titleEl = null;
  let subHintEl = null;
  let thumbImgEl = null;
  let metaTitleEl = null;
  let metaDimEl = null;
  let treeHostEl = null;
  let treeUI = null;
  let footerToggleWrap = null;
  let unbindTheme = null;

  // 可选悬停角标（默认关闭，可在扩展设置中开启）
  let hoveredImg = null;
  let badgeBtn = null;
  let badgeHideTimer = null;
  let badgeResetTimer = null;

  function clearBadgeTimers() {
    if (badgeHideTimer) {
      clearTimeout(badgeHideTimer);
      badgeHideTimer = null;
    }
    if (badgeResetTimer) {
      clearTimeout(badgeResetTimer);
      badgeResetTimer = null;
    }
  }

  const PANEL_STYLES = `
    :host { all: initial; }
    .mp-dc-backdrop {
      position: fixed;
      inset: 0;
      z-index: 2147483645;
      background: transparent;
      display: none;
    }
    .mp-dc-backdrop.is-open {
      display: block;
    }
    .mp-dc-panel {
      position: fixed;
      left: 0;
      top: 0;
      width: 304px;
      max-width: calc(100vw - 24px);
      min-height: min(540px, 100vh);
      height: auto;
      max-height: 100vh;
      overflow: hidden;
      z-index: 2147483646;
      display: flex;
      flex-direction: column;
      gap: 8px;
      padding: 12px;
      border-radius: 14px;
      background: var(--mp-bg-glass, rgba(22, 22, 29, 0.92));
      border: 1px solid var(--mp-border-hud, rgba(255, 255, 255, 0.15));
      color: var(--mp-text-primary, #F4F4F7);
      box-shadow: var(--mp-shadow-panel, 0 20px 52px rgba(0, 0, 0, 0.56));
      backdrop-filter: blur(18px);
      font-family: system-ui, -apple-system, "Segoe UI", "PingFang SC", "Microsoft YaHei", sans-serif;
      box-sizing: border-box;
      visibility: hidden;
      transform: translateY(6px) scale(0.96);
      transform-origin: top left;
      opacity: 0;
      transition: transform 140ms cubic-bezier(0.22, 1, 0.36, 1), opacity 120ms ease, visibility 0s linear 140ms;
      pointer-events: none;
    }
    .mp-dc-panel.is-open {
      visibility: visible;
      transform: none;
      opacity: 1;
      transition: transform 140ms cubic-bezier(0.22, 1, 0.36, 1), opacity 120ms ease, visibility 0s linear 0s;
      pointer-events: auto;
    }
    .mp-dc-panel *, .mp-dc-panel *::before, .mp-dc-panel *::after {
      box-sizing: border-box;
    }
    .mp-dc-head {
      display: flex;
      align-items: flex-start;
      justify-content: space-between;
      gap: 8px;
      flex-shrink: 0;
    }
    .mp-dc-title {
      font-size: 13.5px;
      font-weight: 700;
      color: var(--mp-text-primary, #F4F4F7);
      line-height: 1.3;
    }
    .mp-dc-sub {
      font-size: 11px;
      color: var(--mp-accent-text, #60A5FA);
      margin-top: 2px;
      line-height: 1.35;
    }
    .mp-dc-close {
      width: 24px;
      height: 24px;
      border-radius: 7px;
      border: 1px solid transparent;
      background: var(--mp-bg-chip, rgba(255, 255, 255, 0.08));
      color: var(--mp-text-secondary, #CBD5E1);
      font-size: 15px;
      line-height: 1;
      cursor: pointer;
      flex-shrink: 0;
    }
    .mp-dc-close:hover {
      background: var(--mp-bg-hover, rgba(255, 255, 255, 0.16));
      color: var(--mp-text-primary, #FFFFFF);
    }
    .mp-dc-preview {
      display: flex;
      align-items: center;
      gap: 9px;
      padding: 6px 8px;
      border-radius: 10px;
      background: var(--mp-bg-subtle, rgba(255, 255, 255, 0.05));
      border: 1px solid var(--mp-border-subtle, rgba(255, 255, 255, 0.08));
      flex-shrink: 0;
    }
    .mp-dc-thumb {
      width: 44px;
      height: 44px;
      border-radius: 7px;
      object-fit: cover;
      background: var(--mp-bg-card-media, #0D0D11);
      flex-shrink: 0;
    }
    .mp-dc-meta {
      min-width: 0;
      flex: 1;
    }
    .mp-dc-meta-name {
      font-size: 12px;
      font-weight: 600;
      color: var(--mp-text-body, #E2E8F0);
      white-space: nowrap;
      overflow: hidden;
      text-overflow: ellipsis;
    }
    .mp-dc-meta-dim {
      font-size: 11px;
      color: var(--mp-text-muted, #94A3B8);
      margin-top: 2px;
    }
    .mp-dc-tree-slot {
      flex: 1 1 auto;
      min-height: 0;
      display: flex;
      flex-direction: column;
    }
    .mp-dc-footer {
      display: flex;
      gap: 6px;
      padding-top: 7px;
      border-top: 1px solid var(--mp-border-subtle, rgba(255, 255, 255, 0.08));
      flex-shrink: 0;
    }
    .mp-dc-foot-btn {
      flex: 1;
      padding: 5px 8px;
      border-radius: 7px;
      border: 1px solid var(--mp-border-input, rgba(255, 255, 255, 0.12));
      background: var(--mp-bg-chip, rgba(255, 255, 255, 0.05));
      color: var(--mp-text-secondary, #CBD5E1);
      font-size: 11.5px;
      font-family: inherit;
      cursor: pointer;
    }
    .mp-dc-foot-btn:hover {
      background: var(--mp-danger-soft, rgba(248, 113, 113, 0.16));
      border-color: var(--mp-danger-ring, rgba(248, 113, 113, 0.45));
      color: var(--mp-danger-text, #FECACA);
    }
  `;

  function loadSettings() {
    api.storageGet(DEFAULT_SETTINGS).then((cfg) => {
      settings = Object.assign({}, DEFAULT_SETTINGS, cfg || {});
      if (!settings.hoverBadgeEnabled) {
        hoveredImg = null;
        if (badgeBtn) {
          clearBadgeTimers();
          badgeBtn.style.display = "none";
        }
      }
    }).catch(() => {});
  }

  api.storageOnChanged((changes, area) => {
    if (area !== "local") return;
    for (const [k, v] of Object.entries(changes || {})) {
      settings[k] = v.newValue;
    }
    if (!settings.hoverBadgeEnabled) {
      hoveredImg = null;
      if (badgeBtn) {
        clearBadgeTimers();
        badgeBtn.style.display = "none";
      }
    }
  });

  function getViewportSize() {
    const vw = Math.max(180, window.innerWidth || (document.documentElement && document.documentElement.clientWidth) || 1280);
    const docH = document.compatMode === "CSS1Compat" && document.documentElement
      ? document.documentElement.clientHeight
      : 0;
    const vh = Math.max(
      220,
      docH > 0 && window.innerHeight > 0 ? Math.min(window.innerHeight, docH) : (window.innerHeight || docH || 720)
    );
    return { width: vw, height: vh };
  }

  function ensureDrawer() {
    if (hostEl && document.documentElement.contains(hostEl)) return;
    if (treeUI) {
      treeUI.destroy();
      treeUI = null;
    }
    if (panelResizeObserver) {
      panelResizeObserver.disconnect();
      panelResizeObserver = null;
    }
    if (unbindTheme) {
      unbindTheme();
      unbindTheme = null;
    }
    hostEl = document.createElement("div");
    hostEl.setAttribute("data-miaopic-ui", "true");
    shadow = hostEl.attachShadow({ mode: "open" });

    if (themeApi) {
      unbindTheme = themeApi.bindThemeTarget(shadow);
    }

    const style = document.createElement("style");
    style.textContent = PANEL_STYLES;
    shadow.appendChild(style);
    injectStyle(shadow);

    backdropEl = document.createElement("div");
    backdropEl.className = "mp-dc-backdrop";
    backdropEl.addEventListener("click", () => closeDrawer());
    // 防止在交互态外侧误拖放触发跳转
    backdropEl.addEventListener("dragover", (e) => e.preventDefault());
    backdropEl.addEventListener("drop", (e) => e.preventDefault());

    panelEl = document.createElement("div");
    panelEl.className = "mp-dc-panel";
    for (const evtName of ["pointerdown", "keydown", "input", "contextmenu"]) {
      panelEl.addEventListener(
        evtName,
        () => {
          if (panelEl && panelEl.classList.contains("is-open")) {
            pinTopOnReflow = true;
          }
        },
        true
      );
    }
    // 核心防误跳：拦截面板容器上的 dragover/drop，避免松手在非目录区时浏览器直接打开图片地址
    panelEl.addEventListener("dragover", (e) => {
      e.preventDefault();
      if (e.dataTransfer) e.dataTransfer.dropEffect = "copy";
    });
    panelEl.addEventListener("drop", (e) => {
      e.preventDefault();
      e.stopPropagation();
      if (activeDrag && activeDrag.opened && !activeDrag.dropped) {
        enterInteractiveMode();
      }
    });

    const head = document.createElement("div");
    head.className = "mp-dc-head";
    const headLeft = document.createElement("div");
    titleEl = document.createElement("div");
    titleEl.className = "mp-dc-title";
    titleEl.textContent = "采集到 MiaoPic";
    subHintEl = document.createElement("div");
    subHintEl.className = "mp-dc-sub";
    subHintEl.textContent = "拖到文件夹松手直接存入；别处松手可搜索新建";
    headLeft.append(titleEl, subHintEl);

    const closeBtn = document.createElement("button");
    closeBtn.type = "button";
    closeBtn.className = "mp-dc-close";
    closeBtn.title = "关闭 (Esc)";
    closeBtn.textContent = "×";
    closeBtn.addEventListener("click", () => closeDrawer());
    head.append(headLeft, closeBtn);

    const preview = document.createElement("div");
    preview.className = "mp-dc-preview";
    thumbImgEl = document.createElement("img");
    thumbImgEl.className = "mp-dc-thumb";
    thumbImgEl.alt = "";
    const meta = document.createElement("div");
    meta.className = "mp-dc-meta";
    metaTitleEl = document.createElement("div");
    metaTitleEl.className = "mp-dc-meta-name";
    metaDimEl = document.createElement("div");
    metaDimEl.className = "mp-dc-meta-dim";
    meta.append(metaTitleEl, metaDimEl);
    preview.append(thumbImgEl, meta);

    treeHostEl = document.createElement("div");
    treeHostEl.className = "mp-dc-tree-slot";

    treeUI = createFolderTreeUI({
      shadowRoot: shadow,
      mode: "single",
      enableDrop: true,
      uncategorizedLabel: "直接存入素材库（未分类）",
      onDropFolder: (folderId, folderObj) => {
        if (activeDrag) activeDrag.dropped = true;
        saveCurrentToFolder(folderId, folderObj);
      },
      onSelectFolder: (folderId, folderObj) => {
        saveCurrentToFolder(folderId, folderObj);
      },
      onLayoutChange: () => syncOpenPanelLayout(),
    });
    treeHostEl.appendChild(treeUI.el);

    footerToggleWrap = document.createElement("div");
    footerToggleWrap.className = "mp-dc-footer";
    const siteOffBtn = document.createElement("button");
    siteOffBtn.type = "button";
    siteOffBtn.className = "mp-dc-foot-btn";
    siteOffBtn.textContent = "本网站关闭拖动";
    siteOffBtn.addEventListener("click", async () => {
      const host = extractHostname(location.href);
      const patch = applyDragMode(settings, host, "site_off");
      await api.storageSet(patch);
      closeDrawer();
      showToast(`已对 ${host || "当前网站"} 关闭拖动采集（可在扩展弹窗恢复）`, "info", 3200);
    });
    const globalOffBtn = document.createElement("button");
    globalOffBtn.type = "button";
    globalOffBtn.className = "mp-dc-foot-btn";
    globalOffBtn.textContent = "全局关闭拖动";
    globalOffBtn.addEventListener("click", async () => {
      const patch = applyDragMode(settings, extractHostname(location.href), "global_off");
      await api.storageSet(patch);
      closeDrawer();
      showToast("已全局关闭拖动采集（可在扩展弹窗随时开启）", "info", 3200);
    });
    footerToggleWrap.append(siteOffBtn, globalOffBtn);

    panelEl.append(head, preview, treeHostEl, footerToggleWrap);
    shadow.append(backdropEl, panelEl);
    document.documentElement.appendChild(hostEl);
    if (typeof ResizeObserver === "function") {
      panelResizeObserver = new ResizeObserver(() => syncOpenPanelLayout());
      panelResizeObserver.observe(panelEl);
    }
  }

  function updatePreview(payload) {
    thumbImgEl.src = payload.previewUrl || payload.imageBase64 || payload.imageUrl || "";
    metaTitleEl.textContent = payload.fileName || "待采集图片";
    const dims = payload.width && payload.height ? `${payload.width} × ${payload.height} px` : "原始尺寸";
    const fmt = payload.format && payload.format !== "IMG" ? ` · ${payload.format}` : "";
    metaDimEl.textContent = dims + fmt;
  }

  function positionPanelNear(anchor, options) {
    if (!panelEl) return;
    lastAnchor = anchor || null;
    const vp = getViewportSize();
    const minH = Math.min(PANEL_MIN_HEIGHT, vp.height);
    const maxW = Math.min(PANEL_WIDTH, Math.max(160, vp.width - 24));
    panelEl.style.width = `${Math.round(maxW)}px`;
    panelEl.style.minHeight = `${Math.round(minH)}px`;
    panelEl.style.maxHeight = `${Math.round(vp.height)}px`;
    panelEl.style.height = "";
    const measuredH = Math.min(vp.height, Math.max(minH, Math.ceil(panelEl.offsetHeight || minH)));
    const pos = computeFloatingPanelPosition({
      anchorX: anchor ? anchor.x : NaN,
      anchorY: anchor ? anchor.y : NaN,
      deltaX: anchor && Number.isFinite(anchor.deltaX) ? anchor.deltaX : 0,
      deltaY: anchor && Number.isFinite(anchor.deltaY) ? anchor.deltaY : 0,
      panelWidth: PANEL_WIDTH,
      panelHeight: measuredH,
      viewportWidth: vp.width,
      viewportHeight: vp.height,
      allowFullHeight: true,
      preserveTop: Boolean(options && options.preserveTop),
      currentTop,
    });
    panelEl.style.left = `${pos.left}px`;
    panelEl.style.top = `${pos.top}px`;
    panelEl.style.width = `${pos.width}px`;
    panelEl.style.transformOrigin = pos.placement === "left" ? "top right" : (pos.placement === "center" ? "center center" : "top left");
    currentTop = pos.top;
  }

  function syncOpenPanelLayout() {
    if (panelEl && panelEl.classList.contains("is-open")) {
      positionPanelNear(lastAnchor, { preserveTop: pinTopOnReflow });
    }
  }

  function openDrawerWithPayload(payload, heading, showDragFooter, anchor) {
    ensureDrawer();
    currentPayload = payload;
    saving = false;
    pinTopOnReflow = false;
    currentTop = NaN;
    titleEl.textContent = heading || "采集到 MiaoPic";
    footerToggleWrap.style.display = showDragFooter ? "flex" : "none";
    updatePreview(payload);
    positionPanelNear(anchor, { preserveTop: false });
    panelEl.classList.add("is-open");
    if (themeApi) void themeApi.syncThemeFromDesktop();
    treeUI.reload();
  }

  function enterInteractiveMode() {
    if (!currentPayload || !panelEl) return;
    interactiveOpen = true;
    backdropEl.classList.add("is-open");
    subHintEl.textContent = "已进入交互态：可搜索新建、右键建目录或点击存入";
    treeUI.focusSearch();
  }

  function closeDrawer() {
    interactiveOpen = false;
    activeDrag = null;
    currentPayload = null;
    saving = false;
    pinTopOnReflow = false;
    currentTop = NaN;
    if (backdropEl) backdropEl.classList.remove("is-open");
    if (panelEl) panelEl.classList.remove("is-open");
  }

  async function saveCurrentToFolder(folderId, folderObj) {
    if (!currentPayload || saving) return;
    saving = true;
    const targetName = folderObj ? `「${folderObj.name}」` : "「未分类」";
    subHintEl.textContent = `正在存入 ${targetName}...`;
    try {
      const hydrated = hydrateBlobPayload
        ? await hydrateBlobPayload(currentPayload)
        : currentPayload;
      const payloadToSend = Object.assign({}, hydrated, {
        targetFolderId: folderId || null,
        targetFolderIds: folderId ? [folderId] : [],
      });
      const res = await api.sendMessage({
        type: "MIAOPIC_CAPTURE_IMAGE",
        payload: payloadToSend,
      });
      if (!res || !res.ok) {
        throw new Error((res && res.error) || "保存失败");
      }
      const msg = res.duplicate
        ? `图片已存在，已归入 ${targetName}`
        : `已存入 MiaoPic ${targetName}`;
      showToast(msg, "ok");
      closeDrawer();
    } catch (e) {
      saving = false;
      const errMsg = (e && e.message) || "保存失败，请确认 MiaoPic 已启动";
      subHintEl.textContent = errMsg;
      showToast(errMsg, "error", 3800);
      enterInteractiveMode();
    }
  }

  function openFolderPickerForImage(payload, heading, anchor) {
    if (!payload) return;
    let resolvedAnchor = anchor || null;
    if (!resolvedAnchor && lastContextMenu && Date.now() - lastContextMenu.time < 10000) {
      resolvedAnchor = { x: lastContextMenu.x, y: lastContextMenu.y, deltaX: 0, deltaY: 0 };
    }
    openDrawerWithPayload(payload, heading || "选择文件夹存入 MiaoPic", false, resolvedAnchor);
    enterInteractiveMode();
  }

  function findImageFromEvent(e) {
    const t = e.target;
    if (t && t.tagName === "IMG") return t;
    if (t && t.closest) {
      const inner = t.querySelector && t.querySelector("img");
      if (inner && inner.getBoundingClientRect().width >= 40) return inner;
      const anchor = t.closest("a");
      if (anchor) {
        const aImg = anchor.querySelector("img");
        if (aImg) return aImg;
      }
    }
    if (typeof document.elementsFromPoint === "function" && e.clientX >= 0 && e.clientY >= 0) {
      for (const el of document.elementsFromPoint(e.clientX, e.clientY)) {
        if (el && el.tagName === "IMG") return el;
      }
    }
    return null;
  }

  document.addEventListener(
    "pointerdown",
    (e) => {
      if (e.target && e.target.closest && e.target.closest("[data-miaopic-ui='true']")) return;
      if (e.clientX || e.clientY) {
        lastPointerDown = { x: e.clientX, y: e.clientY, time: Date.now() };
      }
    },
    true
  );

  document.addEventListener(
    "contextmenu",
    (e) => {
      if (e.target && e.target.closest && e.target.closest("[data-miaopic-ui='true']")) return;
      if (e.clientX || e.clientY) {
        lastContextMenu = { x: e.clientX, y: e.clientY, time: Date.now() };
      }
    },
    true
  );

  window.addEventListener("resize", () => {
    syncOpenPanelLayout();
  });

  document.addEventListener(
    "dragstart",
    (e) => {
      if (e.target && e.target.closest && e.target.closest("[data-miaopic-ui='true']")) return;
      const mode = getDragMode(settings, extractHostname(location.href));
      if (mode !== "on") return;

      const img = findImageFromEvent(e);
      if (!img) return;
      const rect = img.getBoundingClientRect();
      if (Math.max(rect.width, rect.height) < 36) return;

      const payload = extractSingleImagePayload(img);
      if (!payload) return;

      let startX = e.clientX || 0;
      let startY = e.clientY || 0;
      if (!startX && !startY) {
        if (lastPointerDown && Date.now() - lastPointerDown.time < 2000) {
          startX = lastPointerDown.x;
          startY = lastPointerDown.y;
        } else {
          startX = rect.left + rect.width / 2;
          startY = rect.top + rect.height / 2;
        }
      }

      activeDrag = {
        payload,
        startX,
        startY,
        opened: false,
        dropped: false,
      };
    },
    true
  );

  document.addEventListener(
    "dragover",
    (e) => {
      if (!activeDrag || activeDrag.opened) return;
      if (!e.clientX && !e.clientY) return;
      const dx = e.clientX - activeDrag.startX;
      const dy = e.clientY - activeDrag.startY;
      const dist = Math.hypot(dx, dy);
      if (dist >= DRAG_THRESHOLD_PX) {
        activeDrag.opened = true;
        openDrawerWithPayload(activeDrag.payload, "拖动采集到 MiaoPic", true, {
          x: e.clientX,
          y: e.clientY,
          deltaX: dx,
          deltaY: dy,
        });
        subHintEl.textContent = "拖到文件夹松手直接存入；别处松手可搜索新建";
      }
    },
    true
  );

  document.addEventListener(
    "dragend",
    () => {
      if (!activeDrag) return;
      const wasOpened = activeDrag.opened;
      const wasDropped = activeDrag.dropped;
      activeDrag = null;
      if (wasOpened && !wasDropped) {
        // 按已确认交互：在非目录位置松手后保持面板打开并进入交互态
        enterInteractiveMode();
      }
    },
    true
  );

  document.addEventListener(
    "keydown",
    (e) => {
      if (e.key === "Escape" && (interactiveOpen || (panelEl && panelEl.classList.contains("is-open")))) {
        closeDrawer();
      }
    },
    false
  );

  // ---- 可选：原版图片悬停「存入 MiaoPic」角标（默认关闭） ----
  function applyBadgeTheme(btn, theme) {
    if (!btn) return;
    const vars = themeApi ? themeApi.buildThemeVars(theme || themeApi.getTheme()) : null;
    btn.style.background = vars ? vars["--mp-bg-glass"] : "rgba(18, 22, 32, 0.88)";
    btn.style.color = vars ? vars["--mp-text-primary"] : "#F8FAFC";
    btn.style.borderColor = vars ? vars["--mp-border-hud"] : "rgba(255,255,255,0.22)";
    btn.style.boxShadow = vars ? vars["--mp-shadow-pop"] : "0 6px 18px rgba(0,0,0,0.32)";
  }

  if (themeApi) {
    themeApi.onThemeChange((nextTheme) => {
      if (badgeBtn) applyBadgeTheme(badgeBtn, nextTheme);
    });
  }

  function ensureHoverBadge() {
    if (badgeBtn) return badgeBtn;
    const btn = document.createElement("button");
    btn.type = "button";
    btn.textContent = "存入 MiaoPic";
    btn.setAttribute("data-miaopic-ui", "true");
    Object.assign(btn.style, {
      position: "fixed",
      zIndex: "2147483644",
      display: "none",
      padding: "5px 10px",
      borderRadius: "999px",
      border: "1px solid rgba(255,255,255,0.22)",
      fontSize: "12px",
      fontWeight: "600",
      fontFamily: "system-ui, -apple-system, 'Segoe UI', sans-serif",
      cursor: "pointer",
      backdropFilter: "blur(8px)",
    });
    applyBadgeTheme(btn);
    btn.addEventListener("mouseenter", () => {
      clearBadgeTimers();
    });
    btn.addEventListener("mouseleave", () => scheduleHideBadge());
    btn.addEventListener("click", async (e) => {
      e.preventDefault();
      e.stopPropagation();
      if (!hoveredImg) return;
      const targetImg = hoveredImg;
      const rawPayload = extractSingleImagePayload(targetImg);
      if (!rawPayload) return;
      clearBadgeTimers();
      btn.textContent = "采集中...";
      try {
        const payload = hydrateBlobPayload
          ? await hydrateBlobPayload(rawPayload, targetImg)
          : rawPayload;
        const res = await api.sendMessage({ type: "MIAOPIC_CAPTURE_IMAGE", payload });
        if (res && res.ok) {
          btn.textContent = res.duplicate ? "库中已存在" : "已存入 ✓";
          btn.style.background = "rgba(16, 128, 86, 0.92)";
          btn.style.color = "#FFFFFF";
        } else {
          btn.textContent = "采集失败";
          btn.style.background = "rgba(180, 48, 48, 0.92)";
          btn.style.color = "#FFFFFF";
          showToast((res && res.error) || "采集失败", "error");
        }
      } catch (err) {
        btn.textContent = "采集失败";
        btn.style.background = "rgba(180, 48, 48, 0.92)";
        btn.style.color = "#FFFFFF";
        showToast((err && err.message) || "采集失败", "error");
      }
      if (badgeResetTimer) clearTimeout(badgeResetTimer);
      badgeResetTimer = setTimeout(() => {
        badgeResetTimer = null;
        scheduleHideBadge();
      }, 1300);
    });
    btn.addEventListener("mouseenter", () => {
      if (badgeHideTimer) {
        clearTimeout(badgeHideTimer);
        badgeHideTimer = null;
      }
    });
    document.documentElement.appendChild(btn);
    badgeBtn = btn;
    return btn;
  }

  function scheduleHideBadge() {
    if (badgeHideTimer) clearTimeout(badgeHideTimer);
    badgeHideTimer = setTimeout(() => {
      badgeHideTimer = null;
      hoveredImg = null;
      if (badgeBtn) badgeBtn.style.display = "none";
    }, 240);
  }

  document.addEventListener(
    "mouseover",
    (e) => {
      if (!settings.hoverBadgeEnabled) return;
      const t = e.target;
      if (t && t.tagName === "IMG") {
        const rect = t.getBoundingClientRect();
        if (rect.width < MIN_BADGE_EDGE || rect.height < MIN_BADGE_EDGE) return;
        hoveredImg = t;
        const btn = ensureHoverBadge();
        clearBadgeTimers();
        btn.textContent = "存入 MiaoPic";
        applyBadgeTheme(btn);
        btn.style.left = Math.max(8, Math.round(rect.left + 10)) + "px";
        btn.style.top = Math.max(8, Math.round(rect.top + 10)) + "px";
        btn.style.display = "block";
      }
    },
    true
  );

  document.addEventListener(
    "mouseout",
    (e) => {
      if (e.target && e.target.tagName === "IMG") {
        if (!settings.hoverBadgeEnabled || !badgeBtn || badgeBtn.style.display === "none") {
          if (hoveredImg === e.target) hoveredImg = null;
          return;
        }
        if (e.relatedTarget === badgeBtn || (badgeBtn.contains && badgeBtn.contains(e.relatedTarget))) {
          return;
        }
        scheduleHideBadge();
      } else if (badgeBtn && (e.target === badgeBtn || (badgeBtn.contains && badgeBtn.contains(e.target)))) {
        if (e.relatedTarget === hoveredImg || (badgeBtn.contains && badgeBtn.contains(e.relatedTarget))) {
          return;
        }
        scheduleHideBadge();
      }
    },
    true
  );

  loadSettings();

  root.__MIAOPIC_DRAG_CAPTURE__ = {
    openFolderPickerForImage,
    closeDrawer,
    getHoveredImg: () => hoveredImg,
  };
})(typeof globalThis !== "undefined" ? globalThis : self);
