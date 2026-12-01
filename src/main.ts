import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { AutocompleteController } from "./autocomplete";

interface TargetDir {
  name: string;
  path: string;
}

interface UiConfig {
  theme: string;
  width: number;
  height: number;
  font_family: string;
  font_size: number;
  always_on_top_default: boolean;
}

interface AppConfig {
  vault_dir: string;
  targets: TargetDir[];
  ui: UiConfig;
}

interface FrontendBootState {
  config: AppConfig;
  draftContent: string;
  targetIndex: number;
  isRecallingLast: boolean;
  hasLastArchived: boolean;
  pinned: boolean;
  draftEpoch?: number;
}

interface WindowActivatedPayload {
  hasLastArchived: boolean;
  isRecallingLast: boolean;
  pinned: boolean;
  draftEpoch?: number;
}

interface ArchiveResponse {
  outcome:
    | { status: "empty_skipped" }
    | { status: "saved"; file_path: string; filename: string; updated_existing: boolean }
    | { status: "deleted_recalled"; deleted_path: string };
  hasLastArchived: boolean;
  draftEpoch?: number;
}

interface DiscardResponse {
  hasLastArchived: boolean;
  draftEpoch?: number;
}

interface RecallResponse {
  content: string;
  targetIndex: number;
  filename: string;
  draftEpoch?: number;
}

const editor = document.getElementById("editor") as HTMLTextAreaElement;
const popupEl = document.getElementById("autocomplete-popup") as HTMLElement;
const targetBtn = document.getElementById("target-btn") as HTMLButtonElement;
const targetLabel = document.getElementById("target-label") as HTMLElement;
const pinBtn = document.getElementById("pin-btn") as HTMLButtonElement;
const modeBadge = document.getElementById("mode-badge") as HTMLElement;
const statusHint = document.getElementById("status-hint") as HTMLElement;
const charCountEl = document.getElementById("char-count") as HTMLElement;

let currentConfig: AppConfig | null = null;
let targetIndex = 0;
let isRecallingLast = false;
let hasLastArchived = false;
let isPinned = true;
let isComposing = false;
let isArchiving = false;
let pendingArchive: { hideAfter: boolean } | null = null;
let sessionEpoch = 0;
let backendDraftEpoch: number | null = null;
let draftSyncTimer: number | null = null;
let flashHintTimer: number | null = null;

const autocomplete = new AutocompleteController(editor, popupEl, () => {
  updateStatusUi();
  scheduleDraftSync();
});

function reportFrontendLog(level: "debug" | "info" | "warn" | "error", message: string): void {
  void invoke("log_frontend_event", {
    level,
    scope: "FRONTEND",
    message,
  }).catch(() => {
    // ignore IPC transport failures during teardown
  });
}

window.addEventListener("error", (ev: ErrorEvent) => {
  const loc = ev.filename ? ` (${ev.filename}:${ev.lineno}:${ev.colno})` : "";
  reportFrontendLog("error", `Uncaught Error: ${ev.message}${loc}`);
});

window.addEventListener("unhandledrejection", (ev: PromiseRejectionEvent) => {
  const reason = ev.reason instanceof Error ? `${ev.reason.message} | ${ev.reason.stack ?? ""}` : String(ev.reason);
  reportFrontendLog("error", `Unhandled Promise Rejection: ${reason}`);
});

function applyUiConfig(ui: UiConfig): void {
  const root = document.documentElement;
  if (ui.theme === "dark" || ui.theme === "light") {
    root.setAttribute("data-theme", ui.theme);
  } else {
    root.removeAttribute("data-theme");
  }
  root.style.setProperty("--editor-font-family", ui.font_family);
  root.style.setProperty("--editor-font-size", `${ui.font_size}px`);
}

function countNonWhitespaceChars(text: string): number {
  let count = 0;
  for (const ch of text) {
    if (!/\s/.test(ch)) count++;
  }
  return count;
}

