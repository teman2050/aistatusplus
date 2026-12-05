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
const CHATGPT_SCRIPT = new URL(
  "../../../adapters/chatgpt/aistatusplus-chatgpt-usage.user.js",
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

async function runUserscript(path, fetchImpl, gmImpl, extraContext = {}) {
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
    encodeURIComponent,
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
    ...extraContext,
  });
  runInContext(readFileSync(path, "utf8"), context);
  for (let i = 0; i < 12; i++) await Promise.resolve();
  await new Promise((resolve) => setImmediate(resolve));
  for (let i = 0; i < 4; i++) await Promise.resolve();
  return { posts, logs, warnings };
}

describe("Claude quota userscript", () => {
  it("keeps a chat organization's independent-only quota instead of another organization's totals", async () => {
    const result = await runUserscript(CLAUDE_SCRIPT, async (url) => {
      if (url === "/api/organizations") return response(200, [{ uuid: "chat", capabilities: ["chat"] }, { uuid: "other", capabilities: [] }]);
      if (url.includes("/chat/usage")) return response(200, { seven_day_sonnet: { utilization: 12.5, resets_at: "2026-07-20T00:00:00.123Z" } });
      if (url.includes("/other/usage")) return response(200, { five_hour: { utilization: 99 }, seven_day: { utilization: 99 } });
      return response(404, {});
    });
    expect(result.posts[0].session).toBeUndefined();
    expect(result.posts[0].weekly).toBeUndefined();
    expect(result.posts[0].additionalLimits[0].used).toBe(12.5);
    expect(result.posts[0].additionalLimits[0].reset).toBe(1784505600);
  });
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
      additionalLimits: [{ id: "seven_day_opus", label: "7d opus", used: 99, reset: 1784505600 }],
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

  it("accepts wrapped organizations, alternate ids, nested rate limits, and epoch resets", async () => {
    const result = await runUserscript(CLAUDE_SCRIPT, async (url) => {
      if (url === "/api/organizations") {
        return response(200, {
          organizations: [{ organization_id: "chat account", capabilities: ["chat"] }],
        });
      }
      expect(url).toBe("/api/organizations/chat%20account/usage");
      return response(200, {
        data: {
          rate_limits: {
            five_hour_window: {
              used_percentage: 0,
              reset_at: 1_785_000_000,
            },
            seven_day_window: {
              used_percentage: 55,
              reset_at: 1_785_600_000_000,
            },
          },
        },
      });
    });
    expect(result.posts).toEqual([
      {
        session: { percent: 0, resetsAt: "2026-07-25T17:20:00.000Z" },
        weekly: { percent: 55, resetsAt: "2026-08-01T16:00:00.000Z" },
      },
    ]);
  });

  it("does not substitute model-specific limits for the account-wide weekly field", async () => {
    const result = await runUserscript(CLAUDE_SCRIPT, async (url) => {
      if (url === "/api/organizations") {
        return response(200, [{ uuid: "current", capabilities: ["chat"] }]);
      }
      return response(200, {
        five_hour: {
          utilization_pct: 46,
          reset_at: "2026-07-24T05:00:00Z",
        },
        seven_day_opus: {
          utilization_pct: 20,
          reset_at: "2026-07-29T03:20:00Z",
        },
        seven_day_sonnet: {
          utilization_pct: 63,
          reset_at: "2026-07-30T03:20:00Z",
        },
      });
    });

    expect(result.posts).toEqual([
      {
        session: { percent: 46, resetsAt: "2026-07-24T05:00:00Z" },
        additionalLimits: [
          { id: "seven_day_opus", label: "7d opus", used: 20, reset: 1785295200 },
          { id: "seven_day_sonnet", label: "7d sonnet", used: 63, reset: 1785381600 },
        ],
      },
    ]);
  });

  it("accepts the current utilization_pct schema and labels the page total as promotional credit", async () => {
    const document = {
      body: {
        innerText:
          "Usage credits\n$0.00 spent\n$16.00\nMonthly spend limit\n$102.30\nCurrent balance · Auto-reload",
      },
      hidden: false,
      addEventListener: () => {},
    };
    const result = await runUserscript(
      CLAUDE_SCRIPT,
      async (url) => {
        if (url === "/api/organizations") {
          return response(200, [{ uuid: "current", capabilities: ["chat"] }]);
        }
        return response(200, {
          five_hour: {
            utilization_pct: 36,
            reset_at: "2026-07-24T05:00:00Z",
          },
          seven_day: {
            utilization_pct: 8,
            reset_at: "2026-07-30T03:20:00Z",
          },
        });
      },
      undefined,
      { document },
    );

    expect(result.posts).toEqual([
      {
        session: { percent: 36, resetsAt: "2026-07-24T05:00:00Z" },
        weekly: { percent: 8, resetsAt: "2026-07-30T03:20:00Z" },
        promotionalCredit: "$102.30",
      },
    ]);
  });
});

