import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

// ---------------------------------------------------------------------------
// 桥接 DTO（p0d-v1 多格式统一接口；所有字段均为 camelCase）
// ---------------------------------------------------------------------------

type BridgeError = {
  code: string;
  paktCode?: number | null;
  paktName?: string | null;
  message: string;
  conflictRelPaths?: string[];
};

type FormatCapability = {
  id: string;
  label: string;
  read: boolean;
  write: boolean;
  list: boolean;
  verify: boolean;
  extractMember: boolean;
  notes: string;
};

type Capabilities = {
  apiVersion: string;
  phase: string;
  product: string;
  offlineOnly: boolean;
  formats: FormatCapability[];
  credentials: string[];
  notes: string[];
};

type Selection = {
  selectionId: string;
  displayName: string;
  sizeBytes: number;
};

type Destination = {
  destinationId: string;
  displayName: string;
};

type PackSource = {
  sourceId: string;
  displayName: string;
  kind: string;
  sizeBytes: number;
};

type PackOutput = {
  outputId: string;
  displayName: string;
  folderName: string;
};

type FormatSpecific = {
  kind: string;
  [key: string]: unknown;
};

type ArchiveSummary = {
  format: string;
  formatLabel: string;
  formatMismatch: boolean;
  fileSize: number;
  entryCount: number | null;
  totalUncompressedBytes: number | null;
  encrypted: boolean;
  headerEncrypted: boolean;
  requiresPasswordForListing: boolean;
  encryptionLabel: string;
  integrityLevel: string;
  integrityLabel: string;
  methodsSummary: string[];
  solid: boolean | null;
  formatSpecific: FormatSpecific | null;
};

type ArchiveEntry = {
  index: number;
  path: string;
  kind: string;
  kindCode: number;
  size: number;
  mode: string;
  modeRaw: number;
  mtimeUnixMs: number | null;
  hasContentHash: boolean;
  encrypted?: boolean;
  method?: string | null;
};

type EntryPage = {
  entries: ArchiveEntry[];
  totalFiltered: number;
  offset: number;
  limit: number;
  hasMore: boolean;
};

type OpenSession = {
  sessionId: string;
  summary: ArchiveSummary;
  requiresPassword: boolean;
  page: EntryPage;
};

type ExecutionSummaryInfo = {
  operation: string;
  mode: string;
  storageClass: string;
  storageAutoDetected: boolean;
  threads: number;
  plannedRoute: string;
  plannedSlots: number;
  taskReserveKib: number;
  windowBudgetKib: number;
  reasonCode: string;
  explain: string;
  actual: {
    route: string;
    plannedSlots: number;
    completedTasks: number;
    peakInFlightSlots: number;
    peakReservedKib: number;
    plannedPeakReservedKib: number;
    withinPlannedPeak: boolean;
  } | null;
};

type VerifyAny = {
  operationId: string;
  format: string;
  formatLabel: string;
  entriesChecked: number;
  integrityLevel: string;
  integrityLabel: string;
  passwordUsed: boolean;
  centralDirectoryOnly: boolean;
  processedBytes: number;
  methodsSummary: string[];
  merkleRootHex?: string | null;
  execution?: ExecutionSummaryInfo | null;
};

type ExtractedEntry = { path: string; kind: string; bytes: number };
type ExtractWarning = { path: string; kind: string; message: string };
type ExtractReport = { extracted: ExtractedEntry[]; warnings: ExtractWarning[] };

type ExtractAny = {
  operationId: string;
  format: string;
  mode: string;
  requestedMemberCount: number;
  report: ExtractReport;
  skippedExisting: string[];
  replacedWithBackup: number;
  processedBytes: number;
  execution?: ExecutionSummaryInfo | null;
};

type ExtractFailure = { error: BridgeError; report: ExtractReport };

type PaktPackStats = {
  dataBricks: number;
  totalBricks: number;
  dictionaryBytes: number;
  dictAutoFallback: string | null;
  merkleRootHex: string;
};

type CreateArchive = {
  operationId: string;
  selectionId: string | null;
  outputName: string;
  outputBytes: number;
  logicalInputBytes: number;
  entryCount: number;
  skippedItems: ExtractWarning[];
  format: string;
  formatLabel: string;
  codecLabel: string;
  plaintext: boolean;
  integrityLabel: string;
  paktStats?: PaktPackStats | null;
  execution?: ExecutionSummaryInfo | null;
};

type OperationEvent = {
  operationId: string;
  kind: string;
  phase: string | null;
  completedBricks: number;
  totalBricks: number | null;
  processedBytes: number;
  totalBytes: number | null;
};

type BusyKind =
  | "picking"
  | "opening"
  | "verifying"
  | "pickingDestination"
  | "extracting"
  | "packing";

type OperationKind = "verify" | "extract" | "pack";
type ExtractMode = "full" | "selected";
type PackFormat = "pakt" | "zip" | "7z" | "tar";

type ExtractAttempt = {
  mode: ExtractMode;
  memberCount: number;
  destinationName: string;
  operationId: string | null;
};

type PendingConflict = {
  members: string[];
  destinationId: string;
  destinationName: string;
  password: string | null;
  mode: ExtractMode;
  conflictPaths: string[];
};

const PAGE_LIMIT = 200;

// ---------------------------------------------------------------------------
// 状态
// ---------------------------------------------------------------------------

const state: {
  capabilities: Capabilities | null;
  selection: Selection | null;
  sessionId: string | null;
  summary: ArchiveSummary | null;
  entries: ArchiveEntry[];
  totalFiltered: number;
  hasMore: boolean;
  requiresPassword: boolean;
  selectedPaths: Set<string>;
  search: string;
  searchTimer: number | null;
  destination: Destination | null;
  verify: VerifyAny | null;
  verifyError: BridgeError | null;
  extract: ExtractAny | null;
  extractFailure: ExtractFailure | null;
  lastExtractAttempt: ExtractAttempt | null;
  pendingExtract: { mode: ExtractMode; memberCount: number } | null;
  pendingConflict: PendingConflict | null;
  operation: OperationEvent | null;
  operationStartedAt: number;
  operationLastBytes: number;
  operationLastAt: number;
  operationSpeed: number;
  cancelRequested: boolean;
  busy: BusyKind | null;
  error: BridgeError | null;
  packSources: PackSource[];
  packOutput: PackOutput | null;
  packResult: CreateArchive | null;
  packCancelled: boolean;
  packModalOpen: boolean;
  packModalError: string | null;
  packEncryptMode: "plain" | "password";
  packFormat: PackFormat;
  packOutputFormat: string | null;
} = {
  capabilities: null,
  selection: null,
  sessionId: null,
  summary: null,
  entries: [],
  totalFiltered: 0,
  hasMore: false,
  requiresPassword: false,
  selectedPaths: new Set<string>(),
  search: "",
  searchTimer: null,
  destination: null,
  verify: null,
  verifyError: null,
  extract: null,
  extractFailure: null,
  lastExtractAttempt: null,
  pendingExtract: null,
  pendingConflict: null,
  operation: null,
  operationStartedAt: 0,
  operationLastBytes: 0,
  operationLastAt: 0,
  operationSpeed: 0,
  cancelRequested: false,
  busy: null,
  error: null,
  packSources: [],
  packOutput: null,
  packResult: null,
  packCancelled: false,
  packModalOpen: false,
  packModalError: null,
  packEncryptMode: "plain",
  packFormat: "pakt",
  packOutputFormat: null,
};

// ---------------------------------------------------------------------------
// DOM 与基础工具
// ---------------------------------------------------------------------------

function byId<T extends Element>(id: string): T {
  const node = document.getElementById(id);
  if (!node) {
    throw new Error(`missing element #${id}`);
  }
  return node as unknown as T;
}

function mk<K extends keyof HTMLElementTagNameMap>(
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

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) {
    return "—";
  }
  if (bytes < 1024) {
    return `${bytes} B`;
  }
  const units = ["KiB", "MiB", "GiB", "TiB"];
  let value = bytes;
  let idx = -1;
  while (value >= 1024 && idx < units.length - 1) {
    value /= 1024;
    idx += 1;
  }
  return `${value.toFixed(value >= 100 ? 0 : value >= 10 ? 1 : 2)} ${units[idx]}`;
}

function formatDuration(totalSeconds: number, roundUp = false): string {
  if (!Number.isFinite(totalSeconds) || totalSeconds < 0) {
    return "—";
  }
  const seconds = roundUp ? Math.ceil(totalSeconds) : Math.floor(totalSeconds);
  const hours = Math.floor(seconds / 3600);
  const minutes = Math.floor((seconds % 3600) / 60);
  const rest = seconds % 60;
  if (hours > 0) {
    return `${hours}:${String(minutes).padStart(2, "0")}:${String(rest).padStart(2, "0")}`;
  }
  return `${String(minutes).padStart(2, "0")}:${String(rest).padStart(2, "0")}`;
}

function formatMtime(unixMs: number | null): string {
  if (unixMs === null) {
    return "—";
  }
  const date = new Date(unixMs);
  if (Number.isNaN(date.getTime())) {
    return "—";
  }
  return new Intl.DateTimeFormat("zh-CN", {
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
    hour12: false,
  }).format(date);
}

function kindLabel(entry: ArchiveEntry): string {
  if (entry.kind === "file" || entry.kindCode === 1) {
    return "文件";
  }
  if (entry.kind === "directory" || entry.kindCode === 2) {
    return "目录";
  }
  if (entry.kind === "symlink") {
    return "符号链接";
  }
  return "其他";
}

function normalizeError(raw: unknown): BridgeError {
  if (typeof raw === "object" && raw !== null) {
    const c = raw as Partial<BridgeError>;
    if (typeof c.code === "string" && typeof c.message === "string") {
      return {
        code: c.code,
        paktCode: typeof c.paktCode === "number" ? c.paktCode : null,
        paktName: typeof c.paktName === "string" ? c.paktName : null,
        message: c.message,
        conflictRelPaths: Array.isArray(c.conflictRelPaths)
          ? c.conflictRelPaths.filter((p): p is string => typeof p === "string")
          : [],
      };
    }
  }
  if (typeof raw === "string") {
    return { code: "FRONTEND_ERROR", message: raw, conflictRelPaths: [] };
  }
  return { code: "FRONTEND_ERROR", message: "操作失败，请重试。", conflictRelPaths: [] };
}

function normalizeReport(raw: unknown): ExtractReport {
  if (typeof raw !== "object" || raw === null) {
    return { extracted: [], warnings: [] };
  }
  const c = raw as Partial<ExtractReport>;
  const extracted = Array.isArray(c.extracted)
    ? c.extracted.map((e) => ({
        path: String(e?.path ?? ""),
        kind: String(e?.kind ?? ""),
        bytes: typeof e?.bytes === "number" ? e.bytes : 0,
      }))
    : [];
  const warnings = Array.isArray(c.warnings)
    ? c.warnings.map((w) => ({
        path: String(w?.path ?? ""),
        kind: String(w?.kind ?? ""),
        message: String(w?.message ?? ""),
      }))
    : [];
  return { extracted, warnings };
}

