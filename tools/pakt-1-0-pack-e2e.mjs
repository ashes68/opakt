// Real end-to-end verification of Pakt 1.0 alignment on the built Opakt release binary.
// Real UI clicks, real native Windows file/folder/save dialogs (answered by
// tools/p0c-dialog-responder.ps1), real Pakt 1.0 engine pack/verify/extract and
// byte-for-byte disk verification. No IPC mocks.

import { readFileSync, writeFileSync, existsSync, statSync, readdirSync, unlinkSync } from "node:fs";
import { join } from "node:path";

const port = Number(process.argv[2] ?? "9275");
const workDir = process.argv[3];
const outJson = process.argv[4];
const shotDir = process.argv[5] || workDir;
if (!workDir || !outJson) throw new Error("usage: node pakt-1-0-pack-e2e.mjs <port> <workDir> <outJson> [shotDir]");

const inputFile = join(workDir, "next_dialog_input.txt");
const sourceBig = join(workDir, "inputs", "big_a.txt");
const sourceRand = join(workDir, "inputs", "random_b.bin");
const outXz = join(workDir, "xz_balanced_4t.pakt");
const outStore = join(workDir, "random_xz_off.pakt");
const extractDir = join(workDir, "extract_out");

const base = `http://127.0.0.1:${port}`;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function findPageTarget() {
  for (let i = 0; i < 100; i += 1) {
    try {
      const r = await fetch(`${base}/json/list`, { signal: AbortSignal.timeout(1000) });
      if (r.ok) {
        const list = await r.json();
        const t = list.find((x) => x.type === "page" && x.url.includes("tauri.localhost"));
        if (t) return t;
      }
    } catch {}
    await sleep(250);
  }
  throw new Error(`no WebView2 page target on port ${port}`);
}

const target = await findPageTarget();
const ws = new WebSocket(target.webSocketDebuggerUrl);
await new Promise((res, rej) => {
  ws.addEventListener("open", res, { once: true });
  ws.addEventListener("error", () => rej(new Error("CDP connect failed")), { once: true });
});

