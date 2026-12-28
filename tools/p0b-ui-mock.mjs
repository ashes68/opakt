// Auxiliary UI-flow verification against the real built Opakt frontend in the
// app's WebView2. The real Rust bridge handles startup/capabilities; afterwards
// window.fetch is wrapped to answer Tauri custom-protocol IPC commands with
// deterministic mock data, and progress events are delivered through the real
// event callback registered by the app. This covers frontend behavior only;
// Rust behavior is covered by cargo integration tests and
// tools/p0a-runtime-smoke.ps1 covers the real IPC shell.
//
// Usage:
//   pwsh -NoProfile -File tools\p0b-ui-mock.ps1
// Or manually:
//   1) start opakt-desktop with WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9223
//   2) node tools/p0b-ui-mock.mjs 9223

const port = Number(process.argv[2] ?? "9223");
const base = `http://127.0.0.1:${port}`;
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function findPageTarget() {
  for (let attempt = 0; attempt < 80; attempt += 1) {
    try {
      const response = await fetch(`${base}/json/list`, { signal: AbortSignal.timeout(1000) });
      if (response.ok) {
        const targets = await response.json();
        const target = targets.find(
          (candidate) =>
            candidate.type === "page" &&
            (candidate.url.includes("tauri.localhost") ||
              candidate.url.includes("localhost") ||
              candidate.url.includes("index.html")),
        );
        if (target) return target;
      }
    } catch {
      // WebView2 may still be binding the debugging port.
    }
    await sleep(250);
  }
  throw new Error(`no WebView2 page target found on port ${port}`);
}

const target = await findPageTarget();
const ws = new WebSocket(target.webSocketDebuggerUrl);
await new Promise((resolve, reject) => {
  ws.addEventListener("open", resolve, { once: true });
  ws.addEventListener("error", () => reject(new Error("CDP WebSocket connection failed")), { once: true });
});

let nextId = 1;
const pending = new Map();
const cdpEvents = [];
ws.addEventListener("message", (event) => {
  const message = JSON.parse(String(event.data));
  if (typeof message.id === "number" && pending.has(message.id)) {
    const { resolve, reject } = pending.get(message.id);
    pending.delete(message.id);
    if (message.error) reject(new Error(`CDP ${message.error.code}: ${message.error.message}`));
    else resolve(message.result);
  } else {
    cdpEvents.push(message);
  }
});

function send(method, params = {}) {
  const id = nextId;
  nextId += 1;
  return new Promise((resolve, reject) => {
    pending.set(id, { resolve, reject });
    ws.send(JSON.stringify({ id, method, params }));
  });
}

async function evaluate(expression) {
  const result = await send("Runtime.evaluate", {
    expression,
    awaitPromise: true,
    returnByValue: true,
  });
  if (result.exceptionDetails) {
    throw new Error(`page eval failed: ${JSON.stringify(result.exceptionDetails)}`);
  }
  return result.result?.value;
}

async function waitFor(predicateExpr, label, timeoutMs = 5000) {
  const deadline = Date.now() + timeoutMs;
  let last;
  while (Date.now() < deadline) {
    last = await evaluate(predicateExpr);
    if (last) return last;
    await sleep(50);
  }
  throw new Error(`timed out waiting for ${label}; last=${JSON.stringify(last)}`);
}

await send("Runtime.enable");
await send("Log.enable");

await waitFor(
  `document.readyState === "complete" && typeof document.getElementById("api-version")?.textContent === "string" && document.getElementById("api-version").textContent.includes("p0c-v1")`,
  "real app bootstrap",
);
await sleep(300);

