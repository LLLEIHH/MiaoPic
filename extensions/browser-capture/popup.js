(function () {
  const {
    api,
    DEFAULT_SETTINGS,
    normalizeEndpointBase,
    parsePairingCode,
    getDragMode,
    applyDragMode,
    extractHostname,
    isRestrictedUrl,
  } = globalThis.__MIAOPIC_WEBEXT__;
  const themeApi = globalThis.__MIAOPIC_THEME__ || null;

  if (themeApi) {
    themeApi.bindThemeTarget(document.documentElement);
  }

  const connDot = document.getElementById("connDot");
  const connText = document.getElementById("connText");
  const hostTag = document.getElementById("hostTag");
  const settingsPanel = document.getElementById("settingsPanel");
  const pairingInput = document.getElementById("pairingCode");
  const endpointInput = document.getElementById("endpointBase");
  const tokenInput = document.getElementById("ingestToken");
  const toggleTokenBtn = document.getElementById("toggleTokenBtn");
  const tagsInput = document.getElementById("defaultTags");
  const hoverBadgeCheckbox = document.getElementById("hoverBadgeEnabled");
  const noticeEl = document.getElementById("notice");

  const dragBtns = [
    document.getElementById("dragOn"),
    document.getElementById("dragSiteOff"),
    document.getElementById("dragGlobalOff"),
  ];
  const actionBtns = {
    region: document.getElementById("btnRegion"),
    visible: document.getElementById("btnVisible"),
    board: document.getElementById("btnBoard"),
    batch: document.getElementById("btnBatch"),
  };

  let currentSettings = Object.assign({}, DEFAULT_SETTINGS);
  let activeTab = null;
  let activeHost = "";

  function showNotice(text, kind) {
    noticeEl.textContent = text || "";
    noticeEl.className = text ? `show ${kind === "err" ? "err" : "ok"}` : "";
  }

  function setConnState(state, text) {
    connDot.className = `dot ${state || ""}`;
    connText.textContent = text;
  }

  function renderDragButtons() {
    const mode = getDragMode(currentSettings, activeHost);
    for (const btn of dragBtns) {
      const m = btn.dataset.mode;
      btn.classList.toggle("active", m === mode);
      btn.classList.toggle("off", m === mode && m !== "on");
    }
    const siteBtn = document.getElementById("dragSiteOff");
    siteBtn.disabled = !activeHost;
  }

  async function runPing(overrideBase) {
    setConnState("", "正在连接 MiaoPic...");
    const base = normalizeEndpointBase(overrideBase || endpointInput.value || DEFAULT_SETTINGS.endpointBase);
    const res = await api.sendMessage({ type: "MIAOPIC_PING_DESKTOP", endpointBase: base }).catch((e) => ({
      ok: false,
      error: (e && e.message) || "连接失败",
    }));
    if (res && res.ok) {
      if (res.theme && themeApi) {
        themeApi.setTheme(res.theme);
      }
      const hasToken = Boolean(String(tokenInput.value || currentSettings.ingestToken || "").trim());
      if (!hasToken) {
        setConnState("warn", `已检测到桌面端 v${res.version}，尚未配对密钥`);
        settingsPanel.open = true;
      } else if (!res.libraryOpen) {
        setConnState("warn", `桌面端在线 · 请先打开素材库`);
      } else if (res.readOnly) {
        setConnState("warn", `${res.libraryName || "素材库"}（只读）`);
      } else {
        setConnState("ok", `已连接 · ${res.libraryName || "素材库"}`);
      }
      return true;
    }
    setConnState("err", (res && res.error) || "未检测到本机 MiaoPic");
    return false;
  }

  async function saveSettings(showMsg) {
    const patch = {
      endpointBase: normalizeEndpointBase(endpointInput.value || DEFAULT_SETTINGS.endpointBase),
      ingestToken: tokenInput.value.trim(),
      defaultTags: tagsInput.value.trim(),
      hoverBadgeEnabled: Boolean(hoverBadgeCheckbox.checked),
    };
    await api.storageSet(patch);
    currentSettings = Object.assign({}, currentSettings, patch);
    if (showMsg) showNotice("配对与偏好设置已保存", "ok");
    await runPing(patch.endpointBase);
  }

  async function applyQuickPairing(raw) {
    const parsed = parsePairingCode(raw);
    if (!parsed) return false;
    if (parsed.endpointBase) endpointInput.value = parsed.endpointBase;
    tokenInput.value = parsed.ingestToken;
    pairingInput.value = "";
    await saveSettings(false);
    showNotice("配对码解析成功并已自动保存", "ok");
    return true;
  }

  async function triggerAction(msgType) {
    if (!activeTab || isRestrictedUrl(activeTab.url)) {
      showNotice("当前页面为浏览器内置页面，请切换到普通网页后再采集", "err");
      return;
    }
    const res = await api.sendMessage({
      type: msgType,
      tab: {
        id: activeTab.id,
        windowId: activeTab.windowId,
        url: activeTab.url,
        title: activeTab.title,
      },
    }).catch((e) => ({ ok: false, error: (e && e.message) || "操作失败" }));

    if (res && res.ok) {
      window.close();
    } else {
      showNotice((res && res.error) || "无法在当前页面启动采集", "err");
    }
  }

  async function init() {
    const [cfg, tabs] = await Promise.all([
      api.storageGet(DEFAULT_SETTINGS),
      api.tabsQuery({ active: true, currentWindow: true }),
    ]);
    currentSettings = Object.assign({}, DEFAULT_SETTINGS, cfg || {});
    activeTab = (tabs && tabs[0]) || null;
    activeHost = activeTab && !isRestrictedUrl(activeTab.url) ? extractHostname(activeTab.url) : "";

    hostTag.textContent = activeHost || "内置页面";
    endpointInput.value = currentSettings.endpointBase || DEFAULT_SETTINGS.endpointBase;
    tokenInput.value = currentSettings.ingestToken || "";
    tagsInput.value = currentSettings.defaultTags || "";
    hoverBadgeCheckbox.checked = Boolean(currentSettings.hoverBadgeEnabled);

    if (!currentSettings.ingestToken) {
      settingsPanel.open = true;
    }

    const restricted = !activeTab || isRestrictedUrl(activeTab.url);
    for (const btn of Object.values(actionBtns)) {
      btn.disabled = restricted;
    }
    if (restricted) {
      showNotice("提示：浏览器内置页（如 chrome://、edge://、about:）不支持网页采集", "err");
    }

    renderDragButtons();
    await runPing();
  }

  for (const btn of dragBtns) {
    btn.addEventListener("click", async () => {
      const mode = btn.dataset.mode;
      const patch = applyDragMode(currentSettings, activeHost, mode);
      await api.storageSet(patch);
      currentSettings = Object.assign({}, currentSettings, patch);
      renderDragButtons();
      if (mode === "on") showNotice("已开启拖动图片采集", "ok");
      else if (mode === "site_off") showNotice(`已对 ${activeHost || "当前网站"} 关闭拖动采集`, "ok");
      else showNotice("已全局关闭拖动采集", "ok");
    });
  }

  actionBtns.region.addEventListener("click", () => triggerAction("MIAOPIC_ACTION_REGION"));
  actionBtns.visible.addEventListener("click", () => triggerAction("MIAOPIC_ACTION_VISIBLE"));
  actionBtns.board.addEventListener("click", () => triggerAction("MIAOPIC_ACTION_BOARD"));
  actionBtns.batch.addEventListener("click", () => triggerAction("MIAOPIC_ACTION_BATCH"));

  pairingInput.addEventListener("input", () => {
    const val = pairingInput.value.trim();
    if (val.toLowerCase().startsWith("miaopic-pair://") || val.startsWith("{") || /^mp_ing_[a-zA-Z0-9_-]{6,}$/.test(val)) {
      applyQuickPairing(val);
    }
  });

  toggleTokenBtn.addEventListener("click", () => {
    const isPwd = tokenInput.type === "password";
    tokenInput.type = isPwd ? "text" : "password";
    toggleTokenBtn.textContent = isPwd ? "隐藏" : "显示";
  });

  hoverBadgeCheckbox.addEventListener("change", () => saveSettings(true));
  document.getElementById("saveBtn").addEventListener("click", () => saveSettings(true));
  document.getElementById("pingBtn").addEventListener("click", () => runPing());

  init();
})();