function flashStatusHint(msg: string, durationMs = 2200): void {
  statusHint.textContent = msg;
  if (flashHintTimer !== null) {
    window.clearTimeout(flashHintTimer);
  }
  flashHintTimer = window.setTimeout(() => {
    flashHintTimer = null;
    updateStatusUi();
  }, durationMs);
}

function updateStatusUi(): void {
  if (currentConfig && currentConfig.targets.length > 0) {
    if (targetIndex >= currentConfig.targets.length) {
      targetIndex = 0;
    }
    const t = currentConfig.targets[targetIndex];
    targetLabel.textContent = t.name || t.path || "根目录";
    targetBtn.title = `投递目录：${t.path || "/"}（点击或按 Ctrl+Tab 切换）`;
  }

  pinBtn.classList.toggle("active", isPinned);
  pinBtn.title = isPinned
    ? "当前固定在最外层 · 点击或按 Ctrl+Shift+P 取消置顶并退到其他窗口后面"
    : "当前已退至后方 · 点击或按 Ctrl+Shift+P 恢复固定在最外层";
  modeBadge.classList.toggle("hidden", !isRecallingLast);

  const count = countNonWhitespaceChars(editor.value);
  charCountEl.textContent = `${count} 字`;

  if (flashHintTimer === null) {
    if (isRecallingLast) {
      statusHint.textContent = count === 0 ? "Esc 删除原卡 · Ctrl+Shift+退格 取消" : "Esc 更新原卡";
    } else if (count === 0 && hasLastArchived) {
      statusHint.textContent = "Alt+↑ 续写上一张 · Esc 收起";
    } else if (count === 0) {
      statusHint.textContent = "Esc 收起";
    } else {
      statusHint.textContent = "Esc / Ctrl+Enter 归档";
    }
  }
}

function buildSyncDraftPayload(): { content: string; targetIndex: number; epoch?: number } {
  const payload: { content: string; targetIndex: number; epoch?: number } = {
    content: editor.value,
    targetIndex,
  };
  if (backendDraftEpoch !== null) {
    payload.epoch = backendDraftEpoch;
  }
  return payload;
}

function updateBackendDraftEpoch(epoch: number | undefined): void {
  if (typeof epoch === "number" && (backendDraftEpoch === null || epoch >= backendDraftEpoch)) {
    backendDraftEpoch = epoch;
  }
}

function scheduleDraftSync(): void {
  if (draftSyncTimer !== null) {
    window.clearTimeout(draftSyncTimer);
  }
  draftSyncTimer = window.setTimeout(() => {
    draftSyncTimer = null;
    void invoke("sync_draft", buildSyncDraftPayload());
  }, 600);
}

function cycleTargetDirectory(): void {
  if (!currentConfig || currentConfig.targets.length <= 1) return;
  targetIndex = (targetIndex + 1) % currentConfig.targets.length;
  updateStatusUi();
  scheduleDraftSync();
}

