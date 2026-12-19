// 即梦（Jimeng / Dreamina）站点适配器
(function () {
  window.__MIAOPIC_ADAPTERS__ = window.__MIAOPIC_ADAPTERS__ || [];
  window.__MIAOPIC_ADAPTERS__.push({
    id: "jimeng",
    match(url) {
      return /(jimeng\.jianying\.com|dreamina\.capcut\.com)$/i.test(url.hostname);
    },
    extract(imgEl) {
      const container = (imgEl && imgEl.closest("[class*='detail' i], [class*='card' i], main")) || document.body;
      const promptNode =
        container.querySelector("[class*='prompt' i], textarea, [data-testid*='prompt' i]") || null;
      const rawPrompt = (
        (promptNode && (promptNode.value || promptNode.innerText)) ||
        (imgEl && imgEl.getAttribute("alt")) ||
        ""
      ).trim();
      const modelNode = container.querySelector("[class*='model' i]") || null;
      const baseModel = ((modelNode && modelNode.innerText) || "").trim().slice(0, 64);

      return {
        sourceUrl: window.location.href,
        note: document.title || "",
        aiMetadata: {
          generator: "jimeng",
          positivePrompt: rawPrompt,
          negativePrompt: "",
          seed: "",
          baseModel,
          provenanceType: "ai_generated",
        },
      };
    },
  });
})();
