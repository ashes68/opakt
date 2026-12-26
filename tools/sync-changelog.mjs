#!/usr/bin/env node
// Sync the bundled offline changelog (CHANGELOG.md) with GitHub Releases.
//
// The marked block between <!-- opakt-releases:begin --> and
// <!-- opakt-releases:end --> is managed by this script and parsed at compile
// time by Opakt's changelog module (embedded via include_str!). Content outside
// the markers is preserved verbatim, so hand-written release notes drafts can
// live above the block without being treated as published versions.
//
// Usage:
//   node tools/sync-changelog.mjs                     Fetch GitHub Releases and update CHANGELOG.md
//   node tools/sync-changelog.mjs --check             Verify CHANGELOG.md matches GitHub Releases + version fields align
//   node tools/sync-changelog.mjs --from-json <file>  Render CHANGELOG.md from a saved GitHub API JSON array
//   node tools/sync-changelog.mjs --self-test         Run offline self-tests (no network, no file writes)

import { readFileSync, writeFileSync, existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import path from "node:path";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const CHANGELOG_PATH = path.join(ROOT, "CHANGELOG.md");
const BEGIN_MARK = "<!-- opakt-releases:begin -->";
const END_MARK = "<!-- opakt-releases:end -->";
const RELEASES_API = "https://api.github.com/repos/ashes68/opakt/releases?per_page=100";

const HEADER_TEMPLATE = `# Opakt 更新日志

本文件记录 Opakt 已发布版本的更新说明，与 [GitHub Releases](https://github.com/ashes68/opakt/releases) 保持同步。

- **在线同步**：在应用内打开「版本与更新日志」，点击「联网同步 GitHub 日志」即可拉取线上最新发布说明（仅主动点击时请求，不上传任何本地数据）。
- **离线可用**：本文件在编译时直接嵌入 Opakt 程序本体。断网、无网络权限或使用便携单文件版时，应用会自动使用「本地最近同步缓存 → 随包内置日志」展示更新记录。
- **发版维护**：在 GitHub 发布 Release 后运行 \`node tools/sync-changelog.mjs\` 刷新随包快照；\`node tools/sync-changelog.mjs --check\` 可校验本文件与线上 Releases 及三处版本号是否一致。

<!-- opakt-releases:begin -->

<!-- opakt-releases:end -->
`;

export function parseSemver(raw) {
  const text = String(raw ?? "").trim().replace(/^v/i, "");
  const match = /^(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?(?:\+[0-9A-Za-z.-]+)?$/.exec(text);
  if (!match) return null;
  return {
    major: Number(match[1]),
    minor: Number(match[2]),
    patch: Number(match[3]),
    pre: match[4] ? match[4].split(".") : [],
  };
}

export function compareSemver(a, b) {
  for (const key of ["major", "minor", "patch"]) {
    if (a[key] !== b[key]) return a[key] < b[key] ? -1 : 1;
  }
  if (a.pre.length === 0 && b.pre.length === 0) return 0;
  if (a.pre.length === 0) return 1; // release > prerelease
  if (b.pre.length === 0) return -1;
  const len = Math.max(a.pre.length, b.pre.length);
  for (let i = 0; i < len; i += 1) {
    if (i >= a.pre.length) return -1;
    if (i >= b.pre.length) return 1;
    const pa = a.pre[i];
    const pb = b.pre[i];
    if (pa === pb) continue;
    const na = /^\d+$/.test(pa);
    const nb = /^\d+$/.test(pb);
    if (na && nb) return Number(pa) < Number(pb) ? -1 : 1;
    if (na) return -1; // numeric identifiers < alphanumeric
    if (nb) return 1;
    return pa < pb ? -1 : 1;
  }
  return 0;
}

export function normalizeReleases(payload) {
  if (!Array.isArray(payload)) {
    throw new Error("GitHub Releases payload must be a JSON array");
  }
  const out = [];
  for (const item of payload) {
    if (!item || typeof item !== "object" || item.draft === true) continue;
    const tag = typeof item.tag_name === "string" ? item.tag_name.trim() : "";
    if (!tag || tag.length > 128 || !/^[A-Za-z0-9._+-]+$/.test(tag)) continue;
    const versionText = tag.replace(/^v/i, "");
    const parsed = parseSemver(versionText);
    if (!parsed) continue; // skip non-semver tags so version ordering stays truthful
    const body = typeof item.body === "string" ? item.body.replace(/\r\n/g, "\n").trim() : "";
    out.push({
      tag,
      version: versionText,
      prerelease: Boolean(item.prerelease),
      date: typeof item.published_at === "string" ? item.published_at.slice(0, 10) : "",
      name: typeof item.name === "string" ? item.name.trim() : "",
      body,
      parsed,
    });
  }
  out.sort((a, b) => {
    const cmp = compareSemver(b.parsed, a.parsed);
    if (cmp !== 0) return cmp;
    return a.date < b.date ? 1 : a.date > b.date ? -1 : 0;
  });
  return out;
}

export function renderManagedBlock(payload, channel = "api") {
  const ch = channel === "atom" ? "atom" : "api";
  const releases = normalizeReleases(payload);
  if (releases.length === 0) {
    throw new Error("Refusing to write an empty managed changelog block (no valid non-draft semver releases)");
  }
  const sections = releases.map((r) => {
    const datePart = r.date ? ` · ${r.date}` : "";
    const body = r.body || "（本版本未填写 Release 说明，可点击「查看原页」前往 GitHub Releases 查看详情。）";
    return [
      `## [${r.version}]${datePart}`,
      "",
      `- tag: \`${r.tag}\``,
      `- prerelease: \`${r.prerelease ? "true" : "false"}\``,
      "",
      body,
    ].join("\n");
  });
  // Channel marker sits inside BEGIN_MARK but before the first "## [...]" heading so the
  // in-app bundled parser (which only starts a section at "## [...]") ignores it completely.
  return `${BEGIN_MARK}\n<!-- opakt-releases-channel: ${ch} -->\n\n${sections.join("\n\n---\n\n")}\n\n${END_MARK}`;
}

export function extractManagedSummaries(markdownText) {
  const text = (markdownText ?? "").replace(/\r\n/g, "\n");
  const start = text.indexOf(BEGIN_MARK);
  const end = text.indexOf(END_MARK);
  if (start === -1 || end === -1 || end <= start) return null;
  const block = text.slice(start + BEGIN_MARK.length, end);
  const summaries = [];
  for (const line of block.split("\n")) {
    const t = line.trim();
    if (t.startsWith("## [") || t.startsWith("- tag:") || t.startsWith("- prerelease:")) {
      summaries.push(t);
    }
  }
  return summaries.join("\n");
}

export function extractRecordedChannel(markdownText) {
  const m = (markdownText ?? "").match(/<!-- opakt-releases-channel: (api|atom) -->/);
  return m ? m[1] : null;
}

export function replaceManagedBlock(existingText, payload, channel = "api") {
  const block = renderManagedBlock(payload, channel);
  const text = (existingText ?? "").replace(/\r\n/g, "\n");
  const start = text.indexOf(BEGIN_MARK);
  const end = text.indexOf(END_MARK);
  if (start !== -1 && end !== -1 && end > start) {
    return `${text.slice(0, start)}${block}${text.slice(end + END_MARK.length).replace(/\s*$/, "\n")}`;
  }
  return `${HEADER_TEMPLATE.replace(BEGIN_MARK, "").replace(END_MARK, "").trimEnd()}\n\n${block}\n`;
}

export function buildFromTemplate(existingText, payload, channel = "api") {
  const text = (existingText ?? "").trim();
  const base = text ? existingText : HEADER_TEMPLATE;
  return replaceManagedBlock(base, payload, channel);
}

function readProjectVersions() {
  const cargoToml = readFileSync(path.join(ROOT, "Cargo.toml"), "utf8");
  const wsMatch = /\[workspace\.package\][\s\S]*?\nversion\s*=\s*"([^"]+)"/.exec(cargoToml);
  const tauriConf = JSON.parse(readFileSync(path.join(ROOT, "apps/desktop/src-tauri/tauri.conf.json"), "utf8"));
  const pkgJson = JSON.parse(readFileSync(path.join(ROOT, "apps/desktop/package.json"), "utf8"));
  return {
    cargo: wsMatch ? wsMatch[1] : null,
    tauriConf: tauriConf.version ?? null,
    packageJson: pkgJson.version ?? null,
  };
}

