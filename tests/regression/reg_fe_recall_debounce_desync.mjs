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

const tmpOut = fs.mkdtempSync(path.join(os.tmpdir(), "zq_fe_recall_"));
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

  // Faithful model of Rust AppState.draft (src-tauri/src/draft.rs:131-141)
  let backendDraftContent = "previously synced draft";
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
        draftContent: backendDraftContent,
        targetIndex: 0,
        isRecallingLast: false,
        hasLastArchived: true,
        pinned: true,
      };
    }
    if (cmd === "notify_frontend_ready") {
      bootReadyResolve();
      return null;
    }
    if (cmd === "sync_draft") {
      backendDraftContent = args.content;
      return null;
    }
    if (cmd === "recall_last_card") {
      // Exact precondition from src-tauri/src/draft.rs:132-134
      if (backendDraftContent.trim().length > 0) {
        throw "当前草稿非空，仅在空白编辑框下可唤回上一张卡片";
      }
      return {
        content: "Last archived card body",
        targetIndex: 0,
        filename: "20261128-Last.md",
      };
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

  // Step 1: User clears the editor text (select all + backspace)
  editor.value = "";
  editor.setSelectionRange(0, 0);
  editor.dispatchEvent({ type: "input" });

  // Step 2: Within 50ms (< 600ms debounce), user presses Alt+ArrowUp to recall last card
  await new Promise((r) => setTimeout(r, 50));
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
  await new Promise((r) => setTimeout(r, 20));

  // Should have flushed empty draft before recall_last_card and entered recall mode!
  assert.equal(
    editor.value,
    "Last archived card body",
    `Alt+Up failed within 600ms debounce window because sync_draft was not flushed before recall_last_card! statusHint='${statusHint.textContent}', backendDraftContent='${backendDraftContent}'`
  );
  assert.equal(modeBadge.classList.contains("hidden"), false, "Expected recall mode badge visible");
} finally {
  fs.rmSync(tmpOut, { recursive: true, force: true });
}