describe("ChatGPT account usage userscript", () => {
  it("keeps the visible current balance with the ChatGPT account snapshot", async () => {
    const result = await runUserscript(
      CHATGPT_SCRIPT,
      async (url) => url.includes("reset-credits")
        ? response(500, {})
        : response(200, { rate_limit: { primary_window: { used_percent: 12 } } }),
      undefined,
      {
        document: {
          body: { innerText: "Usage credits\\n$0.00 spent\\n$16.00\\nMonthly spend limit\\n$102.30\\nCurrent balance · Auto-reload" },
          hidden: false,
          addEventListener: () => {},
        },
      },
    );
    expect(result.posts).toEqual([
      { session: { percent: 12, resetsAt: null }, promotionalCredit: "$102.30" },
    ]);
  });

  it("does not mislabel the normal pool secondary window as Spark", async () => {
    const result = await runUserscript(CHATGPT_SCRIPT, async (url, options) => {
      expect(options.credentials).toBe("include");
      if (url === "/backend-api/wham/rate-limit-reset-credits") {
        return response(200, {
          available_count: 1,
          total_earned_count: 1,
          credits: [
            {
              status: "available",
              expires_at: "2026-08-09T16:00:00Z",
            },
          ],
        });
      }
      expect(url).toBe("/backend-api/wham/usage");
      return response(200, {
        plan_type: "plus",
        rate_limit: {
          primary_window: {
            used_percent: 64,
            limit_window_seconds: 604_800,
            reset_at: 1_785_000_000,
          },
          secondary_window: {
            used_percent: 27.5,
            limit_window_seconds: 604_800,
            reset_at: 1_785_600_000,
          },
        },
      });
    });
    expect(result.posts).toEqual([
      {
        session: {
          percent: 64,
          resetsAt: "2026-07-25T17:20:00.000Z",
        },
        resetCredits: 1,
        resetCreditsExpireAt: "2026-08-09T16:00:00.000Z",
        resetCreditsTotalEarned: 1,
        additionalLimits: [{ id: "normal_secondary", label: "Normal 7d", used: 27.5, reset: 1785600000 }],
      },
    ]);
  });

  it("uses the provider's available_count when the credit list disagrees", async () => {
    const result = await runUserscript(CHATGPT_SCRIPT, async (url) => {
      if (url === "/backend-api/wham/rate-limit-reset-credits") {
        return response(200, {
          available_count: 1,
          credits: [
            { status: "available", expires_at: "2026-08-10T16:00:00Z" },
            { status: "available", expires_at: "2026-08-09T16:00:00Z" },
          ],
        });
      }
      return response(500, {});
    });

    expect(result.posts).toEqual([
      {
        resetCredits: 1,
        resetCreditsExpireAt: "2026-08-09T16:00:00.000Z",
      },
    ]);
  });

  it("does not invent a reset-card count from credits when available_count is absent", async () => {
    const result = await runUserscript(CHATGPT_SCRIPT, async (url) => {
      if (url === "/backend-api/wham/rate-limit-reset-credits") {
        return response(200, {
          credits: [
            { status: "available", expires_at: "2026-08-09T16:00:00Z" },
          ],
        });
      }
      return response(500, {});
    });

    expect(result.posts).toEqual([]);
    expect(result.warnings).toContain(
      "[AIStatus+] ChatGPT 重置卡字段结构已变化；本轮不覆盖历史数据",
    );
  });

  it("records the provider's cumulative earned reset count without inventing availability", async () => {
    const result = await runUserscript(CHATGPT_SCRIPT, async (url) => {
      if (url === "/backend-api/wham/rate-limit-reset-credits") {
        return response(200, { total_earned_count: 7 });
      }
      return response(500, {});
    });

    expect(result.posts).toEqual([{ resetCreditsTotalEarned: 7 }]);
  });

  it("keeps regular ChatGPT collection at ten-minute intervals", async () => {
    const delays = [];
    await runUserscript(
      CHATGPT_SCRIPT,
      async () => response(500, {}),
      undefined,
      {
        setTimeout: (_callback, delay) => {
          delays.push(delay);
          return 1;
        },
      },
    );

    expect(delays).toEqual([10 * 60 * 1000]);
  });

  it("refreshes reset credits when the ChatGPT tab returns to the foreground", async () => {
    let focusHandler = null;
    let availableCount = 1;
    const result = await runUserscript(
      CHATGPT_SCRIPT,
      async (url) => {
        if (url === "/backend-api/wham/rate-limit-reset-credits") {
          return response(200, {
            available_count: availableCount,
            credits: Array.from({ length: availableCount }, (_, index) => ({
              status: "available",
              expires_at: `2026-08-${String(9 + index).padStart(2, "0")}T16:00:00Z`,
            })),
          });
        }
        return response(500, {});
      },
      undefined,
      {
        addEventListener: (event, handler) => {
          if (event === "focus") focusHandler = handler;
        },
        document: {
          hidden: false,
          addEventListener: () => {},
        },
      },
    );
    expect(result.posts[0].resetCredits).toBe(1);

    availableCount = 2;
    focusHandler();
    for (let i = 0; i < 8; i++) await Promise.resolve();
    await new Promise((resolve) => setImmediate(resolve));

    expect(result.posts.at(-1).resetCredits).toBe(2);
  });

  it("accepts camelCase wrappers but never promotes a short window to weekly", async () => {
    const wrapped = await runUserscript(CHATGPT_SCRIPT, async (url) =>
      url.includes("rate-limit-reset-credits")
        ? response(500, {})
        : response(200, {
        data: {
          usage: {
            rateLimit: {
              primaryWindow: {
                usedPercent: 20,
                limitWindowSeconds: 18_000,
                resetAt: 1_785_000_000,
              },
              secondaryWindow: {
                usedPercent: 31,
                limitWindowSeconds: 604_800,
                resetAt: 1_785_600_000,
              },
            },
          },
        },
        }),
    );
    expect(wrapped.posts[0].session.percent).toBe(20);
    expect(wrapped.posts[0].weekly).toBeUndefined();

    const shortOnly = await runUserscript(CHATGPT_SCRIPT, async (url) =>
      url.includes("rate-limit-reset-credits")
        ? response(500, {})
        : response(200, {
        rate_limit: {
          primary_window: {
            used_percent: 99,
            limit_window_seconds: 18_000,
            reset_at: 1_785_000_000,
          },
        },
        }),
    );
    expect(shortOnly.posts).toEqual([
      {
        session: {
          percent: 99,
          resetsAt: "2026-07-25T17:20:00.000Z",
        },
      },
    ]);
  });
});

