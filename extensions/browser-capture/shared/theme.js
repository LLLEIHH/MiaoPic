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
        accent: "#FF642B",
        hover: "#FF7B4A",
        soft: "rgba(255, 100, 43, 0.15)",
        softStrong: "rgba(255, 100, 43, 0.28)",
        ring: "rgba(255, 100, 43, 0.42)",
        text: "#FF8254",
        onAccent: "#FFFFFF",
      },
      light: {
        accent: "#E04A14",
        hover: "#C93D0B",
        soft: "rgba(224, 74, 20, 0.09)",
        softStrong: "rgba(224, 74, 20, 0.18)",
        ring: "rgba(224, 74, 20, 0.34)",
        text: "#C93E0C",
        onAccent: "#FFFFFF",
      },
    },
    cobalt: {
      dark: {
        accent: "#4C8DFF",
        hover: "#69A1FF",
        soft: "rgba(76, 141, 255, 0.15)",
        softStrong: "rgba(76, 141, 255, 0.28)",
        ring: "rgba(76, 141, 255, 0.42)",
        text: "#6BA3FF",
        onAccent: "#FFFFFF",
      },
      light: {
        accent: "#2563EB",
        hover: "#1D4ED8",
        soft: "rgba(37, 99, 235, 0.10)",
        softStrong: "rgba(37, 99, 235, 0.18)",
        ring: "rgba(37, 99, 235, 0.34)",
        text: "#1D4ED8",
        onAccent: "#FFFFFF",
      },
    },
    emerald: {
      dark: {
        accent: "#22C993",
        hover: "#3AD6A5",
        soft: "rgba(34, 201, 147, 0.15)",
        softStrong: "rgba(34, 201, 147, 0.28)",
        ring: "rgba(34, 201, 147, 0.42)",
        text: "#38D9A9",
        onAccent: "#FFFFFF",
      },
      light: {
        accent: "#059669",
        hover: "#047857",
        soft: "rgba(5, 150, 105, 0.10)",
        softStrong: "rgba(5, 150, 105, 0.18)",
        ring: "rgba(5, 150, 105, 0.34)",
        text: "#047857",
        onAccent: "#FFFFFF",
      },
    },
    mono: {
      dark: {
        accent: "#EAEAEF",
        hover: "#FFFFFF",
        soft: "rgba(255, 255, 255, 0.13)",
        softStrong: "rgba(255, 255, 255, 0.22)",
        ring: "rgba(255, 255, 255, 0.34)",
        text: "#F5F5F7",
        onAccent: "#111114",
      },
      light: {
        accent: "#18181D",
        hover: "#0B0B0E",
        soft: "rgba(18, 18, 24, 0.08)",
        softStrong: "rgba(18, 18, 24, 0.14)",
        ring: "rgba(18, 18, 24, 0.25)",
        text: "#121216",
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
        "--mp-bg-canvas": "#111113",
        "--mp-bg-surface": "#18181B",
        "--mp-bg-glass": "rgba(24, 24, 29, 0.92)",
        "--mp-bg-popover": "rgba(24, 24, 30, 0.96)",
        "--mp-bg-card": "#18181B",
        "--mp-bg-card-hover": "#1F1F23",
        "--mp-bg-card-media": "#141417",
        "--mp-bg-subtle": "rgba(255, 255, 255, 0.04)",
        "--mp-bg-sidebar": "rgba(12, 12, 14, 0.94)",
        "--mp-bg-footer": "rgba(18, 18, 22, 0.92)",
        "--mp-bg-seg": "rgba(0, 0, 0, 0.34)",
        "--mp-bg-input": "rgba(255, 255, 255, 0.08)",
        "--mp-bg-input-focus": "rgba(30, 30, 36, 0.92)",
        "--mp-bg-hover": "rgba(255, 255, 255, 0.09)",
        "--mp-bg-chip": "rgba(255, 255, 255, 0.07)",
        "--mp-bg-scrim": "rgba(5, 5, 8, 0.74)",
        "--mp-scrollbar": "rgba(255, 255, 255, 0.18)",
        "--mp-border-subtle": "rgba(255, 255, 255, 0.08)",
        "--mp-border-hud": "rgba(255, 255, 255, 0.14)",
        "--mp-border-strong": "rgba(255, 255, 255, 0.20)",
        "--mp-border-input": "rgba(255, 255, 255, 0.13)",
        "--mp-shadow-panel": "0 18px 46px rgba(0, 0, 0, 0.52), 0 2px 10px rgba(0, 0, 0, 0.32)",
        "--mp-shadow-modal": "0 28px 72px rgba(0, 0, 0, 0.62), 0 4px 16px rgba(0, 0, 0, 0.36)",
        "--mp-shadow-pop": "0 12px 32px rgba(0, 0, 0, 0.48), 0 2px 8px rgba(0, 0, 0, 0.28)",
        "--mp-text-primary": "#F5F5F7",
        "--mp-text-body": "#D4D4DC",
        "--mp-text-secondary": "#9898A6",
        "--mp-text-muted": "#888896",
        "--mp-accent": acc.accent,
        "--mp-accent-hover": acc.hover,
        "--mp-accent-soft": acc.soft,
        "--mp-accent-soft-strong": acc.softStrong,
        "--mp-accent-ring": acc.ring,
        "--mp-accent-text": acc.text,
        "--mp-text-on-accent": acc.onAccent,
        "--mp-status-ok": "#34D399",
        "--mp-status-ok-ring": "rgba(52, 211, 153, 0.42)",
        "--mp-status-ok-text": "#34D399",
        "--mp-status-warn": "#F59E0B",
        "--mp-status-error": "#F87171",
        "--mp-danger-soft": "rgba(248, 113, 113, 0.14)",
        "--mp-danger-hover": "rgba(248, 113, 113, 0.22)",
        "--mp-danger-ring": "rgba(248, 113, 113, 0.38)",
        "--mp-danger-text": "#FECACA",
        "--mp-seg-off-bg": "#475569",
        "--mp-seg-off-fg": "#FFFFFF",
        "--mp-space-xs": "4px",
        "--mp-space-sm": "8px",
        "--mp-space-md": "16px",
        "--mp-space-lg": "24px",
        "--mp-radius-sm": "6px",
        "--mp-radius-md": "10px",
        "--mp-radius-lg": "14px",
        "--mp-radius-full": "9999px",
        "--mp-ease-out": "cubic-bezier(0.22, 1, 0.36, 1)",
        "--mp-color-scheme": "dark",
      };
    }

    return {
      "--mp-bg-canvas": "#F5F5F7",
      "--mp-bg-surface": "#FFFFFF",
      "--mp-bg-glass": "rgba(255, 255, 255, 0.94)",
      "--mp-bg-popover": "rgba(255, 255, 255, 0.98)",
      "--mp-bg-card": "#FFFFFF",
      "--mp-bg-card-hover": "#FAFAFC",
      "--mp-bg-card-media": "#EAEAEF",
      "--mp-bg-subtle": "rgba(18, 18, 24, 0.03)",
      "--mp-bg-sidebar": "rgba(236, 236, 239, 0.96)",
      "--mp-bg-footer": "rgba(248, 248, 251, 0.94)",
      "--mp-bg-seg": "rgba(18, 18, 24, 0.055)",
      "--mp-bg-input": "rgba(18, 18, 24, 0.04)",
      "--mp-bg-input-focus": "#FFFFFF",
      "--mp-bg-hover": "rgba(18, 18, 24, 0.06)",
      "--mp-bg-chip": "rgba(18, 18, 24, 0.045)",
      "--mp-bg-scrim": "rgba(18, 18, 24, 0.42)",
      "--mp-scrollbar": "rgba(18, 18, 24, 0.22)",
      "--mp-border-subtle": "rgba(18, 18, 24, 0.07)",
      "--mp-border-hud": "rgba(18, 18, 24, 0.11)",
      "--mp-border-strong": "rgba(18, 18, 24, 0.17)",
      "--mp-border-input": "rgba(18, 18, 24, 0.12)",
      "--mp-shadow-panel": "0 18px 46px rgba(18, 18, 24, 0.14), 0 2px 10px rgba(18, 18, 24, 0.07)",
      "--mp-shadow-modal": "0 28px 72px rgba(18, 18, 24, 0.20), 0 4px 16px rgba(18, 18, 24, 0.08)",
      "--mp-shadow-pop": "0 12px 32px rgba(18, 18, 24, 0.14), 0 2px 8px rgba(18, 18, 24, 0.06)",
      "--mp-text-primary": "#121216",
      "--mp-text-body": "#2E2E36",
      "--mp-text-secondary": "#585864",
      "--mp-text-muted": "#666672",
      "--mp-accent": acc.accent,
      "--mp-accent-hover": acc.hover,
      "--mp-accent-soft": acc.soft,
      "--mp-accent-soft-strong": acc.softStrong,
      "--mp-accent-ring": acc.ring,
      "--mp-accent-text": acc.text,
      "--mp-text-on-accent": acc.onAccent,
      "--mp-status-ok": "#10B981",
      "--mp-status-ok-ring": "rgba(16, 185, 129, 0.38)",
      "--mp-status-ok-text": "#047857",
      "--mp-status-warn": "#D97706",
      "--mp-status-error": "#DC2626",
      "--mp-danger-soft": "rgba(220, 38, 38, 0.08)",
      "--mp-danger-hover": "rgba(220, 38, 38, 0.14)",
      "--mp-danger-ring": "rgba(220, 38, 38, 0.30)",
      "--mp-danger-text": "#B91C1C",
      "--mp-seg-off-bg": "#52525B",
      "--mp-seg-off-fg": "#FFFFFF",
      "--mp-space-xs": "4px",
      "--mp-space-sm": "8px",
      "--mp-space-md": "16px",
      "--mp-space-lg": "24px",
      "--mp-radius-sm": "6px",
      "--mp-radius-md": "10px",
      "--mp-radius-lg": "14px",
      "--mp-radius-full": "9999px",
      "--mp-ease-out": "cubic-bezier(0.22, 1, 0.36, 1)",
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