const mockInstall = `(() => {
  const originalFetch = window.fetch.bind(window);
  const callbacks = Array.from(window.__TAURI_INTERNALS__.callbacks.keys());
  const mock = {
    installed: true,
    calls: [],
    cancelled: [],
    eventHandlerId: callbacks[0] ?? null,
    callbackCountAtInstall: callbacks.length,
    pendingVerify: null,
    pendingExtract: null,
    pendingPack: null,
    packFilesQueue: [],
    packFolderQueue: [],
    packOutputQueue: [],
    destination: { destinationId: "dest-mock-000001", displayName: "模拟目标文件夹" },
  };
  window.__mock = mock;

  const header = {
    format: "PAKT-1",
    formatVersion: 1,
    suiteId: 1,
    suiteName: "mock-suite",
    flagsRaw: 0,
    plaintext: true,
    signed: false,
    fec: false,
    fileSize: 13471,
    totalBricks: 2,
    generation: 0,
    keySlotCount: 0,
    maxDecoderMemKib: 1024,
    maxFrameRaw: 65536,
    usedMirror: false,
  };
  const selection = { selectionId: "sel-mock-000001", displayName: "mock-archive.pakt", sizeBytes: 13471 };
  const probe = { operationId: "op-000001", header, requiresPassword: false };
  const opened = {
    operationId: "op-000001",
    header,
    namePolicy: 1,
    namePolicyLabel: "portable",
    entries: [
      { index: 0, path: "data", kind: "directory", kindCode: 2, size: 0, mode: "0755", modeRaw: 493, mtimeUnixMs: null, hasContentHash: false },
      { index: 1, path: "data/numbers.bin", kind: "file", kindCode: 1, size: 1024, mode: "0644", modeRaw: 420, mtimeUnixMs: 1700000000000, hasContentHash: true },
      { index: 2, path: "empty.txt", kind: "file", kindCode: 1, size: 0, mode: "0644", modeRaw: 420, mtimeUnixMs: 1700000000000, hasContentHash: true },
      { index: 3, path: "notes.md", kind: "file", kindCode: 1, size: 88, mode: "0644", modeRaw: 420, mtimeUnixMs: 1700000000000, hasContentHash: true },
      { index: 4, path: "readme.txt", kind: "file", kindCode: 1, size: 86, mode: "0644", modeRaw: 420, mtimeUnixMs: 1700000000000, hasContentHash: true },
    ],
  };

  function makeResponse(ok, value) {
    return new Response(JSON.stringify(value), {
      status: 200,
      headers: { "Content-Type": "application/json", "Tauri-Response": ok ? "ok" : "error" },
    });
  }
  function respond(ok, value) {
    return Promise.resolve(makeResponse(ok, value));
  }

  window.fetch = function mockedFetch(input, init) {
    const url = typeof input === "string" ? input : input.url;
    if (!url.includes("ipc.localhost")) return originalFetch(input, init);
    const path = url.split("?")[0].replace(/\\/+$/, "");
    const cmd = decodeURIComponent(path.split("/").pop());
    let args = {};
    try {
      args = typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : {};
    } catch {}
    mock.calls.push({ cmd, args: JSON.parse(JSON.stringify(args)) });
    if (cmd === "opakt_pick_archive") return respond(true, selection);
    if (cmd === "opakt_probe_archive") return respond(true, probe);
    if (cmd === "opakt_open_archive") return respond(true, opened);
    if (cmd === "opakt_pick_destination") return respond(true, mock.destination);
    if (cmd === "opakt_verify_archive") {
      return new Promise((resolve) => {
        mock.pendingVerify = { resolve: (ok, value) => resolve(makeResponse(ok, value)), args };
      });
    }
    if (cmd === "opakt_extract_archive") {
      return new Promise((resolve) => {
        mock.pendingExtract = { resolve: (ok, value) => resolve(makeResponse(ok, value)), args };
      });
    }
    if (cmd === "opakt_cancel_operation") {
      mock.cancelled.push(args?.operationId);
      return respond(true, true);
    }
    if (cmd === "opakt_pick_pack_files") {
      const next = mock.packFilesQueue.length > 0 ? mock.packFilesQueue.shift() : [];
      return respond(true, next);
    }
    if (cmd === "opakt_pick_pack_folder") {
      const next = mock.packFolderQueue.length > 0 ? mock.packFolderQueue.shift() : null;
      return respond(true, next);
    }
    if (cmd === "opakt_pick_pack_output") {
      const next = mock.packOutputQueue.length > 0 ? mock.packOutputQueue.shift() : { ok: true, value: null };
      return respond(next.ok, next.value);
    }
    if (cmd === "opakt_pack_archive") {
      return new Promise((resolve) => {
        mock.pendingPack = { resolve: (ok, value) => resolve(makeResponse(ok, value)), args };
      });
    }
    if (cmd === "opakt_set_theme") return respond(true, null);
    return respond(false, { code: "MOCK_UNKNOWN_COMMAND", message: String(cmd) });
  };

  mock.emit = (payload) => {
    const callback = window.__TAURI_INTERNALS__.callbacks.get(mock.eventHandlerId);
    if (!callback) throw new Error("missing event callback");
    callback({ event: "opakt-operation", id: 1, payload });
  };
  mock.resolveExtract = (value) => {
    const pending = mock.pendingExtract;
    mock.pendingExtract = null;
    pending.resolve(true, value);
  };
  mock.rejectExtract = (value) => {
    const pending = mock.pendingExtract;
    mock.pendingExtract = null;
    pending.resolve(false, value);
  };
  mock.resolveVerify = (value) => {
    const pending = mock.pendingVerify;
    mock.pendingVerify = null;
    pending.resolve(true, value);
  };
  mock.rejectVerify = (value) => {
    const pending = mock.pendingVerify;
    mock.pendingVerify = null;
    pending.resolve(false, value);
  };
  mock.resolvePack = (value) => {
    const pending = mock.pendingPack;
    mock.pendingPack = null;
    pending.resolve(true, value);
  };
  mock.rejectPack = (value) => {
    const pending = mock.pendingPack;
    mock.pendingPack = null;
    pending.resolve(false, value);
  };
  return { callbackCountAtInstall: mock.callbackCountAtInstall };
})()`;

const installInfo = await evaluate(mockInstall);
if (!installInfo || installInfo.callbackCountAtInstall < 1) {
  throw new Error(`event callback not registered: ${JSON.stringify(installInfo)}`);
}

const failures = [];
function check(name, condition, detail) {
  if (condition) return;
  failures.push({ name, detail });
}

