// 批量保存网页图片全屏浮层（Shadow DOM 隔离）
// 布局：左侧图片网格（复选框 + 分辨率角标 + 格式角标 + 全选/反选/取消全选/重新扫描）
//       右侧控制栏（尺寸筛选、格式筛选、添加文件夹[点击弹出共享文件夹树]、添加标签）
//       右下角操作按钮（取消 / 保存）
(function (root) {
  if (root.__MIAOPIC_BATCH_MODAL__) return;

  const { api, DEFAULT_SETTINGS, parseTagsInput } = root.__MIAOPIC_WEBEXT__;
  const themeApi = root.__MIAOPIC_THEME__ || null;
  const { scanPageImages } = root.__MIAOPIC_SCANNER__;
  const { createFolderTreeUI, injectStyle } = root.__MIAOPIC_FOLDER_TREE_UI__;
  const { showToast } = root.__MIAOPIC_TOAST__;

  const FORMAT_OPTIONS = ["ALL", "PNG", "JPG", "WEBP", "GIF", "AVIF", "SVG"];
  const SIZE_PRESETS = [
    { label: "全部", min: 0 },
    { label: "≥200", min: 200 },
    { label: "≥500", min: 500 },
    { label: "≥1000", min: 1000 },
  ];

  const MODAL_STYLES = `
    :host { all: initial; }
    .mp-bm-backdrop {
      position: fixed;
      inset: 0;
      z-index: 2147483646;
      background: var(--mp-bg-scrim, rgba(8, 10, 16, 0.72));
      backdrop-filter: blur(8px);
      display: flex;
      align-items: center;
      justify-content: center;
      padding: 20px;
      font-family: system-ui, -apple-system, "Segoe UI", "PingFang SC", "Microsoft YaHei", sans-serif;
      color: var(--mp-text-body, #e8edf5);
      box-sizing: border-box;
    }
    .mp-bm-backdrop *, .mp-bm-backdrop *::before, .mp-bm-backdrop *::after {
      box-sizing: border-box;
    }
    .mp-bm-dialog {
      width: min(1240px, calc(100vw - 40px));
      height: min(820px, calc(100vh - 40px));
      background: var(--mp-bg-surface, #111622);
      border: 1px solid var(--mp-border-hud, rgba(255, 255, 255, 0.14));
      border-radius: 16px;
      box-shadow: var(--mp-shadow-modal, 0 28px 80px rgba(0, 0, 0, 0.65));
      display: flex;
      flex-direction: column;
      overflow: hidden;
    }
    .mp-bm-body {
      flex: 1;
      min-height: 0;
      display: flex;
    }
    .mp-bm-left {
      flex: 1;
      min-width: 0;
      display: flex;
      flex-direction: column;
      border-right: 1px solid var(--mp-border-subtle, rgba(255, 255, 255, 0.08));
    }
    .mp-bm-topbar {
      display: flex;
      align-items: center;
      justify-content: space-between;
      gap: 10px;
      padding: 14px 18px;
      border-bottom: 1px solid var(--mp-border-subtle, rgba(255, 255, 255, 0.08));
      flex-shrink: 0;
      flex-wrap: wrap;
    }
    .mp-bm-title-group {
      display: flex;
      align-items: baseline;
      gap: 10px;
    }
    .mp-bm-title {
      font-size: 16px;
      font-weight: 700;
      color: var(--mp-text-primary, #f8fafc);
    }
    .mp-bm-stats {
      font-size: 12px;
      color: var(--mp-text-secondary, #9898A6);
      font-variant-numeric: tabular-nums;
    }
    .mp-bm-tools {
      display: flex;
      gap: 6px;
      flex-wrap: wrap;
    }
    .mp-bm-mini-btn {
      padding: 5px 10px;
      border-radius: 7px;
      border: 1px solid var(--mp-border-input, rgba(255, 255, 255, 0.14));
      background: var(--mp-bg-chip, rgba(255, 255, 255, 0.06));
      color: var(--mp-text-body, #e2e8f0);
      font-size: 12px;
      font-family: inherit;
      cursor: pointer;
    }
    .mp-bm-mini-btn:hover {
      background: var(--mp-bg-hover, rgba(255, 255, 255, 0.14));
    }
    .mp-bm-grid-wrap {
      flex: 1;
      min-height: 0;
      overflow-y: auto;
      padding: 14px 18px;
      background: var(--mp-bg-canvas, #0b0b0e);
    }
    .mp-bm-grid-wrap::-webkit-scrollbar { width: 7px; }
    .mp-bm-grid-wrap::-webkit-scrollbar-thumb {
      background: var(--mp-scrollbar, rgba(255, 255, 255, 0.16));
      border-radius: 999px;
    }
    .mp-bm-grid {
      display: grid;
      grid-template-columns: repeat(auto-fill, minmax(156px, 1fr));
      gap: 12px;
    }
    .mp-bm-card {
      position: relative;
      border-radius: 10px;
      overflow: hidden;
      background: var(--mp-bg-card-media, #1a2131);
      border: 2px solid var(--mp-border-subtle, transparent);
      aspect-ratio: 1 / 1;
      cursor: pointer;
      transition: border-color 110ms ease, transform 100ms ease;
    }
    .mp-bm-card:hover {
      border-color: var(--mp-border-strong, rgba(148, 163, 184, 0.55));
    }
    .mp-bm-card.is-selected {
      border-color: var(--mp-accent, #FF642B);
      box-shadow: 0 0 0 1px var(--mp-accent-ring, rgba(255, 100, 43, 0.42));
    }
    .mp-bm-card img {
      width: 100%;
      height: 100%;
      object-fit: cover;
      display: block;
      background: var(--mp-bg-card-media, #0d111a);
    }
    .mp-bm-check {
      position: absolute;
      left: 7px;
      top: 7px;
      width: 20px;
      height: 20px;
      border-radius: 6px;
      border: 1.5px solid rgba(255, 255, 255, 0.85);
      background: rgba(12, 16, 24, 0.58);
      color: transparent;
      font-size: 12px;
      font-weight: 800;
      display: flex;
      align-items: center;
      justify-content: center;
    }
    .mp-bm-card.is-selected .mp-bm-check {
      background: var(--mp-accent, #2563eb);
      border-color: var(--mp-accent, #93c5fd);
      color: var(--mp-text-on-accent, #fff);
    }
    .mp-bm-badge-fmt {
      position: absolute;
      right: 7px;
      top: 7px;
      padding: 2px 6px;
      border-radius: 5px;
      background: rgba(12, 16, 24, 0.78);
      color: #f4f4f7;
      font-size: 10px;
      font-weight: 700;
      letter-spacing: 0.03em;
    }
    .mp-bm-badge-dim {
      position: absolute;
      left: 7px;
      bottom: 7px;
      padding: 2px 6px;
      border-radius: 5px;
      background: rgba(12, 16, 24, 0.78);
      color: #f4f4f7;
      font-size: 10.5px;
      font-variant-numeric: tabular-nums;
    }
    .mp-bm-empty {
      padding: 56px 20px;
      text-align: center;
      color: var(--mp-text-muted, #94a3b8);
      font-size: 13px;
    }
    .mp-bm-right {
      width: 310px;
      flex-shrink: 0;
      display: flex;
      flex-direction: column;
      padding: 16px;
      gap: 16px;
      overflow-y: auto;
      background: var(--mp-bg-sidebar, rgba(255, 255, 255, 0.02));
    }
    .mp-bm-section {
      display: flex;
      flex-direction: column;
      gap: 8px;
    }
    .mp-bm-label {
      font-size: 12px;
      font-weight: 700;
      color: var(--mp-text-secondary, #cbd5e1);
      letter-spacing: 0.02em;
    }
    .mp-bm-size-row {
      display: flex;
      align-items: center;
      gap: 6px;
    }
    .mp-bm-input {
      width: 100%;
      min-width: 0;
      height: 32px;
      padding: 0 9px;
      border-radius: var(--mp-radius-sm, 6px);
      border: 1px solid var(--mp-border-input, rgba(255, 255, 255, 0.14));
      background: var(--mp-bg-input, #18181B);
      color: var(--mp-text-primary, #F5F5F7);
      font-size: 12.5px;
      font-family: inherit;
    }
    .mp-bm-input:focus {
      border-color: var(--mp-accent, #FF642B);
      background: var(--mp-bg-input-focus, rgba(24, 24, 30, 0.92));
    }
    .mp-bm-input:focus-visible,
    .mp-bm-mini-btn:focus-visible,
    .mp-bm-chip:focus-visible,
    .mp-bm-folder-btn:focus-visible,
    .mp-bm-btn:focus-visible {
      outline: 2px solid var(--mp-accent-ring, rgba(255, 100, 43, 0.55));
      outline-offset: 2px;
    }
    @media (prefers-reduced-motion: reduce) {
      .mp-bm-backdrop *, .mp-bm-backdrop *::before, .mp-bm-backdrop *::after {
        transition-duration: 0.01ms !important;
        animation-duration: 0.01ms !important;
      }
    }
    .mp-bm-chips {
      display: flex;
      flex-wrap: wrap;
      gap: 6px;
    }
    .mp-bm-chip {
      padding: 4px 9px;
      border-radius: 999px;
      border: 1px solid var(--mp-border-subtle, rgba(255, 255, 255, 0.14));
      background: var(--mp-bg-chip, rgba(255, 255, 255, 0.05));
      color: var(--mp-text-secondary, #cbd5e1);
      font-size: 11.5px;
      font-family: inherit;
      cursor: pointer;
    }
    .mp-bm-chip:hover {
      background: var(--mp-bg-hover, rgba(255, 255, 255, 0.12));
    }
    .mp-bm-chip.is-active {
      background: var(--mp-accent-soft-strong, rgba(59, 130, 246, 0.28));
      border-color: var(--mp-accent-ring, rgba(96, 165, 250, 0.72));
      color: var(--mp-accent-text, #eff6ff);
    }
    .mp-bm-tag-pill {
      display: inline-flex;
      align-items: center;
      gap: 4px;
      padding: 3px 8px;
      border-radius: 999px;
      background: var(--mp-accent-soft, rgba(59, 130, 246, 0.2));
      border: 1px solid var(--mp-accent-ring, rgba(96, 165, 250, 0.45));
      color: var(--mp-accent-text, #dbeafe);
      font-size: 11.5px;
    }
    .mp-bm-tag-x {
      border: none;
      background: transparent;
      color: var(--mp-accent-text, #93c5fd);
      cursor: pointer;
      padding: 0 2px;
      font-size: 12px;
      line-height: 1;
    }
    .mp-bm-folder-btn {
      width: 100%;
      padding: 8px 11px;
      border-radius: 8px;
      border: 1px dashed var(--mp-accent-ring, rgba(96, 165, 250, 0.55));
      background: var(--mp-accent-soft, rgba(59, 130, 246, 0.1));
      color: var(--mp-accent-text, #bfdbfe);
      font-size: 12.5px;
      font-weight: 600;
      font-family: inherit;
      cursor: pointer;
      text-align: left;
    }
    .mp-bm-folder-btn:hover {
      background: var(--mp-accent-soft-strong, rgba(59, 130, 246, 0.2));
    }
    .mp-bm-footer {
      display: flex;
      align-items: center;
      justify-content: space-between;
      gap: 12px;
      padding: 12px 18px;
      border-top: 1px solid var(--mp-border-subtle, rgba(255, 255, 255, 0.08));
      background: var(--mp-bg-footer, rgba(12, 16, 24, 0.85));
      flex-shrink: 0;
    }
    .mp-bm-prog {
      flex: 1;
      min-width: 0;
      display: flex;
      align-items: center;
      gap: 10px;
      font-size: 12px;
      color: var(--mp-text-secondary, #9898A6);
      font-variant-numeric: tabular-nums;
    }
    .mp-bm-prog-track {
      flex: 1;
      max-width: 280px;
      height: 6px;
      border-radius: 999px;
      background: var(--mp-bg-chip, rgba(255, 255, 255, 0.12));
      overflow: hidden;
    }
    .mp-bm-prog-fill {
      height: 100%;
      width: 0%;
      background: var(--mp-accent, #FF642B);
      transition: width 140ms ease;
    }
    .mp-bm-actions {
      display: flex;
      gap: 8px;
      margin-left: auto;
    }
    .mp-bm-btn {
      padding: 8px 18px;
      border-radius: var(--mp-radius-sm, 6px);
      border: 1px solid var(--mp-border-input, rgba(255, 255, 255, 0.14));
      background: var(--mp-bg-chip, rgba(255, 255, 255, 0.08));
      color: var(--mp-text-primary, #F5F5F7);
      font-size: 13px;
      font-weight: 600;
      font-family: inherit;
      cursor: pointer;
      transition: background 130ms ease, transform 90ms ease;
    }
    .mp-bm-btn:active:not(:disabled) { transform: scale(0.98); }
    .mp-bm-btn:hover { background: var(--mp-bg-hover, rgba(255, 255, 255, 0.15)); }
    .mp-bm-btn.primary {
      background: var(--mp-accent, #FF642B);
      border-color: var(--mp-accent, #FF642B);
      color: var(--mp-text-on-accent, #FFFFFF);
    }
    .mp-bm-btn.primary:hover { background: var(--mp-accent-hover, #FF7B4A); }
    .mp-bm-btn.primary:disabled {
      opacity: 0.5;
      cursor: not-allowed;
    }
    .mp-bm-btn.danger {
      background: var(--mp-danger-soft, rgba(220, 38, 38, 0.2));
      border-color: var(--mp-danger-ring, rgba(248, 113, 113, 0.5));
      color: var(--mp-danger-text, #fecaca);
    }
    .mp-bm-popover {
      position: fixed;
      inset: 0;
      z-index: 2147483647;
      display: flex;
      align-items: center;
      justify-content: center;
      background: var(--mp-bg-scrim, rgba(6, 9, 14, 0.5));
    }
    .mp-bm-popover-card {
      width: 340px;
      max-width: calc(100vw - 32px);
      min-height: min(540px, 100%);
      height: auto;
      max-height: 100%;
      overflow: hidden;
      padding: 14px;
      border-radius: 13px;
      background: var(--mp-bg-popover, #141a28);
      border: 1px solid var(--mp-border-hud, rgba(255, 255, 255, 0.16));
      box-shadow: var(--mp-shadow-modal, 0 24px 64px rgba(0, 0, 0, 0.65));
      display: flex;
      flex-direction: column;
      gap: 10px;
    }
    .mp-bm-popover-head {
      display: flex;
      align-items: center;
      justify-content: space-between;
      font-size: 13.5px;
      font-weight: 700;
      color: var(--mp-text-primary, #f8fafc);
      flex-shrink: 0;
    }
  `;

  let hostEl = null;
  let shadow = null;
  let allImages = [];
  let selectedIds = new Set();
  let minWidth = 0;
  let minHeight = 0;
  let activeFormat = "ALL";
  let selectedFolders = []; // [{ id, name }]
  let tags = [];
  let activeJobId = null;
  let saving = false;
  let popoverEl = null;
  let popoverTreeUI = null;
  let onKeyHandler = null;
  let progStateEl = null;
  let unbindTheme = null;

  function stopKeyProp(el) {
    for (const evt of ["keydown", "keyup", "keypress"]) {
      el.addEventListener(evt, (e) => e.stopPropagation());
    }
  }

  function passesFilter(img) {
    if (activeFormat !== "ALL" && img.format !== activeFormat) return false;
    if (minWidth > 0 && img.width > 0 && img.width < minWidth) return false;
    if (minHeight > 0 && img.height > 0 && img.height < minHeight) return false;
    if ((minWidth > 0 || minHeight > 0) && img.width === 0 && img.height === 0) {
      const edge = img.renderedMaxEdge || 0;
      if (edge > 0 && edge < Math.max(minWidth, minHeight)) return false;
    }
    return true;
  }

  function closePopover() {
    if (popoverTreeUI) {
      popoverTreeUI.destroy();
      popoverTreeUI = null;
    }
    if (popoverEl) {
      popoverEl.remove();
      popoverEl = null;
    }
  }

  function closeModal() {
    closePopover();
    if (unbindTheme) {
      unbindTheme();
      unbindTheme = null;
    }
    if (onKeyHandler) {
      document.removeEventListener("keydown", onKeyHandler, true);
      onKeyHandler = null;
    }
    if (hostEl) {
      hostEl.remove();
      hostEl = null;
      shadow = null;
    }
    activeJobId = null;
    saving = false;
    progStateEl = null;
  }

  function handleProgressUpdate(progress) {
    if (!hostEl || !progStateEl || !progress) return;
    if (activeJobId && progress.jobId !== activeJobId) return;
    activeJobId = progress.jobId;
    const total = Math.max(1, Number(progress.total || 1));
    const cur = Math.min(total, Number(progress.current || 0));
    const fill = progStateEl.querySelector(".mp-bm-prog-fill");
    const text = progStateEl.querySelector(".mp-bm-prog-text");
    if (fill) fill.style.width = `${Math.round((cur / total) * 100)}%`;
    if (text) {
      if (progress.done) {
        text.textContent = progress.cancelled
          ? `已停止：新增 ${progress.saved} · 重复 ${progress.duplicates} · 失败 ${progress.failed}`
          : `保存完成：新增 ${progress.saved} · 重复 ${progress.duplicates} · 失败 ${progress.failed}`;
      } else {
        text.textContent = `正在保存 ${cur}/${total}（新增 ${progress.saved}，重复 ${progress.duplicates}${progress.failed ? `，失败 ${progress.failed}` : ""}）`;
      }
    }
  }

  async function openBatchModal() {
    if (hostEl) {
      closeModal();
    }
    const cfg = await api.storageGet(DEFAULT_SETTINGS);
    tags = parseTagsInput(cfg.defaultTags);
    selectedFolders = [];
    minWidth = 0;
    minHeight = 0;
    activeFormat = "ALL";
    saving = false;
    activeJobId = null;

    allImages = scanPageImages({ minEdge: 0, includeBackground: true });
    selectedIds = new Set(allImages.filter((i) => i.width >= 150 || i.height >= 150 || i.width === 0).map((i) => i.id));
    if (selectedIds.size === 0 && allImages.length > 0) {
      for (const i of allImages) selectedIds.add(i.id);
    }

    hostEl = document.createElement("div");
    hostEl.setAttribute("data-miaopic-ui", "true");
    shadow = hostEl.attachShadow({ mode: "open" });

    if (themeApi) {
      unbindTheme = themeApi.bindThemeTarget(shadow);
      void themeApi.syncThemeFromDesktop();
    }

    const style = document.createElement("style");
    style.textContent = MODAL_STYLES;
    shadow.appendChild(style);
    injectStyle(shadow);

    const backdrop = document.createElement("div");
    backdrop.className = "mp-bm-backdrop";

    const dialog = document.createElement("div");
    dialog.className = "mp-bm-dialog";
    stopKeyProp(dialog);

    const body = document.createElement("div");
    body.className = "mp-bm-body";

    // ---- 左侧 ----
    const left = document.createElement("div");
    left.className = "mp-bm-left";

    const topbar = document.createElement("div");
    topbar.className = "mp-bm-topbar";
    const titleGroup = document.createElement("div");
    titleGroup.className = "mp-bm-title-group";
    const title = document.createElement("div");
    title.className = "mp-bm-title";
    title.textContent = "批量保存网页图片";
    const stats = document.createElement("div");
    stats.className = "mp-bm-stats";
    titleGroup.append(title, stats);

    const tools = document.createElement("div");
    tools.className = "mp-bm-tools";
    const makeMini = (label, fn) => {
      const b = document.createElement("button");
      b.type = "button";
      b.className = "mp-bm-mini-btn";
      b.textContent = label;
      b.addEventListener("click", fn);
      return b;
    };
    const selectAllBtn = makeMini("全选", () => {
      for (const img of allImages.filter(passesFilter)) selectedIds.add(img.id);
      renderGrid();
    });
    const invertBtn = makeMini("反选", () => {
      for (const img of allImages.filter(passesFilter)) {
        if (selectedIds.has(img.id)) selectedIds.delete(img.id);
        else selectedIds.add(img.id);
      }
      renderGrid();
    });
    const clearSelBtn = makeMini("取消全选", () => {
      for (const img of allImages.filter(passesFilter)) selectedIds.delete(img.id);
      renderGrid();
    });
    const rescanBtn = makeMini("重新扫描", () => {
      const prevIds = new Set(allImages.map((i) => i.id));
      allImages = scanPageImages({ minEdge: 0, includeBackground: true });
      const nextIds = new Set(allImages.map((i) => i.id));
      for (const id of Array.from(selectedIds)) {
        if (!nextIds.has(id)) selectedIds.delete(id);
      }
      for (const img of allImages) {
        if (!prevIds.has(img.id) && (img.width >= 150 || img.height >= 150 || img.width === 0)) {
          selectedIds.add(img.id);
        }
      }
      renderGrid();
      showToast(`重新扫描完成，共 ${allImages.length} 张图片`, "info", 2000);
    });
    tools.append(selectAllBtn, invertBtn, clearSelBtn, rescanBtn);
    topbar.append(titleGroup, tools);

    const gridWrap = document.createElement("div");
    gridWrap.className = "mp-bm-grid-wrap";
    const grid = document.createElement("div");
    grid.className = "mp-bm-grid";
    gridWrap.appendChild(grid);
    left.append(topbar, gridWrap);

    // ---- 右侧 ----
    const right = document.createElement("div");
    right.className = "mp-bm-right";

    // 1. 尺寸筛选
    const sizeSec = document.createElement("div");
    sizeSec.className = "mp-bm-section";
    const sizeLabel = document.createElement("div");
    sizeLabel.className = "mp-bm-label";
    sizeLabel.textContent = "筛选图片尺寸（最小像素）";
    const sizeRow = document.createElement("div");
    sizeRow.className = "mp-bm-size-row";
    const minWInput = document.createElement("input");
    minWInput.type = "number";
    minWInput.min = "0";
    minWInput.placeholder = "最小宽";
    minWInput.className = "mp-bm-input";
    const timesSpan = document.createElement("span");
    timesSpan.textContent = "×";
    timesSpan.style.color = "var(--mp-text-muted, #64748b)";
    const minHInput = document.createElement("input");
    minHInput.type = "number";
    minHInput.min = "0";
    minHInput.placeholder = "最小高";
    minHInput.className = "mp-bm-input";
    stopKeyProp(minWInput);
    stopKeyProp(minHInput);
    minWInput.addEventListener("input", () => {
      minWidth = Math.max(0, Number(minWInput.value || 0));
      syncPresetChips();
      renderGrid();
    });
    minHInput.addEventListener("input", () => {
      minHeight = Math.max(0, Number(minHInput.value || 0));
      syncPresetChips();
      renderGrid();
    });
    sizeRow.append(minWInput, timesSpan, minHInput);

    const sizePresets = document.createElement("div");
    sizePresets.className = "mp-bm-chips";
    const presetBtns = SIZE_PRESETS.map((p) => {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "mp-bm-chip";
      btn.textContent = p.label;
      btn.addEventListener("click", () => {
        minWidth = p.min;
        minHeight = p.min;
        minWInput.value = p.min ? String(p.min) : "";
        minHInput.value = p.min ? String(p.min) : "";
        syncPresetChips();
        renderGrid();
      });
      sizePresets.appendChild(btn);
      return { p, btn };
    });
    function syncPresetChips() {
      for (const { p, btn } of presetBtns) {
        btn.classList.toggle("is-active", minWidth === p.min && minHeight === p.min);
      }
    }
    syncPresetChips();
    sizeSec.append(sizeLabel, sizeRow, sizePresets);

    // 2. 格式筛选
    const fmtSec = document.createElement("div");
    fmtSec.className = "mp-bm-section";
    const fmtLabel = document.createElement("div");
    fmtLabel.className = "mp-bm-label";
    fmtLabel.textContent = "筛选图片格式";
    const fmtChips = document.createElement("div");
    fmtChips.className = "mp-bm-chips";
    const fmtBtns = FORMAT_OPTIONS.map((fmt) => {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "mp-bm-chip";
      btn.textContent = fmt === "ALL" ? "全部" : fmt;
      btn.addEventListener("click", () => {
        activeFormat = fmt;
        for (const item of fmtBtns) item.btn.classList.toggle("is-active", item.fmt === activeFormat);
        renderGrid();
      });
      fmtChips.appendChild(btn);
      return { fmt, btn };
    });
    fmtBtns[0].btn.classList.add("is-active");
    fmtSec.append(fmtLabel, fmtChips);

    // 3. 添加文件夹
    const folderSec = document.createElement("div");
    folderSec.className = "mp-bm-section";
    const folderLabel = document.createElement("div");
    folderLabel.className = "mp-bm-label";
    folderLabel.textContent = "添加文件夹";
    const folderChips = document.createElement("div");
    folderChips.className = "mp-bm-chips";
    const pickFolderBtn = document.createElement("button");
    pickFolderBtn.type = "button";
    pickFolderBtn.className = "mp-bm-folder-btn";
    pickFolderBtn.textContent = "+ 选择 / 新建目标文件夹...";
    pickFolderBtn.addEventListener("click", () => openFolderPopover());
    folderSec.append(folderLabel, folderChips, pickFolderBtn);

    function renderFolderChips() {
      folderChips.textContent = "";
      if (selectedFolders.length === 0) {
        const tip = document.createElement("span");
        tip.style.cssText = "font-size:12px;color:var(--mp-text-muted, #94a3b8);";
        tip.textContent = "未分类（直接存入素材库）";
        folderChips.appendChild(tip);
        return;
      }
      for (const f of selectedFolders) {
        const pill = document.createElement("span");
        pill.className = "mp-bm-tag-pill";
        const nm = document.createElement("span");
        nm.textContent = f.name;
        const rm = document.createElement("button");
        rm.type = "button";
        rm.className = "mp-bm-tag-x";
        rm.textContent = "×";
        rm.addEventListener("click", () => {
          selectedFolders = selectedFolders.filter((x) => x.id !== f.id);
          renderFolderChips();
        });
        pill.append(nm, rm);
        folderChips.appendChild(pill);
      }
    }
    renderFolderChips();

    function openFolderPopover() {
      closePopover();
      popoverEl = document.createElement("div");
      popoverEl.className = "mp-bm-popover";
      popoverEl.addEventListener("click", (e) => {
        if (e.target === popoverEl) closePopover();
      });

      const card = document.createElement("div");
      card.className = "mp-bm-popover-card";
      const pHead = document.createElement("div");
      pHead.className = "mp-bm-popover-head";
      const pTitle = document.createElement("span");
      pTitle.textContent = "选择或新建目标文件夹";
      const pDone = document.createElement("button");
      pDone.type = "button";
      pDone.className = "mp-bm-mini-btn";
      pDone.textContent = "完成";
      pDone.addEventListener("click", () => closePopover());
      pHead.append(pTitle, pDone);

      popoverTreeUI = createFolderTreeUI({
        shadowRoot: shadow,
        mode: "multi",
        enableDrop: false,
        initialSelectedIds: selectedFolders.map((f) => f.id),
        onSelectionChange: (_ids, objs) => {
          selectedFolders = objs.map((o) => ({ id: o.id, name: o.name }));
          renderFolderChips();
        },
      });
      card.append(pHead, popoverTreeUI.el);
      popoverEl.appendChild(card);
      shadow.appendChild(popoverEl);
      popoverTreeUI.reload();
      popoverTreeUI.focusSearch();
    }

    // 4. 添加标签
    const tagSec = document.createElement("div");
    tagSec.className = "mp-bm-section";
    const tagLabel = document.createElement("div");
    tagLabel.className = "mp-bm-label";
    tagLabel.textContent = "添加标签（回车或逗号添加）";
    const tagInput = document.createElement("input");
    tagInput.type = "text";
    tagInput.className = "mp-bm-input";
    tagInput.placeholder = "例如：参考, 角色设计";
    stopKeyProp(tagInput);
    const tagList = document.createElement("div");
    tagList.className = "mp-bm-chips";

    function renderTags() {
      tagList.textContent = "";
      for (const t of tags) {
        const pill = document.createElement("span");
        pill.className = "mp-bm-tag-pill";
        const nm = document.createElement("span");
        nm.textContent = t;
        const rm = document.createElement("button");
        rm.type = "button";
        rm.className = "mp-bm-tag-x";
        rm.textContent = "×";
        rm.addEventListener("click", () => {
          tags = tags.filter((x) => x !== t);
          renderTags();
        });
        pill.append(nm, rm);
        tagList.appendChild(pill);
      }
    }
    function commitTagInput() {
      const added = parseTagsInput(tagInput.value);
      for (const t of added) {
        if (!tags.includes(t)) tags.push(t);
      }
      tagInput.value = "";
      renderTags();
    }
    tagInput.addEventListener("keydown", (e) => {
      if (e.key === "Enter" || e.key === "," || e.key === "，") {
        e.preventDefault();
        commitTagInput();
      }
    });
    tagInput.addEventListener("blur", () => {
      if (tagInput.value.trim()) commitTagInput();
    });
    renderTags();
    tagSec.append(tagLabel, tagInput, tagList);

    right.append(sizeSec, fmtSec, folderSec, tagSec);
    body.append(left, right);

    // ---- 底部栏（右下角取消/保存） ----
    const footer = document.createElement("div");
    footer.className = "mp-bm-footer";

    progStateEl = document.createElement("div");
    progStateEl.className = "mp-bm-prog";
    progStateEl.style.visibility = "hidden";
    const track = document.createElement("div");
    track.className = "mp-bm-prog-track";
    const fill = document.createElement("div");
    fill.className = "mp-bm-prog-fill";
    track.appendChild(fill);
    const progText = document.createElement("span");
    progText.className = "mp-bm-prog-text";
    progStateEl.append(track, progText);

    const actions = document.createElement("div");
    actions.className = "mp-bm-actions";
    const cancelBtn = document.createElement("button");
    cancelBtn.type = "button";
    cancelBtn.className = "mp-bm-btn";
    cancelBtn.textContent = "取消";
    cancelBtn.addEventListener("click", () => {
      if (saving && activeJobId) {
        api.sendMessage({ type: "MIAOPIC_CANCEL_JOB", jobId: activeJobId }).catch(() => {});
        cancelBtn.disabled = true;
        cancelBtn.textContent = "停止中...";
      } else {
        closeModal();
      }
    });

    const saveBtn = document.createElement("button");
    saveBtn.type = "button";
    saveBtn.className = "mp-bm-btn primary";
    saveBtn.textContent = "保存";
    saveBtn.addEventListener("click", async () => {
      if (saving) return;
      if (tagInput.value.trim()) commitTagInput();
      const chosen = allImages.filter((img) => passesFilter(img) && selectedIds.has(img.id));
      if (chosen.length === 0) return;

      saving = true;
      saveBtn.disabled = true;
      cancelBtn.className = "mp-bm-btn danger";
      cancelBtn.textContent = "停止保存";
      progStateEl.style.visibility = "visible";
      fill.style.width = "0%";
      progText.textContent = `准备保存 ${chosen.length} 张图片...`;

      try {
        const res = await api.sendMessage({
          type: "MIAOPIC_RUN_BATCH_CAPTURE",
          items: chosen,
          targetFolderIds: selectedFolders.map((f) => f.id),
          tags: tags.slice(),
          title: "批量保存图片",
        });
        saving = false;
        cancelBtn.className = "mp-bm-btn";
        cancelBtn.disabled = false;
        cancelBtn.textContent = "关闭";
        if (res && res.ok) {
          saveBtn.textContent = "已完成";
          if (!res.failed && !res.cancelled) {
            setTimeout(() => closeModal(), 900);
          }
        } else {
          progText.textContent = (res && res.error) || "批量保存失败";
          saveBtn.disabled = false;
          saveBtn.textContent = `重试保存 (${chosen.length})`;
        }
      } catch (e) {
        saving = false;
        cancelBtn.className = "mp-bm-btn";
        cancelBtn.disabled = false;
        cancelBtn.textContent = "关闭";
        saveBtn.disabled = false;
        progText.textContent = (e && e.message) || "批量保存失败";
      }
    });
    actions.append(cancelBtn, saveBtn);
    footer.append(progStateEl, actions);

    dialog.append(body, footer);
    backdrop.appendChild(dialog);
    shadow.appendChild(backdrop);
    document.documentElement.appendChild(hostEl);

    function renderGrid() {
      const visible = allImages.filter(passesFilter);
      const selectedVisibleCount = visible.filter((img) => selectedIds.has(img.id)).length;
      stats.textContent = `共扫描 ${allImages.length} 张 · 当前显示 ${visible.length} 张 · 已选 ${selectedVisibleCount} 张`;
      if (!saving) {
        saveBtn.disabled = selectedVisibleCount === 0;
        saveBtn.textContent = selectedVisibleCount > 0 ? `保存 (${selectedVisibleCount})` : "保存";
      }

      grid.textContent = "";
      if (visible.length === 0) {
        const empty = document.createElement("div");
        empty.className = "mp-bm-empty";
        empty.textContent = allImages.length === 0
          ? "未在当前页面检测到可采集图片（可先向下滚动加载后再点“重新扫描”）"
          : "当前筛选条件下没有匹配图片，请放宽尺寸或格式条件";
        grid.appendChild(empty);
        return;
      }

      const frag = document.createDocumentFragment();
      for (const item of visible) {
        const card = document.createElement("div");
        card.className = "mp-bm-card";
        if (selectedIds.has(item.id)) card.classList.add("is-selected");

        const im = document.createElement("img");
        im.loading = "lazy";
        im.referrerPolicy = "no-referrer";
        im.src = item.previewUrl || item.url;
        im.alt = item.alt || "";
        im.addEventListener("load", () => {
          if ((!item.width || !item.height) && im.naturalWidth > 0 && im.naturalHeight > 0) {
            item.width = im.naturalWidth;
            item.height = im.naturalHeight;
            dimBadge.textContent = `${item.width}×${item.height}`;
          }
        });
        im.addEventListener("error", () => {
          if (item.fallbackUrl && im.src !== item.fallbackUrl) {
            im.src = item.fallbackUrl;
          }
        });

        const check = document.createElement("div");
        check.className = "mp-bm-check";
        check.textContent = "✓";

        const fmtBadge = document.createElement("div");
        fmtBadge.className = "mp-bm-badge-fmt";
        fmtBadge.textContent = item.format || "IMG";

        const dimBadge = document.createElement("div");
        dimBadge.className = "mp-bm-badge-dim";
        dimBadge.textContent = item.width && item.height ? `${item.width}×${item.height}` : "探测中";

        card.append(im, check, fmtBadge, dimBadge);
        card.addEventListener("click", () => {
          if (selectedIds.has(item.id)) selectedIds.delete(item.id);
          else selectedIds.add(item.id);
          card.classList.toggle("is-selected", selectedIds.has(item.id));
          const cnt = allImages.filter((x) => passesFilter(x) && selectedIds.has(x.id)).length;
          stats.textContent = `共扫描 ${allImages.length} 张 · 当前显示 ${visible.length} 张 · 已选 ${cnt} 张`;
          if (!saving) {
            saveBtn.disabled = cnt === 0;
            saveBtn.textContent = cnt > 0 ? `保存 (${cnt})` : "保存";
          }
        });
        frag.appendChild(card);
      }
      grid.appendChild(frag);
    }

    onKeyHandler = (e) => {
      if (e.key === "Escape") {
        e.preventDefault();
        if (popoverEl) closePopover();
        else if (!saving) closeModal();
      }
    };
    document.addEventListener("keydown", onKeyHandler, true);

    renderGrid();
  }

  root.__MIAOPIC_BATCH_MODAL__ = {
    openBatchModal,
    closeModal,
    handleProgressUpdate,
  };
})(typeof globalThis !== "undefined" ? globalThis : self);
