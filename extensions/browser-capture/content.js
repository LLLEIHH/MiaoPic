// 内容脚本：提供图片悬停「存入 MiaoPic」轻角标，并响应右键菜单采集请求
(function () {
  const MIN_IMAGE_EDGE = 140;
  let hoveredImg = null;
  let badgeBtn = null;
  let hideTimer = null;

  function ensureBadge() {
    if (badgeBtn) return badgeBtn;
    const btn = document.createElement("button");
    btn.type = "button";
    btn.textContent = "存入 MiaoPic";
    Object.assign(btn.style, {
      position: "fixed",
      zIndex: "2147483647",
      display: "none",
      padding: "5px 10px",
      borderRadius: "999px",
      border: "1px solid rgba(255,255,255,0.22)",
      background: "rgba(18, 22, 32, 0.88)",
      color: "#F8FAFC",
      fontSize: "12px",
      fontWeight: "600",
      fontFamily: "system-ui, -apple-system, 'Segoe UI', sans-serif",
      cursor: "pointer",
      boxShadow: "0 6px 18px rgba(0,0,0,0.32)",
      backdropFilter: "blur(8px)",
      transition: "transform 120ms ease, background 120ms ease",
    });
    btn.addEventListener("mouseenter", () => {
      if (hideTimer) clearTimeout(hideTimer);
    });
    btn.addEventListener("mouseleave", () => scheduleHide());
    btn.addEventListener("click", (e) => {
      e.preventDefault();
      e.stopPropagation();
      if (!hoveredImg) return;
      captureImageElement(hoveredImg, btn);
    });
    document.documentElement.appendChild(btn);
    badgeBtn = btn;
    return btn;
  }

  function scheduleHide() {
    if (hideTimer) clearTimeout(hideTimer);
    hideTimer = setTimeout(() => {
      if (badgeBtn) badgeBtn.style.display = "none";
    }, 240);
  }

  function showBadgeFor(img) {
    const rect = img.getBoundingClientRect();
    if (rect.width < MIN_IMAGE_EDGE || rect.height < MIN_IMAGE_EDGE) return;
    hoveredImg = img;
    const btn = ensureBadge();
    if (hideTimer) clearTimeout(hideTimer);
    btn.textContent = "存入 MiaoPic";
    btn.style.background = "rgba(18, 22, 32, 0.88)";
    btn.style.left = Math.max(8, Math.round(rect.left + 10)) + "px";
    btn.style.top = Math.max(8, Math.round(rect.top + 10)) + "px";
    btn.style.display = "block";
  }

  async function captureImageElement(img, statusBtn) {
    const src = img.currentSrc || img.src || "";
    if (!src) return;
    const ctx = window.__MIAOPIC_EXTRACT_CONTEXT__
      ? window.__MIAOPIC_EXTRACT_CONTEXT__(img)
      : { sourceUrl: window.location.href, note: document.title || "", aiMetadata: null };

    if (statusBtn) statusBtn.textContent = "采集中...";
    let imageBase64 = null;
    if (src.startsWith("data:image/")) {
      imageBase64 = src;
    }

    chrome.runtime.sendMessage(
      {
        type: "MIAOPIC_CAPTURE_IMAGE",
        payload: {
          imageBase64,
          imageUrl: imageBase64 ? null : src,
          fileName: guessFileName(src, ctx.aiMetadata && ctx.aiMetadata.generator),
          sourceUrl: ctx.sourceUrl || window.location.href,
          note: ctx.note || "",
          aiMetadata: ctx.aiMetadata || null,
        },
      },
      (resp) => {
        if (!statusBtn) return;
        if (resp && resp.ok) {
          statusBtn.textContent = resp.duplicate ? "库中已存在" : "已存入 ✓";
          statusBtn.style.background = "rgba(16, 128, 86, 0.92)";
        } else {
          statusBtn.textContent = "采集失败";
          statusBtn.style.background = "rgba(180, 48, 48, 0.92)";
          statusBtn.title = (resp && resp.error) || "请确认 MiaoPic 已启动且令牌配对正确";
        }
        setTimeout(() => scheduleHide(), 1400);
      }
    );
  }

  function guessFileName(urlStr, generator) {
    try {
      const u = new URL(urlStr);
      const last = u.pathname.split("/").filter(Boolean).pop() || "";
      if (/\.(png|jpe?g|webp|gif|avif)$/i.test(last)) return last;
    } catch {}
    const prefix = generator || "web_capture";
    return `${prefix}_${Date.now()}.png`;
  }

  document.addEventListener(
    "mouseover",
    (e) => {
      const target = e.target;
      if (target && target.tagName === "IMG") {
        showBadgeFor(target);
      }
    },
    true
  );

  document.addEventListener(
    "mouseout",
    (e) => {
      if (e.target && e.target.tagName === "IMG") {
        scheduleHide();
      }
    },
    true
  );

  chrome.runtime.onMessage.addListener((msg, _sender, sendResponse) => {
    if (msg && msg.type === "MIAOPIC_EXTRACT_FOR_URL") {
      const imgs = Array.from(document.querySelectorAll("img"));
      const match =
        imgs.find((el) => el.currentSrc === msg.srcUrl || el.src === msg.srcUrl) ||
        hoveredImg ||
        imgs[0] ||
        null;
      const ctx = window.__MIAOPIC_EXTRACT_CONTEXT__
        ? window.__MIAOPIC_EXTRACT_CONTEXT__(match)
        : { sourceUrl: window.location.href, note: document.title || "", aiMetadata: null };
      sendResponse({ ok: true, context: ctx });
      return true;
    }
    return false;
  });
})();
