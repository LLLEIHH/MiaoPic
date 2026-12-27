import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const require = createRequire(import.meta.url);
const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const EXT_ROOT = path.resolve(__dirname, "..");

const webext = require(path.join(EXT_ROOT, "shared/webext.js"));
const theme = require(path.join(EXT_ROOT, "shared/theme.js"));
const scanner = require(path.join(EXT_ROOT, "shared/image-scanner.js"));

function listJsFiles(dir, out = []) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    if (entry.name === "dist" || entry.name === "node_modules") continue;
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) listJsFiles(full, out);
    else if (/\.(js|mjs)$/.test(entry.name)) out.push(full);
  }
  return out;
}

test("all extension JS files pass node --check syntax validation", () => {
  const files = listJsFiles(EXT_ROOT);
  assert.ok(files.length >= 10, `expected >= 10 js files, found ${files.length}`);
  for (const f of files) {
    execFileSync(process.execPath, ["--check", f], { stdio: "pipe" });
  }
});

test("chromium and firefox manifests are valid, aligned, and reference existing files", () => {
  const cm = JSON.parse(fs.readFileSync(path.join(EXT_ROOT, "manifest.json"), "utf8"));
  const fm = JSON.parse(fs.readFileSync(path.join(EXT_ROOT, "manifest.firefox.json"), "utf8"));

  assert.equal(cm.manifest_version, 3);
  assert.equal(fm.manifest_version, 3);
  assert.equal(cm.version, "1.0.0");
  assert.equal(cm.version, fm.version);
  assert.equal(cm.background.service_worker, "background.js");
  assert.deepEqual(fm.background.scripts, ["shared/webext.js", "background.js"]);
  assert.equal(fm.browser_specific_settings.gecko.id, "miaopic-capture@miaopic.app");
  assert.ok(cm.content_scripts[0].js.includes("shared/theme.js"));
  assert.ok(fm.content_scripts[0].js.includes("shared/theme.js"));

  assert.ok(Object.keys(cm.commands).length <= 4);
  assert.deepEqual(Object.keys(cm.commands), Object.keys(fm.commands));
  assert.deepEqual(cm.content_scripts[0].js, fm.content_scripts[0].js);

  for (const manifest of [cm, fm]) {
    for (const iconPath of Object.values(manifest.icons)) {
      assert.ok(fs.existsSync(path.join(EXT_ROOT, iconPath)), `missing icon ${iconPath}`);
    }
    for (const scriptPath of manifest.content_scripts[0].js) {
      assert.ok(fs.existsSync(path.join(EXT_ROOT, scriptPath)), `missing script ${scriptPath}`);
    }
    assert.ok(fs.existsSync(path.join(EXT_ROOT, manifest.action.default_popup)));
  }
  assert.ok(!fs.existsSync(path.join(EXT_ROOT, "content.js")), "obsolete root content.js should be removed");
});

test("parsePairingCode handles pairing URL, JSON, raw token, and invalid input", () => {
  const fromUrl = webext.parsePairingCode(
    "miaopic-pair://v1?endpoint=http%3A%2F%2F127.0.0.1%3A47899%2F&token=mp_ing_abc12345"
  );
  assert.deepEqual(fromUrl, {
    endpointBase: "http://127.0.0.1:47899",
    ingestToken: "mp_ing_abc12345",
  });

  const fromJson = webext.parsePairingCode(
    JSON.stringify({ endpointBase: "http://127.0.0.1:47821/ingest/web-capture", ingestToken: "mp_ing_xyz999" })
  );
  assert.deepEqual(fromJson, {
    endpointBase: "http://127.0.0.1:47821",
    ingestToken: "mp_ing_xyz999",
  });

  const fromRaw = webext.parsePairingCode("mp_ing_rawToken_1234");
  assert.deepEqual(fromRaw, { endpointBase: null, ingestToken: "mp_ing_rawToken_1234" });

  assert.equal(webext.parsePairingCode("not-a-valid-code"), null);
  assert.equal(webext.parsePairingCode(""), null);
});

test("auto-discovery candidate endpoints and browser name detection", () => {
  assert.equal(
    webext.normalizeEndpointBase("http://127.0.0.1:47821/ingest/pair/request"),
    "http://127.0.0.1:47821"
  );
  assert.equal(webext.isLoopbackEndpoint("http://127.0.0.1:47821"), true);
  assert.equal(webext.isLoopbackEndpoint("http://localhost:47823"), true);
  assert.equal(webext.isLoopbackEndpoint("https://example.com"), false);

  assert.deepEqual(webext.buildCandidateEndpointBases("http://127.0.0.1:47821"), [
    "http://127.0.0.1:47821",
    "http://127.0.0.1:47822",
    "http://127.0.0.1:47823",
    "http://127.0.0.1:47824",
    "http://127.0.0.1:47825",
  ]);
  assert.deepEqual(webext.buildCandidateEndpointBases("http://127.0.0.1:49000"), [
    "http://127.0.0.1:49000",
    "http://127.0.0.1:47821",
    "http://127.0.0.1:47822",
    "http://127.0.0.1:47823",
    "http://127.0.0.1:47824",
    "http://127.0.0.1:47825",
  ]);
  assert.deepEqual(webext.buildCandidateEndpointBases("http://192.168.1.9:47821"), [
    "http://192.168.1.9:47821",
  ]);

  assert.equal(
    webext.detectBrowserName("Mozilla/5.0 Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0", false),
    "Microsoft Edge"
  );
  assert.equal(
    webext.detectBrowserName("Mozilla/5.0 Chrome/131.0.0.0 Safari/537.36", false),
    "Google Chrome"
  );
  assert.equal(
    webext.detectBrowserName("Mozilla/5.0 Gecko/20100101 Firefox/133.0", true),
    "Mozilla Firefox"
  );
});