const snap = () =>
  evaluate(`(() => {
    const text = (id) => document.getElementById(id)?.textContent?.trim() ?? null;
    const hidden = (id) => document.getElementById(id)?.classList.contains("hidden") ?? null;
    const disabled = (id) => document.getElementById(id)?.disabled ?? null;
    return {
      apiVersion: text("api-version"),
      capabilityNote: text("capability-note"),
      selectionStatus: text("selection-status"),
      errorHidden: hidden("error-banner"),
      errorTitle: text("error-title"),
      errorMessage: text("error-message"),
      errorCode: text("error-code"),
      extractBarHidden: hidden("extract-bar"),
      selectionCount: text("selection-count"),
      destinationLabel: text("destination-label"),
      extractAllDisabled: disabled("extract-all-btn"),
      extractSelectedDisabled: disabled("extract-selected-btn"),
      selectAllDisabled: disabled("select-all-btn"),
      clearSelectionDisabled: disabled("clear-selection-btn"),
      progressHidden: hidden("progress-panel"),
      progressTitle: text("progress-title"),
      progressPercent: text("progress-percent"),
      progressDetail: text("progress-detail"),
      progressStats: text("progress-stats"),
      progressStatsHidden: hidden("progress-stats"),
      progressRate: text("progress-rate"),
      progressElapsed: text("progress-elapsed"),
      progressEta: text("progress-eta"),
      progressGraph: document.getElementById("progress-line")?.getAttribute("d") ?? null,
      progressAreaPath: document.getElementById("progress-area")?.getAttribute("d") ?? null,
      progressEdgeTransform: document.getElementById("progress-edge")?.style.transform ?? null,
      progressEdgeInlineLeft: document.getElementById("progress-edge")?.style.left ?? null,
      progressAriaNow: document.getElementById("progress-track")?.getAttribute("aria-valuenow") ?? null,
      progressAriaValueText: document.getElementById("progress-track")?.getAttribute("aria-valuetext") ?? null,
      progressIndeterminate: document.getElementById("progress-track")?.classList.contains("indeterminate") ?? null,
      cancelDisabled: disabled("cancel-operation-btn"),
      cancelText: text("cancel-operation-btn"),
      extractReportHidden: hidden("extract-result"),
      extractBadge: text("extract-badge"),
      extractBody: text("extract-body"),
      verifyHidden: hidden("verify-result"),
      verifyBadge: text("verify-badge"),
      verifyBody: text("verify-body"),
      stateMemberValue: document.querySelector("#state-member .state-value")?.textContent?.trim() ?? null,
      stateMemberNote: document.querySelector("#state-member .state-note")?.textContent?.trim() ?? null,
      stateVerifyValue: document.querySelector("#state-verify .state-value")?.textContent?.trim() ?? null,
      stateSignatureValue: document.querySelector("#state-signature .state-value")?.textContent?.trim() ?? null,
      rows: Array.from(document.querySelectorAll("#entry-rows tr")).map((row) => ({
        path: row.querySelector(".path-cell")?.textContent?.trim() ?? null,
        checked: row.querySelector("input[type=checkbox]")?.checked ?? null,
        disabled: row.querySelector("input[type=checkbox]")?.disabled ?? null,
        title: row.querySelector("input[type=checkbox]")?.title ?? null,
      })),
    };
  })()`);

// 1) Pick archive -> probe -> auto open -> table + extraction controls visible.
await evaluate(`document.querySelector("button.js-pick").click()`);
await waitFor(`document.getElementById("entry-rows")?.children.length === 5`, "archive opened");
let s = await snap();
check("bootstrap.apiVersion", s.apiVersion === "p0c-v1 · P0-C", s.apiVersion);
check("bootstrap.extractBarVisible", s.extractBarHidden === false, s.extractBarHidden);
check("bootstrap.initialSelection", s.selectionCount === "已选 0 / 4 个文件", s.selectionCount);
check("bootstrap.extractSelectedDisabled", s.extractSelectedDisabled === true, s.extractSelectedDisabled);
check("bootstrap.directoryCheckboxDisabled", s.rows[0].disabled === true && s.rows[0].title === "目录仅随全部提取处理", s.rows[0]);
check("bootstrap.fileCheckboxEnabled", s.rows[1].disabled === false && s.rows[1].checked === false, s.rows[1]);
check("bootstrap.progressHidden", s.progressHidden === true, s.progressHidden);
check("bootstrap.reportHidden", s.extractReportHidden === true, s.extractReportHidden);

// 2) Select all via button -> 4 files (directory excluded).
await evaluate(`document.getElementById("select-all-btn").click()`);
s = await snap();
check("selectAll.count", s.selectionCount === "已选 4 / 4 个文件", s.selectionCount);
check("selectAll.extractSelectedEnabled", s.extractSelectedDisabled === false, s.extractSelectedDisabled);
check("selectAll.clearEnabled", s.clearSelectionDisabled === false, s.clearSelectionDisabled);
check("selectAll.directoryStillUnchecked", s.rows[0].checked === false, s.rows[0]);

