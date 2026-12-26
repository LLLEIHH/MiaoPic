// 即梦（Jimeng / Dreamina）站点适配器
(function () {
  window.__MIAOPIC_ADAPTERS__ = window.__MIAOPIC_ADAPTERS__ || [];
  window.__MIAOPIC_ADAPTERS__.push({
    id: "jimeng",
    match(url) {
      return /(jimeng\.jianying\.com|dreamina\.capcut\.com)$/i.test(url.hostname);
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
        ? card.querySelector("[data-testid*='prompt' i], [class*='prompt' i]")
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
      const modelNode = isScopedCard ? card.querySelector("[class*='model' i]") : null;
      const modelText =
        modelNode &&
        (typeof modelNode.textContent === "string" ? modelNode.textContent : modelNode.innerText);
      const baseModel = (modelText || "").trim().slice(0, 64);

      const hasAiMeta = Boolean(rawPrompt || baseModel || isScopedCard);
      return {
        sourceUrl: window.location.href,
        note: document.title || "",
        aiMetadata: hasAiMeta
          ? {
              generator: "jimeng",
              positivePrompt: rawPrompt,
              negativePrompt: "",
              seed: "",
              baseModel,
              provenanceType: "ai_generated",
            }
          : null,
      };
    },
  });
})();