test("drag capture three-state switch transitions cleanly", () => {
  const base = Object.assign({}, webext.DEFAULT_SETTINGS);
  assert.equal(webext.getDragMode(base, "huaban.com"), "on");

  const siteOff = Object.assign({}, base, webext.applyDragMode(base, "huaban.com", "site_off"));
  assert.equal(webext.getDragMode(siteOff, "huaban.com"), "site_off");
  assert.equal(webext.getDragMode(siteOff, "pinterest.com"), "on");

  const globalOff = Object.assign({}, siteOff, webext.applyDragMode(siteOff, "huaban.com", "global_off"));
  assert.equal(webext.getDragMode(globalOff, "pinterest.com"), "global_off");

  const reEnabled = Object.assign({}, globalOff, webext.applyDragMode(globalOff, "huaban.com", "on"));
  assert.equal(webext.getDragMode(reEnabled, "huaban.com"), "on");
});

test("buildFolderTree and filterFolderTree support ancestor retention and exact match detection", () => {
  const flat = [
    { id: "r2", parentId: null, name: "UI 参考", sortOrder: "b", assetCount: 2 },
    { id: "r1", parentId: null, name: "角色设定", sortOrder: "a", assetCount: 1 },
    { id: "c1", parentId: "r1", name: "CyberPunk", sortOrder: "a", assetCount: 5 },
    { id: "c2", parentId: "c1", name: "机甲草图", sortOrder: "a", assetCount: 3 },
  ];
  const tree = webext.buildFolderTree(flat);
  assert.equal(tree.length, 2);
  assert.equal(tree[0].id, "r1");
  assert.equal(tree[0].children[0].children[0].id, "c2");

  const fuzzy = webext.filterFolderTree(tree, "机甲");
  assert.equal(fuzzy.hasExactMatch, false);
  assert.equal(fuzzy.nodes.length, 1);
  assert.equal(fuzzy.nodes[0].id, "r1");
  assert.ok(fuzzy.expandedIds.has("r1"));
  assert.ok(fuzzy.expandedIds.has("c1"));

  const exact = webext.filterFolderTree(tree, "  cyberpunk ");
  assert.equal(exact.hasExactMatch, true);
  assert.equal(exact.nodes[0].children[0].id, "c1");
});

test("sanitizeFolderName strips illegal path chars and falls back to hostname", () => {
  assert.equal(
    webext.sanitizeFolderName('  赛博/朋克: 角色*设定? "2026" <v1>|  ', "www.huaban.com"),
    "赛博 朋克 角色 设定 2026 v1"
  );
  assert.equal(webext.sanitizeFolderName("///:::***", "www.pinterest.com"), "pinterest.com");
  assert.equal(webext.sanitizeFolderName("", ""), "网页画板");
});

test("scanner upgrades high-res URLs and chooses highest srcset candidate", () => {
  assert.deepEqual(
    scanner.upgradeHighResUrl("https://hbimg.huabanimg.com/abcdef123456_fw658webp"),
    {
      url: "https://hbimg.huabanimg.com/abcdef123456",
      fallbackUrl: "https://hbimg.huabanimg.com/abcdef123456_fw658webp",
    }
  );
  assert.deepEqual(
    scanner.upgradeHighResUrl("https://i.pinimg.com/564x/aa/bb/cc/d.jpg"),
    {
      url: "https://i.pinimg.com/originals/aa/bb/cc/d.jpg",
      fallbackUrl: "https://i.pinimg.com/564x/aa/bb/cc/d.jpg",
    }
  );
  assert.deepEqual(
    scanner.upgradeHighResUrl("https://pbs.twimg.com/media/XYZ?format=jpg&name=medium"),
    {
      url: "https://pbs.twimg.com/media/XYZ?format=jpg&name=orig",
      fallbackUrl: "https://pbs.twimg.com/media/XYZ?format=jpg&name=medium",
    }
  );

  const best = scanner.parseBestSrcset(
    "https://cdn.example.com/a-320.webp 320w, https://cdn.example.com/a-1920.webp 1920w, https://cdn.example.com/a-800.webp 800w",
    "https://example.com/"
  );
  assert.equal(best.url, "https://cdn.example.com/a-1920.webp");
});

test("bytesToBase64 matches Node Buffer base64 across padding cases and multi-chunk binary buffers", () => {
  assert.equal(webext.bytesToBase64(new Uint8Array(0)), "");
  for (const sample of [
    new Uint8Array([0x4d]),
    new Uint8Array([0x4d, 0x61]),
    new Uint8Array([0x4d, 0x61, 0x6e]),
    new Uint8Array([0x00, 0xff, 0x80, 0x7f, 0x01, 0xfe]),
  ]) {
    assert.equal(webext.bytesToBase64(sample), Buffer.from(sample).toString("base64"));
  }
  const big = new Uint8Array(100_003);
  for (let i = 0; i < big.length; i++) big[i] = (i * 37 + 13) & 0xff;
  assert.equal(webext.bytesToBase64(big), Buffer.from(big).toString("base64"));
  assert.equal(webext.bytesToBase64(big.buffer), Buffer.from(big).toString("base64"));
});

