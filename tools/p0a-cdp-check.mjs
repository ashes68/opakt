// P0-B WebView2 smoke probe over the Chrome DevTools Protocol.
// Usage: node tools/p0a-cdp-check.mjs [port]
// Requires the app to be started with:
//   WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=<port>
// No third-party dependencies; Node 22+ provides fetch and WebSocket.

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
        if (target) {
          return target;
        }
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
const events = [];
ws.addEventListener("message", (event) => {
  const message = JSON.parse(String(event.data));
  if (typeof message.id === "number" && pending.has(message.id)) {
    const { resolve, reject } = pending.get(message.id);
    pending.delete(message.id);
    if (message.error) {
      reject(new Error(`CDP ${message.error.code}: ${message.error.message}`));
    } else {
      resolve(message.result);
    }
  } else {
    events.push(message);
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

const snapshotExpression = `(() => {
  const text = (id) => document.getElementById(id)?.textContent?.trim() ?? null;
  const hidden = (id) => document.getElementById(id)?.classList.contains("hidden") ?? null;
  return {
    readyState: document.readyState,
    title: document.title,
    href: location.href,
    visibilityState: document.visibilityState,
    viewport: { width: innerWidth, height: innerHeight, dpr: devicePixelRatio },
    bodyBackground: getComputedStyle(document.body).backgroundColor,
    apiVersion: text("api-version"),
    capabilityText: text("capability-list"),
    capabilityNote: text("capability-note"),
    selectionStatus: text("selection-status"),
    emptyTitle: document.querySelector("#empty-state h2")?.textContent?.trim() ?? null,
    emptyBody: document.querySelector("#empty-state p")?.textContent?.trim() ?? null,
    errorHidden: hidden("error-banner"),
    errorTitle: text("error-title"),
    errorMessage: text("error-message"),
    errorCode: text("error-code"),
    pickButtonCount: document.querySelectorAll("button.js-pick").length,
    pickDisabled: Array.from(document.querySelectorAll("button.js-pick")).map((button) => button.disabled),
    unlockDisabled: document.getElementById("unlock-btn")?.disabled ?? null,
    verifyDisabled: document.getElementById("verify-btn")?.disabled ?? null,
    searchDisabled: document.getElementById("search-input")?.disabled ?? null,
    extractBarHidden: hidden("extract-bar"),
    extractAllDisabled: document.getElementById("extract-all-btn")?.disabled ?? null,
    extractSelectedDisabled: document.getElementById("extract-selected-btn")?.disabled ?? null,
    progressHidden: hidden("progress-panel"),
    extractReportHidden: hidden("extract-result"),
    cancelDisabled: document.getElementById("cancel-operation-btn")?.disabled ?? null,
    extractControlsPresent:
      Boolean(document.getElementById("extract-bar")) &&
      Boolean(document.getElementById("progress-panel")) &&
      Boolean(document.getElementById("extract-result")) &&
      Boolean(document.getElementById("cancel-operation-btn")),
    packOpenPresent: Boolean(document.getElementById("pack-open-btn")),
    packOpenDisabled: document.getElementById("pack-open-btn")?.disabled ?? null,
    packModalHidden: hidden("pack-modal"),
    packResultHidden: hidden("pack-result"),
    scriptSources: Array.from(document.scripts).map((script) => script.src),
    styleSheetCount: document.styleSheets.length,
    tauriGlobalsPresent: "__TAURI_INTERNALS__" in window || "__TAURI__" in window,
  };
})()`;

await send("Runtime.enable");
await send("Log.enable");

let snapshot = null;
for (let attempt = 0; attempt < 60; attempt += 1) {
  const result = await send("Runtime.evaluate", {
    expression: snapshotExpression,
    returnByValue: true,
  });
  snapshot = result.result?.value ?? null;
  if (snapshot && typeof snapshot.apiVersion === "string" && snapshot.apiVersion.includes("P0-C")) {
    break;
  }
  await sleep(200);
}
await sleep(500);

const issues = events
  .filter((event) => {
    if (event.method === "Runtime.exceptionThrown") {
      return true;
    }
    if (event.method === "Log.entryAdded") {
      return event.params?.entry?.level === "error";
    }
    if (event.method === "Runtime.consoleAPICalled") {
      return event.params?.type === "error";
    }
    return false;
  })
  .map((event) => ({ method: event.method, params: event.params }));

const capabilitiesLoaded =
  typeof snapshot?.apiVersion === "string" &&
  snapshot.apiVersion.includes("p0c-v1") &&
  snapshot.apiVersion.includes("P0-C") &&
  typeof snapshot.capabilityText === "string" &&
  snapshot.capabilityText.includes("PAKT-1") &&
  snapshot.capabilityText.includes("提取");
const extractControlsReady =
  snapshot?.extractControlsPresent === true &&
  snapshot.extractBarHidden === true &&
  snapshot.progressHidden === true &&
  snapshot.extractReportHidden === true &&
  snapshot.extractAllDisabled === true &&
  snapshot.extractSelectedDisabled === true &&
  snapshot.cancelDisabled === true;
const packUiReady =
  snapshot?.packOpenPresent === true &&
  snapshot.packOpenDisabled === false &&
  snapshot.packModalHidden === true &&
  snapshot.packResultHidden === true;
const errorBannerHidden = snapshot?.errorHidden === true;
const hasExceptions = issues.some((issue) => issue.method === "Runtime.exceptionThrown");
const ok = capabilitiesLoaded && extractControlsReady && packUiReady && errorBannerHidden && !hasExceptions;

console.log(
  JSON.stringify(
    {
      ok,
      checkedAt: new Date().toISOString(),
      target: { title: target.title, url: target.url },
      snapshot,
      issueCount: issues.length,
      issues,
    },
    null,
    2,
  ),
);

ws.close();
process.exit(ok ? 0 : 1);