// 3) Selected extract: destination picker, started/progress/cancel -> cancelled partial report.
await evaluate(`document.getElementById("extract-selected-btn").click()`);
await waitFor(`Boolean(window.__mock.pendingExtract)`, "selected extract invoke");
s = await snap();
check("selectedExtract.busyUi", s.progressHidden === false && s.cancelDisabled === true, s);
check(
  "selectedExtract.membersPayload",
  JSON.stringify(await evaluate(`window.__mock.pendingExtract.args.members`)) ===
    JSON.stringify(["data/numbers.bin", "empty.txt", "notes.md", "readme.txt"]),
  await evaluate(`window.__mock.pendingExtract.args.members`),
);
await evaluate(`window.__mock.emit({ operationId: "op-000002", kind: "extract", phase: null, completedBricks: 0, totalBricks: null, processedBytes: 0, totalBytes: null })`);
await waitFor(`document.getElementById("cancel-operation-btn")?.disabled === false`, "started event");
s = await snap();
check("selectedExtract.indeterminateFeedback", s.progressIndeterminate === true && s.progressPercent === "—" && s.progressAriaNow === null && s.progressAriaValueText === "准备中…", { percent: s.progressPercent, indeterminate: s.progressIndeterminate, ariaNow: s.progressAriaNow, ariaText: s.progressAriaValueText });
await evaluate(`window.__mock.emit({ operationId: "op-000002", kind: "extract", phase: "streamFile", completedBricks: 0, totalBricks: null, processedBytes: 512, totalBytes: 1198 })`);
await waitFor(`document.getElementById("progress-detail")?.textContent.includes("512 B")`, "streamFile progress");
s = await snap();
check("selectedExtract.progressTitle", s.progressTitle === "正在提取所选 4 个文件 · 读取成员", s.progressTitle);
check("selectedExtract.progressDetail", s.progressDetail === "512 B / 1.17 KiB", s.progressDetail);
check("selectedExtract.progressDeterminate", s.progressIndeterminate === false, s.progressIndeterminate);
check("selectedExtract.cancelEnabled", s.cancelDisabled === false, s.cancelDisabled);
await evaluate(`document.getElementById("cancel-operation-btn").click()`);
await waitFor(`document.getElementById("cancel-operation-btn")?.textContent === "正在取消…"`, "cancel request");
s = await snap();
check("cancel.requestDisabled", s.cancelDisabled === true, s.cancelDisabled);
check("cancel.operationId", (await evaluate(`window.__mock.cancelled.slice()`)).join(",") === "op-000002", await evaluate(`window.__mock.cancelled.slice()`));
await evaluate(`window.__mock.rejectExtract({
  error: { code: "CANCELLED", paktCode: null, paktName: null, message: "操作已取消。" },
  report: {
    extracted: [{ path: "data/numbers.bin", kind: "file", bytes: 1024 }],
    warnings: [{ path: "readme.txt", kind: "mtime", message: "元数据恢复失败，不影响文件内容。" }],
  },
})`);
await waitFor(`document.getElementById("extract-result")?.classList.contains("hidden") === false`, "cancelled report");
s = await snap();
check("cancelled.badge", s.extractBadge === "已取消（保留部分结果）", s.extractBadge);
check("cancelled.noErrorBanner", s.errorHidden === true, s.errorTitle);
check("cancelled.partialMemberShown", s.extractBody.includes("data/numbers.bin") && s.extractBody.includes("已写入成员1 项"), s.extractBody);
check("cancelled.warningShown", s.extractBody.includes("元数据恢复警告（1 条）") && s.extractBody.includes("readme.txt"), s.extractBody);
check("cancelled.stateMember", s.stateMemberValue === "已取消（保留 1 项）", s.stateMemberValue);
check("cancelled.progressHiddenAfter", s.progressHidden === true, s.progressHidden);

// 4) Failure path (E_PATH) with partial report -> global error banner + report + state.
await evaluate(`document.getElementById("extract-selected-btn").click()`);
await waitFor(`Boolean(window.__mock.pendingExtract)`, "second extract invoke");
await evaluate(`window.__mock.emit({ operationId: "op-000003", kind: "extract", phase: null, completedBricks: 0, totalBricks: null, processedBytes: 0, totalBytes: null })`);
await evaluate(`window.__mock.emit({ operationId: "op-000003", kind: "extract", phase: "extract", completedBricks: 0, totalBricks: null, processedBytes: 88, totalBytes: 88 })`);
await waitFor(`document.getElementById("progress-detail")?.textContent.includes("88 B")`, "extract phase progress");
s = await snap();
check("extractPhase.title", s.progressTitle === "正在提取所选 4 个文件 · 提取成员", s.progressTitle);
check("extractPhase.detail", s.progressDetail === "88 B / 88 B", s.progressDetail);
await evaluate(`window.__mock.rejectExtract({
  error: { code: "PAKT_ERROR", paktCode: 19, paktName: "E_PATH", message: "目标位置已存在同名成员。" },
  report: { extracted: [{ path: "data/numbers.bin", kind: "file", bytes: 1024 }], warnings: [] },
})`);
await waitFor(`document.getElementById("extract-badge")?.textContent === "提取失败"`, "failed report");
s = await snap();
check("failure.badge", s.extractBadge === "提取失败", s.extractBadge);
check("failure.errorBannerVisible", s.errorHidden === false, s.errorHidden);
check("failure.errorCode", s.errorCode === "PAKT_ERROR · 0x13 · E_PATH", s.errorCode);
check("failure.messageEpath", s.extractBody.includes("不会覆盖已有成员（E_PATH）") && s.extractBody.includes("data/numbers.bin"), s.extractBody);
check("failure.stateMember", s.stateMemberValue === "提取失败（已写入 1 项）", s.stateMemberValue);
await evaluate(`document.getElementById("dismiss-error").click()`);