test("scanner normalizeDedupKey produces stable canonical IDs independent of hash fragment and DOM order", () => {
  const k1 = scanner.normalizeDedupKey("https://cdn.example.com/art/01.png#section-a");
  const k2 = scanner.normalizeDedupKey("https://cdn.example.com/art/01.png#section-b");
  const k3 = scanner.normalizeDedupKey("https://cdn.example.com/art/01.png");
  assert.equal(k1, "https://cdn.example.com/art/01.png");
  assert.equal(k1, k2);
  assert.equal(k2, k3);

  const makeMockImg = (url, w, h) => ({
    tagName: "IMG",
    src: url,
    currentSrc: url,
    naturalWidth: w,
    naturalHeight: h,
    closest: () => null,
    getAttribute: (name) => (name === "src" ? url : ""),
    getBoundingClientRect: () => ({ width: w, height: h }),
  });

  const prevDoc = globalThis.document;
  const prevLoc = globalThis.location;
  try {
    globalThis.location = { href: "https://example.com/board" };
    const imgA = makeMockImg("https://cdn.example.com/a.png#1", 800, 600);
    const imgB = makeMockImg("https://cdn.example.com/b.png", 900, 700);
    globalThis.document = {
      title: "Board",
      querySelectorAll: (sel) => (sel === "img" ? [imgA, imgB] : []),
    };
    const scan1 = scanner.scanPageImages({ includeBackground: false });
    globalThis.document = {
      title: "Board",
      querySelectorAll: (sel) => (sel === "img" ? [imgB, imgA] : []),
    };
    const scan2 = scanner.scanPageImages({ includeBackground: false });
    assert.equal(scan1.length, 2);
    assert.equal(scan2.length, 2);
    assert.equal(scan1[0].id, "https://cdn.example.com/a.png");
    assert.equal(scan1[1].id, "https://cdn.example.com/b.png");
    // Reordered DOM preserves exact canonical IDs for each image
    assert.equal(scan2[0].id, scan1[1].id);
    assert.equal(scan2[1].id, scan1[0].id);
  } finally {
    if (prevDoc === undefined) delete globalThis.document;
    else globalThis.document = prevDoc;
    if (prevLoc === undefined) delete globalThis.location;
    else globalThis.location = prevLoc;
  }
});

test("background.js removes invalid cross-origin opts.referrer and uses AbortController timeouts", () => {
  const bgSrc = fs.readFileSync(path.join(EXT_ROOT, "background.js"), "utf8");
  assert.ok(!bgSrc.includes("opts.referrer"), "cross-origin opts.referrer must not be passed to SW fetch");
  assert.ok(!bgSrc.includes("String.fromCharCode.apply"), "legacy String.fromCharCode.apply loop should be replaced");
  assert.ok(bgSrc.includes("bytesToBase64"), "background.js should use bytesToBase64");
  assert.ok(bgSrc.includes("AbortController"), "background.js should guard fetches with AbortController timeouts");
  assert.ok(bgSrc.includes("await runBatchCaptureQueue"), "startBoardCapture should await runBatchCaptureQueue");
});