describe("provider capture accuracy", () => {
  it("uses separate Codex and Spark buckets from the observed account response", async () => {
    const result = await runUserscript(CHATGPT_SCRIPT, async (url) => url.includes("reset-credits")
      ? response(500, {}) : response(200, {
        rateLimits: { primary: { usedPercent: 99, resetsAt: 1788790631 } },
        rateLimitsByLimitId: {
          codex: { primary: { usedPercent: 78, windowDurationMins: 10080, resetsAt: 1788790631 } },
          codex_bengalfox: {
            primary: { usedPercent: 0, windowDurationMins: 300, resetsAt: 1788739115 },
            secondary: { usedPercent: 0, windowDurationMins: 10080, resetsAt: 1789325915 },
          },
        },
      }));
    expect(result.posts[0].session.percent).toBe(78);
    expect(result.posts[0].weekly).toEqual({ percent: 0, resetsAt: new Date(1788739115000).toISOString() });
    expect(result.posts[0].additionalLimits).toEqual([{ id: "spark_secondary", label: "Spark 7d", used: 0, reset: 1789325915 }]);
  });

  it("recognizes additional_rate_limits by explicit Spark identity and accepts ms resets", async () => {
    const result = await runUserscript(CHATGPT_SCRIPT, async (url) => url.includes("reset-credits")
      ? response(500, {}) : response(200, {
        rate_limit: { primary_window: { used_percent: 12, reset_at: 1788790631000 } },
        additional_rate_limits: [
          { limit_name: "GPT-5.3-Codex-Spark", rate_limit: { primary_window: { used_percent: 34, reset_at: 1788739115 } } },
          { limit_name: "Code review", rate_limit: { primary_window: { used_percent: 99 } } },
        ],
      }));
    expect(result.posts[0].session.resetsAt).toBe(new Date(1788790631000).toISOString());
    expect(result.posts[0].weekly.percent).toBe(34);
  });

  it("prefers nested named buckets over an outer legacy snapshot", async () => {
    const result = await runUserscript(CHATGPT_SCRIPT, async (url) => url.includes("reset-credits")
      ? response(500, {}) : response(200, {
        rate_limit: { primary_window: { used_percent: 99 } },
        data: { rateLimitsByLimitId: { codex: { primary: { usedPercent: 12 } } } },
      }));
    expect(result.posts[0].session.percent).toBe(12);
  });

  it.each([null, "", " ", false, [], {}])("rejects absent/coerced percentages and credit counts: %j", async (value) => {
    const chat = await runUserscript(CHATGPT_SCRIPT, async (url) => response(200,
      url.includes("reset-credits") ? { available_count: value } : { rate_limit: { primary_window: { utilization: value } } }));
    expect(chat.posts).toEqual([]);
    const claude = await runUserscript(CLAUDE_SCRIPT, async (url) => response(200,
      url === "/api/organizations" ? [{ uuid: "test", capabilities: ["chat"] }] : { five_hour: { utilization: value } }));
    expect(claude.posts).toEqual([]);
    const cursor = await runUserscript(CURSOR_SCRIPT, async (url) => url.includes("filtered-usage-events")
      ? response(500, {}) : response(200, { used: value, limit: 100 }));
    expect(cursor.posts).toEqual([]);
  });

  it("preserves Claude fractional usage and ignores an invalid reset", async () => {
    const result = await runUserscript(CLAUDE_SCRIPT, async (url) => response(200,
      url === "/api/organizations" ? [{ uuid: "test", capabilities: ["chat"] }]
        : { five_hour: { utilization: 99.6, resets_at: 1e30 } }));
    expect(result.posts[0].session).toEqual({ percent: 99.6, resetsAt: null });
  });

  it.each([{}, { usageEventsDisplay: null }, { totalUsageEventsCount: 2, usageEventsDisplay: [] }])(
    "rejects missing or prematurely empty Cursor event pages: %j", async (body) => {
      const result = await runUserscript(CURSOR_SCRIPT, async (url) => url.includes("filtered-usage-events")
        ? response(200, body) : response(500, {}));
      expect(result.posts).toEqual([]);
    });

  it.each([-1, "invalid", false, 1.5])("rejects invalid Cursor token counts: %j", async (inputTokens) => {
    const result = await runUserscript(CURSOR_SCRIPT, async (url) => url.includes("filtered-usage-events")
      ? response(200, { totalUsageEventsCount: 1, usageEventsDisplay: [
        { isTokenBasedCall: true, timestamp: 1784219400000, tokenUsage: { inputTokens } },
      ] }) : response(500, {}));
    expect(result.posts).toEqual([]);
  });

  it("does not infer billing-cycle tokens from an end date alone", async () => {
    const result = await runUserscript(CURSOR_SCRIPT, async (url) => url.includes("filtered-usage-events")
      ? response(200, { usageEventsDisplay: [], totalUsageEventsCount: 0 })
      : response(200, { used: 10, limit: 100, billingCycleEnd: "2026-08-01T00:00:00+08:00" }));
    expect(result.posts[0]).toEqual({ events: [], quota: { percent: 10, resetsAtMs: 1785513600000 } });
  });
});

