// ==UserScript==
// @name         AIStatus+ ChatGPT 用量同步
// @namespace    aistatusplus
// @version      1.9
// @description  使用 chatgpt.com 已登录会话读取 Work/Codex 普通与 Spark 额度摘要、重置卡及有效期，并推送给本机 AIStatus+。不代表所有 ChatGPT 功能限额。cookie 全程不出浏览器。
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
    if ((typeof value !== "number" && typeof value !== "string") || String(value).trim() === "") return null;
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
      resetsAt: isoTime(resetSeconds ?? value.reset_at ?? value.resetAt ?? value.resets_at ?? value.resetsAt),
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
    const payload = {};
    const extraLimits = new Map();
    const take = (record, id = "codex") => {
      if (!record || typeof record !== "object") return;
      const key = String(record.limit_id ?? record.limitId ?? id).toLowerCase();
      const name = String(record.limit_name ?? record.limitName ?? record.name ?? "").toLowerCase();
      const spark = key === "codex_bengalfox" || name.includes("spark");
      if (!spark && key !== "codex") return;
      const limit = record.rate_limit ?? record.rateLimit ?? record;
      const primary = parseWindow(limit.primary_window ?? limit.primaryWindow ?? limit.primary);
      const secondary = parseWindow(limit.secondary_window ?? limit.secondaryWindow ?? limit.secondary);
      // primary/secondary are windows WITHIN a pool, never Normal/Spark identities.
      // Legacy displays have one slot per pool: preserve primary, with secondary only as fallback.
      // Do not imply that this summary covers every simultaneous constraint.
      const window = primary ?? secondary;
      if (!window) return;
      if (primary && secondary) {
        const id = spark ? "spark_secondary" : "normal_secondary";
        const seconds = secondary.windowSeconds ?? numberInRange(
          (limit.secondary_window ?? limit.secondaryWindow ?? limit.secondary)?.windowDurationMins, 1, 525600) * 60;
        const duration = seconds === 604800 ? "7d" : seconds === 18000 ? "5h" : "secondary";
        if (!extraLimits.has(id)) extraLimits.set(id, {
          id, label: `${spark ? "Spark" : "Normal"} ${duration}`, used: secondary.percent,
          reset: secondary.resetsAt ? Math.floor(Date.parse(secondary.resetsAt) / 1000) : 0,
        });
      }
      const slot = spark ? "weekly" : "session";
      payload[slot] ??= { percent: window.percent, resetsAt: window.resetsAt };
    };
    for (const root of roots) {
      const buckets = root.rate_limits_by_limit_id ?? root.rateLimitsByLimitId;
      if (buckets && typeof buckets === "object" && !Array.isArray(buckets)) {
        for (const [id, record] of Object.entries(buckets)) take(record, id);
      }
    }
    for (const root of roots) {
      take(root.rate_limits ?? root.rateLimits ?? root);
      const additional = root.additional_rate_limits ?? root.additionalRateLimits;
      if (Array.isArray(additional)) {
        for (const record of additional) take(record, "unknown");
      }
    }
    if (extraLimits.size) payload.additionalLimits = [...extraLimits.values()];
    return Object.keys(payload).length ? payload : null;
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

  function normalizedCredit(value) {
    if (typeof value !== "string") return null;
    const out = value.trim().replace(/\s+/g, " ");
    return out && out.length <= 32 ? out : null;
  }

  // ChatGPT may return the balance in the account-usage response, but some account variants
  // expose it only in the signed-in page. Keep it as the provider's display string; it is not a
  // token total and must never be inferred from quota percentages.
  function balanceFromUsageDocument(document) {
    const roots = [
      document,
      document?.data,
      document?.usage,
      document?.data?.usage,
    ].filter((value) => value && typeof value === "object");
    for (const root of roots) {
      const value = normalizedCredit(
        root.current_balance ??
          root.currentBalance ??
          root.promotional_credit ??
          root.promotionalCredit,
      );
      if (value) return value;
    }
    return null;
  }

  function balanceFromPage() {
    if (typeof document === "undefined" || !document.body) return null;
    const text = String(document.body.innerText ?? "");
    const label = /(?:Current balance|当前余额|目前餘額)/i.exec(text);
    if (!label) return null;
    const start = Math.max(0, label.index - 96);
    const around = text.slice(start, label.index + label[0].length + 96);
    const localLabel = label.index - start;
    const money =
      /(?:(?:US|CA|AU|HK|SG|NZ)\$|[$€£¥])\s*-?\d[\d,]*(?:\.\d{1,2})?|(?:USD|EUR|GBP|CNY|JPY)\s*-?\d[\d,]*(?:\.\d{1,2})?/gi;
    const pick = (part, last) => {
      const matches = [...part.matchAll(money)];
      const match = last ? matches.at(-1) : matches[0];
      return normalizedCredit(match?.[0] ?? null);
    };
    const before = around.slice(0, localLabel);
    const after = around.slice(localLabel + label[0].length);
    return pick(before, true) ?? pick(after, false);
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
    const pageBalance = balanceFromPage();
    const document = await readJson("ChatGPT 配额", USAGE_ENDPOINT);
    if (!document) return pageBalance ? { promotionalCredit: pageBalance } : null;
    const payload = parseUsageDocument(document);
    const balance = pageBalance ?? balanceFromUsageDocument(document);
    if (!payload && !balance) {
      warn("ChatGPT 配额字段结构已变化；本轮不覆盖历史数据");
      return null;
    }
    return { ...(payload ?? {}), ...(balance ? { promotionalCredit: balance } : {}) };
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