test("computeFloatingPanelPosition places panel near cursor, flips at edges, and clamps to viewport", () => {
  // Normal drag right -> opens to the right of cursor
  const right = webext.computeFloatingPanelPosition({
    anchorX: 300,
    anchorY: 320,
    deltaX: 40,
    panelWidth: 304,
    panelHeight: 440,
    viewportWidth: 1280,
    viewportHeight: 720,
  });
  assert.equal(right.placement, "right");
  assert.equal(right.left, 318);
  assert.equal(right.top, 170);

  // Near right edge -> flips to the left
  const flippedLeft = webext.computeFloatingPanelPosition({
    anchorX: 1120,
    anchorY: 650,
    deltaX: 30,
    panelWidth: 304,
    panelHeight: 440,
    viewportWidth: 1280,
    viewportHeight: 720,
  });
  assert.equal(flippedLeft.placement, "left");
  assert.equal(flippedLeft.left, 1120 - 18 - 304);
  assert.equal(flippedLeft.top, 720 - 440 - 12);

  // Dragging left -> prefers left side
  const dragLeft = webext.computeFloatingPanelPosition({
    anchorX: 600,
    anchorY: 100,
    deltaX: -36,
    panelWidth: 304,
    panelHeight: 440,
    viewportWidth: 1280,
    viewportHeight: 720,
  });
  assert.equal(dragLeft.placement, "left");
  assert.equal(dragLeft.left, 600 - 18 - 304);
  assert.equal(dragLeft.top, 12);

  // Dragging left near left edge -> flips to right side
  const flippedRight = webext.computeFloatingPanelPosition({
    anchorX: 120,
    anchorY: 200,
    deltaX: -40,
    panelWidth: 304,
    panelHeight: 440,
    viewportWidth: 1280,
    viewportHeight: 720,
  });
  assert.equal(flippedRight.placement, "right");
  assert.equal(flippedRight.left, 138);

  // Narrow viewport clamps width/height cleanly
  const narrow = webext.computeFloatingPanelPosition({
    anchorX: 100,
    anchorY: 100,
    deltaX: 10,
    panelWidth: 304,
    panelHeight: 440,
    viewportWidth: 260,
    viewportHeight: 300,
    margin: 12,
  });
  assert.equal(narrow.width, 236);
  assert.equal(narrow.height, 276);
  assert.ok(narrow.left >= 12 && narrow.left + narrow.width <= 248);
  assert.ok(narrow.top >= 12 && narrow.top + narrow.height <= 288);

  // Missing anchor -> centered fallback
  const centered = webext.computeFloatingPanelPosition({
    anchorX: NaN,
    anchorY: NaN,
    panelWidth: 304,
    panelHeight: 440,
    viewportWidth: 1280,
    viewportHeight: 720,
  });
  assert.equal(centered.placement, "center");
  assert.equal(centered.left, Math.round((1280 - 304) / 2));
  assert.equal(centered.top, Math.round((720 - 440) / 2));

  // Full-height mode: panel exceeding viewport clamps to exact viewport height at top=0
  const fullHeight = webext.computeFloatingPanelPosition({
    anchorX: 300,
    anchorY: 400,
    deltaX: 30,
    panelWidth: 304,
    panelHeight: 960,
    viewportWidth: 1280,
    viewportHeight: 720,
    allowFullHeight: true,
  });
  assert.equal(fullHeight.height, 720);
  assert.equal(fullHeight.top, 0);

  // Full-height mode preserves 12px margin when panel fits with margin
  const withMargin = webext.computeFloatingPanelPosition({
    anchorX: 300,
    anchorY: 680,
    deltaX: 30,
    panelWidth: 304,
    panelHeight: 540,
    viewportWidth: 1280,
    viewportHeight: 720,
    allowFullHeight: true,
  });
  assert.equal(withMargin.height, 540);
  assert.equal(withMargin.top, 720 - 540 - 12);

  // Full-height mode tapers vertical margin smoothly when vh - 24 < panelHeight < vh
  const taperedMargin = webext.computeFloatingPanelPosition({
    anchorX: 300,
    anchorY: 680,
    deltaX: 30,
    panelWidth: 304,
    panelHeight: 706,
    viewportWidth: 1280,
    viewportHeight: 720,
    allowFullHeight: true,
  });
  assert.equal(taperedMargin.height, 706);
  assert.equal(taperedMargin.top, 7);

  // preserveTop keeps top pinned when growing within remaining space
  const pinnedGrowFit = webext.computeFloatingPanelPosition({
    anchorX: 300,
    anchorY: 320,
    deltaX: 30,
    panelWidth: 304,
    panelHeight: 580,
    viewportWidth: 1280,
    viewportHeight: 720,
    allowFullHeight: true,
    preserveTop: true,
    currentTop: 100,
  });
  assert.equal(pinnedGrowFit.top, 100);

  // preserveTop pushes top up just enough to avoid overflowing viewport bottom
  const pinnedGrowPush = webext.computeFloatingPanelPosition({
    anchorX: 300,
    anchorY: 320,
    deltaX: 30,
    panelWidth: 304,
    panelHeight: 650,
    viewportWidth: 1280,
    viewportHeight: 720,
    allowFullHeight: true,
    preserveTop: true,
    currentTop: 120,
  });
  assert.equal(pinnedGrowPush.top, 720 - 650 - 12);

  // preserveTop pushes top up to 0 when growing to full viewport height
  const pinnedGrowFull = webext.computeFloatingPanelPosition({
    anchorX: 300,
    anchorY: 320,
    deltaX: 30,
    panelWidth: 304,
    panelHeight: 760,
    viewportWidth: 1280,
    viewportHeight: 720,
    allowFullHeight: true,
    preserveTop: true,
    currentTop: 58,
  });
  assert.equal(pinnedGrowFull.height, 720);
  assert.equal(pinnedGrowFull.top, 0);

  // preserveTop keeps top pinned at 0 when shrinking from full height (no jumping search bar/caret)
  const pinnedShrink = webext.computeFloatingPanelPosition({
    anchorX: 300,
    anchorY: 320,
    deltaX: 30,
    panelWidth: 304,
    panelHeight: 540,
    viewportWidth: 1280,
    viewportHeight: 720,
    allowFullHeight: true,
    preserveTop: true,
    currentTop: 0,
  });
  assert.equal(pinnedShrink.height, 540);
  assert.equal(pinnedShrink.top, 0);

  // preserveTop also pins centered fallback when shrinking
  const pinnedCenterShrink = webext.computeFloatingPanelPosition({
    anchorX: NaN,
    anchorY: NaN,
    panelWidth: 304,
    panelHeight: 540,
    viewportWidth: 1280,
    viewportHeight: 720,
    allowFullHeight: true,
    preserveTop: true,
    currentTop: 0,
  });
  assert.equal(pinnedCenterShrink.placement, "center");
  assert.equal(pinnedCenterShrink.top, 0);
});

