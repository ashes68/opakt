// Adaptive layout & reduced-effects ("素面") verification in real WebView2.
// Usage:
//   node tools/p0b-adaptive-smoke.mjs <port> <outDir> <responsive|lite>
//
// responsive mode: normal GPU startup; verifies 390x844 / 360x800 mobile layouts,
//   768x1024 tablet and 820x540 minimum window have no horizontal overflow, 3-col
//   mobile table, 2x2 state grid and content-first card order; saves screenshots.
// lite mode: app started with --disable-gpu; verifies auto-entry into data-effects="lite",
//   backdrop-filter removal, opaque panels, hidden grain/lumen pseudo-elements,
//   manual override roundtrip and core extract interactions under software rendering.

import { writeFileSync, mkdirSync } from "node:fs";

const port = Number(process.argv[2] ?? "9224");
const outDir = process.argv[3] ?? ".";
const mode = process.argv[4] ?? "responsive";
mkdirSync(outDir, { recursive: true });

const base = `http://127.0.0.1:${port}`;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function findTarget() {
  for (let i = 0; i < 90; i += 1) {
    try {
      const list = await (await fetch(`${base}/json/list`)).json();
      const t = list.find((x) => x.type === "page" && (x.url.includes("tauri.localhost") || x.url.includes("localhost:1420")));
      if (t) return t;
    } catch {}
    await sleep(250);
  }
  throw new Error(`no page target on ${port}`);
}

const target = await findTarget();
const ws = new WebSocket(target.webSocketDebuggerUrl);
await new Promise((res, rej) => {
  ws.addEventListener("open", res, { once: true });
  ws.addEventListener("error", () => rej(new Error("CDP connect failed")), { once: true });
});

let nextId = 1;
const pending = new Map();
const cdpErrors = [];
ws.addEventListener("message", (event) => {
  const m = JSON.parse(String(event.data));
  if (typeof m.id === "number" && pending.has(m.id)) {
    const p = pending.get(m.id);
    pending.delete(m.id);
    if (m.error) p.reject(new Error(`CDP ${m.error.code}: ${m.error.message}`));
    else p.resolve(m.result);
  } else if (m.method === "Runtime.exceptionThrown") {
    cdpErrors.push(m.params);
  }
});

function send(method, params = {}) {
  const id = nextId++;
  return new Promise((resolve, reject) => {
    pending.set(id, { resolve, reject });
    ws.send(JSON.stringify({ id, method, params }));
  });
}

async function evaluate(expression) {
  const r = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
  if (r.exceptionDetails) throw new Error(`eval failed: ${JSON.stringify(r.exceptionDetails)}`);
  return r.result?.value;
}

async function waitFor(expr, label, timeoutMs = 8000) {
  const deadline = Date.now() + timeoutMs;
  let last;
  while (Date.now() < deadline) {
    try {
      last = await evaluate(expr);
      if (last) return last;
    } catch {}
    await sleep(80);
  }
  throw new Error(`timeout waiting for ${label}; last=${JSON.stringify(last)}`);
}

async function shot(name) {
  await sleep(360);
  const r = await send("Page.captureScreenshot", { format: "png" });
  writeFileSync(`${outDir}/${name}.png`, Buffer.from(r.data, "base64"));
}

async function cleanReload() {
  await evaluate(`(() => {
    try { localStorage.removeItem("opakt-ui-theme"); localStorage.removeItem("opakt-effects-mode"); localStorage.removeItem("opakt-theme-mode"); } catch {}
    return true;
  })()`);
  await send("Page.reload", { ignoreCache: true });
  await waitFor(`document.readyState === "complete" && document.getElementById("api-version")?.textContent?.includes("p0c-v1")`, "app ready after reload");
  await sleep(250);
}

