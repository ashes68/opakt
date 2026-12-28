import { invoke } from "@tauri-apps/api/core";
import type { ChangelogSnapshot, ReleaseNote } from "./changelog";

export type NetworkMode = "auto" | "mirror" | "official";

type AppSettings = {
  networkMode: NetworkMode;
};

type FileAssocItem = {
  ext: string;
  label: string;
  supported: boolean;
  isDefault: boolean;
  currentDefaultName: string | null;
  openWithListed: boolean;
  hasUserChoice: boolean;
};

type PlannedAssocItem = {
  ext: string;
  label: string;
  note: string;
};

type FileAssocOverview = {
  platformSupported: boolean;
  supported: FileAssocItem[];
  planned: PlannedAssocItem[];
};

type FileAssocAction = {
  item: FileAssocItem;
  success: boolean;
  needsUserChoice: boolean;
  message: string;
};

type Tone = "neutral" | "ok" | "accent" | "warn";

function el<T extends HTMLElement>(tag: string): T {
  return document.createElement(tag) as T;
}

function req<T extends HTMLElement>(id: string): T {
  const node = document.getElementById(id);
  if (!node) {
    throw new Error(`Missing required element #${id}`);
  }
  return node as T;
}

function describeError(raw: unknown): string {
  if (typeof raw === "object" && raw !== null) {
    const msg = (raw as { message?: unknown }).message;
    if (typeof msg === "string" && msg.trim()) {
      return msg;
    }
  }
  if (typeof raw === "string" && raw.trim()) {
    return raw;
  }
  return "操作未完成，请稍后重试。";
}

function formatDisplayVersion(version: string | null | undefined): string {
  if (!version) {
    return "—";
  }
  return version.startsWith("v") ? version : `v${version}`;
}

