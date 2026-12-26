// End-to-end verification for frameless window chrome (custom min/max/close buttons + rounded corners).
// Uses real WebView2 CDP input on DOM buttons plus OS-level mouse & Win32 probes via window-chrome-probe.ps1.
//
// Usage (normally launched via tools/window-chrome-smoke.ps1):
//   node tools/window-chrome-smoke.mjs <debuggingPort> <hwndHex>

import { spawn } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import readline from "node:readline";

const port = Number(process.argv[2] ?? "9239");
const appPid = Number(process.argv[3]);
if (!appPid) throw new Error("app pid argument required");

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SCREEN_DIR = path.join(ROOT, "docs", "screenshots");
mkdirSync(SCREEN_DIR, { recursive: true });

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

// ── Long-lived Win32 probe client ───────────────────────────────
const probeProc = spawn(
  "pwsh",
  ["-NoProfile", "-File", path.join(ROOT, "tools", "window-chrome-probe.ps1"), "-ProcessId", String(appPid)],
  { stdio: ["pipe", "pipe", "pipe"], windowsHide: true },
);
probeProc.stderr.on("data", () => {});
let probeId = 1;
const probePending = new Map();
readline.createInterface({ input: probeProc.stdout }).on("line", (line) => {
  let msg;
  try {
    msg = JSON.parse(line);
  } catch {
    return;
  }
  const entry = probePending.get(msg.id);
  if (!entry) return;
  probePending.delete(msg.id);
  if (msg.ok) entry.resolve(msg.result);
  else entry.reject(new Error(msg.error));
});

function nativeCall(payload) {
  const id = probeId++;
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      probePending.delete(id);
      reject(new Error(`Win32 probe timeout for action ${payload.action}`));
    }, 15000);
    probePending.set(id, {
      resolve: (v) => {
        clearTimeout(timer);
        resolve(v);
      },
      reject: (e) => {
        clearTimeout(timer);
        reject(e);
      },
    });
    probeProc.stdin.write(`${JSON.stringify({ id, ...payload })}\n`);
  });
}

async function waitFor(desc, fn, timeoutMs = 4000) {
  const start = Date.now();
  let last;
  while (Date.now() - start < timeoutMs) {
    last = await fn();
    if (last) return last;
    await sleep(80);
  }
  throw new Error(`Timeout waiting for: ${desc} (last=${JSON.stringify(last)})`);
}

// ── CDP client ──────────────────────────────────────────────────
const base = `http://127.0.0.1:${port}`;
async function findPageTarget() {
  for (let attempt = 0; attempt < 100; attempt += 1) {
    try {
      const response = await fetch(`${base}/json/list`, { signal: AbortSignal.timeout(1000) });
      if (response.ok) {
        const targets = await response.json();
        const target = targets.find(
          (c) =>
            c.type === "page" &&
            (c.url.includes("localhost:1420") || c.url.includes("tauri.localhost") || c.url.includes("index.html")),
        );
        if (target) return target;
      }
    } catch {
      // retry
    }
    await sleep(200);
  }
  throw new Error(`No WebView2 page target found on port ${port}`);
}

const target = await findPageTarget();
const ws = new WebSocket(target.webSocketDebuggerUrl);
await new Promise((resolve, reject) => {
  ws.addEventListener("open", resolve, { once: true });
  ws.addEventListener("error", () => reject(new Error("CDP WS failed")), { once: true });
});

let cdpId = 1;
const cdpPending = new Map();
ws.addEventListener("message", (event) => {
  const msg = JSON.parse(String(event.data));
  if (typeof msg.id === "number" && cdpPending.has(msg.id)) {
    const { resolve, reject } = cdpPending.get(msg.id);
    cdpPending.delete(msg.id);
    if (msg.error) reject(new Error(`CDP ${msg.error.code}: ${msg.error.message}`));
    else resolve(msg.result);
  }
});

function cdp(method, params = {}) {
  const id = cdpId++;
  return new Promise((resolve, reject) => {
    cdpPending.set(id, { resolve, reject });
    ws.send(JSON.stringify({ id, method, params }));
  });
}

