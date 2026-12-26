// End-to-end WebView2 verification for the version & release-notes module.
// Combines real Rust IPC (app version, local snapshot, WinHTTP sync, cache clear)
// with deterministic UI mock states for XSS/adversarial Markdown and narrow viewports.
//
// Safety guarantees:
// - Window.fetch wrapper NEVER opens real external browsers: opakt_open_external_https and
//   opakt_open_release_page are recorded and answered locally.
// - Smoke launcher passes an isolated WEBVIEW2_USER_DATA_FOLDER, so localStorage theme changes
//   do not touch the user's real Opakt profile.
// - Any on-disk changelog-cache-v1.json created during sync is cleaned up (or pre-existing bytes
//   restored) by the caller in a finally block.
//
// Usage (normally via tools/changelog-smoke.ps1):
//   node tools/changelog-smoke.mjs <debuggingPort>

import { writeFileSync, existsSync, readFileSync, mkdirSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const port = Number(process.argv[2] ?? "9237");
const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SCREEN_DIR = path.join(ROOT, "docs", "screenshots");
mkdirSync(SCREEN_DIR, { recursive: true });

const tmpRoot = process.env.OPAKT_SMOKE_TMP ?? "";
const realAppData = process.env.OPAKT_REAL_APPDATA ?? process.env.APPDATA ?? "";
const cacheCandidates = [
  tmpRoot ? path.join(tmpRoot, "appdata", "io.github.ashes68.opakt", "changelog", "changelog-cache-v1.json") : "",
  realAppData ? path.join(realAppData, "io.github.ashes68.opakt", "changelog", "changelog-cache-v1.json") : "",
].filter(Boolean);

function findExistingCacheFile() {
  for (const p of cacheCandidates) {
    if (existsSync(p)) return p;
  }
  return null;
}

const base = `http://127.0.0.1:${port}`;
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function findPageTarget() {
  for (let attempt = 0; attempt < 100; attempt += 1) {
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

async function waitFor(predicateExpr, label, timeoutMs = 8000) {
  const deadline = Date.now() + timeoutMs;
  let last;
  while (Date.now() < deadline) {
    last = await evaluate(predicateExpr);
    if (last) return last;
    await sleep(80);
  }
  throw new Error(`timed out waiting for ${label}; last=${JSON.stringify(last)}`);
}

async function screenshot(filename) {
  const shot = await send("Page.captureScreenshot", { format: "png" });
  const out = path.join(SCREEN_DIR, filename);
  writeFileSync(out, Buffer.from(shot.data, "base64"));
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
await waitFor(
  `(() => {
    const link = document.querySelector('head link[rel="stylesheet"]');
    if (!link || !link.sheet || !link.sheet.cssRules || link.sheet.cssRules.length === 0) return false;
    const topbar = document.querySelector(".topbar");
    return Boolean(topbar) && getComputedStyle(topbar).display === "flex";
  })()`,
  "stylesheet <link> loaded and layout CSS applied",
);
{
  const cssState = await evaluate(`(() => {
    const links = Array.from(document.querySelectorAll('head link[rel="stylesheet"]'));
    const modal = document.getElementById("changelog-modal");
    const visibleHiddenCount = Array.from(document.querySelectorAll(".hidden"))
      .filter((el) => getComputedStyle(el).display !== "none").length;
    return {
      linkCount: links.length,
      rulesLoaded: links.some((l) => l.sheet && l.sheet.cssRules && l.sheet.cssRules.length > 0),
      modalDisplay: modal ? getComputedStyle(modal).display : null,
      topbarDisplay: getComputedStyle(document.querySelector(".topbar")).display,
      visibleHiddenCount,
    };
  })()`);
  assert(cssState.linkCount >= 1 && cssState.rulesLoaded, "样式表通过 <head> <link rel=stylesheet> 加载且 CSSOM 规则已就绪");
  assert(
    cssState.topbarDisplay === "flex" && cssState.modalDisplay === "none" && cssState.visibleHiddenCount === 0,
    `首屏无裸 HTML 排版（topbar=${cssState.topbarDisplay}, modal=${cssState.modalDisplay}, 可见的 .hidden 数=${cssState.visibleHiddenCount}）`,
  );
}
await waitFor(
  `document.getElementById("version-badge-btn")?.textContent === "v0.1.0-preview.2"`,
  "version badge populated from opakt_app_version",
);
await sleep(400);

// Install observing IPC wrapper (never opens external browser; records everything else).
await evaluate(`(() => {
  const originalFetch = window.fetch.bind(window);
  window.__CL_TEST__ = {
    calls: [],
    mockLocal: null,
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
    window.__CL_TEST__.calls.push({ cmd, args });
    if (cmd === "opakt_open_external_https" || cmd === "opakt_open_release_page") {
      return Promise.resolve(okResponse(true));
    }
    if (cmd === "opakt_changelog_local" && window.__CL_TEST__.mockLocal) {
      return Promise.resolve(okResponse(window.__CL_TEST__.mockLocal));
    }
    if (cmd === "opakt_changelog_sync" && window.__CL_TEST__.mockSync) {
      return Promise.resolve(okResponse(window.__CL_TEST__.mockSync));
    }
    return originalFetch(input, init);
  };
  return true;
})()`);

console.log("\n[A] 启动与版本号展示（真实后端）");
const startupCalls = await evaluate(`window.__CL_TEST__.calls.map(c => c.cmd)`);
assert(!startupCalls.includes("opakt_changelog_sync"), "启动阶段零自动联网（未调用 opakt_changelog_sync）");
assert(
  (await evaluate(`document.getElementById("status-changelog-btn").textContent`)).includes("更新日志 · v0.1.0-preview.2"),
  "状态栏显示「更新日志 · v0.1.0-preview.2」入口",
);
assert(
  await evaluate(`document.getElementById("error-banner").classList.contains("hidden")`),
  "启动后全局 #error-banner 保持隐藏",
);

console.log("\n[B] 离线打开与随包内置快照（真实后端）");
await evaluate(`document.getElementById("version-badge-btn").click()`);
await waitFor(
  `!document.getElementById("changelog-modal").classList.contains("hidden") && document.querySelectorAll("#changelog-nav-list .changelog-nav-item").length === 2`,
  "changelog modal opens with 2 bundled releases",
);
await sleep(150);

const openCalls = await evaluate(`window.__CL_TEST__.calls.map(c => c.cmd)`);
assert(openCalls.includes("opakt_changelog_local"), "打开弹窗读取本地快照（opakt_changelog_local）");
assert(!openCalls.includes("opakt_changelog_sync"), "打开弹窗仍未触发任何联网同步（离线零请求）");
assert(
  (await evaluate(`document.getElementById("changelog-source-badge").dataset.source`)) === "bundled",
  "来源徽标诚实标注「随包内置」（bundled）",
);
const badgeText = await evaluate(`document.querySelector("#changelog-nav-list .changelog-nav-item").textContent`);
assert(badgeText.includes("v0.1.0-preview.2") && badgeText.includes("当前") && badgeText.includes("预览"), "当前版本列表项带「当前」「预览」徽标");
const detailInfo = await evaluate(`(() => {
  const md = document.querySelector("#changelog-detail .changelog-markdown");
  const text = md ? md.textContent : "";
  return {
    hasPackFeature: text.includes("新建压缩包"),
    hasSha: text.includes("SHA256"),
    tableRows: document.querySelectorAll("#changelog-detail .md-table tbody tr").length,
    hasMetaLeak: text.includes("prerelease:") || text.includes("opakt-releases-channel"),
    scriptCount: document.querySelectorAll("#changelog-detail script, #changelog-detail img").length,
    anchorCount: document.querySelectorAll("#changelog-detail a").length,
    inlineHandlerCount: document.querySelectorAll("#changelog-detail [onclick], #changelog-detail [onerror], #changelog-detail [onload]").length,
  };
})()`);
assert(detailInfo.hasPackFeature && detailInfo.hasSha, "内置正文正确渲染「新建压缩包」说明与 SHA256 区块");
assert(detailInfo.tableRows === 2, "SHA256 Markdown 表格渲染为 2 行数据");
assert(!detailInfo.hasMetaLeak, "正文不含 tag/prerelease/通道标记等内部元数据");
assert(detailInfo.scriptCount === 0 && detailInfo.anchorCount === 0 && detailInfo.inlineHandlerCount === 0, "正文无 script/img/a 标签与任何 on* 事件属性");

savedScreenshots.push(await screenshot("changelog-bundled-light.png"));

// Switch to v0.1.0-preview.1 and click its real external markdown link.
await evaluate(`document.querySelectorAll("#changelog-nav-list .changelog-nav-item")[1].click()`);
await sleep(120);
assert(
  (await evaluate(`document.querySelector("#changelog-detail .changelog-markdown").textContent`)).includes("第一个公开预览版本"),
  "左侧点击切换至 v0.1.0-preview.1 详情",
);
const beforeLinkHref = await evaluate(`location.href`);
await evaluate(`(() => {
  const links = Array.from(document.querySelectorAll("#changelog-detail .md-link"));
  const targetLink = links.find(b => (b.dataset.externalUrl || "").includes("microsoft.com"));
  if (targetLink) targetLink.click();
  return Boolean(targetLink);
})()`);
await sleep(150);
const linkCall = await evaluate(`window.__CL_TEST__.calls.filter(c => c.cmd === "opakt_open_external_https").pop() || null`);
assert(
  Boolean(linkCall && String(linkCall.args?.url || "").startsWith("https://developer.microsoft.com/")),
  "点击正文链接调用后端 opakt_open_external_https 并携带 https URL（未在测试机真实弹窗）",
);
assert((await evaluate(`location.href`)) === beforeLinkHref, "点击链接后 WebView 自身 URL 保持不变（零内嵌跳转）");
await evaluate(`document.querySelectorAll("#changelog-nav-list .changelog-nav-item")[0].click()`);
await sleep(100);

console.log("\n[C] 主动联网同步、原子缓存落盘与清除缓存（真实 WinHTTP 后端）");
await evaluate(`document.getElementById("changelog-sync-btn").click()`);
await waitFor(
  `!document.getElementById("changelog-sync-btn").disabled && document.getElementById("changelog-sync-btn").textContent === "联网同步"`,
  "online sync completes (API or Atom fallback)",
  60000,
);
await sleep(150);
assert(
  (await evaluate(`document.getElementById("changelog-source-badge").dataset.source`)) === "github",
  "联网同步后来源徽标为「GitHub 在线」（github）",
);
const syncNotice = await evaluate(`({
  visible: !document.getElementById("changelog-notice").classList.contains("hidden"),
  text: document.getElementById("changelog-notice").textContent,
})`);
console.log(`  INFO  同步提示：${syncNotice.text || "(无)"}`);
assert(await evaluate(`!document.getElementById("changelog-clear-cache-btn").classList.contains("hidden")`), "同步后显示「清除本地缓存」按钮（已有本地缓存）");
const usedCachePath = findExistingCacheFile();
assert(Boolean(usedCachePath), "离线缓存文件已真实写入磁盘");
if (usedCachePath) {
  const rawCache = JSON.parse(readFileSync(usedCachePath, "utf8"));
  assert(rawCache.schemaVersion === 1 && Array.isArray(rawCache.releases) && rawCache.releases.length === 2, "缓存 JSON schemaVersion=1 且包含 2 个发布版本");
}
assert(await evaluate(`document.getElementById("error-banner").classList.contains("hidden")`), "联网同步未触发全局错误横幅 #error-banner");
savedScreenshots.push(await screenshot("changelog-online-light.png"));

// Close via Escape, reopen (now offline cache present), then clear cache.
await send("Input.dispatchKeyEvent", { type: "keyDown", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
await send("Input.dispatchKeyEvent", { type: "keyUp", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
await sleep(120);
assert(await evaluate(`document.getElementById("changelog-modal").classList.contains("hidden")`), "按 Esc 关闭更新日志弹窗");

await evaluate(`document.getElementById("status-changelog-btn").click()`);

await waitFor(
  `!document.getElementById("changelog-modal").classList.contains("hidden") && document.getElementById("changelog-current-version").textContent.includes("当前") && document.querySelectorAll("#changelog-nav-list .changelog-nav-item").length === 2`,
  "reopen modal reads local cache/bundled",
);
await sleep(150);
const reopenedSource = await evaluate(`document.getElementById("changelog-source-badge").dataset.source`);
assert(reopenedSource === "cache" || reopenedSource === "bundled", `重开弹窗使用本地来源（${reopenedSource}），未自动联网`);

await evaluate(`document.getElementById("changelog-clear-cache-btn").click()`);
await waitFor(
  `document.getElementById("changelog-clear-cache-btn").classList.contains("hidden") && document.getElementById("changelog-source-badge").dataset.source === "bundled"`,
  "cache cleared and falls back to bundled",
);
assert(findExistingCacheFile() === null, "清除缓存后磁盘缓存文件已删除，回到纯随包内置快照");

assert(
  (await evaluate(`window.__CL_TEST__.calls.filter(c => c.cmd === "opakt_changelog_sync").length`)) === 1,
  "从打开→重开→清缓存全程只发生过 1 次联网同步（用户点击那一次）",
);
await send("Input.dispatchKeyEvent", { type: "keyDown", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
await send("Input.dispatchKeyEvent", { type: "keyUp", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
await sleep(100);

console.log("\n[D] 对抗输入与 XSS / 恶意链接 UI Mock（验证前端 DOM 安全渲染）");
await evaluate(`(() => {
  window.__CL_TEST__.mockLocal = {
    apiVersion: "changelog-v1",
    currentVersion: "0.1.0-preview.2",
    source: "cache",
    channel: "api",
    fetchedAtUnixMs: Date.now() - 3600000,
    bundledLatestVersion: "0.1.0-preview.2",
    bundledHasCurrent: true,
    hasCache: true,
    updateAvailable: true,
    latestVersion: "0.2.0",
    notice: "GitHub 暂时无法连接，当前展示上次同步的本地缓存（缓存内容同样经过安全清洗）。",
    noticeKind: "warn",
    releases: [
      {
        version: "0.2.0",
        tag: "v0.2.0",
        name: "Opakt v0.2.0 模拟新版本",
        publishedAt: "2027-01-10T08:00:00Z",
        publishedDate: "2027-01-10",
        prerelease: false,
        htmlUrl: "https://github.com/ashes68/opakt/releases/tag/v0.2.0",
        bodyMarkdown: [
          "### 新功能",
          "",
          "包含 <script>window.__pwned = 1;</script><img src=x onerror='window.__pwned=2'> 与 <svg onload='window.__pwned=4'> 测试。",
          "",
          "- **加粗功能** 与 \`行内代码\`",
          "- 有序/无序混排检查",
          "",
          "1. 第一步",
          "2. 第二步",
          "",
          "> 安全提示：引用块样式测试",
          "",
          "危险链接：[脚本协议](javascript:window.__pwned=3) 与 [伪协议](data:text/html,hi) 应为纯文本。",
          "",
          "安全外链：[GitHub 发布页](https://github.com/ashes68/opakt/releases) 和 https://example.com/docs",
          "",
          "| 名称 | 哈希 |",
          "| --- | --- |",
          "| \`<script>alert(1)</script>\` | \`<svg onload=x>\` |",
        ].join("\\n"),
        isCurrent: false,
        isNewer: true,
      },
      {
        version: "0.1.0-preview.2",
        tag: "v0.1.0-preview.2",
        name: "Opakt v0.1.0-preview.2",
        publishedAt: "2026-12-25T08:00:00Z",
        publishedDate: "2026-12-25",
        prerelease: true,
        htmlUrl: "https://github.com/ashes68/opakt/releases/tag/v0.1.0-preview.2",
        bodyMarkdown: "旧版本正文",
        isCurrent: true,
        isNewer: false,
      },
    ],
  };
  return true;
})()`);
await evaluate(`document.getElementById("version-badge-btn").click()`);
await waitFor(
  `!document.getElementById("changelog-modal").classList.contains("hidden") && document.querySelectorAll("#changelog-nav-list .changelog-nav-item").length === 2`,
  "mock release list rendered",
);
await sleep(120);

assert(await evaluate(`window.__pwned === undefined`), "脚本/图片/SVG 事件注入均未执行（window.__pwned 未被赋值）");
const xssDom = await evaluate(`(() => {
  const scope = document.getElementById("changelog-modal");
  return {
    scripts: scope.querySelectorAll("script").length,
    imgs: scope.querySelectorAll("img, svg[onload]").length,
    anchors: scope.querySelectorAll("a").length,
    dangerIsBtn: Array.from(scope.querySelectorAll(".md-link")).some(b => b.textContent === "脚本协议" || b.textContent === "伪协议"),
    safeLinks: Array.from(scope.querySelectorAll(".md-link")).map(b => b.dataset.externalUrl),
    orderedItems: scope.querySelectorAll(".md-ol li").length,
    hasQuote: Boolean(scope.querySelector(".md-quote")),
    tableText: scope.querySelector(".md-table")?.textContent || "",
  };
})()`);
assert(xssDom.scripts === 0 && xssDom.imgs === 0 && xssDom.anchors === 0, "恶意 HTML 未生成任何 script/img/超链接 DOM 节点");
assert(!xssDom.dangerIsBtn, "javascript: 与 data: 链接未渲染为可点击链接按钮");
assert(xssDom.safeLinks.includes("https://github.com/ashes68/opakt/releases") && xssDom.safeLinks.includes("https://example.com/docs"), "合法 https 链接与裸 URL 均渲染为安全按钮（详情非空态，非误测旧版本）");
assert(xssDom.orderedItems === 2 && xssDom.hasQuote, "有序列表序号连续且引用块正常渲染");
assert(xssDom.tableText.includes("<script>alert(1)</script>"), "表格内的 HTML 字符串仅作为纯文本显示");

assert(
  await evaluate(`!document.getElementById("changelog-update-banner").classList.contains("hidden")`),
  "发现新版本横幅展示（updateAvailable=true）",
);
assert(
  await evaluate(`!document.getElementById("changelog-notice").classList.contains("hidden") && document.getElementById("changelog-notice").dataset.kind === "warn"`),
  "离线回退提示条以 warn 级别展示，且仅出现在弹窗内部",
);
assert(
  (await evaluate(`document.getElementById("changelog-source-badge").textContent`)) === "本地缓存",
  "回退到缓存时来源徽标诚实标注「本地缓存」（不伪装在线）",
);
savedScreenshots.push(await screenshot("changelog-mock-update-warn.png"));

// Dark theme desktop view with clean bundled content for visual review.
console.log("\n[E] 深色主题与窄屏移动端布局（截图与几何断言）");
await evaluate(`window.__CL_TEST__.mockLocal = null; document.documentElement.dataset.theme = "dark";`);
await send("Input.dispatchKeyEvent", { type: "keyDown", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
await send("Input.dispatchKeyEvent", { type: "keyUp", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
await sleep(80);
await evaluate(`document.getElementById("version-badge-btn").click()`);
await waitFor(
  `!document.getElementById("changelog-modal").classList.contains("hidden") && document.querySelectorAll("#changelog-nav-list .changelog-nav-item").length === 2`,
  "dark theme modal reopened with real local data",
);
await sleep(200);
savedScreenshots.push(await screenshot("changelog-dark.png"));

for (const [w, h, label, file] of [
  [360, 640, "360px 手机宽度", "changelog-mobile-360.png"],
  [320, 568, "320px 超窄屏宽度", "changelog-mobile-320.png"],
]) {
  await send("Emulation.setDeviceMetricsOverride", { width: w, height: h, deviceScaleFactor: 2, mobile: true });
  await evaluate(`document.documentElement.dataset.theme = "light";`);
  await sleep(220);
  const geom = await evaluate(`(() => {
    const card = document.querySelector("#changelog-modal .changelog-card").getBoundingClientRect();
    const syncBtn = document.getElementById("changelog-sync-btn").getBoundingClientRect();
    const ghBtn = document.getElementById("changelog-github-btn").getBoundingClientRect();
    const nav = document.getElementById("changelog-nav-list");
    return {
      innerW: window.innerWidth,
      innerH: window.innerHeight,
      docScrollW: document.documentElement.scrollWidth,
      cardLeft: card.left,
      cardRight: card.right,
      cardBottom: card.bottom,
      syncBottom: syncBtn.bottom,
      syncTop: syncBtn.top,
      ghBottom: ghBtn.bottom,
      navHorizontal: getComputedStyle(nav).flexDirection === "row",
    };
  })()`);
  assert(geom.docScrollW <= geom.innerW + 1, `${label}：页面无横向溢出（scrollWidth=${geom.docScrollW} <= innerWidth=${geom.innerW}）`);
  assert(geom.cardLeft >= 0 && geom.cardRight <= geom.innerW + 1, `${label}：弹窗卡片完整位于视口内`);
  assert(geom.syncBottom <= geom.innerH && geom.ghBottom <= geom.innerH && geom.syncTop >= 0, `${label}：底部「联网同步」「GitHub 发布页」按钮完整可见可点`);
  assert(geom.navHorizontal, `${label}：版本列表折叠为顶部横向胶囊栏`);
  savedScreenshots.push(await screenshot(file));
}

await send("Emulation.clearDeviceMetricsOverride");
await evaluate(`document.documentElement.dataset.theme = "system";`);

console.log(`\nALL CHANGELOG SMOKE ASSERTIONS PASSED: ${assertionCount}`);
console.log(`SCREENSHOTS:\n${savedScreenshots.join("\n")}`);

ws.close();
process.exit(0);