let nextId = 1;
const pending = new Map();
const cdpEvents = [];
ws.addEventListener("message", (ev) => {
  const msg = JSON.parse(String(ev.data));
  if (typeof msg.id === "number" && pending.has(msg.id)) {
    const { resolve, reject } = pending.get(msg.id);
    pending.delete(msg.id);
    if (msg.error) reject(new Error(`CDP ${msg.error.code}: ${msg.error.message}`));
    else resolve(msg.result);
  } else {
    cdpEvents.push(msg);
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
  if (r.exceptionDetails) {
    throw new Error(`page evaluation failed: ${JSON.stringify(r.exceptionDetails).slice(0, 500)}`);
  }
  return r.result?.value;
}

async function waitFor(expr, label, timeoutMs = 30000) {
  const start = Date.now();
  let last = null;
  while (Date.now() - start < timeoutMs) {
    try {
      last = await evaluate(expr);
      if (last) return last;
    } catch (err) {
      last = String(err?.message ?? err);
    }
    await sleep(180);
  }
  throw new Error(`timeout waiting for ${label}; last=${JSON.stringify(last)}`);
}

async function shot(name) {
  await sleep(350);
  const r = await send("Page.captureScreenshot", { format: "png" });
  writeFileSync(join(shotDir, `${name}.png`), Buffer.from(r.data, "base64"));
}

async function driveDialog(fileTextToQueue, clickSelector, domReadyExpr, label) {
  for (let attempt = 1; attempt <= 2; attempt += 1) {
    try { if (await evaluate(domReadyExpr)) return; } catch {}
    if (existsSync(inputFile)) unlinkSync(inputFile);
    writeFileSync(inputFile, fileTextToQueue, "utf8");
    await evaluate(`document.querySelector(${JSON.stringify(clickSelector)}).click(); true`);
    const deadline = Date.now() + 20000;
    while (Date.now() < deadline) {
      const consumed = !existsSync(inputFile);
      let ready = false;
      try { ready = await evaluate(domReadyExpr); } catch {}
      if (consumed && ready) {
        await sleep(350);
        return;
      }
      await sleep(200);
    }
    try { if (await evaluate(domReadyExpr)) return; } catch {}
  }
  const diagExpr = "({ modalErr: document.getElementById(\x27pack-modal-error\x27)?.textContent, summary: document.getElementById(\x27pack-source-summary\x27)?.textContent, outLabel: document.getElementById(\x27pack-output-label\x27)?.textContent })";
  const diag = await evaluate(diagExpr);
  throw new Error("driveDialog timeout at " + label + " :: " + JSON.stringify(diag));
}
await send("Runtime.enable");
await send("Page.enable");
await send("Log.enable");

async function runPackAndWait(expectedOutName, label, timeoutMs = 120000) {
  await evaluate(`document.getElementById("pack-start-btn").click(); true`);
  const expr = `!document.getElementById("pack-result").classList.contains("hidden") && document.getElementById("pack-badge")?.textContent === "打包完成" && document.getElementById("pack-body").textContent.includes(${JSON.stringify(expectedOutName)})`;
  await waitFor(expr, label + " result rendered", timeoutMs);
  await sleep(150);
}

await waitFor(`document.readyState === "complete" && document.getElementById("api-version")?.textContent?.includes("p0c-v1")`, "app ready");
const checks = [];
function check(name, cond, detail) {
  checks.push({ name, ok: Boolean(cond), detail });
  console.log("  " + (cond ? "PASS" : "FAIL") + "  " + name + (cond ? "" : " :: " + JSON.stringify(detail).slice(0, 400)));
}

// 1) Control presence & disabled-state linkage.
await evaluate(`document.getElementById("pack-open-btn").click(); true`);
await waitFor(`!document.getElementById("pack-modal").classList.contains("hidden")`, "pack modal open");

const initialCtrlExpr = "({ xzPresent: !!document.getElementById('pack-xz-profile'), concPresent: !!document.getElementById('pack-concurrency'), thPresent: !!document.getElementById('pack-threads'), xzDisabled: document.getElementById('pack-xz-profile').disabled, thDisabled: document.getElementById('pack-threads').disabled, concVal: document.getElementById('pack-concurrency').value, xzVal: document.getElementById('pack-xz-profile').value })";
const initialCtrl = await evaluate(initialCtrlExpr);
check("ui.initialControlsAndDisabledLinkage", initialCtrl.xzPresent && initialCtrl.concPresent && initialCtrl.thPresent && initialCtrl.xzDisabled === true && initialCtrl.thDisabled === true && initialCtrl.concVal === "auto" && initialCtrl.xzVal === "max", initialCtrl);

const linkageExpr = [  "(() => { const codec = document.getElementById(\x27pack-codec\x27); const xz = document.getElementById(\x27pack-xz-profile\x27); const comp = document.getElementById(\x27pack-compete\x27); const conc = document.getElementById(\x27pack-concurrency\x27); const th = document.getElementById(\x27pack-threads\x27); const out = {}; const fire = (el, type) => el.dispatchEvent(new Event(type, { bubbles: true }));" +
  "codec.value = \x27xz\x27; fire(codec, \x27change\x27); out.xzCodecEnablesProfile = !xz.disabled; xz.value = \x27balanced\x27; fire(xz, \x27change\x27);" +
  "codec.value = \x27auto\x27; fire(codec, \x27change\x27); out.backToAutoDisablesButKeepsValue = xz.disabled && xz.value === \x27balanced\x27;" +
  "comp.click(); out.competeEnablesProfile = !xz.disabled; comp.click(); out.uncompeteDisablesProfile = xz.disabled;" +
  "conc.value = \x27fixed\x27; fire(conc, \x27change\x27); out.fixedEnablesThreads = !th.disabled; conc.value = \x27off\x27; fire(conc, \x27change\x27); out.offDisablesThreads = th.disabled; out.offNoteMatches = document.getElementById(\x27pack-conc-note\x27).textContent.includes(\x27单线程顺序执行\x27); conc.value = \x27fixed\x27; fire(conc, \x27change\x27); out.fixedNoteMentionsBudget = document.getElementById(\x27pack-conc-note\x27).textContent.includes(\x27请求上限\x27); conc.value = \x27auto\x27; fire(conc, \x27change\x27); out.autoNoteRestored = document.getElementById(\x27pack-conc-note\x27).textContent.includes(\x27自动模式综合核心数\x27); conc.value = \x27fixed\x27; fire(conc, \x27change\x27); conc.value = \x27fixed\x27; fire(conc, \x27change\x27); return out; })()"
].join("");
const linkage = await evaluate(linkageExpr);
check("ui.xzAndConcurrencyDynamicLinkage", Object.values(linkage).every(Boolean), linkage);

// 2) Add big source via native dialog, pick output, test frontend thread bounds.
await driveDialog(sourceBig, "#pack-add-files-btn", `document.getElementById("pack-source-summary").textContent.includes("1 项")`, "add big_a.txt");
await driveDialog(outXz, "#pack-pick-output-btn", `document.getElementById("pack-output-label").textContent.includes("xz_balanced_4t.pakt")`, "pick outXz");

const threadGuard = await evaluate(`(() => {
  const th = document.getElementById("pack-threads");
  th.value = "0";
  document.getElementById("pack-start-btn").click();
  return new Promise((r) => setTimeout(() => {
    const msg0 = document.getElementById("pack-modal-error").textContent;
    const hidden0 = document.getElementById("pack-modal-error").classList.contains("hidden");
    th.value = "65";
    document.getElementById("pack-start-btn").click();
    setTimeout(() => {
      const msg65 = document.getElementById("pack-modal-error").textContent;
      const hidden65 = document.getElementById("pack-modal-error").classList.contains("hidden");
      const stillOpen = !document.getElementById("pack-modal").classList.contains("hidden");
      th.value = "4";
      r({ msg0, hidden0, msg65, hidden65, stillOpen });
    }, 250);
  }, 250));
})()`);
check(
  "ui.frontendThreadBoundsRejectWithoutPacking",
  threadGuard.stillOpen && !threadGuard.hidden0 && threadGuard.msg0.includes("1 到 64") &&
    !threadGuard.hidden65 && threadGuard.msg65.includes("1 到 64"),
  threadGuard,
);

// 3) XZ Balanced + Fixed(4) real pack -> report with execution summary.
await evaluate(`(() => {
  const codec = document.getElementById("pack-codec");
  codec.value = "xz"; codec.dispatchEvent(new Event("change", { bubbles: true }));
  const xz = document.getElementById("pack-xz-profile");
  xz.value = "balanced"; xz.dispatchEvent(new Event("change", { bubbles: true }));
  const conc = document.getElementById("pack-concurrency");
  conc.value = "fixed"; conc.dispatchEvent(new Event("change", { bubbles: true }));
  document.getElementById("pack-threads").value = "4";
  document.getElementById("pack-modal-error").classList.add("hidden");
  return true;
})()`);
await shot("pakt-1-0-pack-modal-configured");

await runPackAndWait("xz_balanced_4t.pakt", "xz balanced pack settles", 120000);

const pack1 = await evaluate(`({
  badge: document.getElementById("pack-badge").textContent, visible: !document.getElementById("pack-result").classList.contains("hidden"),
  body: document.getElementById("pack-body").textContent,
  err: document.getElementById("error-message")?.textContent || "",
  hasOpen: Boolean(document.getElementById("open-pack-result-btn")),
})`);
const rawBig = statSync(sourceBig).size;
const outXzSize = existsSync(outXz) ? statSync(outXz).size : -1;
check(
  "pakt10.xzBalancedPackSucceededWithSummary",
  pack1.badge === "打包完成" && pack1.visible && pack1.body.includes("XZ") &&
    pack1.body.includes("执行路线") && pack1.body.includes("并发与槽位") &&
    pack1.body.includes("调度记账峰值") && pack1.body.includes("未超预算") &&
    pack1.body.includes("自动探测") &&
    !pack1.body.includes(workDir) &&
    outXzSize > 0 && outXzSize < rawBig,
  { badge: pack1.badge, body: pack1.body.slice(-500), err: pack1.err, rawBig, outXzSize },
);
await evaluate(`document.getElementById("pack-result").scrollIntoView({ block: "start" }); true`);
await shot("pakt-1-0-pack-result-light");

// 4) Open in list -> whole-archive verify (summary) -> full extract (summary) -> byte identity.
await evaluate(`document.getElementById("open-pack-result-btn").click(); true`);
await waitFor(`Array.from(document.querySelectorAll("#entry-rows tr")).some(tr => tr.textContent.includes("big_a.txt"))`, "archive opened with big_a.txt", 30000);

await evaluate(`document.getElementById("verify-btn").click(); true`);
await waitFor(`document.getElementById("verify-badge")?.textContent === "整档验证通过"`, "verify passed", 60000);
const verifyBody = await evaluate(`document.getElementById("verify-body").textContent`);
check(
  "pakt10.verifyReportCarriesExecutionSummary",
  verifyBody.includes("执行路线") && verifyBody.includes("并发与槽位") &&
    verifyBody.includes("调度记账峰值") && verifyBody.includes("不等于进程物理内存占用"),
  verifyBody.slice(-500),
);
await evaluate(`document.getElementById("verify-result").scrollIntoView({ block: "start" }); true`);
await shot("pakt-1-0-verify-light");

await evaluate(`document.getElementById("extract-all-btn").click(); true`);
await sleep(300);
if (existsSync(inputFile)) unlinkSync(inputFile);
writeFileSync(inputFile, extractDir, "utf8");
await waitFor(`document.getElementById("extract-badge")?.textContent === "提取完成"`, "extract completed", 90000);
const extractBody = await evaluate(`document.getElementById("extract-body").textContent`);
check(
  "pakt10.extractReportHonestSummaryBoundary",
  extractBody.includes("执行路线") && extractBody.includes("并发与槽位") &&
    extractBody.includes("暂不汇总提取全流程的聚合记账报告"),
  extractBody.slice(-600),
);

function findFilesRecursive(dir, fileName, out = []) {
  if (!existsSync(dir)) return out;
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) findFilesRecursive(full, fileName, out);
    else if (entry.name === fileName) out.push(full);
  }
  return out;
}
const foundBig = findFilesRecursive(extractDir, "big_a.txt");
check(
  "pakt10.extractedBigFileByteIdentical",
  foundBig.length === 1 && readFileSync(foundBig[0]).equals(readFileSync(sourceBig)),
  { found: foundBig.length },
);