async function js(expression) {
  const res = await cdp("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true });
  if (res.exceptionDetails) {
    throw new Error(`JS exception: ${JSON.stringify(res.exceptionDetails)}`);
  }
  return res.result.value;
}

async function clickAt(cssX, cssY) {
  await cdp("Input.dispatchMouseEvent", { type: "mouseMoved", x: cssX, y: cssY });
  await cdp("Input.dispatchMouseEvent", { type: "mousePressed", x: cssX, y: cssY, button: "left", clickCount: 1 });
  await sleep(25);
  await cdp("Input.dispatchMouseEvent", { type: "mouseReleased", x: cssX, y: cssY, button: "left", clickCount: 1 });
}

async function clickSelector(selector) {
  const point = await js(`(() => {
    const el = document.querySelector(${JSON.stringify(selector)});
    if (!el) return null;
    const r = el.getBoundingClientRect();
    return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
  })()`);
  if (!point) throw new Error(`Selector not found for click: ${selector}`);
  await clickAt(point.x, point.y);
}

// Convert viewport CSS coordinates to physical screen coordinates using window rect & innerWidth.
async function viewportToScreen(cssX, cssY) {
  // Use the real client-area screen rectangle (excludes the 8px invisible resize borders
  // on left/right/bottom of frameless windows) so clicks land on exact CSS coordinates.
  const info = await nativeCall({ action: "info" });
  const dims = await js("({ w: window.innerWidth, h: window.innerHeight })");
  return {
    sx: Math.round(info.clientLeft + cssX * ((info.clientRight - info.clientLeft) / dims.w)),
    sy: Math.round(info.clientTop + cssY * ((info.clientBottom - info.clientTop) / dims.h)),
  };
}

let passCount = 0;
function check(cond, label, detail = "") {
  if (!cond) throw new Error(`FAIL: ${label}${detail ? ` (${detail})` : ""}`);
  passCount += 1;
  console.log(`  PASS  ${label}`);
}

let cleanedUp = false;
function cleanup() {
  if (cleanedUp) return;
  cleanedUp = true;
  try {
    probeProc.stdin.end();
  } catch {}
  try {
    probeProc.kill();
  } catch {}
}
process.on("exit", cleanup);
process.on("SIGINT", () => {
  cleanup();
  process.exit(1);
});

try {
  await nativeCall({ action: "resolveHwnd" });
  await cdp("Page.enable");
  await cdp("Runtime.enable");
  await nativeCall({ action: "bringFront" });
  await waitFor("window controls DOM attached", () =>
    js(`!!document.getElementById("win-min-btn") && !!document.getElementById("win-max-btn") && !!document.getElementById("win-close-btn")`),
  );
  await sleep(400);

  console.log("\n[A] 原生窗口样式与 Win10 圆角裁剪");
  let info = await nativeCall({ action: "info" });
  console.log("  INFO  native info:", JSON.stringify(info));
  // tao 0.38 intentionally keeps WS_CAPTION for DWM shadow/snap while WM_NCCALCSIZE returns 0,
  // so the true test for "no system title bar" is that client area starts at window outer top.
  check(
    Math.abs(info.topNonClientHeight) <= 1,
    `系统原生标题栏已去除（顶部非客户区高度=${info.topNonClientHeight}px，客户区从窗口顶边开始）`,
    info.styleHex,
  );
  check(
    info.clientLeft === info.left && info.clientTop === info.top && info.clientRight === info.right && info.clientBottom === info.bottom,
    `可视客户区与窗口外框完全重合（四边非客户区均为 0px，无内缩灰带）`,
  );
  check(info.hasThickFrame, "窗口保留可缩放粗边框（WS_THICKFRAME）", info.styleHex);
  check(
    info.rgnType !== 0 && info.cornerInside === false && info.topMidInside === true,
    `非最大化窗口左上角已被小圆角裁切（region=${info.rgnType}, (0,0)在区域内=${info.cornerInside}，顶边中点在区域内=${info.topMidInside}，DPI=${info.dpi}）`,
  );

  const layout = await js(`(() => {
    const min = document.getElementById("win-min-btn").getBoundingClientRect();
    const max = document.getElementById("win-max-btn").getBoundingClientRect();
    const close = document.getElementById("win-close-btn").getBoundingClientRect();
    const actions = document.querySelector(".topbar-buttons").getBoundingClientRect();
    const topbar = document.querySelector(".topbar").getBoundingClientRect();
    const visible = (el) => {
      const r = el.getBoundingClientRect();
      return r.width > 0 && r.height > 0 && getComputedStyle(el).display !== "none" && getComputedStyle(el).visibility !== "hidden";
    };
    return {
      min: { left: min.left, right: min.right, top: min.top, bottom: min.bottom },
      max: { left: max.left, right: max.right, top: max.top, bottom: max.bottom },
      close: { left: close.left, right: close.right, top: close.top, bottom: close.bottom },
      actionsRight: actions.right,
      topbarHeight: topbar.height,
      allVisible: ["win-min-btn","win-max-btn","win-close-btn"].every(id => visible(document.getElementById(id))),
    };
  })()`);
  check(layout.allVisible, "最小化、最大化、关闭三个自绘按钮均真实可见");
  check(
    layout.min.right < layout.max.left && layout.max.right < layout.close.left && layout.close.right <= layout.min.right + 120,
    "三按钮按「最小化 → 最大化 → 关闭」从左到右紧凑排列",
  );
  check(
    layout.min.left >= layout.actionsRight && layout.close.bottom <= Math.ceil(layout.topbarHeight) + 1,
    `三按钮与功能按钮互不重叠（功能区右缘=${Math.round(layout.actionsRight)}，最小化左缘=${Math.round(layout.min.left)}，均在顶栏高度内）`,
  );

  await nativeCall({
    action: "screenshot",
    path: path.join(SCREEN_DIR, "window-chrome-light.png"),
    zoomPath: path.join(SCREEN_DIR, "window-chrome-corner-zoom.png"),
    pad: 24,
  });
  console.log("  INFO  已保存浅色全窗口与左上角圆角放大截图");

  console.log("\n[B] 最小化 → 系统还原");
  await clickSelector("#win-min-btn");
  await waitFor("window minimized (IsIconic=true)", async () => (await nativeCall({ action: "info" })).isIconic);
  check(true, "点击自绘「最小化」按钮后窗口最小化到任务栏（IsIconic=true）");
  info = await nativeCall({ action: "restore" });
  check(!info.isIconic && !info.isZoomed, "窗口还原后保持非最小化、非最大化的原状态");

  console.log("\n[C] 最大化/还原按钮、图标切换、Win10 最大化直角与任务栏避让");
  await clickSelector("#win-max-btn");
  info = await waitFor("window maximized rect applied", async () => {
    const r = await nativeCall({ action: "info" });
    return r.isZoomed && r.width >= (r.workRight - r.workLeft) ? r : null;
  });
  await sleep(120);
  let iconState = await js(`({
    maxFlag: document.documentElement.dataset.maximized,
    restoreVisible: getComputedStyle(document.querySelector(".win-icon-restore")).display !== "none",
    maxVisible: getComputedStyle(document.querySelector(".win-icon-maximize")).display !== "none",
    label: document.getElementById("win-max-btn").getAttribute("aria-label"),
  })`);
  check(iconState.maxFlag === "true" && iconState.restoreVisible && !iconState.maxVisible, "最大化后按钮自动切换为「还原」双框图标");
  console.log("  INFO  maximized native info:", JSON.stringify({ rgnType: info.rgnType, cornerInside: info.cornerInside, isZoomed: info.isZoomed, left: info.left, top: info.top, width: info.width, height: info.height, workLeft: info.workLeft, workTop: info.workTop, workRight: info.workRight, workBottom: info.workBottom }));
  check(info.rgnType === 0 && info.cornerInside === true, "最大化时清除圆角裁剪恢复直角（GetWindowRgn=0）");
  // Check visible client bounds (not GetWindowRect's invisible 8px resize frame) against rcWork.
  check(
    info.clientLeft >= info.workLeft - 1 && info.clientTop >= info.workTop - 1 && info.clientRight <= info.workRight + 1 && info.clientBottom <= info.workBottom + 1,
    `最大化可视客户区精确铺满且不遮挡任务栏（客户区 [${info.clientLeft},${info.clientTop}..${info.clientRight},${info.clientBottom}]，工作区 [${info.workLeft},${info.workTop}..${info.workRight},${info.workBottom}]）`,
  );
  await nativeCall({ action: "screenshot", path: path.join(SCREEN_DIR, "window-chrome-maximized.png"), pad: 0 });

  await clickSelector("#win-max-btn");
  info = await waitFor("window restored with rounded region re-applied", async () => {
    const r = await nativeCall({ action: "info" });
    return !r.isZoomed && !r.isIconic && r.width < (r.workRight - r.workLeft) && r.rgnType !== 0 && r.cornerInside === false ? r : null;
  });
  await sleep(120);
  info = await nativeCall({ action: "info" });
  iconState = await js(`({
    maxFlag: document.documentElement.dataset.maximized,
    restoreVisible: getComputedStyle(document.querySelector(".win-icon-restore")).display !== "none",
    maxVisible: getComputedStyle(document.querySelector(".win-icon-maximize")).display !== "none",
  })`);
  check(!info.isZoomed && iconState.maxFlag === "false" && iconState.maxVisible && !iconState.restoreVisible, "再次点击还原后恢复最大化图标与原尺寸");
  check(info.rgnType !== 0 && info.cornerInside === false, "还原窗口后小圆角裁剪自动恢复");

  console.log("\n[D] 系统外部最大化/还原（Aero Snap / Win+↑ 等价路径）图标同步");
  await nativeCall({ action: "externalMaximize" });
  await waitFor("DOM syncs to maximized after OS maximize", async () =>
    js(`document.documentElement.dataset.maximized === "true" && getComputedStyle(document.querySelector(".win-icon-restore")).display !== "none"`),
  );
  check(true, "未经自定义命令的系统最大化（Win+↑/Aero Snap）也会通过 resize 同步为还原图标");
  await nativeCall({ action: "restore" });
  await waitFor("DOM syncs back to unmaximized after restore", async () =>
    js(`document.documentElement.dataset.maximized === "false"`),
  );
  check(true, "系统还原后按钮同步回最大化图标");

  console.log("\n[E] 顶栏空白双击切换最大化、按住顶栏空白原生拖动");
  const movedInit = await nativeCall({ action: "moveWindow", x: 220, y: 140 });
  await sleep(150);
  console.log("  INFO  after moveWindow:", JSON.stringify({ left: movedInit.left, top: movedInit.top, width: movedInit.width, height: movedInit.height, clientLeft: movedInit.clientLeft, clientTop: movedInit.clientTop, isZoomed: movedInit.isZoomed }));
  const brandPoint = await js(`(() => {
    const el = document.querySelector(".brand-name") || document.querySelector(".brand");
    const r = el.getBoundingClientRect();
    return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
  })()`);
  let sp = await viewportToScreen(brandPoint.x, brandPoint.y);
  await nativeCall({ action: "realDoubleClick", sx: sp.sx, sy: sp.sy });
  info = await waitFor("real OS double-click on topbar maximizes", async () => {
    const r = await nativeCall({ action: "info" });
    return r.isZoomed && r.width >= (r.workRight - r.workLeft) ? r : null;
  });
  check(info.isZoomed, "真实鼠标双击顶栏品牌文字空白处触发最大化");

  // In maximized state, locate the same topbar blank spot (now near screen top-left) and double-click again.
  const brandPointMax = await js(`(() => {
    const el = document.querySelector(".brand-name") || document.querySelector(".brand");
    const r = el.getBoundingClientRect();
    return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
  })()`);
  sp = await viewportToScreen(brandPointMax.x, brandPointMax.y);
  await nativeCall({ action: "realDoubleClick", sx: sp.sx, sy: sp.sy });
  info = await waitFor("real OS double-click restores", async () => {
    const r = await nativeCall({ action: "info" });
    return !r.isZoomed && !r.isIconic && r.width < (r.workRight - r.workLeft) ? r : null;
  });
  check(!info.isZoomed, "最大化后再次真实双击顶栏空白处还原窗口");

  await nativeCall({ action: "moveWindow", x: 220, y: 140 });
  await sleep(150);
  const beforeDrag = await nativeCall({ action: "info" });
  const dragSpot = await js(`(() => {
    const x = Math.round(window.innerWidth * 0.48);
    const y = 24;
    const hit = document.elementFromPoint(x, y);
    return { x, y, hitButton: !!hit?.closest("button, input, a, select, textarea, label"), tag: hit?.tagName || "" };
  })()`);
  check(!dragSpot.hitButton, `拖动起点位于顶栏非交互空白区（命中 ${dragSpot.tag}）`);
  sp = await viewportToScreen(dragSpot.x, dragSpot.y);
  info = await nativeCall({ action: "realDrag", sx: sp.sx, sy: sp.sy, dx: 90, dy: 55 });
  const movedX = info.left - beforeDrag.left;
  const movedY = info.top - beforeDrag.top;
  check(
    Math.abs(movedX - 90) <= 8 && Math.abs(movedY - 55) <= 8,
    `按住顶栏空白拖动窗口跟随鼠标移动（位移 Δx=${movedX}, Δy=${movedY}，期望约 +90/+55）`,
  );

  console.log("\n[F] 深色主题下窗口按钮与圆角");
  await clickSelector("#theme-toggle");
  await sleep(150);
  await clickSelector('[data-theme-mode="dark"]');
  await sleep(450);
  const darkOk = await js(`(() => {
    const close = document.getElementById("win-close-btn").getBoundingClientRect();
    return document.documentElement.dataset.theme === "dark" && close.width > 0 && close.bottom <= 50;
  })()`);
  info = await nativeCall({ action: "info" });
  check(darkOk && info.cornerInside === false, "切换深色主题后自绘按钮与圆角依然正常");
  await nativeCall({
    action: "screenshot",
    path: path.join(SCREEN_DIR, "window-chrome-dark.png"),
    pad: 24,
  });
  await clickSelector("#theme-toggle");
  await sleep(120);
  await clickSelector('[data-theme-mode="light"]');
  await sleep(300);

  console.log("\n[G] 点击自绘「关闭」按钮");
  const closeSignal = process.env.OPAKT_CLOSE_SIGNAL;
  await clickSelector("#win-close-btn");
  if (closeSignal) writeFileSync(closeSignal, "clicked", "utf8");
  console.log("  INFO  已点击 #win-close-btn，交由外层 PowerShell 验证进程优雅退出与 WebView2 子进程清理");
  console.log(`\nWINDOW CHROME CDP ASSERTIONS PASSED: ${passCount}`);

  ws.close();
  cleanup();
} catch (err) {
  console.error(`\nWINDOW CHROME SMOKE FAILED: ${err.message}`);
  cleanup();
  process.exit(1);
}


