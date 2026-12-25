// Shadow DOM 右下角轻提示与采集进度胶囊
(function (root) {
  if (root.__MIAOPIC_TOAST__) return;

  const { api } = root.__MIAOPIC_WEBEXT__;
  const themeApi = root.__MIAOPIC_THEME__ || null;

  let hostEl = null;
  let shadow = null;
  let toastBox = null;
  let progressBox = null;
  let toastTimer = null;
  let unbindTheme = null;

  function ensureRoot() {
    if (hostEl && document.documentElement.contains(hostEl)) return;
    if (unbindTheme) {
      unbindTheme();
      unbindTheme = null;
    }
    toastBox = null;
    progressBox = null;
    hostEl = document.createElement("div");
    hostEl.setAttribute("data-miaopic-ui", "true");
    hostEl.style.cssText = "position:fixed;inset:0;pointer-events:none;z-index:2147483647;";
    shadow = hostEl.attachShadow({ mode: "open" });

    if (themeApi) {
      unbindTheme = themeApi.bindThemeTarget(shadow);
    }

    const style = document.createElement("style");
    style.textContent = `
      :host { all: initial; }
      .wrap {
        position: fixed;
        right: 18px;
        bottom: 18px;
        display: flex;
        flex-direction: column;
        align-items: flex-end;
        gap: 10px;
        font-family: system-ui, -apple-system, "Segoe UI", "PingFang SC", "Microsoft YaHei", sans-serif;
        pointer-events: none;
      }
      .card {
        pointer-events: auto;
        min-width: 240px;
        max-width: 360px;
        padding: 10px 14px;
        border-radius: var(--mp-radius-md, 10px);
        background: var(--mp-bg-glass, rgba(24, 24, 29, 0.94));
        border: 1px solid var(--mp-border-hud, rgba(255, 255, 255, 0.14));
        color: var(--mp-text-primary, #F5F5F7);
        font-size: 12.5px;
        line-height: 1.45;
        box-shadow: var(--mp-shadow-pop, 0 12px 32px rgba(0, 0, 0, 0.48));
        backdrop-filter: blur(12px);
      }
      .card.ok { border-color: var(--mp-status-ok-ring, rgba(52, 211, 153, 0.42)); }
      .card.error { border-color: var(--mp-danger-ring, rgba(248, 113, 113, 0.45)); color: var(--mp-danger-text, #FECACA); }
      .card.info { border-color: var(--mp-accent-ring, rgba(255, 100, 43, 0.42)); }
      .prog-head {
        display: flex;
        align-items: center;
        justify-content: space-between;
        gap: 12px;
        margin-bottom: 6px;
        font-weight: 600;
      }
      .prog-bar-bg {
        height: 5px;
        width: 100%;
        border-radius: 999px;
        background: var(--mp-bg-chip, rgba(255, 255, 255, 0.10));
        overflow: hidden;
      }
      .prog-bar-fill {
        height: 100%;
        width: 0%;
        border-radius: 999px;
        background: var(--mp-accent, #FF642B);
        transition: width 140ms cubic-bezier(0.22, 1, 0.36, 1);
      }
      .prog-sub {
        margin-top: 5px;
        font-size: 11.5px;
        color: var(--mp-text-secondary, #9898A6);
        font-variant-numeric: tabular-nums;
      }
      .stop-btn {
        border: 1px solid var(--mp-danger-ring, rgba(248, 113, 113, 0.42));
        background: var(--mp-danger-soft, rgba(248, 113, 113, 0.14));
        color: var(--mp-danger-text, #FECACA);
        font-size: 11px;
        font-weight: 600;
        padding: 2px 8px;
        border-radius: var(--mp-radius-sm, 6px);
        cursor: pointer;
        font-family: inherit;
      }
      .stop-btn:hover {
        background: var(--mp-danger-hover, rgba(248, 113, 113, 0.24));
      }
      .stop-btn:focus-visible {
        outline: 2px solid var(--mp-danger-ring, rgba(248, 113, 113, 0.55));
        outline-offset: 2px;
      }
      @media (prefers-reduced-motion: reduce) {
        .prog-bar-fill { transition-duration: 0.01ms !important; }
      }
    `;
    const wrap = document.createElement("div");
    wrap.className = "wrap";
    shadow.append(style, wrap);
    document.documentElement.appendChild(hostEl);
  }

  function showToast(text, kind, durationMs) {
    ensureRoot();
    const wrap = shadow.querySelector(".wrap");
    if (!toastBox || !toastBox.isConnected || toastBox.parentNode !== wrap) {
      toastBox = document.createElement("div");
      wrap.appendChild(toastBox);
    }
    const cls = kind === "error" ? "error" : (kind === "ok" ? "ok" : "info");
    toastBox.className = `card ${cls}`;
    toastBox.textContent = String(text || "");
    toastBox.style.display = "block";
    if (toastTimer) clearTimeout(toastTimer);
    toastTimer = setTimeout(() => {
      if (toastBox) toastBox.style.display = "none";
    }, durationMs || (kind === "error" ? 4200 : 2800));
  }

  function updateProgress(info) {
    if (!info) return;
    ensureRoot();
    const wrap = shadow.querySelector(".wrap");
    if (info.done) {
      if (progressBox && progressBox.isConnected) progressBox.style.display = "none";
      const summary = info.cancelled
        ? `已停止采集（成功 ${info.saved || 0}，重复 ${info.duplicates || 0}，失败 ${info.failed || 0}）`
        : `${info.title || "采集完成"}：新增 ${info.saved || 0} 张` +
          (info.duplicates ? `，已存在 ${info.duplicates} 张` : "") +
          (info.failed ? `，失败 ${info.failed} 张` : "");
      showToast(summary, info.failed && !info.saved && !info.duplicates ? "error" : "ok", 4200);
      return;
    }

    if (!progressBox || !progressBox.isConnected || progressBox.parentNode !== wrap) {
      progressBox = document.createElement("div");
      progressBox.className = "card info";
      const head = document.createElement("div");
      head.className = "prog-head";
      const title = document.createElement("span");
      title.className = "prog-title";
      const stopBtn = document.createElement("button");
      stopBtn.type = "button";
      stopBtn.className = "stop-btn";
      stopBtn.textContent = "停止";
      head.append(title, stopBtn);

      const barBg = document.createElement("div");
      barBg.className = "prog-bar-bg";
      const barFill = document.createElement("div");
      barFill.className = "prog-bar-fill";
      barBg.appendChild(barFill);

      const sub = document.createElement("div");
      sub.className = "prog-sub";

      progressBox.append(head, barBg, sub);
      wrap.appendChild(progressBox);
    }

    progressBox.style.display = "block";
    progressBox.querySelector(".prog-title").textContent = info.title || "正在采集…";
    const total = Math.max(1, Number(info.total || 1));
    const current = Math.min(total, Number(info.current || 0));
    progressBox.querySelector(".prog-bar-fill").style.width = `${Math.round((current / total) * 100)}%`;
    progressBox.querySelector(".prog-sub").textContent =
      `进度 ${current}/${total} · 新增 ${info.saved || 0} · 重复 ${info.duplicates || 0}` +
      (info.failed ? ` · 失败 ${info.failed}` : "");

    const stopBtn = progressBox.querySelector(".stop-btn");
    stopBtn.onclick = () => {
      stopBtn.disabled = true;
      stopBtn.textContent = "停止中";
      api.sendMessage({ type: "MIAOPIC_CANCEL_JOB", jobId: info.jobId }).catch(() => {});
    };
    stopBtn.disabled = false;
    stopBtn.textContent = "停止";
  }

  root.__MIAOPIC_TOAST__ = {
    showToast,
    updateProgress,
  };
})(typeof globalThis !== "undefined" ? globalThis : self);