function normalizeFailure(raw: unknown): ExtractFailure {
  if (typeof raw === "object" && raw !== null) {
    const c = raw as { error?: unknown; report?: unknown };
    if ("error" in c && "report" in c) {
      return { error: normalizeError(c.error), report: normalizeReport(c.report) };
    }
  }
  return { error: normalizeError(raw), report: { extracted: [], warnings: [] } };
}

function errorTitle(error: BridgeError): string {
  if (error.paktName === "E_UNLOCK_FAILED") {
    return "解锁失败：口令不正确，或该归档需要口令";
  }
  switch (error.code) {
    case "wrong_password":
    case "PASSWORD_REQUIRED":
      return "需要归档口令，或口令不正确";
    case "password_required":
    case "password_unsupported_by_format":
      return "口令设置与该格式不兼容";
    case "unsupported_format":
      return "无法识别的压缩格式";
    case "unsupported_single_stream_compression":
      return "暂不支持单文件压缩流";
    case "corrupted_data":
    case "incomplete_archive":
      return "压缩包数据损坏或不完整";
    case "legacy_encryption_weak":
      return "检测到旧式弱加密（ZipCrypto）";
    case "kdf_too_expensive":
    case "memory_limit_exceeded":
    case "quota_exceeded":
      return "资源上限保护已触发";
    case "path_rejected":
    case "name_collision":
    case "file_dir_conflict":
    case "reparse_escape_blocked":
      return "压缩包内存在不安全路径或同名冲突";
    case "target_conflicts":
      return "目标文件夹已有同名文件";
    case "exists_no_overwrite":
    case "pack_exists_error":
      return "目标已存在，不会覆盖";
    case "recovery_backup_preserved":
      return "保留了备份文件，请人工核对";
    case "insufficient_disk_space":
      return "磁盘空间不足";
    case "invalid_request":
    case "INVALID_REQUEST":
      return "请求参数无效";
    case "INVALID_SELECTION":
    case "SELECTION_NOT_FOUND":
      return "文件选择已失效";
    case "INVALID_DESTINATION":
      return "目标位置不可用";
    case "cancelled":
    case "CANCELLED":
      return "操作已取消";
    case "PAKT_ERROR":
      return "PAKT 引擎拒绝该归档";
    case "IO_ERROR":
      return "文件读写失败";
    case "INTERNAL_ERROR":
      return "内部状态异常";
    default:
      return "操作失败";
  }
}

function errorCodeText(error: BridgeError): string {
  const parts = [error.code];
  if (typeof error.paktCode === "number") {
    parts.push(`0x${error.paktCode.toString(16).padStart(2, "0").toUpperCase()}`);
  }
  if (error.paktName) {
    parts.push(error.paktName);
  }
  return parts.join(" · ");
}

function isCancelled(error: BridgeError | null | undefined): boolean {
  return error?.code === "cancelled" || error?.code === "CANCELLED";
}

function phaseLabel(phase: string | null): string {
  switch (phase) {
    case "verify":
      return "校验数据";
    case "extract":
      return "提取";
    case "pack":
      return "写入压缩包";
    case "compress":
      return "压缩";
    case "hash":
      return "计算哈希";
    case null:
      return "准备中";
    default:
      return phase;
  }
}

// ---------------------------------------------------------------------------
// DOM 引用
// ---------------------------------------------------------------------------

const E = {
  pickButtons: Array.from(document.querySelectorAll<HTMLButtonElement>(".js-pick")),
  errorBanner: byId<HTMLDivElement>("error-banner"),
  errorTitle: byId<HTMLElement>("error-title"),
  errorMessage: byId<HTMLSpanElement>("error-message"),
  errorCode: byId<HTMLSpanElement>("error-code"),
  dismissError: byId<HTMLButtonElement>("dismiss-error"),
  apiVersion: byId<HTMLSpanElement>("api-version"),
  capabilityList: byId<HTMLDivElement>("capability-list"),
  capabilityNote: byId<HTMLParagraphElement>("capability-note"),
  selectionStatus: byId<HTMLSpanElement>("selection-status"),
  selectionEmpty: byId<HTMLDivElement>("selection-empty"),
  selectionContent: byId<HTMLDivElement>("selection-content"),
  fileName: byId<HTMLDivElement>("file-name"),
  fileSize: byId<HTMLDivElement>("file-size"),
  archiveFlags: byId<HTMLDivElement>("archive-flags"),
  headerMeta: byId<HTMLDListElement>("header-meta"),
  passwordBlock: byId<HTMLDivElement>("password-block"),
  passwordInput: byId<HTMLInputElement>("password-input"),
  clearPasswordBtn: byId<HTMLButtonElement>("clear-password-btn"),
  unlockBtn: byId<HTMLButtonElement>("unlock-btn"),
  verifyBtn: byId<HTMLButtonElement>("verify-btn"),
  closeBtn: byId<HTMLButtonElement>("close-btn"),
  archiveTitle: byId<HTMLHeadingElement>("archive-title"),
  entryCount: byId<HTMLSpanElement>("entry-count"),
  searchInput: byId<HTMLInputElement>("search-input"),
  extractBar: byId<HTMLDivElement>("extract-bar"),
  selectionCount: byId<HTMLSpanElement>("selection-count"),
  selectAllBtn: byId<HTMLButtonElement>("select-all-btn"),
  clearSelectionBtn: byId<HTMLButtonElement>("clear-selection-btn"),
  destinationLabel: byId<HTMLSpanElement>("destination-label"),
  extractAllBtn: byId<HTMLButtonElement>("extract-all-btn"),
  extractSelectedBtn: byId<HTMLButtonElement>("extract-selected-btn"),
  emptyState: byId<HTMLDivElement>("empty-state"),
  loadingState: byId<HTMLDivElement>("loading-state"),
  loadingTitle: byId<HTMLHeadingElement>("loading-title"),
  loadingNote: byId<HTMLParagraphElement>("loading-note"),
  archiveView: byId<HTMLDivElement>("archive-view"),
  entryRows: byId<HTMLTableSectionElement>("entry-rows"),
  tableSummary: byId<HTMLSpanElement>("table-summary"),
  operationId: byId<HTMLSpanElement>("operation-id"),
  loadMoreBtn: byId<HTMLButtonElement>("load-more-btn"),
  progressPanel: byId<HTMLDivElement>("progress-panel"),
  progressTitle: byId<HTMLElement>("progress-title"),
  progressPercent: byId<HTMLSpanElement>("progress-percent"),
  progressDetail: byId<HTMLSpanElement>("progress-detail"),
  progressStats: byId<HTMLDivElement>("progress-stats"),
  progressRate: byId<HTMLElement>("progress-rate"),
  progressElapsed: byId<HTMLElement>("progress-elapsed"),
  progressEta: byId<HTMLElement>("progress-eta"),
  progressTrack: byId<HTMLDivElement>("progress-track"),
  progressLine: byId<SVGPathElement>("progress-line"),
  progressArea: byId<SVGPathElement>("progress-area"),
  progressNote: byId<HTMLParagraphElement>("progress-note"),
  cancelOperationBtn: byId<HTMLButtonElement>("cancel-operation-btn"),
  extractResult: byId<HTMLDivElement>("extract-result"),
  extractBadge: byId<HTMLSpanElement>("extract-badge"),
  extractBody: byId<HTMLDivElement>("extract-body"),
  verifyResult: byId<HTMLDivElement>("verify-result"),
  verifyBadge: byId<HTMLSpanElement>("verify-badge"),
  verifyBody: byId<HTMLDivElement>("verify-body"),
  stateStructure: byId<HTMLDivElement>("state-structure"),
  stateMember: byId<HTMLDivElement>("state-member"),
  stateVerify: byId<HTMLDivElement>("state-verify"),
  stateIntegrity: byId<HTMLDivElement>("state-signature"),
  packOpenBtn: byId<HTMLButtonElement>("pack-open-btn"),
  packResult: byId<HTMLDivElement>("pack-result"),
  packBadge: byId<HTMLSpanElement>("pack-badge"),
  packBody: byId<HTMLDivElement>("pack-body"),
  packModal: byId<HTMLDivElement>("pack-modal"),
  packCloseBtn: byId<HTMLButtonElement>("pack-close-btn"),
  packAddFilesBtn: byId<HTMLButtonElement>("pack-add-files-btn"),
  packAddFolderBtn: byId<HTMLButtonElement>("pack-add-folder-btn"),
  packSourceSummary: byId<HTMLSpanElement>("pack-source-summary"),
  packSourceList: byId<HTMLDivElement>("pack-source-list"),
  packPickOutputBtn: byId<HTMLButtonElement>("pack-pick-output-btn"),
  packOutputLabel: byId<HTMLDivElement>("pack-output-label"),
  packFormat: byId<HTMLSelectElement>("pack-format"),
  packTarOuterField: byId<HTMLLabelElement>("pack-tar-outer-field"),
  packTarOuter: byId<HTMLSelectElement>("pack-tar-outer"),
  packFormatNote: byId<HTMLParagraphElement>("pack-format-note"),
  packSectionPakt: byId<HTMLDivElement>("pack-section-pakt"),
  packSectionZip: byId<HTMLDivElement>("pack-section-zip"),
  packSection7z: byId<HTMLDivElement>("pack-section-7z"),
  packSectionTar: byId<HTMLDivElement>("pack-section-tar"),
  packEncryptBlock: byId<HTMLDivElement>("pack-encrypt-block"),
  packEncryptNone: byId<HTMLInputElement>("pack-encrypt-none"),
  packEncryptPassword: byId<HTMLInputElement>("pack-encrypt-password"),
  packPasswordRow: byId<HTMLDivElement>("pack-password-row"),
  packPasswordInput: byId<HTMLInputElement>("pack-password-input"),
  packPasswordConfirm: byId<HTMLInputElement>("pack-password-confirm"),
  packShowPassword: byId<HTMLInputElement>("pack-show-password"),
  pack7zEncryptHeaderRow: byId<HTMLLabelElement>("pack-7z-encrypt-header-row"),
  pack7zEncryptHeader: byId<HTMLInputElement>("pack-7z-encrypt-header"),
  packPasswordHint: byId<HTMLParagraphElement>("pack-password-hint"),
  packCodec: byId<HTMLSelectElement>("pack-codec"),
  packFec: byId<HTMLSelectElement>("pack-fec"),
  packXzProfile: byId<HTMLSelectElement>("pack-xz-profile"),
  packConcurrency: byId<HTMLSelectElement>("pack-concurrency"),
  packThreads: byId<HTMLInputElement>("pack-threads"),
  packCompete: byId<HTMLInputElement>("pack-compete"),
  packDictAuto: byId<HTMLInputElement>("pack-dict-auto"),
  packZipMethod: byId<HTMLSelectElement>("pack-zip-method"),
  packZipLevel: byId<HTMLInputElement>("pack-zip-level"),
  packZipEncoding: byId<HTMLSelectElement>("pack-zip-encoding"),
  pack7zMethod: byId<HTMLSelectElement>("pack-7z-method"),
  pack7zLevel: byId<HTMLInputElement>("pack-7z-level"),
  pack7zDict: byId<HTMLInputElement>("pack-7z-dict"),
  pack7zSolid: byId<HTMLInputElement>("pack-7z-solid"),
  packPaktHint: byId<HTMLParagraphElement>("pack-pakt-hint"),
  packPaktHint2: byId<HTMLParagraphElement>("pack-pakt-hint2"),
  packModalError: byId<HTMLDivElement>("pack-modal-error"),
  packCancelBtn: byId<HTMLButtonElement>("pack-cancel-btn"),
  packStartBtn: byId<HTMLButtonElement>("pack-start-btn"),
  conflictModal: byId<HTMLDivElement>("conflict-modal"),
  conflictBody: byId<HTMLDivElement>("conflict-body"),
  conflictError: byId<HTMLDivElement>("conflict-error"),
  conflictCancelBtn: byId<HTMLButtonElement>("conflict-cancel-btn"),
  conflictSkipBtn: byId<HTMLButtonElement>("conflict-skip-btn"),
  conflictOverwriteBtn: byId<HTMLButtonElement>("conflict-overwrite-btn"),
};