// 5) Full extract success: verify-brick progress -> extract byte progress -> report + states.
await evaluate(`document.getElementById("extract-all-btn").click()`);
await waitFor(`Boolean(window.__mock.pendingExtract)`, "full extract invoke");
check(
  "fullExtract.emptyMembersPayload",
  (await evaluate(`window.__mock.pendingExtract.args.members.length`)) === 0,
  await evaluate(`window.__mock.pendingExtract.args.members`),
);
await evaluate(`window.__mock.emit({ operationId: "op-000004", kind: "extract", phase: null, completedBricks: 0, totalBricks: null, processedBytes: 0, totalBytes: null })`);
await evaluate(`window.__mock.emit({ operationId: "op-000004", kind: "extract", phase: "verify", completedBricks: 1, totalBricks: 2, processedBytes: 0, totalBytes: null })`);
await waitFor(`document.getElementById("progress-detail")?.textContent.includes("1 / 2 砖")`, "full verify brick progress");
s = await snap();
check("fullExtract.verifyTitle", s.progressTitle === "正在全部提取 · 整档校验", s.progressTitle);
check("fullExtract.verifyPercent", s.progressPercent === "50%" && s.progressGraph?.includes("L ") && s.progressAreaPath?.endsWith("Z") && s.progressEdgeTransform?.startsWith("translate3d(") && s.progressEdgeInlineLeft === "" && s.progressAriaNow === "50", { percent: s.progressPercent, graph: s.progressGraph, area: s.progressAreaPath, edge: s.progressEdgeTransform, ariaNow: s.progressAriaNow });
check("fullExtract.verifyStats", s.progressStatsHidden === false && s.progressStats.includes("速率") && s.progressRate.endsWith("砖/s") && s.progressElapsed === "00:00" && s.progressEta !== "—", { stats: s.progressStats, rate: s.progressRate, elapsed: s.progressElapsed, eta: s.progressEta });
check("fullExtract.verifyState", s.stateVerifyValue === "全部提取中（含前置整档校验）", s.stateVerifyValue);
await evaluate(`window.__mock.emit({ operationId: "op-000004", kind: "extract", phase: "streamFile", completedBricks: 2, totalBricks: 2, processedBytes: 1198, totalBytes: 1198 })`);
await waitFor(`document.getElementById("progress-detail")?.textContent.includes("1.17 KiB")`, "full stream progress");
s = await snap();
check("fullExtract.streamTitle", s.progressTitle === "正在全部提取 · 读取成员", s.progressTitle);
check("fullExtract.streamPercent", s.progressPercent === "100%" && s.progressGraph?.includes("L "), { percent: s.progressPercent, graph: s.progressGraph });
await evaluate(`window.__mock.resolveExtract({
  operationId: "op-000004",
  mode: "full",
  requestedMemberCount: 0,
  report: {
    extracted: [
      { path: "data", kind: "directory", bytes: 0 },
      { path: "data/numbers.bin", kind: "file", bytes: 1024 },
      { path: "empty.txt", kind: "file", bytes: 0 },
      { path: "notes.md", kind: "file", bytes: 88 },
      { path: "readme.txt", kind: "file", bytes: 86 },
    ],
    warnings: [{ path: "notes.md", kind: "mtime", message: "未恢复修改时间。" }],
  },
})`);
await waitFor(`document.getElementById("extract-badge")?.textContent === "提取完成"`, "full extract complete");
s = await snap();
check("fullSuccess.badge", s.extractBadge === "提取完成", s.extractBadge);
check("fullSuccess.modeText", s.extractBody.includes("全部提取（写入前整档校验）"), s.extractBody);
check("fullSuccess.destinationShown", s.extractBody.includes("模拟目标文件夹") && s.destinationLabel.includes("模拟目标文件夹"), s.destinationLabel);
check("fullSuccess.stateMember", s.stateMemberValue === "全部提取完成（5 项）", s.stateMemberValue);
check("fullSuccess.stateVerify", s.stateVerifyValue === "整档验证通过（提取前置）", s.stateVerifyValue);
check("fullSuccess.stateSignature", s.stateSignatureValue === "未发现签名", s.stateSignatureValue);
check("fullSuccess.progressHidden", s.progressHidden === true, s.progressHidden);