describe("Cursor usage userscript", () => {
  it("uploads two independent pools without inventing Total or token events", async () => {
    const result = await runUserscript(CURSOR_SCRIPT, async (url) => url.includes("filtered-usage-events")
      ? response(500, {})
      : response(200, { firstParty: { used: 20, limit: 100 }, api: { usedPercent: 12.5 }, billingCycleEnd: "2026-08-01T00:00:00.123+08:00" }));
    expect(result.posts).toHaveLength(1);
    expect(result.posts[0].quota).toBeUndefined();
    expect(result.posts[0].events).toBeUndefined();
    expect(result.posts[0].additionalLimits).toEqual([
      { id: "cursor_models", label: "Cursor Models", used: 20, reset: 1785513600 },
      { id: "other_models", label: "Other Models", used: 12.5, reset: 1785513600 },
    ]);
    expect(result.logs.some(line => line.includes("NaN"))).toBe(false);
  });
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
      billing_cycle_start: "2026-07-01T00:00:00+08:00",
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

  it("shows ChatGPT normal and Spark as independent summary gauges", () => {
    const html = readFileSync(
      new URL("../../../../relay/php/board.html", import.meta.url),
      "utf8",
    );
    expect(html).toContain("grid-template-columns:repeat(4,minmax(0,1fr))");
    expect(html).toContain('if(t.id==="codex")return[{slot:t.h5,label:"正常"},{slot:t.week,label:"Spark"}]');
    expect(html).toContain(
      "flatMap(t=>summaryQuotaWindows(t).map(window=>quotaGauge(t,window))).slice(0,4)",
    );
  });
});

describe("relay reset history", () => {
  it("keeps unreported reset-card grant dates unknown in the server table", () => {
    const board = readFileSync(
      new URL("../../../../relay/php/board.html", import.meta.url),
      "utf8",
    );
    const relay = readFileSync(
      new URL("../../../../relay/php/index.php", import.meta.url),
      "utf8",
    );
    expect(board).toContain('id="reset-history-panel"');
    expect(board).toContain('id="reset-history"');
    expect(board).toContain("/api/quota/reset-history?limit=200");
    expect(board.includes("到期时间 − ${Number(event.validity_days)||7} 天")).toBe(false);
    expect(board.includes('class="reset-time">未知')).toBe(true);
    const script = board.match(/<script>([\s\S]*)<\/script>/)?.[1];
    expect(script).toBeTruthy();
    expect(() => new Function(script)).not.toThrow();
    expect(relay.includes("const RESET_CREDIT_VALIDITY_SECONDS")).toBe(false);
    expect(relay).toContain("'/api/quota/reset-history'");
  });
});

