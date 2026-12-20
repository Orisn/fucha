"use strict";

// Fucha standalone browser handoff. This extension has no host permissions and never requests
// cookies, passwords, page contents, or browser profile files. It transfers only a public HTTP(S)
// download address and a sanitized file name to Fucha's own native host.
const api = globalThis.chrome;
const HOST = "com.fucha.download_link";
const VERSION = 2;
const MENU_ID = "offer-link-to-fucha";
// The native host itself times out within ~14 seconds (heartbeat + receipt + lock grace). Wait a
// little longer here so a slow but valid host decision still wins; a hung host falls back cleanly.
const HOST_TIMEOUT_MS = 15000;
const action = api.action;

function safeUrl(raw) {
  if (typeof raw !== "string" || raw.trim() !== raw || /[\u0000-\u001f\u007f]/.test(raw)) return null;
  let url;
  try {
    url = new URL(raw);
  } catch {
    return null;
  }
  if (!["http:", "https:"].includes(url.protocol) || !url.hostname || url.username || url.password) return null;
  url.hash = "";
  return url.href;
}

function safeFilename(item, url) {
  const raw = typeof item?.filename === "string" ? item.filename : "";
  const base = raw.split(/[\\/]/).pop() || "";
  const cleaned = Array.from(base.replace(/[\u0000-\u001f\u007f]/g, "").replace(/[. ]+$/g, ""))
    .slice(0, 180)
    .join("");
  if (cleaned && cleaned !== "." && cleaned !== "..") return cleaned;
  try {
    const tail = new URL(url).pathname.split("/").pop() || "";
    return Array.from(decodeURIComponent(tail).replace(/[\u0000-\u001f\u007f]/g, "").replace(/[. ]+$/g, ""))
      .slice(0, 180)
      .join("");
  } catch {
    return "";
  }
}

function showStatus(accepted, reason = "") {
  if (!action) return;
  try {
    Promise.resolve(action.setBadgeBackgroundColor?.({ color: accepted ? "#2E7D32" : "#C42B1C" })).catch(() => {});
    Promise.resolve(action.setBadgeText?.({ text: accepted ? "OK" : "!" })).catch(() => {});
    Promise.resolve(action.setTitle?.({
      title: accepted
        ? "已交给浮槎，浏览器下载已取消"
        : reason || "未接管；下载继续由浏览器完成",
    })).catch(() => {});
  } catch {
    // A browser without an action button still downloads normally.
  }
}

function sendOffer(url, filename) {
  return new Promise((resolve) => {
    let settled = false;
    const finish = (accepted) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      resolve(accepted);
    };
    const timer = setTimeout(() => finish(false), HOST_TIMEOUT_MS);
    const message = { version: VERSION, action: "download", url };
    if (filename) message.filename = filename;
    try {
      api.runtime.sendNativeMessage(HOST, message, (reply) => {
        const error = api.runtime.lastError;
        finish(!error && reply?.version === VERSION && reply.ok === true);
      });
    } catch {
      finish(false);
    }
  });
}

function cancelAcceptedDownload(id, done) {
  let completed = false;
  const finish = () => {
    if (completed) return;
    completed = true;
    done();
  };
  try {
    api.downloads.cancel(id, () => {
      const error = api.runtime.lastError;
      if (error) {
        // The browser kept the download. Never erase it, and let onDeterminingFilename fall back
        // to the browser's own filename so the user still receives the file.
        showStatus(false, "浏览器取消下载失败；下载继续由浏览器完成");
        finish();
        return;
      }
      // The core accepted and the browser cancelled. Resolve onDeterminingFilename exactly once
      // before erasing the cancelled entry so the pending callback is never orphaned.
      finish();
      try {
        api.downloads.erase({ id }, () => {
          // Read lastError so Chrome does not log an unchecked runtime error.
          void api.runtime.lastError;
        });
      } catch {
        // The item may already be gone; the download is still cancelled.
      }
    });
  } catch {
    showStatus(false, "浏览器取消下载失败；下载继续由浏览器完成");
    finish();
  }
}

api.runtime.onInstalled.addListener(() => {
  try {
    api.contextMenus.create({ id: MENU_ID, title: "将此链接交给浮槎", contexts: ["link"] }, () => {
      void api.runtime.lastError;
    });
  } catch {
    // Duplicate menu creation after an extension reload is harmless.
  }
});

// Chromium pauses here before any file bytes are written. Every branch invokes suggest() exactly
// once: the browser download continues unless Fucha's core explicitly accepted and cancel
// succeeded. A missing host, refusal, native error or timeout always falls back to the browser.
api.downloads.onDeterminingFilename.addListener((item, suggest) => {
  let suggested = false;
  const suggestOnce = () => {
    if (suggested) return;
    suggested = true;
    try {
      suggest();
    } catch {
      // A closed download may reject the callback; it must still only be attempted once.
    }
  };
  const url = safeUrl(item.finalUrl || item.url);
  if (!url || item.incognito || item.state === "complete") {
    suggestOnce();
    return false;
  }
  const filename = safeFilename(item, url);
  sendOffer(url, filename).then((accepted) => {
    if (!accepted) {
      suggestOnce();
      showStatus(false);
      return;
    }
    showStatus(true);
    cancelAcceptedDownload(item.id, suggestOnce);
  }).catch(() => {
    suggestOnce();
    showStatus(false, "浮槎暂不可用；下载继续由浏览器完成");
  });
  return true;
});

api.contextMenus.onClicked.addListener((info) => {
  if (info.menuItemId !== MENU_ID) return;
  const url = safeUrl(info.linkUrl);
  if (!url) return;
  sendOffer(url, "").then((accepted) => showStatus(accepted));
});
