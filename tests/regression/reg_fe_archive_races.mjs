import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import Module, { createRequire } from "node:module";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, "..", "..");

function makeClassList(initial = []) {
  const set = new Set(initial);
  return {
    add: (...cls) => cls.forEach((c) => set.add(c)),
    remove: (...cls) => cls.forEach((c) => set.delete(c)),
    contains: (c) => set.has(c),
    toggle: (c, force) => {
      if (force === undefined) {
        if (set.has(c)) { set.delete(c); return false; }
        set.add(c); return true;
      }
      if (force) set.add(c); else set.delete(c);
      return Boolean(force);
    },
  };
}

function makeStyle() {
  const props = new Map();
  return new Proxy(
    { setProperty: (k, v) => props.set(k, String(v)), getPropertyValue: (k) => props.get(k) ?? "" },
    {
      set(target, prop, value) { props.set(String(prop), String(value)); target[prop] = value; return true; },
      get(target, prop) { return prop in target ? target[prop] : (props.get(String(prop)) ?? ""); },
    }
  );
}

function makeElement(tag, id = "", initialClasses = []) {
  const listeners = new Map();
  const children = [];
  const el = {
    tagName: tag.toUpperCase(),
    id,
    value: "",
    textContent: "",
    title: "",
    selectionStart: 0,
    selectionEnd: 0,
    scrollLeft: 0,
    scrollTop: 0,
    clientWidth: 600,
    clientHeight: 300,
    offsetWidth: 280,
    offsetHeight: 160,
    offsetLeft: 20,
    offsetTop: 10,
    parentElement: null,
    className: "",
    classList: makeClassList(initialClasses),
    style: makeStyle(),
    children,
    setAttribute() {},
    removeAttribute() {},
    focus() {},
    scrollIntoView() {},
    setSelectionRange(s, e) { this.selectionStart = s; this.selectionEnd = e; },
    appendChild(child) { child.parentElement = this; children.push(child); return child; },
    querySelectorAll() { return []; },
    addEventListener(type, fn) {
      if (!listeners.has(type)) listeners.set(type, []);
      listeners.get(type).push(fn);
    },
    dispatchEvent(ev) {
      for (const fn of listeners.get(ev.type) ?? []) fn(ev);
    },
  };
  Object.defineProperty(el, "innerHTML", { get: () => "", set: (v) => { if (v === "") children.length = 0; } });
  return el;
}