async function performArchive(hideAfter: boolean): Promise<void> {
  isComposing = false;
  if (isArchiving) {
    if (hideAfter || editor.value.trim().length > 0 || isRecallingLast) {
      pendingArchive = {
        hideAfter: (pendingArchive?.hideAfter ?? false) || hideAfter,
      };
    }
    return;
  }
  isArchiving = true;
  if (draftSyncTimer !== null) {
    window.clearTimeout(draftSyncTimer);
    draftSyncTimer = null;
  }
  autocomplete.close();

  const submitted = editor.value;
  const submittedTarget = targetIndex;
  const wasRecalling = isRecallingLast;
  const archiveEpoch = ++sessionEpoch;

  // 提交归档即切入全新会话并清空编辑器，确保连打期间的新输入不会被异步回调擦除
  editor.value = "";
  isRecallingLast = false;
  updateStatusUi();

  let archiveSucceeded = false;
  try {
    const res = await invoke<ArchiveResponse>("archive_card", {
      content: submitted,
      targetIndex: submittedTarget,
      hideAfter,
    });
    archiveSucceeded = true;
    hasLastArchived = res.hasLastArchived;
    updateBackendDraftEpoch(res.draftEpoch);
    updateStatusUi();

    // 若归档耗时期间用户已继续输入，且暂无排队归档接管，立即以新 epoch 补同步草稿
    if (editor.value.trim().length > 0 && !pendingArchive) {
      if (draftSyncTimer !== null) {
        window.clearTimeout(draftSyncTimer);
        draftSyncTimer = null;
      }
      void invoke("sync_draft", buildSyncDraftPayload());
    }

    if (!hideAfter) {
      if (res.outcome.status === "saved") {
        flashStatusHint(`已归档 ${res.outcome.filename}`);
      }
      if (sessionEpoch === archiveEpoch) {
        editor.focus();
      }
    }
  } catch (err) {
    pendingArchive = null;
    if (editor.value.trim().length === 0) {
      editor.value = submitted;
      editor.setSelectionRange(editor.value.length, editor.value.length);
    } else if (submitted.trim().length > 0) {
      editor.value = `${submitted}\n\n${editor.value}`;
    }
    isRecallingLast = wasRecalling;
    updateStatusUi();
    scheduleDraftSync();
    reportFrontendLog("error", `archive_card IPC failed (hideAfter=${hideAfter}): ${String(err)}`);
    flashStatusHint(`保存失败: ${String(err)}`, 4000);
  } finally {
    isArchiving = false;
    if (archiveSucceeded && pendingArchive) {
      const next = pendingArchive;
      pendingArchive = null;
      void performArchive(next.hideAfter);
    }
  }
}

async function performDiscard(): Promise<void> {
  isComposing = false;
  pendingArchive = null;
  sessionEpoch++;
  if (draftSyncTimer !== null) {
    window.clearTimeout(draftSyncTimer);
    draftSyncTimer = null;
  }
  autocomplete.close();

  try {
    const res = await invoke<DiscardResponse>("discard_draft", { hideAfter: true });
    editor.value = "";
    isRecallingLast = false;
    hasLastArchived = res.hasLastArchived;
    updateBackendDraftEpoch(res.draftEpoch);
    updateStatusUi();
  } catch (err) {
    reportFrontendLog("error", `discard_draft IPC failed: ${String(err)}`);
    flashStatusHint(`放弃失败: ${String(err)}`);
  }
}

async function performRecallLast(): Promise<void> {
  if (isArchiving) return;
  if (editor.value.trim().length > 0) return;
  if (draftSyncTimer !== null) {
    window.clearTimeout(draftSyncTimer);
    draftSyncTimer = null;
  }
  const recallEpoch = sessionEpoch;
  try {
    // 唤回前强制冲洗草稿同步，防止 600ms 防抖窗口内后端仍保留旧草稿而拒绝唤回
    await invoke("sync_draft", buildSyncDraftPayload());
    if (isArchiving || recallEpoch !== sessionEpoch) return;
    const res = await invoke<RecallResponse>("recall_last_card");
    updateBackendDraftEpoch(res.draftEpoch);
    editor.value = res.content;
    targetIndex = res.targetIndex;
    isRecallingLast = true;
    editor.focus();
    editor.setSelectionRange(editor.value.length, editor.value.length);
    updateStatusUi();
    flashStatusHint(`正在修订：${res.filename}`);
  } catch (err) {
    reportFrontendLog("debug", `recall_last_card rejected: ${String(err)}`);
    flashStatusHint(String(err));
  }
}

async function toggleWindowPin(): Promise<void> {
  try {
    isPinned = await invoke<boolean>("toggle_pin");
    updateStatusUi();
    if (isPinned) {
      flashStatusHint("已固定在最外层");
      editor.focus();
    }
  } catch (err) {
    reportFrontendLog("error", `toggle_pin failed: ${String(err)}`);
  }
}

// 绑定中文输入法预编辑保护，防止拼音选词按 Enter / Esc / 上下键误触发宿主快捷键
editor.addEventListener("compositionstart", () => {
  isComposing = true;
});

