// ==UserScript==
// @name         AIStatus+ Cursor 用量同步
// @namespace    aistatusplus
// @version      1.8
// @description  在 cursor.com 用已登录会话读取完整 token 事件与明确的月度 Total 摘要。真实周期起点可用时计算周期 token；独立用量池需同时核对官方 Usage。cookie 全程不出浏览器。
// @match        https://cursor.com/*
// @run-at       document-idle
// @grant        GM_xmlhttpRequest
// @connect      127.0.0.1
// @connect      localhost
// ==/UserScript==

// 工作原理：
// 1) 脚本运行在 cursor.com 页面里，fetch 同源接口 get-filtered-usage-events 会自动带上你的
//    httpOnly 登录 cookie —— 脚本本身读不到 cookie，也不需要读。
// 2) 把本月每条用量事件的 token（input+output+cacheRead+cacheWrite，与网页 Tokens 列一致）
//    连同时间戳，POST 到 AIStatus+ 的本地端口（只发到 127.0.0.1，不出本机）。
// 3) AIStatus+ 按本地日期折成 Cursor 的今日/本月用量，和 Claude/Codex 一起上屏、上网页折线。
// 只要开着 cursor.com 标签，本地时间 09:00 至次日 03:00 每 30 分钟自动同步一次。
// 03:00 至 09:00 为睡眠时段，不读取 Cursor 接口，也不向 AIStatus+ 上报。