function setStateItem(
  root: HTMLDivElement,
  tone: "idle" | "ok" | "warn" | "bad",
  value: string,
  note: string,
): void {
  root.classList.remove("ok", "warn", "bad");
  if (tone !== "idle") {
    root.classList.add(tone);
  }
  const v = root.querySelector<HTMLElement>(".state-value");
  const n = root.querySelector<HTMLElement>(".state-note");
  if (v) v.textContent = value;
  if (n) n.textContent = note;
}

// ---------------------------------------------------------------------------
// 渲染：能力、当前归档、状态条
// ---------------------------------------------------------------------------

function renderCapabilities(): void {
  const caps = state.capabilities;
  if (!caps) {
    E.capabilityList.replaceChildren(mk("div", "muted", "正在读取运行能力…"));
    E.capabilityNote.textContent = "";
    return;
  }
  E.apiVersion.textContent = `${caps.apiVersion} · ${caps.phase}`;
  const frag = document.createDocumentFragment();
  for (const f of caps.formats) {
    const row = mk("div", "capability-row");
    const tags = mk("div", "capability-tags");
    tags.append(
      mk("span", `tag ${f.read ? "tag-on" : "tag-off"}`, f.read ? "读取" : "读取关闭"),
      mk("span", `tag ${f.list ? "tag-on" : "tag-off"}`, f.list ? "列表" : "列表关闭"),
      mk("span", `tag ${f.verify ? "tag-on" : "tag-off"}`, f.verify ? "校验" : "校验关闭"),
      mk("span", `tag ${f.extractMember ? "tag-on" : "tag-off"}`, f.extractMember ? "提取" : "提取关闭"),
      mk("span", `tag ${f.write ? "tag-on" : "tag-off"}`, f.write ? "新建" : "新建关闭"),
    );
    row.append(mk("div", "capability-name", f.label), tags);
    frag.append(row);
  }
  E.capabilityList.replaceChildren(frag);
  E.capabilityNote.textContent = caps.notes[0] ?? "";
}

function formatSpecificText(fs: FormatSpecific | null): string {
  if (!fs) return "—";
  switch (fs.kind) {
    case "pakt": {
      const header = fs.header as Record<string, unknown> | undefined;
      if (!header) return "Pakt";
      const parts = [`格式 v${String(header.formatVersion ?? "?")}`];
      if (typeof header.suiteName === "string") parts.push(`密码套件 ${header.suiteName}`);
      if (typeof header.totalBricks === "number") parts.push(`${header.totalBricks} 砖`);
      if (header.signed === true) parts.push("含签名块");
      if (header.fec === true) parts.push("含 FEC");
      return parts.join(" · ");
    }
    case "zip":
      return `ZIP64 ${fs.hasZip64 ? "有" : "无"} · AES 条目 ${String(fs.aesEntries ?? 0)} · ZipCrypto 条目 ${String(fs.zipcryptoEntries ?? 0)}`;
    case "sevenZ":
      return `固实块 ${String(fs.solidBlocks ?? 0)} · 文件头${fs.encryptedHeader ? "已加密" : "未加密"}`;
    case "tar":
      return `外层 ${String(fs.outer ?? "tar")} · 数据校验 ${String(fs.dataChecksumKind ?? "—")}`;
    case "rar": {
      const parts = [
        `版本 ${String(fs.version || "RAR")}`,
        fs.solid ? "固实" : "非固实",
        `文件头${fs.encryptedHeader ? "已加密" : "未加密"}`,
      ];
      if (fs.hasRecoveryRecord === true) parts.push("含恢复记录");
      return parts.join(" · ");
    }
    default:
      return fs.kind;
  }
}

function renderSelection(): void {
  const selection = state.selection;
  const summary = state.summary;
  if (!selection) {
    E.selectionStatus.textContent = "未选择";
    E.selectionStatus.className = "status-tag";
    E.selectionEmpty.classList.remove("hidden");
    E.selectionContent.classList.add("hidden");
    return;
  }
  E.selectionEmpty.classList.add("hidden");
  E.selectionContent.classList.remove("hidden");
  E.fileName.textContent = selection.displayName;
  E.fileSize.textContent = `${formatBytes(selection.sizeBytes)} · 选择 ID ${selection.selectionId}`;

  if (state.busy === "opening" || state.busy === "picking") {
    E.selectionStatus.textContent = "读取中";
    E.selectionStatus.className = "status-tag warn";
  } else if (state.busy === "verifying") {
    E.selectionStatus.textContent = "校验中";
    E.selectionStatus.className = "status-tag warn";
  } else if (state.busy === "extracting" || state.busy === "pickingDestination") {
    E.selectionStatus.textContent = "提取中";
    E.selectionStatus.className = "status-tag warn";
  } else if (state.requiresPassword) {
    E.selectionStatus.textContent = "需要口令";
    E.selectionStatus.className = "status-tag warn";
  } else if (state.sessionId) {
    E.selectionStatus.textContent = "已打开";
    E.selectionStatus.className = "status-tag ok";
  } else {
    E.selectionStatus.textContent = "未打开";
    E.selectionStatus.className = "status-tag";
  }

  if (summary) {
    const chips: HTMLSpanElement[] = [mk("span", "chip", summary.formatLabel)];
    if (summary.formatMismatch) {
      chips.push(mk("span", "chip chip-warn", "扩展名与内容不一致"));
    }
    chips.push(
      mk(
        "span",
        `chip ${summary.encrypted ? "chip-locked" : "chip-plain"}`,
        summary.encrypted ? "口令加密" : "未加密",
      ),
    );
    if (summary.headerEncrypted) {
      chips.push(mk("span", "chip", "文件名已加密"));
    }
    if (summary.solid === true) {
      chips.push(mk("span", "chip", "固实压缩"));
    }
    E.archiveFlags.replaceChildren(...chips);

    const rows: Array<[string, string]> = [
      ["格式", `${summary.formatLabel}（${summary.format}）`],
      ["文件大小", formatBytes(summary.fileSize)],
      ["条目数", summary.entryCount === null ? "—（加密）" : `${summary.entryCount} 项`],
      ["解压后大小", summary.totalUncompressedBytes === null ? "—" : formatBytes(summary.totalUncompressedBytes)],
      ["加密", summary.encryptionLabel || "—"],
      ["完整性等级", summary.integrityLabel],
      ["压缩方式", summary.methodsSummary.length > 0 ? summary.methodsSummary.join(" / ") : "—"],
      ["格式细节", formatSpecificText(summary.formatSpecific)],
    ];
    const frag = document.createDocumentFragment();
    for (const [k, v] of rows) {
      frag.append(mk("dt", undefined, k), mk("dd", undefined, v));
    }
    E.headerMeta.replaceChildren(frag);
  } else {
    E.archiveFlags.replaceChildren();
    E.headerMeta.replaceChildren();
  }

  const showPassword = Boolean(summary && (summary.encrypted || summary.requiresPasswordForListing));
  E.passwordBlock.classList.toggle("hidden", !showPassword);
  E.unlockBtn.textContent = state.sessionId ? "使用口令重新打开" : "解锁并读取目录";
  E.unlockBtn.disabled = state.busy !== null;
  E.verifyBtn.disabled = !(state.sessionId && summary) || state.busy !== null;
  E.verifyBtn.textContent = state.busy === "verifying" ? "校验中…" : state.verify ? "重新校验" : "整档校验";
  E.closeBtn.disabled = state.busy !== null;
}

function renderStates(): void {
  const summary = state.summary;
  const selection = state.selection;
  const err = state.error;
  if (!selection) {
    setStateItem(E.stateStructure, "idle", "未选择", "选择压缩包后按文件内容魔数识别格式（不信任扩展名）。");
  } else if (state.busy === "opening") {
    setStateItem(E.stateStructure, "warn", "正在读取目录…", "校验文件结构并列出成员；尚未校验成员内容。");
  } else if (summary && state.requiresPassword) {
    setStateItem(E.stateStructure, "warn", "需要口令", "文件头已加密，输入口令后才能读取目录。");
  } else if (summary && state.sessionId) {
    setStateItem(
      E.stateStructure,
      "ok",
      "结构可读取",
      `已识别为 ${summary.formatLabel}；格式结构通过不代表成员内容完整。`,
    );
  } else if (err) {
    setStateItem(E.stateStructure, "bad", "读取失败", `${errorTitle(err)}（${errorCodeText(err)}）。`);
  } else {
    setStateItem(E.stateStructure, "idle", "等待读取", "准备读取压缩包结构。");
  }

  if (state.busy === "pickingDestination") {
    setStateItem(E.stateMember, "idle", "等待选择目标文件夹", "系统文件夹选择器由 Rust 后端打开。");
  } else if (state.busy === "extracting") {
    const pending = state.pendingExtract;
    const label = pending?.mode === "selected" ? `正在提取所选 ${pending.memberCount} 个文件…` : "正在全部提取…";
    setStateItem(E.stateMember, "warn", "读取并提取中…", `${label}；进度与取消见进度面板。`);
  } else if (state.extract) {
    const count = state.extract.report.extracted.length;
    setStateItem(
      E.stateMember,
      "ok",
      `提取完成（${count} 项）`,
      state.extract.skippedExisting.length > 0
        ? `已跳过同名 ${state.extract.skippedExisting.length} 项；已备份替换 ${state.extract.replacedWithBackup} 项。`
        : "成员已写入目标文件夹。",
    );
  } else if (state.extractFailure) {
    const count = state.extractFailure.report.extracted.length;
    const cancelled = isCancelled(state.extractFailure.error);
    setStateItem(
      E.stateMember,
      cancelled ? "warn" : "bad",
      cancelled ? (count > 0 ? `已取消（保留 ${count} 项）` : "已取消") : count > 0 ? `提取失败（已写入 ${count} 项）` : "提取失败",
      cancelled
        ? "取消前已解压的文件会保留；未写完的临时文件已清理。"
        : `${errorTitle(state.extractFailure.error)}（${errorCodeText(state.extractFailure.error)}）。`,
    );
  } else if (state.sessionId) {
    setStateItem(E.stateMember, "idle", "未执行", "选择成员提取或全部提取后更新此项。");
  } else {
    setStateItem(E.stateMember, "idle", "未执行", "先读取目录，再选择成员或全部提取。");
  }

  if (state.busy === "verifying") {
    setStateItem(E.stateVerify, "warn", "校验中…", "按该格式定义的完整性范围校验，完成前不给出“通过”结论。");
  } else if (state.verify) {
    if (state.verify.centralDirectoryOnly) {
      setStateItem(
        E.stateVerify,
        "warn",
        "仅检查了中央目录（未校验内容）",
        "压缩包已加密且未提供口令，只核对了中央目录结构；这不代表校验通过。",
      );
    } else {
      setStateItem(E.stateVerify, "ok", "校验完成", `${state.verify.integrityLabel} · 已检查 ${state.verify.entriesChecked} 项。`);
    }
  } else if (isCancelled(state.verifyError)) {
    setStateItem(E.stateVerify, "idle", "已取消", "没有产生校验通过的结论。");
  } else if (state.verifyError) {
    setStateItem(E.stateVerify, "bad", "校验失败", `${errorTitle(state.verifyError)}（${errorCodeText(state.verifyError)}）。`);
  } else {
    setStateItem(E.stateVerify, "idle", "未执行", "点击“整档校验”按该格式能力验证完整性。");
  }

  if (summary) {
    const tone = summary.integrityLevel === "aead_and_merkle" || summary.integrityLevel === "merkle_integrity" ? "ok" : "idle";
    setStateItem(
      E.stateIntegrity,
      tone,
      summary.integrityLabel,
      `等级：${summary.integrityLevel}；不同格式校验强度不同，不夸大为逐文件认证。`,
    );
  } else {
    setStateItem(E.stateIntegrity, "idle", "未判定", "打开压缩包后显示该格式的完整性等级。");
  }
}