editor.addEventListener("compositionend", () => {
  isComposing = false;
  updateStatusUi();
  scheduleDraftSync();
  void autocomplete.refresh();
});

editor.addEventListener("blur", () => {
  isComposing = false;
});

editor.addEventListener("input", () => {
  updateStatusUi();
  scheduleDraftSync();
  if (!isComposing) {
    void autocomplete.refresh();
  }
});

editor.addEventListener("click", () => {
  if (!isComposing) {
    void autocomplete.refresh();
  }
});

editor.addEventListener("scroll", () => {
  if (autocomplete.isOpen()) {
    autocomplete.reposition();
  }
});

// 粘贴事件拦截：若剪贴板包含截图则自动保存为 PNG 附件并插入纯文本 ![[...png]]
editor.addEventListener("paste", async (e: ClipboardEvent) => {
  const clipboard = e.clipboardData;
  if (!clipboard) return;

  const items = clipboard.items;
  const files = clipboard.files;
  let hasImage = false;
  let hasPlainText = false;

  if (items) {
    for (let i = 0; i < items.length; i++) {
      const item = items[i];
      if (item.type.startsWith("image/")) hasImage = true;
      if (item.type === "text/plain") hasPlainText = true;
    }
  }
  if (!hasImage && files) {
    for (let i = 0; i < files.length; i++) {
      if (files[i].type.startsWith("image/")) {
        hasImage = true;
        break;
      }
    }
  }
  const types = clipboard.types ? Array.from(clipboard.types) : [];
  if (!hasImage && types.some((t) => t.startsWith("image/"))) {
    hasImage = true;
  }
  if (
    !hasPlainText &&
    (types.includes("text/plain") ||
      (typeof clipboard.getData === "function" && clipboard.getData("text/plain").length > 0))
  ) {
    hasPlainText = true;
  }

  // Linux Wayland 下的 WebKitGTK 对纯截图剪贴板有时暴露空 DataTransfer，此时回退到后端探测剪贴板位图
  const maybeEmptyWebKitImage =
    !hasPlainText &&
    !hasImage &&
    (!items || items.length === 0) &&
    (!files || files.length === 0) &&
    types.length === 0;

  if ((hasImage && !hasPlainText) || maybeEmptyWebKitImage) {
    e.preventDefault();
    const pasteEpoch = sessionEpoch;
    try {
      const syntax = await invoke<string | null>("paste_clipboard_image");
      if (pasteEpoch !== sessionEpoch) {
        return;
      }
      if (syntax) {
        const start = editor.selectionStart;
        const end = editor.selectionEnd;
        const val = editor.value;
        editor.value = val.slice(0, start) + syntax + val.slice(end);
        const nextPos = start + syntax.length;
        editor.setSelectionRange(nextPos, nextPos);
        updateStatusUi();
        scheduleDraftSync();
        flashStatusHint("截图已存入附件目录");
      }
    } catch (err) {
      reportFrontendLog("error", `paste_clipboard_image failed: ${String(err)}`);
      if (pasteEpoch === sessionEpoch) {
        flashStatusHint(`粘贴图片失败: ${String(err)}`, 3500);
      }
    }
  }
});