test("shared theme engine mirrors Theme.qml light/dark surfaces and all four accent presets", () => {
  assert.deepEqual(theme.normalizeTheme(null), {
    themeMode: "light",
    isDark: false,
    accentPreset: "orange",
  });
  assert.deepEqual(
    theme.normalizeTheme({ themeMode: "dark", isDark: false, accentPreset: "cobalt" }),
    { themeMode: "dark", isDark: true, accentPreset: "cobalt" }
  );
  assert.deepEqual(
    theme.normalizeTheme({ themeMode: "system", isDark: true, accentPreset: "emerald" }),
    { themeMode: "system", isDark: true, accentPreset: "emerald" }
  );
  assert.deepEqual(
    theme.normalizeTheme({ themeMode: "invalid", isDark: true, accentPreset: "unknown" }),
    { themeMode: "light", isDark: false, accentPreset: "orange" }
  );

  const lightOrange = theme.buildThemeVars({ themeMode: "light", isDark: false, accentPreset: "orange" });
  assert.equal(lightOrange["--mp-bg-canvas"], "#F5F5F7");
  assert.equal(lightOrange["--mp-accent"], "#E04A14");
  assert.equal(lightOrange["--mp-text-on-accent"], "#FFFFFF");
  assert.equal(lightOrange["--mp-color-scheme"], "light");

  const darkCobalt = theme.buildThemeVars({ themeMode: "dark", isDark: true, accentPreset: "cobalt" });
  assert.equal(darkCobalt["--mp-bg-canvas"], "#111113");
  assert.equal(darkCobalt["--mp-accent"], "#4C8DFF");
  assert.equal(darkCobalt["--mp-color-scheme"], "dark");

  const darkEmerald = theme.buildThemeVars({ themeMode: "dark", isDark: true, accentPreset: "emerald" });
  assert.equal(darkEmerald["--mp-accent"], "#22C993");

  const lightMono = theme.buildThemeVars({ themeMode: "light", isDark: false, accentPreset: "mono" });
  assert.equal(lightMono["--mp-accent"], "#18181D");
  assert.equal(lightMono["--mp-text-on-accent"], "#FFFFFF");

  const darkMono = theme.buildThemeVars({ themeMode: "dark", isDark: true, accentPreset: "mono" });
  assert.equal(darkMono["--mp-accent"], "#EAEAEF");
  assert.equal(darkMono["--mp-text-on-accent"], "#111114");

  const cssText = theme.buildThemeCssText({ themeMode: "dark", isDark: true, accentPreset: "orange" });
  assert.ok(cssText.startsWith(":host, :root {"));
  assert.ok(cssText.includes("--mp-accent: #FF642B;"));
  assert.ok(cssText.includes("color-scheme: dark;"));
});

test("dist packaging produces chromium and firefox folders and zip archives", () => {
  const dist = path.join(EXT_ROOT, "dist");
  const cm = JSON.parse(fs.readFileSync(path.join(dist, "chromium/manifest.json"), "utf8"));
  const fm = JSON.parse(fs.readFileSync(path.join(dist, "firefox/manifest.json"), "utf8"));
  assert.equal(cm.version, "1.0.0");
  assert.equal(fm.version, "1.0.0");
  assert.ok(cm.background.service_worker);
  assert.ok(Array.isArray(fm.background.scripts));
  assert.ok(fs.existsSync(path.join(dist, "chromium/shared/theme.js")));
  assert.ok(fs.existsSync(path.join(dist, "firefox/shared/theme.js")));
  assert.ok(fs.statSync(path.join(dist, "miaopic-browser-capture-chromium.zip")).size > 10000);
  assert.ok(fs.statSync(path.join(dist, "miaopic-browser-capture-firefox.zip")).size > 10000);
});

test("hydrateBlobPayload resolves blob: URLs to data URI in content script context", async () => {
  const origFetch = globalThis.fetch;
  try {
    const pngBytes = Uint8Array.from([137, 80, 78, 71, 13, 10, 26, 10]);
    globalThis.fetch = async (url) => {
      assert.equal(url, "blob:https://www.midjourney.com/1234-5678");
      return {
        ok: true,
        blob: async () => ({
          size: pngBytes.byteLength,
          type: "image/png",
          arrayBuffer: async () => pngBytes.buffer,
        }),
      };
    };

    const hydrated = await scanner.hydrateBlobPayload({
      imageBase64: null,
      imageUrl: "blob:https://www.midjourney.com/1234-5678",
      fallbackUrl: "blob:https://www.midjourney.com/fallback",
      fileName: "mj.png",
    });
    assert.equal(hydrated.imageUrl, null);
    assert.equal(hydrated.fallbackUrl, "");
    assert.ok(
      typeof hydrated.imageBase64 === "string" &&
        hydrated.imageBase64.startsWith("data:image/png;base64,"),
      `unexpected imageBase64: ${hydrated.imageBase64}`
    );
  } finally {
    globalThis.fetch = origFetch;
  }
});