export function checkProjectVersions() {
  const v = readProjectVersions();
  const values = new Set(Object.values(v));
  if (values.size !== 1 || v.cargo === null) {
    return { ok: false, versions: v, message: `版本号不一致：Cargo.toml=${v.cargo}, tauri.conf.json=${v.tauriConf}, package.json=${v.packageJson}` };
  }
  return { ok: true, versions: v, message: `三处版本号一致：${v.cargo}` };
}

const ATOM_URL = "https://github.com/ashes68/opakt/releases.atom";

function decodeXmlEntities(text) {
  return String(text)
    .replace(/&#x([0-9a-fA-F]+);/g, (_, h) => {
      const n = Number.parseInt(h, 16);
      return n > 0 && n <= 0x10ffff ? String.fromCodePoint(n) : "";
    })
    .replace(/&#(\d+);/g, (_, d) => {
      const n = Number.parseInt(d, 10);
      return n > 0 && n <= 0x10ffff ? String.fromCodePoint(n) : "";
    })
    .replace(/&lt;/g, "<")
    .replace(/&gt;/g, ">")
    .replace(/&quot;/g, '"')
    .replace(/&#39;|&apos;/g, "'")
    .replace(/&amp;/g, "&");
}

function unwrapXmlText(raw) {
  const t = raw.trim();
  if (t.startsWith("<![CDATA[") && t.endsWith("]]>")) return t.slice(9, -3);
  return decodeXmlEntities(t);
}

