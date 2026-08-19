// ==UserScript==
// @name         AIStatus+ ChatGPT 用量同步
// @namespace    aistatusplus
// @version      1.6
// @description  使用 chatgpt.com 已登录会话读取 ChatGPT 全账号配额、当前重置卡、累计获得次数和有效期，并推送给本机 AIStatus+。cookie 全程不出浏览器。
// @match        https://chatgpt.com/*
// @run-at       document-idle
// @grant        GM_xmlhttpRequest
// @connect      127.0.0.1
// @connect      localhost
// ==/UserScript==

// ChatGPT 的配额是账号级数据：它包含本机 CLI、云任务和其他电脑的使用，因此比单台电脑
// rollout 里的最后一次 rate_limits 更完整。本脚本只向 127.0.0.1 发送百分比、重置时刻和重置卡计数，
// 不读取或发送 cookie、对话、提示词、任务正文。

(function () {
  "use strict";

  const PORTS = [7811, 7813, 7817, 7825, 7838];
  const USAGE_ENDPOINT = "/backend-api/wham/usage";
  const RESET_CREDITS_ENDPOINT = "/backend-api/wham/rate-limit-reset-credits";
  const INTERVAL_MS = 10 * 60 * 1000;
  const LOG_PREFIX = "[AIStatus+]";

  function log(message) {
    console.log(`${LOG_PREFIX} ${message}`);
  }

  function warn(message) {
    console.warn(`${LOG_PREFIX} ${message}`);
  }

  function numberInRange(value, min, max) {
    const n = Number(value);
    return Number.isFinite(n) && n >= min && n <= max ? n : null;
  }

  function parseWindow(value) {
    if (!value || typeof value !== "object") return null;
    const percent = numberInRange(
      value.used_percent ??
        value.usedPercent ??
        value.percent_used ??
        value.percentUsed ??
        value.utilization,
      0,
      100,
    );
    if (percent == null) return null;
    const resetSeconds = numberInRange(
      value.reset_at ?? value.resetAt ?? value.resets_at ?? value.resetsAt,
      1,
      Number.MAX_SAFE_INTEGER,
    );
    const windowSeconds = numberInRange(
      value.limit_window_seconds ??
        value.limitWindowSeconds ??
        value.window_seconds ??
        value.windowSeconds,
      1,
      Number.MAX_SAFE_INTEGER,
    );
    return {
      percent,
      resetsAt: resetSeconds ? new Date(resetSeconds * 1000).toISOString() : null,
      windowSeconds,
    };
  }

  function parseUsageDocument(document) {
    const roots = [
      document,
      document?.data,
      document?.usage,
      document?.data?.usage,
    ].filter((value) => value && typeof value === "object");
    for (const root of roots) {
      const rateLimit = root.rate_limit ?? root.rateLimit ?? root;
      const primary = parseWindow(
        rateLimit.primary_window ?? rateLimit.primaryWindow ?? rateLimit.primary,
      );
      const secondary = parseWindow(
        rateLimit.secondary_window ?? rateLimit.secondaryWindow ?? rateLimit.secondary,
      );
      if (!primary && !secondary) continue;

      // ChatGPT 的窗口名才是稳定语义：primary 是正常额度，secondary 是 Codex Spark。
      // 两者都可能超过 24 小时，不能再按窗口时长猜测，否则只会上报 primary，且会把它
      // 错标成 Spark。内部字段 session/weekly 仅为兼容既有本地 API；界面将其显示为
      // “正常”/“Codex Spark”。
      const session = primary;
      const weekly = secondary;
      const payload = {};
      if (session) {
        payload.session = {
          percent: session.percent,
          resetsAt: session.resetsAt,
        };
      }
      if (weekly) {
        payload.weekly = {
          percent: weekly.percent,
          resetsAt: weekly.resetsAt,
        };
      }
      return Object.keys(payload).length ? payload : null;
    }
    return null;
  }

  function isoTime(value) {
    if (value == null || value === "") return null;
    const number = Number(value);
    const date =
      Number.isFinite(number) && number > 0
        ? new Date(number > 10_000_000_000 ? number : number * 1000)
        : new Date(String(value));
    return Number.isNaN(date.getTime()) ? null : date.toISOString();
  }

  function parseResetCredits(document) {
    const root =
      (document?.data && typeof document.data === "object" ? document.data : null) ??
      document;
    if (!root || typeof root !== "object") return null;
    const credits = Array.isArray(root.credits) ? root.credits : [];
    const available = credits.filter(
      (credit) => String(credit?.status ?? "").toLowerCase() === "available",
    );
    const rawCount = numberInRange(root.available_count ?? root.availableCount, 0, 10_000);
    // available_count is the provider's explicit count of cards that can be used now. credits[]
    // may include historical, reserved, or otherwise non-countable records, so it is only a
    // source for the expiry date and must never be used to invent the count.
    const rawTotalEarned = numberInRange(
      root.total_earned_count ?? root.totalEarnedCount,
      0,
      4_294_967_295,
    );
    if (rawCount == null && rawTotalEarned == null) return null;
    const count = rawCount == null ? null : Math.floor(rawCount);
    const expiries = (count != null && count > 0 ? available : [])
      .map((credit) =>
        isoTime(
          credit?.expires_at ??
            credit?.expiresAt ??
            credit?.expiration_at ??
            credit?.expirationAt,
        ),
      )
      .filter(Boolean)
      .sort();
    const payload = {};
    if (count != null) {
      payload.resetCredits = count;
      payload.resetCreditsExpireAt = expiries[0] ?? null;
    }
    if (rawTotalEarned != null) {
      payload.resetCreditsTotalEarned = Math.floor(rawTotalEarned);
    }
    return payload;
  }

  async function readJson(kind, endpoint) {
    let response;
    try {
      response = await fetch(endpoint, {
        credentials: "include",
        headers: { accept: "application/json" },
      });
    } catch (_) {
      warn(`${kind}请求失败（网络或浏览器拦截）`);
      return null;
    }
    if (!response.ok) {
      warn(`${kind}请求失败（HTTP ${response.status}）`);
      return null;
    }
    try {
      return await response.json();
    } catch (_) {
      warn(`${kind}响应不是有效 JSON`);
      return null;
    }
  }

  async function readUsage() {
    const document = await readJson("ChatGPT 配额", USAGE_ENDPOINT);
    if (!document) return null;
    const payload = parseUsageDocument(document);
    if (!payload) warn("ChatGPT 配额字段结构已变化；本轮不覆盖历史数据");
    return payload;
  }

  async function readResetCredits() {
    const document = await readJson("ChatGPT 重置卡", RESET_CREDITS_ENDPOINT);
    if (!document) return null;
    const payload = parseResetCredits(document);
    if (!payload) warn("ChatGPT 重置卡字段结构已变化；本轮不覆盖历史数据");
    return payload;
  }

  function pushToLocal(payload) {
    const body = JSON.stringify(payload);
    let index = 0;
    const tryNext = () => {
      if (index >= PORTS.length) {
        warn(`本地上报全部失败（已尝试 ${PORTS.length} 个候选端口）`);
        return;
      }
      const port = PORTS[index++];
      GM_xmlhttpRequest({
        method: "POST",
        url: `http://127.0.0.1:${port}/api/chatgpt-usage`,
        headers: { "Content-Type": "application/json" },
        data: body,
        timeout: 4000,
        onload: (response) => {
          if (response.status === 200) {
            log(`ChatGPT 数据已同步（正常 ${payload.session?.percent ?? "-"}% · Spark ${payload.weekly?.percent ?? "-"}% · 重置卡 ${payload.resetCredits ?? "-"} → 端口 ${port}）`);
          } else {
            warn(`本地端口 ${port} HTTP 失败（状态码 ${response.status}）`);
            tryNext();
          }
        },
        onerror: tryNext,
        ontimeout: tryNext,
      });
    };
    tryNext();
  }

  async function sync() {
    const [usage, credits] = await Promise.all([readUsage(), readResetCredits()]);
    if (usage || credits) pushToLocal({ ...(usage ?? {}), ...(credits ?? {}) });
  }

  async function runAndSchedule() {
    await sync();
    setTimeout(runAndSchedule, INTERVAL_MS);
  }

  let lastForegroundSync = 0;
  const syncOnForeground = () => {
    const now = Date.now();
    if (now - lastForegroundSync < 60_000) return;
    lastForegroundSync = now;
    void sync();
  };
  if (typeof addEventListener === "function") addEventListener("focus", syncOnForeground);
  if (typeof document !== "undefined" && document.addEventListener) {
    document.addEventListener("visibilitychange", () => {
      if (!document.hidden) syncOnForeground();
    });
  }

  void runAndSchedule();
})();