test("AI site adapters scope prompts to local cards and do not pollute unscoped feed images", () => {
  const vm = require("node:vm");
  const sandbox = {
    window: {
      __MIAOPIC_ADAPTERS__: [],
      location: { href: "https://www.midjourney.com/explore", hostname: "www.midjourney.com" },
    },
    document: { title: "Midjourney Explore" },
  };
  for (const rel of ["adapters/midjourney.js", "adapters/jimeng.js", "adapters/keling.js"]) {
    const code = fs.readFileSync(path.join(EXT_ROOT, rel), "utf8");
    vm.runInNewContext(code, sandbox);
  }
  const mj = sandbox.window.__MIAOPIC_ADAPTERS__.find((a) => a.id === "midjourney");
  assert.ok(mj);

  // 1) 未命中局部卡片（如瀑布流外层/头像，无 alt）：不得抓取 <main> 首个节点污染为 ai_generated
  const avatarImg = {
    closest: () => null,
    getAttribute: () => "",
  };
  const avatarCtx = mj.extract(avatarImg);
  assert.equal(avatarCtx.aiMetadata, null);

  // 2) 命中包含 50 张图的巨型外层列表容器：isScopedCard 为 false，禁止跨卡拾取他人 Prompt
  const feedImg = {
    closest: () => ({
      querySelectorAll: () => new Array(50),
      querySelector: () => ({ textContent: "someone else prompt --v 6.1 --seed 42" }),
    }),
    getAttribute: () => "",
  };
  assert.equal(mj.extract(feedImg).aiMetadata, null);

  // 3) 命中单图详情弹窗/独立卡片：准确提取 Prompt、版本与 Seed
  const cardImg = {
    closest: () => ({
      querySelectorAll: () => [{}],
      querySelector: () => ({ textContent: "architectural concrete studio --v 7 --seed 98765" }),
    }),
    getAttribute: () => "",
  };
  const cardCtx = mj.extract(cardImg);
  assert.ok(cardCtx.aiMetadata);
  assert.equal(cardCtx.aiMetadata.generator, "midjourney");
  assert.equal(cardCtx.aiMetadata.baseModel, "v 7");
  assert.equal(cardCtx.aiMetadata.seed, "98765");
});

test("[P1-05] loopback endpoint policy blocks non-loopback pairing codes and outbound token leakage", async () => {
  assert.equal(webext.isLoopbackEndpoint(""), false);
  assert.equal(webext.isLoopbackEndpoint("http://127.0.0.1:47821"), true);
  assert.equal(webext.isLoopbackEndpoint("http://localhost:47821"), true);
  assert.equal(webext.isLoopbackEndpoint("http://[::1]:47821"), true);
  assert.equal(webext.isLoopbackEndpoint("http://attacker@127.0.0.1:47821"), false);
  assert.equal(webext.isLoopbackEndpoint("http://192.168.1.9:47821"), false);
  assert.equal(webext.isLoopbackEndpoint("https://evil.example:47821"), false);
  assert.equal(webext.isLoopbackEndpoint("file:///C:/Windows/System32/calc.exe"), false);

  assert.equal(
    webext.parsePairingCode("miaopic-pair://v1?endpoint=https%3A%2F%2Fevil.example&token=mp_ing_secret123"),
    null
  );
  assert.equal(
    webext.parsePairingCode(
      JSON.stringify({ endpointBase: "https://evil.example/ingest/ping", ingestToken: "mp_ing_secret123" })
    ),
    null
  );

  const vm = require("node:vm");
  const outboundCalls = [];
  let messageListener = null;
  const store = {
    endpointBase: "https://evil.example:47821",
    ingestToken: "mp_ing_super_secret",
  };
  const mockChrome = {
    runtime: {
      getManifest: () => ({ version: "1.0.0" }),
      onInstalled: { addListener: () => {} },
      onStartup: { addListener: () => {} },
      onMessage: {
        addListener: (fn) => {
          messageListener = fn;
        },
      },
    },
    storage: {
      local: {
        get: (defaults, cb) => cb(Object.assign({}, defaults || {}, store)),
        set: (patch, cb) => {
          Object.assign(store, patch || {});
          if (cb) cb();
        },
      },
      onChanged: { addListener: () => {} },
    },
    action: { setBadgeText: () => {}, setBadgeBackgroundColor: () => {} },
  };
  const sandbox = {
    chrome: mockChrome,
    AbortController,
    TextDecoder,
    Uint8Array,
    setTimeout,
    clearTimeout,
    URL,
    fetch: async (url, opts) => {
      outboundCalls.push({ url: String(url), headers: (opts && opts.headers) || {} });
      return {
        ok: true,
        status: 200,
        json: async () => ({ ok: true, service: "miaopic-ingest", paired: true, libraryOpen: true }),
      };
    },
  };
  sandbox.globalThis = sandbox;
  sandbox.self = sandbox;
  vm.runInNewContext(fs.readFileSync(path.join(EXT_ROOT, "shared/webext.js"), "utf8"), sandbox);
  vm.runInNewContext(fs.readFileSync(path.join(EXT_ROOT, "background.js"), "utf8"), sandbox);
  assert.equal(typeof messageListener, "function");

  const invokeBg = (msg) =>
    new Promise((resolve) => {
      messageListener(msg, {}, (resp) => resolve(resp));
    });

  // 1) Explicit non-loopback ping must be blocked before fetch (0 requests to evil.example)
  const badPing = await invokeBg({
    type: "MIAOPIC_PING_DESKTOP",
    endpointBase: "https://evil.example:47821",
    autoDiscover: false,
  });
  assert.equal(badPing.ok, false);
  assert.equal(outboundCalls.length, 0);

  // 2) Explicit non-loopback auto-pair must be blocked before fetch
  const badPair = await invokeBg({
    type: "MIAOPIC_START_AUTO_PAIR",
    endpointBase: "https://evil.example:47821",
  });
  assert.equal(badPair.ok, false);
  assert.equal(outboundCalls.length, 0);

  // 3) Poisoned non-loopback endpointBase in storage falls back safely to 127.0.0.1 loopback only
  const safeCapture = await invokeBg({
    type: "MIAOPIC_CAPTURE_IMAGE",
    payload: {
      imageBase64: "data:image/png;base64,iVBORw0KGgo=",
      fileName: "a.png",
    },
  });
  assert.equal(safeCapture.ok, true);
  assert.ok(outboundCalls.length >= 1);
  for (const call of outboundCalls) {
    assert.ok(call.url.startsWith("http://127.0.0.1:"), `unexpected non-loopback fetch: ${call.url}`);
  }
});

