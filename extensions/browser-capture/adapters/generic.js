// 通用降级站点适配器：提取 alt / 页面标题 / 来源 URL
(function () {
  window.__MIAOPIC_ADAPTERS__ = window.__MIAOPIC_ADAPTERS__ || [];
  window.__MIAOPIC_ADAPTERS__.push({
    id: "generic",
    match() {
      return true;
    },
    extract(imgEl) {
      const alt = (imgEl && (imgEl.getAttribute("alt") || imgEl.getAttribute("title")) || "").trim();
      const note = [document.title || "", alt].filter(Boolean).join(" · ").slice(0, 500);
      return {
        sourceUrl: window.location.href,
        note,
        aiMetadata: null,
      };
    },
  });
})();
