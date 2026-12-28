import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { setupChangelog } from "./changelog";
import { setupWindowControls } from "./window-chrome";
import { setupSettingsAndAbout } from "./settings-about";
// 样式表由 index.html <head> 中的 <link rel="stylesheet" href="/src/style.css"> 阻塞加载，避免 FOUC。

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

type ArchiveHeader = {
  format: string;
  formatVersion: number;
  suiteId: number;
  suiteName: string;
  flagsRaw: number;
  plaintext: boolean;
  signed: boolean;
  fec: boolean;
  fileSize: number;
  totalBricks: number;
  generation: number;
  keySlotCount: number;
  maxDecoderMemKib: number;
  maxFrameRaw: number;
  usedMirror: boolean;
};

type ProbeArchive = {
  operationId: string;
  header: ArchiveHeader;
  requiresPassword: boolean;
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
};

type OpenArchive = {
  operationId: string;
  header: ArchiveHeader;
  namePolicy: number;
  namePolicyLabel: string;
  entries: ArchiveEntry[];
};

type ActualExecutionInfo = {
  route: string;
  plannedSlots: number;
  completedTasks: number;
  peakInFlightSlots: number;
  peakReservedKib: number;
  plannedPeakReservedKib: number;
  withinPlannedPeak: boolean;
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
  actual: ActualExecutionInfo | null;
};

type VerifyArchive = {
  operationId: string;
  entriesVerified: number;
  merkleRootHex: string;
  usedMirror: boolean;
  namePolicy: number;
  namePolicyLabel: string;
  signatureFingerprintHex: string | null;
  signatureTrust: string;
  externalRootChecked: boolean;
  execution?: ExecutionSummaryInfo | null;
};

type ExtractedEntry = {
  path: string;
  kind: string;
  bytes: number;
};

type ExtractWarning = {
  path: string;
  kind: string;
  message: string;
};

type ExtractReport = {
  extracted: ExtractedEntry[];
  warnings: ExtractWarning[];
};

type ExtractArchive = {
  operationId: string;
  mode: ExtractMode;
  requestedMemberCount: number;
  report: ExtractReport;
  execution?: ExecutionSummaryInfo | null;
};

type ExtractFailure = {
  error: BridgeError;
  report: ExtractReport;
};