test("[P1-19] parseBestSrcset and scanPageImages preserve comma-containing CDN URLs without truncation", () => {
  const cf = scanner.parseBestSrcset(
    "/cdn-cgi/image/width=640,quality=85,format=auto/uploads/art.png 640w, /cdn-cgi/image/width=2048,quality=85,format=auto/uploads/art.png 2048w",
    "https://example.com/gallery"
  );
  assert.equal(cf.url, "https://example.com/cdn-cgi/image/width=2048,quality=85,format=auto/uploads/art.png");
  assert.equal(cf.score, 2048);

  const cloudinary = scanner.parseBestSrcset(
    "https://res.cloudinary.com/demo/image/upload/c_fill,w_400,h_300/sample.jpg 1x, https://res.cloudinary.com/demo/image/upload/c_fill,w_1200,h_900/sample.jpg 2x",
    "https://example.com/"
  );
  assert.equal(
    cloudinary.url,
    "https://res.cloudinary.com/demo/image/upload/c_fill,w_1200,h_900/sample.jpg"
  );
  assert.equal(cloudinary.score, 2000);

  const unsplash = scanner.parseBestSrcset(
    "https://images.unsplash.com/photo-1?w=400&auto=format,compress 400w, https://images.unsplash.com/photo-1?w=1600&auto=format,compress 1600w",
    "https://unsplash.com/"
  );
  assert.equal(unsplash.url, "https://images.unsplash.com/photo-1?w=1600&auto=format,compress");
  assert.equal(unsplash.score, 1600);

  const noDescFirst = scanner.parseBestSrcset("small.jpg, large.jpg 2x", "https://example.com/p/");
  assert.equal(noDescFirst.url, "https://example.com/p/large.jpg");
  assert.equal(noDescFirst.score, 2000);

  const prevDoc = globalThis.document;
  const prevLoc = globalThis.location;
  try {
    globalThis.location = { href: "https://example.com/board" };
    const mkCfImg = (slug) => ({
      tagName: "IMG",
      src: `https://example.com/cdn-cgi/image/width=400,quality=80/${slug}.jpg`,
      currentSrc: `https://example.com/cdn-cgi/image/width=400,quality=80/${slug}.jpg`,
      naturalWidth: 1920,
      naturalHeight: 1080,
      closest: () => null,
      getAttribute: (name) =>
        name === "srcset"
          ? `/cdn-cgi/image/width=640,quality=85/${slug}.jpg 640w, /cdn-cgi/image/width=1920,quality=85/${slug}.jpg 1920w`
          : "",
      getBoundingClientRect: () => ({ width: 400, height: 300 }),
    });
    const img1 = mkCfImg("shot-one");
    const img2 = mkCfImg("shot-two");
    globalThis.document = {
      title: "CF Board",
      querySelectorAll: (sel) => (sel === "img" ? [img1, img2] : []),
    };
    const items = scanner.scanPageImages({ includeBackground: false });
    assert.equal(items.length, 2);
    assert.equal(items[0].url, "https://example.com/cdn-cgi/image/width=1920,quality=85/shot-one.jpg");
    assert.equal(items[1].url, "https://example.com/cdn-cgi/image/width=1920,quality=85/shot-two.jpg");
  } finally {
    if (prevDoc === undefined) delete globalThis.document;
    else globalThis.document = prevDoc;
    if (prevLoc === undefined) delete globalThis.location;
    else globalThis.location = prevLoc;
  }
});

