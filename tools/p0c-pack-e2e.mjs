// Real end-to-end "New Archive" verification on the built Opakt release binary.
// Exercises real UI clicks, real native Windows file/folder/save dialogs (filled by
// tools/p0c-dialog-responder.ps1), real pakt-engine pack, open, verify, extract, and
// byte-for-byte comparison of the extracted files on disk. No fetch mocks.

import { readFileSync, writeFileSync, existsSync, statSync, readdirSync } from "node:fs";
import { join, basename } from "node:path";

const port = Number(process.argv[2] ?? "9248");
const workDir = process.argv[3];
const outJson = process.argv[4];
const shotDir = process.argv[5] || workDir;
if (!workDir || !outJson) throw new Error("usage: node p0c-pack-e2e.mjs <port> <workDir> <outJson> [shotDir]");

const inputFile = join(workDir, "next_dialog_input.txt");
const sourceA = join(workDir, "inputs", "source_a.txt");
const sourceB = join(workDir, "inputs", "source_b.bin");
const folderSrc = join(workDir, "inputs", "empty_subdir");
const outPakt = join(workDir, "packed_real.pakt");
const extractDir = join(workDir, "extract_out");

const base = `http://127.0.0.1:${port}`;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function findPageTarget() {
  for (let i = 0; i < 90; i += 1) {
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

async function waitFor(expr, label, timeoutMs = 25000) {
  const start = Date.now();
  let last = null;
  while (Date.now() - start < timeoutMs) {
    try {
      last = await evaluate(expr);
      if (last) return last;
    } catch (err) {
      last = String(err?.message ?? err);
    }
    await sleep(150);
  }
  throw new Error(`timeout waiting for ${label}; last=${JSON.stringify(last)}`);
}

async function shot(name) {
  await sleep(300);
  const r = await send("Page.captureScreenshot", { format: "png" });
  writeFileSync(join(shotDir, `${name}.png`), Buffer.from(r.data, "base64"));
}

async function driveDialog(fileTextToQueue, clickSelector, label) {
  // Ensure no stale input file remains before queueing the next path.
  writeFileSync(inputFile, fileTextToQueue, "utf8");
  await evaluate(`document.querySelector(${JSON.stringify(clickSelector)}).click(); true`);
  await waitFor(`!document.querySelector(${JSON.stringify(clickSelector)}).closest("#pack-modal")?.classList.contains("hidden")`, `${label} modal stays open`);
}

await send("Runtime.enable");
await send("Page.enable");
await send("Log.enable");

await waitFor(`document.readyState === "complete" && document.getElementById("api-version")?.textContent?.includes("p0c-v1")`, "app ready");

const checks = [];
function check(name, cond, detail) {
  checks.push({ name, ok: Boolean(cond), detail });
}

// 1) Tauri IPC contract (never opens native dialogs; error logs on IPC 4xx/5xx are expected and separated below).
const ipcRaw = await evaluate(`(async () => {
  const invoke = window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
  const capture = async (cmd, args) => {
    try {
      const value = await invoke(cmd, args);
      return { resolved: true, value };
    } catch (err) {
      return { resolved: false, typeofErr: typeof err, err };
    }
  };
  return {
    validArgsUnknownIds: await capture("opakt_pack_archive", {
      sourceIds: ["src_cdp_nonexistent"],
      outputId: "out_cdp_nonexistent",
      encrypt: false,
      password: null,
      options: { codec: "auto", compete: false, fec: "off", dictAuto: true },
    }),
    badOptionTypes: await capture("opakt_pack_archive", {
      sourceIds: ["src_cdp_nonexistent"],
      outputId: "out_cdp_nonexistent",
      encrypt: false,
      password: null,
      options: { codec: "auto", compete: "not-a-bool", fec: "off", dictAuto: true },
    }),
    badOutputArgType: await capture("opakt_pick_pack_output", { defaultName: 12345 }),
  };
})()`);

const validErr = ipcRaw.validArgsUnknownIds?.err;
const badOptionErr = ipcRaw.badOptionTypes?.err;
const badOutErr = ipcRaw.badOutputArgType?.err;
const errAsObj = (e) => (e && typeof e === "object" ? e : null);

check(
  "ipc.packArchiveRegisteredAndCamelCaseParsed",
  !ipcRaw.validArgsUnknownIds.resolved && Boolean(errAsObj(validErr)) && errAsObj(validErr)?.code === "INVALID_REQUEST" && String(errAsObj(validErr)?.message).includes("源文件选择已失效"),
  ipcRaw.validArgsUnknownIds,
);
check(
  "ipc.packArchiveMalformedOptionsRejectedBySerde",
  !ipcRaw.badOptionTypes.resolved &&
    (!errAsObj(badOptionErr) || errAsObj(badOptionErr)?.code !== "INVALID_REQUEST"),
  ipcRaw.badOptionTypes,
);
check(
  "ipc.pickPackOutputRegistered",
  !ipcRaw.badOutputArgType.resolved &&
    (typeof badOutErr === "string"
      ? !badOutErr.toLowerCase().includes("not found")
      : true),
  ipcRaw.badOutputArgType,
);

// 2) Open modal and drive real native file/folder/save dialogs.
await evaluate(`document.getElementById("pack-open-btn").click(); true`);
await waitFor(`document.getElementById("pack-modal")?.classList.contains("hidden") === false`, "pack modal opened");

await driveDialog(sourceA, "#pack-add-files-btn", "pick file A");
await waitFor(`Array.from(document.querySelectorAll("#pack-source-list .pack-source-name")).some(el => el.textContent === "source_a.txt")`, "source_a.txt listed", 30000);
check("e2e.nativeDialogAddFileA", true, sourceA);

await driveDialog(sourceB, "#pack-add-files-btn", "pick file B");
await waitFor(`document.querySelectorAll("#pack-source-list .pack-source-item").length === 2`, "2 sources after file B", 30000);
check("e2e.nativeDialogAddFileB", true, sourceB);

await driveDialog(folderSrc, "#pack-add-folder-btn", "pick folder");
await waitFor(`document.querySelectorAll("#pack-source-list .pack-source-item").length === 3`, "3 sources after folder", 30000);
check("e2e.nativeDialogAddFolder", true, folderSrc);

await driveDialog(outPakt, "#pack-pick-output-btn", "pick output");
await waitFor(`document.getElementById("pack-output-label").textContent.includes("packed_real.pakt")`, "output label updated", 30000);
const outputState = await evaluate(`({
  label: document.getElementById("pack-output-label").textContent,
  errorHidden: document.getElementById("pack-modal-error").classList.contains("hidden"),
  summary: document.getElementById("pack-source-summary").textContent,
})`);
check("e2e.outputRegisteredNoOverwriteCollision", outputState.errorHidden === true && outputState.label.includes("packed_real.pakt"), outputState);

await shot("pack-e2e-modal-configured");

// 3) Start real pack -> verify report and disk file.
await evaluate(`document.getElementById("pack-start-btn").click(); true`);
await waitFor(`document.getElementById("pack-badge")?.textContent === "打包完成" || !document.getElementById("error-banner")?.classList.contains("hidden")`, "pack settled", 90000);
const packReport = await evaluate(`({
  badge: document.getElementById("pack-badge").textContent,
  body: document.getElementById("pack-body").textContent,
  resultHidden: document.getElementById("pack-result").classList.contains("hidden"),
  errorHidden: document.getElementById("error-banner").classList.contains("hidden"),
  errorText: document.getElementById("error-message").textContent,
  errorCode: document.getElementById("error-code").textContent,
  hasOpenBtn: Boolean(document.getElementById("open-pack-result-btn")),
})`);
check("e2e.packSucceededBadge", packReport.badge === "打包完成" && packReport.errorHidden === true && !packReport.resultHidden, packReport);
check("e2e.packReportHonestScope", packReport.body.includes("未附带签名块") && packReport.body.includes("PaktLZ") && packReport.body.includes("不加密"), packReport.body);

const paktStat = statSync(outPakt);
check("e2e.packFileCreatedOnDisk", paktStat.isFile() && paktStat.size > 0, { outPakt, sizeBytes: paktStat.size });

// 4) Open packed archive in list -> whole-archive verify -> extract all via native folder picker -> byte comparison.
await evaluate(`document.getElementById("open-pack-result-btn").click(); true`);
await waitFor(`document.querySelectorAll("#entry-rows tr").length >= 3`, "packed archive rows opened", 30000);
const openedPaths = await evaluate(`Array.from(document.querySelectorAll("#entry-rows .path-cell")).map(el => el.textContent.trim())`);
check(
  "e2e.openedArchiveMembersMatch",
  openedPaths.some((p) => p.endsWith("source_a.txt")) &&
    openedPaths.some((p) => p.endsWith("source_b.bin")) &&
    openedPaths.some((p) => p.endsWith("empty_subdir")),
  openedPaths,
);

await evaluate(`document.getElementById("verify-btn").click(); true`);
await waitFor(`document.getElementById("verify-badge")?.textContent === "整档验证通过"`, "whole archive verify passed", 60000);
check("e2e.packedArchiveVerifyPassed", true, null);

await evaluate(`document.getElementById("extract-all-btn").click(); true`);
await waitFor(`document.getElementById("extract-all-btn")?.disabled === false || Boolean(window.__TAURI_INTERNALS__)`, "extract button clicked", 5000);
// Native destination folder picker is open; queue extractDir via responder input file.
writeFileSync(inputFile, extractDir, "utf8");
await waitFor(`document.getElementById("extract-badge")?.textContent === "提取完成"`, "extract all completed", 90000);

function findFilesRecursive(dir, fileName, out = []) {
  if (!existsSync(dir)) return out;
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) findFilesRecursive(full, fileName, out);
    else if (entry.name === fileName) out.push(full);
  }
  return out;
}

