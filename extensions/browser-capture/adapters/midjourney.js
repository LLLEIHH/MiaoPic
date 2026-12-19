// Midjourney 站点适配器：解析 Prompt、--v 版本、--seed 与参数
(function () {
  window.__MIAOPIC_ADAPTERS__ = window.__MIAOPIC_ADAPTERS__ || [];
  window.__MIAOPIC_ADAPTERS__.push({
    id: "midjourney",
    match(url) {
      return /(^|\.)midjourney\.com$/i.test(url.hostname);
    },
    extract(imgEl) {
      const container = (imgEl && imgEl.closest("article, [data-testid], main, section")) || document.body;
      const promptNode =
        container.querySelector("[data-testid='prompt'], [class*='prompt' i], p") || null;
      const rawPrompt = (
        (promptNode && promptNode.innerText) ||
        (imgEl && imgEl.getAttribute("alt")) ||
        ""
      ).trim();

      let baseModel = "";
      let seed = "";
      const vMatch = rawPrompt.match(/--(?:v|version|niji)\s+([0-9.a-zA-Z]+)/i);
      if (vMatch) baseModel = vMatch[0].replace(/^--/, "").trim();
      const sMatch = rawPrompt.match(/--seed\s+(\d+)/i);
      if (sMatch) seed = sMatch[1];

      return {
        sourceUrl: window.location.href,
        note: document.title || "",
        aiMetadata: {
          generator: "midjourney",
          positivePrompt: rawPrompt,
          negativePrompt: "",
          seed,
          baseModel,
          provenanceType: "ai_generated",
        },
      };
    },
  });
})();
