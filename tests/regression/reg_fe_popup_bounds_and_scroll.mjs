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
    clientWidth: 378,
    clientHeight: 320,
    offsetWidth: 400, // within CSS .ac-popup max-width: 420px (src/styles.css:149)
    offsetHeight: 160,
    offsetLeft: 18,
    offsetTop: 6,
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

const tmpOut = fs.mkdtempSync(path.join(os.tmpdir(), "zq_fe_bounds_"));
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

  // Window resized to tauri.conf.json minWidth=380 -> container clientWidth=378
  const container = makeElement("div", "editor-container");
  container.clientWidth = 378;
  container.clientHeight = 320;
  const editor = makeElement("textarea", "editor");
  editor.clientWidth = 372;
  const popup = makeElement("div", "autocomplete-popup", ["ac-popup", "hidden"]);
  popup.offsetWidth = 400; // <= 420px CSS max-width
  popup.offsetHeight = 160;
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
    createElement: (tag) => {
      const child = makeElement(tag);
      // Mirror div marker sits at line 1 padding-left=18, padding-top=6
      if (tag === "span") {
        child.offsetLeft = 18;
        child.offsetTop = 6;
      }
      return child;
    },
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
    getComputedStyle: () => ({
      getPropertyValue: (prop) => (prop === "line-height" ? "25.92px" : prop === "font-size" ? "16px" : "0px"),
    }),
  };
  globalThis.requestAnimationFrame = (cb) => { cb(0); return 0; };

  let searchCalls = 0;
  let bootReadyResolve = null;
  const bootReady = new Promise((r) => { bootReadyResolve = r; });

  const mockInvoke = async (cmd) => {
    if (cmd === "get_initial_state") {
      return {
        config: {
          vault_dir: "D:\\Vault",
          targets: [{ name: "闪念盒", path: "00-Inbox" }],
          ui: { theme: "system", width: 380, height: 360, font_family: "Segoe UI", font_size: 16, always_on_top_default: true },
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
      searchCalls++;
      return [
        { stem: "card1", display_title: "Card One", rel_path: "c1.md" },
        { stem: "card2", display_title: "Card Two", rel_path: "c2.md" },
        { stem: "card3", display_title: "Card Three", rel_path: "c3.md" },
      ];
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

  // Step 1: Open autocomplete on line 1, move selection down twice (selectedIndex = 2)
  editor.value = "[[c";
  editor.setSelectionRange(3, 3);
  editor.dispatchEvent({ type: "input" });
  await new Promise((r) => setTimeout(r, 10));

  globalThis.window.dispatchEvent({
    type: "keydown",
    key: "ArrowDown",
    ctrlKey: false,
    shiftKey: false,
    altKey: false,
    isComposing: false,
    keyCode: 40,
    preventDefault() {},
  });
  globalThis.window.dispatchEvent({
    type: "keydown",
    key: "ArrowDown",
    ctrlKey: false,
    shiftKey: false,
    altKey: false,
    isComposing: false,
    keyCode: 40,
    preventDefault() {},
  });

  const rowsBeforeScroll = popup.querySelectorAll(".ac-item");
  assert.equal(rowsBeforeScroll[2].classList.contains("selected"), true, "Expected 3rd item selected before scroll");
  const callsBeforeScroll = searchCalls;

  // Step 2: Verify popup max-width clamp & horizontal bounds at minWidth=380 (container.clientWidth=378)
  const leftPx = parseInt(popup.style.left, 10);
  const maxWidthPx = parseInt(popup.style.maxWidth, 10);
  const renderedWidth = Number.isFinite(maxWidthPx) ? Math.min(popup.offsetWidth, maxWidthPx) : popup.offsetWidth;
  const failures = [];
  if (!Number.isFinite(maxWidthPx) || maxWidthPx > container.clientWidth - 16) {
    failures.push(`Popup missing responsive maxWidth clamp at minWidth=380: maxWidth='${popup.style.maxWidth}', containerW=${container.clientWidth}`);
  }
  if (leftPx + renderedWidth > container.clientWidth) {
    failures.push(`Popup overflows right window boundary at minWidth=380: left=${leftPx} + renderedWidth=${renderedWidth} > containerW=${container.clientWidth}`);
  }

  // Step 3: User scrolls editor down so line-1 anchor scrolls off top (scrollTop = 200)
  editor.scrollTop = 200;
  editor.dispatchEvent({ type: "scroll" });
  await new Promise((r) => setTimeout(r, 10));

  const topAfterScroll = parseInt(popup.style.top, 10);
  const rowsAfterScroll = popup.querySelectorAll(".ac-item");

  if (topAfterScroll < 0) {
    failures.push(`Popup flew off top of viewport with negative top='${popup.style.top}' while remaining open!`);
  }
  if (!rowsAfterScroll[2].classList.contains("selected")) {
    failures.push(`Scroll event reset user's selectedIndex from 2 back to 0 and triggered redundant IPC (searchCalls: ${callsBeforeScroll} -> ${searchCalls})!`);
  }

  assert.equal(failures.length, 0, failures.join(" | "));
} finally {
  fs.rmSync(tmpOut, { recursive: true, force: true });
}
