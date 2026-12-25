// Public README screenshots for Opakt v0.1.0-preview.2 (overview, pack dialog, pack progress, pack report, theme menu).
// Runs against the real built binary with a deterministic mocked IPC transport.
// Usage: node tools/p0c-capture-public-shots.mjs <port> <publicOutDir> <localReviewDir>

import { writeFileSync, mkdirSync } from "node:fs";

const port = Number(process.argv[2] ?? "9348");
const publicOutDir = process.argv[3] ?? "docs/screenshots/public";
const localReviewDir = process.argv[4] ?? "docs/screenshots";
mkdirSync(publicOutDir, { recursive: true });
mkdirSync(localReviewDir, { recursive: true });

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
  if (r.exceptionDetails) throw new Error(JSON.stringify(r.exceptionDetails).slice(0, 400));
  return r.result?.value;
}

async function waitFor(expr, label, timeoutMs = 10000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      if (await evaluate(expr)) return;
    } catch {}
    await sleep(80);
  }
  throw new Error(`timeout waiting for ${label}`);
}

async function setViewport(width, height) {
  await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 2, mobile: width < 600, screenWidth: width, screenHeight: height });
}

async function setTheme(mode, scheme = "light") {
  await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: scheme }] });
  await evaluate(`localStorage.setItem("opakt-theme-mode", ${JSON.stringify(mode)}); localStorage.setItem("opakt-effects-mode", "full"); true`);
  await send("Page.reload", { ignoreCache: true });
  await waitFor(`document.readyState === "complete" && document.getElementById("api-version")?.textContent?.includes("p0c-v1")`, "reload");
  await evaluate(MOCK_SOURCE);
  await sleep(220);
}

async function openArchive() {
  await evaluate(`document.getElementById("pick-btn").click()`);
  await waitFor(`document.getElementById("entry-rows")?.children.length === 12`, "12 rows");
  await evaluate(`document.getElementById("verify-btn").click()`);
  await waitFor(`document.getElementById("verify-badge")?.textContent === "整档验证通过"`, "verify passed");
  await evaluate(`document.querySelector(".workspace").scrollTop = 0; true`);
  await sleep(120);
}

async function shot(dir, name) {
  await sleep(400);
  const r = await send("Page.captureScreenshot", { format: "png" });
  writeFileSync(`${dir}/${name}.png`, Buffer.from(r.data, "base64"));
}