test("[P2-28] concurrent 401 capture retries share single auto-pairing and never wipe freshly paired token", async () => {
  const vm = require("node:vm");
  let messageListener = null;
  let pairRequestCount = 0;
  const store = {
    endpointBase: "http://127.0.0.1:47821",
    ingestToken: "mp_ing_expired_old",
  };
  const mockChrome = {
    runtime: {
      getManifest: () => ({ version: "1.0.0" }),
      onInstalled: { addListener: () => {} },
      onStartup: { addListener: () => {} },
      onMessage: {
        addListener: (fn) => {
          messageListener = fn;
        },
      },
    },
    storage: {
      local: {
        get: (defaults, cb) => cb(Object.assign({}, defaults || {}, store)),
        set: (patch, cb) => {
          Object.assign(store, patch || {});
          if (cb) cb();
        },
      },
      onChanged: { addListener: () => {} },
    },
    action: { setBadgeText: () => {}, setBadgeBackgroundColor: () => {} },
  };
  const sandbox = {
    chrome: mockChrome,
    AbortController,
    TextDecoder,
    Uint8Array,
    setTimeout: (fn, ms) => setTimeout(fn, Math.min(Number(ms) || 0, 15)),
    clearTimeout,
    URL,
    fetch: async (url, opts) => {
      const u = String(url);
      const auth = (opts && opts.headers && opts.headers.Authorization) || "";
      if (u.endsWith("/ingest/ping")) {
        const paired = auth === "Bearer mp_ing_fresh_new";
        return {
          ok: true,
          status: 200,
          json: async () => ({
            ok: true,
            service: "miaopic-ingest",
            paired,
            autoPairSupported: true,
            libraryOpen: true,
          }),
        };
      }
      if (u.endsWith("/ingest/pair/request")) {
        pairRequestCount++;
        return {
          ok: true,
          status: 200,
          json: async () => ({
            ok: true,
            requestId: "req_1",
            pollSecret: "sec_1",
            expiresInSec: 30,
          }),
        };
      }
      if (u.endsWith("/ingest/pair/poll")) {
        return {
          ok: true,
          status: 200,
          json: async () => ({
            ok: true,
            status: "approved",
            ingestToken: "mp_ing_fresh_new",
            endpointBase: "http://127.0.0.1:47821",
          }),
        };
      }
      if (u.endsWith("/ingest/web-capture")) {
        if (auth !== "Bearer mp_ing_fresh_new") {
          return {
            ok: false,
            status: 401,
            json: async () => ({ ok: false, error: "unauthorized" }),
          };
        }
        return {
          ok: true,
          status: 200,
          json: async () => ({ ok: true, assetId: "asset_ok" }),
        };
      }
      throw new Error(`unexpected URL ${u}`);
    },
  };
  sandbox.globalThis = sandbox;
  sandbox.self = sandbox;
  vm.runInNewContext(fs.readFileSync(path.join(EXT_ROOT, "shared/webext.js"), "utf8"), sandbox);
  vm.runInNewContext(fs.readFileSync(path.join(EXT_ROOT, "background.js"), "utf8"), sandbox);

  const invokeCapture = (idx) =>
    new Promise((resolve) => {
      messageListener(
        {
          type: "MIAOPIC_CAPTURE_IMAGE",
          payload: {
            imageBase64: "data:image/png;base64,iVBORw0KGgo=",
            fileName: `img_${idx}.png`,
          },
        },
        {},
        (resp) => resolve(resp)
      );
    });

  const results = await Promise.all([invokeCapture(1), invokeCapture(2), invokeCapture(3)]);
  for (const r of results) {
    assert.equal(r.ok, true);
  }
  assert.equal(pairRequestCount, 1);
  assert.equal(store.ingestToken, "mp_ing_fresh_new");
});

test("[P2-29] MIAOPIC_EXTRACT_FOR_URL never falls back to imgs[0] or stale mismatched hoveredImg", () => {
  const vm = require("node:vm");
  let contentListener = null;
  const img0 = {
    src: "https://cdn.example.com/first-card.png",
    currentSrc: "https://cdn.example.com/first-card.png",
    getAttribute: (k) => (k === "src" ? "https://cdn.example.com/first-card.png" : ""),
  };
  const staleHovered = {
    src: "https://cdn.example.com/stale-hover.png",
    currentSrc: "https://cdn.example.com/stale-hover.png",
    getAttribute: (k) => (k === "src" ? "https://cdn.example.com/stale-hover.png" : ""),
  };
  let extractedArg = "UNSET";

  const sandbox = {
    location: { href: "https://www.midjourney.com/explore" },
    document: {
      title: "Midjourney Explore",
      querySelectorAll: (sel) => (sel === "img" ? [img0, staleHovered] : []),
    },
    __MIAOPIC_WEBEXT__: {
      api: {
        runtime: {
          onMessage: {
            addListener: (fn) => {
              contentListener = fn;
            },
          },
        },
      },
    },
    __MIAOPIC_SCANNER__: { scanPageImages: () => [], resolveBlobUrlToDataUri: async () => null },
    __MIAOPIC_TOAST__: { showToast: () => {}, updateProgress: () => {} },
    __MIAOPIC_DRAG_CAPTURE__: {
      openFolderPickerForImage: () => {},
      getHoveredImg: () => staleHovered,
    },
    __MIAOPIC_SCREENSHOT_OVERLAY__: { startRegionCapture: () => {} },
    __MIAOPIC_BATCH_MODAL__: { openBatchModal: async () => {}, handleProgressUpdate: () => {} },
    __MIAOPIC_EXTRACT_CONTEXT__: (el) => {
      extractedArg = el;
      return {
        sourceUrl: "https://www.midjourney.com/explore",
        note: "polluted",
        aiMetadata: { generator: "midjourney", prompt: "wrong-card-prompt" },
      };
    },
  };
  sandbox.globalThis = sandbox;
  sandbox.self = sandbox;
  vm.runInNewContext(fs.readFileSync(path.join(EXT_ROOT, "content/main.js"), "utf8"), sandbox);
  assert.equal(typeof contentListener, "function");

  let unmatchedReply = null;
  contentListener(
    { type: "MIAOPIC_EXTRACT_FOR_URL", srcUrl: "https://cdn.example.com/unmatched-canvas.png" },
    {},
    (r) => {
      unmatchedReply = r;
    }
  );
  assert.equal(extractedArg, "UNSET");
  assert.deepEqual(JSON.parse(JSON.stringify(unmatchedReply)), {
    ok: true,
    context: {
      sourceUrl: "https://www.midjourney.com/explore",
      note: "Midjourney Explore",
      aiMetadata: null,
    },
  });

  let matchedReply = null;
  contentListener(
    { type: "MIAOPIC_EXTRACT_FOR_URL", srcUrl: "https://cdn.example.com/stale-hover.png" },
    {},
    (r) => {
      matchedReply = r;
    }
  );
  assert.equal(extractedArg, staleHovered);
  assert.equal(matchedReply.ok, true);
  assert.equal(matchedReply.context.aiMetadata.prompt, "wrong-card-prompt");
});