// 6) Whole-archive verify progress + cancel.
await evaluate(`document.getElementById("verify-btn").click()`);
await waitFor(`Boolean(window.__mock.pendingVerify)`, "verify invoke");
await evaluate(`window.__mock.emit({ operationId: "op-000005", kind: "verify", phase: null, completedBricks: 0, totalBricks: null, processedBytes: 0, totalBytes: null })`);
await evaluate(`window.__mock.emit({ operationId: "op-000005", kind: "verify", phase: "verify", completedBricks: 1, totalBricks: 2, processedBytes: 0, totalBytes: null })`);
await waitFor(`document.getElementById("progress-detail")?.textContent.includes("1 / 2 砖")`, "verify brick progress");
s = await snap();
check("verify.title", s.progressTitle === "正在整档校验 · 整档校验", s.progressTitle);
check("verify.detail", s.progressDetail === "1 / 2 砖", s.progressDetail);
await evaluate(`document.getElementById("cancel-operation-btn").click()`);
await waitFor(`document.getElementById("cancel-operation-btn")?.textContent === "正在取消…"`, "verify cancel request");
await evaluate(`window.__mock.rejectVerify({ code: "CANCELLED", paktCode: null, paktName: null, message: "操作已取消。" })`);
await waitFor(`document.getElementById("verify-badge")?.textContent === "已取消"`, "verify cancelled badge");
s = await snap();
check("verifyCancelled.badge", s.verifyBadge === "已取消", s.verifyBadge);
check("verifyCancelled.noErrorBanner", s.errorHidden === true, s.errorHidden);
check("verifyCancelled.stateVerify", s.stateVerifyValue === "已取消", s.stateVerifyValue);
check("verifyCancelled.verifyBody", s.verifyBody.includes("整档校验已取消"), s.verifyBody);

// 7) Destination picker cancelled -> no extraction started, report preserved.
const reportBefore = (await snap()).extractBadge;
await evaluate(`window.__mock.destination = null`);
await evaluate(`document.getElementById("extract-all-btn").click()`);
await waitFor(`document.getElementById("extract-all-btn")?.disabled === false && document.getElementById("progress-panel")?.classList.contains("hidden") === true`, "picker cancelled state");
s = await snap();
check("pickerCancel.noPendingExtract", (await evaluate(`window.__mock.pendingExtract === null`)) === true, "pendingExtract present");
check("pickerCancel.reportPreserved", s.extractBadge === reportBefore, s.extractBadge);
check("pickerCancel.idle", s.extractBarHidden === false && s.clearSelectionDisabled === false, {
  selectAllDisabled: s.selectAllDisabled,
  clearSelectionDisabled: s.clearSelectionDisabled,
});

// 8) Pack flow: preflight, dedup sources, E_PATH preservation, password rules, progress, cancel, error, success.
const packSnap = () => evaluate(`(() => ({
  modalHidden: document.getElementById("pack-modal").classList.contains("hidden"),
  modalErrorHidden: document.getElementById("pack-modal-error").classList.contains("hidden"),
  modalError: document.getElementById("pack-modal-error").textContent,
  sourceRows: document.querySelectorAll("#pack-source-list .pack-source-item").length,
  sourceSummary: document.getElementById("pack-source-summary").textContent,
  outputLabel: document.getElementById("pack-output-label").textContent,
  passwordRowHidden: document.getElementById("pack-password-row").classList.contains("hidden"),
  passwordVal: document.getElementById("pack-password-input").value,
  confirmVal: document.getElementById("pack-password-confirm").value,
  activeId: document.activeElement?.id ?? null,
  progressHidden: document.getElementById("progress-panel").classList.contains("hidden"),
  progressTitle: document.getElementById("progress-title").textContent,
  progressPercent: document.getElementById("progress-percent").textContent,
  progressDetail: document.getElementById("progress-detail").textContent,
  progressStats: document.getElementById("progress-stats").textContent,
  progressStatsHidden: document.getElementById("progress-stats").classList.contains("hidden") || document.getElementById("progress-stats").hidden,
  progressRate: document.getElementById("progress-rate").textContent,
  progressElapsed: document.getElementById("progress-elapsed").textContent,
  progressEta: document.getElementById("progress-eta").textContent,
  progressGraph: document.getElementById("progress-line").getAttribute("d"),
  cancelDisabled: document.getElementById("cancel-operation-btn").disabled,
  packResultHidden: document.getElementById("pack-result").classList.contains("hidden"),
  packBadge: document.getElementById("pack-badge").textContent,
  packBody: document.getElementById("pack-body").textContent,
  errorHidden: document.getElementById("error-banner").classList.contains("hidden"),
  errorCode: document.getElementById("error-code").textContent,
  rowsCount: document.querySelectorAll("#entry-rows tr").length,
}))()`);

await evaluate(`document.getElementById("pack-open-btn").click()`);
let p = await packSnap();
check("pack.openModal", p.modalHidden === false && p.sourceRows === 0 && p.passwordRowHidden === true, p);
await evaluate(`document.getElementById("pack-start-btn").click()`);
p = await packSnap();
check("pack.preflightEmptySources", !p.modalErrorHidden && p.modalError.includes("添加") && p.modalHidden === false, p.modalError);

