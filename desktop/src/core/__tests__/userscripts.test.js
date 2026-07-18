import { readFileSync } from "node:fs";
import { createContext, runInContext } from "node:vm";
import { describe, expect, it } from "vitest";

const CLAUDE_SCRIPT = new URL(
  "../../../adapters/claude-code/aistatusplus-claude-quota.user.js",
  import.meta.url,
);
const CURSOR_SCRIPT = new URL(
  "../../../adapters/cursor/aistatusplus-cursor-usage.user.js",
  import.meta.url,
);

class ActiveDate extends Date {
  constructor(...args) {
    super(...(args.length ? args : ["2026-07-17T01:00:00+08:00"]));
  }

  static now() {
    return new Date("2026-07-17T01:00:00+08:00").getTime();
  }
}

function response(status, body) {
  return {
    ok: status >= 200 && status < 300,
    status,
    json: async () => body,
  };
}

async function runUserscript(path, fetchImpl, gmImpl) {
  const posts = [];
  const logs = [];
  const warnings = [];
  const context = createContext({
    Date: ActiveDate,
    Error,
    JSON,
    Math,
    Number,
    Object,
    Promise,
    Set,
    String,
    Array,
    fetch: fetchImpl,
    setTimeout: () => 0,
    clearTimeout: () => {},
    console: {
      log: (message) => logs.push(String(message)),
      warn: (message) => warnings.push(String(message)),
    },
    GM_xmlhttpRequest: (options) => {
      posts.push(JSON.parse(options.data));
      if (gmImpl) gmImpl(options);
      else options.onload({ status: 200 });
    },
  });
  runInContext(readFileSync(path, "utf8"), context);
  for (let i = 0; i < 12; i++) await Promise.resolve();
  await new Promise((resolve) => setImmediate(resolve));
  for (let i = 0; i < 4; i++) await Promise.resolve();
  return { posts, logs, warnings };
}

describe("Claude quota userscript", () => {
  it("checks multiple organizations and uploads both 5h and weekly windows", async () => {
    const result = await runUserscript(CLAUDE_SCRIPT, async (url) => {
      if (url === "/api/organizations") {
        return response(200, [
          { uuid: "session-only", capabilities: [] },
          { uuid: "complete", capabilities: ["chat"] },
        ]);
      }
      if (url.includes("session-only")) {
        return response(200, {
          five_hour: { utilization: 100, resets_at: "2026-07-16T19:10:00Z" },
        });
      }
      return response(200, {
        data: {
          usage: {
            limits: [
              { group: "five-hour", usedPercent: 81, resetAt: "2026-07-16T20:10:00Z" },
              { group: "seven-day", usedPercent: 42, resetAt: "2026-07-23T07:15:00Z" },
            ],
            seven_day_opus: { utilization: 99, resets_at: "2026-07-20T00:00:00Z" },
          },
        },
      });
    });

    expect(result.posts).toHaveLength(1);
    expect(result.posts[0]).toEqual({
      session: { percent: 81, resetsAt: "2026-07-16T20:10:00Z" },
      weekly: { percent: 42, resetsAt: "2026-07-23T07:15:00Z" },
    });
  });

  it("does not switch away from the chat account when another organization has both windows", async () => {
    const result = await runUserscript(CLAUDE_SCRIPT, async (url) => {
      if (url === "/api/organizations") {
        return response(200, [
          { uuid: "chat-account", capabilities: ["chat"] },
          { uuid: "other-account", capabilities: [] },
        ]);
      }
      if (url.includes("chat-account")) {
        return response(200, {
          five_hour: { utilization: 88, resets_at: "2026-07-16T19:10:00Z" },
        });
      }
      return response(200, {
        five_hour: { utilization: 11, resets_at: "2026-07-16T20:10:00Z" },
        seven_day: { utilization: 42, resets_at: "2026-07-23T07:15:00Z" },
      });
    });

    expect(result.posts).toHaveLength(1);
    expect(result.posts[0]).toEqual({
      session: { percent: 88, resetsAt: "2026-07-16T19:10:00Z" },
    });
    expect(result.warnings.some((line) => line.includes("避免跨账号拼接"))).toBe(true);
  });
});

