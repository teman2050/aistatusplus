// ==UserScript==
// @name         AIStatus+ Claude 额度同步
// @namespace    aistatusplus
// @version      1.0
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
// 只要开着 claude.ai 标签，每 5 分钟自动同步一次。

(function () {
  "use strict";
  const PORTS = [7811, 7813, 7817, 7825, 7838];
  const INTERVAL_MS = 5 * 60 * 1000;

  async function jget(url) {
    const r = await fetch(url, { credentials: "include", headers: { accept: "application/json" } });
    if (!r.ok) throw new Error("HTTP " + r.status);
    return r.json();
  }

  async function readUsage() {
    // 挑订阅账号那个组（capabilities 含 chat）；额度挂在它下面，不是 API 组
    const orgs = await jget("/api/organizations");
    const list = Array.isArray(orgs) ? orgs : [];
    const org = list.find((o) => (o.capabilities || []).includes("chat")) || list[0];
    if (!org) return null;
    const u = await jget(`/api/organizations/${org.uuid}/usage`);

    // limits[] 是结构化的：group=session / weekly，各带 percent + resets_at
    const limits = Array.isArray(u.limits) ? u.limits : [];
    const pick = (g) =>
      limits.filter((l) => l.group === g).sort((a, b) => (b.percent || 0) - (a.percent || 0))[0];
    const s = pick("session");
    const w = pick("weekly");

    const out = {};
    if (s) out.session = { percent: Math.round(s.percent || 0), resetsAt: s.resets_at };
    else if (u.five_hour && u.five_hour.utilization != null)
      out.session = { percent: Math.round(u.five_hour.utilization), resetsAt: u.five_hour.resets_at };
    if (w) out.weekly = { percent: Math.round(w.percent || 0), resetsAt: w.resets_at };

    return out.session || out.weekly ? out : null;
  }

  function pushToLocal(payload) {
    const body = JSON.stringify(payload);
    let i = 0;
    const tryNext = () => {
      if (i >= PORTS.length) return;
      const port = PORTS[i++];
      GM_xmlhttpRequest({
        method: "POST",
        url: `http://127.0.0.1:${port}/api/claude-usage`,
        headers: { "Content-Type": "application/json" },
        data: body,
        timeout: 4000,
        onload: (res) => {
          if (res.status === 200)
            console.log(`[AIStatus+] Claude 额度已同步（会话 ${payload.session?.percent ?? "-"}% · 周 ${payload.weekly?.percent ?? "-"}% → 端口 ${port}）`);
          else tryNext();
        },
        onerror: tryNext,
        ontimeout: tryNext,
      });
    };
    tryNext();
  }

  async function sync() {
    try {
      const u = await readUsage();
      if (u) pushToLocal(u);
    } catch (e) {}
  }

  sync();
  setInterval(sync, INTERVAL_MS);
})();