// ---------------------------------------------------------------------------
// 渲染：列表与分页
// ---------------------------------------------------------------------------

function isFileEntry(entry: ArchiveEntry): boolean {
  return entry.kind === "file" || entry.kindCode === 1;
}

function renderTable(): void {
  const selection = state.selection;
  const summary = state.summary;
  const locked = state.requiresPassword || !state.sessionId;
  E.archiveTitle.textContent = selection?.displayName ?? "尚未打开压缩包";
  E.searchInput.disabled = !state.sessionId || state.busy !== null;

  if (!state.sessionId || !summary || locked) {
    E.archiveView.classList.add("hidden");
    E.extractBar.classList.add("hidden");
    E.entryCount.textContent = "0 项";
    const activeLoading = state.busy === "picking" || state.busy === "opening";
    E.loadingState.classList.toggle("hidden", !activeLoading);
    E.emptyState.classList.toggle("hidden", activeLoading);
    if (activeLoading) {
      E.loadingTitle.textContent = state.busy === "picking" ? "等待选择文件…" : "正在读取压缩包…";
      E.loadingNote.textContent = "识别格式并读取目录；不会在未确认口令时列出加密的成员名。";
    } else {
      const h2 = E.emptyState.querySelector("h2");
      const p = E.emptyState.querySelector("p");
      if (h2 && p) {
        if (summary && state.requiresPassword) {
          h2.textContent = "该归档已加密，请先输入口令";
          p.textContent = "在左侧“当前归档”输入口令后点击“解锁并读取目录”。口令仅保留在当前页面内存。";
        } else if (selection && state.error) {
          h2.textContent = "无法读取该压缩包";
          p.textContent = "请查看上方错误提示；未修改原文件。";
        } else if (selection) {
          h2.textContent = "等待读取归档";
          p.textContent = "文件已选择，但尚未取得成员列表。";
        } else {
          h2.textContent = "选择一个压缩包开始";
          p.textContent = "支持 Pakt、ZIP、7z、TAR 家族与 RAR（只读）归档，也可以新建压缩包。";
        }
      }
    }
    return;
  }

  E.emptyState.classList.add("hidden");
  E.loadingState.classList.add("hidden");
  E.archiveView.classList.remove("hidden");

  const query = state.search.trim();
  const totalLabel = summary.entryCount ?? state.totalFiltered;
  E.entryCount.textContent =
    query === "" ? `${totalLabel} 项` : `${state.totalFiltered} / ${totalLabel} 项`;

  const rows = document.createDocumentFragment();
  if (state.entries.length === 0) {
    const row = mk("tr", "empty-filter-row");
    const cell = mk("td", undefined, query === "" ? "归档中没有成员。" : "没有匹配筛选条件的成员。");
    cell.colSpan = 7;
    row.append(cell);
    rows.append(row);
  } else {
    for (const entry of state.entries) {
      const row = document.createElement("tr");
      row.dataset.index = String(entry.index);

      const selectCell = mk("td", "select-cell");
      const checkbox = document.createElement("input");
      checkbox.type = "checkbox";
      const file = isFileEntry(entry);
      checkbox.checked = state.selectedPaths.has(entry.path);
      checkbox.disabled = !file || state.busy !== null;
      checkbox.setAttribute("aria-label", `选择 ${entry.path}`);
      if (!file) {
        checkbox.title = "仅普通文件可单独选择提取";
      }
      checkbox.addEventListener("change", () => {
        if (checkbox.checked) {
          state.selectedPaths.add(entry.path);
        } else {
          state.selectedPaths.delete(entry.path);
        }
        renderExtractionControls();
      });
      selectCell.append(checkbox);

      const pathCell = mk("td", "path-cell", entry.path);
      pathCell.title = entry.path;

      const kindCell = document.createElement("td");
      kindCell.append(mk("span", `kind-badge ${entry.kind}`, kindLabel(entry)));
      if (typeof entry.method === "string" && entry.method.length > 0) {
        kindCell.append(mk("span", "entry-method", entry.method));
      }
      if (entry.encrypted) {
        kindCell.append(mk("span", "entry-lock", "加密"));
      }

      const sizeCell = mk("td", "num-cell", formatBytes(entry.size));
      const modeCell = mk("td", "mono", entry.mode || "—");
      const timeCell = mk("td", undefined, formatMtime(entry.mtimeUnixMs));
      const hashCell = mk("td", entry.hasContentHash ? undefined : "muted-cell", entry.hasContentHash ? "有" : "无");
      row.append(selectCell, pathCell, kindCell, sizeCell, modeCell, timeCell, hashCell);
      rows.append(row);
    }
  }
  E.entryRows.replaceChildren(rows);
  E.tableSummary.textContent = `完整性 ${summary.integrityLabel} · 共 ${totalLabel} 个成员（已加载 ${state.entries.length}） · 大小为目录声明值，提取前不视为已逐成员验证`;
  E.operationId.textContent = `session ${state.sessionId.slice(0, 8)}…`;
  E.loadMoreBtn.classList.toggle("hidden", !state.hasMore);
  E.loadMoreBtn.disabled = state.busy !== null;
}

function renderExtractionControls(): void {
  const visible = Boolean(state.sessionId && state.summary && !state.requiresPassword);
  E.extractBar.classList.toggle("hidden", !visible);
  if (!visible) {
    return;
  }
  const loadedFiles = state.entries.filter(isFileEntry);
  const loadedSet = new Set(loadedFiles.map((e) => e.path));
  // 当前页/筛选未出现的已选路径在全部数据中可能仍然有效；不主动删除，只统计已加载可选项。
  const selectedCount = state.selectedPaths.size;
  const busy = state.busy !== null;
  E.selectionCount.textContent = `已选 ${selectedCount} 个文件（当前已加载 ${loadedFiles.length}）`;
  E.selectAllBtn.disabled = busy || loadedFiles.length === 0 || loadedFiles.every((e) => loadedSet.has(e.path) && state.selectedPaths.has(e.path));
  E.clearSelectionBtn.disabled = busy || selectedCount === 0;
  E.extractAllBtn.disabled = busy;
  E.extractSelectedBtn.disabled = busy || selectedCount === 0;
  E.extractAllBtn.textContent = state.busy === "extracting" && state.pendingExtract?.mode === "full" ? "全部提取中…" : "全部提取…";
  E.extractSelectedBtn.textContent =
    state.busy === "extracting" && state.pendingExtract?.mode === "selected"
      ? "提取所选中…"
      : `提取所选 (${selectedCount})…`;
  E.destinationLabel.textContent = state.destination
    ? `上次目标：${state.destination.displayName}`
    : "目标：每次提取时选择文件夹";
}

// ---------------------------------------------------------------------------
// 渲染：报告
// ---------------------------------------------------------------------------

function storageClassText(value: string, auto: boolean): string {
  const base =
    value === "nvme"
      ? "NVMe 固态硬盘"
      : value === "sata-ssd"
        ? "SATA 固态硬盘"
        : value === "hdd"
          ? "机械硬盘"
          : value === "removable"
            ? "移动存储介质"
            : value === "network"
              ? "网络存储"
              : "未识别介质";
  return auto ? `${base}（自动探测）` : base;
}

function pushExecutionRows(rows: Array<[string, string, string?]>, exec: ExecutionSummaryInfo | null | undefined): void {
  if (!exec) return;
  rows.push(["存储介质", storageClassText(exec.storageClass, exec.storageAutoDetected)]);
  rows.push(["执行路线", `${exec.plannedRoute}${exec.reasonCode && exec.reasonCode !== "enabled" ? `（${exec.reasonCode}）` : ""}`]);
  if (exec.actual) {
    rows.push([
      "并发与槽位",
      `${exec.threads} 线程 · 规划 ${exec.plannedSlots} 槽 · 峰值在飞 ${exec.actual.peakInFlightSlots} 槽`,
    ]);
  } else {
    rows.push(["并发与槽位", `${exec.threads} 线程 · 规划 ${exec.plannedSlots} 槽`]);
  }
}

function appendGrid(parent: DocumentFragment | HTMLElement, rows: Array<[string, string, string?]>): void {
  const grid = mk("dl", "verify-grid");
  for (const [key, value, cls] of rows) {
    grid.append(mk("dt", undefined, key), mk("dd", cls, value));
  }
  parent.append(grid);
}

