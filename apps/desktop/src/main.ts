import { invoke } from "@tauri-apps/api/core";
import { setupChangelog } from "./changelog";
import { setupWindowControls } from "./window-chrome";
import { setupSettingsAndAbout } from "./settings-about";
import { setupMultiformat } from "./multiformat";
// 样式表由 index.html <head> 中的 <link rel="stylesheet" href="/src/style.css"> 阻塞加载，避免 FOUC。

type ThemeMode = "system" | "light" | "dark";

function setupVisualTheme(): void {
  const button = document.getElementById("theme-toggle") as HTMLButtonElement | null;
  const menu = document.getElementById("theme-menu");
  const systemState = document.getElementById("theme-system-state");
  if (!button || !menu) {
    return;
  }

  const STORAGE_KEY = "opakt-theme-mode";
  const systemMedia = window.matchMedia("(prefers-color-scheme: dark)");
  const optionButtons = Array.from(menu.querySelectorAll<HTMLButtonElement>("[data-theme-mode]"));

  const parseMode = (raw: string | null): ThemeMode => {
    if (raw === "light" || raw === "dark") {
      return raw;
    }
    return "system";
  };

  let mode: ThemeMode = "system";
  try {
    // 清理早期「纸 / 墨」双主题遗留键，统一使用三档主题偏好。
    window.localStorage.removeItem("opakt-ui-theme");
    mode = parseMode(window.localStorage.getItem(STORAGE_KEY));
  } catch {
    // 存储不可用时仅在当前会话内记忆。
  }

  const effectiveScheme = (m: ThemeMode): "light" | "dark" =>
    m === "system" ? (systemMedia.matches ? "dark" : "light") : m;

  const syncNativeWindowTheme = (m: ThemeMode): void => {
    // 原生标题栏与窗口底色同步失败（例如纯浏览器预览或测试 mock）不影响网页主题。
    void invoke<void>("opakt_set_theme", { preference: m }).catch(() => {});
  };

  const apply = (next: ThemeMode, persist: boolean): void => {
    mode = next;
    document.documentElement.dataset.theme = next;

    const iconSys = button.querySelector(".theme-icon-system");
    const iconLight = button.querySelector(".theme-icon-light");
    const iconDark = button.querySelector(".theme-icon-dark");
    iconSys?.classList.toggle("hidden", next !== "system");
    iconLight?.classList.toggle("hidden", next !== "light");
    iconDark?.classList.toggle("hidden", next !== "dark");

    for (const option of optionButtons) {
      const optionMode = option.dataset.themeMode;
      option.setAttribute("aria-checked", optionMode === next ? "true" : "false");
    }

    if (systemState) {
      systemState.textContent = systemMedia.matches ? "当前深色" : "当前浅色";
    }
    const schemeLabel = effectiveScheme(next) === "dark" ? "深色" : "浅色";
    button.title = next === "system" ? `主题：跟随系统（当前${schemeLabel}）` : `主题：${schemeLabel}`;

    if (persist) {
      try {
        window.localStorage.setItem(STORAGE_KEY, next);
      } catch {
        // 忽略持久化失败。
      }
    }
    syncNativeWindowTheme(next);
    document.dispatchEvent(new CustomEvent("opakt:theme-changed", { detail: { mode: next } }));
  };

  document.addEventListener("opakt:theme-request", (event) => {
    const mode = (event as CustomEvent<{ mode?: string }>).detail?.mode;
    apply(parseMode(mode ?? null), true);
  });

  const closeMenu = (restoreFocus: boolean): void => {
    menu.classList.add("hidden");
    button.setAttribute("aria-expanded", "false");
    if (restoreFocus) {
      button.focus();
    }
  };

  const openMenu = (): void => {
    menu.classList.remove("hidden");
    button.setAttribute("aria-expanded", "true");
    const selected =
      optionButtons.find((item) => item.dataset.themeMode === mode) ?? optionButtons[0];
    selected?.focus();
  };

  button.addEventListener("click", () => {
    if (menu.classList.contains("hidden")) {
      openMenu();
    } else {
      closeMenu(false);
    }
  });

  for (const option of optionButtons) {
    option.addEventListener("click", () => {
      const next = parseMode(option.dataset.themeMode ?? null);
      apply(next, true);
      closeMenu(true);
    });
  }

  menu.addEventListener("keydown", (event) => {
    const index = optionButtons.indexOf(document.activeElement as HTMLButtonElement);
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      const delta = event.key === "ArrowDown" ? 1 : -1;
      const nextIndex =
        index < 0 ? 0 : (index + delta + optionButtons.length) % optionButtons.length;
      optionButtons[nextIndex]?.focus();
    } else if (event.key === "Escape") {
      event.preventDefault();
      closeMenu(true);
    }
  });

  document.addEventListener("pointerdown", (event) => {
    if (menu.classList.contains("hidden")) {
      return;
    }
    const target = event.target;
    if (target instanceof Node && !menu.contains(target) && !button.contains(target)) {
      closeMenu(false);
    }
  });

  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && !menu.classList.contains("hidden")) {
      closeMenu(true);
    }
  });

  systemMedia.addEventListener("change", () => {
    // 跟随系统模式下 CSS 媒体查询已完成换色；这里刷新菜单提示并同步原生窗口底色。
    if (systemState) {
      systemState.textContent = systemMedia.matches ? "当前深色" : "当前浅色";
    }
    const schemeLabel = effectiveScheme(mode) === "dark" ? "深色" : "浅色";
    button.title = mode === "system" ? `主题：跟随系统（当前${schemeLabel}）` : `主题：${schemeLabel}`;
    if (mode === "system") {
      syncNativeWindowTheme("system");
    }
  });

  apply(mode, false);
}

