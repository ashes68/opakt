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
  `document.readyState === "complete" && typeof document.getElementById("api-version")?.textContent === "string" && document.getElementById("api-version").textContent.includes("p0b-v1")`,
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
      progressDetail: text("progress-detail"),
      progressFillWidth: document.getElementById("progress-fill")?.style.width ?? null,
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
check("bootstrap.apiVersion", s.apiVersion === "p0b-v1 · P0-B", s.apiVersion);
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
check("fullExtract.verifyPercent", s.progressFillWidth === "50%", s.progressFillWidth);
check("fullExtract.verifyState", s.stateVerifyValue === "全部提取中（含前置整档校验）", s.stateVerifyValue);
await evaluate(`window.__mock.emit({ operationId: "op-000004", kind: "extract", phase: "streamFile", completedBricks: 2, totalBricks: 2, processedBytes: 1198, totalBytes: 1198 })`);
await waitFor(`document.getElementById("progress-detail")?.textContent.includes("1.17 KiB")`, "full stream progress");
s = await snap();
check("fullExtract.streamTitle", s.progressTitle === "正在全部提取 · 读取成员", s.progressTitle);
check("fullExtract.streamPercent", s.progressFillWidth === "100%", s.progressFillWidth);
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