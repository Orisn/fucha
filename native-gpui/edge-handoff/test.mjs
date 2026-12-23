import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import vm from "node:vm";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const manifest = JSON.parse(fs.readFileSync(path.join(here, "manifest.json"), "utf8"));
const source = fs.readFileSync(path.join(here, "background.js"), "utf8");

assert.deepEqual(manifest.permissions, ["downloads", "nativeMessaging", "contextMenus"]);
assert.equal(manifest.host_permissions, undefined);
assert.ok(!source.includes("chrome.cookies"));
assert.ok(!source.includes("Cookie"));

function harness() {
  let nextTimer = 1;
  const timers = new Map();
  const state = {
    native: [],
    paused: [], resumed: [], pauseError: false, resumeError: false,
    cancelled: [],
    erased: [],
    suggested: 0,
    badges: [],
    titles: [],
    events: [],
    reply: null,
    nativeError: false,
    nativeNeverResponds: false,
    cancelError: false,
    cancelThrows: false,
    timerDelays: [],
    onDetermining: null,
    onMenu: null,
    onInstalled: null,
  };
  const setTimeoutFake = (fn, ms) => {
    const id = nextTimer++;
    timers.set(id, { fn, ms });
    state.timerDelays.push(ms);
    return id;
  };
  const clearTimeoutFake = (id) => {
    timers.delete(id);
  };
  state.pendingTimers = () => timers.size;
  state.runTimers = () => {
    for (const [id, timer] of [...timers]) {
      if (timers.delete(id)) timer.fn();
    }
  };
  const chrome = {
    runtime: {
      lastError: null,
      onInstalled: { addListener(fn) { state.onInstalled = fn; } },
      sendNativeMessage(host, message, callback) {
        state.native.push({ host, message, callback });
        if (state.nativeNeverResponds) return;
        queueMicrotask(() => {
          chrome.runtime.lastError = state.nativeError ? { message: "host unavailable" } : null;
          try {
            callback(state.reply);
          } finally {
            chrome.runtime.lastError = null;
          }
        });
      },
    },
    contextMenus: {
      create() {},
      onClicked: { addListener(fn) { state.onMenu = fn; } },
    },
    downloads: {
      onDeterminingFilename: {
        addListener(fn) { state.onDetermining = fn; },
      },
      pause(id, callback) {
        state.paused.push(id);
        chrome.runtime.lastError = state.pauseError ? {message:"cannot reserve"} : null;
        try { callback(); } finally { chrome.runtime.lastError=null; }
      },
      resume(id, callback) {
        state.resumed.push(id);
        chrome.runtime.lastError = state.resumeError ? {message:"cannot resume"} : null;
        try { callback(); } finally { chrome.runtime.lastError=null; }
      },
      cancel(id, callback) {
        state.events.push(`cancel:${id}`);
        state.cancelled.push(id);
        if (state.cancelThrows) throw new Error("cancel threw");
        queueMicrotask(() => {
          chrome.runtime.lastError = state.cancelError ? { message: "cannot cancel" } : null;
          try {
            callback?.();
          } finally {
            chrome.runtime.lastError = null;
          }
        });
      },
      erase(query, callback) {
        state.events.push(`erase:${query.id}`);
        state.erased.push(query.id);
        queueMicrotask(() => {
          try {
            callback?.();
          } finally {
            chrome.runtime.lastError = null;
          }
        });
      },
    },
    action: {
      setBadgeBackgroundColor() { return Promise.resolve(); },
      setBadgeText({ text }) { state.badges.push(text); return Promise.resolve(); },
      setTitle({ title }) { state.titles.push(title); return Promise.resolve(); },
    },
  };
  vm.runInNewContext(source, {
    chrome,
    URL,
    Promise,
    Array,
    decodeURIComponent,
    console,
    setTimeout: setTimeoutFake,
    clearTimeout: clearTimeoutFake,
  });
  return state;
}

