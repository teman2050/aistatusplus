// ==UserScript==
// @name         AIStatus+ Claude 额度同步
// @namespace    aistatusplus
// @version      1.8
// @description  在 claude.ai 用已登录会话读取「5h/全模型周已用 % + 用量余额」摘要，推送给本机 AIStatus+；独立模型限制需同时核对 Usage。cookie 全程不出浏览器。
// @match        https://claude.ai/*
// @run-at       document-idle
// @grant        GM_xmlhttpRequest
// @connect      127.0.0.1
// @connect      localhost
// ==/UserScript==

// claude.ai 的订阅摘要显示「会话(5h) + 全模型每周」；另可能存在模型/功能限制与付费额度。这段脚本从
// /api/organizations/{org}/usage 读到每个周期的 used%，POST 到 AIStatus+ 本地口。
// Claude Code 用的就是这套订阅额度，所以这正好等于「Code 的周期额度水位」。
// 只要开着 claude.ai 标签，本地时间 09:00 至次日 03:00 每 30 分钟自动同步一次。
// 03:00 至 09:00 为睡眠时段，不读取 Claude 接口，也不向 AIStatus+ 上报。

(function () {
  "use strict";
  const PORTS = [7811, 7813, 7817, 7825, 7838];
  const INTERVAL_MS = 30 * 60 * 1000;
  const ACTIVE_START_HOUR = 9;
  const ACTIVE_END_HOUR = 3;
  const LOG_PREFIX = "[AIStatus+]";

  class SafeDiagnosticError extends Error {}

  function log(message) {
    console.log(`${LOG_PREFIX} ${message}`);
  }

  function warn(message) {
    console.warn(`${LOG_PREFIX} ${message}`);
  }

  function isActiveTime(now = new Date()) {
    const hour = now.getHours();
    return hour >= ACTIVE_START_HOUR || hour < ACTIVE_END_HOUR;
  }

  function msUntilActiveStart(now = new Date()) {
    const next = new Date(now);
    next.setHours(ACTIVE_START_HOUR, 0, 0, 0);
    if (next <= now) next.setDate(next.getDate() + 1);
    return next.getTime() - now.getTime();
  }

  async function jget(kind, url) {
    let response;
    try {
      response = await fetch(url, {
        credentials: "include",
        headers: { accept: "application/json" },
      });
    } catch (_) {
      warn(`${kind} 请求失败（网络或浏览器拦截）`);
      throw new SafeDiagnosticError(`${kind} 请求失败`);
    }
    if (!response.ok) {
      warn(`${kind} HTTP 失败（状态码 ${response.status}）`);
      throw new SafeDiagnosticError(`${kind} HTTP ${response.status}`);
    }
    try {
      return { data: await response.json(), status: response.status };
    } catch (_) {
      warn(`${kind} 响应不是有效 JSON（状态码 ${response.status}）`);
      throw new SafeDiagnosticError(`${kind} JSON 解析失败`);
    }
  }

  function parseUsageDocument(document) {
    const roots = [];
    const addRoot = (value) => {
      if (value && typeof value === "object" && !Array.isArray(value) && !roots.includes(value)) {
        roots.push(value);
      }
    };
    const visit = (value, depth = 0) => {
      if (!value || typeof value !== "object" || Array.isArray(value) || depth > 3) return;
      addRoot(value);
      for (const [key, child] of Object.entries(value)) {
        if (["data", "usage", "rate_limits", "rateLimits", "limits_by_type"].includes(key)) {
          visit(child, depth + 1);
        }
      }
    };
    visit(document);

    const percentOf = (value) => {
      if ((typeof value !== "number" && typeof value !== "string") || String(value).trim() === "") return null;
      const n = Number(value);
      return Number.isFinite(n) && n >= 0 && n <= 100 ? n : null;
    };
    const windowOf = (value) => {
      if (!value || typeof value !== "object") return null;
      const percent = percentOf(
        value.percent ??
          value.used_percent ??
          value.usedPercent ??
          value.used_percentage ??
          value.usedPercentage ??
          value.percent_used ??
          value.percentUsed ??
          value.utilization_pct ??
          value.utilizationPct ??
          value.utilization,
      );
      if (percent == null) return null;
      const rawReset =
        value.resets_at ?? value.resetsAt ?? value.reset_at ?? value.resetAt ?? null;
      const resetNumber = Number(rawReset);
      const date = Number.isFinite(resetNumber) && resetNumber > 0
        ? new Date(resetNumber > 10_000_000_000 ? resetNumber : resetNumber * 1000)
        : typeof rawReset === "string" && rawReset.trim() ? new Date(rawReset) : null;
      const resetsAt = date && Number.isFinite(date.getTime())
        ? (typeof rawReset === "string" && !Number.isFinite(resetNumber) ? rawReset : date.toISOString())
        : null;
      return { percent, resetsAt };
    };
    const normalizedKind = (value) =>
      String(
        typeof value === "string"
          ? value
          : value?.group ?? value?.window ?? value?.type ?? value?.name ?? value?.id ?? "",
      )
        .trim()
        .toLowerCase()
        .replace(/[\s-]+/g, "_");
    const isSessionKind = (kind) =>
      ["session", "five_hour", "fivehour", "5h", "five_hour_window"].includes(kind);
    const weeklyKindRank = (kind) => {
      if (["weekly", "week", "seven_day", "sevenday", "7d", "seven_day_window"].includes(kind)) return 2;
      if (
        kind.startsWith("weekly_") ||
        kind.startsWith("week_") ||
        kind.startsWith("seven_day_") ||
        kind.startsWith("sevenday_") ||
        kind.startsWith("7d_")
      ) {
        warn(`发现独立限制 ${kind}；不能用模型/功能额度冒充全模型周额度，请同时核对官方 Usage`);
        return 0;
      }
      return 0;
    };

    let session = null;
    let weekly = null;
    let weeklyRank = 0;
    const extraLimits = new Map();
    const takeAdditional = (kind, parsed) => {
      if (!parsed || !/^(seven_day_|five_hour_)[a-z0-9_]+$/.test(kind) || kind.endsWith("_window")) return;
      const label = kind.replace("seven_day_", "7d ").replace("five_hour_", "5h ");
      if (!extraLimits.has(kind)) extraLimits.set(kind, {
        id: kind, label: label.slice(0, 48), used: parsed.percent,
        reset: parsed.resetsAt ? Math.floor(Date.parse(parsed.resetsAt) / 1000) : 0,
      });
    };
    const takeWeekly = (candidate, rank) => {
      if (!candidate || rank <= 0) return;
      // Only account-wide weekly fields can populate the account-wide weekly slot.
      if (
        rank > weeklyRank ||
        (rank === weeklyRank && (!weekly || candidate.percent > weekly.percent))
      ) {
        weekly = candidate;
        weeklyRank = rank;
      }
    };
    const fields = new Set();
    const groups = new Set();
    for (const usage of roots) {
      for (const field of Object.keys(usage)) fields.add(field);
      const limits = Array.isArray(usage.limits) ? usage.limits : [];
      for (const limit of limits) {
        const kind = normalizedKind(limit);
        if (kind) groups.add(kind);
        const parsed = windowOf(limit);
        if (!parsed) continue;
        takeAdditional(kind, parsed);
        if (!session && isSessionKind(kind)) session = parsed;
        takeWeekly(parsed, weeklyKindRank(kind));
      }
      session ||= windowOf(
        usage.five_hour ?? usage.fiveHour ?? usage.five_hour_window ?? usage.session,
      );
      for (const [field, value] of Object.entries(usage)) {
        const kind = normalizedKind(field);
        const parsed = windowOf(value);
        takeAdditional(kind, parsed);
        if (!session && isSessionKind(kind)) session = parsed;
        takeWeekly(parsed, weeklyKindRank(kind));
      }
    }

    const payload = {};
    if (session) payload.session = session;
    if (weekly) payload.weekly = weekly;
    if (extraLimits.size) payload.additionalLimits = [...extraLimits.values()];
    return { payload, fields: [...fields].sort(), groups: [...groups].sort() };
  }

  function normalizedCredit(value) {
    if (typeof value !== "string") return null;
    const out = value.trim().replace(/\s+/g, " ");
    return out && out.length <= 32 ? out : null;
  }

  function promotionalCreditFromUsageDocument(document) {
    const roots = [
      document,
      document?.data,
      document?.usage,
      document?.data?.usage,
      document?.extra_usage,
      document?.data?.extra_usage,
    ].filter((value) => value && typeof value === "object");
    for (const root of roots) {
      const value = normalizedCredit(
        root.promotional_credit ??
          root.promotionalCredit ??
          root.current_balance ??
          root.currentBalance,
      );
      if (value) return value;
    }
    return null;
  }

  // Claude renders usage credit funds as "Current balance" on /settings/usage. Purchased and
  // promotional funds can both contribute. Read only that nearby total as a
  // fallback; the page text never leaves the browser except for this short display string.
  function promotionalCreditFromPage() {
    if (typeof document === "undefined" || !document.body) return null;
    const text = String(document.body.innerText ?? "");
    const label = /(?:Current balance|当前余额|目前餘額)/i.exec(text);
    if (!label) return null;
    const start = Math.max(0, label.index - 96);
    const around = text.slice(start, label.index + label[0].length + 96);
    const localLabel = label.index - start;
    const before = around.slice(0, localLabel);
    const after = around.slice(localLabel + label[0].length);
    const money =
      /(?:(?:US|CA|AU|HK|SG|NZ)\$|[$€£¥])\s*-?\d[\d,]*(?:\.\d{1,2})?|(?:USD|EUR|GBP|CNY|JPY)\s*-?\d[\d,]*(?:\.\d{1,2})?/gi;
    const pick = (part, last) => {
      const matches = [...part.matchAll(money)];
      const match = last ? matches.at(-1) : matches[0];
      return normalizedCredit(match?.[0] ?? null);
    };
    return pick(before, true) ?? pick(after, false);
  }

  async function readUsage() {
    // 有些账号同时有个人订阅组织和 API 组织。逐个读取，但始终优先当前 chat 账号；
    // 宁可只保留它返回的一个真实窗口，也不静默切换到另一个 API 组织或跨账号拼接。
    const pagePromotionalCredit = promotionalCreditFromPage();
    let orgResponse;
    try {
      orgResponse = await jget("organizations", "/api/organizations");
    } catch (error) {
      if (pagePromotionalCredit) return { promotionalCredit: pagePromotionalCredit };
      throw error;
    }
    const orgs = orgResponse.data;
    const list = Array.isArray(orgs)
      ? orgs
      : Array.isArray(orgs?.organizations)
        ? orgs.organizations
        : Array.isArray(orgs?.data?.organizations)
          ? orgs.data.organizations
        : Array.isArray(orgs?.data)
          ? orgs.data
          : [];
    log(`organizations 请求成功（状态码 ${orgResponse.status}，组织数量 ${list.length}）`);
    const orgId = (organization) =>
      organization?.uuid ?? organization?.id ?? organization?.organization_id ?? null;
    const hasChat = (organization) =>
      Array.isArray(organization?.capabilities) &&
      organization.capabilities.includes("chat");
    const valid = list.filter((o) => o && typeof o === "object" && orgId(o));
    if (valid.length === 0) {
      warn("organizations 中没有可用组织，无法读取 usage");
      return null;
    }
    const ordered = [
      ...valid.filter(hasChat),
      ...valid.filter((o) => !hasChat(o)),
    ];
    const candidates = [];
    for (let index = 0; index < ordered.length; index++) {
      let usageResponse;
      try {
        usageResponse = await jget(
          `usage ${index + 1}/${ordered.length}`,
          `/api/organizations/${encodeURIComponent(orgId(ordered[index]))}/usage`,
        );
      } catch (_) {
        warn(`第 ${index + 1} 个组织的 usage 不可用，继续检查下一个`);
        continue;
      }
      const parsed = parseUsageDocument(usageResponse.data);
      const promotionalCredit = promotionalCreditFromUsageDocument(usageResponse.data);
      const isChat = hasChat(ordered[index]);
      log(
        `usage ${index + 1}/${ordered.length} 解析（状态码 ${usageResponse.status}，字段 ${parsed.fields.length ? parsed.fields.join(", ") : "无"}；窗口名 ${parsed.groups.length ? parsed.groups.join(", ") : "无"}；5h ${parsed.payload.session ? "有" : "无"}；周 ${parsed.payload.weekly ? "有" : "无"}）`,
      );
      candidates.push({ ...parsed, promotionalCredit, index, isChat });
      if (parsed.payload.session && parsed.payload.weekly) break;
    }

    // Never merge two organizations: they can be different accounts. Prefer a chat response first,
    // complete or partial; only fall back to a non-chat organization when no chat usage is readable.
    const best =
      candidates.find((candidate) => candidate.isChat && candidate.payload.session && candidate.payload.weekly) ??
      candidates.find((candidate) => candidate.isChat && (candidate.payload.session || candidate.payload.weekly)) ??
      candidates.find((candidate) => candidate.isChat && candidate.payload.additionalLimits?.length) ??
      candidates.find((candidate) => candidate.payload.session && candidate.payload.weekly) ??
      candidates.find((candidate) => candidate.payload.session) ??
      candidates.find((candidate) => candidate.payload.weekly) ??
      candidates.find((candidate) => candidate.payload.additionalLimits?.length) ??
      null;
    const out = { ...(best?.payload ?? {}) };
    const promotionalCredit =
      pagePromotionalCredit ??
      best?.promotionalCredit ??
      candidates.find((candidate) => candidate.isChat && candidate.promotionalCredit)
        ?.promotionalCredit ??
      null;
    if (promotionalCredit) out.promotionalCredit = promotionalCredit;
    if (!out.session && !out.weekly && !out.additionalLimits?.length) {
      if (out.promotionalCredit) {
        warn("未解析到 5h 或周配额；本轮只更新用量余额");
        return out;
      }
      warn("所有组织都没有解析到 5h 或周配额；不会上报伪数据");
      return null;
    }
    if (!out.session || !out.weekly) {
      warn("没有任何单一组织同时返回 5h 与周配额；为避免跨账号拼接，本轮只上报同一组织的真实窗口");
    }

    log(
      `额度解析结果（来源组织 ${best.index + 1}/${ordered.length}；5h ${out.session ? "有" : "无"}：percent ${out.session?.percent != null ? "有" : "无"}，reset ${out.session?.resetsAt ? "有" : "无"}；周 ${out.weekly ? "有" : "无"}：percent ${out.weekly?.percent != null ? "有" : "无"}，reset ${out.weekly?.resetsAt ? "有" : "无"}）`,
    );

    return out;
  }

  function pushToLocal(payload) {
    const body = JSON.stringify(payload);
    let i = 0;
    const tryNext = () => {
      if (!isActiveTime()) {
        warn("本地上报因进入睡眠时段而停止");
        return;
      }
      if (i >= PORTS.length) {
        warn(`本地上报全部失败（已尝试 ${PORTS.length} 个候选端口）`);
        return;
      }
      const port = PORTS[i++];
      GM_xmlhttpRequest({
        method: "POST",
        url: `http://127.0.0.1:${port}/api/claude-usage`,
        headers: { "Content-Type": "application/json" },
        data: body,
        timeout: 4000,
        onload: (res) => {
          if (res.status === 200)
            log(`Claude 额度已同步（会话 ${payload.session?.percent ?? "-"}% · 周 ${payload.weekly?.percent ?? "-"}% · 用量余额 ${payload.promotionalCredit ?? "-"} → 端口 ${port}）`);
          else {
            warn(`本地端口 ${port} HTTP 失败（状态码 ${res.status}）`);
            tryNext();
          }
        },
        onerror: () => {
          warn(`本地端口 ${port} 请求失败（网络错误）`);
          tryNext();
        },
        ontimeout: () => {
          warn(`本地端口 ${port} 请求超时`);
          tryNext();
        },
      });
    };
    tryNext();
  }

  async function sync() {
    try {
      const u = await readUsage();
      if (u && isActiveTime()) pushToLocal(u);
      else if (!u) warn("未解析到会话或每周额度，本次不向本地上报");
    } catch (error) {
      const reason = error instanceof SafeDiagnosticError ? error.message : "未预期错误";
      warn(`同步中止（${reason}）`);
    }
  }

  async function runAndSchedule() {
    const active = isActiveTime();
    if (active) {
      log("当前处于同步时段，开始读取 Claude 额度");
      await sync();
    } else {
      log("当前处于睡眠时段（03:00–09:00），不读取 Claude 接口、不向本地上报");
    }

    const delay = isActiveTime() ? INTERVAL_MS : msUntilActiveStart();
    log(
      isActiveTime()
        ? "下一次同步已安排在 30 分钟后"
        : `将在约 ${Math.ceil(delay / 60000)} 分钟后（09:00）自动恢复`,
    );
    setTimeout(runAndSchedule, delay);
  }

  let lastForegroundSync = 0;
  const syncOnForeground = () => {
    const now = Date.now();
    if (now - lastForegroundSync < 60_000 || !isActiveTime()) return;
    lastForegroundSync = now;
    void sync();
  };
  if (typeof addEventListener === "function") addEventListener("focus", syncOnForeground);
  if (typeof document !== "undefined" && document.addEventListener) {
    document.addEventListener("visibilitychange", () => {
      if (!document.hidden) syncOnForeground();
    });
  }

  log("Claude 额度同步脚本 v1.8 已启动（同步时段 09:00–次日 03:00，每 30 分钟一次）");
  runAndSchedule();
})();
