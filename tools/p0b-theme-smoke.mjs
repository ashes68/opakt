// Cross-platform theme preference ("跟随系统 / 浅色 / 深色") verification.
// Runs against the REAL Rust backend in a real WebView2 window (no IPC mocks),
// so both the CSS media-query switching and native window theme sync are exercised.
//
// Checks:
//  1. Default preference is "system"; simulated OS prefers-color-scheme light->dark->light
//     switches computed background via CSS media query without user clicks, and updates menu state.
//  2. Manual "light" overrides simulated dark OS and survives OS changes and page reload;
//     manual "dark" overrides simulated light OS likewise.
//  3. Native Windows title bar theme sync via DwmGetWindowAttribute(DWMWA_USE_IMMERSIVE_DARK_MODE):
//     menu "dark" -> DWM flag 1, menu "light" -> DWM flag 0, menu "system" -> follows OS AppsUseLightTheme.
//     (Skipped on non-Windows hosts.)
//  4. Copy cleanup: visible page text contains none of the removed slogan/jargon phrases.
//  5. Screenshots saved to docs/screenshots for light, dark, menu-open and mobile dark.

import { writeFileSync, mkdirSync } from "node:fs";
import { execFileSync } from "node:child_process";

const port = Number(process.argv[2] ?? "9226");
const outDir = process.argv[3] ?? ".";
const appPid = Number(process.argv[4] ?? "0");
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
const exceptions = [];
ws.addEventListener("message", (event) => {
  const m = JSON.parse(String(event.data));
  if (typeof m.id === "number" && pending.has(m.id)) {
    const p = pending.get(m.id);
    pending.delete(m.id);
    if (m.error) p.reject(new Error(`CDP ${m.error.code}: ${m.error.message}`));
    else p.resolve(m.result);
  } else if (m.method === "Runtime.exceptionThrown") {
    exceptions.push(m.params);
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
  if (r.exceptionDetails) throw new Error(`eval failed: ${JSON.stringify(r.exceptionDetails)}`);
  return r.result?.value;
}

async function waitFor(expr, label, timeoutMs = 8000) {
  const deadline = Date.now() + timeoutMs;
  let last;
  while (Date.now() < deadline) {
    try {
      last = await evaluate(expr);
      if (last) return last;
    } catch {}
    await sleep(60);
  }
  throw new Error(`timed out waiting for ${label}; last=${JSON.stringify(last)}`);
}

async function setSystemDark(dark) {
  await send("Emulation.setEmulatedMedia", {
    features: [{ name: "prefers-color-scheme", value: dark ? "dark" : "light" }],
  });
  await sleep(220);
}

async function resetMedia() {
  await send("Emulation.setEmulatedMedia", { features: [] });
  await sleep(200);
}

async function pickThemeMenu(mode) {
  await evaluate(`(() => {
    const menu = document.getElementById("theme-menu");
    if (menu.classList.contains("hidden")) document.getElementById("theme-toggle").click();
    return true;
  })()`);
  await waitFor(`!document.getElementById("theme-menu").classList.contains("hidden")`, "theme menu open");
  await evaluate(`document.querySelector('#theme-menu [data-theme-mode="${mode}"]').click()`);
  await waitFor(`document.getElementById("theme-menu").classList.contains("hidden")`, "theme menu close after select");
  await sleep(320);
}

async function shot(name) {
  await sleep(360);
  const r = await send("Page.captureScreenshot", { format: "png" });
  writeFileSync(`${outDir}/${name}.png`, Buffer.from(r.data, "base64"));
}

function getWindowsDwmDarkFlag() {
  if (process.platform !== "win32" || !appPid) return null;
  const ps = `
$src = @'
using System;
using System.Runtime.InteropServices;
public static class DwmNativeProbe {
    [DllImport("dwmapi.dll", SetLastError=true)]
    public static extern int DwmGetWindowAttribute(IntPtr hwnd, int dwAttribute, out int pvAttribute, int cbAttribute);
}
'@
Add-Type -TypeDefinition $src -ErrorAction Stop
$p = Get-Process -Id ${appPid} -ErrorAction Stop
$v = 0
$r = [DwmNativeProbe]::DwmGetWindowAttribute($p.MainWindowHandle, 20, [ref]$v, 4)
if ($r -ne 0) {
    $v = 0
    $r = [DwmNativeProbe]::DwmGetWindowAttribute($p.MainWindowHandle, 19, [ref]$v, 4)
}
Write-Output ($r.ToString() + "|" + $v.ToString())
`;
  const out = execFileSync("powershell.exe", ["-NoProfile", "-Command", ps], { encoding: "utf8" }).trim();
  const [code, val] = out.split("|").map((x) => Number(x.trim()));
  return code === 0 ? val : null;
}

function getSystemAppsUseLightTheme() {
  if (process.platform !== "win32") return null;
  const out = execFileSync(
    "powershell.exe",
    [
      "-NoProfile",
      "-Command",
      "(Get-ItemProperty 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize' -Name AppsUseLightTheme -ErrorAction Stop).AppsUseLightTheme",
    ],
    { encoding: "utf8" },
  ).trim();
  return Number(out) === 1;
}

const checks = [];
function check(name, cond, detail) {
  checks.push({ name, ok: Boolean(cond), detail });
}

await send("Runtime.enable");
await send("Page.enable");

const snapExpr = `(() => {
  const t = document.documentElement.dataset.theme;
  const bg = getComputedStyle(document.body).backgroundColor;
  const options = Array.from(document.querySelectorAll('#theme-menu [data-theme-mode]')).map(b => ({ mode: b.dataset.themeMode, checked: b.getAttribute("aria-checked") }));
  return {
    theme: t,
    bg,
    isDarkBg: bg === "rgb(19, 21, 20)",
    isLightBg: bg === "rgb(235, 232, 225)",
    sysState: document.getElementById("theme-system-state")?.textContent?.trim() ?? null,
    menuHidden: document.getElementById("theme-menu")?.classList.contains("hidden") ?? null,
    expanded: document.getElementById("theme-toggle")?.getAttribute("aria-expanded") ?? null,
    options,
    iconSystemVisible: !document.querySelector(".theme-icon-system")?.classList.contains("hidden"),
    iconLightVisible: !document.querySelector(".theme-icon-light")?.classList.contains("hidden"),
    iconDarkVisible: !document.querySelector(".theme-icon-dark")?.classList.contains("hidden"),
  };
})()`;

// Clean state -> default "system"
await evaluate(`(() => { localStorage.removeItem("opakt-theme-mode"); localStorage.removeItem("opakt-ui-theme"); return true; })()`);
await send("Page.reload", { ignoreCache: true });
await waitFor(`document.readyState === "complete" && document.getElementById("api-version")?.textContent?.includes("p0c-v1")`, "app bootstrap");
await sleep(350);

await setSystemDark(false);
let s = await evaluate(snapExpr);
check("system.defaultIsSystemMode", s.theme === "system", s.theme);
check("system.osLightGivesLightBg", s.isLightBg === true, s.bg);
check("system.menuShowsCurrentLight", s.sysState === "当前浅色" && s.iconSystemVisible, { sysState: s.sysState, icon: s.iconSystemVisible });
check("system.radioStateSystem", s.options.find((o) => o.mode === "system")?.checked === "true", s.options);

// OS switches to dark -> automatic CSS switch without user action
await setSystemDark(true);
s = await evaluate(snapExpr);
check("system.osSwitchToDarkAutoFollows", s.theme === "system" && s.isDarkBg === true, { theme: s.theme, bg: s.bg });
check("system.menuHintUpdatedOnOsChange", s.sysState === "当前深色", s.sysState);
await shot("ui-t02-dark-auto-list-or-empty");

// Manual light overrides dark OS
await pickThemeMenu("light");
s = await evaluate(snapExpr);
check("manualLight.overridesDarkOs", s.theme === "light" && s.isLightBg === true, { theme: s.theme, bg: s.bg });
check("manualLight.menuClosedAfterPick", s.menuHidden === true && s.expanded === "false" && s.iconLightVisible, { hidden: s.menuHidden, icon: s.iconLightVisible });
check("manualLight.persisted", (await evaluate(`localStorage.getItem("opakt-theme-mode")`)) === "light", "localStorage");

await setSystemDark(false);
await setSystemDark(true);
s = await evaluate(snapExpr);
check("manualLight.staysLightAcrossOsChanges", s.theme === "light" && s.isLightBg === true, { theme: s.theme, bg: s.bg });

// Native DWM check while dark-OS forced and UI manually light:
const dwmDuringManualLight = getWindowsDwmDarkFlag();
if (process.platform === "win32") {
  check("nativeWindow.manualLightSetsTitleBarLight", dwmDuringManualLight === 0, dwmDuringManualLight);
}

// Manual dark overrides light OS
await setSystemDark(false);
await pickThemeMenu("dark");
s = await evaluate(snapExpr);
check("manualDark.overridesLightOs", s.theme === "dark" && s.isDarkBg === true, { theme: s.theme, bg: s.bg });

// Screenshot dark with archive-like report? Capture dark empty + menu open
await evaluate(`document.getElementById("theme-toggle").click(); true`);
await waitFor(`!document.getElementById("theme-menu").classList.contains("hidden")`, "open menu for screenshot");
await shot("ui-t03-dark-menu-open");
await evaluate(`document.getElementById("theme-toggle").click(); true`);

const dwmDuringManualDark = getWindowsDwmDarkFlag();
if (process.platform === "win32") {
  check("nativeWindow.manualDarkSetsTitleBarDark", dwmDuringManualDark === 1, dwmDuringManualDark);
}

// Reload persistence for dark
await resetMedia();
await send("Page.reload", { ignoreCache: true });
await waitFor(`document.readyState === "complete" && document.getElementById("api-version")?.textContent?.includes("p0c-v1")`, "reload dark persisted");
await sleep(300);
s = await evaluate(snapExpr);
check("manualDark.survivesReload", s.theme === "dark" && s.isDarkBg === true, { theme: s.theme, bg: s.bg });

// Hit-test check: an open dropdown must not be occluded by backdrop-filter panels below it.
await evaluate(`document.getElementById("theme-toggle").click(); true`);
await waitFor(`!document.getElementById("theme-menu").classList.contains("hidden")`, "open menu for occlusion hit-test");
await sleep(150);
const hitTest = await evaluate(`(() => {
  const options = Array.from(document.querySelectorAll("#theme-menu .theme-option"));
  return options.map((opt) => {
    const r = opt.getBoundingClientRect();
    const topEl = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
    return { mode: opt.dataset.themeMode, hitOk: topEl === opt || opt.contains(topEl), topTag: topEl ? (topEl.className || topEl.tagName) : null };
  });
})()`);
check("menu.optionsNotOccludedByPanels", hitTest.every((h) => h.hitOk), hitTest);
await evaluate(`document.getElementById("theme-toggle").click(); true`);
await sleep(120);

// Back to system mode -> native title bar follows real Windows registry setting
await pickThemeMenu("system");
s = await evaluate(snapExpr);
check("system.restoredAfterPick", s.theme === "system", s.theme);
await sleep(300);
if (process.platform === "win32") {
  const dwmSystem = getWindowsDwmDarkFlag();
  const appsLight = getSystemAppsUseLightTheme();
  if (dwmSystem !== null && appsLight !== null) {
    check("nativeWindow.systemMatchesOsRegistry", dwmSystem === (appsLight ? 0 : 1), { dwmSystem, appsLight });
  }
}

// Capture light screenshot after clearing emulation
await resetMedia();
await pickThemeMenu("light");
await shot("ui-t01-light-clean");
await pickThemeMenu("system");

// Mobile dark auto-follow screenshot (390x844, simulated dark OS, system mode)
await send("Emulation.setDeviceMetricsOverride", { width: 390, height: 844, deviceScaleFactor: 2, mobile: true });
await setSystemDark(true);
await sleep(200);
s = await evaluate(snapExpr);
check("mobile.systemModeFollowsDarkOs", s.theme === "system" && s.isDarkBg === true, { theme: s.theme, bg: s.bg });
await shot("ui-t04-mobile-dark-system");
await resetMedia();
await send("Emulation.clearDeviceMetricsOverride");

// Copy cleanup audit on visible page text
const bodyText = await evaluate(`document.body.innerText`);
const bannedPhrases = ["墨契", "零遥测", "语义边界", "约定与边界", "A pack with a pact", "宣纸", "玄墨", "只读 + 提取"];
const foundBanned = bannedPhrases.filter((p) => bodyText.includes(p));
check("copy.noAiFlavoredPhrasesInInitialUi", foundBanned.length === 0, foundBanned);

check("noRuntimeExceptions", exceptions.length === 0, exceptions.length);
const result = {
  ok: checks.every((c) => c.ok),
  checkedAt: new Date().toISOString(),
  checkCount: checks.length,
  failures: checks.filter((c) => !c.ok),
  checks,
  dwm: { duringManualLight: dwmDuringManualLight, duringManualDark: dwmDuringManualDark },
};
console.log(JSON.stringify(result, null, 2));
ws.close();
process.exit(result.ok ? 0 : 1);