const MOCK_SOURCE = `(() => {
  if (window.__pubShotMock) return true;
  const originalFetch = window.fetch.bind(window);
  const m = { pendingPack: null, eventHandlerId: Array.from(window.__TAURI_INTERNALS__.callbacks.keys())[0] };
  window.__pubShotMock = m;
  const header = {
    format: "PAKT-1", formatVersion: 1, suiteId: 1, suiteName: "XChaCha20-Poly1305 + Argon2id",
    flagsRaw: 2, plaintext: true, signed: false, fec: false, fileSize: 285472, totalBricks: 2,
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
    if (cmd === "opakt_pick_archive") return respond(true, { selectionId: "sel-shot-000001", displayName: "项目资料归档.pakt", sizeBytes: 285472 });
    if (cmd === "opakt_probe_archive") return respond(true, { operationId: "op-000101", header, requiresPassword: false });
    if (cmd === "opakt_open_archive") return respond(true, opened);
    if (cmd === "opakt_verify_archive") return respond(true, {
      operationId: "op-000102", entriesVerified: 11,
      merkleRootHex: "b7f2c91d04e83a6c51b9e074d2f68a3c9e1b5d7082af4c63e90d12b83a47f5e6",
      usedMirror: false, namePolicy: 1, namePolicyLabel: "portable",
      signatureFingerprintHex: null, signatureTrust: "untrusted", externalRootChecked: false,
    });
    if (cmd === "opakt_pick_pack_files") return respond(true, [
      { sourceId: "src-p1", displayName: "项目设计文档", kind: "directory", sizeBytes: 246820 },
      { sourceId: "src-p2", displayName: "示例代码与说明.zip", kind: "file", sizeBytes: 48210 },
    ]);
    if (cmd === "opakt_pick_pack_output") return respond(true, { outputId: "out-p1", displayName: "项目资料归档.pakt", folderName: "桌面 / 归档备份" });
    if (cmd === "opakt_pack_archive") return new Promise((resolve) => { m.pendingPack = (ok, val) => resolve(respond(ok, val)); });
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

// 1) Overview light + dark with archive open and verified
await setViewport(960, 640);
await setTheme("light", "light");
await openArchive();
await shot(publicOutDir, "overview-light");

await setTheme("dark", "dark");
await openArchive();
await shot(publicOutDir, "overview-dark");

// 2) Pack dialog in light mode (password encryption shown with placeholder dots)
await setTheme("light", "light");
await evaluate(`document.getElementById("pack-open-btn").click(); true`);
await waitFor(`document.getElementById("pack-modal")?.classList.contains("hidden") === false`, "modal open");
await evaluate(`document.getElementById("pack-add-files-btn").click(); true`);
await waitFor(`document.querySelectorAll("#pack-source-list .pack-source-item").length === 2`, "sources added");
await evaluate(`document.getElementById("pack-pick-output-btn").click(); true`);
await waitFor(`document.getElementById("pack-output-label").textContent.includes("项目资料归档.pakt")`, "output selected");
await evaluate(`document.getElementById("pack-encrypt-password").click(); true`);
await evaluate(`document.getElementById("pack-password-input").value = "demo-password"; document.getElementById("pack-password-confirm").value = "demo-password"; true`);
await sleep(100);
await shot(publicOutDir, "pack-dialog-light");

// 3) Pack progress in dark mode
await setTheme("dark", "dark");
await evaluate(`document.getElementById("pack-open-btn").click(); true`);
await waitFor(`document.getElementById("pack-modal")?.classList.contains("hidden") === false`, "dark modal open");
await evaluate(`document.getElementById("pack-add-files-btn").click(); true`);
await waitFor(`document.querySelectorAll("#pack-source-list .pack-source-item").length === 2`, "dark sources added");
await evaluate(`document.getElementById("pack-pick-output-btn").click(); true`);
await waitFor(`document.getElementById("pack-output-label").textContent.includes("项目资料归档.pakt")`, "dark output selected");
await evaluate(`document.getElementById("pack-start-btn").click(); true`);
await waitFor(`Boolean(window.__pubShotMock && window.__pubShotMock.pendingPack)`, "pack running");
await evaluate(`window.__pubShotMock.emit({ operationId: "op-000301", kind: "pack", phase: null, completedBricks: 0, totalBricks: null, processedBytes: 0, totalBytes: null }); true`);
await evaluate(`window.__pubShotMock.emit({ operationId: "op-000301", kind: "pack", phase: "pack", completedBricks: 2, totalBricks: null, processedBytes: 163840, totalBytes: 295030 }); true`);
await waitFor(`document.getElementById("progress-detail")?.textContent.includes("160 KiB")`, "pack progress shown");
await evaluate(`document.querySelector(".workspace").scrollTop = 0; true`);
await shot(publicOutDir, "pack-progress-dark");

// 4) Pack report in light mode, plus open the resulting archive in the list
await setTheme("light", "light");
await evaluate(`document.getElementById("pack-open-btn").click(); true`);
await waitFor(`document.getElementById("pack-modal")?.classList.contains("hidden") === false`, "report modal open");
await evaluate(`document.getElementById("pack-add-files-btn").click(); true`);
await waitFor(`document.querySelectorAll("#pack-source-list .pack-source-item").length === 2`, "report sources added");
await evaluate(`document.getElementById("pack-pick-output-btn").click(); true`);
await waitFor(`document.getElementById("pack-output-label").textContent.includes("项目资料归档.pakt")`, "report output selected");
await evaluate(`document.getElementById("pack-start-btn").click(); true`);
await waitFor(`Boolean(window.__pubShotMock && window.__pubShotMock.pendingPack)`, "report pack running");
await evaluate(`window.__pubShotMock.emit({ operationId: "op-000401", kind: "pack", phase: null, completedBricks: 0, totalBricks: null, processedBytes: 0, totalBytes: null }); true`);
await evaluate(`window.__pubShotMock.pendingPack(true, {
  operationId: "op-000401", selectionId: "sel-shot-000001", outputName: "项目资料归档.pakt",
  archiveBytes: 98642, logicalInputBytes: 295030, entryCount: 12, dataBricks: 6, totalBricks: 6,
  plaintext: true, fec: false, codecLabel: "paktlz", dictionaryBytes: 0, dictAutoFallback: null,
  merkleRootHex: "b7f2c91d04e83a6c51b9e074d2f68a3c9e1b5d7082af4c63e90d12b83a47f5e6"
}); true`);
await waitFor(`document.getElementById("pack-badge")?.textContent === "打包完成"`, "pack done report");
await evaluate(`document.getElementById("open-pack-result-btn").click()`);
await waitFor(`document.getElementById("entry-rows")?.children.length === 12`, "opened packed archive");
await setViewport(960, 780);
await evaluate(`document.getElementById("pack-result").scrollIntoView({ block: "center", behavior: "instant" }); true`);
await sleep(200);
await shot(publicOutDir, "pack-report-light");
await setViewport(960, 640);

// 5) Theme menu (light)
await setTheme("light", "light");
await evaluate(`document.getElementById("theme-toggle").click(); true`);
await sleep(200);
await shot(publicOutDir, "theme-menu");
await evaluate(`document.getElementById("theme-toggle").click(); true`);

// 6) Local review: mobile 390 with password expanded -> sticky footer visible
await setViewport(390, 844);
await setTheme("light", "light");
await evaluate(`document.getElementById("pack-open-btn").click(); true`);
await waitFor(`document.getElementById("pack-modal")?.classList.contains("hidden") === false`, "mobile modal");
await evaluate(`document.getElementById("pack-add-files-btn").click(); true`);
await waitFor(`document.querySelectorAll("#pack-source-list .pack-source-item").length === 2`, "mobile sources");
await evaluate(`document.getElementById("pack-pick-output-btn").click(); true`);
await evaluate(`document.getElementById("pack-encrypt-password").click(); true`);
await evaluate(`document.querySelector(".modal-card").scrollTop = 0; true`);
await shot(localReviewDir, "review-mobile-pack-sticky-footer");

console.log(JSON.stringify({ ok: true, publicShots: 6 }, null, 2));
ws.close();
process.exit(0);
