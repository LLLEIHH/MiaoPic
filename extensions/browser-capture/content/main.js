// 内容脚本统一消息调度入口
(function (root) {
  if (root.__MIAOPIC_MAIN_INIT__) return;
  root.__MIAOPIC_MAIN_INIT__ = true;

  const { api } = root.__MIAOPIC_WEBEXT__;
  const { scanPageImages, resolveBlobUrlToDataUri } = root.__MIAOPIC_SCANNER__;
  const { showToast, updateProgress } = root.__MIAOPIC_TOAST__;
  const dragCapture = root.__MIAOPIC_DRAG_CAPTURE__;
  const screenshotOverlay = root.__MIAOPIC_SCREENSHOT_OVERLAY__;
  const batchModal = root.__MIAOPIC_BATCH_MODAL__;

  if (!api.runtime || !api.runtime.onMessage) return;

  api.runtime.onMessage.addListener((msg, _sender, sendResponse) => {
    if (!msg || !msg.type) return false;

    if (msg.type === "MIAOPIC_PING_CONTENT") {
      sendResponse({ ok: true });
      return false;
    }

    if (msg.type === "MIAOPIC_SHOW_TOAST") {
      showToast(msg.text || "", msg.kind || "info");
      sendResponse({ ok: true });
      return false;
    }

    if (msg.type === "MIAOPIC_BATCH_PROGRESS") {
      updateProgress(msg.progress);
      batchModal.handleProgressUpdate(msg.progress);
      sendResponse({ ok: true });
      return false;
    }

    if (msg.type === "MIAOPIC_START_REGION_CAPTURE") {
      screenshotOverlay.startRegionCapture(msg.screenshotDataUrl, msg.sourceUrl, msg.title);
      sendResponse({ ok: true });
      return false;
    }

    if (msg.type === "MIAOPIC_SCAN_BOARD_IMAGES") {
      const images = scanPageImages({ minEdge: Number(msg.minEdge || 150), includeBackground: true });
      sendResponse({
        ok: true,
        pageTitle: document.title || "",
        pageUrl: location.href,
        images,
      });
      return false;
    }

    if (msg.type === "MIAOPIC_OPEN_BATCH_MODAL") {
      batchModal.openBatchModal().then(
        () => sendResponse({ ok: true }),
        (e) => sendResponse({ ok: false, error: (e && e.message) || "打开批量保存弹窗失败" })
      );
      return true;
    }

    if (msg.type === "MIAOPIC_OPEN_FOLDER_PICKER") {
      dragCapture.openFolderPickerForImage(msg.payload, "选择文件夹存入 MiaoPic");
      sendResponse({ ok: true });
      return false;
    }

    if (msg.type === "MIAOPIC_RESOLVE_BLOB_URL") {
      Promise.resolve(resolveBlobUrlToDataUri(msg.blobUrl)).then(
        (dataUri) => sendResponse({ ok: Boolean(dataUri), dataUri: dataUri || null }),
        () => sendResponse({ ok: false, dataUri: null })
      );
      return true;
    }

    if (msg.type === "MIAOPIC_EXTRACT_FOR_URL") {
      const targetUrl = String(msg.srcUrl || "");
      const matchesImg = (el) =>
        Boolean(
          el &&
            targetUrl &&
            (el.currentSrc === targetUrl ||
              el.src === targetUrl ||
              (typeof el.getAttribute === "function" && el.getAttribute("src") === targetUrl))
        );
      const imgs = Array.from(document.querySelectorAll("img"));
      const hovered = dragCapture.getHoveredImg ? dragCapture.getHoveredImg() : null;
      const match =
        (matchesImg(hovered) ? hovered : null) ||
        imgs.find(matchesImg) ||
        null;
      const ctx =
        match && typeof root.__MIAOPIC_EXTRACT_CONTEXT__ === "function"
          ? root.__MIAOPIC_EXTRACT_CONTEXT__(match)
          : { sourceUrl: location.href, note: document.title || "", aiMetadata: null };
      sendResponse({ ok: true, context: ctx });
      return false;
    }

    return false;
  });
})(typeof globalThis !== "undefined" ? globalThis : self);