await evaluate(`window.__mock.packFilesQueue.push([{ sourceId: "src-a", displayName: "readme.txt", kind: "file", sizeBytes: 1024 }]); document.getElementById("pack-add-files-btn").click(); true`);
await waitFor(`document.querySelectorAll("#pack-source-list .pack-source-item").length === 1`, "first pack file added");
await evaluate(`window.__mock.packFilesQueue.push([
  { sourceId: "src-a", displayName: "readme.txt", kind: "file", sizeBytes: 1024 },
  { sourceId: "src-b", displayName: "numbers.bin", kind: "file", sizeBytes: 2048 }
]); document.getElementById("pack-add-files-btn").click(); true`);
await waitFor(`document.querySelectorAll("#pack-source-list .pack-source-item").length === 2`, "dedup + second source");
await evaluate(`window.__mock.packFolderQueue.push({ sourceId: "src-c", displayName: "docs", kind: "directory", sizeBytes: 4096 }); document.getElementById("pack-add-folder-btn").click(); true`);
await waitFor(`document.querySelectorAll("#pack-source-list .pack-source-item").length === 3`, "folder source added");

await evaluate(`document.getElementById("pack-start-btn").click()`);
p = await packSnap();
check("pack.preflightNoOutput", p.modalError.includes("保存位置") && p.modalHidden === false, p.modalError);

await evaluate(`window.__mock.packOutputQueue.push({ ok: false, value: { code: "PAKT_ERROR", paktCode: 19, paktName: "E_PATH", message: "目标位置已存在同名文件，Opakt 不会覆盖已有文件。请换一个文件名。" } }); document.getElementById("pack-pick-output-btn").click(); true`);
await waitFor(`!document.getElementById("pack-modal-error").classList.contains("hidden") && document.getElementById("pack-modal-error").textContent.includes("不会覆盖")`, "E_PATH inline error");
p = await packSnap();
check("pack.epathKeepsForm", p.sourceRows === 3 && p.modalHidden === false, p);

await evaluate(`window.__mock.packOutputQueue.push({ ok: true, value: { outputId: "out-1", displayName: "资料备份.pakt", folderName: "备份目录" } }); document.getElementById("pack-pick-output-btn").click(); true`);
await waitFor(`document.getElementById("pack-output-label").textContent.includes("资料备份.pakt")`, "output chosen");
p = await packSnap();
check("pack.outputLabelShown", p.outputLabel.includes("备份目录") && p.modalErrorHidden, p);

await evaluate(`document.getElementById("pack-encrypt-password").click(); true`);
await waitFor(`document.getElementById("pack-password-row").classList.contains("hidden") === false`, "password row shown");
await evaluate(`document.getElementById("pack-start-btn").click()`);
p = await packSnap();
check("pack.emptyPasswordRejected", p.modalError.includes("不能为空") && p.activeId === "pack-password-input", { err: p.modalError, active: p.activeId });
await evaluate(`document.getElementById("pack-password-input").value = "secret-1"; document.getElementById("pack-password-confirm").value = "secret-2"; document.getElementById("pack-start-btn").click()`);
p = await packSnap();
check("pack.mismatchPasswordRejected", p.modalError.includes("不一致") && p.activeId === "pack-password-confirm", { err: p.modalError, active: p.activeId });

await evaluate(`(() => {
  document.getElementById("pack-password-input").value = "secret-1";
  document.getElementById("pack-password-confirm").value = "secret-1";
  document.getElementById("pack-codec").value = "zstd";
  document.getElementById("pack-compete").checked = true;
  document.getElementById("pack-dict-auto").checked = true;
  document.getElementById("pack-start-btn").click();
  return true;
})()`);
await waitFor(`Boolean(window.__mock.pendingPack)`, "pack invoke started");
p = await packSnap();
check("pack.modalClosedAndClearedPassword", p.modalHidden === true && p.passwordVal === "" && p.confirmVal === "", p);
check("pack.progressPanelShown", p.progressHidden === false && p.progressTitle.includes("正在新建压缩包") && p.cancelDisabled === true, p);

const packArgs = await evaluate(`window.__mock.pendingPack.args`);
check("pack.argsPayload", packArgs.encrypt === true && packArgs.password === "secret-1" && packArgs.sourceIds.join(",") === "src-a,src-b,src-c" && packArgs.options.codec === "zstd" && packArgs.options.compete === true && packArgs.options.dictAuto === true && packArgs.options.fec === "off", packArgs);

await evaluate(`window.__mock.emit({ operationId: "op-pack-1", kind: "pack", phase: null, completedBricks: 0, totalBricks: null, processedBytes: 0, totalBytes: null })`);
await evaluate(`window.__mock.emit({ operationId: "op-pack-1", kind: "pack", phase: "pack", completedBricks: 1, totalBricks: null, processedBytes: 3072, totalBytes: 6144 })`);
await waitFor(`document.getElementById("progress-detail")?.textContent.includes("3.00 KiB")`, "pack progress detail");
p = await packSnap();
check("pack.byteProgress", p.progressDetail === "3.00 KiB / 6.00 KiB" && p.progressPercent === "50%" && p.progressGraph?.includes("L ") && p.progressTitle.includes("打包") && p.cancelDisabled === false, p);
check("pack.byteRateStats", p.progressStatsHidden === false && p.progressRate.endsWith("KiB/s") && p.progressElapsed === "00:00" && p.progressEta !== "—", { stats: p.progressStats, rate: p.progressRate, elapsed: p.progressElapsed, eta: p.progressEta });