const foundA = findFilesRecursive(extractDir, "source_a.txt");
const foundB = findFilesRecursive(extractDir, "source_b.bin");
const bytesMatchA = foundA.length === 1 && readFileSync(foundA[0]).equals(readFileSync(sourceA));
const bytesMatchB = foundB.length === 1 && readFileSync(foundB[0]).equals(readFileSync(sourceB));
check("e2e.extractedFileAByteIdentical", bytesMatchA, { count: foundA.length, paths: foundA, expectedBytes: statSync(sourceA).size });
check("e2e.extractedFileBByteIdentical", bytesMatchB, { count: foundB.length, paths: foundB, expectedBytes: statSync(sourceB).size });

// 5) Existing output E_PATH protection on real native save dialog: file on disk must remain untouched.
const sizeBeforeOverwriteAttempt = statSync(outPakt).size;
const headBeforeOverwriteAttempt = readFileSync(outPakt).subarray(0, 4096).toString("hex");
await evaluate(`document.getElementById("pack-open-btn").click(); true`);
await waitFor(`document.getElementById("pack-modal")?.classList.contains("hidden") === false`, "reopen pack modal for E_PATH");
await driveDialog(outPakt, "#pack-pick-output-btn", "pick existing output");
await waitFor(`document.getElementById("pack-modal-error").textContent.includes("不会覆盖") || document.getElementById("pack-modal-error").textContent.includes("E_PATH")`, "inline E_PATH rejection", 30000);
const epathState = await evaluate(`({
  modalError: document.getElementById("pack-modal-error").textContent,
  sourceCount: document.querySelectorAll("#pack-source-list .pack-source-item").length,
  passwordVal: document.getElementById("pack-password-input").value,
})`);
const sizeAfterOverwriteAttempt = statSync(outPakt).size;
const headAfterOverwriteAttempt = readFileSync(outPakt).subarray(0, 4096).toString("hex");
check("e2e.nativeOverwriteProtectedEPath", epathState.sourceCount === 3 && sizeBeforeOverwriteAttempt === sizeAfterOverwriteAttempt && headBeforeOverwriteAttempt === headAfterOverwriteAttempt, epathState);
await shot("pack-e2e-epath-inline-error");