function renderVerifyReport(): void {
  const verify = state.verify;
  const err = state.verifyError;
  if (!verify && !err) {
    E.verifyResult.classList.add("hidden");
    return;
  }
  E.verifyResult.classList.remove("hidden");
  if (err) {
    const cancelled = isCancelled(err);
    E.verifyBadge.textContent = cancelled ? "已取消" : "校验失败";
    E.verifyBadge.className = `status-tag ${cancelled ? "warn" : "bad"}`;
    E.verifyBody.replaceChildren(
      mk(
        "p",
        "verify-note",
        cancelled
          ? "校验已取消，本次未完成校验，不显示为通过。"
          : `${errorTitle(err)}：${err.message}（${errorCodeText(err)}）。校验失败时不显示“校验通过”。`,
      ),
    );
    return;
  }
  if (!verify) return;

  if (verify.centralDirectoryOnly) {
    E.verifyBadge.textContent = "仅检查中央目录（不代表校验通过）";
    E.verifyBadge.className = "status-tag warn";
  } else {
    E.verifyBadge.textContent = "校验完成";
    E.verifyBadge.className = "status-tag ok";
  }
  const body = document.createDocumentFragment();
  if (verify.centralDirectoryOnly) {
    body.append(
      mk(
        "p",
        "extract-message",
        "压缩包已加密但未提供口令：只检查了 ZIP 中央目录结构，没有解密或校验任何文件内容，这不代表校验通过。",
      ),
    );
  }
  const rows: Array<[string, string, string?]> = [
    ["操作 ID", verify.operationId, "mono"],
    ["格式", `${verify.formatLabel}（${verify.format}）`],
    ["完整性等级", `${verify.integrityLabel}（${verify.integrityLevel}）`],
    ["已检查条目", `${verify.entriesChecked} 项`],
    ["口令使用", verify.passwordUsed ? "已使用口令" : "未使用口令"],
    ["已处理数据", formatBytes(verify.processedBytes)],
    ["压缩方式", verify.methodsSummary.length > 0 ? verify.methodsSummary.join(" / ") : "—"],
  ];
  if (verify.merkleRootHex) {
    rows.push(["Merkle 根", verify.merkleRootHex, "hash"]);
  }
  pushExecutionRows(rows, verify.execution);
  appendGrid(body, rows);
  body.append(
    mk(
      "p",
      "verify-note",
      verify.centralDirectoryOnly
        ? "加密 ZIP 未提供口令时不能验证成员内容；请输入口令后重新校验。"
        : "校验范围由格式能力决定：Pakt 可验证 AEAD/Merkle；7z/加密 ZIP/RAR 验证内容校验；TAR 仅验证外层流校验和；未加密 ZIP 为逐条目 CRC32。",
    ),
  );
  E.verifyBody.replaceChildren(body);
}

function renderExtractReport(): void {
  const success = state.extract;
  const failure = state.extractFailure;
  if (!success && !failure) {
    E.extractResult.classList.add("hidden");
    return;
  }
  E.extractResult.classList.remove("hidden");

  const report = success ? success.report : failure!.report;
  const attempt = state.lastExtractAttempt;
  const mode: ExtractMode = success?.mode === "selected" ? "selected" : success ? "full" : attempt?.mode ?? "selected";
  const memberCount = success?.requestedMemberCount ?? attempt?.memberCount ?? 0;
  const destinationName = attempt?.destinationName ?? state.destination?.displayName ?? "—";
  const operationId = success?.operationId ?? attempt?.operationId ?? "—";

  if (success) {
    E.extractBadge.textContent = "提取完成";
    E.extractBadge.className = "status-tag ok";
  } else if (isCancelled(failure!.error)) {
    E.extractBadge.textContent = "已取消（保留部分结果）";
    E.extractBadge.className = "status-tag warn";
  } else {
    E.extractBadge.textContent = "提取失败";
    E.extractBadge.className = "status-tag bad";
  }

  const body = document.createDocumentFragment();
  if (failure) {
    const published = report.extracted.length;
    const cancelled = isCancelled(failure.error);
    const message = cancelled
      ? published > 0
        ? `操作已取消。取消前已发布的 ${published} 项会保留在目标文件夹；未写完的临时文件已清理。`
        : "操作已取消；未发布任何文件，未写完的临时文件已清理。"
      : published > 0
        ? `${errorTitle(failure.error)}：${failure.error.message}（${errorCodeText(failure.error)}）。失败前已写入的 ${published} 项保留在目标文件夹。`
        : `${errorTitle(failure.error)}：${failure.error.message}（${errorCodeText(failure.error)}）。未写入任何成员。`;
    body.append(mk("p", "extract-message", message));
  }

  const rows: Array<[string, string, string?]> = [
    ["操作 ID", operationId, operationId === "—" ? undefined : "mono"],
    ["格式", `${success?.format ?? state.summary?.format ?? "—"}`],
    ["模式", mode === "full" ? "全部提取" : `所选普通文件提取（${memberCount || report.extracted.length} 个）`],
    ["目标文件夹", destinationName],
    ["已写入成员", `${report.extracted.length} 项`],
    ["元数据警告", `${report.warnings.length} 条`],
  ];
  if (success) {
    rows.push(["跳过同名", `${success.skippedExisting.length} 项`]);
    rows.push(["覆盖并备份", `${success.replacedWithBackup} 项`]);
    rows.push(["已处理数据", formatBytes(success.processedBytes)]);
  }
  pushExecutionRows(rows, success?.execution);
  appendGrid(body, rows);

  if (report.extracted.length > 0) {
    body.append(mk("div", "extract-section-title", `已写入目标（${report.extracted.length} 项）`));
    const list = mk("ul", "extract-list");
    const limit = 60;
    for (const entry of report.extracted.slice(0, limit)) {
      const item = document.createElement("li");
      const meta = entry.kind === "file" ? `文件 · ${formatBytes(entry.bytes)}` : entry.kind === "directory" ? "目录" : entry.kind;
      item.append(mk("span", "entry-path", entry.path), mk("span", "entry-meta", meta));
      list.append(item);
    }
    if (report.extracted.length > limit) {
      const item = document.createElement("li");
      item.append(mk("span", "entry-meta", `其余 ${report.extracted.length - limit} 项已写入目标，不在此逐项列出。`));
      list.append(item);
    }
    body.append(list);
  }
  if (report.warnings.length > 0) {
    body.append(mk("div", "extract-section-title", `元数据恢复警告（${report.warnings.length} 条）`));
    const list = mk("ul", "extract-list warnings");
    for (const warning of report.warnings.slice(0, 30)) {
      const item = document.createElement("li");
      item.append(mk("span", "entry-path", warning.path), mk("span", "entry-meta", warning.message));
      list.append(item);
    }
    body.append(list);
  }
  body.append(
    mk(
      "p",
      "verify-note",
      "成员先写入临时文件，校验通过后才移入正式位置；默认不覆盖已有文件，遇到同名冲突可选择跳过同名或覆盖并备份。取消时已发布的文件会保留。",
    ),
  );
  E.extractBody.replaceChildren(body);
}

function renderPackResult(): void {
  const result = state.packResult;
  if (!result && !state.packCancelled) {
    E.packResult.classList.add("hidden");
    return;
  }
  E.packResult.classList.remove("hidden");
  if (!result) {
    E.packBadge.textContent = "打包已取消";
    E.packBadge.className = "status-tag warn";
    E.packBody.replaceChildren(mk("p", "verify-note", "操作已取消，没有留下未完成的压缩包，原始文件未被修改。"));
    return;
  }
  E.packBadge.textContent = "打包完成";
  E.packBadge.className = "status-tag ok";
  let ratioText: string;
  if (result.logicalInputBytes === 0) {
    ratioText = "原始内容为空";
  } else {
    const pct = (result.outputBytes / result.logicalInputBytes) * 100;
    if (result.outputBytes < result.logicalInputBytes) {
      ratioText = `缩小 ${(100 - pct).toFixed(1)}%（原大小的 ${pct.toFixed(1)}%）`;
    } else if (result.outputBytes === result.logicalInputBytes) {
      ratioText = "与原大小相同";
    } else {
      ratioText = `体积略增 ${(pct - 100).toFixed(1)}%（封装开销）`;
    }
  }
  const rows: Array<[string, string, string?]> = [
    ["文件名称", result.outputName],
    ["压缩格式", `${result.formatLabel}（${result.format}）`],
    ["压缩方式", result.codecLabel],
    ["原始大小", formatBytes(result.logicalInputBytes)],
    ["压缩包大小", formatBytes(result.outputBytes)],
    ["体积对比", ratioText],
    ["成员数量", `${result.entryCount} 项`],
    ["加密方式", result.plaintext ? "不加密（明文）" : "口令加密"],
    ["完整性等级", result.integrityLabel],
  ];
  if (result.paktStats) {
    rows.push(["数据块 / 总砖数", `${result.paktStats.dataBricks} / ${result.paktStats.totalBricks}`]);
    rows.push(["Merkle 根", result.paktStats.merkleRootHex, "hash"]);
    if (result.paktStats.dictionaryBytes > 0) {
      rows.push(["共享字典", formatBytes(result.paktStats.dictionaryBytes)]);
    } else if (result.paktStats.dictAutoFallback) {
      rows.push(["共享字典", "未触发（按普通模式打包）"]);
    }
  }
  pushExecutionRows(rows, result.execution);
  const body = document.createDocumentFragment();
  appendGrid(body, rows);
  if (result.skippedItems.length > 0) {
    body.append(mk("div", "extract-section-title", `跳过条目（${result.skippedItems.length} 项）`));
    const list = mk("ul", "extract-list warnings");
    for (const item of result.skippedItems.slice(0, 30)) {
      const li = document.createElement("li");
      li.append(mk("span", "entry-path", item.path), mk("span", "entry-meta", item.message));
      list.append(li);
    }
    body.append(list);
  }
  body.append(
    mk(
      "p",
      "verify-note",
      "压缩包已写入保存位置，原始文件未被修改。ZIP 密码只加密内容、不隐藏文件名；7z 可选择加密文件名；TAR 家族不支持口令加密。",
    ),
  );
  if (result.selectionId) {
    const row = mk("div", "pack-report-actions");
    const openBtn = mk("button", "btn btn-small", "在列表中打开此压缩包");
    openBtn.addEventListener("click", () => {
      void openPackResultInList();
    });
    row.append(openBtn);
    body.append(row);
  }
  E.packBody.replaceChildren(body);
}

// ---------------------------------------------------------------------------
// 渲染：进度
// ---------------------------------------------------------------------------