const flush = async () => {
  for (let i = 0; i < 4; i++) await new Promise((resolve) => setImmediate(resolve));
};
const item = (overrides = {}) => ({
  id: 7,
  url: "https://example.invalid/download/archive.zip#private",
  finalUrl: "https://example.invalid/download/archive.zip#private",
  filename: "C:\\Users\\private\\archive.zip",
  incognito: false,
  danger: "safe",
  state: "in_progress",
  ...overrides,
});
const suggestCounter = (state) => () => {
  state.suggested++;
  state.events.push("suggest");
};

// Resolve the filename before cancellation, and erase after cancellation succeeds.
{
  const s = harness();
  s.reply = { version: 2, ok: true, result: "accepted" };
  const suggest = suggestCounter(s);
  assert.equal(s.onDetermining(item(), suggest), true);
  await flush();
  assert.equal(s.native.length, 1);
  assert.equal(s.native[0].host, "com.fucha.download_link");
  assert.deepEqual(Object.keys(s.native[0].message).sort(), ["action", "filename", "url", "version"]);
  assert.equal(s.native[0].message.filename, "archive.zip");
  assert.equal(s.native[0].message.url, "https://example.invalid/download/archive.zip");
  assert.equal(s.suggested, 1);
  assert.deepEqual(s.cancelled, [7]);
  assert.deepEqual(s.erased, [7]);
  assert.deepEqual(s.events, ["suggest", "cancel:7", "erase:7"]);
  assert.equal(s.pendingTimers(), 0);
  assert.equal(s.badges.at(-1), "OK");
}

// Cancellation failure: fallback with exactly one suggest, and never erase the browser item.
{
  const s = harness();
  s.reply = { version: 2, ok: true, result: "accepted" };
  s.cancelError = true;
  const suggest = suggestCounter(s);
  assert.equal(s.onDetermining(item({ id: 10 }), suggest), true);
  await flush();
  assert.equal(s.suggested, 1);
  assert.deepEqual(s.cancelled, [10]);
  assert.deepEqual(s.erased, []);
  assert.deepEqual(s.events, ["suggest", "cancel:10"]);
  assert.equal(s.badges.at(-1), "!");
  assert.match(s.titles.at(-1), /不要重复恢复/);
}

// Synchronous cancel failure also falls back once and leaves the download untouched.
{
  const s = harness();
  s.reply = { version: 2, ok: true, result: "accepted" };
  s.cancelThrows = true;
  const suggest = suggestCounter(s);
  assert.equal(s.onDetermining(item({ id: 11 }), suggest), true);
  await flush();
  assert.equal(s.suggested, 1);
  assert.deepEqual(s.cancelled, [11]);
  assert.deepEqual(s.erased, []);
  assert.equal(s.badges.at(-1), "!");
}

// Rejected/unavailable host: browser continues with exactly one suggest and no cancel.
{
  const s = harness();
  s.reply = { version: 2, ok: false, result: "unavailable" };
  const suggest = suggestCounter(s);
  assert.equal(s.onDetermining(item({ id: 8 }), suggest), true);
  await flush();
  assert.equal(s.suggested, 1);
  assert.deepEqual(s.cancelled, []);
  assert.deepEqual(s.erased, []);
  assert.equal(s.pendingTimers(), 0);
  assert.equal(s.badges.at(-1), "!");
}

// Native host launch error: browser continues with exactly one suggest.
{
  const s = harness();
  s.nativeError = true;
  const suggest = suggestCounter(s);
  assert.equal(s.onDetermining(item({ id: 9 }), suggest), true);
  await flush();
  assert.equal(s.suggested, 1);
  assert.deepEqual(s.cancelled, []);
  assert.deepEqual(s.erased, []);
  assert.equal(s.pendingTimers(), 0);
}

