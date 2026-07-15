// ==UserScript==
// @name         AIStatus+ Cursor 用量同步
// @namespace    aistatusplus
// @version      1.1
// @description  在 cursor.com 用你已登录的会话拉取按次 token 用量，推送给本机 AIStatus+。Cursor v3 起本地不再留真实 token，个人版也没有官方 API，这是拿到真数的唯一途径。cookie 全程不出浏览器。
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
  const ENDPOINT = "/api/dashboard/get-filtered-usage-events";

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

  // 拉取「本月至今」的全部按次事件（分页）
  async function fetchMonthEvents() {
    if (!isActiveTime()) return null;
    const now = new Date();
    const start = new Date(now.getFullYear(), now.getMonth(), 1).getTime();
    const end = now.getTime();
    const out = [];
    let page = 1;
    let total = Infinity;
    // 上限 50 页兜底，别在异常时无限翻页
    while (out.length < total && page <= 50) {
      if (!isActiveTime()) return null;
      let j;
      try {
        const r = await fetch(ENDPOINT, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          credentials: "include",
          body: JSON.stringify({ startDate: String(start), endDate: String(end), page, pageSize: 100 }),
        });
        if (!r.ok) return null; // 401 = 未登录/会话失效；直接放弃这轮
        j = await r.json();
      } catch (e) {
        return null;
      }
      total = j.totalUsageEventsCount || 0;
      const rows = j.usageEventsDisplay || [];
      if (rows.length === 0) break;
      for (const e of rows) {
        if (!e.isTokenBasedCall || !e.tokenUsage) continue; // 只要计 token 的调用
        const t = e.tokenUsage;
        out.push({
          ts: Number(e.timestamp),
          input: t.inputTokens || 0,
          output: t.outputTokens || 0,
          cacheRead: t.cacheReadTokens || 0,
          cacheWrite: t.cacheWriteTokens || 0,
        });
      }
      page++;
    }
    return out;
  }

  // 推给本机 AIStatus+（逐个端口试，命中即停）
  function pushToLocal(events) {
    const body = JSON.stringify({ events });
    let i = 0;
    const tryNext = () => {
      if (!isActiveTime() || i >= PORTS.length) return;
      const port = PORTS[i++];
      GM_xmlhttpRequest({
        method: "POST",
        url: `http://127.0.0.1:${port}/api/cursor-usage`,
        headers: { "Content-Type": "application/json" },
        data: body,
        timeout: 4000,
        onload: (res) => {
          if (res.status === 200) {
            console.log(`[AIStatus+] Cursor 用量已同步（${events.length} 条 → 端口 ${port}）`);
          } else {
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
    if (!isActiveTime()) return;
    const events = await fetchMonthEvents();
    if (events && events.length && isActiveTime()) pushToLocal(events);
  }

  async function runAndSchedule() {
    if (isActiveTime()) await sync();

    const delay = isActiveTime() ? INTERVAL_MS : msUntilActiveStart();
    setTimeout(runAndSchedule, delay);
  }

  runAndSchedule();
})();