describe("Cursor usage userscript", () => {
  const eventsResponse = response(200, {
    data: {
      total_usage_events_count: 1,
      usage_events_display: [
        {
          is_token_based_call: true,
          created_at: "2026-07-17T00:30:00+08:00",
          token_usage: {
            input_tokens: 10,
            output_tokens: 20,
            cache_read_tokens: 30,
            cache_write_tokens: 40,
          },
        },
      ],
    },
  });
  const quotaResponse = response(200, {
    data: {
      used: 24.10434782608695,
      limit: 100,
      account: { planUsage: { totalPercentUsed: 43 } },
      billing_cycle_end: "2026-08-01T00:00:00+08:00",
    },
  });

  it("uploads real token events and monthly quota together", async () => {
    let quotaRequest;
    const result = await runUserscript(
      CURSOR_SCRIPT,
      async (url, options) => {
        if (url.includes("filtered-usage-events")) return eventsResponse;
        quotaRequest = options;
        return quotaResponse;
      },
    );
    expect(result.posts).toHaveLength(1);
    expect(result.posts[0].events).toEqual([
      { ts: 1784219400000, input: 10, output: 20, cacheRead: 30, cacheWrite: 40 },
    ]);
    // quota now carries the billing-cycle token sum; the internal cycleStartMs must not leak out.
    // The 7/17 event falls inside the cycle (starts ~8/1 − 1 month), so cycleTokens = 10+20+30+40.
    expect(result.posts[0].quota).toEqual({
      percent: 24.10434782608695,
      resetsAtMs: 1785513600000,
      cycleTokens: 100,
    });
    expect(result.posts[0].quota.cycleStartMs).toBeUndefined();
    expect(quotaRequest).toMatchObject({ method: "POST", body: "{}" });
  });

  it("counts only this billing cycle's tokens, excluding the previous cycle", async () => {
    // Cycle ends 8/1, so it started ~7/1. The 6/20 event belongs to the PREVIOUS cycle and must
    // not inflate cycleTokens, even though it's within the widened fetch window. Only 7/10 counts.
    const twoCycles = response(200, {
      data: {
        total_usage_events_count: 2,
        usage_events_display: [
          {
            is_token_based_call: true,
            created_at: "2026-07-10T12:00:00+08:00",
            token_usage: { input_tokens: 5 },
          },
          {
            is_token_based_call: true,
            created_at: "2026-06-20T12:00:00+08:00",
            token_usage: { input_tokens: 999 },
          },
        ],
      },
    });
    const result = await runUserscript(CURSOR_SCRIPT, async (url) =>
      url.includes("filtered-usage-events") ? twoCycles : quotaResponse,
    );
    expect(result.posts).toHaveLength(1);
    expect(result.posts[0].events).toHaveLength(2); // both raw events still go to the ledger
    expect(result.posts[0].quota.cycleTokens).toBe(5); // but only the in-cycle one is the window token
  });

  it("uploads quota-only without inventing an empty token reading", async () => {
    const result = await runUserscript(
      CURSOR_SCRIPT,
      async (url) =>
        url.includes("filtered-usage-events") ? response(401, {}) : quotaResponse,
    );
    expect(result.posts).toHaveLength(1);
    expect(result.posts[0].events).toBeUndefined();
    expect(result.posts[0].quota.percent).toBeCloseTo(24.10434782608695);
    expect(result.warnings.some((line) => line.includes("只更新月配额"))).toBe(true);
  });

  it("uploads token-only without clearing the last monthly quota", async () => {
    const result = await runUserscript(
      CURSOR_SCRIPT,
      async (url) =>
        url.includes("filtered-usage-events") ? eventsResponse : response(500, {}),
    );
    expect(result.posts).toHaveLength(1);
    expect(result.posts[0].events).toHaveLength(1);
    expect(result.posts[0].quota).toBeUndefined();
    expect(result.warnings.some((line) => line.includes("只更新 token"))).toBe(true);
  });

  it("rejects nested subquota percentages and resets when no total fields exist", async () => {
    const nestedSubquota = response(200, {
      data: {
        firstParty: {
          totalPercentUsed: 11,
          resetAt: "2026-08-01T00:00:00+08:00",
        },
        api: {
          totalPercentUsed: 100,
          resetAt: "2026-08-01T00:00:00+08:00",
        },
      },
    });
    const result = await runUserscript(
      CURSOR_SCRIPT,
      async (url) => (url.includes("filtered-usage-events") ? eventsResponse : nestedSubquota),
    );
    expect(result.posts).toHaveLength(1);
    expect(result.posts[0].events).toHaveLength(1);
    expect(result.posts[0].quota).toBeUndefined();
  });

  it("does not POST fake values when both website reads fail", async () => {
    const result = await runUserscript(CURSOR_SCRIPT, async () => response(401, {}));
    expect(result.posts).toHaveLength(0);
    expect(result.warnings.some((line) => line.includes("历史数据保持不变"))).toBe(true);
  });

  it("does not clear tokens when event row fields are an unknown schema", async () => {
    const unknownEvents = response(200, {
      totalUsageEventsCount: 1,
      usageEventsDisplay: [{ unexpected: true }],
    });
    const result = await runUserscript(
      CURSOR_SCRIPT,
      async (url) =>
        url.includes("filtered-usage-events") ? unknownEvents : response(500, {}),
    );
    expect(result.posts).toHaveLength(0);
    expect(result.warnings.some((line) => line.includes("字段结构已变化"))).toBe(true);
  });

  it("does not overwrite the ledger with a 50-page truncated total", async () => {
    let pageCalls = 0;
    const result = await runUserscript(
      CURSOR_SCRIPT,
      async (url) => {
        if (!url.includes("filtered-usage-events")) return response(500, {});
        pageCalls += 1;
        return response(200, {
          totalUsageEventsCount: 5001,
          usageEventsDisplay: [
            {
              isTokenBasedCall: true,
              timestamp: 1784219400000 + pageCalls,
              tokenUsage: { inputTokens: 1 },
            },
          ],
        });
      },
    );
    expect(pageCalls).toBe(50);
    expect(result.posts).toHaveLength(0);
    expect(result.warnings.some((line) => line.includes("截断数据"))).toBe(true);
  });

  it("reports when every local AIStatus+ port rejects the payload", async () => {
    const result = await runUserscript(
      CURSOR_SCRIPT,
      async (url) => (url.includes("filtered-usage-events") ? eventsResponse : quotaResponse),
      (options) => options.onerror(),
    );
    expect(result.warnings.some((line) => line.includes("本地上报全部失败"))).toBe(true);
  });
});