type BridgeError = {
  code: string;
  paktCode: number | null;
  paktName: string | null;
  message: string;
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
  | "probing"
  | "opening"
  | "verifying"
  | "pickingDestination"
  | "extracting"
  | "packing";

type OperationKind = "verify" | "extract" | "pack";
type ExtractMode = "full" | "selected";

type OperationState = {
  operationId: string;
  kind: OperationKind;
  phase: string | null;
  completedBricks: number;
  totalBricks: number | null;
  processedBytes: number;
  totalBytes: number | null;
};

type ExtractAttempt = {
  mode: ExtractMode;
  memberCount: number;
  destinationName: string;
  operationId: string | null;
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

type PackOptionsPayload = {
  codec: string;
  compete: boolean;
  fec: string;
  dictAuto: boolean;
  xzProfile: string | null;
  concurrency: string;
  threads: number;
};

type PackArchive = {
  operationId: string;
  selectionId: string | null;
  outputName: string;
  archiveBytes: number;
  logicalInputBytes: number;
  entryCount: number;
  dataBricks: number;
  totalBricks: number;
  plaintext: boolean;
  fec: boolean;
  codecLabel: string;
  dictionaryBytes: number;
  dictAutoFallback: string | null;
  merkleRootHex: string;
  execution?: ExecutionSummaryInfo | null;
};

const state: {
  capabilities: Capabilities | null;
  selection: Selection | null;
  probe: ProbeArchive | null;
  opened: OpenArchive | null;
  verify: VerifyArchive | null;
  verifyError: BridgeError | null;
  destination: Destination | null;
  selectedPaths: Set<string>;
  extract: ExtractArchive | null;
  extractFailure: ExtractFailure | null;
  lastExtractAttempt: ExtractAttempt | null;
  pendingExtract: { mode: ExtractMode; memberCount: number } | null;
  operation: OperationState | null;
  cancelRequested: boolean;
  error: BridgeError | null;
  busy: BusyKind | null;
  search: string;
  packSources: PackSource[];
  packOutput: PackOutput | null;
  packResult: PackArchive | null;
  packCancelled: boolean;
  packModalOpen: boolean;
  packModalError: string | null;
  packEncryptMode: "plain" | "password";
} = {
  capabilities: null,
  selection: null,
  probe: null,
  opened: null,
  verify: null,
  verifyError: null,
  destination: null,
  selectedPaths: new Set<string>(),
  extract: null,
  extractFailure: null,
  lastExtractAttempt: null,
  pendingExtract: null,
  operation: null,
  cancelRequested: false,
  error: null,
  busy: null,
  search: "",
  packSources: [],
  packOutput: null,
  packResult: null,
  packCancelled: false,
  packModalOpen: false,
  packModalError: null,
  packEncryptMode: "plain",
};

function byId<T extends Element>(id: string): T {
  const element = document.getElementById(id);
  if (!element) {
    throw new Error(`missing element #${id}`);
  }
  return element as unknown as T;
}

const elements = {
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
  progressPanel: byId<HTMLDivElement>("progress-panel"),
  progressTitle: byId<HTMLElement>("progress-title"),
  progressPercent: byId<HTMLSpanElement>("progress-percent"),
  progressDetail: byId<HTMLSpanElement>("progress-detail"),
  progressStats: byId<HTMLDivElement>("progress-stats"),
  progressRate: byId<HTMLElement>("progress-rate"),
  progressElapsed: byId<HTMLElement>("progress-elapsed"),
  progressEta: byId<HTMLElement>("progress-eta"),
  progressTrack: byId<HTMLDivElement>("progress-track"),
  progressArea: byId<SVGPathElement>("progress-area"),
  progressLine: byId<SVGPathElement>("progress-line"),
  progressEdge: byId<HTMLSpanElement>("progress-edge"),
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
  stateSignature: byId<HTMLDivElement>("state-signature"),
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
  packEncryptNone: byId<HTMLInputElement>("pack-encrypt-none"),
  packEncryptPassword: byId<HTMLInputElement>("pack-encrypt-password"),
  packPasswordRow: byId<HTMLDivElement>("pack-password-row"),
  packPasswordInput: byId<HTMLInputElement>("pack-password-input"),
  packPasswordConfirm: byId<HTMLInputElement>("pack-password-confirm"),
  packShowPassword: byId<HTMLInputElement>("pack-show-password"),
  packCodec: byId<HTMLSelectElement>("pack-codec"),
  packFec: byId<HTMLSelectElement>("pack-fec"),
  packXzProfile: byId<HTMLSelectElement>("pack-xz-profile"),
  packConcurrency: byId<HTMLSelectElement>("pack-concurrency"),
  packThreads: byId<HTMLInputElement>("pack-threads"),
  packConcNote: byId<HTMLParagraphElement>("pack-conc-note"),
  packCompete: byId<HTMLInputElement>("pack-compete"),
  packDictAuto: byId<HTMLInputElement>("pack-dict-auto"),
  packModalError: byId<HTMLDivElement>("pack-modal-error"),
  packCancelBtn: byId<HTMLButtonElement>("pack-cancel-btn"),
  packStartBtn: byId<HTMLButtonElement>("pack-start-btn"),
};

function normalizeError(raw: unknown): BridgeError {
  if (typeof raw === "object" && raw !== null) {
    const candidate = raw as Partial<BridgeError>;
    if (typeof candidate.code === "string" && typeof candidate.message === "string") {
      return {
        code: candidate.code,
        paktCode: typeof candidate.paktCode === "number" ? candidate.paktCode : null,
        paktName: typeof candidate.paktName === "string" ? candidate.paktName : null,
        message: candidate.message,
      };
    }
  }
  if (typeof raw === "string") {
    return {
      code: "FRONTEND_ERROR",
      paktCode: null,
      paktName: null,
      message: raw,
    };
  }
  return {
    code: "FRONTEND_ERROR",
    paktCode: null,
    paktName: null,
    message: "操作失败，请重试。",
  };
}

function normalizeReport(raw: unknown): ExtractReport {
  if (typeof raw !== "object" || raw === null) {
    return { extracted: [], warnings: [] };
  }
  const candidate = raw as Partial<ExtractReport>;
  const extracted: ExtractedEntry[] = Array.isArray(candidate.extracted)
    ? candidate.extracted.map((entry) => ({
        path: String(entry?.path ?? ""),
        kind: String(entry?.kind ?? ""),
        bytes: typeof entry?.bytes === "number" ? entry.bytes : 0,
      }))
    : [];
  const warnings: ExtractWarning[] = Array.isArray(candidate.warnings)
    ? candidate.warnings.map((warning) => ({
        path: String(warning?.path ?? ""),
        kind: String(warning?.kind ?? ""),
        message: String(warning?.message ?? ""),
      }))
    : [];
  return { extracted, warnings };
}

function normalizeExtractFailure(raw: unknown): ExtractFailure {
  if (typeof raw === "object" && raw !== null) {
    const candidate = raw as { error?: unknown; report?: unknown };
    if ("error" in candidate && "report" in candidate) {
      return {
        error: normalizeError(candidate.error),
        report: normalizeReport(candidate.report),
      };
    }
  }
  return {
    error: normalizeError(raw),
    report: { extracted: [], warnings: [] },
  };
}

function errorTitle(error: BridgeError): string {
  if (error.paktName === "E_UNLOCK_FAILED") {
    return "解锁失败：口令不正确，或该归档需要口令";
  }
  switch (error.code) {
    case "IO_ERROR":
      return "文件读写失败";
    case "INVALID_SELECTION":
      return "不是可读取的归档文件";
    case "SELECTION_NOT_FOUND":
      return "文件选择已失效";
    case "INVALID_DESTINATION":
      return "目标位置不可用";
    case "INVALID_REQUEST":
      return "请求无效";
    case "PASSWORD_REQUIRED":
      return "需要归档口令";
    case "CANCELLED":
      return "操作已取消";
    case "PAKT_ERROR":
      return "PAKT 引擎拒绝该归档";
    case "INTERNAL_ERROR":
      return "内部状态异常";
    default:
      return "操作失败";
  }
}

function errorCodeText(error: BridgeError): string {
  const parts = [error.code];
  if (error.paktCode !== null) {
    parts.push(`0x${error.paktCode.toString(16).padStart(2, "0").toUpperCase()}`);
  }
  if (error.paktName) {
    parts.push(error.paktName);
  }
  return parts.join(" · ");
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
  let unitIndex = -1;
  while (value >= 1024 && unitIndex < units.length - 1) {
    value /= 1024;
    unitIndex += 1;
  }
  return `${value.toFixed(value >= 100 ? 0 : value >= 10 ? 1 : 2)} ${units[unitIndex]}`;
}

function formatDuration(totalSeconds: number, roundUp = false): string {
  if (!Number.isFinite(totalSeconds) || totalSeconds < 0) {
    return "—";
  }
  const seconds = roundUp ? Math.ceil(totalSeconds) : Math.floor(totalSeconds);
  const hours = Math.floor(seconds / 3600);
  const minutes = Math.floor((seconds % 3600) / 60);
  const remainder = seconds % 60;
  if (hours > 0) {
    return `${hours}:${String(minutes).padStart(2, "0")}:${String(remainder).padStart(2, "0")}`;
  }
  return `${String(minutes).padStart(2, "0")}:${String(remainder).padStart(2, "0")}`;
}

function formatProgressRate(ratePerSecond: number, unit: "bytes" | "bricks"): string {
  if (!Number.isFinite(ratePerSecond) || ratePerSecond <= 0) {
    return "—";
  }
  if (unit === "bricks") {
    const digits = ratePerSecond >= 10 ? 1 : 2;
    return `${ratePerSecond.toFixed(digits)} 砖/s`;
  }
  return `${formatBytes(Math.round(ratePerSecond))}/s`;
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

function kindLabel(kind: string): string {
  switch (kind) {
    case "file":
      return "文件";
    case "directory":
      return "目录";
    default:
      return "其他";
  }
}

function policyLabel(policy: number, fallback: string): string {
  if (policy === 1) {
    return "portable（严格路径）";
  }
  if (policy === 0) {
    return "loose（宽松路径）";
  }
  return fallback || `unknown (${policy})`;
}

function phaseLabel(phase: string | null): string {
  switch (phase) {
    case null:
      return "准备中";
    case "verify":
      return "整档校验";
    case "streamFile":
      return "读取成员";
    case "extract":
      return "提取成员";
    case "pack":
      return "打包";
    case "sign":
      return "签名";
    case "repair":
      return "修复";
    case "rekey":
      return "换口令";
    default:
      return phase;
  }
}

function createElement<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  className?: string,
  text?: string,
): HTMLElementTagNameMap[K] {
  const element = document.createElement(tag);
  if (className) {
    element.className = className;
  }
  if (text !== undefined) {
    element.textContent = text;
  }
  return element;
}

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
  const valueElement = root.querySelector<HTMLElement>(".state-value");
  const noteElement = root.querySelector<HTMLElement>(".state-note");
  if (valueElement) {
    valueElement.textContent = value;
  }
  if (noteElement) {
    noteElement.textContent = note;
  }
}

function clearPassword(): void {
  elements.passwordInput.value = "";
}

function activeHeader(): ArchiveHeader | null {
  return state.opened?.header ?? state.probe?.header ?? null;
}

function setError(error: BridgeError | null): void {
  state.error = error;
}

function resetExtractState(): void {
  state.destination = null;
  state.selectedPaths = new Set<string>();
  state.extract = null;
  state.extractFailure = null;
  state.lastExtractAttempt = null;
  state.pendingExtract = null;
}

function resetOperationState(): void {
  state.operation = null;
  state.cancelRequested = false;
  state.pendingExtract = null;
}

function renderCapabilities(): void {
  const capabilities = state.capabilities;
  if (!capabilities) {
    elements.capabilityList.replaceChildren(createElement("div", "muted", "桥接能力不可用。"));
    elements.capabilityNote.textContent = "";
    return;
  }
  elements.apiVersion.textContent = `${capabilities.apiVersion} · ${capabilities.phase}`;
  const fragment = document.createDocumentFragment();
  for (const format of capabilities.formats) {
    const row = createElement("div", "capability-row");
    const name = createElement("div", "capability-name", format.label);
    const tags = createElement("div", "capability-tags");
    tags.append(
      createElement("span", `tag ${format.read ? "tag-on" : "tag-off"}`, format.read ? "读取" : "读取关闭"),
      createElement("span", `tag ${format.list ? "tag-on" : "tag-off"}`, format.list ? "列表" : "列表关闭"),
      createElement("span", `tag ${format.verify ? "tag-on" : "tag-off"}`, format.verify ? "整档校验" : "校验关闭"),
      createElement(
        "span",
        `tag ${format.extractMember ? "tag-on" : "tag-off"}`,
        format.extractMember ? "提取" : "提取关闭",
      ),
      createElement("span", `tag ${format.write ? "tag-on" : "tag-off"}`, format.write ? "打包" : "打包关闭"),
    );
    row.append(name, tags);
    fragment.append(row);
  }
  elements.capabilityList.replaceChildren(fragment);
  elements.capabilityNote.textContent = `${capabilities.formats[0]?.notes ?? ""}${capabilities.notes.length ? ` · ${capabilities.notes[0]}` : ""}`;
}

function renderFlags(header: ArchiveHeader): void {
  const flags: HTMLSpanElement[] = [];
  flags.push(
    createElement("span", `chip ${header.plaintext ? "chip-plain" : "chip-locked"}`, header.plaintext ? "未加密" : "口令加密"),
  );
  if (header.signed) {
    flags.push(createElement("span", "chip", "含签名块"));
  }
  if (header.fec) {
    flags.push(createElement("span", "chip", "含 FEC"));
  }
  if (header.usedMirror) {
    flags.push(createElement("span", "chip", "读取镜像超块"));
  }
  elements.archiveFlags.replaceChildren(...flags);
}

function renderHeaderMeta(header: ArchiveHeader): void {
  const policyInfo = state.opened
    ? policyLabel(state.opened.namePolicy, state.opened.namePolicyLabel)
    : state.probe
      ? "仅元数据（未认证）"
      : "—";
  const rows: Array<[string, string]> = [
    ["格式", `${header.format} v${header.formatVersion}`],
    ["密码套件", `#${header.suiteId} · ${header.suiteName}`],
    ["结构策略", policyInfo],
    ["世代 / 砖数", `${header.generation} / ${header.totalBricks} 块`],
    ["密钥槽 / 标志", `${header.keySlotCount} 个 / 0x${header.flagsRaw.toString(16).padStart(2, "0")}`],
    ["解码内存上限", `${header.maxDecoderMemKib} KiB`],
    ["最大帧", formatBytes(header.maxFrameRaw)],
    ["超块来源", header.usedMirror ? "镜像副本" : "主超块"],
  ];
  const fragment = document.createDocumentFragment();
  for (const [key, value] of rows) {
    fragment.append(createElement("dt", undefined, key), createElement("dd", undefined, value));
  }
  elements.headerMeta.replaceChildren(fragment);
}

function renderSelection(): void {
  const selection = state.selection;
  const header = activeHeader();
  if (!selection) {
    elements.selectionStatus.textContent = "未选择";
    elements.selectionStatus.className = "status-tag";
    elements.selectionEmpty.classList.remove("hidden");
    elements.selectionContent.classList.add("hidden");
    return;
  }

  elements.selectionEmpty.classList.add("hidden");
  elements.selectionContent.classList.remove("hidden");
  elements.fileName.textContent = selection.displayName;
  elements.fileSize.textContent = `${formatBytes(selection.sizeBytes)} · 选择 ID ${selection.selectionId}`;

  if (state.busy === "probing") {
    elements.selectionStatus.textContent = "探测中";
    elements.selectionStatus.className = "status-tag warn";
  } else if (state.busy === "opening") {
    elements.selectionStatus.textContent = "解锁中";
    elements.selectionStatus.className = "status-tag warn";
  } else if (state.busy === "verifying") {
    elements.selectionStatus.textContent = "校验中";
    elements.selectionStatus.className = "status-tag warn";
  } else if (state.busy === "pickingDestination") {
    elements.selectionStatus.textContent = "选择目标中";
    elements.selectionStatus.className = "status-tag warn";
  } else if (state.busy === "extracting") {
    elements.selectionStatus.textContent = "提取中";
    elements.selectionStatus.className = "status-tag warn";
  } else if (state.opened) {
    elements.selectionStatus.textContent = "已打开";
    elements.selectionStatus.className = "status-tag ok";
  } else if (state.probe?.requiresPassword) {
    elements.selectionStatus.textContent = "需要口令";
    elements.selectionStatus.className = "status-tag warn";
  } else {
    elements.selectionStatus.textContent = "读取中";
    elements.selectionStatus.className = "status-tag";
  }

  if (header) {
    renderFlags(header);
    renderHeaderMeta(header);
  } else {
    elements.archiveFlags.replaceChildren();
    elements.headerMeta.replaceChildren();
  }

  const isEncrypted = Boolean(state.probe?.requiresPassword || (state.opened && !state.opened.header.plaintext));
  elements.passwordBlock.classList.toggle("hidden", !isEncrypted);
  elements.unlockBtn.textContent = state.opened ? "按新口令重新解锁" : "解锁并读取目录";
  elements.unlockBtn.disabled = state.busy !== null;

  const canVerify = state.opened !== null && state.busy === null;
  elements.verifyBtn.disabled = !canVerify;
  elements.verifyBtn.textContent =
    state.busy === "verifying" ? "校验中…" : state.verify ? "重新完整校验" : "整档校验";
  elements.closeBtn.disabled = state.busy !== null;
}

function renderStates(): void {
  const selection = state.selection;
  const probe = state.probe;
  const opened = state.opened;
  const verify = state.verify;
  const verifyError = state.verifyError;
  const extract = state.extract;
  const extractFailure = state.extractFailure;
  const error = state.error;

  if (!selection) {
    setStateItem(elements.stateStructure, "idle", "未选择", "选择 .pakt 后读取未认证超块，再尝试解锁目录。");
  } else if (opened) {
    setStateItem(
      elements.stateStructure,
      "ok",
      "结构通过（可打开）",
      `name_policy=${opened.namePolicy}（${policyLabel(opened.namePolicy, opened.namePolicyLabel)}）。仅表示超块、目录、清单与跨表结构通过，不代表整档完整。`,
    );
  } else if (error && error.paktName === "E_UNLOCK_FAILED") {
    setStateItem(
      elements.stateStructure,
      "warn",
      "未解锁（元数据可读）",
      "超块字段已读取但未认证；口令不正确或未提供口令，目录与清单尚未校验。",
    );
  } else if (error && !probe) {
    setStateItem(elements.stateStructure, "bad", "元数据读取失败", "未通过超块解析；未解锁任何归档内容。");
  } else if (error) {
    setStateItem(elements.stateStructure, "bad", "打开失败", "解锁或结构校验未通过；不会展示未验证的成员列表。");
  } else if (probe) {
    if (probe.requiresPassword) {
      setStateItem(
        elements.stateStructure,
        "warn",
        "元数据可读（未认证）",
        "仅解析尾部超块；输入口令解锁后才校验目录、清单与跨表结构。",
      );
    } else {
      setStateItem(
        elements.stateStructure,
        "idle",
        "元数据可读（未认证）",
        "未加密归档；正在读取目录结构。",
      );
    }
  } else {
    setStateItem(elements.stateStructure, "idle", "探测中", "正在读取尾部超块字段。");
  }

  if (state.busy === "pickingDestination") {
    setStateItem(
      elements.stateMember,
      "idle",
      "等待选择目标文件夹",
      "系统文件夹选择器由 Rust 后端打开；前端不会接触真实路径。",
    );
  } else if (state.busy === "extracting") {
    const pending = state.pendingExtract;
    const label =
      pending?.mode === "selected"
        ? `正在提取所选 ${pending.memberCount} 个文件…`
        : "正在全部提取…";
    setStateItem(
      elements.stateMember,
      "warn",
      "读取并提取中…",
      `${label}；进度与取消见上方进度面板。全部提取会先完成整档校验，所选提取只验证所选普通文件。`,
    );
  } else if (extract) {
    const count = extract.report.extracted.length;
    if (extract.mode === "full") {
      setStateItem(
        elements.stateMember,
        "ok",
        `全部提取完成（${count} 项）`,
        "全部提取在写入前先完成整档校验；不会覆盖已有成员。签名信任仍未判定。",
      );
    } else {
      setStateItem(
        elements.stateMember,
        "ok",
        `所选成员已提取（${count} 项）`,
        "仅验证并读取所选普通文件的砖 AEAD、大小与内容哈希；未执行整档校验。",
      );
    }
  } else if (extractFailure) {
    const count = extractFailure.report.extracted.length;
    if (extractFailure.error.code === "CANCELLED") {
      setStateItem(
        elements.stateMember,
        "warn",
        count > 0 ? `已取消（保留 ${count} 项）` : "已取消",
        count > 0
          ? "取消前已解压的文件会保留在目标文件夹中；未写完的临时文件已清理。"
          : "没有文件完成写入；未写完的临时文件已清理。",
      );
    } else {
      setStateItem(
        elements.stateMember,
        "bad",
        count > 0 ? `提取失败（已写入 ${count} 项）` : "提取失败",
        `${errorTitle(extractFailure.error)}（${errorCodeText(extractFailure.error)}）；未覆盖已有成员，失败前已提交的成员保留在目标文件夹。`,
      );
    }
  } else if (opened) {
    setStateItem(
      elements.stateMember,
      "idle",
      "未执行",
      "列表打开不等于成员读取；提取所选普通文件或全部提取后更新此项（所选提取只验证所选成员）。",
    );
  } else {
    setStateItem(elements.stateMember, "idle", "未执行", "先解锁并打开归档，再选择成员或全部提取。");
  }

  if (state.busy === "verifying") {
    setStateItem(elements.stateVerify, "warn", "校验中…", "单线程顺序校验全部数据砖 AEAD、Merkle 根、FEC parity_mac、sb_mac 与签名块。");
  } else if (state.busy === "extracting" && state.pendingExtract?.mode === "full") {
    setStateItem(
      elements.stateVerify,
      "warn",
      "全部提取中（含前置整档校验）",
      "全部提取会在写入前先完成整档校验；进度见进度面板，完成前不显示“通过”。",
    );
  } else if (verify) {
    setStateItem(
      elements.stateVerify,
      "ok",
      "整档验证通过",
      `已校验 ${verify.entriesVerified} 个成员，Merkle 根已重算；未校验外部期望根（external_root_checked=false）。`,
    );
  } else if (verifyError?.code === "CANCELLED") {
    setStateItem(
      elements.stateVerify,
      "idle",
      "已取消",
      "取消请求在砖边界生效；没有产生“整档验证通过”的结论。",
    );
  } else if (verifyError) {
    setStateItem(
      elements.stateVerify,
      "bad",
      "整档校验失败",
      `${errorTitle(verifyError)}（${errorCodeText(verifyError)}）；不会把失败或部分校验显示为通过。`,
    );
  } else if (extract?.mode === "full") {
    setStateItem(
      elements.stateVerify,
      "ok",
      "整档验证通过（提取前置）",
      "全部提取在写入前完成整档校验（含 Merkle 根）；未展示独立签名指纹。",
    );
  } else if (opened) {
    setStateItem(
      elements.stateVerify,
      "idle",
      "未执行",
      "点击“整档校验”验证全部砖 AEAD、Merkle 根、FEC parity_mac、sb_mac 与签名块。",
    );
  } else {
    setStateItem(elements.stateVerify, "idle", "未执行", "先解锁并打开归档，再执行整档校验。");
  }

  if (verify?.signatureFingerprintHex) {
    setStateItem(
      elements.stateSignature,
      "warn",
      "签名有效 · 信任未判定",
      `签名块验证通过，密钥指纹 ${verify.signatureFingerprintHex.slice(0, 16)}…；当前未配置可信公钥来源，无法确认发布者身份。`,
    );
  } else if (verify) {
    setStateItem(elements.stateSignature, "idle", "无签名块", "归档没有附带签名块。");
  } else if (extract?.mode === "full" && (opened?.header.signed || probe?.header.signed)) {
    setStateItem(
      elements.stateSignature,
      "warn",
      "存在签名 · 信任未判定",
      "全部提取已随前置校验验证签名；当前未确认签名来源是否可信。",
    );
  } else if (opened?.header.signed || probe?.header.signed) {
    setStateItem(
      elements.stateSignature,
      "warn",
      "存在签名 · 尚未整档校验",
      "归档包含签名块，需完成整档校验后才能确认签名是否有效。",
    );
  } else {
    setStateItem(elements.stateSignature, "idle", "未发现签名", "签名是否有效与发布者身份分开判断。");
  }
}

function renderExtractionControls(): void {
  const opened = state.opened;
  elements.extractBar.classList.toggle("hidden", !opened);
  if (!opened) {
    return;
  }
  const filePaths = opened.entries.filter((entry) => entry.kindCode === 1).map((entry) => entry.path);
  const filePathSet = new Set(filePaths);
  for (const selected of Array.from(state.selectedPaths)) {
    if (!filePathSet.has(selected)) {
      state.selectedPaths.delete(selected);
    }
  }
  const selectedCount = state.selectedPaths.size;
  const busy = state.busy !== null;
  elements.selectionCount.textContent = `已选 ${selectedCount} / ${filePaths.length} 个文件`;
  elements.selectAllBtn.disabled = busy || filePaths.length === 0 || selectedCount === filePaths.length;
  elements.clearSelectionBtn.disabled = busy || selectedCount === 0;
  elements.extractAllBtn.disabled = busy;
  elements.extractSelectedBtn.disabled = busy || selectedCount === 0;
  elements.extractAllBtn.textContent =
    state.busy === "extracting" && state.pendingExtract?.mode === "full" ? "全部提取中…" : "全部提取…";
  elements.extractSelectedBtn.textContent =
    state.busy === "extracting" && state.pendingExtract?.mode === "selected"
      ? "提取所选中…"
      : `提取所选 (${selectedCount})…`;
  elements.destinationLabel.textContent = state.destination
    ? `上次目标：${state.destination.displayName}（每次提取重新选择）`
    : "目标：每次提取时选择文件夹";
}

function renderTable(): void {
  const selection = state.selection;
  const opened = state.opened;

  elements.archiveTitle.textContent = selection?.displayName ?? "尚未打开归档";
  elements.searchInput.disabled = !opened || state.busy !== null;

  if (!opened) {
    elements.archiveView.classList.add("hidden");
    elements.verifyResult.classList.add("hidden");
    elements.extractBar.classList.add("hidden");
    elements.entryCount.textContent = "0 项";
    elements.loadingState.classList.toggle("hidden", state.busy === null);

    if (state.busy === "picking") {
      elements.emptyState.classList.add("hidden");
      elements.loadingState.classList.remove("hidden");
      elements.loadingTitle.textContent = "等待选择文件…";
      elements.loadingNote.textContent = "系统文件选择器由 Rust 后端打开；前端不会接触任意文件路径。";
    } else if (state.busy === "probing") {
      elements.emptyState.classList.add("hidden");
      elements.loadingState.classList.remove("hidden");
      elements.loadingTitle.textContent = "读取未认证元数据…";
      elements.loadingNote.textContent = "仅解析尾部超块；尚未解锁或校验整档。";
    } else if (state.busy === "opening") {
      elements.emptyState.classList.add("hidden");
      elements.loadingState.classList.remove("hidden");
      elements.loadingTitle.textContent = "解锁并读取目录…";
      elements.loadingNote.textContent = state.probe?.requiresPassword
        ? "正在用口令解锁密钥槽并校验目录、清单与跨表规则。"
        : "正在校验目录、清单与跨表规则；不进行整档数据砖校验。";
    } else {
      elements.loadingState.classList.add("hidden");
      elements.emptyState.classList.remove("hidden");
      if (selection && state.probe?.requiresPassword) {
        elements.emptyState.querySelector("h2")!.textContent = "该归档已加密，请先输入口令";
        elements.emptyState.querySelector("p")!.textContent =
          "在左侧“当前归档”输入口令后点击“解锁并读取目录”。口令仅保留在当前页面内存，不写入磁盘或日志。";
      } else if (selection && state.probe) {
        elements.emptyState.querySelector("h2")!.textContent = "等待解锁归档";
        elements.emptyState.querySelector("p")!.textContent = "归档元数据可读；请查看左侧状态并重试。";
      } else if (selection) {
        elements.emptyState.querySelector("h2")!.textContent = "等待读取归档";
        elements.emptyState.querySelector("p")!.textContent = "文件已选择，但尚未取得成员列表。可查看左侧错误或重新选择文件。";
      } else {
        elements.emptyState.querySelector("h2")!.textContent = "选择一个 .pakt 归档开始";
        elements.emptyState.querySelector("p")!.textContent =
          "浏览、校验和解压 .pakt 归档，也可以新建压缩包。目前仅支持 .pakt 格式。";
      }
    }
    return;
  }

  elements.emptyState.classList.add("hidden");
  elements.loadingState.classList.add("hidden");
  elements.archiveView.classList.remove("hidden");

  const entries = opened.entries;
  const query = state.search.trim().toLowerCase();
  const filtered = query === "" ? entries : entries.filter((entry) => entry.path.toLowerCase().includes(query));
  elements.entryCount.textContent = query === "" ? `${entries.length} 项` : `${filtered.length} / ${entries.length} 项`;

  const rows = document.createDocumentFragment();
  if (filtered.length === 0) {
    const row = createElement("tr", "empty-filter-row");
    const cell = createElement("td", undefined, query === "" ? "归档中没有成员。" : "没有匹配筛选条件的成员。");
    cell.colSpan = 7;
    row.append(cell);
    rows.append(row);
  } else {
    for (const entry of filtered) {
      const row = document.createElement("tr");
      row.dataset.index = String(entry.index);

      const selectCell = createElement("td", "select-cell");
      const checkbox = document.createElement("input");
      checkbox.type = "checkbox";
      checkbox.checked = state.selectedPaths.has(entry.path);
      checkbox.disabled = entry.kindCode !== 1 || state.busy !== null;
      checkbox.setAttribute("aria-label", `选择 ${entry.path}`);
      if (entry.kindCode !== 1) {
        checkbox.title = "目录仅随全部提取处理";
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

      const pathCell = createElement("td", "path-cell", entry.path);
      pathCell.title = entry.path;

      const kindCell = document.createElement("td");
      kindCell.append(createElement("span", `kind-badge ${entry.kind}`, kindLabel(entry.kind)));

      const sizeCell = createElement("td", "num-cell", formatBytes(entry.size));
      const modeCell = createElement("td", "mono", entry.mode);
      const timeCell = createElement("td", undefined, formatMtime(entry.mtimeUnixMs));
      const hashCell = createElement(
        "td",
        entry.hasContentHash ? undefined : "muted-cell",
        entry.hasContentHash ? "有" : "无",
      );
      row.append(selectCell, pathCell, kindCell, sizeCell, modeCell, timeCell, hashCell);
      rows.append(row);
    }
  }
  elements.entryRows.replaceChildren(rows);
  elements.tableSummary.textContent = `策略 ${policyLabel(opened.namePolicy, opened.namePolicyLabel)} · 共 ${entries.length} 个成员 · 大小为清单声明值，读取/提取前不视为已逐成员验证`;
  elements.operationId.textContent = `operation ${opened.operationId}`;
}

type ProgressPlotPoint = {
  percent: number;
  top: number;
};

type ProgressPlotState = {
  operationId: string | null;
  phase: string | null;
  percent: number;
  units: number;
  sampledAt: number;
  speed: number;
  peak: number;
  points: ProgressPlotPoint[];
};

const PROGRESS_PLOT_MAX_POINTS = 96;
let progressTrackWidth = 0;
let progressTrackHeight = 38;
let progressTrackObserved = false;
let progressSessionStartedAt = 0;
let progressSessionOperationId: string | null = null;
const progressPlot: ProgressPlotState = {
  operationId: null,
  phase: null,
  percent: 0,
  units: 0,
  sampledAt: 0,
  speed: 0,
  peak: 0,
  points: [],
};

function resetProgressPlot(operationId: string | null, phase: string | null): void {
  progressPlot.operationId = operationId;
  progressPlot.phase = phase;
  progressPlot.percent = 0;
  progressPlot.units = 0;
  progressPlot.sampledAt = performance.now();
  progressPlot.speed = 0;
  progressPlot.peak = 0;
  progressPlot.points = [{ percent: 0, top: 54 }];
}

function updateProgressPlot(
  operationId: string,
  phase: string | null,
  percent: number,
  units: number,
): void {
  const now = performance.now();
  const operationChanged = progressPlot.operationId !== operationId;
  const phaseChanged = progressPlot.phase !== phase;
  const rewound = percent + 0.05 < progressPlot.percent;
  if (operationChanged || phaseChanged || rewound) {
    resetProgressPlot(operationId, phase);
  }

  const dt = Math.max((now - progressPlot.sampledAt) / 1000, 0.12);
  const delta = Math.max(units - progressPlot.units, 0);
  progressPlot.sampledAt = now;
  progressPlot.units = units;

  if (delta > 0) {
    const instant = delta / dt;
    progressPlot.speed =
      progressPlot.speed > 0 ? progressPlot.speed * 0.58 + instant * 0.42 : instant;
    progressPlot.peak = Math.max(progressPlot.speed, progressPlot.peak * 0.985);
  } else {
    progressPlot.speed *= 0.82;
    progressPlot.peak *= 0.99;
  }

  progressPlot.percent = Math.max(progressPlot.percent, percent);
  const normalized =
    progressPlot.peak > 0 ? Math.min(1, Math.max(0, progressPlot.speed / progressPlot.peak)) : 0;
  const rawTop = 60 - normalized * 50;
  const last = progressPlot.points[progressPlot.points.length - 1];
  if (percent <= last.percent + 0.08) {
    last.top = last.top * 0.6 + rawTop * 0.4;
  } else {
    progressPlot.points.push({ percent, top: last.top * 0.18 + rawTop * 0.82 });
  }

  while (progressPlot.points.length > PROGRESS_PLOT_MAX_POINTS) {
    const downsampled: ProgressPlotPoint[] = [];
    for (let index = 0; index < progressPlot.points.length; index += 2) {
      downsampled.push(progressPlot.points[index]);
    }
    const end = progressPlot.points[progressPlot.points.length - 1];
    if (downsampled[downsampled.length - 1] !== end) {
      downsampled.push(end);
    }
    progressPlot.points = downsampled;
  }
}

function measureProgressTrack(): void {
  const rect = elements.progressTrack.getBoundingClientRect();
  if (rect.width > 0) progressTrackWidth = rect.width;
  if (rect.height > 0) progressTrackHeight = rect.height;
}

function ensureProgressTrackObserver(): void {
  if (progressTrackObserved) return;
  progressTrackObserved = true;
  measureProgressTrack();
  if (typeof ResizeObserver !== "undefined") {
    new ResizeObserver(measureProgressTrack).observe(elements.progressTrack);
  }
}

function drawProgressPlot(): void {
  const points = progressPlot.points;
  if (points.length === 0) {
    elements.progressLine.setAttribute("d", "");
    elements.progressArea.setAttribute("d", "");
    return;
  }
  ensureProgressTrackObserver();
  const segments = points.map((point) => `${point.percent.toFixed(2)} ${point.top.toFixed(2)}`);
  const linePath = `M ${segments[0]} ${segments
    .slice(1)
    .map((segment) => `L ${segment}`)
    .join(" ")}`.trim();
  const last = points[points.length - 1];
  const areaPath = `M 0 100 L ${segments.join(" L ")} L ${last.percent.toFixed(2)} 100 Z`;
  const edgeX = (progressTrackWidth * Math.min(100, Math.max(0, last.percent))) / 100;
  const edgeY = (progressTrackHeight * Math.min(92, Math.max(8, last.top))) / 100;
  elements.progressLine.setAttribute("d", linePath);
  elements.progressArea.setAttribute("d", areaPath);
  elements.progressEdge.style.transform = `translate3d(${edgeX.toFixed(2)}px, ${edgeY.toFixed(2)}px, 0)`;
}

function renderProgressStats(
  operation: OperationState | null,
  phase: string | null,
  units: number,
  percent: number | null,
  startedAt: number,
): string {
  const elapsedSeconds =
    startedAt > 0 ? Math.max(0, (performance.now() - startedAt) / 1000) : 0;
  const elapsedText = formatDuration(elapsedSeconds);
  const rateUnit: "bytes" | "bricks" = phase === "verify" ? "bricks" : "bytes";
  const totalUnits =
    operation && phase !== null
      ? phase === "verify"
        ? operation.totalBricks
        : operation.totalBytes
      : null;
  const plotMatches =
    operation !== null &&
    phase !== null &&
    progressPlot.operationId === operation.operationId &&
    progressPlot.phase === phase;
  let rateText = "—";
  let etaText = "—";
  if (plotMatches && progressPlot.speed > 0) {
    rateText = formatProgressRate(progressPlot.speed, rateUnit);
  }
  if (plotMatches && percent !== null && totalUnits !== null) {
    const remaining = Math.max(0, totalUnits - units);
    if (remaining === 0) {
      etaText = "00:00";
    } else if (progressPlot.speed > 0) {
      etaText = formatDuration(remaining / progressPlot.speed, true);
    }
  }
  elements.progressStats.hidden = false;
  elements.progressRate.textContent = rateText;
  elements.progressElapsed.textContent = elapsedText;
  elements.progressEta.textContent = etaText;
  return `速率 ${rateText}，已耗时 ${elapsedText}，预计剩余 ${etaText}`;
}

function renderProgress(): void {
  const active =
    state.busy === "verifying" || state.busy === "extracting" || state.busy === "packing";
  elements.progressPanel.classList.toggle("hidden", !active);
  if (!active) {
    resetProgressPlot(null, null);
    progressSessionStartedAt = 0;
    progressSessionOperationId = null;
    elements.progressStats.hidden = true;
    elements.progressRate.textContent = "—";
    elements.progressElapsed.textContent = "—";
    elements.progressEta.textContent = "—";
    elements.progressTrack.classList.remove("indeterminate");
    elements.progressTrack.removeAttribute("aria-valuenow");
    elements.progressTrack.removeAttribute("aria-valuetext");
    elements.progressTrack.dataset.percent = "";
    elements.progressPercent.textContent = "—";
    elements.progressLine.setAttribute("d", "");
    elements.progressArea.setAttribute("d", "");
    return;
  }

  const expectedKind: OperationKind =
    state.busy === "verifying" ? "verify" : state.busy === "packing" ? "pack" : "extract";
  const operation =
    state.operation && state.operation.kind === expectedKind ? state.operation : null;
  const pending = state.pendingExtract;

  const sessionOperationId = operation?.operationId ?? null;
  if (progressSessionStartedAt === 0) {
    progressSessionStartedAt = performance.now();
    progressSessionOperationId = sessionOperationId;
  } else if (
    sessionOperationId !== null &&
    progressSessionOperationId !== null &&
    sessionOperationId !== progressSessionOperationId
  ) {
    progressSessionStartedAt = performance.now();
    progressSessionOperationId = sessionOperationId;
  } else if (sessionOperationId !== null && progressSessionOperationId === null) {
    progressSessionOperationId = sessionOperationId;
  }

  let title = "正在整档校验";
  if (expectedKind === "extract") {
    title =
      pending?.mode === "selected"
        ? `正在提取所选 ${pending.memberCount} 个文件`
        : "正在全部提取";
  } else if (expectedKind === "pack") {
    title = "正在新建压缩包";
  }
  const phase = operation?.phase ?? null;
  let detail = "准备中…";
  let percent: number | null = null;
  let units = 0;

  if (operation) {
    if (phase === "verify") {
      units = operation.completedBricks;
      if (operation.totalBricks !== null && operation.totalBricks > 0) {
        percent = Math.min(100, (operation.completedBricks / operation.totalBricks) * 100);
        detail = `${operation.completedBricks} / ${operation.totalBricks} 砖`;
      } else {
        detail = `${operation.completedBricks} 砖`;
      }
    } else if (phase === "streamFile" || phase === "extract" || phase === "pack") {
      units = operation.processedBytes;
      if (operation.totalBytes !== null && operation.totalBytes > 0) {
        percent = Math.min(100, (operation.processedBytes / operation.totalBytes) * 100);
        detail = `${formatBytes(operation.processedBytes)} / ${formatBytes(operation.totalBytes)}`;
      } else if (operation.totalBytes === 0) {
        percent = 100;
        detail = "0 B（空文件/目录）";
      } else {
        detail = formatBytes(operation.processedBytes);
      }
    } else if (phase === null) {
      detail = "准备中…";
    } else {
      detail = formatBytes(operation.processedBytes);
    }
  }

  elements.progressTitle.textContent = phase ? `${title} · ${phaseLabel(phase)}` : title;
  elements.progressDetail.textContent = detail;
  elements.progressPercent.textContent = percent === null ? "—" : `${Math.round(percent)}%`;
  elements.progressTrack.classList.toggle("indeterminate", percent === null);
  elements.progressTrack.dataset.percent = percent === null ? "" : percent.toFixed(1);
  if (percent === null) {
    elements.progressTrack.removeAttribute("aria-valuenow");
    elements.progressTrack.setAttribute("aria-valuetext", detail);
    resetProgressPlot(operation?.operationId ?? null, null);
    elements.progressLine.setAttribute("d", "");
    elements.progressArea.setAttribute("d", "");
    renderProgressStats(null, null, 0, null, progressSessionStartedAt);
  } else if (operation) {
    elements.progressTrack.setAttribute("aria-valuenow", String(Math.round(percent)));
    updateProgressPlot(operation.operationId, phase, percent, units);
    drawProgressPlot();
    const statsText = renderProgressStats(
      operation,
      phase,
      units,
      percent,
      progressSessionStartedAt,
    );
    elements.progressTrack.setAttribute(
      "aria-valuetext",
      `${Math.round(percent)}%，${detail}，${statsText}`,
    );
  } else {
    renderProgressStats(null, phase, 0, null, progressSessionStartedAt);
  }
  const operationPrefix = operation ? `任务 ${operation.operationId} · ` : "";
  elements.progressNote.textContent =
    expectedKind === "pack"
      ? `${operationPrefix}点击取消后，当前文件或当前数据块处理完即停止；取消或失败不会留下未完成的压缩包，也不会改动原始文件。`
      : `${operationPrefix}点击取消后，当前文件或当前数据块处理完即停止；已解压的文件会保留，未写完的临时文件会被清理。`;
  elements.cancelOperationBtn.disabled = !operation || state.cancelRequested;
  elements.cancelOperationBtn.textContent = state.cancelRequested ? "正在取消…" : "取消";
}

function storageClassLabelText(value: string, autoDetected: boolean): string {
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
              ? "网络存储 / 网盘"
              : "未识别介质";
  return autoDetected ? `${base}（自动探测）` : base;
}

function executionRouteLabelText(route: string): string {
  switch (route) {
    case "sequential":
      return "顺序执行（单线程）";
    case "frame-parallel":
      return "数据帧并行编码";
    case "store-seal-parallel":
      return "STORE 封砖并行";
    case "read-brick-parallel":
      return "读侧按砖并行解码";
    case "read-frame-parallel":
      return "读侧帧并行解码";
    default:
      return route;
  }
}

function executionReasonLabelText(code: string): string {
  switch (code) {
    case "enabled":
      return "满足并发调度条件";
    case "policy":
      return "按单线程策略执行";
    case "power-thermal":
      return "省电或温控策略限制";
    case "cpu":
      return "CPU 核心数限制";
    case "memory":
      return "可用内存预算限制";
    case "workload-size":
      return "数据量较小（未达 8 MiB 并发门槛），顺序更划算";
    case "single-task":
      return "单任务工作量不足，保持顺序执行";
    case "store-pack":
      return "当前存储介质不适合 STORE 并发打包";
    case "storage":
      return "存储介质并发策略限制";
    default:
      return code;
  }
}

function pushExecutionRows(
  rows: Array<[string, string, string?]>,
  exec: ExecutionSummaryInfo | null | undefined,
): void {
  if (!exec) {
    return;
  }
  rows.push(["存储介质", storageClassLabelText(exec.storageClass, exec.storageAutoDetected)]);
  const routeText = executionRouteLabelText(exec.plannedRoute);
  rows.push(["执行路线", exec.reasonCode === "enabled" ? routeText : `${routeText}（${executionReasonLabelText(exec.reasonCode)}）`]);
  if (exec.actual) {
    rows.push(["并发与槽位", `${exec.threads} 线程 · 规划 ${exec.plannedSlots} 槽 · 峰值在飞 ${exec.actual.peakInFlightSlots} 槽`]);
    const reservedKib = exec.actual.peakReservedKib;
    const plannedPeakKib = exec.actual.plannedPeakReservedKib;
    rows.push([
      "调度记账峰值",
      `${formatBytes(reservedKib * 1024)} / 规划上限 ${formatBytes(plannedPeakKib * 1024)}${exec.actual.withinPlannedPeak ? "（未超预算）" : "（超预算）"}`,
    ]);
  } else {
    rows.push(["并发与槽位", `${exec.threads} 线程 · 规划 ${exec.plannedSlots} 槽`]);
    rows.push(["单任务记账", `${formatBytes(exec.taskReserveKib * 1024)} · 窗口预算 ${formatBytes(exec.windowBudgetKib * 1024)}`]);
  }
}

function executionBoundaryNote(
  exec: ExecutionSummaryInfo | null | undefined,
): string | null {
  if (!exec) {
    return null;
  }
  const base =
    "并发由 Pakt 1.0 设备自适应规划器决策（可降级为顺序执行）；报告中「记账」「窗口预算」为引擎内部任务预留与账本上限，不等于进程物理内存占用（RSS）。";
  return exec.actual === null && exec.operation === "extract"
    ? `${base}上游 Pakt 1.0 暂不汇总提取全流程的聚合记账报告，此处展示规划与实际工作线程信息。`
    : base;
}

function renderExtractReport(): void {
  const success = state.extract;
  const failure = state.extractFailure;
  if (!success && !failure) {
    elements.extractResult.classList.add("hidden");
    return;
  }
  elements.extractResult.classList.remove("hidden");

  const report = success ? success.report : failure!.report;
  const attempt = state.lastExtractAttempt;
  const mode: ExtractMode = success?.mode ?? attempt?.mode ?? "selected";
  const memberCount = success?.requestedMemberCount ?? attempt?.memberCount ?? 0;
  const destinationName = attempt?.destinationName ?? state.destination?.displayName ?? "—";
  const operationId = success?.operationId ?? attempt?.operationId ?? "—";

  if (success) {
    elements.extractBadge.textContent = "提取完成";
    elements.extractBadge.className = "status-tag ok";
  } else if (failure!.error.code === "CANCELLED") {
    elements.extractBadge.textContent = "已取消（保留部分结果）";
    elements.extractBadge.className = "status-tag warn";
  } else {
    elements.extractBadge.textContent = "提取失败";
    elements.extractBadge.className = "status-tag bad";
  }

  const body = document.createDocumentFragment();
  if (failure) {
    let message: string;
    const published = report.extracted.length;
    if (failure.error.code === "CANCELLED") {
      message =
        published > 0
          ? `操作已取消。取消前已发布的 ${published} 项会保留在目标文件夹中；未写完的临时文件已清理。`
          : "操作已取消。尚未发布任何文件；未写完的临时文件已清理。";
    } else if (failure.error.code === "PAKT_ERROR" && failure.error.paktName === "E_PATH") {
      message =
        published > 0
          ? `目标位置存在同名文件或目录，提取不会覆盖已有成员（E_PATH）；此前已写入的 ${published} 项保留在目标文件夹。`
          : "目标位置存在同名文件或目录，提取不会覆盖已有成员（E_PATH）；未写入任何文件（全部提取会在写入前整体拒绝冲突）。";
    } else {
      message =
        published > 0
          ? `${errorTitle(failure.error)}：${failure.error.message}（${errorCodeText(failure.error)}）。失败前已写入的 ${published} 项保留在目标文件夹。`
          : `${errorTitle(failure.error)}：${failure.error.message}（${errorCodeText(failure.error)}）。未向目标文件夹写入任何成员。`;
    }
    body.append(createElement("p", "extract-message", message));
  }

  const grid = createElement("dl", "verify-grid");
  const rows: Array<[string, string, string?]> = [
    ["操作 ID", operationId, operationId === "—" ? undefined : "mono"],
    [
      "模式",
      mode === "full"
        ? "全部提取（写入前整档校验）"
        : `所选普通文件提取（${memberCount || report.extracted.length} 个）`,
    ],
    ["目标文件夹", destinationName],
    ["已写入成员", `${report.extracted.length} 项`],
    ["元数据警告", `${report.warnings.length} 条`],
  ];
  pushExecutionRows(rows, success?.execution);
  for (const [key, value, className] of rows) {
    const dt = createElement("dt", undefined, key);
    const dd = createElement("dd", className, value);
    grid.append(dt, dd);
  }
  body.append(grid);

  if (report.extracted.length > 0) {
    body.append(createElement("div", "extract-section-title", `已写入目标（${report.extracted.length} 项）`));
    const list = createElement("ul", "extract-list");
    const limit = 60;
    for (const entry of report.extracted.slice(0, limit)) {
      const item = document.createElement("li");
      const meta =
        entry.kind === "file" ? `${kindLabel(entry.kind)} · ${formatBytes(entry.bytes)}` : kindLabel(entry.kind);
      item.append(createElement("span", "entry-path", entry.path), createElement("span", "entry-meta", meta));
      list.append(item);
    }
    if (report.extracted.length > limit) {
      const item = document.createElement("li");
      item.append(
        createElement(
          "span",
          "entry-meta",
          `其余 ${report.extracted.length - limit} 项已写入目标，不在此逐项列出。`,
        ),
      );
      list.append(item);
    }
    body.append(list);
  }

  if (report.warnings.length > 0) {
    body.append(createElement("div", "extract-section-title", `元数据恢复警告（${report.warnings.length} 条）`));
    const list = createElement("ul", "extract-list warnings");
    const limit = 30;
    for (const warning of report.warnings.slice(0, limit)) {
      const item = document.createElement("li");
      item.append(
        createElement("span", "entry-path", warning.path),
        createElement("span", "entry-meta", warning.message),
      );
      list.append(item);
    }
    if (report.warnings.length > limit) {
      const item = document.createElement("li");
      item.append(
        createElement(
          "span",
          "entry-meta",
          `其余 ${report.warnings.length - limit} 条警告不在此逐项列出。`,
        ),
      );
      list.append(item);
    }
    body.append(list);
  }

  const boundaryNote = success
    ? "全部提取会先完成整档校验再写入；所选提取只校验所选的文件。已有同名文件不会被覆盖（全部提取在写入前整体拒绝冲突）。文件修改时间等元数据恢复失败不影响文件内容。"
    : failure!.error.code === "CANCELLED"
      ? "取消在数据块或文件边界生效，不会中断正在写入的文件。校验阶段取消不会发布任何文件；已发布的成员会保留，且不支持续传；未写完的临时文件会被清理。"
      : "成员会先写入目标目录内的临时文件，校验通过后才移入正式位置，不会留下半截文件。已有同名文件不会被覆盖；失败时已发布的成员会保留在目标文件夹。";
  body.append(createElement("p", "verify-note", boundaryNote));
  const execNote = executionBoundaryNote(success?.execution);
  if (execNote) {
    body.append(createElement("p", "verify-note", execNote));
  }
  elements.extractBody.replaceChildren(body);
}

function renderVerifyReport(): void {
  const verify = state.verify;
  const verifyError = state.verifyError;
  const opened = state.opened;
  if (!opened || (!verify && !verifyError)) {
    elements.verifyResult.classList.add("hidden");
    return;
  }
  elements.verifyResult.classList.remove("hidden");

  if (verifyError) {
    const cancelled = verifyError.code === "CANCELLED";
    elements.verifyBadge.textContent = cancelled ? "已取消" : "校验失败";
    elements.verifyBadge.className = `status-tag ${cancelled ? "warn" : "bad"}`;
    const message = createElement(
      "p",
      "verify-note",
      cancelled
        ? "整档校验已取消。本次校验未完成，不显示为通过。"
        : `${errorTitle(verifyError)}：${verifyError.message}（${errorCodeText(verifyError)}）。校验未通过时不显示“整档验证通过”。`,
    );
    elements.verifyBody.replaceChildren(message);
    return;
  }

  if (!verify) {
    elements.verifyResult.classList.add("hidden");
    return;
  }

  elements.verifyBadge.textContent = "整档验证通过";
  elements.verifyBadge.className = "status-tag ok";
  const grid = createElement("dl", "verify-grid");
  const rows: Array<[string, string, string?]> = [
    ["操作 ID", verify.operationId, "mono"],
    ["已验证成员", `${verify.entriesVerified} 个`],
    ["Merkle 根", verify.merkleRootHex, "hash"],
    ["超块来源", verify.usedMirror ? "镜像副本" : "主超块"],
    ["名称策略", `${verify.namePolicy} · ${policyLabel(verify.namePolicy, verify.namePolicyLabel)}`],
    ["签名指纹", verify.signatureFingerprintHex ?? "无签名块", verify.signatureFingerprintHex ? "hash" : undefined],
    ["签名信任", "未判定（未配置可信公钥）"],
    ["外部期望根", verify.externalRootChecked ? "已核对" : "未执行（未提供外部根）"],
  ];
  pushExecutionRows(rows, verify.execution);
  for (const [key, value, className] of rows) {
    const dt = createElement("dt", undefined, key);
    const dd = createElement("dd", className, value);
    grid.append(dt, dd);
  }
  const note = createElement(
    "p",
    "verify-note",
    "整档验证通过表示全部数据块、Merkle 根与签名验证均已通过。当前未配置可信的签名公钥来源，因此签名验证通过不代表文件发布者身份已确认。",
  );
  const execNote = executionBoundaryNote(verify.execution);
  if (execNote) {
    elements.verifyBody.replaceChildren(grid, note, createElement("p", "verify-note", execNote));
  } else {
    elements.verifyBody.replaceChildren(grid, note);
  }
}

function renderErrorBanner(): void {
  const error = state.error;
  if (!error) {
    elements.errorBanner.classList.add("hidden");
    return;
  }
  elements.errorBanner.classList.remove("hidden");
  elements.errorTitle.textContent = errorTitle(error);
  elements.errorMessage.textContent = error.message;
  elements.errorCode.textContent = errorCodeText(error);
}

function render(): void {
  renderCapabilities();
  renderErrorBanner();
  renderSelection();
  renderStates();
  renderTable();
  renderExtractionControls();
  renderProgress();
  renderExtractReport();
  renderVerifyReport();
  renderPackResult();
  renderPackModal();
  const busy = state.busy !== null;
  for (const button of elements.pickButtons) {
    button.disabled = busy;
  }
  elements.packOpenBtn.disabled = busy;
}

function handleOperationEvent(event: OperationEvent): void {
  const expectedKind: OperationKind | null =
    state.busy === "verifying"
      ? "verify"
      : state.busy === "extracting"
        ? "extract"
        : state.busy === "packing"
          ? "pack"
          : null;
  if (!expectedKind || event.kind !== expectedKind) {
    return;
  }
  if (state.operation === null) {
    if (event.phase !== null) {
      return;
    }
    state.operation = {
      operationId: event.operationId,
      kind: expectedKind,
      phase: null,
      completedBricks: 0,
      totalBricks: null,
      processedBytes: 0,
      totalBytes: null,
    };
  } else if (state.operation.operationId !== event.operationId) {
    return;
  }
  state.operation.phase = event.phase;
  state.operation.completedBricks = event.completedBricks;
  state.operation.totalBricks = event.totalBricks;
  state.operation.processedBytes = event.processedBytes;
  state.operation.totalBytes = event.totalBytes;
  if (expectedKind === "extract" && state.lastExtractAttempt && !state.lastExtractAttempt.operationId) {
    state.lastExtractAttempt.operationId = event.operationId;
  }
  renderProgress();
}

let operationEventsAvailable = false;
let operationListenerReady: Promise<void> = Promise.resolve();

async function setupOperationListener(): Promise<void> {
  await listen<OperationEvent>("opakt-operation", (event) => {
    handleOperationEvent(event.payload);
  });
  operationEventsAvailable = true;
}

async function pickArchive(): Promise<void> {
  if (state.busy) {
    return;
  }
  state.busy = "picking";
  setError(null);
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
    setError(normalizeError(raw));
    render();
  }
}

async function loadSelectionIntoWorkspace(selection: Selection): Promise<void> {
  state.selection = selection;
  state.probe = null;
  state.opened = null;
  state.verify = null;
  state.verifyError = null;
  resetExtractState();
  resetOperationState();
  state.search = "";
  elements.searchInput.value = "";
  clearPassword();
  state.busy = "probing";
  render();
  await probeSelectedArchive();
}

async function probeSelectedArchive(): Promise<void> {
  const selection = state.selection;
  if (!selection) {
    state.busy = null;
    render();
    return;
  }
  try {
    const probe = await invoke<ProbeArchive>("opakt_probe_archive", {
      selectionId: selection.selectionId,
    });
    state.probe = probe;
    if (!probe.requiresPassword) {
      await openSelectedArchive();
      return;
    }
    state.busy = null;
    render();
    elements.passwordInput.focus();
  } catch (raw) {
    state.busy = null;
    setError(normalizeError(raw));
    render();
  }
}

async function openSelectedArchive(): Promise<void> {
  const selection = state.selection;
  if (
    !selection ||
    state.busy === "opening" ||
    state.busy === "verifying" ||
    state.busy === "extracting" ||
    state.busy === "picking" ||
    state.busy === "pickingDestination"
  ) {
    return;
  }
  state.busy = "opening";
  setError(null);
  state.verify = null;
  state.verifyError = null;
  resetExtractState();
  resetOperationState();
  render();
  try {
    const password = elements.passwordInput.value.length > 0 ? elements.passwordInput.value : null;
    const opened = await invoke<OpenArchive>("opakt_open_archive", {
      selectionId: selection.selectionId,
      password,
    });
    state.opened = opened;
    state.busy = null;
    render();
    elements.searchInput.focus();
  } catch (raw) {
    const error = normalizeError(raw);
    state.opened = null;
    state.busy = null;
    resetExtractState();
    resetOperationState();
    setError(error);
    render();
    if (error.paktName === "E_UNLOCK_FAILED") {
      elements.passwordInput.focus();
      elements.passwordInput.select();
    }
  }
}

async function verifySelectedArchive(): Promise<void> {
  const selection = state.selection;
  const opened = state.opened;
  if (!selection || !opened || state.busy) {
    return;
  }
  if (!opened.header.plaintext && elements.passwordInput.value.length === 0) {
    setError({
      code: "PASSWORD_REQUIRED",
      paktCode: null,
      paktName: null,
      message: "该归档使用口令加密；请先在左侧输入口令，再执行整档校验。",
    });
    render();
    elements.passwordInput.focus();
    return;
  }
  state.busy = "verifying";
  resetOperationState();
  setError(null);
  state.verify = null;
  state.verifyError = null;
  render();
  await operationListenerReady;
  if (!operationEventsAvailable) {
    state.busy = null;
    render();
    return;
  }
  try {
    const password = elements.passwordInput.value.length > 0 ? elements.passwordInput.value : null;
    const verify = await invoke<VerifyArchive>("opakt_verify_archive", {
      selectionId: selection.selectionId,
      password,
    });
    state.verify = verify;
    state.verifyError = null;
    state.busy = null;
    resetOperationState();
    render();
  } catch (raw) {
    const error = normalizeError(raw);
    state.verifyError = error;
    state.busy = null;
    resetOperationState();
    if (error.code === "CANCELLED") {
      setError(null);
    } else {
      setError(error);
    }
    render();
  }
}

async function extractSelectedArchive(mode: ExtractMode): Promise<void> {
  const selection = state.selection;
  const opened = state.opened;
  if (!selection || !opened || state.busy) {
    return;
  }
  if (!opened.header.plaintext && elements.passwordInput.value.length === 0) {
    setError({
      code: "PASSWORD_REQUIRED",
      paktCode: null,
      paktName: null,
      message: "该归档使用口令加密；请先在左侧输入口令，再执行提取。",
    });
    render();
    elements.passwordInput.focus();
    return;
  }
  const members =
    mode === "selected"
      ? opened.entries
          .filter((entry) => entry.kindCode === 1 && state.selectedPaths.has(entry.path))
          .map((entry) => entry.path)
      : [];
  if (mode === "selected" && members.length === 0) {
    return;
  }

  state.busy = "pickingDestination";
  state.pendingExtract = { mode, memberCount: members.length };
  setError(null);
  render();
  await operationListenerReady;
  if (!operationEventsAvailable) {
    state.busy = null;
    state.pendingExtract = null;
    render();
    return;
  }

  try {
    const destination = await invoke<Destination | null>("opakt_pick_destination");
    if (!destination) {
      state.busy = null;
      state.pendingExtract = null;
      render();
      return;
    }
    state.destination = destination;
    state.busy = "extracting";
    state.operation = null;
    state.cancelRequested = false;
    state.extract = null;
    state.extractFailure = null;
    if (mode === "full") {
      state.verifyError = null;
    }
    state.lastExtractAttempt = {
      mode,
      memberCount: members.length,
      destinationName: destination.displayName,
      operationId: null,
    };
    render();
    try {
      const password = elements.passwordInput.value.length > 0 ? elements.passwordInput.value : null;
      const result = await invoke<ExtractArchive>("opakt_extract_archive", {
        selectionId: selection.selectionId,
        password,
        destinationId: destination.destinationId,
        members,
      });
      state.extract = result;
      state.extractFailure = null;
      if (state.lastExtractAttempt) {
        state.lastExtractAttempt.operationId = result.operationId;
      }
      state.busy = null;
      resetOperationState();
      setError(null);
      render();
    } catch (raw) {
      const failure = normalizeExtractFailure(raw);
      state.extract = null;
      state.extractFailure = failure;
      state.busy = null;
      resetOperationState();
      if (failure.error.code === "CANCELLED") {
        setError(null);
      } else {
        setError(failure.error);
      }
      render();
    }
  } catch (raw) {
    state.busy = null;
    resetOperationState();
    setError(normalizeError(raw));
    render();
  }
}

async function cancelCurrentOperation(): Promise<void> {
  const operation = state.operation;
  if (!operation?.operationId || state.cancelRequested) {
    return;
  }
  state.cancelRequested = true;
  renderProgress();
  try {
    await invoke<boolean>("opakt_cancel_operation", { operationId: operation.operationId });
  } catch (raw) {
    state.cancelRequested = false;
    setError(normalizeError(raw));
    renderProgress();
  }
}

// ── 新建压缩包（与 Pakt pack 对齐）────────────────────────────

function clearPackPasswordInputs(): void {
  elements.packPasswordInput.value = "";
  elements.packPasswordConfirm.value = "";
  elements.packShowPassword.checked = false;
  elements.packPasswordInput.type = "password";
  elements.packPasswordConfirm.type = "password";
}

function defaultPackFileName(): string {
  const first = state.packSources[0];
  if (!first) {
    return "archive.pakt";
  }
  const name = first.displayName;
  const dot = name.lastIndexOf(".");
  const stem = dot > 0 ? name.slice(0, dot) : name;
  return `${stem || "archive"}.pakt`;
}

function setPackModalError(message: string | null, focusEl?: HTMLElement): void {
  state.packModalError = message;
  renderPackModal();
  focusEl?.focus();
}

function openPackModal(): void {
  if (state.busy || state.packModalOpen) {
    return;
  }
  state.packModalOpen = true;
  state.packModalError = null;
  clearPackPasswordInputs();
  render();
  elements.packAddFilesBtn.focus();
}

function closePackModal(): void {
  if (!state.packModalOpen) {
    return;
  }
  state.packModalOpen = false;
  state.packModalError = null;
  clearPackPasswordInputs();
  render();
  elements.packOpenBtn.focus();
}

async function addPackFiles(): Promise<void> {
  if (state.busy) {
    return;
  }
  setPackModalError(null);
  try {
    const added = await invoke<PackSource[]>("opakt_pick_pack_files");
    if (added.length === 0) {
      return;
    }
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
  if (state.busy) {
    return;
  }
  setPackModalError(null);
  try {
    const folder = await invoke<PackSource | null>("opakt_pick_pack_folder");
    if (!folder) {
      return;
    }
    if (!state.packSources.some((s) => s.sourceId === folder.sourceId)) {
      state.packSources.push(folder);
    }
    renderPackModal();
  } catch (raw) {
    setPackModalError(normalizeError(raw).message);
  }
}

function removePackSource(sourceId: string): void {
  state.packSources = state.packSources.filter((s) => s.sourceId !== sourceId);
  renderPackModal();
  elements.packAddFilesBtn.focus();
}

async function pickPackOutput(): Promise<void> {
  if (state.busy) {
    return;
  }
  setPackModalError(null);
  try {
    const output = await invoke<PackOutput | null>("opakt_pick_pack_output", {
      defaultName: defaultPackFileName(),
    });
    if (!output) {
      return;
    }
    state.packOutput = output;
    renderPackModal();
  } catch (raw) {
    // E.g. E_PATH when the picked file already exists: keep all form inputs intact.
    setPackModalError(normalizeError(raw).message);
  }
}

async function startPack(): Promise<void> {
  if (state.busy) {
    return;
  }
  const encrypt = state.packEncryptMode === "password";
  const password = elements.packPasswordInput.value;
  const confirm = elements.packPasswordConfirm.value;

  if (state.packSources.length === 0) {
    setPackModalError("请先添加至少一个要打包的文件或文件夹。", elements.packAddFilesBtn);
    return;
  }
  if (!state.packOutput) {
    setPackModalError("请先点击「选择保存位置…」选择压缩包的保存位置。", elements.packPickOutputBtn);
    return;
  }
  if (encrypt && password.length === 0) {
    setPackModalError("已选择口令加密，请填写口令（不能为空）。", elements.packPasswordInput);
    return;
  }
  if (encrypt && password !== confirm) {
    setPackModalError("两次输入的口令不一致，请核对后重试。", elements.packPasswordConfirm);
    return;
  }

  const concurrencyMode = elements.packConcurrency.value;
  const parsedThreads = Number(elements.packThreads.value);
  const fixedThreads = Number.isFinite(parsedThreads) ? Math.trunc(parsedThreads) : 0;
  if (concurrencyMode === "fixed" && (fixedThreads < 1 || fixedThreads > 64)) {
    setPackModalError("并发线程数须在 1 到 64 之间。", elements.packThreads);
    return;
  }
  const xzScopeActive = elements.packCodec.value === "xz" || elements.packCompete.checked;

  const sourceIds = state.packSources.map((s) => s.sourceId);
  const outputId = state.packOutput.outputId;
  const options: PackOptionsPayload = {
    codec: elements.packCodec.value,
    compete: elements.packCompete.checked,
    fec: elements.packFec.value,
    dictAuto: elements.packDictAuto.checked,
    xzProfile: xzScopeActive ? elements.packXzProfile.value : null,
    concurrency: concurrencyMode,
    threads: concurrencyMode === "fixed" ? fixedThreads : Math.min(64, Math.max(1, fixedThreads || 4)),
  };

  state.packModalOpen = false;
  state.packModalError = null;
  clearPackPasswordInputs();
  state.packResult = null;
  state.packCancelled = false;
  state.verify = null;
  state.verifyError = null;
  state.extract = null;
  state.extractFailure = null;
  setError(null);

  await operationListenerReady;
  if (!operationEventsAvailable) {
    state.busy = null;
    render();
    setError({
      code: "BRIDGE_UNAVAILABLE",
      paktCode: null,
      paktName: null,
      message: "进度事件通道尚未就绪，请稍后再试。",
    });
    return;
  }

  state.busy = "packing";
  state.operation = null;
  state.cancelRequested = false;
  render();

  try {
    const result = await invoke<PackArchive>("opakt_pack_archive", {
      sourceIds,
      outputId,
      encrypt,
      password: encrypt ? password : null,
      options,
    });
    state.busy = null;
    resetOperationState();
    state.packResult = result;
    state.packCancelled = false;
    setError(null);
    render();
  } catch (raw) {
    state.busy = null;
    resetOperationState();
    const failure = normalizeError(raw);
    state.packResult = null;
    if (failure.code === "CANCELLED") {
      state.packCancelled = true;
      setError(null);
    } else {
      state.packCancelled = false;
      setError(failure);
    }
    render();
  }
}

async function openPackResultInList(): Promise<void> {
  const result = state.packResult;
  if (!result || !result.selectionId || state.busy) {
    return;
  }
  setError(null);
  await loadSelectionIntoWorkspace({
    selectionId: result.selectionId,
    displayName: result.outputName,
    sizeBytes: result.archiveBytes,
  });
}

function packCodecLabelText(label: string): string {
  switch (label) {
    case "paktlz":
      return "PaktLZ";
    case "zstd":
      return "Zstandard";
    case "xz":
      return "XZ";
    case "store":
      return "仅存储（不压缩）";
    case "compete":
      return "逐块自动竞争（compete）";
    default:
      return label;
  }
}

function renderPackResult(): void {
  const result = state.packResult;
  if (result) {
    elements.packResult.classList.remove("hidden");
    elements.packBadge.textContent = "打包完成";
    elements.packBadge.className = "status-tag ok";

    let ratioText: string;
    if (result.logicalInputBytes === 0) {
      ratioText = "原始内容为空（仅空目录或空文件结构）";
    } else {
      const pct = (result.archiveBytes / result.logicalInputBytes) * 100;
      if (result.archiveBytes < result.logicalInputBytes) {
        ratioText = `缩小 ${(100 - pct).toFixed(1)}%（原大小的 ${pct.toFixed(1)}%）`;
      } else if (result.archiveBytes === result.logicalInputBytes) {
        ratioText = "与原大小相同";
      } else {
        ratioText = `体积略增 ${(pct - 100).toFixed(1)}%（容器封装开销）`;
      }
    }

    const rows: Array<[string, string, string?]> = [
      ["文件名称", result.outputName],
      ["原始大小", formatBytes(result.logicalInputBytes)],
      ["压缩包大小", formatBytes(result.archiveBytes)],
      ["体积对比", ratioText],
      ["成员与数据块", `${result.entryCount} 项成员 · ${result.dataBricks} 个数据块`],
      ["加密方式", result.plaintext ? "不加密（明文）" : "口令加密"],
      ["压缩方式", packCodecLabelText(result.codecLabel)],
      ["纠错保护", result.fec ? "已开启（FEC 纠错）" : "未开启"],
      ["Merkle 根", result.merkleRootHex, "hash"],
    ];
    pushExecutionRows(rows, result.execution);
    const body = document.createDocumentFragment();
    const grid = createElement("dl", "verify-grid");
    for (const [key, value, className] of rows) {
      grid.append(createElement("dt", undefined, key), createElement("dd", className, value));
    }
    body.append(grid);

    if (result.dictionaryBytes > 0) {
      body.append(createElement("p", "extract-message", `已训练并内嵌共享字典（${formatBytes(result.dictionaryBytes)}）。`));
    } else if (result.dictAutoFallback) {
      body.append(createElement("p", "extract-message", "共享字典未触发（未达到触发门槛或编码器不支持），已按普通模式打包。"));
    }

    body.append(
      createElement(
        "p",
        "verify-note",
        "压缩包已完整写入保存位置，原始文件未做任何改动；此压缩包未附带签名块。如需确认完整性，可在列表中打开后执行「整档校验」。",
      ),
    );
    const packExecNote = executionBoundaryNote(result.execution);
    if (packExecNote) {
      body.append(createElement("p", "verify-note", packExecNote));
    }

    if (result.selectionId) {
      const actionRow = createElement("div", "pack-report-actions");
      const openBtn = createElement("button", "btn btn-small", "在列表中打开此压缩包");
      openBtn.id = "open-pack-result-btn";
      openBtn.type = "button";
      openBtn.disabled = state.busy !== null;
      openBtn.addEventListener("click", () => {
        void openPackResultInList();
      });
      actionRow.append(openBtn);
      body.append(actionRow);
    }

    elements.packBody.replaceChildren(body);
    return;
  }

  if (state.packCancelled) {
    elements.packResult.classList.remove("hidden");
    elements.packBadge.textContent = "已取消";
    elements.packBadge.className = "status-tag warn";
    const body = document.createDocumentFragment();
    body.append(
      createElement(
        "p",
        "extract-message",
        "打包已取消，没有生成压缩包文件，临时文件已自动清理。已添加的源列表仍保留，可再次点击顶栏「新建压缩包…」继续。",
      ),
    );
    elements.packBody.replaceChildren(body);
    return;
  }

  elements.packResult.classList.add("hidden");
}

function syncPackControlsDisabled(busy: boolean): void {
  elements.packCodec.disabled = busy;
  elements.packFec.disabled = busy;
  elements.packCompete.disabled = busy;
  elements.packDictAuto.disabled = busy;
  const codec = elements.packCodec.value;
  const xzScopeActive = codec === "xz" || elements.packCompete.checked;
  elements.packXzProfile.disabled = busy || !xzScopeActive;
  elements.packConcurrency.disabled = busy;
  elements.packThreads.disabled = busy || elements.packConcurrency.value !== "fixed";
  const mode = elements.packConcurrency.value;
  const note =
    mode === "off"
      ? "单线程顺序执行：所有任务按单线程推进，不启用多槽位并发。"
      : mode === "fixed"
        ? "指定线程数为请求上限，引擎会按窗口预算与单任务预留自动收敛（如预算不足 4 槽时收敛为 3 槽）。"
        : "自动模式综合核心数、剩余内存与存储类型规划并发；小文件任务会自动保持顺序执行。";
  elements.packConcNote.textContent = note;
}

function renderPackModal(): void {
  elements.packModal.classList.toggle("hidden", !state.packModalOpen);
  if (!state.packModalOpen) {
    return;
  }

  const busy = state.busy !== null;
  syncPackControlsDisabled(busy);
  elements.packAddFilesBtn.disabled = busy;
  elements.packAddFolderBtn.disabled = busy;
  elements.packPickOutputBtn.disabled = busy;
  elements.packStartBtn.disabled = busy;
  elements.packCloseBtn.disabled = false;
  elements.packCancelBtn.disabled = false;

  // Sources list
  const totalBytes = state.packSources.reduce((acc, s) => acc + s.sizeBytes, 0);
  elements.packSourceSummary.textContent =
    state.packSources.length === 0
      ? "尚未添加"
      : `${state.packSources.length} 项，约 ${formatBytes(totalBytes)}`;
  if (state.packSources.length === 0) {
    elements.packSourceList.replaceChildren(
      createElement("div", "pack-source-empty", "尚未添加。可添加多个文件或文件夹一起打包。"),
    );
  } else {
    const frag = document.createDocumentFragment();
    for (const source of state.packSources) {
      const row = createElement("div", "pack-source-item");
      const kind = createElement("span", "pack-source-kind", source.kind === "directory" ? "目录" : "文件");
      const name = createElement("span", "pack-source-name", source.displayName);
      const size = createElement("span", "pack-source-size", formatBytes(source.sizeBytes));
      const remove = createElement("button", "pack-source-remove", "移除");
      remove.type = "button";
      remove.disabled = busy;
      remove.setAttribute("aria-label", `移除 ${source.displayName}`);
      remove.addEventListener("click", () => removePackSource(source.sourceId));
      row.append(kind, name, size, remove);
      frag.append(row);
    }
    elements.packSourceList.replaceChildren(frag);
  }

  elements.packOutputLabel.textContent = state.packOutput
    ? `${state.packOutput.folderName} / ${state.packOutput.displayName}`
    : "尚未选择保存位置";

  // Encryption mode (radio checked state synced from state; password input values are never touched here)
  elements.packEncryptNone.checked = state.packEncryptMode === "plain";
  elements.packEncryptPassword.checked = state.packEncryptMode === "password";
  elements.packPasswordRow.classList.toggle("hidden", state.packEncryptMode !== "password");

  if (state.packModalError) {
    elements.packModalError.textContent = state.packModalError;
    elements.packModalError.classList.remove("hidden");
  } else {
    elements.packModalError.textContent = "";
    elements.packModalError.classList.add("hidden");
  }
}

function selectAllFiles(): void {
  const opened = state.opened;
  if (!opened || state.busy) {
    return;
  }
  for (const entry of opened.entries) {
    if (entry.kindCode === 1) {
      state.selectedPaths.add(entry.path);
    }
  }
  renderTable();
  renderExtractionControls();
}

function clearSelectedFiles(): void {
  if (state.busy) {
    return;
  }
  state.selectedPaths.clear();
  renderTable();
  renderExtractionControls();
}

function closeArchive(): void {
  if (state.busy) {
    return;
  }
  state.selection = null;
  state.probe = null;
  state.opened = null;
  state.verify = null;
  state.verifyError = null;
  state.error = null;
  resetExtractState();
  resetOperationState();
  state.search = "";
  elements.searchInput.value = "";
  clearPassword();
  render();
}

function applySearch(): void {
  state.search = elements.searchInput.value;
  renderTable();
}

async function loadCapabilities(): Promise<void> {
  try {
    state.capabilities = await invoke<Capabilities>("opakt_capabilities");
  } catch (raw) {
    state.capabilities = null;
    setError({
      code: "BRIDGE_UNAVAILABLE",
      paktCode: null,
      paktName: null,
      message: `无法连接 Opakt 桥接层：${normalizeError(raw).message}`,
    });
  }
  render();
}

function attachEvents(): void {
  for (const button of elements.pickButtons) {
    button.addEventListener("click", () => {
      void pickArchive();
    });
  }
  elements.dismissError.addEventListener("click", () => {
    setError(null);
    render();
  });
  elements.unlockBtn.addEventListener("click", () => {
    void openSelectedArchive();
  });
  elements.verifyBtn.addEventListener("click", () => {
    void verifySelectedArchive();
  });
  elements.extractAllBtn.addEventListener("click", () => {
    void extractSelectedArchive("full");
  });
  elements.extractSelectedBtn.addEventListener("click", () => {
    void extractSelectedArchive("selected");
  });
  elements.selectAllBtn.addEventListener("click", () => {
    selectAllFiles();
  });
  elements.clearSelectionBtn.addEventListener("click", () => {
    clearSelectedFiles();
  });
  elements.cancelOperationBtn.addEventListener("click", () => {
    void cancelCurrentOperation();
  });
  elements.closeBtn.addEventListener("click", () => {
    closeArchive();
  });
  elements.clearPasswordBtn.addEventListener("click", () => {
    clearPassword();
    elements.passwordInput.focus();
  });
  elements.passwordInput.addEventListener("keydown", (event) => {
    if (event.key === "Enter") {
      event.preventDefault();
      if (state.opened) {
        void verifySelectedArchive();
      } else {
        void openSelectedArchive();
      }
    }
  });
  elements.searchInput.addEventListener("input", () => {
    applySearch();
  });
  elements.packOpenBtn.addEventListener("click", () => {
    openPackModal();
  });
  elements.packCloseBtn.addEventListener("click", () => {
    closePackModal();
  });
  elements.packCancelBtn.addEventListener("click", () => {
    closePackModal();
  });
  elements.packAddFilesBtn.addEventListener("click", () => {
    void addPackFiles();
  });
  elements.packAddFolderBtn.addEventListener("click", () => {
    void addPackFolder();
  });
  elements.packPickOutputBtn.addEventListener("click", () => {
    void pickPackOutput();
  });
  elements.packStartBtn.addEventListener("click", () => {
    void startPack();
  });
  elements.packModal.addEventListener("click", (event) => {
    if (event.target === elements.packModal) {
      closePackModal();
    }
  });
  elements.packEncryptNone.addEventListener("change", () => {
    if (elements.packEncryptNone.checked) {
      state.packEncryptMode = "plain";
      renderPackModal();
    }
  });
  elements.packEncryptPassword.addEventListener("change", () => {
    if (elements.packEncryptPassword.checked) {
      state.packEncryptMode = "password";
      renderPackModal();
      elements.packPasswordInput.focus();
    }
  });
  elements.packShowPassword.addEventListener("change", () => {
    const show = elements.packShowPassword.checked;
    elements.packPasswordInput.type = show ? "text" : "password";
    elements.packPasswordConfirm.type = show ? "text" : "password";
  });
  for (const control of [elements.packCodec, elements.packCompete, elements.packConcurrency]) {
    control.addEventListener("change", () => {
      syncPackControlsDisabled(state.busy !== null);
    });
  }
  for (const input of [elements.packPasswordInput, elements.packPasswordConfirm]) {
    input.addEventListener("keydown", (event) => {
      if (event.key === "Enter") {
        event.preventDefault();
        void startPack();
      }
    });
  }
  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && state.packModalOpen) {
      event.preventDefault();
      closePackModal();
    }
  });
}