function renderProgress(): void {
  const active = state.busy === "verifying" || state.busy === "extracting" || state.busy === "packing";
  E.progressPanel.classList.toggle("hidden", !active);
  E.cancelOperationBtn.textContent = state.cancelRequested ? "正在取消…" : "取消";
  if (!active) {
    E.progressStats.hidden = true;
    E.progressTrack.classList.remove("indeterminate");
    E.progressTrack.removeAttribute("aria-valuenow");
    E.progressTrack.dataset.percent = "";
    E.progressPercent.textContent = "—";
    E.progressLine.setAttribute("d", "");
    E.progressArea.setAttribute("d", "");
    return;
  }
  const kind: OperationKind = state.busy === "verifying" ? "verify" : state.busy === "packing" ? "pack" : "extract";
  const op = state.operation && state.operation.kind === kind ? state.operation : null;
  const title = kind === "verify" ? "正在整档校验" : kind === "pack" ? "正在新建压缩包" : state.pendingExtract?.mode === "selected" ? "正在提取所选文件" : "正在全部提取";
  let percent: number | null = null;
  let detail = "准备中…";
  if (op) {
    if (op.totalBytes !== null && op.totalBytes > 0) {
      percent = Math.min(100, (op.processedBytes / op.totalBytes) * 100);
      detail = `${formatBytes(op.processedBytes)} / ${formatBytes(op.totalBytes)}`;
    } else if (op.totalBytes === 0 && op.phase !== null) {
      percent = 100;
      detail = "0 B";
    } else if (op.processedBytes > 0) {
      detail = formatBytes(op.processedBytes);
    }
  }
  E.progressTitle.textContent = op?.phase ? `${title} · ${phaseLabel(op.phase)}` : title;
  E.progressDetail.textContent = detail;
  E.progressPercent.textContent = percent === null ? "—" : `${Math.round(percent)}%`;
  E.progressTrack.classList.toggle("indeterminate", percent === null);
  E.progressTrack.dataset.percent = percent === null ? "" : percent.toFixed(1);
  if (percent === null) {
    E.progressTrack.removeAttribute("aria-valuenow");
    E.progressTrack.setAttribute("aria-valuetext", detail);
    E.progressLine.setAttribute("d", "");
    E.progressArea.setAttribute("d", "");
  } else {
    E.progressTrack.setAttribute("aria-valuenow", String(Math.round(percent)));
    E.progressTrack.setAttribute("aria-valuetext", detail);
    // 与既有 Windows 式折线进度条保持同一视觉：面积 + 折线。
    const d = `M 0 30 L ${percent.toFixed(1)} 18 L ${percent.toFixed(1)} 38 L 0 38 Z`;
    E.progressArea.setAttribute("d", d);
    E.progressLine.setAttribute("d", `M 0 30 L ${percent.toFixed(1)} 18`);
  }
  const elapsed = state.operationStartedAt > 0 ? (performance.now() - state.operationStartedAt) / 1000 : 0;
  E.progressStats.hidden = false;
  E.progressRate.textContent = state.operationSpeed > 0 ? `${formatBytes(Math.round(state.operationSpeed))}/s` : "—";
  E.progressElapsed.textContent = formatDuration(elapsed);
  if (percent !== null && op?.totalBytes && state.operationSpeed > 0) {
    E.progressEta.textContent = formatDuration((op.totalBytes - op.processedBytes) / state.operationSpeed, true);
  } else {
    E.progressEta.textContent = "—";
  }
  E.progressNote.textContent = "取消在文件或块边界生效；取消或失败会清理未完成的临时文件，不留下半截压缩包。";
  E.cancelOperationBtn.disabled = !op || state.cancelRequested;
}

function renderErrorBanner(): void {
  const err = state.error;
  if (!err) {
    E.errorBanner.classList.add("hidden");
    return;
  }
  E.errorBanner.classList.remove("hidden");
  E.errorTitle.textContent = errorTitle(err);
  E.errorMessage.textContent = err.message;
  E.errorCode.textContent = errorCodeText(err);
}

function renderConflictModal(): void {
  const pending = state.pendingConflict;
  if (!pending) {
    E.conflictModal.classList.add("hidden");
    E.conflictError.classList.add("hidden");
    return;
  }
  E.conflictModal.classList.remove("hidden");
  E.conflictError.classList.add("hidden");
  const body = document.createDocumentFragment();
  body.append(
    mk(
      "p",
      "extract-message",
      `目标文件夹中已有以下 ${pending.conflictPaths.length} 个同名条目。默认不会覆盖；请选择处理方式：`,
    ),
  );
  const list = mk("ul", "extract-list warnings");
  for (const p of pending.conflictPaths.slice(0, 50)) {
    const li = document.createElement("li");
    li.append(mk("span", "entry-path", p));
    list.append(li);
  }
  if (pending.conflictPaths.length > 50) {
    const li = document.createElement("li");
    li.append(mk("span", "entry-meta", `其余 ${pending.conflictPaths.length - 50} 个冲突路径不在此列出。`));
    list.append(li);
  }
  body.append(list);
  E.conflictBody.replaceChildren(body);
}

function renderPackModal(): void {
  E.packModal.classList.toggle("hidden", !state.packModalOpen);
  if (!state.packModalOpen) {
    return;
  }
  const format = state.packFormat;
  const encryptMode = format === "tar" ? "plain" : state.packEncryptMode;
  E.packEncryptNone.checked = encryptMode === "plain";
  E.packEncryptPassword.checked = encryptMode === "password";
  E.packEncryptBlock.classList.toggle("hidden", format === "tar");
  E.packSectionPakt.classList.toggle("hidden", format !== "pakt");
  E.packSectionZip.classList.toggle("hidden", format !== "zip");
  E.packSection7z.classList.toggle("hidden", format !== "7z");
  E.packSectionTar.classList.toggle("hidden", format !== "tar");
  E.packTarOuterField.classList.toggle("hidden", format !== "tar");
  E.packPaktHint.classList.toggle("hidden", format !== "pakt");
  E.packPaktHint2.classList.toggle("hidden", format !== "pakt");
  E.packPasswordRow.classList.toggle("hidden", encryptMode !== "password" || format === "tar");
  E.pack7zEncryptHeaderRow.classList.toggle("hidden", !(format === "7z" && encryptMode === "password"));
  E.packPasswordHint.textContent =
    format === "zip"
      ? "ZIP 密码只加密内容、不加密文件名（别人不输入密码也能看到你的文件名列表）；想连文件名一起隐藏请选 7z（默认开启文件名加密）或 Pakt。"
      : format === "7z"
        ? "7z 使用 AES-256 加密内容；开启“加密文件名”后连目录列表一起加密，不输入口令无法查看成员名。"
        : format === "pakt"
          ? "Pakt 使用口令加密密钥槽与每个数据块（AEAD），完整性与加密一体。"
          : "";
  const notes: Record<PackFormat, string> = {
    pakt: "Pakt 旗舰格式：自带加密、Merkle 完整性、防篡改链与 FEC 纠错；支持并发与字典训练。",
    zip: "ZIP 通用兼容：Deflate/Store 与 AES-256 加密。密码不会隐藏文件名；不提供旧式 ZipCrypto 新建。",
    "7z": "7z 高压缩率：LZMA2/LZMA/BZip2/Deflate/Copy；新建默认 LZMA2，可选固实压缩与文件名加密；PPMd 仅读取兼容，不支持新建。",
    tar: "TAR 家族：仅打包与整档流式压缩（TAR/GZ/XZ/ZST/BZ2），不支持口令加密。",
  };
  E.packFormatNote.textContent = notes[format];
  if (format === "zip") {
    const store = E.packZipMethod.value === "store";
    E.packZipLevel.disabled = store || state.busy !== null;
  }

  const sourceCount = state.packSources.length;
  E.packSourceSummary.textContent = sourceCount > 0 ? `${sourceCount} 项` : "尚未添加";
  const listFrag = document.createDocumentFragment();
  for (const src of state.packSources) {
    const item = mk("div", "pack-source-item");
    const meta = mk("div", "pack-source-meta");
    meta.append(mk("span", "pack-source-name", src.displayName), mk("span", "pack-source-kind", src.kind === "directory" ? "文件夹" : "文件"));
    const remove = mk("button", "btn btn-ghost btn-small", "移除");
    remove.type = "button";
    remove.addEventListener("click", () => {
      state.packSources = state.packSources.filter((s) => s.sourceId !== src.sourceId);
      renderPackModal();
    });
    item.append(meta, remove);
    listFrag.append(item);
  }
  E.packSourceList.replaceChildren(listFrag);
  E.packOutputLabel.textContent = state.packOutput
    ? `${state.packOutput.folderName} / ${state.packOutput.displayName}`
    : "尚未选择保存位置";

  E.packModalError.classList.toggle("hidden", state.packModalError === null);
  E.packModalError.textContent = state.packModalError ?? "";
  const busy = state.busy !== null;
  E.packAddFilesBtn.disabled = busy;
  E.packAddFolderBtn.disabled = busy;
  E.packPickOutputBtn.disabled = busy;
  E.packStartBtn.disabled = busy;
  E.packCancelBtn.disabled = busy;
  E.packFormat.disabled = busy;
}

function render(): void {
  renderCapabilities();
  renderErrorBanner();
  renderSelection();
  renderStates();
  renderTable();
  renderExtractionControls();
  renderVerifyReport();
  renderExtractReport();
  renderPackResult();
  renderPackModal();
  renderConflictModal();
  renderProgress();
  const busy = state.busy !== null;
  for (const b of E.pickButtons) {
    b.disabled = busy;
  }
  E.packOpenBtn.disabled = busy;
}

// ---------------------------------------------------------------------------
// 操作逻辑：打开、分页、校验
// ---------------------------------------------------------------------------

function closeSessionSilently(): void {
  const sid = state.sessionId;
  state.sessionId = null;
  if (sid) {
    void invoke<boolean>("opakt_close_archive_session", { sessionId: sid }).catch(() => undefined);
  }
}

function resetArchiveView(): void {
  state.sessionId = null;
  state.summary = null;
  state.entries = [];
  state.totalFiltered = 0;
  state.hasMore = false;
  state.requiresPassword = false;
  state.selectedPaths = new Set<string>();
  state.verify = null;
  state.verifyError = null;
  state.extract = null;
  state.extractFailure = null;
  state.lastExtractAttempt = null;
  state.pendingConflict = null;
}

function resetOperationState(): void {
  state.operation = null;
  state.operationStartedAt = 0;
  state.operationLastBytes = 0;
  state.operationLastAt = 0;
  state.operationSpeed = 0;
  state.cancelRequested = false;
  state.pendingExtract = null;
}

async function loadSelectionIntoWorkspace(selection: Selection): Promise<void> {
  closeSessionSilently();
  resetArchiveView();
  resetOperationState();
  state.selection = selection;
  state.error = null;
  state.search = "";
  state.searchTimer = null;
  E.searchInput.value = "";
  E.passwordInput.value = "";
  state.busy = "opening";
  render();
  await openSession(null);
}

async function pickArchive(): Promise<void> {
  if (state.busy) return;
  state.busy = "picking";
  state.error = null;
  render();
  try {
    const selection = await invoke<Selection | null>("opakt_pick_archive");
    if (!selection) {
      state.busy = null;
      render();
      return;
    }
    await loadSelectionIntoWorkspace(selection);
  } catch (raw) {
    state.busy = null;
    state.error = normalizeError(raw);
    render();
  }
}