describe("relay quota formatting", () => {
  it("shows month/day plus a relative countdown without a clock or weekday", () => {
    const html = readFileSync(
      new URL("../../../../relay/php/board.html", import.meta.url),
      "utf8",
    );
    expect(html).toContain("function formatQuotaCountdown");
    expect(html).toContain("function formatEpochCountdown");
    expect(html).toContain("function formatResetDate");
    expect(html).toContain("function formatEpochReset");
    expect(html).not.toContain("toLocaleTimeString");
    expect(html).not.toContain("toLocaleDateString");
    expect(html).not.toContain("toLocaleString");
    expect(html).not.toContain("`${lb} · ${r}`");
  });
});

describe("full quota layout", () => {
  it("groups quota windows and reserves complete name and reset columns", () => {
    const css = readFileSync(new URL("../../styles.css", import.meta.url), "utf8");
    const winCss = readFileSync(new URL("../../styles.win.css", import.meta.url), "utf8");
    const app = readFileSync(new URL("../../App.tsx", import.meta.url), "utf8");
    expect(css).toMatch(/\.full-quota-group\s*\{[^}]*display:\s*grid;/s);
    expect(css).toMatch(/\.full-quota-metric\s*\{[^}]*display:\s*grid;/s);
    expect(css).toMatch(
      /\.full-use-row\s*\{[^}]*display:\s*grid;[^}]*grid-template-columns:\s*74px minmax\(0, 1fr\) 46px;/s,
    );
    expect(css).toMatch(/\.full-gauge\s*\{[^}]*width:\s*auto;[^}]*min-width:\s*0;/s);
    expect(css).not.toMatch(/\.full-gauge\s*\{[^}]*width:\s*100%;/s);
    // Windows full view stacks the tool name on its own line, so each quota row uses the whole
    // width for its 5 columns: window label | gauge | pct | reset countdown | window tokens.
    expect(winCss).toMatch(/\.board\.win \.full-quota-group\s*\{[^}]*display:\s*block;/s);
    expect(winCss).toContain(
      "grid-template-columns: 18px minmax(20px, 1fr) 31px 68px 40px;",
    );
    expect(winCss).toMatch(/\.board\.win \.full-quota-group\s*\{[^}]*padding-right:\s*14px;/s);
    expect(winCss).toContain("grid-template-columns: 52px minmax(0, 1fr) 46px;");
    expect(winCss).toMatch(/\.board\.win \.full-quota-metrics\s*\{[^}]*gap:\s*0;/s);
    expect(winCss).toMatch(/\.board\.win \.full-quota-metric\s*\{[^}]*min-height:\s*11px;/s);
    expect(winCss).toMatch(/\.board\.win \.full-sec-title,[^}]*white-space:\s*nowrap;/s);
    expect(app).toContain("const WINDOWS_FULL_WIDGET_WIDTH = 260;");
    expect(app).toContain(
      "const targetWidth = IS_WINDOWS && full ? WINDOWS_FULL_WIDGET_WIDTH : WIDGET_WIDTH;",
    );
    expect(app).toContain("new LogicalSize(targetWidth, target)");
  });

  it("keeps the 4-inch screen aligned with the desktop task, quota, and token sections", () => {
    const firmware = readFileSync(
      new URL("../../../../firmware/aistatus_large_screen/aistatus_large_screen.ino", import.meta.url),
      "utf8",
    );
    expect(firmware).toContain('lcd.print("Token 用量")');
    expect(firmware).toContain('addQuota("cursor","Cursor",C_ACC_CUR);');
    expect(firmware).toContain('JsonObject residentQuota=n["quota_usage"].as<JsonObject>();');
    expect(firmware).toContain("const unsigned long AUTO_PAGE_MS=3000");
    expect(firmware).not.toContain("TOKEN_SWITCH_MS");
    expect(firmware).toContain('if(k4L==HIGH&&k4==LOW){lastKey=now; g_showMonthTokens=!g_showMonthTokens; if(lastScreen=="VIEW")drawTokens();}');
    expect(firmware).toContain("long long value = g_showMonthTokens ? u.m : u.d;");
    expect(firmware).toContain("const int FETCH_FAIL_GRACE=3");
    expect(firmware).toContain("if(!g_hasSnapshot)");
    expect(firmware).toContain('next="重连中"');
    expect(firmware).toContain("String bodySig=buildBodySig(), quotaSig=buildQuotaSig(), tokenSig=buildTokenSig();");
    expect(firmware).toContain("if(bodyChanged){ refreshItems(); drawBody(); }");
    expect(firmware).toContain("if(quotaChanged) drawQuotaPanel();");
    expect(firmware).toContain("if(tokenChanged) drawTokens();");
    expect(firmware).toContain("RUN_BLINK_MS=1000");
    expect(firmware).toContain("lastBlink=now; g_blinkOn=!g_blinkOn; redrawRunningMarkers();");
    expect(firmware).not.toContain("steps*RUN_BLINK_MS");
    expect(firmware).toContain('xTaskCreatePinnedToCore(fetchWorker,"aisp-fetch",12288,nullptr,1,nullptr,0)');
    expect(firmware).toContain("consumeFetchResult();");
    expect(firmware).not.toContain("update(false);");
    expect(firmware).toContain('String detail = g_showMonthTokens ? String("本月明细") : String("今日明细");');
    expect(firmware).toContain('String dayText = g_dayTotal>0 ? fmtTokens(g_dayTotal) : String("-");');
    expect(firmware).toContain('String monthText = g_monTotal>0 ? fmtTokens(g_monTotal) : String("-");');
    expect(firmware).toContain('if(rem<0) return String(moment);');
    expect(firmware).toContain('cd.replace(" · ","·");');
    expect(firmware).toContain('if(vs=="running")return 3;');
    expect(firmware).toContain("const int QUOTA_TITLE_H=22, QUOTA_ROW_H=18, QUOTA_GROUP_GAP=4;");
    expect(firmware).toContain("void drawQuotaName(const QuotaTool& q,int y)");
    expect(firmware).toContain("drawQuotaGauge(const QuotaTool& q,const char* label,double used,long reset,long long tok,int y)");
    expect(firmware).toContain("lcd.setTextColor(C_DIM2,C_BG); lcd.setCursor(18,y+1); lcd.print(label);");
    expect(firmware).toContain('String r=fmtElapsed(tk.sec); String tt=fmtTokens(tk.tok); if(tt.length())r+=" · "+tt;');
  });
});

