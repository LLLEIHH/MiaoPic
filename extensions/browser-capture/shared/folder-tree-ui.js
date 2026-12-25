// 共享「采集文件夹树列表」组件（可嵌入 Shadow DOM：拖动面板 / 区域截图选目录 / 右键选目录 / 批量保存选目录）
(function (root) {
  if (root.__MIAOPIC_FOLDER_TREE_UI__) return;

  const { api, buildFolderTree, filterFolderTree } = root.__MIAOPIC_WEBEXT__;

  const STYLES = `
    .mp-ft-root {
      display: flex;
      flex-direction: column;
      gap: 7px;
      flex: 1 1 auto;
      width: 100%;
      min-height: 0;
      color: var(--mp-text-body, #e8edf5);
      font-family: system-ui, -apple-system, "Segoe UI", "PingFang SC", "Microsoft YaHei", sans-serif;
      font-size: 13px;
      line-height: 1.4;
      box-sizing: border-box;
      position: relative;
      user-select: none;
    }
    .mp-ft-root *, .mp-ft-root *::before, .mp-ft-root *::after {
      box-sizing: border-box;
    }
    .mp-ft-search-wrap {
      display: flex;
      align-items: center;
      gap: 6px;
      padding: 0 10px;
      height: 32px;
      border-radius: 8px;
      background: var(--mp-bg-input, rgba(255, 255, 255, 0.06));
      border: 1px solid var(--mp-border-input, rgba(255, 255, 255, 0.12));
      flex-shrink: 0;
      transition: border-color 120ms ease, background 120ms ease;
    }
    .mp-ft-search-wrap:focus-within {
      border-color: var(--mp-accent, #60a5fa);
      background: var(--mp-bg-input-focus, rgba(255, 255, 255, 0.09));
    }
    .mp-ft-search-icon {
      width: 14px;
      height: 14px;
      color: var(--mp-text-muted, #94a3b8);
      flex-shrink: 0;
    }
    .mp-ft-search-input {
      flex: 1;
      min-width: 0;
      border: none;
      outline: none;
      background: transparent;
      color: var(--mp-text-primary, #f8fafc);
      font-size: 12.5px;
      font-family: inherit;
    }
    .mp-ft-search-input::placeholder {
      color: var(--mp-text-muted, #7c8aa3);
    }
    .mp-ft-icon-btn {
      width: 22px;
      height: 22px;
      border: none;
      border-radius: 5px;
      background: transparent;
      color: var(--mp-text-secondary, #94a3b8);
      cursor: pointer;
      display: inline-flex;
      align-items: center;
      justify-content: center;
      padding: 0;
      flex-shrink: 0;
    }
    .mp-ft-icon-btn:hover {
      background: var(--mp-bg-hover, rgba(255, 255, 255, 0.1));
      color: var(--mp-text-primary, #f1f5f9);
    }
    .mp-ft-create-top {
      display: flex;
      align-items: center;
      gap: 6px;
      width: 100%;
      padding: 7px 10px;
      border-radius: 8px;
      border: 1px dashed var(--mp-accent-ring, rgba(96, 165, 250, 0.65));
      background: var(--mp-accent-soft, rgba(59, 130, 246, 0.14));
      color: var(--mp-accent-text, #bfdbfe);
      font-size: 12.5px;
      font-weight: 600;
      font-family: inherit;
      text-align: left;
      cursor: pointer;
      flex-shrink: 0;
      transition: background 120ms ease, border-color 120ms ease;
    }
    .mp-ft-create-top:hover {
      background: var(--mp-accent-soft-strong, rgba(59, 130, 246, 0.24));
      border-color: var(--mp-accent, #93c5fd);
    }
    .mp-ft-create-top:disabled {
      opacity: 0.6;
      cursor: wait;
    }
    .mp-ft-quick {
      display: flex;
      flex-direction: column;
      gap: 5px;
      flex-shrink: 0;
    }
    .mp-ft-uncat {
      display: flex;
      align-items: center;
      gap: 8px;
      width: 100%;
      padding: 6px 10px;
      border-radius: 8px;
      border: 1px solid var(--mp-border-subtle, rgba(255, 255, 255, 0.08));
      background: var(--mp-bg-subtle, rgba(255, 255, 255, 0.04));
      color: var(--mp-text-body, #e2e8f0);
      font-size: 12.5px;
      font-weight: 500;
      font-family: inherit;
      cursor: pointer;
      text-align: left;
      transition: background 100ms ease, border-color 100ms ease, transform 80ms ease;
    }
    .mp-ft-uncat:hover {
      background: var(--mp-bg-hover, rgba(255, 255, 255, 0.1));
    }
    .mp-ft-uncat.is-selected {
      background: var(--mp-accent-soft, rgba(59, 130, 246, 0.2));
      border-color: var(--mp-accent-ring, rgba(96, 165, 250, 0.6));
      color: var(--mp-accent-text, #dbeafe);
    }
    .mp-ft-uncat.is-dragover {
      background: var(--mp-accent-soft-strong, rgba(59, 130, 246, 0.34));
      border-color: var(--mp-accent, #60a5fa);
      transform: scale(1.01);
    }
    .mp-ft-recent-wrap {
      display: flex;
      flex-direction: column;
      gap: 4px;
    }
    .mp-ft-recent-label {
      font-size: 11px;
      color: var(--mp-text-muted, #7c8aa3);
      padding: 0 2px;
    }
    .mp-ft-recent-chips {
      display: flex;
      flex-wrap: wrap;
      gap: 5px;
    }
    .mp-ft-chip {
      display: inline-flex;
      align-items: center;
      gap: 4px;
      max-width: 100%;
      padding: 3px 8px;
      border-radius: 999px;
      border: 1px solid var(--mp-border-subtle, rgba(255, 255, 255, 0.12));
      background: var(--mp-bg-chip, rgba(255, 255, 255, 0.05));
      color: var(--mp-text-secondary, #cbd5e1);
      font-size: 11.5px;
      font-family: inherit;
      cursor: pointer;
      white-space: nowrap;
      overflow: hidden;
      text-overflow: ellipsis;
      transition: background 100ms ease, border-color 100ms ease;
    }
    .mp-ft-chip:hover {
      background: var(--mp-bg-hover, rgba(255, 255, 255, 0.12));
      color: var(--mp-text-primary, #fff);
    }
    .mp-ft-chip.is-selected {
      background: var(--mp-accent-soft, rgba(59, 130, 246, 0.28));
      border-color: var(--mp-accent-ring, rgba(96, 165, 250, 0.7));
      color: var(--mp-accent-text, #eff6ff);
    }
    .mp-ft-chip.is-dragover {
      background: var(--mp-accent-soft-strong, rgba(59, 130, 246, 0.42));
      border-color: var(--mp-accent, #93c5fd);
    }
    .mp-ft-list-wrap {
      flex: 1 1 auto;
      min-height: 80px;
      overflow-y: auto;
      overflow-x: hidden;
      padding-right: 2px;
      display: flex;
      flex-direction: column;
      gap: 2px;
    }
    .mp-ft-list-wrap::-webkit-scrollbar {
      width: 6px;
    }
    .mp-ft-list-wrap::-webkit-scrollbar-thumb {
      background: var(--mp-scrollbar, rgba(255, 255, 255, 0.16));
      border-radius: 999px;
    }
    .mp-ft-row {
      display: flex;
      align-items: center;
      gap: 5px;
      min-height: 29px;
      padding: 4px 8px;
      border-radius: 7px;
      border: 1px solid transparent;
      color: var(--mp-text-body, #dbe4f2);
      cursor: pointer;
      flex-shrink: 0;
      transition: background 90ms ease, border-color 90ms ease;
    }
    .mp-ft-row:hover {
      background: var(--mp-bg-hover, rgba(255, 255, 255, 0.08));
    }
    .mp-ft-row.is-selected {
      background: var(--mp-accent-soft, rgba(59, 130, 246, 0.24));
      border-color: var(--mp-accent-ring, rgba(96, 165, 250, 0.55));
      color: var(--mp-text-primary, #f8fafc);
    }
    .mp-ft-row.is-highlight {
      box-shadow: 0 0 0 1px var(--mp-accent-ring, rgba(147, 197, 253, 0.85)) inset;
      background: var(--mp-accent-soft-strong, rgba(59, 130, 246, 0.28));
    }
    .mp-ft-row.is-dragover {
      background: var(--mp-accent-soft-strong, rgba(59, 130, 246, 0.36));
      border-color: var(--mp-accent, #60a5fa);
    }
    .mp-ft-caret {
      width: 16px;
      height: 16px;
      border: none;
      border-radius: 4px;
      background: transparent;
      color: var(--mp-text-muted, #8b9ab2);
      display: inline-flex;
      align-items: center;
      justify-content: center;
      padding: 0;
      cursor: pointer;
      flex-shrink: 0;
      font-size: 10px;
      transition: transform 110ms ease;
    }
    .mp-ft-caret:hover {
      background: var(--mp-bg-hover, rgba(255, 255, 255, 0.12));
      color: var(--mp-text-primary, #fff);
    }
    .mp-ft-caret.is-open {
      transform: rotate(90deg);
    }
    .mp-ft-caret.is-empty {
      visibility: hidden;
      pointer-events: none;
    }
    .mp-ft-dot {
      width: 9px;
      height: 9px;
      border-radius: 3px;
      background: var(--mp-text-muted, #64748b);
      flex-shrink: 0;
    }
    .mp-ft-name {
      flex: 1;
      min-width: 0;
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
      font-size: 12.5px;
    }
    .mp-ft-count {
      font-size: 11px;
      color: var(--mp-text-muted, #7c8aa3);
      font-variant-numeric: tabular-nums;
      flex-shrink: 0;
    }
    .mp-ft-check {
      width: 15px;
      height: 15px;
      border-radius: 4px;
      border: 1px solid var(--mp-border-strong, rgba(255, 255, 255, 0.28));
      display: inline-flex;
      align-items: center;
      justify-content: center;
      font-size: 10px;
      color: transparent;
      flex-shrink: 0;
    }
    .mp-ft-row.is-selected .mp-ft-check {
      background: var(--mp-accent, #3b82f6);
      border-color: var(--mp-accent, #60a5fa);
      color: var(--mp-text-on-accent, #fff);
    }
    .mp-ft-inline-row {
      display: flex;
      align-items: center;
      gap: 6px;
      padding: 4px 8px;
      border-radius: 7px;
      background: var(--mp-accent-soft, rgba(59, 130, 246, 0.16));
      border: 1px solid var(--mp-accent-ring, rgba(96, 165, 250, 0.65));
      flex-shrink: 0;
    }
    .mp-ft-inline-input {
      flex: 1;
      min-width: 0;
      height: 24px;
      border-radius: 5px;
      border: 1px solid var(--mp-border-input, rgba(255, 255, 255, 0.18));
      background: var(--mp-bg-input-focus, rgba(10, 14, 22, 0.85));
      color: var(--mp-text-primary, #f8fafc);
      padding: 0 7px;
      font-size: 12px;
      font-family: inherit;
      outline: none;
    }
    .mp-ft-inline-input:focus {
      border-color: var(--mp-accent, #93c5fd);
    }
    .mp-ft-inline-btn {
      height: 24px;
      padding: 0 7px;
      border-radius: 5px;
      border: none;
      font-size: 11px;
      font-weight: 600;
      font-family: inherit;
      cursor: pointer;
    }
    .mp-ft-inline-btn.ok {
      background: var(--mp-accent, #3b82f6);
      color: var(--mp-text-on-accent, #fff);
    }
    .mp-ft-inline-btn.cancel {
      background: var(--mp-bg-chip, rgba(255, 255, 255, 0.1));
      color: var(--mp-text-secondary, #cbd5e1);
    }
    .mp-ft-hint {
      padding: 14px 10px;
      text-align: center;
      color: var(--mp-text-muted, #94a3b8);
      font-size: 12px;
      display: flex;
      flex-direction: column;
      align-items: center;
      gap: 8px;
    }
    .mp-ft-hint.is-error {
      color: var(--mp-status-error, #fca5a5);
    }
    .mp-ft-retry {
      padding: 5px 12px;
      border-radius: 6px;
      border: 1px solid var(--mp-border-strong, rgba(255, 255, 255, 0.18));
      background: var(--mp-bg-chip, rgba(255, 255, 255, 0.08));
      color: var(--mp-text-body, #e2e8f0);
      font-size: 12px;
      cursor: pointer;
      font-family: inherit;
    }
    .mp-ft-retry:hover {
      background: var(--mp-bg-hover, rgba(255, 255, 255, 0.15));
    }
    .mp-ft-ctx {
      position: fixed;
      z-index: 2147483647;
      min-width: 154px;
      padding: 5px;
      border-radius: 9px;
      background: var(--mp-bg-popover, rgba(20, 25, 36, 0.98));
      border: 1px solid var(--mp-border-hud, rgba(255, 255, 255, 0.16));
      box-shadow: var(--mp-shadow-pop, 0 12px 32px rgba(0, 0, 0, 0.5));
      display: flex;
      flex-direction: column;
      gap: 2px;
    }
    .mp-ft-ctx-item {
      border: none;
      background: transparent;
      color: var(--mp-text-body, #e8edf5);
      font-size: 12.5px;
      font-family: inherit;
      text-align: left;
      padding: 7px 10px;
      border-radius: 6px;
      cursor: pointer;
    }
    .mp-ft-ctx-item:hover {
      background: var(--mp-accent-soft-strong, rgba(59, 130, 246, 0.3));
      color: var(--mp-accent-text, #fff);
    }
    .mp-ft-status-bar {
      font-size: 11px;
      color: var(--mp-text-muted, #94a3b8);
      padding: 0 2px;
      min-height: 14px;
      flex-shrink: 0;
    }
    .mp-ft-status-bar.is-error {
      color: var(--mp-status-error, #fca5a5);
    }
    .mp-ft-tip {
      font-size: 11px;
      color: var(--mp-text-muted, #64748b);
      padding: 0 2px;
      flex-shrink: 0;
    }
  `;

  function stopKeyPropagation(el) {
    for (const evt of ["keydown", "keyup", "keypress"]) {
      el.addEventListener(evt, (e) => e.stopPropagation());
    }
  }

  function makeSvg(pathD, cls) {
    const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    svg.setAttribute("viewBox", "0 0 24 24");
    svg.setAttribute("fill", "none");
    svg.setAttribute("stroke", "currentColor");
    svg.setAttribute("stroke-width", "2");
    svg.setAttribute("stroke-linecap", "round");
    svg.setAttribute("stroke-linejoin", "round");
    if (cls) svg.setAttribute("class", cls);
    const p = document.createElementNS("http://www.w3.org/2000/svg", "path");
    p.setAttribute("d", pathD);
    svg.appendChild(p);
    return svg;
  }

  function injectStyle(shadowRoot) {
    if (!shadowRoot || shadowRoot.querySelector("style[data-mp-ft-style='true']")) return;
    const style = document.createElement("style");
    style.setAttribute("data-mp-ft-style", "true");
    style.textContent = STYLES;
    shadowRoot.appendChild(style);
  }

  /**
   * 创建可复用的文件夹树 UI 实例。
   * options:
   *  - shadowRoot: ShadowRoot（用于注入样式和右键菜单挂载）
   *  - mode: "single" | "multi"
   *  - enableDrop: boolean（拖动模式直接松手存入）
   *  - initialSelectedIds: string[]
   *  - showUncategorized: boolean (default true)
   *  - uncategorizedLabel: string
   *  - onSelectFolder(folderId, folderObj, meta) — single 模式下选中/点击/创建后触发
   *  - onDropFolder(folderId, folderObj) — drag-drop 松手到某个文件夹或未分类(null)触发
   *  - onSelectionChange(selectedIds, selectedFolders) — multi 模式下勾选变化触发
   */
  function createFolderTreeUI(options) {
    const opts = Object.assign(
      {
        shadowRoot: null,
        mode: "single",
        enableDrop: false,
        initialSelectedIds: [],
        showUncategorized: true,
        uncategorizedLabel: "直接存入素材库（未分类）",
        onSelectFolder: null,
        onDropFolder: null,
        onSelectionChange: null,
        onLayoutChange: null,
      },
      options || {}
    );

    if (opts.shadowRoot) injectStyle(opts.shadowRoot);

    let flatFolders = [];
    let tree = [];
    let recentIds = [];
    let readOnly = false;
    let loading = false;
    let errorMsg = "";
    let query = "";
    let creatingTop = false;
    let highlightId = "";
    let inlineCreate = null; // { parentId: string|null, afterFolderId: string|null, depth: number, submitting: boolean }
    let ctxMenuEl = null;
    const expandedIds = new Set();
    const selectedIds = new Set(Array.isArray(opts.initialSelectedIds) ? opts.initialSelectedIds : []);

    const el = document.createElement("div");
    el.className = "mp-ft-root";
    stopKeyPropagation(el);

    // 搜索栏
    const searchWrap = document.createElement("div");
    searchWrap.className = "mp-ft-search-wrap";
    searchWrap.appendChild(makeSvg("M21 21l-4.35-4.35M11 19a8 8 0 1 1 0-16 8 8 0 0 1 0 16z", "mp-ft-search-icon"));
    const searchInput = document.createElement("input");
    searchInput.className = "mp-ft-search-input";
    searchInput.type = "text";
    searchInput.placeholder = "搜索文件夹（不存在则新建）";
    stopKeyPropagation(searchInput);
    const clearBtn = document.createElement("button");
    clearBtn.type = "button";
    clearBtn.className = "mp-ft-icon-btn";
    clearBtn.title = "清空搜索";
    clearBtn.textContent = "×";
    clearBtn.style.display = "none";
    const refreshBtn = document.createElement("button");
    refreshBtn.type = "button";
    refreshBtn.className = "mp-ft-icon-btn";
    refreshBtn.title = "刷新文件夹列表";
    refreshBtn.textContent = "↻";
    searchWrap.append(searchInput, clearBtn, refreshBtn);

    const createTopBtn = document.createElement("button");
    createTopBtn.type = "button";
    createTopBtn.className = "mp-ft-create-top";
    createTopBtn.style.display = "none";

    const quickWrap = document.createElement("div");
    quickWrap.className = "mp-ft-quick";

    const listWrap = document.createElement("div");
    listWrap.className = "mp-ft-list-wrap";

    const statusBar = document.createElement("div");
    statusBar.className = "mp-ft-status-bar";

    const tipBar = document.createElement("div");
    tipBar.className = "mp-ft-tip";
    tipBar.textContent = "右键文件夹可新建同级或子文件夹";

    el.append(searchWrap, createTopBtn, quickWrap, listWrap, statusBar, tipBar);

    function notifyLayoutChange() {
      if (typeof opts.onLayoutChange === "function") {
        opts.onLayoutChange();
      }
    }

    function setStatus(text, isError) {
      const nextText = text || "";
      const changed = statusBar.textContent !== nextText;
      statusBar.textContent = nextText;
      statusBar.classList.toggle("is-error", Boolean(isError));
      if (changed) notifyLayoutChange();
    }

    function folderById(id) {
      return flatFolders.find((f) => f.id === id) || null;
    }

    function emitSelectionChange() {
      if (opts.onSelectionChange) {
        const ids = Array.from(selectedIds);
        const objs = ids.map(folderById).filter(Boolean);
        opts.onSelectionChange(ids, objs);
      }
    }

    function closeContextMenu() {
      if (ctxMenuEl) {
        ctxMenuEl.remove();
        ctxMenuEl = null;
      }
    }

    function openContextMenu(clientX, clientY, folder) {
      closeContextMenu();
      const menu = document.createElement("div");
      menu.className = "mp-ft-ctx";

      const siblingItem = document.createElement("button");
      siblingItem.type = "button";
      siblingItem.className = "mp-ft-ctx-item";
      siblingItem.textContent = "新建同级文件夹";
      siblingItem.addEventListener("click", (e) => {
        e.stopPropagation();
        closeContextMenu();
        beginInlineCreate(folder.parentId || null, folder.id, folder.depth || 0);
      });

      const childItem = document.createElement("button");
      childItem.type = "button";
      childItem.className = "mp-ft-ctx-item";
      childItem.textContent = "新建子文件夹";
      childItem.addEventListener("click", (e) => {
        e.stopPropagation();
        closeContextMenu();
        expandedIds.add(folder.id);
        beginInlineCreate(folder.id, folder.id, (folder.depth || 0) + 1);
      });

      menu.append(siblingItem, childItem);
      const mountParent = opts.shadowRoot || el;
      mountParent.appendChild(menu);

      // 防止菜单超出视口
      const maxX = Math.max(8, window.innerWidth - 170);
      const maxY = Math.max(8, window.innerHeight - 90);
      menu.style.left = Math.min(Math.max(8, clientX), maxX) + "px";
      menu.style.top = Math.min(Math.max(8, clientY), maxY) + "px";
      ctxMenuEl = menu;
    }

    function beginInlineCreate(parentId, afterFolderId, depth) {
      if (readOnly) {
        setStatus("只读素材库不允许新建文件夹", true);
        return;
      }
      inlineCreate = {
        parentId: parentId || null,
        afterFolderId: afterFolderId || null,
        depth: Math.max(0, depth || 0),
        submitting: false,
      };
      render();
    }

    async function submitCreateFolder(name, parentId, fromTopSearch) {
      if (readOnly) {
        setStatus("只读素材库不允许新建文件夹", true);
        return;
      }
      if (fromTopSearch && creatingTop) return;
      if (!fromTopSearch && inlineCreate && inlineCreate.submitting) return;
      const cleanName = String(name || "").trim();
      if (!cleanName) {
        setStatus("请输入文件夹名称", true);
        return;
      }
      if (cleanName.includes("/") || cleanName.includes("\\")) {
        setStatus("文件夹名称不能包含 / 或 \\", true);
        return;
      }
      if (fromTopSearch) {
        creatingTop = true;
        createTopBtn.disabled = true;
      } else if (inlineCreate) {
        inlineCreate.submitting = true;
      }
      setStatus(`正在创建文件夹「${cleanName}」...`, false);
      try {
        const res = await api.sendMessage({
          type: "MIAOPIC_CREATE_FOLDER",
          payload: { name: cleanName, parentId: parentId || null, reuseIfExists: false },
        });
        if (!res || !res.ok || !res.folder) {
          throw new Error((res && res.error) || "创建文件夹失败");
        }
        const created = res.folder;
        inlineCreate = null;
        if (parentId) expandedIds.add(parentId);
        highlightId = created.id;
        if (fromTopSearch) {
          query = "";
          searchInput.value = "";
          clearBtn.style.display = "none";
        }
        await loadFolders(false);
        setStatus(`已创建文件夹「${created.name}」`, false);

        if (opts.mode === "multi") {
          selectedIds.add(created.id);
          emitSelectionChange();
          render();
        } else if (fromTopSearch && opts.onSelectFolder) {
          // 按已确认交互：顶部搜索新建后自动选中高亮，单图采集态直接回调存入
          selectedIds.clear();
          selectedIds.add(created.id);
          render();
          opts.onSelectFolder(created.id, created, { viaCreate: true });
        } else {
          selectedIds.clear();
          selectedIds.add(created.id);
          render();
        }
      } catch (e) {
        setStatus(e && e.message ? e.message : "创建文件夹失败", true);
      } finally {
        creatingTop = false;
        createTopBtn.disabled = false;
        if (inlineCreate) inlineCreate.submitting = false;
        render();
      }
    }

    function bindDropHandlers(targetEl, folderId, folderObj) {
      if (!opts.enableDrop) return;
      targetEl.addEventListener("dragenter", (e) => {
        e.preventDefault();
        e.stopPropagation();
        targetEl.classList.add("is-dragover");
      });
      targetEl.addEventListener("dragover", (e) => {
        e.preventDefault();
        e.stopPropagation();
        if (e.dataTransfer) e.dataTransfer.dropEffect = "copy";
        targetEl.classList.add("is-dragover");
      });
      targetEl.addEventListener("dragleave", (e) => {
        if (!targetEl.contains(e.relatedTarget)) {
          targetEl.classList.remove("is-dragover");
        }
      });
      targetEl.addEventListener("drop", (e) => {
        e.preventDefault();
        e.stopPropagation();
        targetEl.classList.remove("is-dragover");
        if (opts.onDropFolder) {
          opts.onDropFolder(folderId, folderObj || null);
        }
      });
    }

    function handleFolderClick(folder) {
      closeContextMenu();
      highlightId = folder.id;
      if (opts.mode === "multi") {
        if (selectedIds.has(folder.id)) selectedIds.delete(folder.id);
        else selectedIds.add(folder.id);
        emitSelectionChange();
        render();
      } else {
        selectedIds.clear();
        selectedIds.add(folder.id);
        render();
        if (opts.onSelectFolder) opts.onSelectFolder(folder.id, folder, { viaCreate: false });
      }
    }

    function renderInlineInputRow() {
      const row = document.createElement("div");
      row.className = "mp-ft-inline-row";
      row.style.marginLeft = Math.min(inlineCreate.depth * 14, 84) + "px";

      const input = document.createElement("input");
      input.type = "text";
      input.className = "mp-ft-inline-input";
      input.placeholder = inlineCreate.parentId ? "输入子文件夹名..." : "输入同级文件夹名...";
      input.disabled = Boolean(inlineCreate.submitting);
      stopKeyPropagation(input);

      const okBtn = document.createElement("button");
      okBtn.type = "button";
      okBtn.className = "mp-ft-inline-btn ok";
      okBtn.textContent = "创建";
      okBtn.disabled = Boolean(inlineCreate.submitting);

      const cancelBtn = document.createElement("button");
      cancelBtn.type = "button";
      cancelBtn.className = "mp-ft-inline-btn cancel";
      cancelBtn.textContent = "取消";

      const confirm = () => {
        if (inlineCreate && !inlineCreate.submitting) {
          submitCreateFolder(input.value, inlineCreate.parentId, false);
        }
      };

      input.addEventListener("keydown", (e) => {
        if (e.key === "Enter") {
          e.preventDefault();
          confirm();
        } else if (e.key === "Escape") {
          e.preventDefault();
          inlineCreate = null;
          render();
        }
      });
      okBtn.addEventListener("click", (e) => {
        e.stopPropagation();
        confirm();
      });
      cancelBtn.addEventListener("click", (e) => {
        e.stopPropagation();
        inlineCreate = null;
        render();
      });

      row.append(input, okBtn, cancelBtn);
      setTimeout(() => {
        try {
          input.focus();
        } catch {}
      }, 0);
      return row;
    }

    function renderQuickArea() {
      quickWrap.textContent = "";
      if (opts.showUncategorized) {
        const uncat = document.createElement("button");
        uncat.type = "button";
        uncat.className = "mp-ft-uncat";
        if (opts.mode === "multi" && selectedIds.size === 0) uncat.classList.add("is-selected");
        const iconSpan = document.createElement("span");
        iconSpan.textContent = "📥";
        const labelSpan = document.createElement("span");
        labelSpan.textContent = opts.mode === "multi" ? "未分类（不加入文件夹）" : opts.uncategorizedLabel;
        uncat.append(iconSpan, labelSpan);
        uncat.addEventListener("click", () => {
          closeContextMenu();
          if (opts.mode === "multi") {
            selectedIds.clear();
            emitSelectionChange();
            render();
          } else if (opts.onSelectFolder) {
            opts.onSelectFolder(null, null, { viaCreate: false });
          }
        });
        bindDropHandlers(uncat, null, null);
        quickWrap.appendChild(uncat);
      }

      const recentObjs = recentIds.map(folderById).filter(Boolean).slice(0, 5);
      if (recentObjs.length > 0 && !query.trim()) {
        const rWrap = document.createElement("div");
        rWrap.className = "mp-ft-recent-wrap";
        const rLabel = document.createElement("div");
        rLabel.className = "mp-ft-recent-label";
        rLabel.textContent = "最近使用";
        const rChips = document.createElement("div");
        rChips.className = "mp-ft-recent-chips";
        for (const f of recentObjs) {
          const chip = document.createElement("button");
          chip.type = "button";
          chip.className = "mp-ft-chip";
          if (selectedIds.has(f.id)) chip.classList.add("is-selected");
          chip.textContent = f.name;
          chip.title = f.name;
          chip.addEventListener("click", () => handleFolderClick(f));
          bindDropHandlers(chip, f.id, f);
          rChips.appendChild(chip);
        }
        rWrap.append(rLabel, rChips);
        quickWrap.appendChild(rWrap);
      }
    }

    function renderNodeList(nodes, forceExpandedSet, depth) {
      const frag = document.createDocumentFragment();
      for (const node of nodes) {
        const hasChildren = node.children && node.children.length > 0;
        const isOpen = expandedIds.has(node.id) || (forceExpandedSet && forceExpandedSet.has(node.id));
        const row = document.createElement("div");
        row.className = "mp-ft-row";
        row.dataset.folderId = node.id;
        row.style.paddingLeft = (8 + depth * 14) + "px";
        if (selectedIds.has(node.id)) row.classList.add("is-selected");
        if (highlightId === node.id) row.classList.add("is-highlight");

        const caret = document.createElement("button");
        caret.type = "button";
        caret.className = "mp-ft-caret";
        if (!hasChildren) caret.classList.add("is-empty");
        if (isOpen) caret.classList.add("is-open");
        caret.textContent = "▸";
        caret.addEventListener("click", (e) => {
          e.stopPropagation();
          if (expandedIds.has(node.id)) expandedIds.delete(node.id);
          else expandedIds.add(node.id);
          render();
        });

        const dot = document.createElement("span");
        dot.className = "mp-ft-dot";
        if (node.color) dot.style.background = node.color;

        const name = document.createElement("span");
        name.className = "mp-ft-name";
        name.textContent = node.name;
        name.title = node.name;

        row.append(caret, dot, name);

        if (node.assetCount > 0) {
          const count = document.createElement("span");
          count.className = "mp-ft-count";
          count.textContent = String(node.assetCount);
          row.appendChild(count);
        }

        if (opts.mode === "multi") {
          const check = document.createElement("span");
          check.className = "mp-ft-check";
          check.textContent = "✓";
          row.appendChild(check);
        }

        row.addEventListener("click", () => handleFolderClick(node));
        row.addEventListener("contextmenu", (e) => {
          e.preventDefault();
          e.stopPropagation();
          openContextMenu(e.clientX, e.clientY, node);
        });
        bindDropHandlers(row, node.id, node);

        frag.appendChild(row);

        // 若在此文件夹后创建同级文件夹
        if (inlineCreate && inlineCreate.parentId === (node.parentId || null) && inlineCreate.afterFolderId === node.id) {
          frag.appendChild(renderInlineInputRow());
        }

        if (hasChildren && isOpen) {
          frag.appendChild(renderNodeList(node.children, forceExpandedSet, depth + 1));
        }

        // 若在此文件夹下创建子文件夹（置于子列表末尾）
        if (inlineCreate && inlineCreate.parentId === node.id && inlineCreate.afterFolderId === node.id) {
          frag.appendChild(renderInlineInputRow());
        }
      }
      return frag;
    }

    function render() {
      try {
        const filtered = filterFolderTree(tree, query);
        if (filtered.trimmedQuery && !filtered.hasExactMatch && !readOnly && !errorMsg) {
          createTopBtn.textContent = `+ 新建文件夹「${filtered.trimmedQuery}」`;
          createTopBtn.style.display = "flex";
        } else {
          createTopBtn.style.display = "none";
        }

        renderQuickArea();
        listWrap.textContent = "";

        if (loading && flatFolders.length === 0) {
          const hint = document.createElement("div");
          hint.className = "mp-ft-hint";
          hint.textContent = "正在同步 MiaoPic 文件夹...";
          listWrap.appendChild(hint);
          return;
        }

        if (errorMsg) {
          const hint = document.createElement("div");
          hint.className = "mp-ft-hint is-error";
          const msg = document.createElement("div");
          msg.textContent = errorMsg;
          const retry = document.createElement("button");
          retry.type = "button";
          retry.className = "mp-ft-retry";
          retry.textContent = "重试连接";
          retry.addEventListener("click", () => loadFolders(true));
          hint.append(msg, retry);
          listWrap.appendChild(hint);
          return;
        }

        if (readOnly) {
          setStatus("当前素材库为只读模式，不可新建文件夹或入库", true);
        }

        if (filtered.nodes.length === 0) {
          if (inlineCreate) {
            listWrap.appendChild(renderInlineInputRow());
          } else {
            const hint = document.createElement("div");
            hint.className = "mp-ft-hint";
            hint.textContent = filtered.trimmedQuery
              ? "未找到匹配文件夹，点击上方或按回车新建"
              : "素材库暂无文件夹，可在顶部输入名称新建";
            listWrap.appendChild(hint);
          }
          return;
        }

        listWrap.appendChild(renderNodeList(filtered.nodes, filtered.expandedIds, 0));
      } finally {
        notifyLayoutChange();
      }
    }

    let loadSeq = 0;
    let destroyed = false;

    async function loadFolders(showLoading) {
      const seq = ++loadSeq;
      if (showLoading) {
        loading = true;
        errorMsg = "";
        render();
      }
      try {
        const cfg = await api.storageGet();
        if (destroyed || seq !== loadSeq) return;
        recentIds = Array.isArray(cfg.recentFolderIds) ? cfg.recentFolderIds : [];
        const res = await api.sendMessage({ type: "MIAOPIC_GET_FOLDERS" });
        if (destroyed || seq !== loadSeq) return;
        if (!res || !res.ok) {
          throw new Error((res && res.error) || "无法获取 MiaoPic 文件夹");
        }
        if (res.theme && root.__MIAOPIC_THEME__) {
          root.__MIAOPIC_THEME__.setTheme(res.theme);
        }
        flatFolders = Array.isArray(res.folders) ? res.folders : [];
        readOnly = Boolean(res.readOnly);
        tree = buildFolderTree(flatFolders);
        errorMsg = "";
      } catch (e) {
        if (destroyed || seq !== loadSeq) return;
        errorMsg = e && e.message ? e.message : "连接 MiaoPic 失败";
      } finally {
        if (!destroyed && seq === loadSeq) {
          loading = false;
          render();
        }
      }
    }

    searchInput.addEventListener("input", () => {
      query = searchInput.value;
      clearBtn.style.display = query ? "inline-flex" : "none";
      closeContextMenu();
      render();
    });

    searchInput.addEventListener("keydown", (e) => {
      if (e.key === "Enter") {
        e.preventDefault();
        const filtered = filterFolderTree(tree, query);
        if (!filtered.trimmedQuery) return;
        if (!filtered.hasExactMatch) {
          if (!creatingTop && !readOnly) {
            submitCreateFolder(filtered.trimmedQuery, null, true);
          }
        } else if (filtered.nodes.length > 0) {
          // 存在完全同名文件夹时回车直接选中它
          const target = flatFolders.find(
            (f) => String(f.name || "").trim().toLowerCase() === filtered.trimmedQuery.toLowerCase()
          );
          if (target) handleFolderClick(target);
        }
      } else if (e.key === "Escape") {
        if (query) {
          e.preventDefault();
          e.stopPropagation();
          query = "";
          searchInput.value = "";
          clearBtn.style.display = "none";
          render();
        }
      }
    });

    clearBtn.addEventListener("click", () => {
      query = "";
      searchInput.value = "";
      clearBtn.style.display = "none";
      searchInput.focus();
      render();
    });

    refreshBtn.addEventListener("click", () => loadFolders(true));

    createTopBtn.addEventListener("click", () => {
      const filtered = filterFolderTree(tree, query);
      if (filtered.trimmedQuery && !filtered.hasExactMatch && !creatingTop) {
        submitCreateFolder(filtered.trimmedQuery, null, true);
      }
    });

    el.addEventListener("click", () => closeContextMenu());
    document.addEventListener("click", closeContextMenu);

    return {
      el,
      reload: () => loadFolders(true),
      focusSearch: () => {
        setTimeout(() => {
          try {
            searchInput.focus();
          } catch {}
        }, 20);
      },
      setSelectedIds: (ids) => {
        selectedIds.clear();
        for (const id of Array.isArray(ids) ? ids : []) selectedIds.add(id);
        render();
      },
      getSelectedFolders: () => Array.from(selectedIds).map(folderById).filter(Boolean),
      getFolders: () => flatFolders.slice(),
      destroy: () => {
        destroyed = true;
        ++loadSeq;
        closeContextMenu();
        document.removeEventListener("click", closeContextMenu);
      },
    };
  }

  root.__MIAOPIC_FOLDER_TREE_UI__ = {
    createFolderTreeUI,
    injectStyle,
  };
})(typeof globalThis !== "undefined" ? globalThis : self);