const MOCK_SOURCE = `(() => {
  if (window.__adaptMock) return true;
  const originalFetch = window.fetch.bind(window);
  const m = { pendingExtract: null, eventHandlerId: Array.from(window.__TAURI_INTERNALS__.callbacks.keys())[0] };
  window.__adaptMock = m;
  const header = {
    format: "PAKT-1", formatVersion: 1, suiteId: 1, suiteName: "XChaCha20-Poly1305 + Argon2id",
    flagsRaw: 2, plaintext: true, signed: false, fec: false, fileSize: 13471, totalBricks: 2,
    generation: 0, keySlotCount: 0, maxDecoderMemKib: 1024, maxFrameRaw: 65536, usedMirror: false,
  };
  const paths = [
    ["src", "directory", 2, 0],
    ["src/crypto/aead_stream.rs", "file", 1, 18432],
    ["src/crypto/key_slot.rs", "file", 1, 12680],
    ["src/format/brick.rs", "file", 1, 24310],
    ["src/format/manifest.rs", "file", 1, 15902],
    ["src/format/superblock.rs", "file", 1, 11264],
    ["src/fec/reed_solomon.rs", "file", 1, 20144],
    ["src/io/atomic_writer.rs", "file", 1, 9340],
    ["src/io/positional_reader.rs", "file", 1, 14870],
    ["docs/格式规范与错误码.md", "file", 1, 29108],
    ["Cargo.toml", "file", 1, 2148],
    ["README.md", "file", 1, 9612],
  ];
  const opened = {
    operationId: "op-000101", header, namePolicy: 1, namePolicyLabel: "portable",
    entries: paths.map(([p, k, c, s], i) => ({
      index: i, path: p, kind: k, kindCode: c, size: s, mode: c === 2 ? "0755" : "0644", modeRaw: 420,
      mtimeUnixMs: 1767000000000 - i * 3600000 * 7, hasContentHash: c === 1,
    })),
  };
  const respond = (ok, val) => Promise.resolve(new Response(JSON.stringify(val), {
    status: 200, headers: { "Content-Type": "application/json", "Tauri-Response": ok ? "ok" : "error" },
  }));
  window.fetch = (input, init) => {
    const url = typeof input === "string" ? input : input.url;
    if (!url.includes("ipc.localhost")) return originalFetch(input, init);
    const cmd = decodeURIComponent(url.split("?")[0].replace(/\\/+$/, "").split("/").pop());
    let args = {};
    try { args = typeof init?.body === "string" && init.body ? JSON.parse(init.body) : {}; } catch {}
    if (cmd === "opakt_pick_archive") return respond(true, { selectionId: "sel-adapt-000001", displayName: "pakt-engine-sources.pakt", sizeBytes: 285472 });
    if (cmd === "opakt_probe_archive") return respond(true, { operationId: "op-000101", header, requiresPassword: false });
    if (cmd === "opakt_open_archive") return respond(true, opened);
    if (cmd === "opakt_pick_destination") return respond(true, { destinationId: "dest-adapt-000001", displayName: "移动端验收目录" });
    if (cmd === "opakt_extract_archive") return new Promise((resolve) => { m.pendingExtract = (ok, val) => resolve(respond(ok, val)); });
    if (cmd === "opakt_cancel_operation") return respond(true, true);
    if (cmd === "opakt_pick_pack_files") return respond(true, [
      { sourceId: "src-m1", displayName: "design-specification-2026-final-draft.md", kind: "file", sizeBytes: 48210 },
      { sourceId: "src-m2", displayName: "pakt-engine", kind: "directory", sizeBytes: 328400 }
    ]);
    if (cmd === "opakt_pick_pack_folder") return respond(true, null);
    if (cmd === "opakt_pick_pack_output") return respond(true, { outputId: "out-m1", displayName: "资料归档备份.pakt", folderName: "下载" });
    if (cmd === "opakt_pack_archive") return new Promise((resolve) => { m.pendingPack = (ok, val) => resolve(respond(ok, val)); });
    if (cmd === "opakt_set_theme") return respond(true, null);
    return respond(true, null);
  };
  m.emit = (payload) => {
    const cb = window.__TAURI_INTERNALS__.callbacks.get(m.eventHandlerId);
    cb({ event: "opakt-operation", id: 1, payload });
  };
  return true;
})()`;

async function installMockAndOpen() {
  await evaluate(MOCK_SOURCE);
  await evaluate(`document.querySelector("#pick-btn").click()`);
  await waitFor(`document.getElementById("entry-rows")?.children.length === 12`, "archive list rendered");
}