await evaluate(`document.getElementById("cancel-operation-btn").click()`);
await waitFor(`document.getElementById("cancel-operation-btn")?.textContent === "正在取消…"`, "pack cancel clicked");
await evaluate(`window.__mock.rejectPack({ code: "CANCELLED", paktCode: null, paktName: null, message: "打包已取消，未生成压缩包文件，临时文件已清理。" })`);
await waitFor(`document.getElementById("pack-badge")?.textContent === "已取消"`, "pack cancelled badge");
p = await packSnap();
check("pack.cancelledClean", p.errorHidden === true && p.progressHidden === true && p.packBody.includes("临时文件已自动清理"), p);
check("pack.cancelCalledWithId", (await evaluate(`window.__mock.cancelled`)).includes("op-pack-1"), await evaluate(`window.__mock.cancelled`));

await evaluate(`document.getElementById("pack-open-btn").click()`);
await waitFor(`document.getElementById("pack-modal")?.classList.contains("hidden") === false`, "reopen pack modal");
p = await packSnap();
check("pack.sourcesPreservedAfterCancel", p.sourceRows === 3 && p.passwordVal === "", p);

await evaluate(`(() => {
  document.getElementById("pack-encrypt-none").click();
  document.getElementById("pack-codec").value = "auto";
  document.getElementById("pack-compete").checked = false;
  document.getElementById("pack-dict-auto").checked = false;
  document.getElementById("pack-fec").value = "light";
  document.getElementById("pack-start-btn").click();
  return true;
})()`);
await waitFor(`Boolean(window.__mock.pendingPack)`, "pack fec error invoke");
await evaluate(`window.__mock.rejectPack({ code: "PAKT_ERROR", paktCode: 1, paktName: "E_ARG", message: "开启 FEC 时没有可建条带的数据段（Pakt 规则 E_ARG）。请关闭纠错保护、换用轻量/均衡档或增加文件量。" })`);
await waitFor(`document.getElementById("error-code")?.textContent.includes("E_ARG")`, "pack E_ARG banner");
p = await packSnap();
check("pack.argFailureShowsBannerOnly", p.errorHidden === false && p.packResultHidden === true && p.progressHidden === true, p);
await evaluate(`document.getElementById("dismiss-error").click()`);

await evaluate(`document.getElementById("pack-open-btn").click()`);
await waitFor(`document.getElementById("pack-modal")?.classList.contains("hidden") === false`, "third open pack modal");
await evaluate(`(() => {
  document.getElementById("pack-fec").value = "off";
  document.getElementById("pack-start-btn").click();
  return true;
})()`);
await waitFor(`Boolean(window.__mock.pendingPack)`, "pack success invoke");
await evaluate(`window.__mock.emit({ operationId: "op-pack-3", kind: "pack", phase: "pack", completedBricks: 3, totalBricks: null, processedBytes: 7168, totalBytes: 7168 })`);
await evaluate(`window.__mock.resolvePack({
  operationId: "op-pack-3", selectionId: "sel-new-pack-000001", outputName: "资料备份.pakt",
  archiveBytes: 1024, logicalInputBytes: 7168, entryCount: 3, dataBricks: 4, totalBricks: 4,
  plaintext: true, fec: false, codecLabel: "paktlz", dictionaryBytes: 0, dictAutoFallback: null,
  merkleRootHex: "abcd1234567890"
})`);
await waitFor(`document.getElementById("pack-badge")?.textContent === "打包完成"`, "pack success badge");
p = await packSnap();
check("pack.successReport", p.errorHidden === true && p.packBody.includes("缩小 85.7%") && p.packBody.includes("PaktLZ") && p.packBody.includes("未附带签名块"), p.packBody);

await evaluate(`document.getElementById("open-pack-result-btn").click()`);
await waitFor(`document.querySelectorAll("#entry-rows tr").length === 5`, "open newly packed archive in list");
p = await packSnap();
check("pack.openInListWorks", p.rowsCount === 5, p.rowsCount);

await evaluate(`document.getElementById("pack-open-btn").click()`);
await waitFor(`document.getElementById("pack-modal")?.classList.contains("hidden") === false`, "open modal for esc test");
await evaluate(`document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })); true`);
await waitFor(`document.getElementById("pack-modal")?.classList.contains("hidden") === true`, "escape closes pack modal");
check("pack.escapeCloses", true, null);

const issues = cdpEvents
  .filter((event) => {
    if (event.method === "Runtime.exceptionThrown") return true;
    if (event.method === "Log.entryAdded") return event.params?.entry?.level === "error";
    if (event.method === "Runtime.consoleAPICalled") return event.params?.type === "error";
    return false;
  })
  .map((event) => ({ method: event.method, params: event.params }));

const ok = failures.length === 0 && issues.length === 0;
console.log(
  JSON.stringify(
    {
      ok,
      checkedAt: new Date().toISOString(),
      callbackCountAtInstall: installInfo.callbackCountAtInstall,
      mockCalls: await evaluate(`window.__mock.calls.map((c) => c.cmd)`),
      cancelledOperations: await evaluate(`window.__mock.cancelled.slice()`),
      failureCount: failures.length,
      failures,
      issueCount: issues.length,
      issues,
    },
    null,
    2,
  ),
);
ws.close();
process.exit(ok ? 0 : 1);