const tmpOut = fs.mkdtempSync(path.join(os.tmpdir(), "zq_postfix_fe_"));
try {
  execFileSync(
    process.execPath,
    [
      path.join(REPO_ROOT, "node_modules/typescript/bin/tsc"),
      path.join(REPO_ROOT, "src/main.ts"),
      path.join(REPO_ROOT, "src/autocomplete.ts"),
      path.join(REPO_ROOT, "src/caret.ts"),
      "--outDir",
      tmpOut,
      "--module",
      "commonjs",
      "--moduleResolution",
      "node",
      "--target",
      "ES2022",
      "--lib",
      "ES2022,DOM,DOM.Iterable",
      "--esModuleInterop",
      "--skipLibCheck",
      "--strict",
    ],
    { stdio: "pipe" }
  );

  const container = makeElement("div", "editor-container");
  const editor = makeElement("textarea", "editor");
  const popup = makeElement("div", "autocomplete-popup", ["ac-popup", "hidden"]);
  const modeBadge = makeElement("span", "mode-badge", ["hidden"]);
  const statusHint = makeElement("span", "status-hint");
  container.appendChild(editor);
  container.appendChild(popup);

  const elements = new Map([
    ["editor", editor],
    ["autocomplete-popup", popup],
    ["target-btn", makeElement("button", "target-btn")],
    ["target-label", makeElement("span", "target-label")],
    ["pin-btn", makeElement("button", "pin-btn")],
    ["mode-badge", modeBadge],
    ["status-hint", statusHint],
    ["char-count", makeElement("span", "char-count")],
  ]);

  const winListeners = new Map();
  globalThis.document = {
    documentElement: makeElement("html"),
    body: makeElement("body"),
    getElementById: (id) => elements.get(id) ?? null,
    createElement: (tag) => makeElement(tag),
  };
  globalThis.window = {
    setTimeout: setTimeout.bind(globalThis),
    clearTimeout: clearTimeout.bind(globalThis),
    addEventListener(type, fn) {
      if (!winListeners.has(type)) winListeners.set(type, []);
      winListeners.get(type).push(fn);
    },
    dispatchEvent(ev) {
      for (const fn of winListeners.get(ev.type) ?? []) fn(ev);
    },
    getComputedStyle: () => ({ getPropertyValue: () => "16px" }),
  };
  globalThis.requestAnimationFrame = (cb) => { cb(0); return 0; };

  // Faithful model of Rust AppState (lib.rs + draft.rs + writer.rs)
  let backendEpoch = 0;
  let backendDraft = "";
  let backendActiveRecall = null;
  let backendLastArchived = { id: "card0", content: "Original Card 0" };
  let archiveCalls = [];
  let pendingArchiveResolver = null;
  let failNextArchive = false;
  let bootReadyResolve = null;
  const bootReady = new Promise((r) => { bootReadyResolve = r; });

  const mockInvoke = async (cmd, args) => {
    if (cmd === "get_initial_state") {
      return {
        config: {
          vault_dir: "D:\\Vault",
          targets: [{ name: "闪念盒", path: "00-Inbox" }],
          ui: { theme: "system", width: 640, height: 360, font_family: "Segoe UI", font_size: 16, always_on_top_default: true },
        },
        draftContent: backendDraft,
        targetIndex: 0,
        isRecallingLast: false,
        hasLastArchived: true,
        pinned: true,
        draftEpoch: backendEpoch,
      };
    }
    if (cmd === "notify_frontend_ready") {
      bootReadyResolve();
      return null;
    }
    if (cmd === "sync_draft") {
      if (typeof args.epoch === "number" && args.epoch !== backendEpoch) {
        return false; // Dropped stale sync_draft (lib.rs:60-66)
      }
      backendDraft = args.content;
      return true;
    }
    if (cmd === "recall_last_card") {
      if (backendDraft.trim().length > 0) {
        throw "当前草稿非空，仅在空白编辑框下可唤回上一张卡片";
      }
      backendActiveRecall = { ...backendLastArchived };
      backendDraft = backendActiveRecall.content;
      backendEpoch++;
      return {
        content: backendActiveRecall.content,
        targetIndex: 0,
        filename: `${backendActiveRecall.id}.md`,
        draftEpoch: backendEpoch,
      };
    }
    if (cmd === "archive_card") {
      archiveCalls.push(args);
      return new Promise((resolve, reject) => {
        pendingArchiveResolver = () => {
          if (failNextArchive) {
            failNextArchive = false;
            reject("Simulated disk error");
            return;
          }
          if (backendActiveRecall) {
            backendLastArchived = { id: backendActiveRecall.id, content: args.content };
            backendActiveRecall = null;
          } else {
            backendLastArchived = { id: `card_${archiveCalls.length}`, content: args.content };
          }
          backendDraft = "";
          backendEpoch++;
          resolve({
            outcome: {
              status: "saved",
              file_path: `D:\\Vault\\00-Inbox\\${backendLastArchived.id}.md`,
              filename: `${backendLastArchived.id}.md`,
              updated_existing: false,
            },
            hasLastArchived: true,
            draftEpoch: backendEpoch,
          });
        };
      });
    }
    return null;
  };

  const origLoad = Module._load;
  Module._load = function (request, parent, isMain) {
    if (request === "@tauri-apps/api/core") return { invoke: mockInvoke };
    if (request === "@tauri-apps/api/event") return { listen: async () => () => {} };
    return origLoad.call(this, request, parent, isMain);
  };

  const req = createRequire(import.meta.url);
  req(path.join(tmpOut, "main.js"));
  await bootReady;
  await new Promise((r) => setTimeout(r, 10));

  const failures = [];

  // Case 1: Alt+ArrowUp while archive_card is in flight
  editor.value = "Card 1";
  editor.setSelectionRange(6, 6);
  globalThis.window.dispatchEvent({
    type: "keydown",
    key: "Enter",
    ctrlKey: true,
    shiftKey: true,
    altKey: false,
    isComposing: false,
    keyCode: 13,
    preventDefault() {},
  });
  assert.ok(pendingArchiveResolver, "Expected archive_card in flight");
  assert.equal(editor.value, "", "performArchive cleared editor immediately");

  globalThis.window.dispatchEvent({
    type: "keydown",
    key: "ArrowUp",
    altKey: true,
    ctrlKey: false,
    shiftKey: false,
    isComposing: false,
    keyCode: 38,
    preventDefault() {},
  });
  await new Promise((r) => setTimeout(r, 10));

  pendingArchiveResolver();
  pendingArchiveResolver = null;
  await new Promise((r) => setTimeout(r, 10));

  if (backendLastArchived.id === "card0" && backendLastArchived.content === "Card 1") {
    failures.push(
      `Case 1 (Alt+Up during isArchiving): recall_last_card ran while archive_card was in flight, causing archive_card('Card 1') to overwrite 'Original Card 0' in card0.md!`
    );
  }

  // Case 2: Typing during slow archive_card (>600ms debounce) -> crash draft lost on backend
  backendActiveRecall = null;
  backendDraft = "";
  editor.value = "Card 1B";
  globalThis.window.dispatchEvent({
    type: "keydown",
    key: "Enter",
    ctrlKey: true,
    shiftKey: true,
    altKey: false,
    isComposing: false,
    keyCode: 13,
    preventDefault() {},
  });
  assert.ok(pendingArchiveResolver, "Expected second archive_card in flight");

  editor.value = "Card 2 unsaved";
  editor.dispatchEvent({ type: "input" });

  await new Promise((r) => setTimeout(r, 650));
  pendingArchiveResolver();
  pendingArchiveResolver = null;
  await new Promise((r) => setTimeout(r, 20));

  if (editor.value === "Card 2 unsaved" && backendDraft === "") {
    failures.push(
      `Case 2 (Typing during slow archive_card): sync_draft fired before archive_card finished and got wiped by complete_archive; frontend never re-synced 'Card 2 unsaved', leaving backend crash draft EMPTY!`
    );
  }

  // Case 3: Pressing Esc after typing new card while previous archive_card is still in flight
  const callsBeforeEsc = archiveCalls.length;
  editor.value = "Card 3";
  globalThis.window.dispatchEvent({
    type: "keydown",
    key: "Enter",
    ctrlKey: true,
    shiftKey: true,
    altKey: false,
    isComposing: false,
    keyCode: 13,
    preventDefault() {},
  });
  assert.ok(pendingArchiveResolver, "Expected third archive_card in flight");

  editor.value = "Card 4 typed fast";
  globalThis.window.dispatchEvent({
    type: "keydown",
    key: "Escape",
    ctrlKey: false,
    shiftKey: false,
    altKey: false,
    isComposing: false,
    keyCode: 27,
    preventDefault() {},
  });

  pendingArchiveResolver();
  pendingArchiveResolver = null;
  await new Promise((r) => setTimeout(r, 20));

  if (archiveCalls.length === callsBeforeEsc + 1 && editor.value === "Card 4 typed fast") {
    failures.push(
      `Case 3 (Esc during isArchiving): Esc to archive 'Card 4 typed fast' and hide was silently dropped because isArchiving was still true!`
    );
  }

  // Drain queued Card 4 archive before starting Case 4
  while (pendingArchiveResolver) {
    const resolveQueued = pendingArchiveResolver;
    pendingArchiveResolver = null;
    resolveQueued();
    await new Promise((r) => setTimeout(r, 15));
  }

  // Case 4: Failed recall archive when user typed new content in the meantime loses isRecallingLast flag!
  editor.value = "";
  globalThis.window.dispatchEvent({
    type: "keydown",
    key: "ArrowUp",
    altKey: true,
    ctrlKey: false,
    shiftKey: false,
    isComposing: false,
    keyCode: 38,
    preventDefault() {},
  });
  await new Promise((r) => setTimeout(r, 10));
  assert.equal(modeBadge.classList.contains("hidden"), false, "Should be in recall mode");

  failNextArchive = true;
  editor.value = "Edited recalled card";
  globalThis.window.dispatchEvent({
    type: "keydown",
    key: "Enter",
    ctrlKey: true,
    shiftKey: true,
    altKey: false,
    isComposing: false,
    keyCode: 13,
    preventDefault() {},
  });
  assert.ok(pendingArchiveResolver, "Expected failing archive_card in flight");

  editor.value = "Next note";
  editor.dispatchEvent({ type: "input" });

  pendingArchiveResolver();
  pendingArchiveResolver = null;
  await new Promise((r) => setTimeout(r, 20));

  if (backendActiveRecall !== null && modeBadge.classList.contains("hidden")) {
    failures.push(
      `Case 4 (Failed recall archive with new typing): backend still has active_recall=${JSON.stringify(backendActiveRecall.id)}, but catch branch left isRecallingLast=false (modeBadge hidden)!`
    );
  }

  assert.equal(failures.length, 0, failures.join(" | "));
} finally {
  fs.rmSync(tmpOut, { recursive: true, force: true });
}
