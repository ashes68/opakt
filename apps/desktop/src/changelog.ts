import { invoke } from "@tauri-apps/api/core";

export type ChangelogSource = "bundled" | "cache" | "github";
export type NoticeKind = "info" | "warn";

export type ReleaseNote = {
  version: string;
  tag: string;
  name: string;
  publishedAt: string;
  publishedDate: string;
  prerelease: boolean;
  htmlUrl: string;
  bodyMarkdown: string;
  isCurrent: boolean;
  isNewer: boolean;
};

export type ChangelogSnapshot = {
  apiVersion: string;
  currentVersion: string;
  source: ChangelogSource;
  channel: string;
  fetchedAtUnixMs: number | null;
  bundledLatestVersion: string | null;
  bundledHasCurrent: boolean;
  hasCache: boolean;
  releases: ReleaseNote[];
  updateAvailable: boolean;
  latestVersion: string | null;
  notice: string | null;
  noticeKind: NoticeKind;
};

type BannerState = {
  text: string;
  kind: NoticeKind;
} | null;

/**
 * Strict front-end pre-filter for https links. Backend `opakt_open_external_https`
 * re-validates every URL independently before calling ShellExecuteW.
 */
export function isSafeHttpsUrl(raw: string): boolean {
  const url = raw.trim();
  if (url.length < 12 || url.length > 2048 || !url.startsWith("https://")) {
    return false;
  }
  if (/\s/.test(url) || url.includes("\\") || url.includes("\0") || url.includes("..")) {
    return false;
  }
  const rest = url.slice("https://".length);
  const host = rest.split(/[/?#]/, 1)[0] ?? "";
  if (!host.includes(".") || host.startsWith(".") || host.endsWith(".") || host.includes(":") || host.includes("@")) {
    return false;
  }
  const tld = host.slice(host.lastIndexOf(".") + 1);
  return tld.length >= 2 && /^[a-zA-Z]+$/.test(tld);
}

function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  className?: string,
  text?: string,
): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  if (className) {
    node.className = className;
  }
  if (text !== undefined) {
    node.textContent = text;
  }
  return node;
}

function makeExternalLink(label: string, url: string, onOpenExternal: (url: string) => void): Node {
  if (!isSafeHttpsUrl(url)) {
    return document.createTextNode(label);
  }
  // Use a <button> instead of <a href> so WebView navigation / middle-click / context-menu
  // open are physically impossible; opening always goes through the Rust backend.
  const btn = el("button", "md-link", label);
  btn.type = "button";
  btn.title = url;
  btn.dataset.externalUrl = url;
  btn.addEventListener("click", (event) => {
    event.preventDefault();
    event.stopPropagation();
    onOpenExternal(url);
  });
  return btn;
}

