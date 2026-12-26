(function () {
  const {
    api,
    DEFAULT_SETTINGS,
    normalizeEndpointBase,
    isLoopbackEndpoint,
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
  const pairBanner = document.getElementById("pairBanner");
  const pairBannerTitle = document.getElementById("pairBannerTitle");
  const pairBannerSub = document.getElementById("pairBannerSub");
  const pairBannerBtn = document.getElementById("pairBannerBtn");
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
  let pairBannerAction = "connect"; // "connect" | "cancel" | "retry"
  let pairWatcherTimer = null;

  function showNotice(text, kind) {
    noticeEl.textContent = text || "";
    noticeEl.className = text ? `show ${kind === "err" ? "err" : "ok"}` : "";
  }

  function setConnState(state, text) {
    connDot.className = `dot ${state || ""}`;
    connText.textContent = text;
  }

  function hidePairBanner() {
    pairBanner.className = "pair-banner";
  }

  function showPairBanner({ mode, title, sub, btnText, btnVariant, action }) {
    pairBanner.className = `pair-banner show ${mode || ""}`.trim();
    pairBannerTitle.textContent = title;
    pairBannerSub.textContent = sub;
    pairBannerBtn.textContent = btnText;
    pairBannerBtn.className = `pair-banner-btn ${btnVariant || "primary"}`;
    pairBannerAction = action || "connect";
  }

  function stopPairWatcher() {
    if (pairWatcherTimer) {
      clearInterval(pairWatcherTimer);
      pairWatcherTimer = null;
    }
  }

  function startPairWatcher() {
    if (pairWatcherTimer) return;
    pairWatcherTimer = setInterval(async () => {
      const st = await api.sendMessage({ type: "MIAOPIC_GET_PAIRING_STATE" }).catch(() => null);
      if (!st) return;
      if (st.active || st.status === "waiting" || st.status === "connecting") {
        setConnState("warn", "等待桌面端确认连接…");
        showPairBanner({
          mode: "waiting",
          title: "请在 MiaoPic 桌面端点击「允许连接」",
          sub: "仅首次连接需要确认，确认后将自动保存",
          btnText: "取消",
          btnVariant: "ghost",
          action: "cancel",
        });
        return;
      }
      stopPairWatcher();
      const latestCfg = await api.storageGet(DEFAULT_SETTINGS).catch(() => currentSettings);
      currentSettings = Object.assign({}, DEFAULT_SETTINGS, latestCfg || {});
      endpointInput.value = currentSettings.endpointBase || DEFAULT_SETTINGS.endpointBase;
      tokenInput.value = currentSettings.ingestToken || "";
      if (st.status === "approved") {
        showNotice("已自动连接 MiaoPic，现在可以直接采集", "ok");
        await runPing(undefined, { allowAutoPair: false });
      } else if (st.status === "denied") {
        setConnState("warn", "桌面端已拒绝本次连接");
        showPairBanner({
          mode: "action",
          title: "连接请求已被拒绝",
          sub: "如需使用采集功能，可重新发起一键连接",
          btnText: "重新连接",
          btnVariant: "primary",
          action: "connect",
        });
      } else if (st.status === "expired") {
        setConnState("warn", "桌面端确认超时");
        showPairBanner({
          mode: "action",
          title: "等待确认已超时",
          sub: "点击重新发起并在 MiaoPic 窗口点击「允许连接」",
          btnText: "重新连接",
          btnVariant: "primary",
          action: "connect",
        });
      } else {
        await runPing(undefined, { allowAutoPair: false });
      }
    }, 500);
  }

  async function triggerAutoPair(overrideBase) {
    const rawOverride = String(overrideBase || "").trim();
    if (rawOverride && !isLoopbackEndpoint(rawOverride)) {
      const msg = "安全限制：采集服务地址仅允许本机回环地址 (127.0.0.1 / localhost / [::1])";
      setConnState("err", msg);
      showNotice(msg, "err");
      return false;
    }
    setConnState("warn", "正在请求桌面端授权…");
    showPairBanner({
      mode: "waiting",
      title: "请在 MiaoPic 桌面端点击「允许连接」",
      sub: "仅首次连接需要确认，切换窗口后后台会自动完成",
      btnText: "取消",
      btnVariant: "ghost",
      action: "cancel",
    });
    startPairWatcher();
    const res = await api
      .sendMessage({
        type: "MIAOPIC_START_AUTO_PAIR",
        endpointBase: overrideBase || "",
      })
      .catch((e) => ({ ok: false, error: (e && e.message) || "连接失败" }));
    stopPairWatcher();
    if (res && res.ok) {
      const latestCfg = await api.storageGet(DEFAULT_SETTINGS).catch(() => currentSettings);
      currentSettings = Object.assign({}, DEFAULT_SETTINGS, latestCfg || {});
      endpointInput.value = res.endpointBase || currentSettings.endpointBase || DEFAULT_SETTINGS.endpointBase;
      tokenInput.value = res.token || currentSettings.ingestToken || "";
      hidePairBanner();
      showNotice("已自动连接 MiaoPic", "ok");
      await runPing(endpointInput.value, { allowAutoPair: false });
      return true;
    }
    if (res && res.status === "cancelled") {
      setConnState("warn", "已取消连接请求");
      showPairBanner({
        mode: "action",
        title: "尚未授权连接 MiaoPic",
        sub: "点击后在桌面端确认「允许连接」即可自动配对",
        btnText: "一键连接",
        btnVariant: "primary",
        action: "connect",
      });
      return false;
    }
    if (res && res.status === "unsupported") {
      setConnState("warn", "当前桌面端需手动配对");
      hidePairBanner();
      settingsPanel.open = true;
      showNotice(res.error || "请展开下方设置粘贴配对码", "err");
      return false;
    }
    const errText = (res && res.error) || "自动连接未完成，请重试";
    setConnState("warn", errText);
    showPairBanner({
      mode: res && res.status === "offline" ? "offline" : "action",
      title: res && res.status === "offline" ? "未检测到本机 MiaoPic" : "自动连接未完成",
      sub: errText,
      btnText: res && res.status === "offline" ? "重新检测" : "重新连接",
      btnVariant: res && res.status === "offline" ? "ghost" : "primary",
      action: res && res.status === "offline" ? "retry" : "connect",
    });
    return false;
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

  async function runPing(overrideBase, options) {
    const allowAutoPair = Boolean(options && options.allowAutoPair);
    const rawOverride = String(overrideBase || "").trim();
    if (rawOverride && !isLoopbackEndpoint(rawOverride)) {
      const msg = "安全限制：采集服务地址仅允许本机回环地址 (127.0.0.1 / localhost / [::1])";
      setConnState("err", msg);
      showNotice(msg, "err");
      return false;
    }
    setConnState("", "正在检测本机 MiaoPic…");
    const explicitBase = rawOverride ? normalizeEndpointBase(rawOverride) : "";
    const res = await api
      .sendMessage({
        type: "MIAOPIC_PING_DESKTOP",
        endpointBase: explicitBase || undefined,
        autoDiscover: !explicitBase,
      })
      .catch((e) => ({
        ok: false,
        error: (e && e.message) || "连接失败",
      }));

    if (res && res.ok) {
      if (res.endpointBase && res.endpointBase !== endpointInput.value) {
        endpointInput.value = res.endpointBase;
        currentSettings.endpointBase = res.endpointBase;
      }
      if (res.theme && themeApi) {
        themeApi.setTheme(res.theme);
      }

      const isPaired = Boolean(res.paired);
      if (!isPaired) {
        if (res.autoPairSupported) {
          const pairState = await api.sendMessage({ type: "MIAOPIC_GET_PAIRING_STATE" }).catch(() => null);
          if (pairState && pairState.active) {
            startPairWatcher();
            setConnState("warn", "等待桌面端确认连接…");
            showPairBanner({
              mode: "waiting",
              title: "请在 MiaoPic 桌面端点击「允许连接」",
              sub: "仅首次连接需要确认，确认后将自动保存",
              btnText: "取消",
              btnVariant: "ghost",
              action: "cancel",
            });
            return true;
          }
          if (allowAutoPair && !(pairState && pairState.inCooldown)) {
            void triggerAutoPair(res.endpointBase);
            return true;
          }
          setConnState("warn", res.hasLocalToken
            ? "采集密钥已变更，需重新授权"
            : `已发现 MiaoPic v${res.version}，等待授权连接`);
          showPairBanner({
            mode: "action",
            title: res.hasLocalToken ? "采集密钥已变更" : "已发现本机 MiaoPic",
            sub: pairState && pairState.inCooldown
              ? `上次连接请求已被拒绝（${pairState.cooldownSec}s 后可重试）`
              : (res.hasLocalToken
                ? "桌面端已重置密钥，点击重新一键授权即可恢复连接"
                : "点击一键连接，并在桌面端点击「允许连接」即可使用"),
            btnText: res.hasLocalToken ? "重新授权" : "一键连接",
            btnVariant: "primary",
            action: "connect",
          });
        } else {
          setConnState("warn", `已检测到桌面端 v${res.version}，尚未配对密钥`);
          hidePairBanner();
          settingsPanel.open = true;
        }
        return true;
      }

      hidePairBanner();
      if (!res.libraryOpen) {
        setConnState("warn", "已连接 · 请先在桌面端打开素材库");
      } else if (res.readOnly) {
        setConnState("warn", `${res.libraryName || "素材库"}（只读）`);
      } else {
        setConnState("ok", `已连接 · ${res.libraryName || "素材库"}`);
      }
      return true;
    }

    const errMsg = (res && res.error) || "未检测到本机 MiaoPic";
    setConnState("err", errMsg);
    showPairBanner({
      mode: "offline",
      title: "未检测到本机 MiaoPic",
      sub: "请先启动 MiaoPic 桌面端（支持自动发现本地端口）",
      btnText: "重新检测",
      btnVariant: "ghost",
      action: "retry",
    });
    return false;
  }

  async function saveSettings(showMsg) {
    const rawBaseInput = String(endpointInput.value || "").trim();
    const candidateBase = normalizeEndpointBase(rawBaseInput || DEFAULT_SETTINGS.endpointBase);
    if (!isLoopbackEndpoint(candidateBase)) {
      const msg = "安全限制：采集服务地址仅允许本机回环地址 (127.0.0.1 / localhost / [::1])";
      setConnState("err", msg);
      showNotice(msg, "err");
      return;
    }
    const patch = {
      endpointBase: candidateBase,
      ingestToken: tokenInput.value.trim(),
      defaultTags: tagsInput.value.trim(),
      hoverBadgeEnabled: Boolean(hoverBadgeCheckbox.checked),
    };
    await api.storageSet(patch);
    currentSettings = Object.assign({}, currentSettings, patch);
    if (showMsg) showNotice("配对与偏好设置已保存", "ok");
    await runPing(patch.endpointBase, { allowAutoPair: false });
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

    const restricted = !activeTab || isRestrictedUrl(activeTab.url);
    for (const btn of Object.values(actionBtns)) {
      btn.disabled = restricted;
    }
    if (restricted) {
      showNotice("提示：浏览器内置页（如 chrome://、edge://、about:）不支持网页采集", "err");
    }

    renderDragButtons();
    await runPing(undefined, { allowAutoPair: true });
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
      void applyQuickPairing(val).then((ok) => {
        if (!ok && (val.toLowerCase().startsWith("miaopic-pair://") || val.startsWith("{"))) {
          showNotice("配对码无效或包含非本机回环地址，已拦截", "err");
        }
      });
    }
  });

  toggleTokenBtn.addEventListener("click", () => {
    const isPwd = tokenInput.type === "password";
    tokenInput.type = isPwd ? "text" : "password";
    toggleTokenBtn.textContent = isPwd ? "隐藏" : "显示";
  });

  pairBannerBtn.addEventListener("click", async () => {
    if (pairBannerAction === "cancel") {
      stopPairWatcher();
      await api.sendMessage({ type: "MIAOPIC_CANCEL_PAIRING" }).catch(() => {});
      await runPing(undefined, { allowAutoPair: false });
      return;
    }
    if (pairBannerAction === "retry") {
      await runPing(undefined, { allowAutoPair: true });
      return;
    }
    await triggerAutoPair(endpointInput.value);
  });

  hoverBadgeCheckbox.addEventListener("change", () => saveSettings(true));
  document.getElementById("saveBtn").addEventListener("click", () => saveSettings(true));
  document.getElementById("pingBtn").addEventListener("click", () => runPing(endpointInput.value, { allowAutoPair: false }));
  window.addEventListener("unload", () => stopPairWatcher());

  init();
})();
