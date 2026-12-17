"use strict";

const id = "offer-link-to-fucha";
chrome.runtime.onInstalled.addListener(() => {
  chrome.contextMenus.create({id, title: "将此链接交给浮槎", contexts: ["link"]});
});
chrome.contextMenus.onClicked.addListener((item) => {
  if (item.menuItemId !== id || typeof item.linkUrl !== "string") return;
  let destination;
  try { destination = new URL(item.linkUrl); } catch { return; }
  if (!["http:", "https:"].includes(destination.protocol) || destination.username || destination.password) return;
  destination.hash = "";
  chrome.runtime.sendNativeMessage("com.fucha.download_link",
    {version: 1, action: "send_link", url: destination.href},
    (receipt) => {
      const error = chrome.runtime.lastError;
      const code = !error && receipt?.version === 1 ? receipt.result : "";
      const ok = code === "accepted";
      chrome.action.setBadgeText({text: ok ? "OK" : "!"});
      chrome.action.setTitle({title: ok ? "已交给浮槎，请打开浮槎核对"
        : code === "pending" ? "浮槎已有待接收链接，请先处理"
        : "未交接；请检查是否已启用浮槎的 Edge 交接"});
    });
});
