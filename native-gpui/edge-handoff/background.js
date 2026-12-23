"use strict";

// Fucha standalone browser handoff. This extension has no host permissions and never requests
// cookies, passwords, page contents, or browser profile files. It transfers only a public HTTP(S)
// download address and a sanitized file name to Fucha's own native host.
const api = globalThis.chrome;
const HOST = "com.fucha.download_link";
const VERSION = 2;
const MENU_ID = "offer-link-to-fucha";
// Includes bounded native admission, one cold start, receipt and cancellation grace.
const HOST_TIMEOUT_MS = 27000;
const offersByDownloadId = new Map();
const FALLBACK = Object.freeze({
  unavailable: "浮槎未就绪或未允许后台唤起；下载继续由浏览器完成",
  refused: "浮槎未接受此下载；下载继续由浏览器完成",
  host_error: "浏览器未能连接浮槎宿主；下载继续由浏览器完成",
  timeout: "等待浮槎超时；下载继续由浏览器完成"
});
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
        ? (reason || "已交给浮槎")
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
    const timer = setTimeout(() => finish("timeout"), HOST_TIMEOUT_MS);
    const message = { version: VERSION, action: "download", url };
    if (filename) message.filename = filename;
    try {
      api.runtime.sendNativeMessage(HOST, message, (reply) => {
        const error = api.runtime.lastError;
        if (error || reply?.version !== VERSION) finish("host_error");
        else if (reply.ok === true && reply.result === "accepted") finish("accepted");
        else finish(reply.result === "refused" ? "refused" : "unavailable");
      });
    } catch {
      finish("host_error");
    }
  });
}

// Reserve only an in-progress browser item, using the public downloads API. A failed
// reservation never creates a core task. Real fallback resumes the exact same item.
function browserOperation(op, id) {
  return new Promise((resolve) => {
    try { api.downloads[op](id, () => resolve(!api.runtime.lastError)); }
    catch { resolve(false); }
  });
}
function cancelAcceptedDownload(id) {
  try {
    api.downloads.cancel(id, () => {
      const error = api.runtime.lastError;
      if (error) {
        // The browser kept the download. Never erase its history entry on failure.
        showStatus(false, "浮槎已接单；浏览器未确认取消，请先核对，不要重复恢复");
        return;
      }
      showStatus(true, "已交给浮槎，浏览器下载已取消");
      // Remove only the cancelled history entry.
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
    showStatus(false, "浮槎已接单；浏览器未确认取消，请先核对，不要重复恢复");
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
  if (!url || item.incognito || item.paused || !["safe", "deepScannedSafe"].includes(item.danger) || item.state !== "in_progress" || !Number.isInteger(item.id)) {
    suggestOnce();
    return false;
  }
  const pending = offersByDownloadId.get(item.id);
  if (pending) {
    pending.add(suggestOnce);
    return true;
  }
  const callbacks = new Set([suggestOnce]);
  offersByDownloadId.set(item.id, callbacks);
  const releaseFilename = () => {
    offersByDownloadId.delete(item.id);
    for (const callback of callbacks) callback();
  };
  const filename = safeFilename(item, url);
  void (async () => {
    if (!(await browserOperation("pause", item.id))) {
      releaseFilename();
      return; // Already complete/cancelled, or the browser owns an unpausable item.
    }
    let result = "unavailable";
    try { result = await sendOffer(url, filename); } catch { /* keep original */ }
    // Resolve filename while the ID still exists and is paused. Only now may it be cancelled.
    releaseFilename();
    if (result === "accepted") {
      cancelAcceptedDownload(item.id);
    } else {
      const resumed = await browserOperation("resume", item.id);
      showStatus(false, resumed ? FALLBACK[result] : "浮槎未接管；请在浏览器下载列表查看状态或继续");
    }
  })();
  return true;
});

api.contextMenus.onClicked.addListener((info, tab) => {
  if (tab?.incognito) return;
  if (info.menuItemId !== MENU_ID) return;
  const url = safeUrl(info.linkUrl);
  if (!url) return;
  sendOffer(url, "").then((result) => showStatus(result === "accepted", FALLBACK[result]));
});
