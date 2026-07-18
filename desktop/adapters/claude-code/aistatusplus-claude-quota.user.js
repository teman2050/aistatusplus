// ==UserScript==
// @name         AIStatus+ Claude 额度同步
// @namespace    aistatusplus
// @version      1.4
// @description  在 claude.ai 用你已登录的会话读取「会话/周额度已用 %」，推送给本机 AIStatus+，显示在 Claude Code 下方的额度水位条。cookie 全程不出浏览器。
// @match        https://claude.ai/*
// @run-at       document-idle
// @grant        GM_xmlhttpRequest
// @connect      127.0.0.1
// @connect      localhost
// ==/UserScript==

// claude.ai 的计划额度只有「会话(5h) + 每周」两个周期（没有月）。这段脚本从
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
    addRoot(document);
    addRoot(document?.usage);
    addRoot(document?.data);
    addRoot(document?.data?.usage);

    const percentOf = (value) => {
      const n = Number(value);
      return Number.isFinite(n) && n >= 0 && n <= 100 ? n : null;
    };
    const windowOf = (value) => {
      if (!value || typeof value !== "object") return null;
      const percent = percentOf(
        value.percent ??
          value.used_percent ??
          value.usedPercent ??
          value.percent_used ??
          value.percentUsed ??
          value.utilization,
      );
      if (percent == null) return null;
      const resetsAt =
        value.resets_at ?? value.resetsAt ?? value.reset_at ?? value.resetAt ?? null;
      return { percent: Math.round(percent), resetsAt };
    };
    const normalizedKind = (limit) =>
      String(limit?.group ?? limit?.window ?? limit?.type ?? limit?.name ?? limit?.id ?? "")
        .trim()
        .toLowerCase()
        .replace(/[\s-]+/g, "_");
    const sessionKinds = new Set(["session", "five_hour", "fivehour", "5h"]);
    const weeklyKinds = new Set(["weekly", "week", "seven_day", "sevenday", "7d"]);

    let session = null;
    let weekly = null;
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
        if (!session && sessionKinds.has(kind)) session = parsed;
        if (!weekly && weeklyKinds.has(kind)) weekly = parsed;
      }
      session ||= windowOf(usage.five_hour ?? usage.fiveHour ?? usage.session);
      // Model-specific seven_day_opus/sonnet windows are intentionally not accepted here.
      weekly ||= windowOf(usage.seven_day ?? usage.sevenDay ?? usage.weekly);
    }

    const payload = {};
    if (session) payload.session = session;
    if (weekly) payload.weekly = weekly;
    return { payload, fields: [...fields].sort(), groups: [...groups].sort() };
  }

  async function readUsage() {
    // 有些账号同时有个人订阅组织和 API 组织。逐个读取，但始终优先当前 chat 账号；
    // 宁可只保留它返回的一个真实窗口，也不静默切换到另一个 API 组织或跨账号拼接。
    const orgResponse = await jget("organizations", "/api/organizations");
    const orgs = orgResponse.data;
    const list = Array.isArray(orgs) ? orgs : [];
    log(`organizations 请求成功（状态码 ${orgResponse.status}，组织数量 ${list.length}）`);
    const valid = list.filter((o) => o && typeof o === "object" && o.uuid);
    if (valid.length === 0) {
      warn("organizations 中没有可用组织，无法读取 usage");
      return null;
    }
    const ordered = [
      ...valid.filter((o) => (o.capabilities || []).includes("chat")),
      ...valid.filter((o) => !(o.capabilities || []).includes("chat")),
    ];
    const candidates = [];
    for (let index = 0; index < ordered.length; index++) {
      let usageResponse;
      try {
        usageResponse = await jget(
          `usage ${index + 1}/${ordered.length}`,
          `/api/organizations/${ordered[index].uuid}/usage`,
        );
      } catch (_) {
        warn(`第 ${index + 1} 个组织的 usage 不可用，继续检查下一个`);
        continue;
      }
      const parsed = parseUsageDocument(usageResponse.data);
      const isChat = (ordered[index].capabilities || []).includes("chat");
      log(
        `usage ${index + 1}/${ordered.length} 解析（状态码 ${usageResponse.status}，字段 ${parsed.fields.length ? parsed.fields.join(", ") : "无"}；窗口名 ${parsed.groups.length ? parsed.groups.join(", ") : "无"}；5h ${parsed.payload.session ? "有" : "无"}；周 ${parsed.payload.weekly ? "有" : "无"}）`,
      );
      candidates.push({ ...parsed, index, isChat });
      if (parsed.payload.session && parsed.payload.weekly) break;
    }

    // Never merge two organizations: they can be different accounts. Prefer a chat response first,
    // complete or partial; only fall back to a non-chat organization when no chat usage is readable.
    const best =
      candidates.find((candidate) => candidate.isChat && candidate.payload.session && candidate.payload.weekly) ??
      candidates.find((candidate) => candidate.isChat && (candidate.payload.session || candidate.payload.weekly)) ??
      candidates.find((candidate) => candidate.payload.session && candidate.payload.weekly) ??
      candidates.find((candidate) => candidate.payload.session) ??
      candidates.find((candidate) => candidate.payload.weekly) ??
      null;
    const out = best?.payload ?? {};
    if (!out.session && !out.weekly) {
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
            log(`Claude 额度已同步（会话 ${payload.session?.percent ?? "-"}% · 周 ${payload.weekly?.percent ?? "-"}% → 端口 ${port}）`);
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

  log("Claude 额度同步脚本 v1.4 已启动（同步时段 09:00–次日 03:00，每 30 分钟一次）");
  runAndSchedule();
})();