async function openSession(password: string | null): Promise<void> {
  const selection = state.selection;
  if (!selection) {
    state.busy = null;
    render();
    return;
  }
  state.busy = "opening";
  state.error = null;
  render();
  try {
    const opened = await invoke<OpenSession>("opakt_open_archive_session", {
      selectionId: selection.selectionId,
      password: password && password.length > 0 ? password : null,
    });
    closeSessionSilently();
    state.summary = opened.summary;
    state.requiresPassword = opened.requiresPassword;
    state.sessionId = opened.requiresPassword ? null : opened.sessionId;
    state.entries = opened.page.entries;
    state.totalFiltered = opened.page.totalFiltered;
    state.hasMore = opened.page.hasMore;
    state.selectedPaths = new Set<string>();
    state.busy = null;
    state.verify = null;
    state.verifyError = null;
    state.extract = null;
    state.extractFailure = null;
    render();
    if (opened.requiresPassword) {
      E.passwordInput.focus();
    } else {
      E.searchInput.focus();
    }
  } catch (raw) {
    const err = normalizeError(raw);
    state.sessionId = null;
    state.summary = null;
    state.entries = [];
    state.busy = null;
    state.error = err;
    render();
    if (err.code === "wrong_password" || err.paktName === "E_UNLOCK_FAILED") {
      E.passwordInput.focus();
      E.passwordInput.select();
    }
  }
}

async function fetchPage(offset: number, append: boolean): Promise<void> {
  const sid = state.sessionId;
  if (!sid) return;
  try {
    const page = await invoke<EntryPage>("opakt_list_entries_page", {
      sessionId: sid,
      offset,
      limit: PAGE_LIMIT,
      searchQuery: state.search.trim() === "" ? null : state.search.trim(),
    });
    if (state.sessionId !== sid) return;
    state.totalFiltered = page.totalFiltered;
    state.hasMore = page.hasMore;
    if (append) {
      const known = new Set(state.entries.map((e) => `${e.index}\u0000${e.path}`));
      for (const entry of page.entries) {
        if (!known.has(`${entry.index}\u0000${entry.path}`)) {
          state.entries.push(entry);
        }
      }
    } else {
      state.entries = page.entries;
    }
    renderTable();
    renderExtractionControls();
  } catch (raw) {
    state.error = normalizeError(raw);
    render();
  }
}

function applySearch(): void {
  state.search = E.searchInput.value;
  if (state.searchTimer !== null) {
    window.clearTimeout(state.searchTimer);
  }
  state.searchTimer = window.setTimeout(() => {
    state.searchTimer = null;
    void fetchPage(0, false);
  }, 220);
}

async function closeArchive(): Promise<void> {
  if (state.busy) return;
  closeSessionSilently();
  resetArchiveView();
  resetOperationState();
  state.selection = null;
  state.error = null;
  state.search = "";
  E.searchInput.value = "";
  E.passwordInput.value = "";
  state.busy = null;
  render();
}

async function verifySelectedArchive(): Promise<void> {
  const selection = state.selection;
  if (!selection || !state.summary || !state.sessionId || state.busy) return;
  state.busy = "verifying";
  resetOperationState();
  state.error = null;
  state.verify = null;
  state.verifyError = null;
  render();
  const password = E.passwordInput.value.length > 0 ? E.passwordInput.value : null;
  try {
    const verify = await invoke<VerifyAny>("opakt_verify_archive_any", {
      selectionId: selection.selectionId,
      password,
    });
    state.verify = verify;
    state.verifyError = null;
    state.busy = null;
    resetOperationState();
    render();
  } catch (raw) {
    const err = normalizeError(raw);
    state.verifyError = err;
    state.busy = null;
    resetOperationState();
    state.error = isCancelled(err) ? null : err;
    render();
  }
}

// ---------------------------------------------------------------------------
// 提取与同名冲突
// ---------------------------------------------------------------------------

function selectedFilePaths(): string[] {
  return Array.from(state.selectedPaths);
}

async function performExtract(
  members: string[],
  conflict: string,
  ctx: { destinationId: string; destinationName: string; password: string | null; mode: ExtractMode },
): Promise<void> {
  const selection = state.selection;
  if (!selection) return;
  state.busy = "extracting";
  state.operation = null;
  state.operationStartedAt = performance.now();
  state.cancelRequested = false;
  resetOperationState();
  state.operationStartedAt = performance.now();
  state.pendingExtract = { mode: ctx.mode, memberCount: members.length };
  state.extract = null;
  state.extractFailure = null;
  state.pendingConflict = null;
  state.busy = "extracting";
  render();
  try {
    const result = await invoke<ExtractAny>("opakt_extract_archive_any", {
      selectionId: selection.selectionId,
      password: ctx.password,
      destinationId: ctx.destinationId,
      members,
      conflict,
    });
    state.extract = result;
    state.extractFailure = null;
    state.lastExtractAttempt = {
      mode: ctx.mode,
      memberCount: members.length,
      destinationName: ctx.destinationName,
      operationId: result.operationId,
    };
    state.busy = null;
    resetOperationState();
    state.error = null;
    render();
  } catch (raw) {
    const failure = normalizeFailure(raw);
    state.busy = null;
    resetOperationState();
    if (failure.error.code === "target_conflicts") {
      state.pendingConflict = {
        members,
        destinationId: ctx.destinationId,
        destinationName: ctx.destinationName,
        password: ctx.password,
        mode: ctx.mode,
        conflictPaths: failure.error.conflictRelPaths ?? [],
      };
      state.error = null;
      render();
    } else {
      state.extract = null;
      state.extractFailure = failure;
      state.lastExtractAttempt = {
        mode: ctx.mode,
        memberCount: members.length,
        destinationName: ctx.destinationName,
        operationId: null,
      };
      state.error = isCancelled(failure.error) ? null : failure.error;
      render();
    }
  }
}

async function extractSelectedArchive(mode: ExtractMode): Promise<void> {
  const selection = state.selection;
  if (!selection || !state.sessionId || state.busy) return;
  const members = mode === "selected" ? selectedFilePaths() : [];
  if (mode === "selected" && members.length === 0) return;

  state.busy = "pickingDestination";
  state.pendingExtract = { mode, memberCount: members.length };
  state.error = null;
  render();
  try {
    const destination = await invoke<Destination | null>("opakt_pick_destination");
    if (!destination) {
      state.busy = null;
      state.pendingExtract = null;
      render();
      return;
    }
    state.destination = destination;
    const password = E.passwordInput.value.length > 0 ? E.passwordInput.value : null;
    await performExtract(members, "fail_and_rollback", {
      destinationId: destination.destinationId,
      destinationName: destination.displayName,
      password,
      mode,
    });
  } catch (raw) {
    state.busy = null;
    resetOperationState();
    state.error = normalizeError(raw);
    render();
  }
}

function resolveConflict(choice: "skip_existing" | "overwrite_with_backup" | "cancel"): void {
  const pending = state.pendingConflict;
  if (!pending) return;
  if (choice === "cancel") {
    state.pendingConflict = null;
    render();
    return;
  }
  const ctx = {
    destinationId: pending.destinationId,
    destinationName: pending.destinationName,
    password: pending.password,
    mode: pending.mode,
  };
  state.pendingConflict = null;
  void performExtract(pending.members, choice, ctx);
}

async function cancelCurrentOperation(): Promise<void> {
  if (!state.operation || state.cancelRequested) return;
  const id = state.operation.operationId;
  state.cancelRequested = true;
  renderProgress();
  try {
    await invoke<boolean>("opakt_cancel_operation", { operationId: id });
  } catch (raw) {
    state.cancelRequested = false;
    state.error = normalizeError(raw);
    render();
  }
}

// ---------------------------------------------------------------------------
// 新建压缩包（统一 create_archive）
// ---------------------------------------------------------------------------

function clearPackPasswordInputs(): void {
  E.packPasswordInput.value = "";
  E.packPasswordConfirm.value = "";
  E.packShowPassword.checked = false;
  E.packPasswordInput.type = "password";
  E.packPasswordConfirm.type = "password";
}

function canonicalPackFormat(): string {
  if (state.packFormat === "tar") {
    const outer = E.packTarOuter.value;
    return outer === "none" ? "tar" : `tar.${outer}`;
  }
  return state.packFormat;
}

function defaultPackFileName(): string {
  const first = state.packSources[0];
  const stemRaw = first ? first.displayName.replace(/\.[^.]+$/, "") : "archive";
  const stem = stemRaw || "archive";
  const extMap: Record<string, string> = {
    pakt: ".pakt",
    zip: ".zip",
    "7z": ".7z",
    tar: ".tar",
    "tar.gz": ".tar.gz",
    "tar.xz": ".tar.xz",
    "tar.zst": ".tar.zst",
    "tar.bz2": ".tar.bz2",
  };
  return `${stem}${extMap[canonicalPackFormat()] ?? ".pakt"}`;
}

function setPackModalError(message: string | null): void {
  state.packModalError = message;
  renderPackModal();
}

function openPackModal(): void {
  if (state.busy || state.packModalOpen) return;
  state.packModalOpen = true;
  state.packModalError = null;
  clearPackPasswordInputs();
  render();
  E.packAddFilesBtn.focus();
}

function closePackModal(): void {
  if (!state.packModalOpen) return;
  state.packModalOpen = false;
  state.packModalError = null;
  clearPackPasswordInputs();
  render();
  E.packOpenBtn.focus();
}

async function addPackFiles(): Promise<void> {
  if (state.busy) return;
  setPackModalError(null);
  try {
    const added = await invoke<PackSource[]>("opakt_pick_pack_files");
    const known = new Set(state.packSources.map((s) => s.sourceId));
    for (const item of added) {
      if (!known.has(item.sourceId)) {
        known.add(item.sourceId);
        state.packSources.push(item);
      }
    }
    renderPackModal();
  } catch (raw) {
    setPackModalError(normalizeError(raw).message);
  }
}

async function addPackFolder(): Promise<void> {
  if (state.busy) return;
  setPackModalError(null);
  try {
    const folder = await invoke<PackSource | null>("opakt_pick_pack_folder");
    if (folder && !state.packSources.some((s) => s.sourceId === folder.sourceId)) {
      state.packSources.push(folder);
    }
    renderPackModal();
  } catch (raw) {
    setPackModalError(normalizeError(raw).message);
  }
}

async function pickPackOutput(): Promise<void> {
  if (state.busy) return;
  setPackModalError(null);
  try {
    const format = canonicalPackFormat();
    const output = await invoke<PackOutput | null>("opakt_pick_pack_output", {
      defaultName: defaultPackFileName(),
      targetFormat: format,
    });
    if (!output) return;
    state.packOutput = output;
    state.packOutputFormat = format;
    renderPackModal();
  } catch (raw) {
    setPackModalError(normalizeError(raw).message);
  }
}