const checks = [];
function check(name, cond, detail) {
  checks.push({ name, ok: Boolean(cond), detail });
}

async function setViewport(width, height, mobile, dpr = 1) {
  await send("Emulation.setDeviceMetricsOverride", {
    width,
    height,
    deviceScaleFactor: dpr,
    mobile: Boolean(mobile),
    screenWidth: width,
    screenHeight: height,
  });
  await send("Emulation.setTouchEmulationEnabled", {
    enabled: Boolean(mobile),
    maxTouchPoints: mobile ? 5 : 1,
  });
}

const layoutSnapshotExpr = `(() => {
  const cs = (sel, pseudo) => { const el = document.querySelector(sel); return el ? getComputedStyle(el, pseudo ?? null) : null; };
  const rect = (sel) => { const el = document.querySelector(sel); if (!el) return null; const r = el.getBoundingClientRect(); return { top: Math.round(r.top), left: Math.round(r.left), width: Math.round(r.width), height: Math.round(r.height) }; };
  const panelStyle = cs(".panel");
  const btnAfter = cs(".btn", "::after");
  const btnBefore = cs(".btn", "::before");
  return {
    innerWidth: window.innerWidth,
    innerHeight: window.innerHeight,
    docScrollWidth: document.documentElement.scrollWidth,
    workspaceScrollWidth: document.querySelector(".workspace")?.scrollWidth ?? 0,
    workspaceClientWidth: document.querySelector(".workspace")?.clientWidth ?? 0,
    effects: document.documentElement.dataset.effects,
    theme: document.documentElement.dataset.theme,
    backdropFilter: panelStyle?.backdropFilter ?? null,
    webkitBackdropFilter: panelStyle?.webkitBackdropFilter ?? null,
    panelBg: panelStyle?.backgroundColor ?? null,
    grainDisplay: cs("body", "::before")?.display ?? null,
    btnBeforeDisplay: btnBefore?.display ?? null,
    btnAfterDisplay: btnAfter?.display ?? null,
    selRect: rect("#selection-card"),
    contentRect: document.querySelector(".content")?.getBoundingClientRect().top ?? null,
    capsRect: rect("#capabilities-card"),
    s1: rect("#state-structure"),
    s2: rect("#state-member"),
    s3: rect("#state-verify"),
    colVisible: [1,2,3,4,5,6,7].map((n) => {
      const el = document.querySelector(".entry-table th:nth-child(" + n + ")");
      return el ? getComputedStyle(el).display !== "none" : false;
    }),
    tableScrollWidth: document.querySelector(".table-wrap")?.scrollWidth ?? 0,
    tableClientWidth: document.querySelector(".table-wrap")?.clientWidth ?? 0,
    searchFontSize: parseFloat(getComputedStyle(document.getElementById("search-input")).fontSize),
    passwordFontSize: document.getElementById("password-block")?.classList.contains("hidden") ? null : parseFloat(getComputedStyle(document.getElementById("password-input")).fontSize),
    versionBadge: (() => {
      const el = document.querySelector(".version-badge");
      if (!el) return null;
      const r = el.getBoundingClientRect();
      return { width: r.width, height: r.height, left: r.left, right: r.right, top: r.top, bottom: r.bottom, whiteSpace: getComputedStyle(el).whiteSpace };
    })(),
    brandIconOverlap: (() => {
      const a = document.querySelector(".brand")?.getBoundingClientRect();
      const b = document.querySelector(".topbar-icons")?.getBoundingClientRect();
      if (!a || !b) return null;
      return !(a.right <= b.left || b.right <= a.left || a.bottom <= b.top || b.bottom <= a.top);
    })(),
    topbarBtnWidths: [
      document.getElementById("pack-open-btn")?.getBoundingClientRect().width ?? 0,
      document.getElementById("pick-btn")?.getBoundingClientRect().width ?? 0,
    ],
  };
})()`;

