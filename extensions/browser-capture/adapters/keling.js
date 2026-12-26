// 可灵（Keling / KlingAI）站点适配器
(function () {
  window.__MIAOPIC_ADAPTERS__ = window.__MIAOPIC_ADAPTERS__ || [];
  window.__MIAOPIC_ADAPTERS__.push({
    id: "keling",
    match(url) {
      return /(klingai\.com|kelingai\.com)$/i.test(url.hostname);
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
        ? card.querySelector("[data-testid*='prompt' i], [class*='prompt' i], [class*='desc' i]")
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

      const hasAiMeta = Boolean(rawPrompt || isScopedCard);
      return {
        sourceUrl: window.location.href,
        note: document.title || "",
        aiMetadata: hasAiMeta
          ? {
              generator: "keling",
              positivePrompt: rawPrompt,
              negativePrompt: "",
              seed: "",
              baseModel: "",
              provenanceType: "ai_generated",
            }
          : null,
      };
    },
  });
})();