(function () {
  "use strict";

  // AIStatus+ 本地 API 端口候选（它在第一个可用端口上起服务，脚本逐个试）
  const PORTS = [7811, 7813, 7817, 7825, 7838];
  const INTERVAL_MS = 30 * 60 * 1000;
  const ACTIVE_START_HOUR = 9;
  const ACTIVE_END_HOUR = 3;
  const PAGE_SIZE = 100;
  const MAX_PAGES = 50;
  const ENDPOINT = "/api/dashboard/get-filtered-usage-events";
  // 月配额：Cursor 按月计费，额度窗口就是计费周期。这个接口就是网页 Spending 页
  // 「Included in Pro」那块的数据源：planUsage.totalPercentUsed = 那里的 Total %，
  // billingCycleEnd = 「Resets on ...」。
  const QUOTA_ENDPOINT = "/api/dashboard/get-current-period-usage";
  const LOG_PREFIX = "[AIStatus+]";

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

  function toEpochMs(value) {
    if ((typeof value !== "number" && typeof value !== "string") || String(value).trim() === "") return 0;
    const numeric = Number(value);
    let ms = Number.isFinite(numeric) && numeric > 0 ? numeric : Date.parse(value);
    if (Number.isFinite(ms) && ms > 0 && ms < 100_000_000_000) ms *= 1000;
    return Number.isFinite(ms) && ms > 0 && Number.isFinite(new Date(ms).getTime()) ? ms : 0;
  }

  function finiteNumber(value) {
    if ((typeof value !== "number" && typeof value !== "string") || String(value).trim() === "") return NaN;
    const n = Number(value);
    return Number.isFinite(n) ? n : NaN;
  }

  // 拉取最近 ~33 天的全部按次事件（分页）。范围要同时覆盖【自然月台账】(本月 1 号起) 和
  // 【计费周期】(周期起点可能落在上个月) —— 33 天必然包住任一按月计费的周期，也包住本月。
  // 服务端仍按自然月过滤出日/月台账；本周期 token 由 sync() 用 ts>=周期起点 单独求和后上报。
  async function fetchRecentEvents() {
    if (!isActiveTime()) return null;
    const now = new Date();
    const start = now.getTime() - 33 * 24 * 60 * 60 * 1000;
    const end = now.getTime();
    const out = [];
    let page = 1;
    let total = Infinity;
    let seenRows = 0;
    // 上限 50 页兜底，别在异常时无限翻页
    while (seenRows < total && page <= MAX_PAGES) {
      if (!isActiveTime()) return null;
      let r;
      try {
        r = await fetch(ENDPOINT, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          credentials: "include",
          body: JSON.stringify({ startDate: String(start), endDate: String(end), page, pageSize: PAGE_SIZE }),
        });
      } catch (_) {
        warn(`Cursor token 第 ${page} 页请求失败（网络或浏览器拦截）`);
        return null;
      }
      if (!r.ok) {
        warn(`Cursor token 第 ${page} 页请求失败（HTTP ${r.status}）`);
        return null;
      }
      let j;
      try {
        j = await r.json();
      } catch (_) {
        warn(`Cursor token 第 ${page} 页响应不是有效 JSON`);
        return null;
      }
      const root = j?.data ?? j;
      const reportedTotal = finiteNumber(
        root?.totalUsageEventsCount ?? root?.total_usage_events_count,
      );
      if (Number.isFinite(reportedTotal) && reportedTotal >= 0) total = reportedTotal;
      const rows = root?.usageEventsDisplay ?? root?.usage_events_display;
      if (!Array.isArray(rows)) {
        warn(`Cursor token 第 ${page} 页缺少 usageEventsDisplay 数组`);
        return null;
      }
      if (rows.length === 0) {
        if (Number.isFinite(total) && seenRows < total) {
          warn("Cursor token 分页提前结束，拒绝用不完整数据覆盖历史总数");
          return null;
        }
        break;
      }
      for (const e of rows) {
        const tokenBased = e?.isTokenBasedCall ?? e?.is_token_based_call;
        if (typeof tokenBased !== "boolean") {
          warn("Cursor token 事件字段结构已变化，本轮不覆盖历史 token");
          return null;
        }
        if (!tokenBased) continue; // 只要计 token 的调用
        const t = e?.tokenUsage ?? e?.token_usage;
        const ts = toEpochMs(e?.timestamp ?? e?.createdAt ?? e?.created_at);
        if (!t || typeof t !== "object" || !ts) {
          warn("Cursor token 计费事件结构不完整，本轮不覆盖历史 token");
          return null;
        }
        const counts = [t.inputTokens ?? t.input_tokens, t.outputTokens ?? t.output_tokens,
          t.cacheReadTokens ?? t.cache_read_tokens, t.cacheWriteTokens ?? t.cache_write_tokens];
        if (!counts.some((value) => value != null) || counts.some((value) =>
          value != null && (!Number.isSafeInteger(finiteNumber(value)) || finiteNumber(value) < 0))) {
          warn("Cursor token 计数字段无效，本轮不覆盖历史 token");
          return null;
        }
        const [input, output, cacheRead, cacheWrite] = counts.map((value) => value == null ? 0 : finiteNumber(value));
        out.push({ ts, input, output, cacheRead, cacheWrite });
      }
      seenRows += rows.length;
      if (!Number.isFinite(total) && rows.length < PAGE_SIZE) total = seenRows;
      page++;
    }
    if (page > MAX_PAGES && seenRows < total) {
      warn(`Cursor token 超过 ${MAX_PAGES} 页，拒绝用截断数据覆盖历史总数`);
      return null;
    }
    log(`Cursor token 读取成功（${out.length} 条计费事件）`);
    return out;
  }

  // 拉月配额水位。拿不到就返回 null —— 上报里不带 quota 字段，AIStatus+ 会保留上一次的读数，
  // 而不是把它清成 0（清成 0 会显示成「月额度还剩 100%」，那是撒谎）。
  async function fetchQuota() {
    if (!isActiveTime()) return null;
    try {
      // Cursor 页面本身用 POST + 空 JSON 读取当前计费周期；GET 会静默拿不到额度。
      const r = await fetch(QUOTA_ENDPOINT, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        credentials: "include",
        body: "{}",
      });
      if (!r.ok) {
        warn(`Cursor 月配额请求失败（HTTP ${r.status}）`);
        return null; // 401 = 未登录/会话失效
      }
      let j;
      try {
        j = await r.json();
      } catch (_) {
        warn("Cursor 月配额响应不是有效 JSON");
        return null;
      }
      const root = j?.data ?? j;
      // 当前页面的 Total 与响应根级 used/limit 一致。只允许根级比例，避免把
      // First-party / API 等嵌套子项误当成 Total；旧响应再回退到明确命名的总百分比。
      const rootUsed = finiteNumber(root?.used ?? root?.totalUsed ?? root?.total_used);
      const rootLimit = finiteNumber(root?.limit ?? root?.totalLimit ?? root?.total_limit);
      const rootPercent =
        Number.isFinite(rootUsed) && Number.isFinite(rootLimit) && rootLimit > 0
          ? (rootUsed / rootLimit) * 100
          : NaN;
      const explicitPercent = finiteNumber(
        root?.totalPercentUsed ??
          root?.total_percent_used ??
          root?.planUsage?.totalPercentUsed ??
          root?.plan_usage?.total_percent_used ??
          root?.account?.planUsage?.totalPercentUsed ??
          root?.account?.plan_usage?.total_percent_used,
      );
      const pct = Number.isFinite(rootPercent) ? rootPercent : explicitPercent;
      const additionalLimits = [];
      for (const [id, label, value] of [
        ["cursor_models", "Cursor Models", root?.firstParty ?? root?.first_party ?? root?.cursorModels],
        ["other_models", "Other Models", root?.api ?? root?.otherModels ?? root?.other_models],
      ]) {
        if (!value || typeof value !== "object") continue;
        const used = finiteNumber(value.used), limit = finiteNumber(value.limit);
        const percent = finiteNumber(value.totalPercentUsed ?? value.total_percent_used ?? value.usedPercent ?? value.used_percent);
        const measured = Number.isFinite(percent) ? percent : limit > 0 && used >= 0 ? used / limit * 100 : NaN;
        if (Number.isFinite(measured) && measured >= 0 && measured <= 100) additionalLimits.push({
          id, label, used: measured,
          reset: Math.floor(toEpochMs(value.resetAt ?? value.reset_at ?? value.billingCycleEnd ?? root?.billingCycleEnd ?? root?.billing_cycle_end) / 1000),
        });
      }
      const validTotal = Number.isFinite(pct) && pct >= 0 && pct <= 100;
      if (!validTotal && !additionalLimits.length) {
        const fields = root && typeof root === "object" ? Object.keys(root).sort().join(", ") : "无";
        warn(`Cursor 月配额缺少根级 used/limit 或明确的 totalPercentUsed（顶层字段：${fields || "无"}）；拒绝用子额度冒充 Total`);
        return null;
      }
      const rawEnd =
        root?.billingCycleEnd ??
        root?.billing_cycle_end ??
        root?.currentPeriodEnd ??
        root?.periodEnd ??
        root?.resetAt ??
        root?.reset_at ??
        root?.billingCycle?.end ??
        root?.currentPeriod?.end ??
        root?.planUsage?.billingCycleEnd ??
        root?.plan_usage?.billing_cycle_end ??
        root?.account?.planUsage?.billingCycleEnd ??
        root?.account?.plan_usage?.billing_cycle_end ??
        null;
      const endMs = toEpochMs(rawEnd);
      // 只有接口给出的周期起点才可用于真实周期 token；升级/短月周期不能从月底反推。
      const rawStart =
        root?.billingCycleStart ??
        root?.billing_cycle_start ??
        root?.currentPeriodStart ??
        root?.periodStart ??
        root?.startAt ??
        root?.start_at ??
        root?.billingCycle?.start ??
        root?.currentPeriod?.start ??
        root?.planUsage?.billingCycleStart ??
        root?.plan_usage?.billing_cycle_start ??
        root?.account?.planUsage?.billingCycleStart ??
        root?.account?.plan_usage?.billing_cycle_start ??
        null;
      const startMs = toEpochMs(rawStart);
      log(`Cursor 配额读取成功（${validTotal ? `Total 已用 ${pct.toFixed(1)}%` : "仅独立用量池"}，重置时间${endMs ? "有" : "无"}）`);
      const out = { resetsAtMs: endMs, cycleStartMs: startMs };
      if (validTotal) out.percent = pct;
      if (additionalLimits.length) out.additionalLimits = additionalLimits;
      return out;
    } catch (e) {
      warn(`Cursor 月配额读取失败（${e instanceof Error ? e.message : "未知错误"}）`);
      return null;
    }
  }

  // 推给本机 AIStatus+（逐个端口试，命中即停）
  function pushToLocal(events, quota) {
    // events 缺席 = 事件接口本轮失败，后端必须保留旧 token；events:[] = 成功确认本期为空，
    // 后端才可以清零。不能把 null 压成 []，否则 quota 成功时会误清历史真实用量。
    const payload = {};
    if (Array.isArray(events)) payload.events = events;
    if (quota?.additionalLimits) payload.additionalLimits = quota.additionalLimits;
    if (quota && Number.isFinite(quota.percent)) {
      const { additionalLimits, ...summary } = quota;
      payload.quota = summary;
    }
    const body = JSON.stringify(payload);
    let i = 0;
    const tryNext = () => {
      if (!isActiveTime()) {
        warn("Cursor 本地上报因进入睡眠时段而停止");
        return;
      }
      if (i >= PORTS.length) {
        warn(`Cursor 本地上报全部失败（已尝试 ${PORTS.length} 个候选端口）`);
        return;
      }
      const port = PORTS[i++];
      GM_xmlhttpRequest({
        method: "POST",
        url: `http://127.0.0.1:${port}/api/cursor-usage`,
        headers: { "Content-Type": "application/json" },
        data: body,
        timeout: 4000,
        onload: (res) => {
          if (res.status === 200) {
            const q = Number.isFinite(quota?.percent) ? `，Total 已用 ${quota.percent}%` : quota?.additionalLimits?.length ? "，独立用量池已更新" : "";
            const eventState = Array.isArray(events) ? `${events.length} 条` : "token 保留";
            log(`Cursor 用量已同步（${eventState}${q} → 端口 ${port}）`);
          } else {
            warn(`Cursor 本地端口 ${port} HTTP 失败（状态码 ${res.status}）`);
            tryNext();
          }
        },
        onerror: () => {
          warn(`Cursor 本地端口 ${port} 请求失败（网络错误）`);
          tryNext();
        },
        ontimeout: () => {
          warn(`Cursor 本地端口 ${port} 请求超时`);
          tryNext();
        },
      });
    };
    tryNext();
  }

  async function sync() {
    if (!isActiveTime()) return;
    const [events, quota] = await Promise.all([fetchRecentEvents(), fetchQuota()]);
    if (!isActiveTime()) return;
    const hasEventsReading = Array.isArray(events);
    // 配额自己也值得推一次：这个月还没用过 Cursor 时事件是空的，但「月配额还剩多少」照样要显示。
    if (!hasEventsReading && !quota) {
      warn("Cursor token 与月配额均读取失败，本轮未上报；历史数据保持不变");
      return;
    }
    if (!hasEventsReading) warn("Cursor token 读取失败，本轮只更新月配额；历史 token 保持不变");
    if (!quota) warn("Cursor 月配额读取失败，本轮只更新 token；历史月配额保持不变");
    // 本计费周期已用 token = 周期起点及之后所有事件的 token 之和。只有【拿到了真实事件数组】
    // (不是 null 的失败) 且知道周期起点时才算并上报；否则不带 cycleTokens，服务端保留上次的数、
    // 老脚本不带这字段则各端显示「—」。events:[] 是「本周期确实没用量」，算出 0 是对的。
    if (quota) {
      if (hasEventsReading && quota.cycleStartMs > 0 &&
          quota.cycleStartMs >= Date.now() - 33 * 24 * 60 * 60 * 1000 &&
          quota.cycleStartMs <= Date.now() && quota.resetsAtMs > Date.now()) {
        let sum = 0;
        for (const e of events) {
          if (e.ts >= quota.cycleStartMs && e.ts < quota.resetsAtMs && e.ts <= Date.now()) sum += (e.input || 0) + (e.output || 0) + (e.cacheRead || 0) + (e.cacheWrite || 0);
        }
        if (Number.isSafeInteger(sum)) quota.cycleTokens = sum;
      }
      // cycleStartMs 只在本地算 cycleTokens 用，服务端只认 resetsAtMs + cycleTokens，别外发。
      delete quota.cycleStartMs;
    }
    pushToLocal(events, quota);
  }

  async function runAndSchedule() {
    if (isActiveTime()) await sync();

    const delay = isActiveTime() ? INTERVAL_MS : msUntilActiveStart();
    setTimeout(runAndSchedule, delay);
  }

  log("Cursor 用量同步脚本 v1.7 已启动（同步时段 09:00–次日 03:00，每 30 分钟一次）");
  runAndSchedule();
})();
