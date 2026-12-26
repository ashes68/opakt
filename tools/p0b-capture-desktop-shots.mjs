// Desktop screenshot capture for the current Opakt UI (clean, natural copy + three-mode theme).
// Uses a mocked IPC transport so it can hold mid-extraction progress frames deterministically.

import { writeFileSync, mkdirSync } from "node:fs";

const port = Number(process.argv[2] ?? "9227");
const outDir = process.argv[3] ?? "docs/screenshots";
mkdirSync(outDir, { recursive: true });

const base = `http://127.0.0.1:${port}`;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

let target;
for (let i = 0; i < 90; i += 1) {
  try {
    const list = await (await fetch(`${base}/json/list`)).json();
    target = list.find((t) => t.type === "page" && t.url.includes("tauri.localhost"));
    if (target) break;
  } catch {}
  await sleep(250);
}
if (!target) throw new Error(`no WebView2 page target on ${port}`);

const ws = new WebSocket(target.webSocketDebuggerUrl);
await new Promise((res, rej) => {
  ws.addEventListener("open", res, { once: true });
  ws.addEventListener("error", () => rej(new Error("CDP connect failed")), { once: true });
});

let nextId = 1;
const pending = new Map();
ws.addEventListener("message", (event) => {
  const m = JSON.parse(String(event.data));
  if (typeof m.id === "number" && pending.has(m.id)) {
    const p = pending.get(m.id);
    pending.delete(m.id);
    if (m.error) p.reject(new Error(m.error.message));
    else p.resolve(m.result);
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
  if (r.exceptionDetails) throw new Error(JSON.stringify(r.exceptionDetails));
  return r.result?.value;
}

async function waitFor(expr, label, timeoutMs = 8000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      if (await evaluate(expr)) return;
    } catch {}
    await sleep(60);
  }
  throw new Error(`timeout waiting for ${label}`);
}

async function setViewport(width, height) {
  await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 2, mobile: false });
}

async function setTheme(mode) {
  await evaluate(`localStorage.setItem("opakt-theme-mode", ${JSON.stringify(mode)}); true`);
  await send("Page.reload", { ignoreCache: true });
  await waitFor(`document.readyState === "complete" && document.getElementById("api-version")?.textContent?.includes("p0c-v1")`, "reload");
  await evaluate(MOCK_SOURCE);
  await sleep(200);
}

async function openArchive() {
  await evaluate(`document.getElementById("pick-btn").click()`);
  await waitFor(`document.getElementById("entry-rows")?.children.length === 12`, "12 rows");
  await sleep(150);
}

async function shot(name) {
  await sleep(420);
  const r = await send("Page.captureScreenshot", { format: "png" });
  writeFileSync(`${outDir}/${name}.png`, Buffer.from(r.data, "base64"));
}

const MOCK_SOURCE = `(() => {
  if (window.__shotMock) return true;
  const originalFetch = window.fetch.bind(window);
  const m = { pendingExtract: null, progressCalls: [], eventHandlerId: Array.from(window.__TAURI_INTERNALS__.callbacks.keys())[0] };
  window.__shotMock = m;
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
    if (cmd === "opakt_pick_archive") return respond(true, { selectionId: "sel-shot-000001", displayName: "pakt-engine-sources.pakt", sizeBytes: 285472 });
    if (cmd === "opakt_probe_archive") return respond(true, { operationId: "op-000101", header, requiresPassword: false });
    if (cmd === "opakt_open_archive") return respond(true, opened);
    if (cmd === "opakt_verify_archive") return respond(true, {
      operationId: "op-000102", entriesVerified: 11,
      merkleRootHex: "b7f2c91d04e83a6c51b9e074d2f68a3c9e1b5d7082af4c63e90d12b83a47f5e6",
      usedMirror: false, namePolicy: 1, namePolicyLabel: "portable",
      signatureFingerprintHex: null, signatureTrust: "untrusted", externalRootChecked: false,
    });
    if (cmd === "opakt_pick_destination") return respond(true, { destinationId: "dest-shot-000001", displayName: "导出目标" });
    if (cmd === "opakt_extract_archive") {
      return new Promise((resolve) => { m.pendingExtract = (ok, val) => resolve(respond(ok, val)); });
    }
    if (cmd === "opakt_cancel_operation") return respond(true, true);
    if (cmd === "opakt_set_theme") return respond(true, null);
    return respond(true, null);
  };
  m.emit = (payload) => {
    const cb = window.__TAURI_INTERNALS__.callbacks.get(m.eventHandlerId);
    cb({ event: "opakt-operation", id: 1, payload });
  };
  return true;
})()`;