describe("relay page metadata", () => {
  it("uses the same non-empty data-list favicon in the Rust and PHP boards", () => {
    const web = readFileSync(new URL("../../../../web/board.html", import.meta.url), "utf8");
    const php = readFileSync(
      new URL("../../../../relay/php/board.html", import.meta.url),
      "utf8",
    );
    const iconPattern =
      /<link rel="icon" type="image\/svg\+xml" href="(data:image\/svg\+xml,[^"]+)" \/>/;
    const webIcon = web.match(iconPattern)?.[1];
    const phpIcon = php.match(iconPattern)?.[1];
    expect(webIcon).toBeTruthy();
    expect(phpIcon).toBe(webIcon);
    expect(webIcon).toContain("%3Ccircle");
    expect(webIcon).toContain("%3Cpath");
    expect(web).not.toContain('rel="icon" href="data:,"');
    expect(php).not.toContain('rel="icon" href="data:,"');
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
      /\.full-use-row\s*\{[^}]*display:\s*grid;[^}]*grid-template-columns:\s*88px minmax\(0, 1fr\) 46px;/s,
    );
    expect(css).toMatch(/\.full-gauge\s*\{[^}]*width:\s*auto;[^}]*min-width:\s*0;/s);
    expect(css).not.toMatch(/\.full-gauge\s*\{[^}]*width:\s*100%;/s);
    // Windows full view stacks the tool name on its own line, while preserving all five metric
    // columns: window label | gauge | pct | reset countdown | window tokens. Full mode is slightly
    // wider than normal/compact so Windows text scaling cannot push the two right columns outside.
    expect(winCss).toMatch(/\.board\.win \.full-quota-group\s*\{[^}]*display:\s*block;/s);
    expect(winCss).toMatch(/\.board\.win \.full-quota-group\s*\{[^}]*padding-right:\s*14px;/s);
    expect(winCss).toContain("grid-template-columns: 60px minmax(0, 1fr) 46px;");
    expect(winCss).toContain("grid-template-columns: 18px minmax(40px, 1fr) 31px 125px 45px;");
    expect(winCss).toMatch(/\.board\.win \.full-quota-metrics\s*\{[^}]*gap:\s*0;/s);
    expect(winCss).toMatch(/\.board\.win \.full-quota-metric\s*\{[^}]*min-height:\s*8px;/s);
    expect(winCss).toMatch(/\.board\.win \.full-quota-name\s*\{[^}]*margin-bottom:\s*2px;/s);
    expect(winCss).toMatch(/\.board\.win \.full-quota-group \+ \.full-quota-group\s*\{[^}]*margin-top:\s*2px;/s);
    expect(winCss).toMatch(
      /\.board\.win\.full \.tool-name,\s*\.board\.win\.full \.full-quota-name,\s*\.board\.win\.full \.full-use-name\s*\{[^}]*font-size:\s*7px;[^}]*font-weight:\s*400;[^}]*color:\s*var\(--dim\);/s,
    );
    expect(winCss).toMatch(
      /\.board\.win\.full \.task-time,\s*\.board\.win\.full \.task-tokens,\s*\.board\.win\.full \.full-use-total\s*\{[^}]*font-size:\s*7px;[^}]*font-weight:\s*600;[^}]*color:\s*var\(--fg\);/s,
    );
    expect(winCss).toMatch(/\.board\.win\.full \.full-quota-reset,\s*\.board\.win\.full \.full-quota-tokens\s*\{[^}]*font-size:\s*7px;[^}]*font-weight:\s*400;[^}]*color:\s*var\(--dim2\);/s);
    expect(winCss).toMatch(/\.board\.win \.full-quota-reset\s*\{[^}]*text-align:\s*left;[^}]*text-overflow:\s*clip;/s);
    expect(winCss).toMatch(/\.board\.win \.full-quota-tokens\s*\{[^}]*display:\s*block;[^}]*text-align:\s*right;[^}]*text-overflow:\s*clip;/s);
    expect(winCss).not.toMatch(/\.board\.win \.full-quota-tokens\s*\{[^}]*display:\s*none;/s);
    expect(winCss).toMatch(/\.board\.win \.full-node-name\s*\{[^}]*font-size:\s*7px;[^}]*font-weight:\s*560;/s);
    expect(winCss).toMatch(/\.board\.win\.full \.tool-section\s*\{[^}]*padding-top:\s*4px;[^}]*padding-bottom:\s*4px;/s);
    expect(winCss).toMatch(/\.board\.win\.full \.task-row\s*\{[^}]*min-height:\s*12px;[^}]*line-height:\s*12px;/s);
    expect(winCss).toMatch(/\.board\.win \.full-sec-title,[^}]*white-space:\s*nowrap;/s);
    expect(app).toContain("const WINDOWS_FULL_WIDGET_WIDTH = 304;");
    expect(app).toContain(
      "const targetWidth = IS_WINDOWS && full ? WINDOWS_FULL_WIDGET_WIDTH : WIDGET_WIDTH;",
    );
    expect(app).toContain("new LogicalSize(targetWidth, target)");
  });

  it("keeps the 4-inch screen aligned with the desktop task, quota, and token sections", () => {
    const appPackage = JSON.parse(
      readFileSync(new URL("../../../package.json", import.meta.url), "utf8"),
    );
    const app = readFileSync(new URL("../../App.tsx", import.meta.url), "utf8");
    const firmware = readFileSync(
      new URL("../../../../firmware/aistatus_large_screen/aistatus_large_screen.ino", import.meta.url),
      "utf8",
    );
    const firmwareVersion = firmware.match(/#define AISTATUS_VERSION "([^"]+)"/)?.[1];
    const firstFunction = firmware.indexOf("uint16_t accentFor(");
    const failureKindDeclaration = firmware.indexOf("enum FailureKind");
    expect(app).toContain("v{appPackage.version}");
    expect(firmwareVersion).toMatch(/^\d+\.\d+\.\d+$/);
    expect(failureKindDeclaration).toBeGreaterThan(-1);
    expect(failureKindDeclaration).toBeLessThan(firstFunction);
    expect(firmware).toContain('lcd.print("AISTATUS+ v" AISTATUS_VERSION)');
    expect(firmware).toContain('lcd.print("TOKEN")');
    expect(firmware).toContain('addQuota("cursor","Grok Build",C_ACC_CUR);');
    expect(firmware).toContain('JsonObject residentQuota=n["quota_usage"].as<JsonObject>();');
    expect(firmware).toContain('if(nd.online && !qu.isNull())');
    expect(firmware).toContain('bool hasResident=nd.online && !residentQuota[tid.c_str()].isNull();');
    expect(firmware).toContain('if(nd.online){\n      for(JsonPair kv : residentQuota)');
    expect(firmware).toContain("enum ScreenPage : uint8_t { PAGE_QUOTA, PAGE_TASKS, PAGE_TOKEN, PAGE_COUNT };");
    expect(firmware).toContain("const int QUOTA_CARD_H=80, QUOTA_CARD_GAP=8;");
    expect(firmware).toContain("const int TASK_ROW_H=26, TASK_ROWS_PER_PAGE=9, MAX_TASK_PAGES=20;");
    expect(firmware).toContain("void drawQuotaCard(const QuotaTool& q,int y)");
    expect(firmware).toContain("void drawTaskContent()");
    expect(firmware).toContain("void drawTokenContent()");
    expect(firmware).toContain("bool buttonPressed(ButtonState& b,unsigned long now)");
    expect(firmware).toContain("b.armed=false; // 必须稳定释放后才重新上膛");
    expect(firmware).toContain("BUTTON_RETRIGGER_GUARD_MS=350");
    expect(firmware).toContain("if(p1)changePage(-1);");
    expect(firmware).toContain("if(p2)changePage(1);");
    expect(firmware).toContain('help=String("K1 <  K2 >  K3 ")+action+"  K4 HOLD";');
    expect(firmware).toContain("WiFi.disconnect(true,false)");
    expect(firmware).toContain("if(g_wifiReconnectAttempts>3) restartWiFiRadio();");
    expect(firmware).toContain("http.useHTTP10(true);");
    expect(firmware).toContain('http.addHeader("Accept-Encoding","identity");');
    expect(firmware).toContain('http.addHeader("Connection","close");');
    expect(firmware).toContain("http.setReuse(false); http.setConnectTimeout(4000); http.setTimeout(4000);");
    expect(firmware).toContain("secure.setCACert(RELAY_ROOT_CA);");
    expect(firmware).not.toContain("secure.setInsecure();");
    expect(firmware).toContain('configTzTime(TZ_INFO,"ntp.aliyun.com","time.cloudflare.com","pool.ntp.org");');
    expect(firmware.match(/configTzTime\(/g)).toHaveLength(1);
    expect(firmware).toContain('setTrustedClock(seed,g_persistedClock>=build');
    expect(firmware).toContain('if(https && responseStatus>0 && verifiedDate.length())applyVerifiedHttpDate(verifiedDate);');
    expect(firmware).toContain('prefs.putULong64("verified",(uint64_t)epoch)');
    expect(firmware).toContain("const size_t FETCH_MAX_PAYLOAD_BYTES=64*1024");
    expect(firmware).toContain("LimitedStringStream sink(payload,FETCH_MAX_PAYLOAD_BYTES);");
    expect(firmware).toContain("const int FETCH_ERR_EMPTY=-1006, FETCH_ERR_TRUNCATED=-1007, FETCH_ERR_NOT_JSON=-1008;");
    expect(firmware).toContain("bool validateResponseBody(int& resultCode,int httpStatus,const String& payload)");
    expect(firmware).toContain("action=response_body_retry");
    expect(firmware).toContain("if(g_transportFailures>=TRANSPORT_FAIL_RESET) g_transportRecoveryPending=true;");
    expect(firmware).toContain("void drawFailureScreen(FailureKind kind,int code,const String& detail)");
    expect(firmware).toContain('lcd.print("完整日志: USB 串口 115200")');
    expect(firmware).toContain('else if(!lastScreen.startsWith("ERR:")) drawMsg("WiFi","正在重新连接",C_YELLOW);');
    expect(firmware).toContain("const int FETCH_ERR_PARSE=-1001");
    expect(firmware).toContain("code==FETCH_ERR_NOT_JSON || code==FETCH_ERR_TOO_LARGE)return FAIL_DATA;");
    expect(firmware).toContain("if(code<0 && code>-1000)return FAIL_TRANSPORT;");
    expect(firmware).not.toContain('if(code==-2) next="数据异常";');
    expect(firmware).not.toContain("code!=-2");
    expect(firmware).toContain('if(kind==FAIL_DATA) next="数据异常 "+g_lastParseCode;');
    expect(firmware).toContain('else if(kind==FAIL_HTTP) next="中转异常";');
    expect(firmware).toContain("DeserializationError jsonError=deserializeJson(doc,payload);");
    expect(firmware).toContain('const char* code=(int)jsonError.code()==1?"B01":((int)jsonError.code()==2?"B02":"J01");');
    expect(firmware).toContain('return failParse("S02","missing_ok",payload);');
    expect(firmware).toContain('return failParse("S04","missing_nodes",payload);');
    expect(firmware).toContain('Serial.printf("[AISP][%lu][ERROR_BEGIN]');
    expect(firmware).toContain('Serial.printf("[AISP][%lu][ERROR_BODY_BEGIN]');
    expect(firmware).toContain("Serial.write((const uint8_t*)payload.c_str(),loggedBytes);");
    expect(firmware).toContain("body_truncated=%d");
    expect(firmware).toContain('Serial.printf("[AISP][%lu][ERROR_END]');
    expect(firmware).toContain('Serial.printf("[AISP][%lu][HTTP]');
    expect(firmware).toContain('Serial.printf("[AISP][%lu][PARSE_OK]');
    expect(firmware).toContain('const char* responseHeaders[]={"Content-Type","Content-Length","Content-Encoding","Transfer-Encoding","Date"};');
    expect(firmware).toContain('bool recoverableNetworkFailure=kind==FAIL_TRANSPORT || code==FETCH_ERR_TLS_CLOCK;');
    expect(firmware).toContain("int bodyResult=http.writeToStream(&sink);");
    expect(firmware).not.toContain("payload=http.getString()");
    expect(firmware).toContain('"数据异常 "+g_lastParseCode');
    expect(firmware).toContain('if(!doc["nodes"].is<JsonArray>())');
    expect(firmware).toContain("HTTPClient::errorToString(code)");
    expect(firmware).toContain("g_failureKindStreak<FETCH_FAIL_GRACE && g_fetchFailures<FETCH_FAIL_GRACE");
    expect(firmware).toContain('Serial.printf("[AISP][%lu][FAIL]');
    expect(firmware).toContain('Serial.printf("[AISP][%lu][UI] redraw=full');
    expect(firmware).toContain("if(fetchIsHung(now,hungFetch,hungElapsed))");
    expect(firmware).toContain("if(g_manualRestartPending && now-g_manualRestartAt>=MANUAL_RESTART_DELAY_MS){ ESP.restart(); return; }");
    expect(firmware).not.toContain("SHOW_CHATGPT_5H");
    expect(firmware).toContain('drawSummaryGauge(123,g_quota[codex],g_quota[codex].sesUsed,"正常")');
    expect(firmware).toContain('drawSummaryGauge(197,g_quota[codex],g_quota[codex].wkUsed,"Spark")');
    expect(firmware).toContain("void drawChatGPTQuotaMetric(const QuotaTool& q");
    expect(firmware).toContain('drawChatGPTQuotaMetric(q,x+18,y+29,"正常",q.sesUsed,q.sesReset,false);');
    expect(firmware).toContain('drawChatGPTQuotaMetric(q,x+18,y+54,"Spark",q.wkUsed,q.wkReset,true);');
    expect(firmware).toContain("const int FETCH_FAIL_GRACE=3");
    expect(firmware).toContain("drawFailureScreen(kind,code,detail);");
    expect(firmware).toContain('next="重连中"');
    expect(firmware).toContain('else if(kind==FAIL_TLS) next="TLS 异常";');
    expect(firmware).toContain("String bodySig=buildBodySig(), quotaSig=buildQuotaSig(), tokenSig=buildTokenSig();");
    expect(firmware).toContain("if(quotaChanged)drawSummaryQuota();");
    expect(firmware).toContain("if(bodyChanged || nodeCountChanged)drawSummaryTasks();");
    expect(firmware).toContain("if(tokenChanged)drawSummaryTokens();");
    expect(firmware).toContain("if(g_page==PAGE_QUOTA && quotaChanged)drawQuotaContent();");
    expect(firmware).toContain("RUN_BLINK_MS=1000");
    expect(firmware).toContain("lastBlink=now; g_blinkOn=!g_blinkOn; redrawRunningMarkers();");
    expect(firmware).not.toContain("steps*RUN_BLINK_MS");
    expect(firmware).toContain('xTaskCreatePinnedToCore(fetchWorker,"aisp-fetch",12288,nullptr,1,&g_fetchWorkerTask,0)');
    expect(firmware).toContain("ulTaskNotifyTake(pdTRUE,portMAX_DELAY);");
    expect(firmware).toContain("xTaskNotifyGive(g_fetchWorkerTask);");
    expect(firmware.match(/xTaskCreatePinnedToCore\(/g)).toHaveLength(1);
    expect(firmware).toContain("connectWiFi();\n  if(WiFi.status()==WL_CONNECTED)requestFetchAsync();");
    expect(firmware).not.toContain("connectWiFi(); update(true);");
    expect(firmware).not.toContain("void update(bool force)");
    expect(firmware).toContain("consumeFetchResult();");
    expect(firmware).not.toContain("update(false);");
    expect(firmware).toContain('String day=g_dayTotal>0?fmtTokens(g_dayTotal):String("-");');
    expect(firmware).toContain('String mon=g_monTotal>0?fmtTokens(g_monTotal):String("-");');
    expect(firmware).toContain('if(rem<0) return String(moment);');
    expect(firmware).toContain('if(vs=="running")return 3;');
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
  it("uses Claude Code, ChatGPT, Cursor on the server board and API", () => {
    const board = readFileSync(
      new URL("../../../../relay/php/board.html", import.meta.url),
      "utf8",
    );
    const relay = readFileSync(
      new URL("../../../../relay/php/index.php", import.meta.url),
      "utf8",
    );
    expect(board).toContain('const TOOL_ORDER=["claude_code","codex","cursor"]');
    expect(board).toContain('codex:"ChatGPT"');
    expect(relay).toContain("$tool['tool_name'] = 'ChatGPT'");
    expect(board).toContain("const tools=orderedTools(n.tools)");
    expect(board).toContain("allTools=orderedTools(u.tools)");
    expect(board).toContain("tools=orderedTools(w.tools)");
    expect(relay.match(/usort\(\$toolsOut, 'compare_tools'\)/g)).toHaveLength(2);
  });
});

describe("release version synchronization", () => {
  it("keeps desktop manifests synchronized and permits independent firmware releases", () => {
    const packageJson = JSON.parse(
      readFileSync(new URL("../../../package.json", import.meta.url), "utf8"),
    );
    const packageLock = JSON.parse(
      readFileSync(new URL("../../../package-lock.json", import.meta.url), "utf8"),
    );
    const tauriConfig = JSON.parse(
      readFileSync(new URL("../../../src-tauri/tauri.conf.json", import.meta.url), "utf8"),
    );
    const cargoToml = readFileSync(
      new URL("../../../src-tauri/Cargo.toml", import.meta.url),
      "utf8",
    );
    const cargoLock = readFileSync(
      new URL("../../../src-tauri/Cargo.lock", import.meta.url),
      "utf8",
    );
    const firmware = readFileSync(
      new URL("../../../../firmware/aistatus_large_screen/aistatus_large_screen.ino", import.meta.url),
      "utf8",
    );
    const cargoVersion = cargoToml.match(/\[package\][\s\S]*?version = "([^"]+)"/)?.[1];
    const cargoLockVersion = cargoLock.match(
      /\[\[package\]\]\s+name = "aistatusplus"\s+version = "([^"]+)"/,
    )?.[1];
    const firmwareVersion = firmware.match(/#define AISTATUS_VERSION "([^"]+)"/)?.[1];

    expect(packageLock.version).toBe(packageJson.version);
    expect(packageLock.packages[""].version).toBe(packageJson.version);
    expect(tauriConfig.version).toBe(packageJson.version);
    expect(cargoVersion).toBe(packageJson.version);
    expect(cargoLockVersion).toBe(packageJson.version);
    expect(firmwareVersion).toMatch(/^\d+\.\d+\.\d+$/);
  });
});