// 5) Incompressible 4 MiB random data with XZ Fast + concurrency off: STORE fallback + single-thread summary.
await evaluate(`document.getElementById("pack-open-btn").click(); true`);
await waitFor(`!document.getElementById("pack-modal").classList.contains("hidden")`, "pack modal reopened for random test");
await driveDialog(sourceRand, "#pack-add-files-btn", `Array.from(document.querySelectorAll("#pack-source-list .pack-source-name")).some(el => el.textContent === "random_b.bin")`, "add random_b.bin");
await driveDialog(outStore, "#pack-pick-output-btn", `document.getElementById("pack-output-label").textContent.includes("random_xz_off.pakt")`, "pick outStore");

await evaluate(`(() => {
  const codec = document.getElementById("pack-codec");
  codec.value = "xz"; codec.dispatchEvent(new Event("change", { bubbles: true }));
  const xz = document.getElementById("pack-xz-profile");
  xz.value = "fast"; xz.dispatchEvent(new Event("change", { bubbles: true }));
  const conc = document.getElementById("pack-concurrency");
  conc.value = "off"; conc.dispatchEvent(new Event("change", { bubbles: true }));
  return true;
})()`);
await runPackAndWait("random_xz_off.pakt", "random xz pack settles", 90000);
const pack2 = await evaluate(`({
  badge: document.getElementById("pack-badge").textContent, visible: !document.getElementById("pack-result").classList.contains("hidden"),
  body: document.getElementById("pack-body").textContent,
  err: document.getElementById("error-message")?.textContent || "",
})`);
const rawRand = statSync(sourceRand).size;
const outStoreSize = existsSync(outStore) ? statSync(outStore).size : -1;
check(
  "pakt10.xzFastIncompressibleStoreFallbackNoBloat",
  pack2.badge === "打包完成" && pack2.visible && outStoreSize > 0 && outStoreSize <= rawRand + 128 * 1024,
  { badge: pack2.badge, err: pack2.err, rawRand, outStoreSize, ratio: (outStoreSize / rawRand).toFixed(4) },
);
check(
  "pakt10.offConcurrencyReportsSingleThread",
  pack2.body.includes("顺序执行") || (pack2.body.includes("并发与槽位") && pack2.body.includes("1 线程")),
  pack2.body.slice(-600),
);
await evaluate(`document.getElementById("pack-result").scrollIntoView({ block: "start" }); true`);
await shot("pakt-1-0-store-fallback");