const checkTopbarNoSqueeze = (tag, snap) => {
  const b = snap.versionBadge;
  check(`${tag}.versionBadgeSingleLineNotSqueezed`, Boolean(b) && b.whiteSpace === "nowrap" && b.height <= 22 && b.height >= 14 && b.width >= 36, b);
  check(`${tag}.brandDoesNotOverlapIcons`, snap.brandIconOverlap === false, { overlap: snap.brandIconOverlap });
};

await send("Runtime.enable");
await send("Page.enable");
// Pin simulated OS color scheme to light for deterministic responsive layout snapshots.
await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: "light" }] });

const result = { mode, ok: false, checkedAt: new Date().toISOString(), failures: [], snapshots: {} };

if (mode === "responsive") {
  await cleanReload();
  const initialEffects = await evaluate(`document.documentElement.dataset.effects`);
  result.initialAutoEffects = initialEffects;

  // 1) Mobile 390x844
  await setViewport(390, 844, true, 2);
  await cleanReload();
  await installMockAndOpen();
  const m390 = await evaluate(layoutSnapshotExpr);
  result.snapshots.m390 = m390;
  check("m390.noPageHorizontalOverflow", m390.docScrollWidth <= m390.innerWidth, { doc: m390.docScrollWidth, win: m390.innerWidth });
  check("m390.noWorkspaceHorizontalOverflow", m390.workspaceScrollWidth <= m390.workspaceClientWidth + 1, { sw: m390.workspaceScrollWidth, cw: m390.workspaceClientWidth });
  check("m390.contentFirstOrder", m390.selRect.top < m390.contentRect && m390.contentRect < m390.capsRect.top, { sel: m390.selRect.top, content: m390.contentRect, caps: m390.capsRect.top });
  check("m390.stateGrid2x2", m390.s2.left > m390.s1.left && m390.s3.top > m390.s1.top && Math.abs(m390.s3.left - m390.s1.left) <= 2, { s1: m390.s1, s2: m390.s2, s3: m390.s3 });
  check("m390.table3ColumnsOnly", JSON.stringify(m390.colVisible) === JSON.stringify([true, true, false, true, false, false, false]), m390.colVisible);
  check("m390.tableNoHorizontalScroll", m390.tableScrollWidth <= m390.tableClientWidth + 1, { sw: m390.tableScrollWidth, cw: m390.tableClientWidth });
  check("m390.searchInputFont16", m390.searchFontSize >= 16, m390.searchFontSize);
  check("m390.touchNoHoverLumen", m390.btnBeforeDisplay === "none" && m390.btnAfterDisplay === "none", { before: m390.btnBeforeDisplay, after: m390.btnAfterDisplay });
  check("m390.touchNoBackdropBlur", m390.backdropFilter === "none", m390.backdropFilter);
  checkTopbarNoSqueeze("m390", m390);
  check("m390.topbarButtonsEqualWidth", Math.abs(m390.topbarBtnWidths[0] - m390.topbarBtnWidths[1]) <= 1, m390.topbarBtnWidths);

  // Select 3 files on mobile via click and show progress
  await evaluate(`(() => {
    const boxes = Array.from(document.querySelectorAll('#entry-rows input[type="checkbox"]')).filter(b => !b.disabled);
    boxes[0].click(); boxes[1].click(); boxes[3].click();
    document.getElementById("extract-selected-btn").click();
    return true;
  })()`);
  await waitFor(`Boolean(window.__adaptMock.pendingExtract)`, "mobile extract pending");
  await evaluate(`window.__adaptMock.emit({ operationId: "op-000301", kind: "extract", phase: null, completedBricks: 0, totalBricks: null, processedBytes: 0, totalBytes: null })`);
  await evaluate(`window.__adaptMock.emit({ operationId: "op-000301", kind: "extract", phase: "streamFile", completedBricks: 0, totalBricks: null, processedBytes: 24880, totalBytes: 54152 })`);
  await waitFor(`document.getElementById("progress-detail")?.textContent.includes("24")`, "mobile progress text");
  const cancelRect = await evaluate(`(() => { const r = document.getElementById("cancel-operation-btn").getBoundingClientRect(); return { top: r.top, bottom: r.bottom, vh: window.innerHeight, pos: getComputedStyle(document.getElementById("progress-panel")).position }; })()`);
  check("m390.cancelButtonAlwaysVisibleInViewport", cancelRect.pos === "fixed" && cancelRect.top >= 0 && cancelRect.bottom <= cancelRect.vh, cancelRect);
  await shot("ui-m02-mobile-390-progress");

  // Reset for clean top view with list + 2x2 states
  await evaluate(`window.__adaptMock.pendingExtract(false, { error: { code: "CANCELLED", paktCode: null, paktName: null, message: "操作已取消。" }, report: { extracted: [{ path: "src/crypto/aead_stream.rs", kind: "file", bytes: 18432 }], warnings: [] } }); true`);
  await sleep(200);
  await evaluate(`document.querySelector(".workspace").scrollTop = 0; true`);
  await shot("ui-m01-mobile-390-list");

  // 1b) Mobile 390 pack modal: responsive grid, 16px inputs, no horizontal overflow, pack progress & report
  await evaluate(`document.getElementById("pack-open-btn").click(); true`);
  await waitFor(`document.getElementById("pack-modal")?.classList.contains("hidden") === false`, "mobile pack modal open");
  await evaluate(`document.getElementById("pack-add-files-btn").click(); true`);
  await waitFor(`document.querySelectorAll("#pack-source-list .pack-source-item").length === 2`, "mobile sources added");
  await evaluate(`document.getElementById("pack-pick-output-btn").click(); true`);
  await waitFor(`document.getElementById("pack-output-label").textContent.includes("资料归档备份.pakt")`, "mobile output chosen");
  await evaluate(`document.getElementById("pack-encrypt-password").click(); true`);
  const packModal390 = await evaluate(`(() => {
    const r = document.querySelector(".modal-card").getBoundingClientRect();
    return {
      left: r.left, right: r.right, top: r.top, bottom: r.bottom, vh: window.innerHeight, iw: window.innerWidth,
      docScrollWidth: document.documentElement.scrollWidth,
      inputFont: parseFloat(getComputedStyle(document.getElementById("pack-password-input")).fontSize),
      passwordRowVisible: !document.getElementById("pack-password-row").classList.contains("hidden"),
    };
  })()`);
  check("m390.packModalFitsViewport", packModal390.left >= 0 && packModal390.right <= packModal390.iw + 1 && packModal390.top >= 0 && packModal390.bottom <= packModal390.vh + 1, packModal390);
  check("m390.packModalNoPageOverflow", packModal390.docScrollWidth <= packModal390.iw, packModal390);
  check("m390.packInputFont16", packModal390.inputFont >= 16 && packModal390.passwordRowVisible, packModal390);
  const packFooterSticky = await evaluate(`(() => {
    const card = document.querySelector(".modal-card");
    const btn = document.getElementById("pack-start-btn");
    const atTop = () => { const r = btn.getBoundingClientRect(); return r.top >= 0 && r.bottom <= window.innerHeight; };
    card.scrollTop = 0;
    const okTop = atTop();
    card.scrollTop = Math.floor(card.scrollHeight / 2);
    const okMid = atTop();
    return { okTop, okMid, pos: getComputedStyle(document.querySelector(".modal-actions")).position };
  })()`);
  check("m390.packModalFooterStickyInViewport", packFooterSticky.pos === "sticky" && packFooterSticky.okTop && packFooterSticky.okMid, packFooterSticky);
  await evaluate(`document.querySelector(".modal-card").scrollTop = 0; true`);
  await shot("ui-m08-mobile-390-pack-modal");

  await evaluate(`(() => {
    document.getElementById("pack-password-input").value = "mobile-pass";
    document.getElementById("pack-password-confirm").value = "mobile-pass";
    document.getElementById("pack-start-btn").click();
    return true;
  })()`);
  await waitFor(`Boolean(window.__adaptMock.pendingPack)`, "mobile pack pending");
  await evaluate(`window.__adaptMock.emit({ operationId: "op-pack-m390", kind: "pack", phase: null, completedBricks: 0, totalBricks: null, processedBytes: 0, totalBytes: null })`);
  await evaluate(`window.__adaptMock.emit({ operationId: "op-pack-m390", kind: "pack", phase: "pack", completedBricks: 1, totalBricks: null, processedBytes: 188314, totalBytes: 376610 })`);
  await waitFor(`document.getElementById("progress-detail")?.textContent.includes("183") || document.getElementById("progress-detail")?.textContent.includes("184")`, "mobile pack progress text");
  const packCancelRect = await evaluate(`(() => { const r = document.getElementById("cancel-operation-btn").getBoundingClientRect(); return { top: r.top, bottom: r.bottom, vh: window.innerHeight, pos: getComputedStyle(document.getElementById("progress-panel")).position }; })()`);
  check("m390.packCancelVisibleInViewport", packCancelRect.pos === "fixed" && packCancelRect.top >= 0 && packCancelRect.bottom <= packCancelRect.vh, packCancelRect);
  await evaluate(`window.__adaptMock.pendingPack(true, {
    operationId: "op-pack-m390", selectionId: "sel-packed-m390", outputName: "资料归档备份.pakt",
    archiveBytes: 120000, logicalInputBytes: 376610, entryCount: 2, dataBricks: 3, totalBricks: 3,
    plaintext: false, fec: false, codecLabel: "paktlz", dictionaryBytes: 0, dictAutoFallback: null, merkleRootHex: "aa11bb22"
  }); true`);
  await waitFor(`document.getElementById("pack-badge")?.textContent === "打包完成"`, "mobile pack success report");
  const m390PackReport = await evaluate(`({ doc: document.documentElement.scrollWidth, iw: window.innerWidth, badge: document.getElementById("pack-badge").textContent, body: document.getElementById("pack-body").textContent })`);
  check("m390.packReportNoOverflow", m390PackReport.doc <= m390PackReport.iw && m390PackReport.body.includes("口令加密"), m390PackReport);

  // 2) Mobile 360x800 narrow
  await setViewport(360, 800, true, 2);
  await cleanReload();
  await installMockAndOpen();
  await evaluate(`document.querySelector(".workspace").scrollTop = 0; true`);
  const m360 = await evaluate(layoutSnapshotExpr);
  result.snapshots.m360 = m360;
  check("m360.noPageHorizontalOverflow", m360.docScrollWidth <= m360.innerWidth, { doc: m360.docScrollWidth, win: m360.innerWidth });
  check("m360.tableNoHorizontalScroll", m360.tableScrollWidth <= m360.tableClientWidth + 1, { sw: m360.tableScrollWidth, cw: m360.tableClientWidth });
  checkTopbarNoSqueeze("m360", m360);
  check("m360.topbarButtonsEqualWidth", Math.abs(m360.topbarBtnWidths[0] - m360.topbarBtnWidths[1]) <= 1, m360.topbarBtnWidths);
  await shot("ui-m03-mobile-360-list");
  await evaluate(`document.getElementById("close-btn").click()`);
  await sleep(150);
  await evaluate(`document.querySelector(".workspace").scrollTop = 0; true`);
  await shot("ui-m04-mobile-360-empty");

  // 2b) Extra-small Android 320x680: badge must never wrap into vertical characters
  await setViewport(320, 680, true, 2);
  await cleanReload();
  await installMockAndOpen();
  await evaluate(`document.querySelector(".workspace").scrollTop = 0; true`);
  const m320 = await evaluate(layoutSnapshotExpr);
  result.snapshots.m320 = m320;
  check("m320.noPageHorizontalOverflow", m320.docScrollWidth <= m320.innerWidth, { doc: m320.docScrollWidth, win: m320.innerWidth });
  checkTopbarNoSqueeze("m320", m320);
  check("m320.topbarButtonsEqualWidth", Math.abs(m320.topbarBtnWidths[0] - m320.topbarBtnWidths[1]) <= 1, m320.topbarBtnWidths);

  // 3) Tablet 768x1024 (desktop two-col compact branch)
  await setViewport(768, 1024, false, 1);
  await cleanReload();
  await installMockAndOpen();
  const t768 = await evaluate(layoutSnapshotExpr);
  result.snapshots.t768 = t768;
  check("t768.noPageHorizontalOverflow", t768.docScrollWidth <= t768.innerWidth, { doc: t768.docScrollWidth, win: t768.innerWidth });
  check("t768.tableFitsOrScrollsOnlyInsideWrap", t768.workspaceScrollWidth <= t768.workspaceClientWidth + 1, { sw: t768.workspaceScrollWidth, cw: t768.workspaceClientWidth });
  check("t768.sidebarNarrow248", Math.abs(t768.selRect.width - 248) <= 2, t768.selRect.width);
  check("t768.standardBackdropBlurWorks", t768.backdropFilter.includes("blur(14px)"), t768.backdropFilter);
  check("t768.fiveColumnsAndNoTableHScroll", JSON.stringify(t768.colVisible) === JSON.stringify([true, true, true, true, false, true, false]) && t768.tableScrollWidth <= t768.tableClientWidth + 1, { cols: t768.colVisible, sw: t768.tableScrollWidth, cw: t768.tableClientWidth });
  await shot("ui-m05-tablet-768");

  // 4) Minimum desktop 820x540
  await setViewport(820, 540, false, 1);
  await cleanReload();
  await installMockAndOpen();
  const d820 = await evaluate(layoutSnapshotExpr);
  result.snapshots.d820 = d820;
  check("d820.noWorkspaceHorizontalOverflow", d820.workspaceScrollWidth <= d820.workspaceClientWidth + 1, { sw: d820.workspaceScrollWidth, cw: d820.workspaceClientWidth });
  check("d820.sidebarNarrow248Track", d820.selRect.width >= 230 && d820.selRect.width <= 250, d820.selRect.width);

  await send("Emulation.clearDeviceMetricsOverride");
  await send("Emulation.setTouchEmulationEnabled", { enabled: false });
} else if (mode === "lite") {
  await cleanReload();
  // Gather hard evidence of actual GL renderer under software rendering
  result.glEvidence = await evaluate(`(() => {
    const c = document.createElement("canvas"); c.width = 1; c.height = 1;
    const gl = c.getContext("webgl2") || c.getContext("webgl");
    if (!gl) return { available: false, renderer: null, unmasked: null };
    let unmasked = null;
    try { const ext = gl.getExtension("WEBGL_debug_renderer_info"); if (ext) unmasked = String(gl.getParameter(ext.UNMASKED_RENDERER_WEBGL)); } catch (e) {}
    const r = String(gl.getParameter(gl.RENDERER));
    try { gl.getExtension("WEBGL_lose_context")?.loseContext(); } catch {}
    return { available: true, renderer: r, unmasked };
  })()`);
  await evaluate(`localStorage.setItem("opakt-theme-mode", "light"); document.documentElement.dataset.theme = "light"; true`);
  const s0 = await evaluate(layoutSnapshotExpr);
  result.snapshots.liteAuto = s0;
  check("lite.autoEntered", s0.effects === "lite", s0.effects);
  check("lite.backdropFilterOff", s0.backdropFilter === "none", s0.backdropFilter);
  check("lite.opaquePanel", s0.panelBg === "rgb(248, 246, 241)", s0.panelBg);
  check("lite.grainOff", s0.grainDisplay === "none", s0.grainDisplay);
  check("lite.lumenPseudoOff", s0.btnBeforeDisplay === "none" && s0.btnAfterDisplay === "none", { before: s0.btnBeforeDisplay, after: s0.btnAfterDisplay });

  await shot("ui-m06-lite-empty");

  // Manual override: lite -> full -> lite, and persistence
  await evaluate(`document.getElementById("effects-toggle").click(); true`);
  await sleep(100);
  const manualFull = await evaluate(`({ effects: document.documentElement.dataset.effects, label: document.getElementById("effects-toggle").dataset.effective, panelBg: getComputedStyle(document.querySelector(".panel")).backgroundColor, saved: localStorage.getItem("opakt-effects-mode") })`);
  check("manual.switchToFull", manualFull.effects === "full" && manualFull.label === "full" && manualFull.saved === "full", manualFull);
  check("manual.translucentPanelRestored", manualFull.panelBg.startsWith("rgba("), manualFull.panelBg);

  await evaluate(`document.getElementById("effects-toggle").click(); true`);
  await sleep(100);
  const manualLite = await evaluate(`({ effects: document.documentElement.dataset.effects, label: document.getElementById("effects-toggle").dataset.effective, saved: localStorage.getItem("opakt-effects-mode") })`);
  check("manual.switchBackToLite", manualLite.effects === "lite" && manualLite.label === "lite" && manualLite.saved === "lite", manualLite);

  // Core extraction interaction in software-rendered lite mode
  await installMockAndOpen();
  await evaluate(`(() => {
    const boxes = Array.from(document.querySelectorAll('#entry-rows input[type="checkbox"]')).filter(b => !b.disabled);
    boxes[0].click(); boxes[1].click();
    document.getElementById("extract-selected-btn").click();
    return true;
  })()`);
  await waitFor(`Boolean(window.__adaptMock.pendingExtract)`, "lite extract pending");
  await evaluate(`window.__adaptMock.emit({ operationId: "op-000401", kind: "extract", phase: null, completedBricks: 0, totalBricks: null, processedBytes: 0, totalBytes: null })`);
  await evaluate(`window.__adaptMock.emit({ operationId: "op-000401", kind: "extract", phase: "streamFile", completedBricks: 0, totalBricks: null, processedBytes: 12000, totalBytes: 31112 })`);
  await waitFor(`document.getElementById("progress-panel")?.classList.contains("hidden") === false`, "lite progress visible");
  await shot("ui-m07-lite-list-progress");

  await evaluate(`document.getElementById("cancel-operation-btn").click(); true`);
  await waitFor(`window.__adaptMock && document.getElementById("cancel-operation-btn").textContent === "正在取消…"`, "lite cancel button state");
  await evaluate(`window.__adaptMock.pendingExtract(false, { error: { code: "CANCELLED", paktCode: null, paktName: null, message: "操作已取消。" }, report: { extracted: [{ path: "src", kind: "directory", bytes: 0 }, { path: "src/crypto/aead_stream.rs", kind: "file", bytes: 18432 }], warnings: [] } }); true`);
  await waitFor(`document.getElementById("extract-badge")?.textContent === "已取消（保留部分结果）"`, "lite cancelled report");
  check("lite.cancelFlowWorksInSoftwareRender", (await evaluate(`document.getElementById("error-banner").classList.contains("hidden")`)) === true, "error banner should stay hidden on cancel");

  // Software-rendered lite pack modal: opaque surface, no animation, no overflow
  await evaluate(`document.getElementById("pack-open-btn").click(); document.getElementById("pack-add-files-btn").click(); true`);
  await waitFor(`document.querySelectorAll("#pack-source-list .pack-source-item").length === 2`, "lite pack sources");
  const liteModal = await evaluate(`(() => {
    const card = document.querySelector(".modal-card");
    const cs = getComputedStyle(card);
    const r = card.getBoundingClientRect();
    return { bg: cs.backgroundColor, anim: cs.animationName, shadow: cs.boxShadow, left: r.left, right: r.right, iw: window.innerWidth, doc: document.documentElement.scrollWidth };
  })()`);
  check("lite.packModalOpaqueAndStill", liteModal.bg === "rgb(248, 246, 241)" && (liteModal.anim === "none" || liteModal.anim === "all") && (liteModal.shadow === "none" || liteModal.shadow === ""), liteModal);
  check("lite.packModalNoOverflow", liteModal.left >= 0 && liteModal.right <= liteModal.iw + 1 && liteModal.doc <= liteModal.iw, liteModal);
  await shot("ui-m09-lite-pack-modal");
} else {
  throw new Error(`unknown mode ${mode}`);
}

check("noRuntimeExceptions", cdpErrors.length === 0, cdpErrors.length);
result.failures = checks.filter((c) => !c.ok);
result.ok = result.failures.length === 0;
result.checkCount = checks.length;
console.log(JSON.stringify(result, null, 2));
ws.close();
process.exit(result.ok ? 0 : 1);