function formatTimeHm(unixMs: number | null): string {
  if (!unixMs || !Number.isFinite(unixMs)) {
    return "";
  }
  const d = new Date(unixMs);
  if (Number.isNaN(d.getTime())) {
    return "";
  }
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

function networkModeLabel(mode: NetworkMode): string {
  if (mode === "mirror") return "加速镜像优先";
  if (mode === "official") return "仅 GitHub 官方直连";
  return "自动选择";
}

function onlineChannelLabel(channel: string): string {
  switch (channel) {
    case "api-mirror":
      return "国内加速镜像（gh-proxy.com · GitHub API）";
    case "atom-mirror":
      return "国内加速镜像（gh-proxy.com · Atom 公开源）";
    case "atom":
      return "GitHub 官方 Atom 公开源";
    default:
      return "GitHub 官方 API";
  }
}

function showFeedback(node: HTMLElement, text: string, kind: "info" | "ok" | "warn"): void {
  node.textContent = text;
  node.dataset.kind = kind;
  node.classList.remove("hidden");
}

function hideFeedback(node: HTMLElement): void {
  node.classList.add("hidden");
  node.textContent = "";
}

function setBadge(node: HTMLElement, text: string, tone: Tone): void {
  node.textContent = text;
  node.dataset.tone = tone;
}

/** Plain-text digest of release notes: strips markdown syntax without ever using innerHTML. */
function summarizeReleaseBody(markdown: string, maxChars: number): string {
  const lines = markdown
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0)
    .map((line) =>
      line
        .replace(/^#{1,6}\s*/, "")
        .replace(/^[-*+]\s+/, "• ")
        .replace(/^\d+\.\s+/, "")
        .replace(/`([^`]+)`/g, "$1")
        .replace(/\*\*([^*]+)\*\*/g, "$1")
        .replace(/\[([^\]]+)\]\([^)]*\)/g, "$1"),
    )
    .filter((line) => line.length > 0 && !/^-{3,}$/.test(line));
  const joined = lines.join("；");
  if (joined.length <= maxChars) {
    return joined || "此版本暂无详细文字说明，可前往发布页查看。";
  }
  return `${joined.slice(0, maxChars)}…`;
}

type DialogHandle = {
  open: () => void;
  close: () => void;
  isOpen: () => boolean;
};

function createDialog(options: {
  modalId: string;
  closeBtnId: string;
  triggerIds?: string[];
  onOpen?: () => void;
  closeSiblings?: () => void;
}): DialogHandle {
  const modal = req<HTMLDivElement>(options.modalId);
  const closeBtn = req<HTMLButtonElement>(options.closeBtnId);
  let open = false;
  let returnFocusEl: HTMLElement | null = null;

  const syncTriggers = (expanded: boolean) => {
    for (const id of options.triggerIds ?? []) {
      document.getElementById(id)?.setAttribute("aria-expanded", expanded ? "true" : "false");
    }
  };

  const close = () => {
    if (!open) return;
    open = false;
    modal.classList.add("hidden");
    syncTriggers(false);
    if (returnFocusEl && returnFocusEl.isConnected) {
      returnFocusEl.focus();
    }
    returnFocusEl = null;
  };

  const openDialog = () => {
    if (open) return;
    // Never stack modal backdrops (z-index:100): close update log and sibling dialogs first.
    const logModal = document.getElementById("changelog-modal");
    if (logModal && !logModal.classList.contains("hidden")) {
      document.getElementById("changelog-close-btn")?.click();
    }
    options.closeSiblings?.();

    open = true;
    returnFocusEl =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    modal.classList.remove("hidden");
    syncTriggers(true);
    closeBtn.focus();
    options.onOpen?.();
  };

  closeBtn.addEventListener("click", close);
  modal.addEventListener("mousedown", (event) => {
    if (event.target === modal) {
      close();
    }
  });

  document.addEventListener(
    "keydown",
    (event) => {
      if (!open) return;
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        close();
        return;
      }
      if (event.key === "Tab") {
        const focusables = Array.from(
          modal.querySelectorAll<HTMLElement>(
            "button:not([disabled]), input:not([disabled]), [tabindex]:not([tabindex='-1'])",
          ),
        ).filter((node) => !node.classList.contains("hidden") && node.offsetParent !== null);
        if (focusables.length === 0) return;
        const first = focusables[0];
        const last = focusables[focusables.length - 1];
        if (event.shiftKey && document.activeElement === first) {
          event.preventDefault();
          last.focus();
        } else if (!event.shiftKey && document.activeElement === last) {
          event.preventDefault();
          first.focus();
        } else if (!modal.contains(document.activeElement)) {
          event.preventDefault();
          first.focus();
        }
      }
    },
    true,
  );

  return { open: openDialog, close, isOpen: () => open };
}

export function setupSettingsAndAbout(): void {
  // ── Shared state ────────────────────────────────────────────────────────
  let currentNetworkMode: NetworkMode = "auto";
  let settingsLoaded = false;
  let savingNetwork = false;
  let assocBusy = false;
  let checkingUpdate = false;
  let versionLoaded = false;
  let lastOnlineTag: string | null = null;

  // ── Settings DOM refs ───────────────────────────────────────────────────
  const settingsBadgeBtn = req<HTMLButtonElement>("settings-open-btn");
  const aboutStatusBtn = req<HTMLButtonElement>("status-about-btn");

  const assocSummary = req<HTMLElement>("assoc-summary");
  const assocFormatList = req<HTMLElement>("assoc-format-list");
  const assocMsSettingsBtn = req<HTMLButtonElement>("assoc-ms-settings-btn");
  const assocOpenWithCheck = req<HTMLInputElement>("assoc-openwith-check");
  const assocFeedback = req<HTMLElement>("assoc-feedback");

  const settingsTabs = Array.from(
    document.querySelectorAll<HTMLButtonElement>("[data-settings-tab]"),
  );
  const settingsPanels = Array.from(
    document.querySelectorAll<HTMLElement>("[data-settings-panel]"),
  );
  const themeRadios = Array.from(
    document.querySelectorAll<HTMLInputElement>('input[name="settings-theme-mode"]'),
  );
  const effectsRadios = Array.from(
    document.querySelectorAll<HTMLInputElement>('input[name="settings-effects-mode"]'),
  );
  const effectsStatus = req<HTMLElement>("settings-effects-status");

  let supportedExts: string[] = [];
  let currentThemeMode: "system" | "light" | "dark" = "system";
  let currentEffectsPreference: "auto" | "full" | "lite" = "auto";

  const netModeRadios = Array.from(
    document.querySelectorAll<HTMLInputElement>('input[name="network-mode"]'),
  );
  const netModeCurrentLabel = req<HTMLElement>("net-mode-current-label");
  const netModeFeedback = req<HTMLElement>("net-mode-feedback");

  // ── About DOM refs ──────────────────────────────────────────────────────
  const aboutVersionBadge = req<HTMLElement>("about-version-badge");
  const aboutCurrentVersion = req<HTMLElement>("about-current-version");
  const aboutLatestVersion = req<HTMLElement>("about-latest-version");
  const aboutUpdateBadge = req<HTMLElement>("about-update-badge");
  const aboutUpdateSource = req<HTMLElement>("about-update-source");
  const aboutUpdateNotice = req<HTMLElement>("about-update-notice");
  const aboutNewReleaseBox = req<HTMLElement>("about-new-release-box");
  const aboutNewTag = req<HTMLElement>("about-new-tag");
  const aboutNewKind = req<HTMLElement>("about-new-kind");
  const aboutNewDate = req<HTMLElement>("about-new-date");
  const aboutNewSummary = req<HTMLElement>("about-new-summary");
  const aboutCheckBtn = req<HTMLButtonElement>("about-check-update-btn");
  const aboutOpenReleaseBtn = req<HTMLButtonElement>("about-open-release-btn");
  const aboutOpenMirrorBtn = req<HTMLButtonElement>("about-open-mirror-btn");
  const aboutOpenChangelogBtn = req<HTMLButtonElement>("about-open-changelog-btn");
  const aboutOpenRepoBtn = req<HTMLButtonElement>("about-open-repo-btn");
  const aboutApiVersion = req<HTMLElement>("about-api-version");
  const aboutNetHint = req<HTMLElement>("about-net-hint");

  // ── Settings tabs (left category nav → right panel) ─────────────────────
  function activateSettingsTab(tab: string): void {
    for (const btn of settingsTabs) {
      const active = btn.dataset.settingsTab === tab;
      btn.classList.toggle("is-active", active);
      btn.setAttribute("aria-selected", active ? "true" : "false");
      btn.tabIndex = active ? 0 : -1;
    }
    for (const panel of settingsPanels) {
      panel.classList.toggle("is-active", panel.dataset.settingsPanel === tab);
    }
  }

  for (const btn of settingsTabs) {
    btn.addEventListener("click", () => {
      if (btn.dataset.settingsTab) activateSettingsTab(btn.dataset.settingsTab);
    });
    btn.addEventListener("keydown", (event) => {
      const index = settingsTabs.indexOf(btn);
      let nextIndex = index;
      if (event.key === "ArrowDown") nextIndex = (index + 1) % settingsTabs.length;
      else if (event.key === "ArrowUp") nextIndex = (index - 1 + settingsTabs.length) % settingsTabs.length;
      else if (event.key === "Home") nextIndex = 0;
      else if (event.key === "End") nextIndex = settingsTabs.length - 1;
      else return;
      event.preventDefault();
      const next = settingsTabs[nextIndex];
      next?.focus();
      if (next?.dataset.settingsTab) activateSettingsTab(next.dataset.settingsTab);
    });
  }

  // ── Appearance: theme & effects (synced with top-bar controls) ──────────
  function syncThemeRadios(mode: string): void {
    currentThemeMode = mode === "light" || mode === "dark" ? mode : "system";
    for (const radio of themeRadios) {
      radio.checked = radio.value === currentThemeMode;
      radio.closest(".settings-choice")?.classList.toggle("is-selected", radio.checked);
    }
  }

  function effectsStatusText(
    preference: "auto" | "full" | "lite",
    effective: "full" | "lite",
    autoReason?: string | null,
  ): string {
    if (preference === "full") return "完整效果（手动指定）";
    if (preference === "lite") return "精简模式（手动指定）";
    if (effective === "lite") {
      return `自动 → 精简模式${autoReason ? `（检测到${autoReason}）` : "（检测到软件渲染环境）"}`;
    }
    return "自动 → 完整效果（图形加速正常）";
  }

  function syncEffectsRadios(
    preference: string,
    effective?: string | null,
    autoReason?: string | null,
  ): void {
    currentEffectsPreference =
      preference === "full" || preference === "lite" ? preference : "auto";
    for (const radio of effectsRadios) {
      radio.checked = radio.value === currentEffectsPreference;
      radio.closest(".settings-choice")?.classList.toggle("is-selected", radio.checked);
    }
    const domEffective =
      effective === "lite" || document.documentElement.dataset.effects === "lite" ? "lite" : "full";
    effectsStatus.textContent = effectsStatusText(
      currentEffectsPreference,
      domEffective,
      autoReason,
    );
  }

  try {
    const storedTheme = window.localStorage.getItem("opakt-theme-mode");
    syncThemeRadios(storedTheme ?? "system");
    const storedEffects = window.localStorage.getItem("opakt-effects-mode");
    syncEffectsRadios(storedEffects ?? "auto", document.documentElement.dataset.effects);
  } catch {
    syncThemeRadios(document.documentElement.dataset.theme ?? "system");
    syncEffectsRadios("auto", document.documentElement.dataset.effects);
  }

  for (const radio of themeRadios) {
    radio.addEventListener("change", () => {
      if (!radio.checked) return;
      document.dispatchEvent(
        new CustomEvent("opakt:theme-request", { detail: { mode: radio.value } }),
      );
    });
  }

  for (const radio of effectsRadios) {
    radio.addEventListener("change", () => {
      if (!radio.checked) return;
      document.dispatchEvent(
        new CustomEvent("opakt:effects-request", { detail: { mode: radio.value } }),
      );
    });
  }

  document.addEventListener("opakt:theme-changed", (event) => {
    const mode = (event as CustomEvent<{ mode?: string }>).detail?.mode ?? "system";
    syncThemeRadios(mode);
  });

  document.addEventListener("opakt:effects-changed", (event) => {
    const detail = (event as CustomEvent<{
      preference?: string;
      effective?: string;
      autoReason?: string | null;
    }>).detail;
    syncEffectsRadios(detail?.preference ?? "auto", detail?.effective, detail?.autoReason);
  });

  // ── Network mode rendering & persistence ────────────────────────────────
  function applyNetworkModeUI(mode: NetworkMode): void {
    currentNetworkMode = mode;
    netModeCurrentLabel.textContent = networkModeLabel(mode);
    for (const radio of netModeRadios) {
      radio.checked = radio.value === mode;
      const label = radio.closest<HTMLElement>(".net-option");
      if (label) {
        label.classList.toggle("is-selected", radio.checked);
      }
    }
    aboutNetHint.textContent =
      mode === "mirror"
        ? "当前网络策略：加速镜像优先（gh-proxy.com）。检查更新与联网同步会优先走镜像，同时也可直接点下方按钮打开下载页。"
        : mode === "official"
          ? "当前网络策略：仅 GitHub 官方直连。若直连缓慢，可在「设置 → 网络与更新」改为自动选择或加速镜像优先。"
          : "当前网络策略：自动选择（官方直连不畅时自动切国内加速镜像）。下载安装包直连慢时可点「加速打开发布页」。";
  }

  async function loadSettings(): Promise<void> {
    try {
      const settings = await invoke<AppSettings>("opakt_get_settings");
      const mode: NetworkMode =
        settings.networkMode === "mirror" || settings.networkMode === "official"
          ? settings.networkMode
          : "auto";
      settingsLoaded = true;
      applyNetworkModeUI(mode);
    } catch (raw) {
      showFeedback(netModeFeedback, `读取网络设置失败：${describeError(raw)}`, "warn");
    }
  }

  async function saveNetworkMode(mode: NetworkMode): Promise<void> {
    if (savingNetwork) return;
    savingNetwork = true;
    const previous = currentNetworkMode;
    applyNetworkModeUI(mode);
    try {
      const saved = await invoke<AppSettings>("opakt_save_network_mode", { mode });
      applyNetworkModeUI(saved.networkMode);
      showFeedback(
        netModeFeedback,
        `已保存：${networkModeLabel(saved.networkMode)}。更新日志联网同步与检查更新会立即使用此策略。`,
        "ok",
      );
    } catch (raw) {
      applyNetworkModeUI(previous);
      showFeedback(netModeFeedback, `保存网络设置失败：${describeError(raw)}`, "warn");
    } finally {
      savingNetwork = false;
    }
  }

  for (const radio of netModeRadios) {
    radio.addEventListener("change", () => {
      if (!radio.checked) return;
      const value = radio.value;
      if (value === "auto" || value === "mirror" || value === "official") {
        hideFeedback(netModeFeedback);
        void saveNetworkMode(value);
      }
    });
  }

  // ── File association rendering & actions ────────────────────────────────

  function createAssocRow(item: FileAssocItem, platformSupported: boolean): HTMLElement {
    const row = el<HTMLDivElement>("div");
    row.className = "assoc-format-row";
    row.dataset.ext = item.ext;
    row.setAttribute("role", "listitem");

    const main = el<HTMLDivElement>("div");
    main.className = "assoc-row-main";
    const extInfo = el<HTMLDivElement>("div");
    extInfo.className = "assoc-ext-info";
    const extName = el<HTMLSpanElement>("span");
    extName.className = "assoc-ext-name";
    extName.textContent = `.${item.ext}`;
    const extLabel = el<HTMLSpanElement>("span");
    extLabel.className = "assoc-ext-label";
    extLabel.textContent = item.label;
    extInfo.append(extName, extLabel);

    const badge = el<HTMLSpanElement>("span");
    badge.className = "pref-badge";
    if (item.ext === "pakt") badge.id = "assoc-pakt-badge";
    if (!platformSupported) {
      setBadge(badge, "当前平台暂不支持", "neutral");
    } else if (item.isDefault) {
      setBadge(badge, "已是默认打开方式", "ok");
    } else if (item.hasUserChoice) {
      setBadge(badge, "系统已固定选择", "warn");
    } else {
      setBadge(badge, "未设为默认", "neutral");
    }
    main.append(extInfo, badge);

    const detail = el<HTMLParagraphElement>("p");
    detail.className = "assoc-detail";
    if (item.ext === "pakt") detail.id = "assoc-pakt-detail";
    if (!platformSupported) {
      detail.textContent = "系统默认打开方式关联目前仅支持 Windows 10 / 11（其他平台规划中）。";
    } else if (item.isDefault) {
      detail.textContent = `双击 .${item.ext} 文件将使用 Opakt 打开（已通过系统接口实时核验）。`;
    } else if (item.hasUserChoice) {
      const current = item.currentDefaultName ?? "其他程序";
      detail.textContent = `当前系统默认由「${current}」打开。Windows 已记录用户默认选择，可点击「系统选择窗口…」或「Windows 默认应用页」在系统界面确认切换。`;
    } else {
      const current = item.currentDefaultName
        ? `当前由「${item.currentDefaultName}」打开`
        : "当前尚未关联默认程序";
      detail.textContent = `${current}。设为默认后双击 .${item.ext} 将直接用 Opakt 打开并自动载入。`;
    }

    const actions = el<HTMLDivElement>("div");
    actions.className = "assoc-actions";

    const setBtn = el<HTMLButtonElement>("button");
    setBtn.type = "button";
    setBtn.className = "btn btn-small btn-primary";
    setBtn.dataset.assocAction = "set";
    setBtn.dataset.ext = item.ext;
    if (item.ext === "pakt") setBtn.id = "assoc-set-default-btn";
    setBtn.disabled = assocBusy || !platformSupported || item.isDefault;
    setBtn.textContent = item.isDefault ? "已设为默认" : "设为默认";

    const removeBtn = el<HTMLButtonElement>("button");
    removeBtn.type = "button";
    removeBtn.className = "btn btn-small";
    removeBtn.dataset.assocAction = "remove";
    removeBtn.dataset.ext = item.ext;
    if (item.ext === "pakt") removeBtn.id = "assoc-remove-default-btn";
    removeBtn.disabled =
      assocBusy || !platformSupported || (!item.isDefault && !item.openWithListed);
    removeBtn.textContent = "恢复默认";

    const choiceBtn = el<HTMLButtonElement>("button");
    choiceBtn.type = "button";
    choiceBtn.className = "btn btn-small";
    choiceBtn.dataset.assocAction = "choice";
    choiceBtn.dataset.ext = item.ext;
    choiceBtn.title = "调用 Windows 系统默认打开方式选择窗口";
    if (item.ext === "pakt") choiceBtn.id = "assoc-system-choice-btn";
    choiceBtn.disabled = assocBusy || !platformSupported;
    choiceBtn.textContent = "系统选择窗口…";

    actions.append(setBtn, removeBtn, choiceBtn);
    row.append(main, detail, actions);
    return row;
  }

  function renderAssocOverview(overview: FileAssocOverview): void {
    supportedExts = overview.supported.map((item) => item.ext);
    assocFormatList.replaceChildren();

    if (!overview.platformSupported) {
      assocSummary.textContent = "当前平台暂不支持文件关联设置（仅支持 Windows 10 / 11）。";
    } else if (overview.supported.length === 0) {
      assocSummary.textContent = "当前没有可设置关联的格式。";
    } else {
      const defaultCount = overview.supported.filter((item) => item.isDefault).length;
      assocSummary.textContent = `已识别 ${overview.supported.length} 种支持格式，其中 ${defaultCount} 种已用 Opakt 作为默认打开方式。`;
    }

    if (overview.supported.length === 0) {
      const empty = el<HTMLDivElement>("div");
      empty.className = "assoc-loading";
      empty.textContent = "未读取到支持格式信息。";
      assocFormatList.appendChild(empty);
    } else {
      for (const item of overview.supported) {
        assocFormatList.appendChild(createAssocRow(item, overview.platformSupported));
      }
    }

    const total = overview.supported.length;
    const listedCount = overview.supported.filter((item) => item.openWithListed).length;
    assocOpenWithCheck.disabled = assocBusy || !overview.platformSupported || total === 0;
    assocOpenWithCheck.checked = total > 0 && listedCount === total;
    assocOpenWithCheck.indeterminate = listedCount > 0 && listedCount < total;
    assocMsSettingsBtn.disabled = assocBusy || !overview.platformSupported;
  }

  async function refreshAssocOverview(): Promise<void> {
    try {
      const overview = await invoke<FileAssocOverview>("opakt_file_assoc_overview");
      renderAssocOverview(overview);
    } catch (raw) {
      assocSummary.textContent = "读取文件关联状态失败。";
      assocFormatList.replaceChildren();
      const msg = el<HTMLDivElement>("div");
      msg.className = "assoc-loading";
      msg.textContent = "无法读取系统关联状态，请稍后重试。";
      assocFormatList.appendChild(msg);
      showFeedback(assocFeedback, `读取文件关联状态失败：${describeError(raw)}`, "warn");
    }
  }

  function setAssocControlsBusy(busy: boolean): void {
    for (const btn of assocFormatList.querySelectorAll<HTMLButtonElement>("button")) {
      if (busy) {
        btn.disabled = true;
      }
    }
    if (busy) {
      assocOpenWithCheck.disabled = true;
      assocMsSettingsBtn.disabled = true;
    }
  }

  async function runAssocAction(
    command: string,
    args: Record<string, unknown>,
    successMessage?: string,
  ): Promise<void> {
    if (assocBusy) return;
    assocBusy = true;
    setAssocControlsBusy(true);
    hideFeedback(assocFeedback);
    try {
      const result = await invoke<FileAssocAction>(command, args);
      showFeedback(
        assocFeedback,
        successMessage ?? result.message,
        result.success ? "ok" : "warn",
      );
    } catch (raw) {
      showFeedback(assocFeedback, describeError(raw), "warn");
    } finally {
      assocBusy = false;
      await refreshAssocOverview();
    }
  }

  assocFormatList.addEventListener("click", (event) => {
    if (assocBusy || !(event.target instanceof Element)) return;
    const btn = event.target.closest<HTMLButtonElement>("[data-assoc-action]");
    if (!btn || btn.disabled) return;
    const ext = btn.dataset.ext;
    const action = btn.dataset.assocAction;
    if (!ext || !action) return;
    if (action === "set") {
      void runAssocAction("opakt_file_assoc_set_default", { ext });
    } else if (action === "remove") {
      void runAssocAction("opakt_file_assoc_remove_default", { ext });
    } else if (action === "choice") {
      void runAssocAction("opakt_file_assoc_open_user_choice", { ext });
    }
  });

  assocMsSettingsBtn.addEventListener("click", () => {
    void (async () => {
      try {
        await invoke("opakt_open_system_default_apps");
        showFeedback(
          assocFeedback,
          "已在系统「设置 → 应用 → 默认应用」中打开，可搜索 Opakt 或对应扩展名（如 .pakt、.zip）手动指定默认程序。",
          "info",
        );
      } catch (raw) {
        showFeedback(assocFeedback, `打开系统默认应用页失败：${describeError(raw)}`, "warn");
      }
    })();
  });

  assocOpenWithCheck.addEventListener("change", () => {
    void (async () => {
      if (assocBusy) return;
      const enabled = assocOpenWithCheck.checked;
      const exts = supportedExts.slice();
      if (exts.length === 0) return;
      assocBusy = true;
      setAssocControlsBusy(true);
      hideFeedback(assocFeedback);
      let ok = 0;
      const failed: string[] = [];
      for (const ext of exts) {
        try {
          const result = await invoke<FileAssocAction>("opakt_file_assoc_set_open_with", {
            ext,
            enabled,
          });
          if (result.success) ok += 1;
          else failed.push(ext);
        } catch {
          failed.push(ext);
        }
      }
      assocBusy = false;
      showFeedback(
        assocFeedback,
        `已为 ${ok} 种格式${enabled ? "加入" : "移出"}右键「打开方式」列表${failed.length ? `；${failed.length} 种失败（${failed.map((ext) => `.${ext}`).join("、")}）` : "。"}`,
        failed.length ? "warn" : "ok",
      );
      await refreshAssocOverview();
    })();
  });

  // ── Dialogs (mutually exclusive, never stacked with update log) ──────────
  const aboutDialog: DialogHandle = createDialog({
    modalId: "about-modal",
    closeBtnId: "about-close-btn",
    triggerIds: ["status-about-btn"],
    onOpen: () => {
      void prepareAboutOpen();
    },
    closeSiblings: () => settingsDialog.close(),
  });

  const settingsDialog: DialogHandle = createDialog({
    modalId: "settings-modal",
    closeBtnId: "settings-close-btn",
    triggerIds: ["settings-open-btn"],
    onOpen: () => {
      hideFeedback(netModeFeedback);
      hideFeedback(assocFeedback);
      void invoke<AppSettings>("opakt_get_settings")
        .then((s) => {
          settingsLoaded = true;
          applyNetworkModeUI(s.networkMode);
        })
        .catch(() => {
          void loadSettings();
        });
      void refreshAssocOverview();
    },
    closeSiblings: () => aboutDialog.close(),
  });

  void loadSettings();
  settingsBadgeBtn.setAttribute("aria-expanded", "false");
  aboutStatusBtn.setAttribute("aria-expanded", "false");
  settingsBadgeBtn.addEventListener("click", () => settingsDialog.open());
  aboutStatusBtn.addEventListener("click", () => aboutDialog.open());
  // ── About: version info & update check ──────────────────────────────────
  async function prepareAboutOpen(): Promise<void> {
    if (checkingUpdate) return;
    // Reset to an honest unchecked baseline on every fresh open so a previous session's
    // badge/release card never mixes with a freshly read local cache version.
    lastOnlineTag = null;
    setBadge(aboutUpdateBadge, "未检查", "neutral");
    aboutNewReleaseBox.classList.add("hidden");
    hideFeedback(aboutUpdateNotice);

    if (!versionLoaded) {
      try {
        const v = await invoke<string>("opakt_app_version");
        const pretty = formatDisplayVersion(v);
        aboutVersionBadge.textContent = pretty;
        aboutCurrentVersion.textContent = pretty;
        versionLoaded = true;
      } catch {
        aboutVersionBadge.textContent = "版本读取中";
      }
      try {
        const caps = await invoke<{ apiVersion?: string }>("opakt_capabilities");
        if (caps && typeof caps.apiVersion === "string") {
          aboutApiVersion.textContent = caps.apiVersion;
        }
      } catch {
        // Keep compile-time known fallback text.
      }
    }

    if (!settingsLoaded) {
      await loadSettings();
    }
    applyNetworkModeUI(currentNetworkMode);

    // Show cached local snapshot purely as *reference* — never claim "up to date" from cache.
    try {
      const local = await invoke<ChangelogSnapshot>("opakt_changelog_local");
      if (checkingUpdate) return;
      if (local.latestVersion) {
        aboutUpdateSource.textContent = `本地最近同步记录：线上版本 ${formatDisplayVersion(local.latestVersion)}${formatTimeHm(local.fetchedAtUnixMs) ? `（${formatTimeHm(local.fetchedAtUnixMs)}）` : ""}。点击「检查更新」与 GitHub 实时核对。`;
      } else if (aboutUpdateBadge.textContent === "未检查") {
        aboutUpdateSource.textContent = `仅在点击「检查更新」时联网（当前策略：${networkModeLabel(currentNetworkMode)}，含预览版）。`;
      }
    } catch {
      // Local cache read is best-effort.
    }
  }

  function findTargetRelease(snap: ChangelogSnapshot): ReleaseNote | null {
    if (snap.latestVersion) {
      const found = snap.releases.find(
        (r) => r.version === snap.latestVersion || r.tag === `v${snap.latestVersion}`,
      );
      if (found) return found;
    }
    return snap.releases.find((r) => r.isNewer) ?? snap.releases[0] ?? null;
  }

  async function checkUpdateOnline(): Promise<void> {
    if (checkingUpdate) return;
    checkingUpdate = true;
    aboutCheckBtn.disabled = true;
    aboutCheckBtn.textContent = "检查中…";
    setBadge(aboutUpdateBadge, "检查中…", "neutral");
    hideFeedback(aboutUpdateNotice);
    aboutNewReleaseBox.classList.add("hidden");
    aboutUpdateSource.textContent = `正在按「${networkModeLabel(currentNetworkMode)}」策略连接 GitHub 版本源（自动切换官方与加速镜像）…`;
    try {
      const snap = await invoke<ChangelogSnapshot>("opakt_changelog_sync");
      const timeText = formatTimeHm(snap.fetchedAtUnixMs) || formatTimeHm(Date.now());

      if (snap.source !== "github") {
        // Offline fallback to local cache or bundled snapshot — NEVER claim up-to-date.
        setBadge(aboutUpdateBadge, "联网检查未完成", "warn");
        aboutLatestVersion.textContent = "未能从线上获取";
        const cachedHint =
          snap.latestVersion && snap.source === "cache"
            ? `本地缓存中上次同步到的最新版本为 ${formatDisplayVersion(snap.latestVersion)}，但当前无法确认线上是否有更新。`
            : "";
        const extra = snap.notice ? `（${snap.notice}）` : "";
        showFeedback(
          aboutUpdateNotice,
          `未能连接 GitHub 官方或加速镜像源，本次未获取到线上版本信息${extra}。${cachedHint}建议：1) 在「设置 → 网络与更新」切换为「加速镜像优先」后重试；2) 若已开启代理/VPN，确认系统代理生效或切换为「仅 GitHub 官方直连」；3) 直接点下方「加速打开发布页」用浏览器查看。`,
          "warn",
        );
        aboutUpdateSource.textContent = `本次联网未成功 · 当前网络策略：${networkModeLabel(currentNetworkMode)} · 不会把离线缓存误报为「已是最新」`;
        lastOnlineTag = null;
        return;
      }

      // Genuine online success (official or mirror channel).
      lastOnlineTag = snap.latestVersion ? `v${snap.latestVersion}` : null;
      const sourceLabel = onlineChannelLabel(snap.channel);
      aboutUpdateSource.textContent = `数据来源：${sourceLabel}${timeText ? ` · 检查时间 ${timeText}` : ""} · 当前策略：${networkModeLabel(currentNetworkMode)}`;

      if (snap.updateAvailable && snap.latestVersion) {
        setBadge(aboutUpdateBadge, "发现新版本", "accent");
        aboutLatestVersion.textContent = formatDisplayVersion(snap.latestVersion);
        showFeedback(
          aboutUpdateNotice,
          `发现新版本 ${formatDisplayVersion(snap.latestVersion)}（当前 ${formatDisplayVersion(snap.currentVersion)}）。Opakt 不会自动下载或安装，可在下方查看摘要并前往发布页获取安装包。`,
          "ok",
        );
        const rel = findTargetRelease(snap);
        if (rel) {
          aboutNewTag.textContent = rel.tag || formatDisplayVersion(rel.version);
          aboutNewKind.textContent = rel.prerelease ? "预览版" : "正式版";
          aboutNewKind.dataset.tone = rel.prerelease ? "warn" : "ok";
          aboutNewDate.textContent = rel.publishedDate || "";
          aboutNewSummary.textContent = summarizeReleaseBody(rel.bodyMarkdown, 150);
          aboutNewReleaseBox.classList.remove("hidden");
          if (rel.tag) lastOnlineTag = rel.tag;
        }
      } else {
        setBadge(aboutUpdateBadge, "已是最新", "ok");
        aboutLatestVersion.textContent = snap.latestVersion
          ? formatDisplayVersion(snap.latestVersion)
          : "已核对（暂无比当前更新的发布）";
        showFeedback(
          aboutUpdateNotice,
          `当前版本 ${formatDisplayVersion(snap.currentVersion)} 已与 GitHub 线上最新发布版本对齐（已包含预览版，过滤草稿）。${snap.notice ? ` ${snap.notice}` : ""}`,
          "ok",
        );
        // Still show the newest release entry summary if available for context.
        const latestEntry = snap.releases[0] ?? null;
        if (latestEntry) {
          aboutNewTag.textContent = latestEntry.tag || formatDisplayVersion(latestEntry.version);
          aboutNewKind.textContent = latestEntry.prerelease ? "预览版" : "正式版";
          aboutNewKind.dataset.tone = latestEntry.prerelease ? "warn" : "ok";
          aboutNewDate.textContent = latestEntry.publishedDate || "";
          aboutNewSummary.textContent = summarizeReleaseBody(latestEntry.bodyMarkdown, 150);
          aboutNewReleaseBox.classList.remove("hidden");
        }
      }
    } catch (raw) {
      setBadge(aboutUpdateBadge, "联网检查未完成", "warn");
      aboutLatestVersion.textContent = "未能从线上获取";
      aboutUpdateSource.textContent = `本次检查未完成 · 当前策略：${networkModeLabel(currentNetworkMode)}`;
      showFeedback(
        aboutUpdateNotice,
        `检查更新失败：${describeError(raw)}。可在「设置 → 网络与更新源」切换为「加速镜像优先」后重试，或点击「加速打开发布页」用浏览器查看。`,
        "warn",
      );
      lastOnlineTag = null;
    } finally {
      checkingUpdate = false;
      aboutCheckBtn.disabled = false;
      aboutCheckBtn.textContent = "检查更新";
    }
  }

  aboutCheckBtn.addEventListener("click", () => {
    void checkUpdateOnline();
  });

  aboutOpenReleaseBtn.addEventListener("click", () => {
    void (async () => {
      try {
        await invoke("opakt_open_release_page", { tag: lastOnlineTag });
      } catch (raw) {
        showFeedback(aboutUpdateNotice, `打开发布页失败：${describeError(raw)}`, "warn");
      }
    })();
  });

  aboutOpenMirrorBtn.addEventListener("click", () => {
    void (async () => {
      try {
        await invoke("opakt_open_release_mirror_page", { tag: lastOnlineTag });
      } catch (raw) {
        showFeedback(
          aboutUpdateNotice,
          `通过加速镜像打开发布页失败：${describeError(raw)}。可改点「GitHub 发布页」直接打开官方页面。`,
          "warn",
        );
      }
    })();
  });

  aboutOpenChangelogBtn.addEventListener("click", () => {
    aboutDialog.close();
    document.getElementById("status-changelog-btn")?.click();
  });

  aboutOpenRepoBtn.addEventListener("click", () => {
    void (async () => {
      try {
        await invoke("opakt_open_external_https", {
          url: "https://github.com/ashes68/opakt",
        });
      } catch (raw) {
        showFeedback(aboutUpdateNotice, `打开仓库主页失败：${describeError(raw)}`, "warn");
      }
    })();
  });
}