async function startPack(): Promise<void> {
  if (state.busy) return;
  const format = state.packFormat;
  const encrypt = format !== "tar" && state.packEncryptMode === "password";
  const password = E.packPasswordInput.value;
  const confirm = E.packPasswordConfirm.value;
  if (state.packSources.length === 0) {
    setPackModalError("请先添加至少一个要打包的文件或文件夹。");
    return;
  }
  if (!state.packOutput || state.packOutputFormat !== canonicalPackFormat()) {
    setPackModalError("请先点击「选择保存位置…」选择与当前格式匹配的保存位置。");
    return;
  }
  if (encrypt && password.length === 0) {
    setPackModalError("已选择口令加密，请填写口令（不能为空）。");
    return;
  }
  if (encrypt && password !== confirm) {
    setPackModalError("两次输入的口令不一致，请核对后重试。");
    return;
  }

  let spec: Record<string, unknown>;
  if (format === "pakt") {
    const concurrency = E.packConcurrency.value;
    const parsedThreads = Number(E.packThreads.value);
    const fixedThreads = Number.isFinite(parsedThreads) ? Math.trunc(parsedThreads) : 0;
    if (concurrency === "fixed" && (fixedThreads < 1 || fixedThreads > 64)) {
      setPackModalError("并发线程数须在 1 到 64 之间。");
      return;
    }
    const xzActive = E.packCodec.value === "xz" || E.packCompete.checked;
    spec = {
      targetFormat: "pakt",
      codec: E.packCodec.value,
      compete: E.packCompete.checked,
      fec: E.packFec.value,
      dictAuto: E.packDictAuto.checked,
      password: encrypt ? password : null,
      xzProfile: xzActive ? E.packXzProfile.value : null,
      concurrency,
      threads: concurrency === "fixed" ? fixedThreads : Math.min(64, Math.max(1, fixedThreads || 4)),
    };
  } else if (format === "zip") {
    const method = E.packZipMethod.value;
    let level: number | null = null;
    if (method !== "store") {
      const parsed = Number(E.packZipLevel.value);
      if (!Number.isFinite(parsed) || parsed < 0 || parsed > 9) {
        setPackModalError("ZIP 压缩级别须在 0 到 9 之间。");
        return;
      }
      level = Math.trunc(parsed);
    }
    const encoding = E.packZipEncoding.value;
    spec = {
      targetFormat: "zip",
      method,
      level,
      password: encrypt ? password : null,
      passwordEncodingHint: encoding === "" ? null : encoding,
    };
  } else if (format === "7z") {
    const levelRaw = E.pack7zLevel.value.trim();
    const dictRaw = E.pack7zDict.value.trim();
    let level: number | null = null;
    if (levelRaw !== "") {
      const parsed = Number(levelRaw);
      if (!Number.isFinite(parsed) || parsed < 0 || parsed > 9) {
        setPackModalError("7z 压缩级别须在 0 到 9 之间，或留空使用默认。");
        return;
      }
      level = Math.trunc(parsed);
    }
    let dictionaryMib: number | null = null;
    if (dictRaw !== "") {
      const parsed = Number(dictRaw);
      if (!Number.isFinite(parsed) || parsed < 1 || parsed > 1024) {
        setPackModalError("7z 字典大小须在 1 到 1024 MiB 之间，或留空自动。");
        return;
      }
      dictionaryMib = Math.trunc(parsed);
    }
    spec = {
      targetFormat: "7z",
      method: E.pack7zMethod.value,
      level,
      solid: E.pack7zSolid.checked,
      dictionaryMib,
      password: encrypt ? password : null,
      encryptFilenames: encrypt ? E.pack7zEncryptHeader.checked : false,
    };
  } else {
    spec = { targetFormat: "tar", outer: E.packTarOuter.value, level: null };
  }

  const sourceIds = state.packSources.map((s) => s.sourceId);
  const outputId = state.packOutput.outputId;
  state.packModalOpen = false;
  state.packModalError = null;
  clearPackPasswordInputs();
  state.packResult = null;
  state.packCancelled = false;
  state.verify = null;
  state.verifyError = null;
  state.extract = null;
  state.extractFailure = null;
  state.error = null;
  state.busy = "packing";
  resetOperationState();
  state.operationStartedAt = performance.now();
  render();

  try {
    const result = await invoke<CreateArchive>("opakt_create_archive", { sourceIds, outputId, spec });
    state.packResult = result;
    state.busy = null;
    resetOperationState();
    state.error = null;
    render();
  } catch (raw) {
    const failure = normalizeError(raw);
    state.busy = null;
    resetOperationState();
    if (isCancelled(failure)) {
      state.packCancelled = true;
      state.packResult = null;
      state.error = null;
    } else {
      state.packCancelled = false;
      state.packResult = null;
      state.error = failure;
    }
    render();
  }
}

async function openPackResultInList(): Promise<void> {
  const result = state.packResult;
  if (!result || !result.selectionId || state.busy) return;
  state.error = null;
  await loadSelectionIntoWorkspace({
    selectionId: result.selectionId,
    displayName: result.outputName,
    sizeBytes: result.outputBytes,
  });
}

// ---------------------------------------------------------------------------
// 事件与初始化
// ---------------------------------------------------------------------------

function handleOperationEvent(event: OperationEvent): void {
  const expected: OperationKind | null =
    state.busy === "verifying" ? "verify" : state.busy === "extracting" ? "extract" : state.busy === "packing" ? "pack" : null;
  if (!expected || event.kind !== expected) return;
  if (state.operation && state.operation.operationId !== event.operationId && event.phase !== null) return;
  if (!state.operation) {
    state.operationStartedAt = performance.now();
    state.operationLastAt = performance.now();
    state.operationLastBytes = 0;
    state.operationSpeed = 0;
  }
  const now = performance.now();
  const dt = (now - state.operationLastAt) / 1000;
  if (dt >= 0.25 && event.processedBytes >= state.operationLastBytes) {
    const inst = (event.processedBytes - state.operationLastBytes) / dt;
    state.operationSpeed = state.operationSpeed > 0 ? state.operationSpeed * 0.6 + inst * 0.4 : inst;
    state.operationLastAt = now;
    state.operationLastBytes = event.processedBytes;
  }
  state.operation = event;
  renderProgress();
}

function attachEvents(): void {
  for (const b of E.pickButtons) {
    b.addEventListener("click", () => {
      void pickArchive();
    });
  }
  E.dismissError.addEventListener("click", () => {
    state.error = null;
    render();
  });
  E.unlockBtn.addEventListener("click", () => {
    void openSession(E.passwordInput.value);
  });
  E.passwordInput.addEventListener("keydown", (event) => {
    if (event.key === "Enter") {
      event.preventDefault();
      void openSession(E.passwordInput.value);
    }
  });
  E.clearPasswordBtn.addEventListener("click", () => {
    E.passwordInput.value = "";
    E.passwordInput.focus();
  });
  E.verifyBtn.addEventListener("click", () => {
    void verifySelectedArchive();
  });
  E.extractAllBtn.addEventListener("click", () => {
    void extractSelectedArchive("full");
  });
  E.extractSelectedBtn.addEventListener("click", () => {
    void extractSelectedArchive("selected");
  });
  E.selectAllBtn.addEventListener("click", () => {
    for (const entry of state.entries) {
      if (isFileEntry(entry)) state.selectedPaths.add(entry.path);
    }
    renderTable();
    renderExtractionControls();
  });
  E.clearSelectionBtn.addEventListener("click", () => {
    state.selectedPaths.clear();
    renderTable();
    renderExtractionControls();
  });
  E.cancelOperationBtn.addEventListener("click", () => {
    void cancelCurrentOperation();
  });
  E.closeBtn.addEventListener("click", () => {
    void closeArchive();
  });
  E.searchInput.addEventListener("input", () => {
    applySearch();
  });
  E.loadMoreBtn.addEventListener("click", () => {
    if (state.sessionId && state.hasMore) {
      void fetchPage(state.entries.length, true);
    }
  });

  E.packOpenBtn.addEventListener("click", openPackModal);
  E.packCloseBtn.addEventListener("click", closePackModal);
  E.packCancelBtn.addEventListener("click", closePackModal);
  E.packModal.addEventListener("click", (event) => {
    if (event.target === E.packModal) closePackModal();
  });
  E.packAddFilesBtn.addEventListener("click", () => {
    void addPackFiles();
  });
  E.packAddFolderBtn.addEventListener("click", () => {
    void addPackFolder();
  });
  E.packPickOutputBtn.addEventListener("click", () => {
    void pickPackOutput();
  });
  E.packStartBtn.addEventListener("click", () => {
    void startPack();
  });
  E.packFormat.addEventListener("change", () => {
    state.packFormat = E.packFormat.value as PackFormat;
    state.packOutput = null;
    state.packOutputFormat = null;
    state.packModalError = null;
    renderPackModal();
  });
  E.packTarOuter.addEventListener("change", () => {
    state.packOutput = null;
    state.packOutputFormat = null;
    renderPackModal();
  });
  E.packZipMethod.addEventListener("change", () => {
    renderPackModal();
  });
  E.packEncryptNone.addEventListener("change", () => {
    if (E.packEncryptNone.checked) {
      state.packEncryptMode = "plain";
      renderPackModal();
    }
  });
  E.packEncryptPassword.addEventListener("change", () => {
    if (E.packEncryptPassword.checked) {
      state.packEncryptMode = "password";
      renderPackModal();
      E.packPasswordInput.focus();
    }
  });
  E.packShowPassword.addEventListener("change", () => {
    const show = E.packShowPassword.checked;
    E.packPasswordInput.type = show ? "text" : "password";
    E.packPasswordConfirm.type = show ? "text" : "password";
  });
  for (const input of [E.packPasswordInput, E.packPasswordConfirm]) {
    input.addEventListener("keydown", (event) => {
      if (event.key === "Enter") {
        event.preventDefault();
        void startPack();
      }
    });
  }

  E.conflictSkipBtn.addEventListener("click", () => resolveConflict("skip_existing"));
  E.conflictOverwriteBtn.addEventListener("click", () => resolveConflict("overwrite_with_backup"));
  E.conflictCancelBtn.addEventListener("click", () => resolveConflict("cancel"));
  document.addEventListener("keydown", (event) => {
    if (event.key !== "Escape") return;
    if (state.pendingConflict) {
      event.preventDefault();
      resolveConflict("cancel");
    } else if (state.packModalOpen) {
      event.preventDefault();
      closePackModal();
    }
  });
}

export async function setupMultiformat(): Promise<void> {
  attachEvents();
  render();
  try {
    state.capabilities = await invoke<Capabilities>("opakt_capabilities");
  } catch (raw) {
    state.capabilities = null;
    state.error = normalizeError(raw);
  }
  renderCapabilities();
  renderErrorBanner();

  await listen<OperationEvent>("opakt-operation", (event) => {
    handleOperationEvent(event.payload);
  });

  // 双击文件 / 单实例转发 / 启动参数带入的归档选择
  const queue: Selection[] = [];
  let draining = false;
  const drain = async (): Promise<void> => {
    if (draining) return;
    draining = true;
    try {
      while (queue.length > 0) {
        while (state.busy !== null) {
          await new Promise<void>((resolve) => window.setTimeout(resolve, 300));
        }
        const next = queue.shift();
        if (next) await loadSelectionIntoWorkspace(next);
      }
    } finally {
      draining = false;
    }
  };
  const enqueue = (selection: Selection | null): void => {
    if (!selection || typeof selection.selectionId !== "string") return;
    if (queue.length >= 4) queue.shift();
    queue.push(selection);
    void drain();
  };
  void invoke<Selection | null>("opakt_take_startup_selection")
    .then((selection) => enqueue(selection))
    .catch(() => undefined);
  void listen<Selection>("opakt-open-file", (event) => enqueue(event.payload ?? null)).catch(() => undefined);
}