// Hung host: the extension timeout falls back exactly once, cancels nothing, and ignores any
// late native receipt after the browser has resumed.
{
  const s = harness();
  s.nativeNeverResponds = true;
  const suggest = suggestCounter(s);
  assert.equal(s.onDetermining(item({ id: 12 }), suggest), true);
  await flush();
  assert.equal(s.suggested, 0);
  assert.deepEqual(s.timerDelays, [27000]);
  assert.equal(s.pendingTimers(), 1);
  s.runTimers();
  await flush();
  assert.equal(s.suggested, 1);
  assert.deepEqual(s.cancelled, []);
  assert.deepEqual(s.erased, []);
  assert.equal(s.pendingTimers(), 0);
  assert.equal(s.badges.at(-1), "!");

  s.native[0].callback({ version: 2, ok: true, result: "accepted" });
  await flush();
  assert.equal(s.suggested, 1);
  assert.deepEqual(s.cancelled, []);
  assert.deepEqual(s.erased, []);
}

// Non-web, credential-bearing, incognito or already complete downloads stay with the browser,
// and each synchronous branch calls suggest exactly once.
{
  const s = harness();
  const bad = [
    item({ url: "file:///secret", finalUrl: "file:///secret" }),
    item({ url: "https://user:pass@example.invalid/secret", finalUrl: "https://user:pass@example.invalid/secret" }),
    item({ incognito: true }),
    item({ danger: "asyncScanning" }),
    item({ danger: "file" }),
    item({ state: "complete" }),
  ];
  for (const badItem of bad) {
    const suggest = suggestCounter(s);
    const before = s.suggested;
    assert.equal(s.onDetermining(badItem, suggest), false);
    assert.equal(s.suggested, before + 1);
  }
  assert.equal(s.native.length, 0);
  assert.deepEqual(s.cancelled, []);
  assert.equal(s.pendingTimers(), 0);
}

// Cropped context menu remains an explicit link handoff without reading page data.
{
  const s = harness();
  s.reply = { version: 2, ok: true, result: "accepted" };
  assert.equal(typeof s.onMenu, "function");
  s.onMenu({ menuItemId: "offer-link-to-fucha", linkUrl: "https://example.invalid/a.pdf#x" });
  await flush();
  assert.equal(s.native[0].message.url, "https://example.invalid/a.pdf");
  assert.equal(s.native[0].message.filename, undefined);
  assert.equal(s.badges.at(-1), "OK");
  assert.equal(s.pendingTimers(), 0);
}

// Reentry for one browser ID has one admission and one cancel; different user gestures are distinct.
{
  const s = harness();
  s.nativeNeverResponds = true;
  s.onDetermining(item(), suggestCounter(s));
  s.onDetermining(item(), suggestCounter(s));
  await flush();
  assert.equal(s.native.length, 1);
  s.native[0].callback({ version: 2, ok: true, result: "accepted" });
  await flush();
  assert.equal(s.suggested, 2);
  assert.deepEqual(s.events, ["suggest", "suggest", "cancel:7", "erase:7"]);
}
{
  const s = harness();
  s.onMenu({menuItemId:"offer-link-to-fucha", linkUrl:"https://example.invalid/private"}, {incognito:true});
  assert.equal(s.native.length, 0);
}
{
  const s = harness();
  s.reply = {version:2,ok:true,result:"unavailable"};
  s.onDetermining(item(), suggestCounter(s));
  await flush();
  assert.equal(s.suggested,1);
  assert.deepEqual(s.cancelled,[]);
}
console.log("fucha browser extension handoff tests passed");

// Losing the reservation cannot start a second copy. No implicit restart on user cancellation.
{
  const s=harness(); s.pauseError=true; s.onDetermining(item(),suggestCounter(s)); await flush();
  assert.equal(s.native.length,0); assert.equal(s.suggested,1); assert.equal(s.resumed.length,0);
}
{
  const s=harness(); s.reply={version:2,ok:false,result:"refused"};
  s.onDetermining(item(),suggestCounter(s)); await flush();
  assert.deepEqual(s.paused,[7]); assert.deepEqual(s.resumed,[7]); assert.deepEqual(s.cancelled,[]);
}
{
  const s=harness(); s.reply={version:2,ok:true,result:"accepted"}; s.cancelError=true;
  s.onDetermining(item(),suggestCounter(s)); await flush();
  assert.deepEqual(s.paused,[7]); assert.equal(s.resumed.length,0); assert.equal(s.erased.length,0);
}
