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
    querySelectorAll(selector) {
      if (selector === ".ac-item") return children.filter((c) => c.className.split(/\s+/).includes("ac-item"));
      return [];
    },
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

const tmpOut = fs.mkdtempSync(path.join(os.tmpdir(), "zq_fe_race_"));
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
  container.clientWidth = 638;
  container.clientHeight = 320;
  const editor = makeElement("textarea", "editor");
  const popup = makeElement("div", "autocomplete-popup", ["ac-popup", "hidden"]);
  container.appendChild(editor);
  container.appendChild(popup);

  const elements = new Map([
    ["editor", editor],
    ["autocomplete-popup", popup],
    ["target-btn", makeElement("button", "target-btn")],
    ["target-label", makeElement("span", "target-label")],
    ["pin-btn", makeElement("button", "pin-btn")],
    ["mode-badge", makeElement("span", "mode-badge", ["hidden"])],
    ["status-hint", makeElement("span", "status-hint")],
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

  let resolveSearch = null;
  let bootReadyResolve = null;
  const bootReady = new Promise((r) => { bootReadyResolve = r; });

  const mockInvoke = async (cmd) => {
    if (cmd === "get_initial_state") {
      return {
        config: {
          vault_dir: "D:\\Vault",
          targets: [{ name: "闪念盒", path: "00-Inbox" }],
          ui: { theme: "system", width: 640, height: 360, font_family: "Segoe UI", font_size: 16, always_on_top_default: true },
        },
        draftContent: "",
        targetIndex: 0,
        isRecallingLast: false,
        hasLastArchived: false,
        pinned: true,
      };
    }
    if (cmd === "notify_frontend_ready") { bootReadyResolve(); return null; }
    if (cmd === "search_cards") {
      return new Promise((resolve) => {
        resolveSearch = () => resolve([
          { stem: "20261128-Conway", display_title: "康威定律", rel_path: "00-Inbox/20261128-Conway.md" },
        ]);
      });
    }
    if (cmd === "archive_card") {
      return {
        outcome: { status: "saved", file_path: "D:\\Vault\\00-Inbox\\card1.md", filename: "card1.md", updated_existing: false },
        hasLastArchived: true,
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

  const failures = [];

  // Scenario A: User types `[[con`, then immediately closes `]]` before search_cards IPC returns
  editor.value = "[[con";
  editor.setSelectionRange(5, 5);
  editor.dispatchEvent({ type: "input" });
  const firstSearch = resolveSearch;
  resolveSearch = null;
  assert.ok(firstSearch, "Expected search_cards IPC for '[[con'");

  editor.value = "[[con]]";
  editor.setSelectionRange(7, 7);
  editor.dispatchEvent({ type: "input" }); // detectTrigger returns null -> calls close()
  assert.equal(popup.classList.contains("hidden"), true);

  firstSearch();
  await new Promise((r) => setTimeout(r, 10));
  if (!popup.classList.contains("hidden")) {
    failures.push("Case A: Stale search_cards response resurrected popup after ']]' closed the wikilink");
  }

  // Scenario B: User types `[[con`, then presses Ctrl+Shift+Enter (archive & continue) before IPC returns
  resolveSearch = null;
  editor.value = "[[con";
  editor.setSelectionRange(5, 5);
  editor.dispatchEvent({ type: "input" });
  const secondSearch = resolveSearch;
  assert.ok(secondSearch, "Expected search_cards IPC for second '[[con'");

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
  await new Promise((r) => setTimeout(r, 10));
  assert.equal(editor.value, "");

  secondSearch();
  await new Promise((r) => setTimeout(r, 10));
  if (!popup.classList.contains("hidden")) {
    // Pressing Enter in the empty new card now inserts the stale wikilink!
    globalThis.window.dispatchEvent({
      type: "keydown",
      key: "Enter",
      ctrlKey: false,
      shiftKey: false,
      altKey: false,
      isComposing: false,
      keyCode: 13,
      preventDefault() {},
    });
    failures.push(
      `Case B: Stale search_cards response resurrected popup after Ctrl+Shift+Enter archive; subsequent Enter corrupted next card editor.value=${JSON.stringify(editor.value)}`
    );
  }

  assert.equal(failures.length, 0, failures.join(" | "));
} finally {
  fs.rmSync(tmpOut, { recursive: true, force: true });
}