/** Render a small inline Markdown subset (`code`, **bold**, *italic*, [label](https://...), bare https://). */
function appendInline(target: HTMLElement, text: string, onOpenExternal: (url: string) => void, depth = 0): void {
  if (depth > 4) {
    target.appendChild(document.createTextNode(text));
    return;
  }
  let i = 0;
  let plainStart = 0;
  const flushPlain = (end: number) => {
    if (end > plainStart) {
      target.appendChild(document.createTextNode(text.slice(plainStart, end)));
    }
  };

  while (i < text.length) {
    // Inline code
    if (text[i] === "`") {
      const end = text.indexOf("`", i + 1);
      if (end > i + 1) {
        flushPlain(i);
        target.appendChild(el("code", "md-code", text.slice(i + 1, end)));
        i = end + 1;
        plainStart = i;
        continue;
      }
    }
    // Bold **...**
    if (text.startsWith("**", i)) {
      const end = text.indexOf("**", i + 2);
      if (end > i + 2) {
        flushPlain(i);
        const strong = el("strong");
        appendInline(strong, text.slice(i + 2, end), onOpenExternal, depth + 1);
        target.appendChild(strong);
        i = end + 2;
        plainStart = i;
        continue;
      }
    }
    // Link [label](url)
    if (text[i] === "[") {
      const closeLabel = text.indexOf("](", i + 1);
      if (closeLabel > i) {
        const closeUrl = text.indexOf(")", closeLabel + 2);
        if (closeUrl > closeLabel + 2) {
          const label = text.slice(i + 1, closeLabel);
          const url = text.slice(closeLabel + 2, closeUrl).trim();
          if (isSafeHttpsUrl(url)) {
            flushPlain(i);
            target.appendChild(makeExternalLink(label, url, onOpenExternal));
            i = closeUrl + 1;
            plainStart = i;
            continue;
          }
        }
      }
    }
    // Bare https:// URL
    if (text.startsWith("https://", i)) {
      let end = i + 8;
      while (end < text.length && !/[\s<>()[\]"'`]/.test(text[end])) {
        end += 1;
      }
      // Trim trailing punctuation commonly adjacent to URLs in Chinese/English prose.
      while (end > i + 8 && /[.,;:!?，。；：！？）]/.test(text[end - 1])) {
        end -= 1;
      }
      const url = text.slice(i, end);
      if (isSafeHttpsUrl(url)) {
        flushPlain(i);
        target.appendChild(makeExternalLink(url, url, onOpenExternal));
        i = end;
        plainStart = i;
        continue;
      }
    }
    i += 1;
  }
  flushPlain(text.length);
}

function splitTableRow(line: string): string[] {
  let s = line.trim();
  if (s.startsWith("|")) {
    s = s.slice(1);
  }
  if (s.endsWith("|") && !s.endsWith("\\|")) {
    s = s.slice(0, -1);
  }
  const cells: string[] = [];
  let cur = "";
  for (let i = 0; i < s.length; i += 1) {
    if (s[i] === "\\" && s[i + 1] === "|") {
      cur += "|";
      i += 1;
    } else if (s[i] === "|") {
      cells.push(cur.trim());
      cur = "";
    } else {
      cur += s[i];
    }
  }
  cells.push(cur.trim());
  return cells;
}

function isTableSeparator(line: string): boolean {
  if (!line.includes("|") || !line.includes("-")) {
    return false;
  }
  return splitTableRow(line).every((c) => /^:?-{2,}:?$/.test(c));
}

/**
 * Deterministic, XSS-free Markdown subset renderer. Uses only createElement + textContent
 * (zero innerHTML) and is shared for bundled, cached and Atom-derived notes.
 */
export function renderMarkdownInto(
  container: HTMLElement,
  markdown: string,
  onOpenExternal: (url: string) => void,
): void {
  container.replaceChildren();
  const lines = markdown.replace(/\r\n/g, "\n").split("\n");
  let i = 0;

  const isSpecialStart = (idx: number): boolean => {
    const l = lines[idx] ?? "";
    const t = l.trim();
    return (
      t === "" ||
      t.startsWith("```") ||
      t.startsWith("|") ||
      /^#{2,4}\s+/.test(t) ||
      /^(-{3,}|\*{3,})$/.test(t) ||
      t.startsWith(">") ||
      /^[-*]\s+/.test(t) ||
      /^\d+\.\s+/.test(t)
    );
  };

  while (i < lines.length) {
    const raw = lines[i] ?? "";
    const t = raw.trim();

    if (t === "") {
      i += 1;
      continue;
    }

    // Code fence
    if (t.startsWith("```")) {
      const buf: string[] = [];
      i += 1;
      while (i < lines.length && !(lines[i] ?? "").trim().startsWith("```")) {
        buf.push(lines[i] ?? "");
        i += 1;
      }
      if (i < lines.length) {
        i += 1; // closing fence
      }
      const pre = el("pre", "md-pre");
      const code = el("code");
      code.textContent = buf.join("\n");
      pre.appendChild(code);
      container.appendChild(pre);
      continue;
    }

    // GFM table
    if (t.startsWith("|") && i + 1 < lines.length && isTableSeparator(lines[i + 1] ?? "")) {
      const headers = splitTableRow(t);
      const colCount = headers.length;
      const wrap = el("div", "md-table-wrap");
      const table = el("table", "md-table");
      const thead = el("thead");
      const headTr = el("tr");
      for (const h of headers) {
        const th = el("th");
        appendInline(th, h, onOpenExternal);
        headTr.appendChild(th);
      }
      thead.appendChild(headTr);
      table.appendChild(thead);
      const tbody = el("tbody");
      i += 2; // skip header + separator
      while (i < lines.length && (lines[i] ?? "").trim().startsWith("|")) {
        const cells = splitTableRow(lines[i] ?? "");
        const tr = el("tr");
        for (let c = 0; c < colCount; c += 1) {
          const td = el("td");
          appendInline(td, cells[c] ?? "", onOpenExternal);
          tr.appendChild(td);
        }
        tbody.appendChild(tr);
        i += 1;
      }
      table.appendChild(tbody);
      wrap.appendChild(table);
      container.appendChild(wrap);
      continue;
    }

    // Heading
    const headingMatch = /^(#{2,4})\s+(.+)$/.exec(t);
    if (headingMatch) {
      const level = headingMatch[1].length;
      const h = el(level <= 3 ? "h3" : "h4", level <= 3 ? "md-h3" : "md-h4");
      appendInline(h, headingMatch[2], onOpenExternal);
      container.appendChild(h);
      i += 1;
      continue;
    }

    // Horizontal rule
    if (/^(-{3,}|\*{3,})$/.test(t)) {
      container.appendChild(el("hr", "md-hr"));
      i += 1;
      continue;
    }

    // Blockquote
    if (t.startsWith(">")) {
      const quoteLines: string[] = [];
      while (i < lines.length && (lines[i] ?? "").trim().startsWith(">")) {
        quoteLines.push((lines[i] ?? "").trim().replace(/^>\s?/, ""));
        i += 1;
      }
      const bq = el("blockquote", "md-quote");
      const inner = el("div");
      renderMarkdownInto(inner, quoteLines.join("\n"), onOpenExternal);
      while (inner.firstChild) {
        bq.appendChild(inner.firstChild);
      }
      container.appendChild(bq);
      continue;
    }

    // Unordered list
    if (/^[-*]\s+/.test(t)) {
      const ul = el("ul", "md-ul");
      while (i < lines.length) {
        const m = /^[-*]\s+(.+)$/.exec((lines[i] ?? "").trim());
        if (!m) {
          break;
        }
        const li = el("li");
        appendInline(li, m[1], onOpenExternal);
        ul.appendChild(li);
        i += 1;
      }
      container.appendChild(ul);
      continue;
    }

    // Ordered list
    if (/^\d+\.\s+/.test(t)) {
      const ol = el("ol", "md-ol");
      while (i < lines.length) {
        const m = /^\d+\.\s+(.+)$/.exec((lines[i] ?? "").trim());
        if (!m) {
          break;
        }
        const li = el("li");
        appendInline(li, m[1], onOpenExternal);
        ol.appendChild(li);
        i += 1;
      }
      container.appendChild(ol);
      continue;
    }

    // Paragraph (merge soft-wrapped consecutive plain lines)
    const paraParts: string[] = [t];
    i += 1;
    while (i < lines.length && !isSpecialStart(i)) {
      paraParts.push((lines[i] ?? "").trim());
      i += 1;
    }
    const p = el("p", "md-p");
    appendInline(p, paraParts.join(" "), onOpenExternal);
    container.appendChild(p);
  }
}

function formatUnixMs(ms: number | null): string {
  if (ms === null || !Number.isFinite(ms) || ms <= 0) {
    return "";
  }
  const d = new Date(ms);
  if (Number.isNaN(d.getTime())) {
    return "";
  }
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

function sourceLabel(source: ChangelogSource): string {
  switch (source) {
    case "github":
      return "GitHub 在线";
    case "cache":
      return "本地缓存";
    default:
      return "随包内置";
  }
}

function channelLabel(snap: ChangelogSnapshot): string {
  if (snap.source === "github") {
    if (snap.channel === "api-mirror") {
      return "来源通道：加速镜像 · GitHub API";
    }
    if (snap.channel === "atom-mirror") {
      return "来源通道：加速镜像 · Atom 公开源";
    }
    return snap.channel === "atom" ? "来源通道：Atom 公开源" : "来源通道：GitHub API";
  }
  if (snap.source === "cache") {
    const time = formatUnixMs(snap.fetchedAtUnixMs);
    return time ? `上次同步：${time}` : "来自本地同步缓存";
  }
  return "编译进程序的离线快照";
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

export async function setupChangelog(): Promise<void> {
  const byId = <T extends HTMLElement>(id: string): T | null => document.getElementById(id) as T | null;

  const badgeBtn = byId<HTMLButtonElement>("version-badge-btn");
  const statusBtn = byId<HTMLButtonElement>("status-changelog-btn");
  const modal = byId<HTMLDivElement>("changelog-modal");
  const closeBtn = byId<HTMLButtonElement>("changelog-close-btn");
  const syncBtn = byId<HTMLButtonElement>("changelog-sync-btn");
  const clearCacheBtn = byId<HTMLButtonElement>("changelog-clear-cache-btn");
  const githubBtn = byId<HTMLButtonElement>("changelog-github-btn");
  const sourceBadge = byId<HTMLElement>("changelog-source-badge");
  const currentVersionEl = byId<HTMLElement>("changelog-current-version");
  const channelTextEl = byId<HTMLElement>("changelog-channel-text");
  const noticeEl = byId<HTMLDivElement>("changelog-notice");
  const updateBanner = byId<HTMLDivElement>("changelog-update-banner");
  const updateBannerText = byId<HTMLElement>("changelog-update-banner-text");
  const viewLatestBtn = byId<HTMLButtonElement>("changelog-view-latest-btn");
  const navList = byId<HTMLDivElement>("changelog-nav-list");
  const detailEl = byId<HTMLDivElement>("changelog-detail");

  if (
    !modal ||
    !closeBtn ||
    !syncBtn ||
    !clearCacheBtn ||
    !githubBtn ||
    !sourceBadge ||
    !currentVersionEl ||
    !channelTextEl ||
    !noticeEl ||
    !updateBanner ||
    !updateBannerText ||
    !viewLatestBtn ||
    !navList ||
    !detailEl
  ) {
    return;
  }

  let appVersion = "0.1.0-preview.3";
  let snapshot: ChangelogSnapshot | null = null;
  let selectedVersion: string | null = null;
  let modalOpen = false;
  let localLoading = false;
  let syncing = false;
  let clearing = false;
  let banner: BannerState = null;
  let returnFocusEl: HTMLElement | null = null;

  const applyVersionText = () => {
    const display = `v${appVersion}`;
    if (badgeBtn) {
      badgeBtn.textContent = display;
      badgeBtn.title = `Opakt ${display} · 点击查看版本与更新日志`;
    }
    if (statusBtn) {
      statusBtn.textContent = `更新日志 · ${display}`;
      statusBtn.title = `当前版本 ${display}，点击查看更新日志`;
    }
  };
  applyVersionText();

  try {
    const v = await invoke<string>("opakt_app_version");
    if (typeof v === "string" && v.trim()) {
      appVersion = v.trim();
      applyVersionText();
    }
  } catch {
    // Keep tauri.conf.json-matching static fallback text; non-fatal.
  }

  const setBanner = (text: string | null, kind: NoticeKind = "info") => {
    banner = text ? { text, kind } : null;
    renderBanner();
  };

  const renderBanner = () => {
    const effective: BannerState =
      banner ??
      (snapshot?.notice ? { text: snapshot.notice, kind: snapshot.noticeKind } : null);
    if (!effective) {
      noticeEl.classList.add("hidden");
      noticeEl.textContent = "";
      noticeEl.dataset.kind = "info";
      return;
    }
    noticeEl.textContent = effective.text;
    noticeEl.dataset.kind = effective.kind;
    noticeEl.classList.remove("hidden");
  };

  const updateButtons = () => {
    syncBtn.disabled = syncing || localLoading;
    syncBtn.textContent = syncing ? "正在同步…" : "联网同步";
    clearCacheBtn.classList.toggle("hidden", !snapshot?.hasCache);
    clearCacheBtn.disabled = clearing || syncing;
    clearCacheBtn.textContent = clearing ? "正在清除…" : "清除本地缓存";
  };

  const openReleasePage = (tag: string | null) => {
    void invoke("opakt_open_release_page", { tag }).catch((raw) => {
      setBanner(describeError(raw), "warn");
    });
  };

  const openExternal = (url: string) => {
    if (!isSafeHttpsUrl(url)) {
      setBanner("已拦截不安全或非 HTTPS 的外部链接。", "warn");
      return;
    }
    void invoke("opakt_open_external_https", { url }).catch((raw) => {
      setBanner(describeError(raw), "warn");
    });
  };

  const selectVersion = (version: string | null, keepDetailScroll = false) => {
    selectedVersion = version;
    renderContent(keepDetailScroll);
  };

  const renderNav = () => {
    navList.replaceChildren();
    const releases = snapshot?.releases ?? [];
    releases.forEach((rel, idx) => {
      const versionKey = rel.tag || `v${rel.version}`;
      const item = el("button", "changelog-nav-item");
      item.type = "button";
      item.setAttribute("role", "option");
      item.setAttribute("aria-selected", String(versionKey === selectedVersion));

      const top = el("span", "changelog-nav-top");
      top.appendChild(el("span", "changelog-nav-ver", versionKey));
      item.appendChild(top);

      const meta = el("span", "changelog-nav-meta");
      if (rel.publishedDate) {
        meta.appendChild(el("span", "changelog-nav-date", rel.publishedDate));
      }
      const badges = el("span", "changelog-nav-badges");
      if (rel.isCurrent || rel.version === appVersion) {
        badges.appendChild(el("span", "changelog-pill pill-current", "当前"));
      } else if (rel.isNewer) {
        badges.appendChild(el("span", "changelog-pill pill-new", "新版"));
      }
      if (rel.prerelease) {
        badges.appendChild(el("span", "changelog-pill pill-pre", "预览"));
      }
      meta.appendChild(badges);
      item.appendChild(meta);

      item.addEventListener("click", () => {
        selectVersion(versionKey);
        const active = navList.querySelector<HTMLButtonElement>(".changelog-nav-item.is-active");
        active?.focus();
      });
      if (versionKey === selectedVersion || (selectedVersion === null && idx === 0)) {
        item.classList.add("is-active");
      }
      navList.appendChild(item);
    });
  };

  const renderDetail = () => {
    detailEl.replaceChildren();
    const releases = snapshot?.releases ?? [];
    if (releases.length === 0) {
      const empty = el("div", "changelog-empty");
      empty.appendChild(el("p", "changelog-empty-title", "暂无版本记录"));
      empty.appendChild(
        el("p", "changelog-empty-desc", "本地快照中暂未包含已发布版本的说明。如果你在线，可以点击右下角「联网同步」从 GitHub 拉取。"),
      );
      detailEl.appendChild(empty);
      return;
    }

    const rel = releases.find((r) => (r.tag || `v${r.version}`) === selectedVersion) ?? releases[0];

    const headRow = el("div", "changelog-detail-head");
    const titleWrap = el("div", "changelog-detail-title-wrap");
    titleWrap.appendChild(el("h3", "changelog-detail-title", rel.name || `Opakt ${rel.tag || rel.version}`));
    const subMeta = el("div", "changelog-detail-meta");
    subMeta.appendChild(el("span", "changelog-tag-mono", rel.tag || `v${rel.version}`));
    if (rel.publishedDate) {
      subMeta.appendChild(el("span", "changelog-date-text", `发布于 ${rel.publishedDate}`));
    }
    if (rel.isCurrent || rel.version === appVersion) {
      subMeta.appendChild(el("span", "changelog-pill pill-current", "当前版本"));
    } else if (rel.isNewer) {
      subMeta.appendChild(el("span", "changelog-pill pill-new", "新版本"));
    }
    titleWrap.appendChild(subMeta);
    headRow.appendChild(titleWrap);

    const openTagBtn = el("button", "btn btn-ghost btn-small changelog-release-page-btn", "GitHub 原页 ↗");
    openTagBtn.type = "button";
    openTagBtn.addEventListener("click", () => {
      // Only pass tags belonging to this repository; backend hardcodes the repository URL.
      const tag = rel.tag && /^[A-Za-z0-9._+-]{1,80}$/.test(rel.tag) ? rel.tag : null;
      openReleasePage(tag);
    });
    headRow.appendChild(openTagBtn);
    detailEl.appendChild(headRow);

    const bodyWrap = el("div", "changelog-markdown");
    if (rel.bodyMarkdown.trim()) {
      // Avoid duplicate back-to-back titles when the release body itself starts with
      // an "## Opakt vX.Y.Z ..." heading repeating the header card's name/version.
      const rawLines = rel.bodyMarkdown.replace(/\r\n/g, "\n").split("\n");
      let firstNonEmpty = -1;
      for (let i = 0; i < rawLines.length; i += 1) {
        if ((rawLines[i] ?? "").trim() !== "") {
          firstNonEmpty = i;
          break;
        }
      }
      if (firstNonEmpty !== -1) {
        const m = /^#{2,4}\s+(.+)$/.exec((rawLines[firstNonEmpty] ?? "").trim());
        if (m) {
          const headingPlain = m[1].replace(/[*`]/g, "").trim();
          const norm = (s: string) => s.replace(/\s+/g, "").toLowerCase();
          const nameN = norm(rel.name || "");
          const headN = norm(headingPlain);
          const sameByName = nameN.length > 0 && (nameN.includes(headN) || headN.includes(nameN));
          const sameByVer = headingPlain.includes(rel.version) && (headingPlain.includes("Opakt") || nameN.includes("opakt"));
          if (sameByName || sameByVer) {
            rawLines.splice(firstNonEmpty, 1);
          }
        }
      }
      renderMarkdownInto(bodyWrap, rawLines.join("\n"), openExternal);
    } else {
      bodyWrap.appendChild(el("p", "md-p", "该版本未填写详细更新说明，可点击右上角「GitHub 原页」查看发布附件与说明。"));
    }
    detailEl.appendChild(bodyWrap);
  };

  const renderContent = (keepDetailScroll = false) => {
    if (!snapshot) {
      return;
    }
    const prevScroll = detailEl.scrollTop;
    sourceBadge.textContent = sourceLabel(snapshot.source);
    sourceBadge.dataset.source = snapshot.source;
    currentVersionEl.textContent = `当前 v${snapshot.currentVersion || appVersion}`;
    channelTextEl.textContent = channelLabel(snapshot);

    const hasUpdate = Boolean(snapshot.updateAvailable && snapshot.latestVersion);
    updateBanner.classList.toggle("hidden", !hasUpdate);
    if (hasUpdate && snapshot.latestVersion) {
      updateBannerText.textContent = `发现新版本 v${snapshot.latestVersion}（当前 v${snapshot.currentVersion}）。Opakt 不会自动下载或安装，可查看更新说明后前往 GitHub 获取。`;
    }

    const versions = new Set(snapshot.releases.map((r) => r.tag || `v${r.version}`));
    if (!selectedVersion || !versions.has(selectedVersion)) {
      selectedVersion = snapshot.releases[0] ? snapshot.releases[0].tag || `v${snapshot.releases[0].version}` : null;
    }

    renderNav();
    renderDetail();
    detailEl.scrollTop = keepDetailScroll ? prevScroll : 0;
    renderBanner();
    updateButtons();
  };

  const loadLocal = async () => {
    localLoading = true;
    updateButtons();
    try {
      const snap = await invoke<ChangelogSnapshot>("opakt_changelog_local");
      snapshot = snap;
      banner = null;
      renderContent();
    } catch (raw) {
      setBanner(`读取本地更新日志失败：${describeError(raw)}`, "warn");
    } finally {
      localLoading = false;
      updateButtons();
    }
  };

  const openModal = () => {
    if (modalOpen) {
      return;
    }
    modalOpen = true;
    selectedVersion = null; // Each fresh open shows the newest release by default.
    returnFocusEl = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    modal.classList.remove("hidden");
    banner = null;
    // Clear previous list/detail while refreshing local snapshot so stale state never flashes.
    navList.replaceChildren();
    detailEl.replaceChildren(el("p", "changelog-loading-text", "正在读取本地更新日志…"));
    updateBanner.classList.add("hidden");
    renderBanner();
    closeBtn.focus();
    void loadLocal();
  };

  const closeModal = () => {
    if (!modalOpen) {
      return;
    }
    modalOpen = false;
    modal.classList.add("hidden");
    if (returnFocusEl && returnFocusEl.isConnected) {
      returnFocusEl.focus();
    }
    returnFocusEl = null;
  };

  const syncOnline = async () => {
    if (syncing || !modalOpen) {
      return;
    }
    syncing = true;
    setBanner("正在连接 GitHub Releases（若接口限流将自动改用公开 Atom 源）…", "info");
    updateButtons();
    try {
      const snap = await invoke<ChangelogSnapshot>("opakt_changelog_sync");
      if (!modalOpen) {
        snapshot = snap;
        return;
      }
      snapshot = snap;
      // Show result message briefly in banner only when falling back or failing to fetch anything.
      if (snap.notice) {
        banner = { text: snap.notice, kind: snap.noticeKind };
      } else if (snap.source === "github") {
        const label = snap.channel === "atom" ? "Atom 公开源" : "GitHub API";
        banner = {
          text: `已从 GitHub 同步 ${snap.releases.length} 个版本的更新日志（${label}），并已保存离线缓存。`,
          kind: "info",
        };
      } else {
        banner = null;
      }
      renderContent();
    } catch (raw) {
      // Never propagate to the global #error-banner: keep archive work undisturbed.
      setBanner(`联网同步未完成：${describeError(raw)}（当前仍显示本地日志，不影响离线使用）`, "warn");
      updateButtons();
    } finally {
      syncing = false;
      updateButtons();
    }
  };

  const clearCache = async () => {
    if (clearing || syncing) {
      return;
    }
    clearing = true;
    updateButtons();
    try {
      const snap = await invoke<ChangelogSnapshot>("opakt_changelog_clear_cache");
      snapshot = snap;
      banner = { text: "已清除本地缓存，当前显示随安装包内置的更新日志。", kind: "info" };
      renderContent();
    } catch (raw) {
      setBanner(`清除本地缓存失败：${describeError(raw)}`, "warn");
    } finally {
      clearing = false;
      updateButtons();
    }
  };

  badgeBtn?.addEventListener("click", openModal);
  statusBtn?.addEventListener("click", openModal);
  closeBtn.addEventListener("click", closeModal);
  syncBtn.addEventListener("click", () => void syncOnline());
  clearCacheBtn.addEventListener("click", () => void clearCache());
  githubBtn.addEventListener("click", () => openReleasePage(null));
  viewLatestBtn.addEventListener("click", () => {
    const snap = snapshot;
    if (!snap || !snap.latestVersion) {
      return;
    }
    const latest = snap.latestVersion;
    const target = snap.releases.find(
      (r) => r.version === latest || r.tag === `v${latest}` || r.tag === latest,
    );
    selectVersion(target ? target.tag || `v${target.version}` : (snap.releases[0]?.tag ?? null));
  });

  modal.addEventListener("mousedown", (event) => {
    if (event.target === modal) {
      closeModal();
    }
  });

  // Capture phase Escape handling so closing this dialog never triggers main.ts's pack modal handler.
  document.addEventListener(
    "keydown",
    (event) => {
      if (!modalOpen) {
        return;
      }
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        closeModal();
        return;
      }
      if (event.key === "Tab") {
        const focusables = Array.from(
          modal.querySelectorAll<HTMLElement>("button:not([disabled]), [tabindex]:not([tabindex='-1'])"),
        ).filter((n) => !n.classList.contains("hidden") && n.offsetParent !== null);
        if (focusables.length === 0) {
          return;
        }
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
}