// 6) Narrow 360px layout geometry & dark theme modal screenshot.
await evaluate(`document.getElementById("pack-open-btn").click(); true`);
await waitFor(`!document.getElementById("pack-modal").classList.contains("hidden")`, "pack modal for narrow check");
await send("Emulation.setDeviceMetricsOverride", { width: 360, height: 760, deviceScaleFactor: 1, mobile: true });
await sleep(400);
const narrow = await evaluate(`(() => {
  const card = document.querySelector("#pack-modal .modal-card");
  const r = card.getBoundingClientRect();
  return {
    innerWidth: window.innerWidth,
    docScrollWidth: document.documentElement.scrollWidth,
    cardLeft: r.left,
    cardRight: r.right,
    xzVisible: Boolean(document.getElementById("pack-xz-profile").getClientRects().length),
    concVisible: Boolean(document.getElementById("pack-concurrency").getClientRects().length),
  };
})()`);
check(
  "layout.360pxNoHorizontalOverflow",
  narrow.docScrollWidth <= 360 && narrow.cardLeft >= -0.5 && narrow.cardRight <= 360.5 && narrow.xzVisible && narrow.concVisible,
  narrow,
);
await shot("pakt-1-0-pack-modal-360");

await evaluate(`(() => {
  document.documentElement.dataset.theme = "dark";
  document.getElementById("pack-modal").scrollTop = 0;
  return true;
})()`);
await shot("pakt-1-0-pack-modal-dark");
await send("Emulation.clearDeviceMetricsOverride");

const exceptions = cdpEvents.filter((ev) => ev.method === "Runtime.exceptionThrown");
check("runtime.noUncaughtExceptions", exceptions.length === 0, exceptions.map((e) => e.params?.exceptionDetails?.text));

const okCount = checks.filter((c) => c.ok).length;
const summary = { ok: checks.every((c) => c.ok), passed: okCount, total: checks.length, checkedAt: new Date().toISOString(), checks };
writeFileSync(outJson, JSON.stringify(summary, null, 2), "utf8");
console.log(`PAKT 1.0 E2E ASSERTIONS: ${okCount}/${checks.length} passed`);
ws.close();
process.exit(summary.ok ? 0 : 1);