// Minimal HTML -> restricted Markdown conversion for the Atom fallback feed.
// Only structural/inline formatting is kept; script/style/svg content is dropped
// and only https:// links survive.
export function htmlToMarkdown(html) {
  let src = String(html ?? "");
  // Drop non-content subtrees entirely before tokenization.
  src = src.replace(/<(script|style|iframe|object|svg|math|noscript)\b[^>]*>[\s\S]*?<\/\1\s*>/gi, "");

  const VOID = new Set(["br", "hr", "img", "input", "meta", "link"]);
  const DROP_CONTENT = new Set(["script", "style", "iframe", "object", "svg", "math", "noscript"]);
  const root = { tag: "#root", attrs: {}, children: [] };
  const stack = [root];
  const re = /<!--[\s\S]*?-->|<\/[a-zA-Z][^>]*>|<[a-zA-Z][^>]*>|[^<]+|</g;
  let m;
  let skipDepth = 0;

  while ((m = re.exec(src)) !== null) {
    const tok = m[0];
    if (tok.startsWith("<!--")) continue;
    if (tok.startsWith("</")) {
      const name = /^<\/\s*([a-zA-Z0-9:-]+)/.exec(tok)?.[1]?.toLowerCase();
      if (!name) continue;
      if (skipDepth > 0) {
        if (DROP_CONTENT.has(name)) skipDepth = Math.max(0, skipDepth - 1);
        continue;
      }
      let idx = -1;
      for (let i = stack.length - 1; i >= 1; i -= 1) {
        if (stack[i].tag === name) { idx = i; break; }
      }
      if (idx >= 1) stack.length = idx;
      continue;
    }
    if (tok.startsWith("<") && /^<[a-zA-Z]/.test(tok)) {
      const inner = tok.slice(1, -1);
      const name = /^([a-zA-Z0-9:-]+)/.exec(inner)?.[1]?.toLowerCase() ?? "";
      if (!name) continue;
      if (skipDepth > 0) {
        if (DROP_CONTENT.has(name)) skipDepth += 1;
        continue;
      }
      if (DROP_CONTENT.has(name)) {
        if (!inner.trimEnd().endsWith("/") && !VOID.has(name)) skipDepth = 1;
        continue;
      }
      const attrs = {};
      const attrRe = /([a-zA-Z:-]+)\s*=\s*("([^"]*)"|'([^']*)'|([^\s"'>]+))/g;
      let am;
      while ((am = attrRe.exec(inner)) !== null) {
        attrs[am[1].toLowerCase()] = decodeXmlEntities(am[3] ?? am[4] ?? am[5] ?? "");
      }
      const node = { tag: name, attrs, children: [] };
      stack[stack.length - 1].children.push(node);
      const selfClose = inner.trimEnd().endsWith("/") || VOID.has(name);
      if (!selfClose && stack.length < 64) stack.push(node);
      continue;
    }
    if (skipDepth === 0) {
      stack[stack.length - 1].children.push(decodeXmlEntities(tok));
    }
  }

  const cleanInline = (s) => s.replace(/\s+/g, " ").trim();
  const renderInline = (children) => {
    let out = "";
    for (const c of children) {
      if (typeof c === "string") {
        out += c.replace(/\\/g, "\\\\").replace(/([*_`])/g, "\\$1");
        continue;
      }
      if (c.tag === "br") { out += " "; continue; }
      if (DROP_CONTENT.has(c.tag)) continue;
      if (c.tag === "strong" || c.tag === "b") {
        const inner = cleanInline(renderInline(c.children));
        out += inner ? `**${inner}**` : "";
      } else if (c.tag === "em" || c.tag === "i") {
        const inner = cleanInline(renderInline(c.children));
        out += inner ? `*${inner}*` : "";
      } else if (c.tag === "code") {
        const raw = c.children.map((x) => (typeof x === "string" ? x : "")).join("");
        out += raw.includes("`") ? `\`\` ${raw} \`\`` : `\`${raw}\``;
      } else if (c.tag === "a") {
        const inner = cleanInline(renderInline(c.children)) || c.attrs.href || "";
        const href = c.attrs.href || "";
        out += /^https:\/\//i.test(href) && !/[\s"'<>]/.test(href) ? `[${inner}](${href})` : inner;
      } else {
        out += renderInline(c.children);
      }
    }
    return out;
  };

  const extractRows = (node) => {
    const rows = [];
    const walk = (n) => {
      if (typeof n === "string") return;
      if (n.tag === "tr") { rows.push(n); return; }
      if (n.tag === "thead" || n.tag === "tbody" || n.tag === "tfoot") n.children.forEach(walk);
    };
    node.children.forEach(walk);
    return rows;
  };

  const renderBlock = (node) => {
    if (typeof node === "string") return cleanInline(node);
    if (DROP_CONTENT.has(node.tag)) return "";
    if (["h1", "h2", "h3"].includes(node.tag)) return `\n\n### ${cleanInline(renderInline(node.children))}\n\n`;
    if (node.tag === "h4" || node.tag === "h5" || node.tag === "h6") return `\n\n#### ${cleanInline(renderInline(node.children))}\n\n`;
    if (node.tag === "p") return `\n\n${cleanInline(renderInline(node.children))}\n\n`;
    if (node.tag === "hr") return "\n\n---\n\n";
    if (node.tag === "pre") {
      const text = node.children.map((c) => (typeof c === "string" ? c : renderInline([c]))).join("");
      return `\n\n\`\`\`\n${text.replace(/^\n+|\n+$/g, "")}\n\`\`\`\n\n`;
    }
    if (node.tag === "blockquote") {
      const body = renderChildrenBlock(node).trim();
      return `\n\n${body.split("\n").map((l) => `> ${l}`).join("\n")}\n\n`;
    }
    if (node.tag === "ul" || node.tag === "ol") {
      const items = node.children.filter((c) => typeof c !== "string" && c.tag === "li");
      const lines = items.map((li, i) => {
        const text = renderChildrenBlock(li).replace(/\n+/g, " ").replace(/\s{2,}/g, " ").trim();
        return `${node.tag === "ol" ? `${i + 1}. ` : "- "}${text}`;
      });
      return `\n\n${lines.join("\n")}\n\n`;
    }
    if (node.tag === "table") {
      const rows = extractRows(node);
      if (rows.length === 0) return `\n\n${renderChildrenBlock(node)}\n\n`;
      const cells = (row) =>
        row.children
          .filter((c) => typeof c !== "string" && (c.tag === "th" || c.tag === "td"))
          .map((cell) => renderInline(cell.children).replace(/\|/g, "\\|").replace(/\s+/g, " ").trim());
      const header = cells(rows[0]);
      if (header.length === 0) return "";
      const lines = [`| ${header.join(" | ")} |`, `| ${header.map(() => "---").join(" | ")} |`];
      for (const row of rows.slice(1)) {
        const r = cells(row);
        if (r.length > 0) lines.push(`| ${r.join(" | ")} |`);
      }
      return `\n\n${lines.join("\n")}\n\n`;
    }
    return renderChildrenBlock(node);
  };

  const renderChildrenBlock = (node) => {
    // Group adjacent inline runs into paragraphs so mixed text/tag children stay readable.
    const blockTags = new Set(["p", "div", "section", "article", "ul", "ol", "table", "pre", "blockquote", "hr", "h1", "h2", "h3", "h4", "h5", "h6"]);
    const parts = [];
    let inlineBuf = [];
    const flushInline = () => {
      const text = cleanInline(renderInline(inlineBuf));
      if (text) parts.push(`\n\n${text}\n\n`);
      inlineBuf = [];
    };
    for (const c of node.children) {
      if (typeof c !== "string" && blockTags.has(c.tag)) {
        flushInline();
        parts.push(renderBlock(c));
      } else {
        inlineBuf.push(c);
      }
    }
    flushInline();
    return parts.join("");
  };

  return renderChildrenBlock(root).replace(/\n{3,}/g, "\n\n").trim();
}

export function parseAtomFeed(xml) {
  const text = String(xml ?? "");
  if (!/<feed\b/i.test(text)) throw new Error("Atom 响应缺少 <feed> 根元素");
  const out = [];
  const entryRe = /<entry>([\s\S]*?)<\/entry>/g;
  let m;
  const pick = (block, tag) => {
    const mm = new RegExp(`<${tag}(?:\\s[^>]*)?>([\\s\\S]*?)<\\/${tag}>`).exec(block);
    return mm ? unwrapXmlText(mm[1]) : "";
  };
  while ((m = entryRe.exec(text)) !== null) {
    const block = m[1];
    const id = pick(block, "id");
    const tag = id.split("/").pop() || "";
    const title = pick(block, "title");
    const updated = pick(block, "updated");
    const html = pick(block, "content");
    const versionText = tag.replace(/^v/i, "");
    const parsed = parseSemver(versionText);
    out.push({
      tag_name: tag,
      name: title,
      body: htmlToMarkdown(html),
      draft: false,
      prerelease: parsed ? parsed.pre.length > 0 : true,
      published_at: updated,
    });
  }
  return out;
}

async function fetchNetworkWithRetry(url, init, attempts = 3) {
  let lastErr;
  for (let i = 0; i < attempts; i += 1) {
    try {
      // Only transport-level failures (DNS reset, socket drop, timeout) are retried;
      // HTTP responses (incl. 403 rate limits) return immediately to preserve fast fallback.
      return await fetch(url, init);
    } catch (err) {
      lastErr = err;
      if (i + 1 < attempts) {
        await new Promise((resolve) => setTimeout(resolve, 600 * (i + 1)));
      }
    }
  }
  throw lastErr;
}

async function fetchApiJson() {
  const token = process.env.GITHUB_TOKEN || process.env.GH_TOKEN || "";
  const headers = {
    "User-Agent": "Opakt-changelog-sync",
    Accept: "application/vnd.github+json",
    "X-GitHub-Api-Version": "2022-11-28",
  };
  if (token) headers.Authorization = `Bearer ${token}`;
  const response = await fetchNetworkWithRetry(RELEASES_API, {
    headers,
    signal: AbortSignal.timeout(20000),
  });
  if (!response.ok) {
    throw new Error(`GitHub Releases API 返回 HTTP ${response.status}`);
  }
  return response.json();
}

async function fetchReleasesWithFallback() {
  try {
    return { payload: await fetchApiJson(), channel: "api" };
  } catch (apiErr) {
    try {
      const response = await fetchNetworkWithRetry(ATOM_URL, {
        headers: { "User-Agent": "Opakt-changelog-sync" },
        signal: AbortSignal.timeout(20000),
      });
      if (!response.ok) throw new Error(`Atom 返回 HTTP ${response.status}`);
      const xml = await response.text();
      return {
        payload: parseAtomFeed(xml),
        channel: "atom",
        note: `API 不可用（${apiErr?.message ?? apiErr}），已自动回退 releases.atom`,
      };
    } catch (atomErr) {
      throw new Error(`API 与 Atom 均拉取失败：API=${apiErr?.message ?? apiErr}；Atom=${atomErr?.message ?? atomErr}`);
    }
  }
}

function runSelfTest() {
  const assert = (cond, msg) => {
    if (!cond) throw new Error(`self-test failed: ${msg}`);
  };
  const payload = [
    { tag_name: "v0.1.0-preview.2", name: "preview.2", draft: false, prerelease: true, published_at: "2026-12-25T16:33:01Z", body: "第二预览版\n\n- 修复 A" },
    { tag_name: "v0.1.0-preview.10", name: "preview.10", draft: false, prerelease: true, published_at: "2026-12-28T10:00:00Z", body: "第十预览版" },
    { tag_name: "v0.1.0", name: "正式版", draft: false, prerelease: false, published_at: "2027-01-05T10:00:00Z", body: "正式版发布" },
    { tag_name: "v0.2.0-draft", name: "草稿", draft: true, prerelease: true, published_at: "2027-01-06T10:00:00Z", body: "草稿不应出现" },
    { tag_name: "nightly-build", draft: false, prerelease: true, published_at: "2027-01-07T10:00:00Z", body: "非 semver tag 应跳过" },
  ];
  const md = buildFromTemplate("", payload);
  assert(md.includes("## [0.1.0]"), "包含正式版");
  assert(md.includes("第十预览版"), "包含 preview.10");
  assert(!md.includes("草稿不应出现"), "过滤 draft");
  assert(!md.includes("非 semver tag"), "跳过非 semver tag");
  const idxStable = md.indexOf("## [0.1.0]");
  const idxP10 = md.indexOf("## [0.1.0-preview.10]");
  const idxP2 = md.indexOf("## [0.1.0-preview.2]");
  assert(idxStable < idxP10 && idxP10 < idxP2, "semver 顺序应为 0.1.0 > 0.1.0-preview.10 > 0.1.0-preview.2");

  // Content outside markers must be preserved, and re-running is idempotent.
  const custom = md.replace("<!-- opakt-releases:begin -->", "> 手写开发预告（不嵌入展示）\n\n<!-- opakt-releases:begin -->");
  const updated = buildFromTemplate(custom, payload);
  assert(updated.includes("> 手写开发预告（不嵌入展示）"), "保留受管区块外手写内容");
  assert(buildFromTemplate(md, payload) === md, "幂等生成字节一致");

  // CRLF input normalizes cleanly.
  const crlf = md.replace(/\n/g, "\r\n");
  assert(buildFromTemplate(crlf, payload) === md, "CRLF 归一化为 LF");

  const atomChannelMd = buildFromTemplate(md, payload, "atom");
  assert(extractRecordedChannel(atomChannelMd) === "atom", "记录生成通道为 atom");
  assert(buildFromTemplate(atomChannelMd, payload, "atom") === atomChannelMd, "带通道注释幂等");
  assert(
    extractManagedSummaries(atomChannelMd) === extractManagedSummaries(md),
    "不同通道下版本与元数据摘要一致",
  );

  console.log("sync-changelog self-test: PASS (8 assertion groups)");
}

async function main() {
  const args = process.argv.slice(2);
  if (args.includes("--self-test")) {
    runSelfTest();
    return;
  }

  if (args.includes("--check")) {
    const ver = checkProjectVersions();
    const { payload, channel } = await fetchReleasesWithFallback();
    const actual = existsSync(CHANGELOG_PATH) ? readFileSync(CHANGELOG_PATH, "utf8").replace(/\r\n/g, "\n") : "";
    const expected = buildFromTemplate(actual, payload, channel);
    const exactMatch = expected.trim() === actual.trim();
    const localChannel = extractRecordedChannel(actual);
    let okBlock = exactMatch;
    let detail = "CHANGELOG.md 受管区块与 GitHub Releases 逐字节一致。";
    if (!exactMatch) {
      if (localChannel && localChannel !== channel) {
        const sameMeta =
          extractManagedSummaries(expected) !== null &&
          extractManagedSummaries(expected) === extractManagedSummaries(actual);
        if (sameMeta) {
          okBlock = true;
          detail = `本地快照由 ${localChannel} 通道生成，本次校验走 ${channel} 通道（跨通道正文排版差异属正常）；版本序列与发布元数据完全一致。`;
        } else {
          detail = "CHANGELOG.md 与线上 Releases 的版本序列/元数据不一致，请运行 node tools/sync-changelog.mjs 重新生成。";
        }
      } else {
        detail = "CHANGELOG.md 与线上 Releases 不一致，请运行 node tools/sync-changelog.mjs 重新生成。";
      }
    }
    console.log(`${ver.message}（线上通道：${channel}，本地记录通道：${localChannel ?? "未标注"}）`);
    console.log(detail);
    if (!ver.ok || !okBlock) process.exit(1);
    return;
  }

  let payload;
  let channel = "api";
  const jsonIdx = args.indexOf("--from-json");
  if (jsonIdx !== -1) {
    const file = args[jsonIdx + 1];
    if (!file) throw new Error("--from-json 需要文件路径");
    payload = JSON.parse(readFileSync(file, "utf8"));
  } else {
    const got = await fetchReleasesWithFallback();
    payload = got.payload;
    channel = got.channel;
    if (got.note) console.log(got.note);
  }
  console.log(`线上数据通道：${channel}`);
  const next = buildFromTemplate(existsSync(CHANGELOG_PATH) ? readFileSync(CHANGELOG_PATH, "utf8") : "", payload, channel);
  writeFileSync(CHANGELOG_PATH, next, "utf8");
  const count = normalizeReleases(payload).length;
  console.log(`已更新 ${CHANGELOG_PATH}（收录 ${count} 个非草稿 semver 发布版本）。`);
  const ver = checkProjectVersions();
  console.log(ver.message);
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main().catch((err) => {
    console.error(`sync-changelog 失败：${err?.message ?? err}`);
    process.exit(1);
  });
}