/**
 * 视觉效果分级（data-effects="full" | "lite"）：
 * - 默认 auto：探测 WebGL 渲染器是否为软件实现（SwiftShader / llvmpipe / WARP Basic Render 等），
 *   或 WebGL 被禁用、update: slow 显示环境；命中则进入 lite，关闭模糊与动态光影以减轻 GPU 负担。
 * - 用户点击顶栏视觉效果按钮后手动指定 full / lite 并记忆，优先于自动判断，可随时切回。
 * 探测仅创建 1×1 临时画布读取渲染器字符串，完成后立即 loseContext 释放资源，不发送任何数据。
 */
function detectAutoLiteReason(): string | null {
  try {
    if (window.matchMedia("(update: slow)").matches) {
      return "慢刷新显示环境";
    }
  } catch {
    // 部分 WebView 不支持 update 媒体查询时忽略。
  }

  try {
    const canvas = document.createElement("canvas");
    canvas.width = 1;
    canvas.height = 1;
    const gl = (canvas.getContext("webgl2", { failIfMajorPerformanceCaveat: false }) ??
      canvas.getContext("webgl", { failIfMajorPerformanceCaveat: false })) as WebGLRenderingContext | null;
    if (!gl) {
      return "WebGL 不可用（常见于禁用 GPU 的虚拟机或软件光栅化环境）";
    }

    let renderer = "";
    try {
      const debugInfo = gl.getExtension("WEBGL_debug_renderer_info");
      if (debugInfo) {
        renderer = String(gl.getParameter(debugInfo.UNMASKED_RENDERER_WEBGL) ?? "");
      }
    } catch {
      // 隐私限制下扩展不可读时回落到标准 RENDERER 字符串。
    }
    if (!renderer) {
      renderer = String(gl.getParameter(gl.RENDERER) ?? "");
    }

    try {
      gl.getExtension("WEBGL_lose_context")?.loseContext();
    } catch {
      // 忽略上下文释放异常。
    }

    const normalized = renderer.toLowerCase();
    const softwareMarkers = [
      "swiftshader",
      "llvmpipe",
      "softpipe",
      "lavapipe",
      "software rasterizer",
      "software",
      "basic render",
      "basic display",
    ];
    if (softwareMarkers.some((marker) => normalized.includes(marker))) {
      const shortName = renderer.length > 42 ? `${renderer.slice(0, 42)}…` : renderer;
      return `软件渲染器（${shortName || "software"}）`;
    }
  } catch {
    // 探测异常时不强行降级，交由用户手动切换。
  }
  return null;
}

function setupEffectsMode(): void {
  const button = document.getElementById("effects-toggle");
  if (!button) {
    return;
  }
  const STORAGE_KEY = "opakt-effects-mode";
  let preference: "auto" | "full" | "lite" = "auto";
  try {
    const saved = window.localStorage.getItem(STORAGE_KEY);
    if (saved === "full" || saved === "lite") {
      preference = saved;
    }
  } catch {
    // 存储不可用时保持会话内记忆。
  }

  const autoReason = detectAutoLiteReason();

  const apply = (next: "auto" | "full" | "lite", persist: boolean): void => {
    preference = next;
    const effective = next === "auto" ? (autoReason ? "lite" : "full") : next;
    document.documentElement.dataset.effects = effective;

    const modeName = effective === "lite" ? "精简" : "完整";
    const targetName = effective === "lite" ? "完整效果" : "精简模式（适合虚拟机）";
    let origin: string;
    if (next !== "auto") {
      origin = "手动";
    } else if (autoReason) {
      origin = `自动：${autoReason}`;
    } else {
      origin = "自动：图形加速正常";
    }
    button.dataset.effective = effective;
    button.querySelector(".fx-icon-full")?.classList.toggle("hidden", effective !== "full");
    button.querySelector(".fx-icon-lite")?.classList.toggle("hidden", effective !== "lite");
    button.title = `视觉效果：${modeName}（${origin}）· 点击切换${targetName}`;
    button.setAttribute("aria-label", `视觉效果当前为${modeName}，点击切换`);
    button.dataset.mode = next;

    if (persist) {
      try {
        window.localStorage.setItem(STORAGE_KEY, next);
      } catch {
        // 忽略持久化失败。
      }
    }
    document.dispatchEvent(
      new CustomEvent("opakt:effects-changed", {
        detail: { preference: next, effective, autoReason },
      }),
    );
  };

  document.addEventListener("opakt:effects-request", (event) => {
    const mode = (event as CustomEvent<{ mode?: string }>).detail?.mode;
    const next = mode === "full" || mode === "lite" || mode === "auto" ? mode : "auto";
    apply(next, true);
  });

  apply(preference, false);
  button.addEventListener("click", () => {
    const currentEffective = document.documentElement.dataset.effects === "lite" ? "lite" : "full";
    apply(currentEffective === "lite" ? "full" : "lite", true);
  });
}

