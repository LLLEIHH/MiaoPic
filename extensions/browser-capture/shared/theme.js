// 共享桌面主题引擎：同步 MiaoPic Theme.qml（亮室 Daylight Studio / 暗房 Darkroom + 4 套强调色）
(function (root) {
  if (root.__MIAOPIC_THEME__) return;

  const webext = root.__MIAOPIC_WEBEXT__ || null;
  const api = webext ? webext.api : null;

  const DEFAULT_THEME = Object.freeze({
    themeMode: "light",
    isDark: false,
    accentPreset: "orange",
  });

  const VALID_MODES = new Set(["light", "dark", "system"]);
  const VALID_ACCENTS = new Set(["orange", "cobalt", "emerald", "mono"]);

  const ACCENT_TOKENS = {
    orange: {
      dark: {
        accent: "#FF5A1F",
        hover: "#FF6E3A",
        soft: "rgba(255, 90, 31, 0.16)",
        softStrong: "rgba(255, 90, 31, 0.28)",
        ring: "rgba(255, 90, 31, 0.42)",
        text: "#FF7D4D",
        onAccent: "#FFFFFF",
      },
      light: {
        accent: "#E84B12",
        hover: "#D13E0A",
        soft: "rgba(232, 75, 18, 0.10)",
        softStrong: "rgba(232, 75, 18, 0.18)",
        ring: "rgba(232, 75, 18, 0.35)",
        text: "#C93D0B",
        onAccent: "#FFFFFF",
      },
    },
    cobalt: {
      dark: {
        accent: "#3B82F6",
        hover: "#60A5FA",
        soft: "rgba(59, 130, 246, 0.16)",
        softStrong: "rgba(59, 130, 246, 0.28)",
        ring: "rgba(59, 130, 246, 0.42)",
        text: "#60A5FA",
        onAccent: "#FFFFFF",
      },
      light: {
        accent: "#2563EB",
        hover: "#1D4ED8",
        soft: "rgba(37, 99, 235, 0.10)",
        softStrong: "rgba(37, 99, 235, 0.18)",
        ring: "rgba(37, 99, 235, 0.35)",
        text: "#1D4ED8",
        onAccent: "#FFFFFF",
      },
    },
    emerald: {
      dark: {
        accent: "#10B981",
        hover: "#34D399",
        soft: "rgba(16, 185, 129, 0.16)",
        softStrong: "rgba(16, 185, 129, 0.28)",
        ring: "rgba(16, 185, 129, 0.42)",
        text: "#34D399",
        onAccent: "#FFFFFF",
      },
      light: {
        accent: "#059669",
        hover: "#047857",
        soft: "rgba(5, 150, 105, 0.10)",
        softStrong: "rgba(5, 150, 105, 0.18)",
        ring: "rgba(5, 150, 105, 0.35)",
        text: "#047857",
        onAccent: "#FFFFFF",
      },
    },
    mono: {
      dark: {
        accent: "#E4E4EA",
        hover: "#FFFFFF",
        soft: "rgba(255, 255, 255, 0.14)",
        softStrong: "rgba(255, 255, 255, 0.22)",
        ring: "rgba(255, 255, 255, 0.35)",
        text: "#F2F2F5",
        onAccent: "#111114",
      },
      light: {
        accent: "#24242B",
        hover: "#141418",
        soft: "rgba(0, 0, 0, 0.08)",
        softStrong: "rgba(0, 0, 0, 0.14)",
        ring: "rgba(0, 0, 0, 0.25)",
        text: "#141418",
        onAccent: "#FFFFFF",
      },
    },
  };

  function systemPrefersDark() {
    try {
      return Boolean(
        typeof root.matchMedia === "function" &&
          root.matchMedia("(prefers-color-scheme: dark)").matches
      );
    } catch {
      return false;
    }
  }

  function normalizeTheme(raw) {
    if (!raw || typeof raw !== "object") {
      return Object.assign({}, DEFAULT_THEME);
    }
    const modeRaw = String(raw.themeMode || "").trim().toLowerCase();
    const themeMode = VALID_MODES.has(modeRaw) ? modeRaw : DEFAULT_THEME.themeMode;
    const accentRaw = String(raw.accentPreset || "").trim().toLowerCase();
    const accentPreset = VALID_ACCENTS.has(accentRaw) ? accentRaw : DEFAULT_THEME.accentPreset;
    let isDark;
    if (themeMode === "dark") {
      isDark = true;
    } else if (themeMode === "light") {
      isDark = false;
    } else if (typeof raw.isDark === "boolean") {
      isDark = raw.isDark;
    } else {
      isDark = systemPrefersDark();
    }
    return { themeMode, isDark, accentPreset };
  }

  function buildThemeVars(theme) {
    const t = normalizeTheme(theme);
    const isDark = t.isDark;
    const acc = (ACCENT_TOKENS[t.accentPreset] || ACCENT_TOKENS.orange)[isDark ? "dark" : "light"];

    if (isDark) {
      return {
        "--mp-bg-canvas": "#0B0B0E",
        "--mp-bg-surface": "#16161B",
        "--mp-bg-glass": "rgba(22, 22, 29, 0.92)",
        "--mp-bg-popover": "rgba(23, 23, 29, 0.96)",
        "--mp-bg-card": "#16161B",
        "--mp-bg-card-hover": "#1B1B21",
        "--mp-bg-card-media": "#0D0D11",
        "--mp-bg-subtle": "rgba(255, 255, 255, 0.04)",
        "--mp-bg-sidebar": "rgba(18, 18, 24, 0.92)",
        "--mp-bg-footer": "rgba(20, 20, 25, 0.90)",
        "--mp-bg-seg": "rgba(0, 0, 0, 0.34)",
        "--mp-bg-input": "rgba(0, 0, 0, 0.30)",
        "--mp-bg-input-focus": "rgba(0, 0, 0, 0.53)",
        "--mp-bg-hover": "rgba(255, 255, 255, 0.105)",
        "--mp-bg-chip": "rgba(255, 255, 255, 0.075)",
        "--mp-bg-scrim": "rgba(5, 5, 8, 0.77)",
        "--mp-scrollbar": "rgba(255, 255, 255, 0.18)",
        "--mp-border-subtle": "rgba(255, 255, 255, 0.08)",
        "--mp-border-hud": "rgba(255, 255, 255, 0.15)",
        "--mp-border-strong": "rgba(255, 255, 255, 0.17)",
        "--mp-border-input": "rgba(255, 255, 255, 0.13)",
        "--mp-shadow-panel": "0 20px 52px rgba(0, 0, 0, 0.56)",
        "--mp-shadow-modal": "0 28px 80px rgba(0, 0, 0, 0.65)",
        "--mp-shadow-pop": "0 12px 32px rgba(0, 0, 0, 0.50)",
        "--mp-text-primary": "#F4F4F7",
        "--mp-text-body": "rgba(244, 244, 247, 0.90)",
        "--mp-text-secondary": "rgba(244, 244, 247, 0.68)",
        "--mp-text-muted": "rgba(244, 244, 247, 0.56)",
        "--mp-accent": acc.accent,
        "--mp-accent-hover": acc.hover,
        "--mp-accent-soft": acc.soft,
        "--mp-accent-soft-strong": acc.softStrong,
        "--mp-accent-ring": acc.ring,
        "--mp-accent-text": acc.text,
        "--mp-text-on-accent": acc.onAccent,
        "--mp-status-ok": "#34D399",
        "--mp-status-ok-ring": "rgba(52, 211, 153, 0.50)",
        "--mp-status-ok-text": "#34D399",
        "--mp-status-warn": "#F59E0B",
        "--mp-status-error": "#F87171",
        "--mp-danger-soft": "rgba(248, 113, 113, 0.14)",
        "--mp-danger-hover": "rgba(248, 113, 113, 0.22)",
        "--mp-danger-ring": "rgba(248, 113, 113, 0.38)",
        "--mp-danger-text": "#FECACA",
        "--mp-seg-off-bg": "#475569",
        "--mp-seg-off-fg": "#FFFFFF",
        "--mp-color-scheme": "dark",
      };
    }

    return {
      "--mp-bg-canvas": "#EEEEF2",
      "--mp-bg-surface": "#FFFFFF",
      "--mp-bg-glass": "rgba(255, 255, 255, 0.93)",
      "--mp-bg-popover": "rgba(255, 255, 255, 0.98)",
      "--mp-bg-card": "#FFFFFF",
      "--mp-bg-card-hover": "#F7F7FA",
      "--mp-bg-card-media": "#E8E8EE",
      "--mp-bg-subtle": "rgba(15, 17, 24, 0.027)",
      "--mp-bg-sidebar": "rgba(243, 243, 248, 0.95)",
      "--mp-bg-footer": "rgba(248, 248, 251, 0.94)",
      "--mp-bg-seg": "rgba(15, 17, 24, 0.055)",
      "--mp-bg-input": "rgba(15, 17, 24, 0.035)",
      "--mp-bg-input-focus": "rgba(255, 255, 255, 0.96)",
      "--mp-bg-hover": "rgba(15, 17, 24, 0.07)",
      "--mp-bg-chip": "rgba(15, 17, 24, 0.043)",
      "--mp-bg-scrim": "rgba(20, 20, 26, 0.47)",
      "--mp-scrollbar": "rgba(15, 17, 24, 0.22)",
      "--mp-border-subtle": "rgba(15, 17, 24, 0.07)",
      "--mp-border-hud": "rgba(15, 17, 24, 0.10)",
      "--mp-border-strong": "rgba(15, 17, 24, 0.15)",
      "--mp-border-input": "rgba(15, 17, 24, 0.12)",
      "--mp-shadow-panel": "0 18px 46px rgba(15, 17, 24, 0.16), 0 2px 10px rgba(15, 17, 24, 0.08)",
      "--mp-shadow-modal": "0 28px 80px rgba(15, 17, 24, 0.22), 0 4px 16px rgba(15, 17, 24, 0.08)",
      "--mp-shadow-pop": "0 12px 32px rgba(15, 17, 24, 0.16)",
      "--mp-text-primary": "#141419",
      "--mp-text-body": "rgba(20, 20, 25, 0.90)",
      "--mp-text-secondary": "rgba(20, 20, 25, 0.68)",
      "--mp-text-muted": "rgba(20, 20, 25, 0.56)",
      "--mp-accent": acc.accent,
      "--mp-accent-hover": acc.hover,
      "--mp-accent-soft": acc.soft,
      "--mp-accent-soft-strong": acc.softStrong,
      "--mp-accent-ring": acc.ring,
      "--mp-accent-text": acc.text,
      "--mp-text-on-accent": acc.onAccent,
      "--mp-status-ok": "#10B981",
      "--mp-status-ok-ring": "rgba(16, 185, 129, 0.42)",
      "--mp-status-ok-text": "#047857",
      "--mp-status-warn": "#D97706",
      "--mp-status-error": "#DC2626",
      "--mp-danger-soft": "rgba(220, 38, 38, 0.08)",
      "--mp-danger-hover": "rgba(220, 38, 38, 0.14)",
      "--mp-danger-ring": "rgba(220, 38, 38, 0.30)",
      "--mp-danger-text": "#B91C1C",
      "--mp-seg-off-bg": "#52525B",
      "--mp-seg-off-fg": "#FFFFFF",
      "--mp-color-scheme": "light",
    };
  }

  function buildThemeCssText(theme) {
    const vars = buildThemeVars(theme);
    const lines = Object.entries(vars).map(([k, v]) => `  ${k}: ${v};`);
    return `:host, :root {\n${lines.join("\n")}\n  color-scheme: ${vars["--mp-color-scheme"]};\n}`;
  }

  let currentTheme = Object.assign({}, DEFAULT_THEME);
  const targets = new Set();
  const listeners = new Set();

  function themesEqual(a, b) {
    return (
      a.themeMode === b.themeMode &&
      a.isDark === b.isDark &&
      a.accentPreset === b.accentPreset
    );
  }

  function applyToTarget(target, theme) {
    if (!target) return;
    const isShadow = typeof ShadowRoot !== "undefined" && target instanceof ShadowRoot;
    if (isShadow || (target.nodeType === 11 && typeof target.querySelector === "function")) {
      let styleEl = target.querySelector("style[data-mp-theme-vars='true']");
      if (!styleEl && typeof document !== "undefined") {
        styleEl = document.createElement("style");
        styleEl.setAttribute("data-mp-theme-vars", "true");
        target.insertBefore(styleEl, target.firstChild || null);
      }
      if (styleEl) {
        styleEl.textContent = buildThemeCssText(theme);
      }
      return;
    }
    if (target.style && typeof target.style.setProperty === "function") {
      const vars = buildThemeVars(theme);
      for (const [k, v] of Object.entries(vars)) {
        target.style.setProperty(k, v);
      }
      target.style.colorScheme = vars["--mp-color-scheme"];
      if (typeof target.setAttribute === "function") {
        target.setAttribute("data-mp-theme", theme.isDark ? "dark" : "light");
        target.setAttribute("data-mp-accent", theme.accentPreset);
      }
    }
  }

  function getTheme() {
    return Object.assign({}, currentTheme);
  }

  function setTheme(raw) {
    const next = normalizeTheme(raw);
    if (themesEqual(currentTheme, next)) return getTheme();
    currentTheme = next;
    for (const target of targets) {
      applyToTarget(target, currentTheme);
    }
    for (const cb of listeners) {
      try {
        cb(getTheme());
      } catch {}
    }
    return getTheme();
  }

  function onThemeChange(cb) {
    if (typeof cb !== "function") return () => {};
    listeners.add(cb);
    return () => listeners.delete(cb);
  }

  function bindThemeTarget(target) {
    if (!target) return () => {};
    targets.add(target);
    applyToTarget(target, currentTheme);
    return () => {
      targets.delete(target);
    };
  }

  function syncThemeFromDesktop() {
    if (!api || typeof api.sendMessage !== "function") {
      return Promise.resolve(null);
    }
    return api
      .sendMessage({ type: "MIAOPIC_SYNC_THEME" })
      .then((res) => {
        if (res && res.theme) {
          return setTheme(res.theme);
        }
        return null;
      })
      .catch(() => null);
  }

  if (api) {
    api
      .storageGet({ desktopTheme: null })
      .then((cfg) => {
        if (cfg && cfg.desktopTheme) {
          setTheme(cfg.desktopTheme);
        }
      })
      .catch(() => {});

    api.storageOnChanged((changes, area) => {
      if (area !== "local" || !changes || !changes.desktopTheme) return;
      if (changes.desktopTheme.newValue) {
        setTheme(changes.desktopTheme.newValue);
      }
    });
  }

  try {
    if (typeof root.matchMedia === "function") {
      const mql = root.matchMedia("(prefers-color-scheme: dark)");
      const onSchemeChange = () => {
        if (currentTheme.themeMode === "system") {
          setTheme({
            themeMode: "system",
            isDark: Boolean(mql.matches),
            accentPreset: currentTheme.accentPreset,
          });
        }
      };
      if (typeof mql.addEventListener === "function") {
        mql.addEventListener("change", onSchemeChange);
      } else if (typeof mql.addListener === "function") {
        mql.addListener(onSchemeChange);
      }
    }
  } catch {}

  const exported = {
    DEFAULT_THEME,
    normalizeTheme,
    buildThemeVars,
    buildThemeCssText,
    getTheme,
    setTheme,
    onThemeChange,
    bindThemeTarget,
    syncThemeFromDesktop,
  };

  root.__MIAOPIC_THEME__ = exported;
  if (typeof module !== "undefined" && module.exports) {
    module.exports = exported;
  }
})(typeof globalThis !== "undefined" ? globalThis : self);
