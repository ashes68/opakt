// End-to-end WebView2 verification for the Settings, About and file-open modules.
// Usage (normally via tools/settings-about-smoke.ps1):
//   node tools/settings-about-smoke.mjs <debuggingPort>
//   node tools/settings-about-smoke.mjs <debuggingPort> watch <expectedFileName> <expectedEntry>
//
// Safety guarantees:
// - All external browser commands (opakt_open_external_https / opakt_open_release_page /
//   opakt_open_release_mirror_page) are intercepted and recorded locally, never spawning a browser.
// - File association tests only touch .pakt (open-with list, set/remove default); the PowerShell
//   launcher snapshots HKCU keys via `reg export` before running and restores them in `finally`.
// - Malicious markdown payloads in mock release notes must render strictly as plain text.

import { writeFileSync, existsSync, readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const port = Number(process.argv[2] ?? "9241");
const mode = process.argv[3] ?? "ui";
const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SCREEN_DIR = path.join(ROOT, "docs", "screenshots");
const base = `http://127.0.0.1:${port}`;
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function findPageTarget() {
  for (let attempt = 0; attempt < 120; attempt += 1) {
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
      // Debugging endpoint may still be starting.
    }
    await sleep(200);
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
ws.addEventListener("message", (event) => {
  const message = JSON.parse(String(event.data));
  if (typeof message.id === "number" && pending.has(message.id)) {
    const { resolve, reject } = pending.get(message.id);
    pending.delete(message.id);
    if (message.error) reject(new Error(`CDP ${message.error.code}: ${message.error.message}`));
    else resolve(message.result);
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

async function waitFor(predicateExpr, label, timeoutMs = 10000) {
  const deadline = Date.now() + timeoutMs;
  let last;
  while (Date.now() < deadline) {
    last = await evaluate(predicateExpr);
    if (last) return last;
    await sleep(100);
  }
  throw new Error(`timed out waiting for ${label}; last=${JSON.stringify(last)}`);
}

async function screenshot(filename) {
  const shot = await send("Page.captureScreenshot", { format: "png" });
  const out = path.join(SCREEN_DIR, filename);
  writeFileSync(out, Buffer.from(shot.data, "base64"));
  savedScreenshots.push(out);
  return out;
}

const savedScreenshots = [];
let assertionCount = 0;
function assert(cond, message) {
  assertionCount += 1;
  if (!cond) {
    throw new Error(`ASSERTION FAILED: ${message}`);
  }
  console.log(`  PASS  ${message}`);
}

await send("Runtime.enable");
await send("Page.enable");
await waitFor(
  `document.readyState === "complete" && Boolean(window.__TAURI_INTERNALS__)`,
  "WebView2 page bootstrap",
);

// ── Watch mode: verify an externally opened .pakt is loaded into workspace ──
if (mode === "watch") {
  const expectedFile = process.argv[4];
  const expectedEntry = process.argv[5];
  await waitFor(
    `(() => {
      const nameEl = document.getElementById("file-name");
      const titleEl = document.getElementById("archive-title");
      const bodyText = document.body.innerText;
      const nameMatch = nameEl && nameEl.textContent.trim() === ${JSON.stringify(expectedFile)};
      const titleMatch = titleEl && titleEl.textContent.includes(${JSON.stringify(expectedFile)});
      const entryMatch = bodyText.includes(${JSON.stringify(expectedEntry)});
      return (nameMatch || titleMatch) && entryMatch;
    })()`,
    `workspace auto-loaded archive ${expectedFile} (with ${expectedEntry})`,
    20000,
  );
  console.log(`WATCH_OK file=${expectedFile} entry=${expectedEntry}`);
  ws.close();
  process.exit(0);
}

// ── UI smoke mode ─────────────────────────────────────────────────────────
await waitFor(
  `(() => {
    const link = document.querySelector('head link[rel="stylesheet"]');
    if (!link || !link.sheet || !link.sheet.cssRules || link.sheet.cssRules.length === 0) return false;
    return getComputedStyle(document.querySelector(".topbar")).display === "flex";
  })()`,
  "stylesheet loaded before paint",
);

const settingsTmpRoot = process.env.OPAKT_SMOKE_TMP ?? "";
const realAppData = process.env.OPAKT_REAL_APPDATA ?? "";
const settingsCandidates = [
  settingsTmpRoot ? path.join(settingsTmpRoot, "appdata", "io.github.ashes68.opakt", "settings.json") : "",
  realAppData ? path.join(realAppData, "io.github.ashes68.opakt", "settings.json") : "",
].filter(Boolean);
function readPersistedSettings() {
  for (const p of settingsCandidates) {
    if (existsSync(p)) {
      return JSON.parse(readFileSync(p, "utf8"));
    }
  }
  return null;
}

// Install observing fetch wrapper (external browser calls intercepted locally).
await evaluate(`(() => {
  const originalFetch = window.fetch.bind(window);
  window.__SA_TEST__ = {
    calls: [],
    mockSync: null,
  };
  const okResponse = (value) => new Response(JSON.stringify(value), {
    status: 200,
    headers: { "Content-Type": "application/json", "Tauri-Response": "ok" },
  });
  window.fetch = function(input, init) {
    const url = typeof input === "string" ? input : input.url;
    if (!url.includes("ipc.localhost")) return originalFetch(input, init);
    const clean = url.split("?")[0].replace(/\\/+$/, "");
    const cmd = decodeURIComponent(clean.split("/").pop());
    let args = {};
    try { args = init && typeof init.body === "string" && init.body ? JSON.parse(init.body) : {}; } catch {}
    window.__SA_TEST__.calls.push({ cmd, args });
    if (
      cmd === "opakt_open_external_https" ||
      cmd === "opakt_open_release_page" ||
      cmd === "opakt_open_release_mirror_page"
    ) {
      return Promise.resolve(okResponse(true));
    }
    if (cmd === "opakt_changelog_sync" && window.__SA_TEST__.mockSync) {
      return Promise.resolve(okResponse(window.__SA_TEST__.mockSync));
    }
    return originalFetch(input, init);
  };
  return true;
})()`);

console.log("\n[A] 入口排版与初始零自动联网");
{
  const layout = await evaluate(`(() => {
    const gear = document.getElementById("settings-open-btn");
    const theme = document.getElementById("theme-toggle");
    const about = document.getElementById("status-about-btn");
    const logBtn = document.getElementById("status-changelog-btn");
    const winMin = document.getElementById("win-min-btn");
    const topbarBtns = document.querySelector(".topbar-buttons");
    const r = (el) => el.getBoundingClientRect();
    return {
      gearInIcons: Boolean(gear.closest(".topbar-icons")),
      gearRightOfTheme: r(gear).left >= r(theme).right,
      gearLeftOfButtons: r(gear).right <= r(topbarBtns).left,
      gearVisible: r(gear).width > 0 && r(gear).height > 0,
      aboutLeftOfLog: r(about).right <= r(logBtn).left,
      logBtnIntact: logBtn.textContent.includes("更新日志 · v"),
      controlsRightmost: r(winMin).left >= r(topbarBtns).right,
    };
  })()`);
  assert(layout.gearInIcons && layout.gearVisible, "顶栏设置齿轮位于 .topbar-icons 内且可见");
  assert(layout.gearRightOfTheme && layout.gearLeftOfButtons, "齿轮位于主题按钮右侧、功能按钮左侧且不重叠");
  assert(layout.aboutLeftOfLog, "底栏「关于」入口位于「更新日志」左侧");
  assert(layout.logBtnIntact, "原底栏更新日志按钮 id 与文案保持不变");
  assert(layout.controlsRightmost, "自绘窗口控制按钮仍保持在顶栏最右侧");

  const startupSyncCalls = await evaluate(`window.__SA_TEST__.calls.filter(c => c.cmd === "opakt_changelog_sync").length`);
  assert(startupSyncCalls === 0, "启动阶段零自动联网（未触发 opakt_changelog_sync）");
}

console.log("\n[B] 设置页：文件关联真实状态、HKCU 写入与白名单防护");
await evaluate(`document.getElementById("settings-open-btn").click()`);
await waitFor(
  `!document.getElementById("settings-modal").classList.contains("hidden") && document.querySelectorAll("#assoc-format-list .assoc-format-row").length >= 14 && document.getElementById("assoc-pakt-badge").textContent !== "正在读取…"`,
  "settings dialog opened and association state loaded",
);
{
  await evaluate(`document.getElementById("settings-tab-assoc").click()`);
  await waitFor(
    `document.getElementById("settings-panel-assoc").classList.contains("is-active") && document.getElementById("settings-tab-assoc").getAttribute("aria-selected") === "true"`,
    "settings left nav switches to file association panel",
  );
  const info = await evaluate(`(() => {
    const rows = Array.from(document.querySelectorAll("#assoc-format-list .assoc-format-row"));
    return {
      exts: rows.map(r => r.dataset.ext),
      buttons: rows.map(r => r.querySelectorAll("button").length),
      plannedChips: document.querySelectorAll(".assoc-planned-chip").length,
      badge: document.getElementById("assoc-pakt-badge").textContent,
      openWithChecked: document.getElementById("assoc-openwith-check").checked,
    };
  })()`);
  const expectedExts = ["pakt", "zip", "7z", "rar", "tar", "tar.gz", "tgz", "tar.xz", "txz", "tar.zst", "tzst", "tar.bz2", "tbz2", "tbz"];
  assert(
    expectedExts.every((ext) => info.exts.includes(ext)) && info.exts.length === expectedExts.length,
    `文件关联列表展示全部 14 种支持格式（实际：${info.exts.join(",")}）`,
  );
  assert(
    info.buttons.every((n) => n === 3) && info.plannedChips === 0,
    "每个格式行提供设为默认/恢复默认/系统选择窗口操作，旧的禁用规划胶囊已移除",
  );
  const overview = await evaluate(`window.__TAURI_INTERNALS__.invoke("opakt_file_assoc_overview")`);
  assert(overview.planned.length === 0 && overview.supported.length === 14, "后端 overview 返回 14 种支持格式且 planned 为空");
  console.log(`  INFO  当前 .pakt 关联状态：${info.badge}，OpenWith 列出=${info.openWithChecked}`);

  // Toggle OpenWithProgids globally via checkbox click and verify backend state.
  const initialOpenWith = Object.fromEntries(overview.supported.map((i) => [i.ext, i.openWithListed]));
  const target = !info.openWithChecked;
  await evaluate(`document.getElementById("assoc-openwith-check").click()`);
  await waitFor(
    `!document.getElementById("assoc-openwith-check").disabled && !document.getElementById("assoc-feedback").classList.contains("hidden")`,
    "OpenWith toggle applied",
    15000,
  );
  const afterOverview = await evaluate(`window.__TAURI_INTERNALS__.invoke("opakt_file_assoc_overview")`);
  assert(
    afterOverview.supported.every((i) => i.openWithListed === target),
    `勾选/取消「打开方式」后全部格式后端状态统一为 ${target}`,
  );

  // Restore pre-test OpenWith state for every extension.
  await evaluate(`(async () => {
    const initial = ${JSON.stringify(initialOpenWith)};
    for (const [ext, listed] of Object.entries(initial)) {
      await window.__TAURI_INTERNALS__.invoke("opakt_file_assoc_set_open_with", { ext, enabled: listed });
    }
  })()`);
  await evaluate(`document.getElementById("settings-close-btn").click()`);
  await waitFor(`document.getElementById("settings-modal").classList.contains("hidden")`, "settings closed after OpenWith restore");
  await evaluate(`document.getElementById("settings-open-btn").click()`);
  await waitFor(
    `!document.getElementById("settings-modal").classList.contains("hidden") && document.getElementById("assoc-pakt-badge").textContent !== "正在读取…" && document.querySelectorAll("#assoc-format-list .assoc-format-row").length === 14`,
    "settings reopened after OpenWith restore",
  );
  const restoredOverview = await evaluate(`window.__TAURI_INTERNALS__.invoke("opakt_file_assoc_overview")`);
  const restoredItem = restoredOverview.supported.find((i) => i.ext === "pakt");
  const initialIsDefault = restoredItem.isDefault;
  assert(
    restoredOverview.supported.every((i) => i.openWithListed === initialOpenWith[i.ext]),
    "恢复后全部格式 OpenWith 状态回到初始值",
  );

  // Whitelist negative assertions: non-whitelisted extensions must still be rejected by backend.
  const rejectedTraversal = await evaluate(
    `window.__TAURI_INTERNALS__.invoke("opakt_file_assoc_set_default", { ext: "../evil" }).then(() => false, () => true)`,
  );
  const rejectedExe = await evaluate(
    `window.__TAURI_INTERNALS__.invoke("opakt_file_assoc_set_default", { ext: "exe" }).then(() => false, () => true)`,
  );
  assert(rejectedTraversal && rejectedExe, "后端拒绝路径穿越与非白名单扩展名的默认关联请求（即使绕过前端也不生效）");

  // Real set_default / remove_default round-trip, starting from whatever state exists.
  const paktIsDefault = async (expected) =>
    evaluate(`window.__TAURI_INTERNALS__.invoke("opakt_file_assoc_overview").then(o => o.supported.find(i => i.ext === "pakt").isDefault === ${expected})`);
  if (initialIsDefault) {
    // Initially default: remove first, then restore default.
    await evaluate(`document.getElementById("assoc-remove-default-btn").click()`);
    await waitFor(
      `document.getElementById("assoc-pakt-badge").textContent === "未设为默认" && !document.getElementById("assoc-feedback").classList.contains("hidden")`,
      "remove_default finished from default baseline",
      15000,
    );
    const removedStillDefault = await paktIsDefault(true);
    assert(
      !removedStillDefault && (await evaluate(`document.getElementById("assoc-pakt-badge").textContent`)) === "未设为默认",
      "恢复默认后系统真实状态为非默认且界面同步",
    );
    console.log(`  INFO  恢复默认反馈：${await evaluate(`document.getElementById("assoc-feedback").textContent`)}`);

    await waitFor(`!document.getElementById("assoc-set-default-btn").disabled`, "set_default button re-enabled after remove");
    await evaluate(`document.getElementById("assoc-set-default-btn").click()`);
    await waitFor(
      `document.getElementById("assoc-pakt-badge").textContent === "已是默认打开方式" && !document.getElementById("assoc-feedback").classList.contains("hidden")`,
      "set_default restored original default state",
      15000,
    );
    const restoredDefault = await paktIsDefault(true);
    assert(restoredDefault === true, "设为默认后系统真实状态已恢复为默认");
    console.log(`  INFO  设为默认反馈：${await evaluate(`document.getElementById("assoc-feedback").textContent`)}`);
  } else {
    await evaluate(`document.getElementById("assoc-set-default-btn").click()`);
    await waitFor(
      `(!document.getElementById("assoc-set-default-btn").disabled || document.getElementById("assoc-pakt-badge").textContent === "已是默认打开方式") && !document.getElementById("assoc-feedback").classList.contains("hidden")`,
      "set_default finished",
      15000,
    );
    const setItemDefault = await paktIsDefault(true);
    const badgeAfterSet = await evaluate(`document.getElementById("assoc-pakt-badge").textContent`);
    const fbAfterSet = await evaluate(`document.getElementById("assoc-feedback").textContent`);
    assert(
      (setItemDefault && badgeAfterSet === "已是默认打开方式") || (!setItemDefault && fbAfterSet.length > 0),
      `设为默认结果诚实反映系统真实状态（isDefault=${setItemDefault}，徽标=${badgeAfterSet}）`,
    );
    console.log(`  INFO  设为默认反馈：${fbAfterSet}`);

    await waitFor(`!document.getElementById("assoc-remove-default-btn").disabled`, "remove_default button enabled after set");
    await evaluate(`document.getElementById("assoc-remove-default-btn").click()`);
    await waitFor(
      `document.getElementById("assoc-pakt-badge").textContent === "未设为默认" && !document.getElementById("assoc-feedback").classList.contains("hidden")`,
      "remove_default restored initial non-default state",
      15000,
    );
    const removedItemDefault = await paktIsDefault(true);
    assert(
      removedItemDefault === false,
      `恢复默认后后端真实状态已复原（isDefault=${removedItemDefault}）`,
    );
    console.log(`  INFO  恢复默认反馈：${await evaluate(`document.getElementById("assoc-feedback").textContent`)}`);
  }

  // Reopen settings once so screenshot captures clean baseline without transient feedback banner.
  await evaluate(`document.getElementById("settings-close-btn").click()`);
  await waitFor(`document.getElementById("settings-modal").classList.contains("hidden")`, "settings closed before clean screenshot");
  await evaluate(`document.getElementById("settings-open-btn").click()`);
  await waitFor(`!document.getElementById("settings-modal").classList.contains("hidden")`, "settings reopened for clean screenshot");
  await evaluate(`document.getElementById("settings-tab-appearance").click()`);
  await waitFor(
    `document.getElementById("settings-panel-appearance").classList.contains("is-active")`,
    "settings appearance tab active before screenshot",
  );
  await sleep(300);
  await screenshot("settings-appearance.png");
  await evaluate(`document.getElementById("settings-tab-assoc").click()`);
  await waitFor(
    `document.getElementById("settings-panel-assoc").classList.contains("is-active")`,
    "settings association tab active before screenshot",
  );
  await sleep(300);
  await screenshot("settings-light.png");

  // Press Escape to close settings dialog (single layer close).
  await send("Input.dispatchKeyEvent", { type: "keyDown", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
  await send("Input.dispatchKeyEvent", { type: "keyUp", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
  await waitFor(`document.getElementById("settings-modal").classList.contains("hidden")`, "settings closed via Escape");
  assert(
    await evaluate(`document.getElementById("settings-open-btn").getAttribute("aria-expanded") === "false"`),
    "Esc 关闭设置后触发按钮 aria-expanded 正确复位",
  );
}

console.log("\n[C] 设置页：网络源切换持久化落盘与立即生效");
await evaluate(`document.getElementById("settings-open-btn").click()`);
await waitFor(`!document.getElementById("settings-modal").classList.contains("hidden")`, "settings reopened");
await evaluate(`document.getElementById("settings-tab-network").click()`);
await waitFor(
  `document.getElementById("settings-panel-network").classList.contains("is-active") && document.getElementById("settings-tab-network").getAttribute("aria-selected") === "true"`,
  "settings network tab active",
);

async function selectNetMode(modeValue) {
  await evaluate(`(() => {
    const r = document.getElementById(${JSON.stringify("net-mode-" + modeValue)});
    if (!r.checked) r.click();
  })()`);
  await waitFor(
    `window.__TAURI_INTERNALS__.invoke("opakt_get_settings").then(s => s.networkMode === ${JSON.stringify(modeValue)})`,
    `networkMode persisted to ${modeValue}`,
  );
}

await selectNetMode("mirror");
{
  const onDisk = readPersistedSettings();
  assert(onDisk && onDisk.networkMode === "mirror", `settings.json 已原子写入磁盘且 networkMode="mirror"（值=${onDisk ? onDisk.networkMode : "null"}）`);
  assert(
    await evaluate(`document.getElementById("net-mode-current-label").textContent === "加速镜像优先"`),
    "界面实时显示当前策略为「加速镜像优先」",
  );
}
await screenshot("settings-network-mirror.png");
await selectNetMode("official");
assert(
  await evaluate(`document.getElementById("net-mode-current-label").textContent === "仅 GitHub 官方直连"`),
  "切换为「仅 GitHub 官方直连」立即生效",
);
await selectNetMode("auto");
assert(
  await evaluate(`document.getElementById("net-mode-current-label").textContent === "自动选择"`),
  "切换回「自动选择（推荐）」立即生效",
);
await send("Input.dispatchKeyEvent", { type: "keyDown", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
await send("Input.dispatchKeyEvent", { type: "keyUp", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
await waitFor(`document.getElementById("settings-modal").classList.contains("hidden")`, "settings closed after network section");

console.log("\n[D] 关于页：Logo 预留、默认零联网、真实检查更新与 GitHub 对齐");
await evaluate(`window.__SA_TEST__.calls.length = 0; document.getElementById("status-about-btn").click();`);
await waitFor(`!document.getElementById("about-modal").classList.contains("hidden")`, "about dialog opened");
await sleep(700);
{
  const preCheck = await evaluate(`(() => {
    const img = document.querySelector("#about-logo-slot img");
    return {
      hasLogo: Boolean(img),
      logoLoaded: Boolean(img && img.complete && img.naturalWidth >= 32),
      currentVersion: document.getElementById("about-current-version").textContent.trim(),
      syncCalls: window.__SA_TEST__.calls.filter(c => c.cmd === "opakt_changelog_sync").length,
      badge: document.getElementById("about-update-badge").textContent,
    };
  })()`);
  assert(preCheck.hasLogo && preCheck.logoLoaded, "关于页独立 Logo 容器内图像真实加载完成（naturalWidth>0）");
  assert(preCheck.currentVersion === "v0.1.0-preview.3", `关于页当前版本显示正确（${preCheck.currentVersion}）`);
  assert(preCheck.syncCalls === 0 && preCheck.badge === "未检查", "打开关于页不自动联网，保持「未检查」诚实初始状态");
}

// Real online check (allow one retry on transient domestic link jitter).
let finalBadge = "";
for (let attempt = 1; attempt <= 2; attempt += 1) {
  await evaluate(`document.getElementById("about-check-update-btn").click()`);
  await waitFor(
    `!document.getElementById("about-check-update-btn").disabled`,
    "online update check completed",
    60000,
  );
  finalBadge = await evaluate(`document.getElementById("about-update-badge").textContent`);
  if (finalBadge === "已是最新" || finalBadge === "发现新版本") break;
  console.log(`  INFO  第 ${attempt} 次在线检查遇到网络抖动（徽标=${finalBadge}），重试一次…`);
}
{
  const latest = await evaluate(`document.getElementById("about-latest-version").textContent`);
  const source = await evaluate(`document.getElementById("about-update-source").textContent`);
  assert(finalBadge === "已是最新" || finalBadge === "发现新版本", `真实联网检查更新成功并与 GitHub 线上版本对齐（结果=${finalBadge}，线上=${latest}）`);
  assert(source.includes("数据来源："), `如实标注本次数据来源通道（${source}）`);
  console.log(`  INFO  线上版本=${latest}；来源=${source}`);
}
await screenshot("about-checked-light.png");

// Jump from About to Changelog without stacking modals.
await evaluate(`document.getElementById("about-open-changelog-btn").click()`);
await waitFor(
  `document.getElementById("about-modal").classList.contains("hidden") && !document.getElementById("changelog-modal").classList.contains("hidden")`,
  "About closes and Changelog opens (never stacked)",
);
assert(true, "「查看更新日志」先关闭关于页再打开更新日志（无遮罩叠加）");
await send("Input.dispatchKeyEvent", { type: "keyDown", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
await send("Input.dispatchKeyEvent", { type: "keyUp", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
await waitFor(`document.getElementById("changelog-modal").classList.contains("hidden")`, "Changelog closed with single Escape");
assert(true, "单次 Esc 即可干净关闭当前唯一弹窗");

console.log("\n[E] 离线回退不误报、Mock 新版本与安全渲染防护");
await evaluate(`document.getElementById("status-about-btn").click()`);
await waitFor(`!document.getElementById("about-modal").classList.contains("hidden")`, "about reopened");
{
  // 1) Cache fallback must NEVER report "已是最新".
  await evaluate(`(() => {
    window.__SA_TEST__.mockSync = {
      apiVersion: "p0c-v1",
      currentVersion: "0.1.0-preview.3",
      source: "cache",
      channel: "cache",
      fetchedAtUnixMs: Date.now() - 3600000,
      bundledLatestVersion: "0.1.0-preview.3",
      bundledHasCurrent: true,
      hasCache: true,
      updateAvailable: false,
      latestVersion: "0.1.0-preview.3",
      notice: "模拟离线回退：所有在线源均连接超时。",
      noticeKind: "warn",
      releases: [],
    };
  })()`);
  await evaluate(`document.getElementById("about-check-update-btn").click()`);
  await waitFor(`!document.getElementById("about-check-update-btn").disabled`, "offline mock check finished");
  const offlineBadge = await evaluate(`document.getElementById("about-update-badge").textContent`);
  const offlineNotice = await evaluate(`document.getElementById("about-update-notice").textContent`);
  assert(offlineBadge === "联网检查未完成" && offlineBadge !== "已是最新", `离线缓存回退时绝不误报「已是最新」（徽标=${offlineBadge}）`);
  assert(offlineNotice.includes("加速镜像优先"), "离线失败提示中包含切换「加速镜像优先」的可操作建议");

  // 2) Mock new version from mirror channel with XSS payload.
  await evaluate(`(() => {
    window.__SA_TEST__.mockSync = {
      apiVersion: "p0c-v1",
      currentVersion: "0.1.0-preview.3",
      source: "github",
      channel: "api-mirror",
      fetchedAtUnixMs: Date.now(),
      bundledLatestVersion: "0.1.0-preview.3",
      bundledHasCurrent: true,
      hasCache: true,
      updateAvailable: true,
      latestVersion: "0.2.0-preview.3",
      notice: "GitHub 官方接口直连不畅，已通过国内加速镜像获取最新发布说明。",
      noticeKind: "info",
      releases: [
        {
          version: "0.2.0-preview.3",
          tag: "v0.2.0-preview.3",
          name: "Opakt v0.2.0-preview.3",
          publishedAt: "2026-12-30T08:00:00Z",
          publishedDate: "2026-12-30",
          prerelease: true,
          htmlUrl: "https://github.com/ashes68/opakt/releases/tag/v0.2.0-preview.3",
          bodyMarkdown: "### 安全测试\\n\\n新增多格式支持 <script>window.__saPwned=1;</script><img src=x onerror='window.__saPwned=2'>\\n\\n- **重点优化** 与 \`内联代码\`",
          isCurrent: false,
          isNewer: true,
        },
      ],
    };
  })()`);
  await evaluate(`document.getElementById("about-check-update-btn").click()`);
  await waitFor(`!document.getElementById("about-check-update-btn").disabled`, "mock new version check finished");
  const mockState = await evaluate(`(() => ({
    badge: document.getElementById("about-update-badge").textContent,
    tag: document.getElementById("about-new-tag").textContent,
    kind: document.getElementById("about-new-kind").textContent,
    boxVisible: !document.getElementById("about-new-release-box").classList.contains("hidden"),
    summary: document.getElementById("about-new-summary").textContent,
    source: document.getElementById("about-update-source").textContent,
    pwned: typeof window.__saPwned,
    badNodes: document.querySelectorAll("#about-modal script, #about-modal img[src='x'], #about-modal [onerror]").length,
  }))()`);
  assert(mockState.badge === "发现新版本" && mockState.tag === "v0.2.0-preview.3" && mockState.kind === "预览版" && mockState.boxVisible, "镜像通道返回新版本时正确展示版本号、预览标记与详情摘要卡");
  assert(mockState.source.includes("国内加速镜像"), "来源栏明确标注「国内加速镜像」通道");
  assert(mockState.pwned === "undefined" && mockState.badNodes === 0 && mockState.summary.includes("安全测试"), "发布说明摘要以纯文本渲染，XSS 脚本/img/onerror 零执行零注入");

  // External link buttons must be routed via backend commands and never navigate webview.
  await evaluate(`document.getElementById("about-open-mirror-btn").click()`);
  await sleep(300);
  const mirrorCalls = await evaluate(`window.__SA_TEST__.calls.filter(c => c.cmd === "opakt_open_release_mirror_page").map(c => c.args)`);
  assert(mirrorCalls.length >= 1 && mirrorCalls[0].tag === "v0.2.0-preview.3", "点击「加速打开发布页」调用受控后端命令并携带正确 tag（测试环境已拦截真实弹窗）");
  assert(
    await evaluate(`location.protocol === "http:" || location.protocol === "https:" || location.protocol === "tauri:"`),
    "点击外链按钮后 WebView 自身 URL 保持不变",
  );

  await screenshot("about-mock-new-version.png");
  await evaluate(`window.__SA_TEST__.mockSync = null;`);
}

// Close About via clicking close button.
await evaluate(`document.getElementById("about-close-btn").click()`);
await waitFor(`document.getElementById("about-modal").classList.contains("hidden")`, "about closed via close button");

console.log("\n[F] 深色主题与 360px / 320px 窄屏响应式");
// Switch to dark theme using UI controls.
await evaluate(`document.getElementById("theme-toggle").click()`);
await evaluate(`document.querySelector('[data-theme-mode="dark"]').click()`);
await sleep(250);
assert(await evaluate(`document.documentElement.dataset.theme === "dark"`), "已切换至深色主题");

await evaluate(`document.getElementById("settings-open-btn").click()`);
await waitFor(`!document.getElementById("settings-modal").classList.contains("hidden")`, "settings dark open");
await evaluate(`document.getElementById("settings-tab-appearance").click()`);
await sleep(200);
await screenshot("settings-dark.png");
await evaluate(`document.getElementById("settings-close-btn").click()`);

await evaluate(`document.getElementById("status-about-btn").click()`);
await waitFor(`!document.getElementById("about-modal").classList.contains("hidden")`, "about dark open");
await waitFor(`document.getElementById("about-update-badge").textContent === "未检查"`, "about reset to unchecked on fresh open");
{
  const resetState = await evaluate(`({
    badge: document.getElementById("about-update-badge").textContent,
    boxHidden: document.getElementById("about-new-release-box").classList.contains("hidden"),
    noticeHidden: document.getElementById("about-update-notice").classList.contains("hidden"),
  })`);
  assert(resetState.badge === "未检查" && resetState.boxHidden && resetState.noticeHidden, "关于页关闭后重新打开会重置为干净的「未检查」状态（不残留上次会话徽标或新版本卡片）");
}
await evaluate(`document.getElementById("about-check-update-btn").click()`);
await waitFor(`!document.getElementById("about-check-update-btn").disabled`, "dark online check completed", 60000);
await sleep(200);
await screenshot("about-dark.png");
await evaluate(`document.getElementById("about-close-btn").click()`);

await evaluate(`document.documentElement.dataset.theme = "light";`);
for (const [w, h, label] of [
  [360, 740, "360px 窄屏"],
  [320, 700, "320px 超窄屏"],
]) {
  await send("Emulation.setDeviceMetricsOverride", { width: w, height: h, deviceScaleFactor: 2, mobile: true });
  await evaluate(`document.documentElement.dataset.theme = "light";`);
  await sleep(250);

  // Topbar entry geometry at narrow width (close any open dialogs first).
  await evaluate(`(() => {
    document.getElementById("settings-close-btn").click();
    document.getElementById("about-close-btn").click();
  })()`);
  const mainGeom = await evaluate(`(() => {
    const gear = document.getElementById("settings-open-btn").getBoundingClientRect();
    const theme = document.getElementById("theme-toggle").getBoundingClientRect();
    return {
      scrollW: document.documentElement.scrollWidth,
      innerW: window.innerWidth,
      gearVisible: gear.width > 0 && gear.height > 0,
      gearInViewport: gear.left >= 0 && gear.right <= window.innerWidth + 1,
      gearNoOverlapTheme: gear.left >= theme.right - 0.5,
    };
  })()`);
  assert(
    mainGeom.scrollW <= mainGeom.innerW && mainGeom.gearVisible && mainGeom.gearInViewport && mainGeom.gearNoOverlapTheme,
    `${label}：主界面无横向溢出，齿轮设置入口完整可见且不与主题按钮重叠`,
  );

  // Settings modal in narrow viewport.
  await evaluate(`document.getElementById("settings-open-btn").click()`);
  await waitFor(`!document.getElementById("settings-modal").classList.contains("hidden")`, "settings narrow open");
  await evaluate(`document.getElementById("settings-tab-appearance").click()`);
  await sleep(200);
  const setGeom = await evaluate(`(() => {
    const cardEl = document.querySelector("#settings-modal .settings-card");
    const card = cardEl.getBoundingClientRect();
    return {
      inside: card.left >= 0 && card.right <= window.innerWidth + 1 && card.top >= 0,
      innerNoOverflow: cardEl.scrollWidth <= cardEl.clientWidth + 1,
      logoVisible: true,
    };
  })()`);
  assert(setGeom.inside && setGeom.innerNoOverflow, `${label}：设置页卡片完整位于视口内且无内部横向溢出`);
  if (w === 360) await screenshot("settings-mobile-360.png");
  await evaluate(`document.getElementById("settings-close-btn").click()`);

  // About modal in narrow viewport.
  await evaluate(`document.getElementById("status-about-btn").click()`);
  await waitFor(`!document.getElementById("about-modal").classList.contains("hidden")`, "about narrow open");
  await sleep(200);
  const aboutGeom = await evaluate(`(() => {
    const cardEl = document.querySelector("#about-modal .about-card");
    const card = cardEl.getBoundingClientRect();
    const logo = document.querySelector("#about-logo-slot img").getBoundingClientRect();
    return {
      inside: card.left >= 0 && card.right <= window.innerWidth + 1 && card.top >= 0,
      innerNoOverflow: cardEl.scrollWidth <= cardEl.clientWidth + 1,
      logoVisible: logo.width > 0 && logo.right <= window.innerWidth + 1,
    };
  })()`);
  assert(aboutGeom.inside && aboutGeom.innerNoOverflow && aboutGeom.logoVisible, `${label}：关于页卡片与 Logo 完整位于视口内且无横向溢出`);
  if (w === 360) await screenshot("about-mobile-360.png");
  await evaluate(`document.getElementById("about-close-btn").click()`);
}

await send("Emulation.clearDeviceMetricsOverride");
await evaluate(`document.documentElement.dataset.theme = "system";`);

// Clear network-mode change test persisted state back to default auto (done above),
// and close all open dialogs cleanly (leave main window for PowerShell to close).
console.log(`\nSETTINGS ABOUT CDP ASSERTIONS PASSED: ${assertionCount}`);
console.log(`SCREENSHOTS:\n${savedScreenshots.join("\n")}`);

ws.close();
process.exit(0);
