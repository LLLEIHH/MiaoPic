// 可灵（Keling / KlingAI）站点适配器
(function () {
  window.__MIAOPIC_ADAPTERS__ = window.__MIAOPIC_ADAPTERS__ || [];
  window.__MIAOPIC_ADAPTERS__.push({
    id: "keling",
    match(url) {
      return /(klingai\.com|kelingai\.com)$/i.test(url.hostname);
    },
    extract(imgEl) {
      const container = (imgEl && imgEl.closest("[class*='detail' i], [class*='modal' i], main")) || document.body;
      const promptNode =
        container.querySelector("[class*='prompt' i], textarea, [class*='desc' i]") || null;
      const rawPrompt = (
        (promptNode && (promptNode.value || promptNode.innerText)) ||
        (imgEl && imgEl.getAttribute("alt")) ||
        ""
      ).trim();

      return {
        sourceUrl: window.location.href,
        note: document.title || "",
        aiMetadata: {
          generator: "keling",
          positivePrompt: rawPrompt,
          negativePrompt: "",
          seed: "",
          baseModel: "",
          provenanceType: "ai_generated",
        },
      };
    },
  });
})();