function setupPointerLumen(): void {
  const reducedMotion = window.matchMedia("(prefers-reduced-motion: reduce)");
  let rafId = 0;
  let activeEl: HTMLElement | null = null;
  let posX = 0;
  let posY = 0;

  document.addEventListener(
    "pointermove",
    (event) => {
      if (
        reducedMotion.matches ||
        event.pointerType === "touch" ||
        document.documentElement.dataset.effects === "lite"
      ) {
        return;
      }
      const el =
        event.target instanceof Element ? event.target.closest<HTMLElement>(".btn") : null;
      if (!el || el.hasAttribute("disabled")) {
        return;
      }
      const rect = el.getBoundingClientRect();
      activeEl = el;
      posX = event.clientX - rect.left;
      posY = event.clientY - rect.top;
      if (rafId === 0) {
        rafId = window.requestAnimationFrame(() => {
          rafId = 0;
          if (activeEl) {
            activeEl.style.setProperty("--mx", `${posX.toFixed(1)}px`);
            activeEl.style.setProperty("--my", `${posY.toFixed(1)}px`);
          }
        });
      }
    },
    { passive: true },
  );
}

function setupTruncationTitles(): void {
  const selector = [
    ".state-value",
    ".state-note",
    ".meta-grid dd",
    ".capability-note",
    ".extract-dest",
    ".progress-note",
    ".file-name",
    ".file-size",
    "#table-summary",
    ".extract-list .entry-path",
    ".extract-list .entry-meta",
  ].join(",");

  let scheduled = false;
  const refresh = (): void => {
    scheduled = false;
    document.querySelectorAll<HTMLElement>(selector).forEach((el) => {
      const text = el.textContent?.trim() ?? "";
      const truncated =
        el.scrollWidth > el.clientWidth + 1 || el.scrollHeight > el.clientHeight + 1;
      if (text && truncated) {
        if (el.title !== text) {
          el.title = text;
        }
      } else if (el.title) {
        el.removeAttribute("title");
      }
    });
  };
  const schedule = (): void => {
    if (!scheduled) {
      scheduled = true;
      window.requestAnimationFrame(refresh);
    }
  };

  const observer = new MutationObserver(schedule);
  observer.observe(document.body, {
    childList: true,
    subtree: true,
    characterData: true,
    attributeFilter: ["class"],
  });
  window.addEventListener("resize", schedule, { passive: true });
  schedule();
}

// WebView2 默认右键菜单会暴露“刷新/打印/另存为”等浏览器操作；误点刷新会清空当前
// 已打开归档的会话与前端的临时状态。这里统一接管：非可编辑区域禁止默认菜单，
// 文本框内保留原生复制/粘贴菜单，同时拦截会重载或打印页面的快捷键。
function isEditableTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) {
    return false;
  }
  if (target.isContentEditable) {
    return true;
  }
  if (target instanceof HTMLTextAreaElement) {
    return !target.readOnly && !target.disabled;
  }
  if (target instanceof HTMLInputElement) {
    const nonText = new Set([
      "checkbox",
      "radio",
      "button",
      "submit",
      "reset",
      "file",
      "range",
      "color",
      "image",
    ]);
    return !nonText.has(target.type.toLowerCase()) && !target.readOnly && !target.disabled;
  }
  return false;
}

function setupWebviewGuards(): void {
  document.addEventListener(
    "contextmenu",
    (event) => {
      if (isEditableTarget(event.target)) {
        return;
      }
      event.preventDefault();
    },
    { capture: true },
  );
  window.addEventListener(
    "keydown",
    (event) => {
      if (event.defaultPrevented) {
        return;
      }
      const key = event.key.toLowerCase();
      const mod = event.ctrlKey || event.metaKey;
      const reload = key === "f5" || (mod && key === "r");
      const print = mod && key === "p";
      if (reload || print) {
        event.preventDefault();
        event.stopPropagation();
      }
    },
    { capture: true },
  );
}

void setupChangelog();
setupWebviewGuards();
setupWindowControls();
setupVisualTheme();
setupEffectsMode();
setupPointerLumen();
setupTruncationTitles();
setupSettingsAndAbout();
void setupMultiformat();