describe("relay settings", () => {
  it("shows one token and uses the built-in relay address", () => {
    const panel = readFileSync(new URL("../../Panel.tsx", import.meta.url), "utf8");
    const config = readFileSync(new URL("../config.ts", import.meta.url), "utf8");
    const i18n = readFileSync(new URL("../i18n.ts", import.meta.url), "utf8");
    expect(panel).toContain('t("relay_token")');
    expect(panel).not.toContain("relay_read_token");
    expect(panel).not.toContain('t("relay_url")');
    expect(config).not.toContain("relay_read_token");
    expect(config).not.toContain("relay_url");
    expect(i18n).not.toContain("推送令牌");
    expect(i18n).not.toContain("读取令牌");
  });
});

describe("provider display order", () => {
  it("uses Claude Code, Codex, Cursor on the server board and API", () => {
    const board = readFileSync(
      new URL("../../../../relay/php/board.html", import.meta.url),
      "utf8",
    );
    const relay = readFileSync(
      new URL("../../../../relay/php/index.php", import.meta.url),
      "utf8",
    );
    expect(board).toContain('const TOOL_ORDER=["claude_code","codex","cursor"]');
    expect(board).toContain("const tools=orderedTools(n.tools)");
    expect(board).toContain("tools=orderedTools(u.tools)");
    expect(board).toContain("tools=orderedTools(w.tools)");
    expect(relay.match(/usort\(\$toolsOut, 'compare_tools'\)/g)).toHaveLength(2);
  });
});