window.addEventListener("keydown", (e: KeyboardEvent) => {
  if (isComposing || e.isComposing || e.keyCode === 229) {
    return;
  }

  // 1. 若双链/标签补全菜单处于打开状态，优先拦截上下选择、确认与局部 Esc
  if (autocomplete.isOpen()) {
    if (e.key === "ArrowDown" && !e.shiftKey && !e.ctrlKey && !e.altKey) {
      e.preventDefault();
      autocomplete.moveSelection(1);
      return;
    }
    if (e.key === "ArrowUp" && !e.shiftKey && !e.ctrlKey && !e.altKey) {
      e.preventDefault();
      autocomplete.moveSelection(-1);
      return;
    }
    if ((e.key === "Enter" || e.key === "Tab") && !e.ctrlKey && !e.altKey) {
      e.preventDefault();
      autocomplete.confirmSelection(e.shiftKey);
      return;
    }
    if (e.key === "Escape" && !e.shiftKey && !e.ctrlKey && !e.altKey) {
      e.preventDefault();
      autocomplete.close();
      return;
    }
  }

  // 2. Ctrl+Shift+Enter：连续制卡（保存当前卡片并清空继续写下一张）
  if (e.ctrlKey && e.shiftKey && !e.altKey && e.key === "Enter") {
    e.preventDefault();
    void performArchive(false);
    return;
  }

  // 3. Ctrl+Enter 或 Ctrl+S：保存归档并关闭收起
  if (
    (e.ctrlKey && !e.shiftKey && !e.altKey && e.key === "Enter") ||
    (e.ctrlKey && !e.shiftKey && !e.altKey && e.key.toLowerCase() === "s")
  ) {
    e.preventDefault();
    void performArchive(true);
    return;
  }

  // 4. Esc（补全未打开时）：自动保存归档并关闭收起
  if (e.key === "Escape" && !e.shiftKey && !e.ctrlKey && !e.altKey) {
    e.preventDefault();
    void performArchive(true);
    return;
  }

  // 5. Alt+ArrowUp：草稿为空时唤回最近保存的一张卡片原地修订
  if (e.altKey && !e.ctrlKey && !e.shiftKey && e.key === "ArrowUp") {
    if (editor.value.trim().length === 0) {
      e.preventDefault();
      void performRecallLast();
      return;
    }
  }

  // 6. Ctrl+Tab：循环切换落盘子目录
  if (e.ctrlKey && e.key === "Tab") {
    e.preventDefault();
    cycleTargetDirectory();
    return;
  }

  // 7. Ctrl+Shift+P：切换窗口置顶
  if (e.ctrlKey && e.shiftKey && e.key.toLowerCase() === "p") {
    e.preventDefault();
    void toggleWindowPin();
    return;
  }

  // 8. Ctrl+Shift+Backspace：主动放弃当前草稿并关闭（不生成文件）
  if (e.ctrlKey && e.shiftKey && e.key === "Backspace") {
    e.preventDefault();
    void performDiscard();
    return;
  }
});

targetBtn.addEventListener("click", () => {
  cycleTargetDirectory();
  editor.focus();
});

pinBtn.addEventListener("click", () => {
  void toggleWindowPin();
});

async function bootstrap(): Promise<void> {
  const t0 = performance.now();
  const boot = await invoke<FrontendBootState>("get_initial_state");
  currentConfig = boot.config;
  targetIndex = boot.targetIndex;
  isRecallingLast = boot.isRecallingLast;
  hasLastArchived = boot.hasLastArchived;
  isPinned = boot.pinned;
  updateBackendDraftEpoch(boot.draftEpoch);

  applyUiConfig(boot.config.ui);
  if (boot.draftContent) {
    editor.value = boot.draftContent;
    editor.setSelectionRange(editor.value.length, editor.value.length);
  }
  updateStatusUi();
  editor.focus();
  reportFrontendLog("info", `Frontend UI bootstrapped in ${(performance.now() - t0).toFixed(1)}ms`);

  window.addEventListener("focus", () => {
    editor.focus();
  });

  await invoke("notify_frontend_ready");

  await listen<WindowActivatedPayload>("app:window-activated", (ev) => {
    isComposing = false;
    hasLastArchived = ev.payload.hasLastArchived;
    isRecallingLast = ev.payload.isRecallingLast;
    isPinned = ev.payload.pinned;
    updateBackendDraftEpoch(ev.payload.draftEpoch);
    updateStatusUi();
    requestAnimationFrame(() => {
      editor.focus();
    });
  });

  await listen<AppConfig>("app:config-updated", (ev) => {
    currentConfig = ev.payload;
    applyUiConfig(ev.payload.ui);
    updateStatusUi();
    flashStatusHint("配置已热重载");
  });

  await listen("app:request-archive-and-hide", () => {
    void performArchive(true);
  });
}

void bootstrap();