attachEvents();
render();
void loadCapabilities();
void setupChangelog();
operationListenerReady = setupOperationListener().catch((raw) => {
  operationEventsAvailable = false;
  setError({
    code: "BRIDGE_UNAVAILABLE",
    paktCode: null,
    paktName: null,
    message: `无法订阅操作进度事件：${normalizeError(raw).message}`,
  });
  render();
});

// ── 表现层辅助逻辑：主题外观、视觉效果分级、指针光效与截断提示 ──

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
  };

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
  };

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

function setupExternalArchiveOpen(): void {
  const queue: Selection[] = [];
  let draining = false;

  const drain = async (): Promise<void> => {
    if (draining) {
      return;
    }
    draining = true;
    try {
      while (queue.length > 0) {
        // Busy safety: never interrupt an in-progress pack/extract/verify operation.
        // Wait briefly (up to 30s) for it to settle, otherwise leave work undisturbed.
        let waited = 0;
        while (state.busy !== null && waited < 30_000) {
          await new Promise<void>((resolve) => window.setTimeout(resolve, 400));
          waited += 400;
        }
        if (state.busy !== null) {
          queue.length = 0;
          setError({
            code: "BRIDGE_UNAVAILABLE",
            paktCode: null,
            paktName: null,
            message: "当前有归档操作正在进行，外部请求打开的 .pakt 文件暂未载入。请待当前操作完成后重试。",
          });
          render();
          break;
        }
        const next = queue.shift();
        if (next) {
          await loadSelectionIntoWorkspace(next);
        }
      }
    } finally {
      draining = false;
    }
  };

  const enqueue = (selection: Selection | null): void => {
    if (!selection || typeof selection.selectionId !== "string") {
      return;
    }
    // Keep queue bounded (only most recent external open requests matter).
    if (queue.length >= 4) {
      queue.shift();
    }
    queue.push(selection);
    void drain();
  };

  void invoke<Selection | null>("opakt_take_startup_selection")
    .then((selection) => enqueue(selection))
    .catch(() => undefined);

  void listen<Selection>("opakt-open-file", (event) => {
    enqueue(event.payload ?? null);
  }).catch(() => undefined);
}

setupWindowControls();
setupVisualTheme();
setupEffectsMode();
setupPointerLumen();
setupTruncationTitles();
setupSettingsAndAbout();
setupExternalArchiveOpen();