await send("Runtime.enable");
await send("Page.enable");
await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: "light" }] });

// 1. Light empty state at default 960x640 (system mode)
await setTheme("system");
await shot("ui-01-empty-light");

// 2. Light archive list with selection and verify badge
await openArchive();
await evaluate(`(() => {
  const boxes = Array.from(document.querySelectorAll('#entry-rows input[type="checkbox"]'));
  boxes[1]?.click();
  boxes[2]?.click();
  return true;
})()`);
await shot("ui-02-list-light");

// 3. Light extraction progress at ~64%
await evaluate(`document.getElementById("extract-all-btn").click(); true`);
await waitFor(`window.__shotMock && typeof window.__shotMock.pendingExtract === "function"`, "extract started");
await sleep(120);
await evaluate(`window.__shotMock.emit({
  operationId: "op-000301", kind: "extract", phase: null,
  completedBricks: 0, totalBricks: null, processedBytes: 0, totalBytes: null
}); true`);
for (const [processedBytes, delayMs] of [
  [15000, 150], [23000, 140], [25000, 180], [26500, 420], [42000, 180],
  [56000, 160], [58000, 450], [79000, 200], [101000, 170], [126000, 220],
]) {
  await sleep(delayMs);
  await evaluate(`window.__shotMock.emit({
    operationId: "op-000301", kind: "extract", phase: "streamFile",
    completedBricks: 1, totalBricks: 2,
    processedBytes: ${processedBytes}, totalBytes: 195336
  }); true`);
}
await shot("ui-03-progress-light");
// Resolve cleanly as cancelled so state resets without error banner.
await evaluate(`window.__shotMock.pendingExtract(false, {
  error: { code: "CANCELLED", paktCode: null, paktName: null, message: "操作已取消。" },
  report: { extracted: [], warnings: [] }
}); true`);
await sleep(200);

// 4. Dark list + theme menu open
await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: "dark" }] });
await setTheme("system");
await openArchive();
await evaluate(`document.getElementById("theme-toggle").click(); true`);
await sleep(200);
await shot("ui-05-list-dark-menu");
await evaluate(`document.getElementById("theme-toggle").click(); true`);

// 5. Dark extraction progress with pointer hover glow on cancel button
await evaluate(`document.getElementById("extract-all-btn").click(); true`);
await waitFor(`typeof window.__shotMock.pendingExtract === "function"`, "dark extract started");
await sleep(120);
await evaluate(`window.__shotMock.emit({
  operationId: "op-000301", kind: "extract", phase: null,
  completedBricks: 0, totalBricks: null, processedBytes: 0, totalBytes: null
}); true`);
for (const [processedBytes, delayMs] of [
  [19000, 150], [41000, 140], [43000, 200], [44500, 480], [68000, 190],
  [86000, 170], [88500, 430], [118000, 180], [149000, 160], [187200, 210],
]) {
  await sleep(delayMs);
  await evaluate(`window.__shotMock.emit({
    operationId: "op-000301", kind: "extract", phase: "streamFile",
    completedBricks: 1, totalBricks: 2,
    processedBytes: ${processedBytes}, totalBytes: 195336
  }); true`);
}
const cancelPt = await evaluate(`(() => {
  const c = document.getElementById("cancel-operation-btn").getBoundingClientRect();
  return { x: c.left + c.width * 0.5, y: c.top + c.height * 0.5 };
})()`);
await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: cancelPt.x, y: cancelPt.y, pointerType: "mouse" });
await shot("ui-06-progress-dark");
await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 10, y: 10, pointerType: "mouse" });

await evaluate(`window.__shotMock.pendingExtract(true, {
  operationId: "op-000401", mode: "full", requestedMemberCount: 12,
  report: {
    extracted: [
      { path: "src/crypto/aead_stream.rs", kind: "file", bytes: 18432 },
      { path: "src/crypto/key_slot.rs", kind: "file", bytes: 12680 },
      { path: "src/format/brick.rs", kind: "file", bytes: 24310 }
    ],
    warnings: [
      { path: "src/format/brick.rs", kind: "mtime", message: "文件修改时间未能恢复：目标目录权限受限" }
    ]
  }
}); true`);
await sleep(250);
await evaluate(`document.querySelector(".workspace").scrollTop = 0; true`);
await shot("ui-06b-extract-report-dark");

// 7. Minimum window 820x540 (system dark simulated)
await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: "dark" }] });
await setViewport(820, 540);
await setTheme("system");
await openArchive();
await shot("ui-07-min-820x540");

console.log(JSON.stringify({ ok: true, shots: 7 }, null, 2));
ws.close();
process.exit(0);