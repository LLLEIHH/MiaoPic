// Midjourney 站点适配器：解析 Prompt、--v 版本、--seed 与参数
(function () {
  window.__MIAOPIC_ADAPTERS__ = window.__MIAOPIC_ADAPTERS__ || [];
  window.__MIAOPIC_ADAPTERS__.push({
    id: "midjourney",
    match(url) {
      return /(^|\.)midjourney\.com$/i.test(url.hostname);
    },
    extract(imgEl) {
      const card =
        imgEl && typeof imgEl.closest === "function"
          ? imgEl.closest("article, [role='dialog'], [class*='modal' i], [class*='detail' i], [class*='card' i]")
          : null;
      const isScopedCard = Boolean(
        card && (typeof card.querySelectorAll !== "function" || card.querySelectorAll("img").length <= 4)
      );
      const promptNode = isScopedCard
        ? card.querySelector("[data-testid='prompt'], [data-testid*='prompt' i], [class*='prompt' i]")
        : null;
      const nodeText =
        promptNode &&
        (promptNode.value ||
          (typeof promptNode.textContent === "string" ? promptNode.textContent : promptNode.innerText));
      const rawPrompt = (
        nodeText ||
        (imgEl && typeof imgEl.getAttribute === "function" && imgEl.getAttribute("alt")) ||
        ""
      ).trim();

      let baseModel = "";
      let seed = "";
      const vMatch = rawPrompt.match(/--(?:v|version|niji)\s+([0-9.a-zA-Z]+)/i);
      if (vMatch) baseModel = vMatch[0].replace(/^--/, "").trim();
      const sMatch = rawPrompt.match(/--seed\s+(\d+)/i);
      if (sMatch) seed = sMatch[1];

      const hasAiMeta = Boolean(rawPrompt || baseModel || seed || isScopedCard);
      return {
        sourceUrl: window.location.href,
        note: document.title || "",
        aiMetadata: hasAiMeta
          ? {
              generator: "midjourney",
              positivePrompt: rawPrompt,
              negativePrompt: "",
              seed,
              baseModel,
              provenanceType: "ai_generated",
            }
          : null,
      };
    },
  });
})();