const exceptionDetails = cdpEvents.filter((ev) => ev.method === "Runtime.exceptionThrown");
const nonIpcConsoleErrors = cdpEvents.filter((ev) => {
  if (ev.method === "Runtime.consoleAPICalled" && ev.params?.type === "error") return true;
  if (ev.method === "Log.entryAdded" && ev.params?.entry?.level === "error") {
    // IPC rejections from deliberate negative probes return non-200 HTTP status; keep non-IPC errors fatal.
    const url = String(ev.params?.entry?.url ?? "");
    if (url.includes("ipc.localhost")) return false;
    return true;
  }
  return false;
});

check("e2e.noUncaughtRuntimeExceptions", exceptionDetails.length === 0, exceptionDetails.map((x) => x.params?.exceptionDetails?.text));
check("e2e.noNonIpcConsoleErrors", nonIpcConsoleErrors.length === 0, nonIpcConsoleErrors.map((x) => x.params?.entry?.text ?? x.params));

const dialogsLogPath = join(workDir, "dialogs_handled.jsonl");
const nativeDialogsLog = existsSync(dialogsLogPath)
  ? readFileSync(dialogsLogPath, "utf8").split(/\r?\n/).filter(Boolean).map((line) => JSON.parse(line.replace(/^\uFEFF/, "")))
  : [];

const result = {
  ok: checks.every((c) => c.ok),
  checkedAt: new Date().toISOString(),
  checkCount: checks.length,
  failures: checks.filter((c) => !c.ok),
  checks,
  packReport,
  paktSizeBytes: paktStat.size,
  sourceSizes: { sourceA: statSync(sourceA).size, sourceB: statSync(sourceB).size },
  openedPaths,
  nativeDialogCount: nativeDialogsLog.length,
  nativeDialogsHandled: nativeDialogsLog.map((d) => ({ title: d.title, inputName: basename(String(d.input || "")) })),
  ipcProbeEvidence: ipcRaw,
};

writeFileSync(outJson, JSON.stringify(result, null, 2), "utf8");
console.log(JSON.stringify({ ok: result.ok, checkCount: result.checkCount, failureCount: result.failures.length, failures: result.failures, nativeDialogCount: result.nativeDialogCount, paktSizeBytes: result.paktSizeBytes }, null, 2));
ws.close();
process.exit(result.ok ? 0 : 1);
