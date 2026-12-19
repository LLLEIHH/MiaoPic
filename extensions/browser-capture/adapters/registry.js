// 站点适配器注册表：优先匹配具体 AI 平台，未命中则降级到 generic
(function () {
  window.__MIAOPIC_EXTRACT_CONTEXT__ = function (imgEl) {
    const list = window.__MIAOPIC_ADAPTERS__ || [];
    let urlObj;
    try {
      urlObj = new URL(window.location.href);
    } catch {
      urlObj = { hostname: "" };
    }
    const specific = list.find((a) => a.id !== "generic" && a.match(urlObj));
    const fallback = list.find((a) => a.id === "generic");
    const adapter = specific || fallback;
    if (!adapter) {
      return { sourceUrl: window.location.href, note: document.title || "", aiMetadata: null };
    }
    try {
      return adapter.extract(imgEl);
    } catch {
      return fallback
        ? fallback.extract(imgEl)
        : { sourceUrl: window.location.href, note: document.title || "", aiMetadata: null };
    }
  };
})();
