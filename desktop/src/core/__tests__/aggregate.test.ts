import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { FullBoard } from "../../components/FullBoard";
import { TaskRow } from "../../components/TaskRow";
import { ToolSection } from "../../components/ToolSection";
import {
  aggregateQuota,
  aggregateUsage,
  blockedQuotaDisplay,
  claudeCalibrationReady,
  claudeCalibrationTitle,
  formatBlockedQuota,
  formatCountdown,
  formatInferredReset,
  formatUsageTokens,
  formatWindowCountdown,
  formatWindowReset,
  nodeToolGroups,
  quotaIsWeekly,
  quotaRemaining,
  quotaWindowVisible,
} from "../aggregate";
import { residentToolIds, residentUsageToolIds } from "../tools";
import type { NodeSnapshot, TaskInfo, ToolInfo } from "../types";

const NOW = new Date("2026-07-16T12:00:00+08:00").getTime();
const epoch = (iso: string) => Math.floor(new Date(iso).getTime() / 1000);

it("uses an amber warning triangle instead of an idle online ring for a low quota", () => {
  const html = renderToStaticMarkup(
    createElement(ToolSection, {
      tool: tool({
        quota_usage: {
          h5_used: 100,
          h5_reset: 0,
          week_used: 8,
          week_reset: 0,
        },
      }),
      tasks: [],
      network: "ok",
    }),
  );
  expect(html).toContain('class="quota-warning-icon"');
  expect(html).not.toContain('class="status-icon online"');
});

it("places the current task token count after elapsed time", () => {
  const html = renderToStaticMarkup(
    createElement(TaskRow, {
      task: task({ elapsed_seconds: 192, tokens: 371_000 }),
    }),
  );
  expect(html.indexOf('class="task-time"')).toBeLessThan(html.indexOf('class="task-tokens"'));
  expect(html).toContain("03:12");
  expect(html).toContain("· 371.0k");
});

it("shows the compact countdown before the exact reset clock", () => {
  expect(formatWindowCountdown(epoch("2026-07-16T13:32:00+08:00"), NOW)).toBe(
    "1h32m · 13:32",
  );
  expect(formatWindowCountdown(epoch("2026-07-18T13:32:00+08:00"), NOW)).toBe(
    "2d01h · 7/18 13:32",
  );
});

function tool(over: Partial<ToolInfo> = {}): ToolInfo {
  return {
    tool_id: "claude_code",
    tool_name: "Claude Code",
    status: "connected",
    updated_at: "",
    ...over,
  };
}

function task(over: Partial<TaskInfo> = {}): TaskInfo {
  return {
    task_id: "t1",
    tool_id: "claude_code",
    workspace: "aistatus",
    title: "t",
    summary: "editing",
    visible_status: "running",
    elapsed_seconds: 10,
    updated_at: "",
    ...over,
  };
}

function node(over: Partial<NodeSnapshot> = {}): NodeSnapshot {
  return {
    id: "n1",
    name: "PC-A",
    online: true,
    network: "ok",
    tools: [],
    tasks: [],
    ...over,
  };
}

describe("aggregateQuota", () => {
  it("keeps live card dates separate from the authoritative count and hides expired details", () => {
    const current = node({quota_usage:{codex:{h5_used:0,h5_reset:0,week_used:0,week_reset:0,reset_credits:3,
      reset_credit_cards:[{granted_at:100,expires_at:NOW/1000+86400},{granted_at:50,expires_at:NOW/1000-1}]}}});
    const result=aggregateQuota([current],NOW)[0];
    expect(result.resetCredits).toBe(3);
    expect(result.resetCreditsTotalEarned).toBeUndefined();
    expect(result.resetCreditCards).toEqual([{granted_at:100,expires_at:NOW/1000+86400}]);
  });
  it("keeps cumulative card counts when availability is unknown and takes the latest device sample", () => {
    const sample = (time: number, total: number) => node({ quota_usage: { codex: {
      h5_used: 0, h5_reset: 0, week_used: 0, week_reset: 0,
      reset_credits_total_earned: total, extras_updated_at: time,
    } } });
    const result = aggregateQuota([sample(200, 0), sample(100, 9)], NOW);
    expect(result).toHaveLength(1);
    expect(result[0].resetCredits).toBeUndefined();
    expect(result[0].resetCreditsTotalEarned).toBe(0);
  });
  it("retains the latest independent pool without summing machines and hides stale samples", () => {
    const sample = (time: number, used: number) => node({ quota_usage: { cursor: {
      h5_used: 0, h5_reset: 0, week_used: 0, week_reset: 0,
      limits_updated_at: time,
      additional_limits: [{ id: "other_models", label: "Other Models", used, reset: 0 }],
    } } });
    const old = sample(NOW / 1000 - 60, 95);
    const fresh = sample(NOW / 1000, 12.5);
    for (const nodes of [[old, fresh], [fresh, old]]) {
      const result = aggregateQuota(nodes, NOW);
      expect(result[0].windows).toEqual([]);
      expect(result[0].additionalLimits?.[0].used).toBe(12.5);
    }
    expect(aggregateQuota([fresh], NOW + 3601000)).toEqual([]);
  });
  it("shows one entry per AI no matter how many machines report it", () => {
    const usage = { h5_used: 40, h5_reset: epoch("2026-07-16T15:00:00+08:00"), week_used: 10, week_reset: 0 };
    const nodes = [
      node({ id: "a", tools: [tool({ quota_usage: usage })] }),
      node({ id: "b", name: "PC-B", tools: [tool({ quota_usage: usage })] }),
    ];
    const out = aggregateQuota(nodes, NOW);
    expect(out).toHaveLength(1);
    expect(out[0].toolId).toBe("claude_code");
  });

  it("keeps the higher usage when two machines describe the same window", () => {
    const reset = epoch("2026-07-16T15:00:00+08:00");
    const nodes = [
      node({ id: "a", tools: [tool({ quota_usage: { h5_used: 40, h5_reset: reset, week_used: -1, week_reset: 0 } })] }),
      node({ id: "b", tools: [tool({ quota_usage: { h5_used: 62, h5_reset: reset, week_used: -1, week_reset: 0 } })] }),
    ];
    const h5 = aggregateQuota(nodes, NOW)[0].windows.find((w) => w.key === "h5");
    expect(h5?.used).toBe(62);
  });

  it("takes the newer window when the resets differ, carrying its own percentage", () => {
    const older = epoch("2026-07-16T13:00:00+08:00");
    const newer = epoch("2026-07-16T17:00:00+08:00");
    const nodes = [
      node({ id: "a", tools: [tool({ quota_usage: { h5_used: 90, h5_reset: older, week_used: -1, week_reset: 0 } })] }),
      node({ id: "b", tools: [tool({ quota_usage: { h5_used: 12, h5_reset: newer, week_used: -1, week_reset: 0 } })] }),
    ];
    const h5 = aggregateQuota(nodes, NOW)[0].windows.find((w) => w.key === "h5");
    // The stale 90% must not be paired with the fresh window's clock.
    expect(h5).toEqual({ key: "h5", used: 12, reset: newer, tokens: 0 });
  });

  it("sums window tokens across machines that describe the same window", () => {
    // Each machine only counts its own burn, so one account-level total is the sum —
    // while the percentage (account-level already) still takes the higher reading.
    const reset = epoch("2026-07-16T15:00:00+08:00");
    const nodes = [
      node({ id: "a", tools: [tool({ quota_usage: { h5_used: 40, h5_reset: reset, week_used: -1, week_reset: 0, h5_tokens: 800_000 } })] }),
      node({ id: "b", tools: [tool({ quota_usage: { h5_used: 62, h5_reset: reset, week_used: -1, week_reset: 0, h5_tokens: 200_000 } })] }),
    ];
    const h5 = aggregateQuota(nodes, NOW)[0].windows.find((w) => w.key === "h5");
    expect(h5).toEqual({ key: "h5", used: 62, reset: reset, tokens: 1_000_000 });
  });

  it("drops a stale window's tokens when a newer window wins", () => {
    const older = epoch("2026-07-16T13:00:00+08:00");
    const newer = epoch("2026-07-16T17:00:00+08:00");
    const nodes = [
      node({ id: "a", tools: [tool({ quota_usage: { h5_used: 90, h5_reset: older, week_used: -1, week_reset: 0, h5_tokens: 5_000_000 } })] }),
      node({ id: "b", tools: [tool({ quota_usage: { h5_used: 12, h5_reset: newer, week_used: -1, week_reset: 0, h5_tokens: 300_000 } })] }),
    ];
    const h5 = aggregateQuota(nodes, NOW)[0].windows.find((w) => w.key === "h5");
    expect(h5?.tokens).toBe(300_000); // the dead window's burn must not inflate the fresh one
  });

  it("treats missing token fields (older nodes) as zero", () => {
    const reset = epoch("2026-07-16T15:00:00+08:00");
    const nodes = [
      node({ id: "a", tools: [tool({ quota_usage: { h5_used: 40, h5_reset: reset, week_used: -1, week_reset: 0, h5_tokens: 800_000 } })] }),
      node({ id: "b", tools: [tool({ quota_usage: { h5_used: 41, h5_reset: reset, week_used: -1, week_reset: 0 } })] }),
    ];
    const h5 = aggregateQuota(nodes, NOW)[0].windows.find((w) => w.key === "h5");
    expect(h5?.tokens).toBe(800_000);
  });

  it("drops a window that already reset, and hides an all-zero non-number", () => {
    const nodes = [
      node({
        tools: [
          tool({
            quota_usage: {
              h5_used: 80,
              h5_reset: epoch("2026-07-16T09:00:00+08:00"), // already past NOW
              week_used: 0,
              week_reset: 0, // "no such number"
            },
          }),
        ],
      }),
    ];
    expect(aggregateQuota(nodes, NOW)).toHaveLength(0);
  });

  it("lifts a blocked account to one entry and prefers the hint that names a reset", () => {
    const nodes = [
      node({ id: "a", tools: [tool({ quota: "session|" })] }),
      node({ id: "b", tools: [tool({ quota: "session|9:30pm" })] }),
    ];
    const out = aggregateQuota(nodes, NOW);
    expect(out).toHaveLength(1);
    expect(out[0].blocked?.hint).toBe("session|9:30pm");
    expect(out[0].blocked?.weekly).toBe(false);
  });

  it("ignores tools with neither a limit nor any usage numbers", () => {
    expect(aggregateQuota([node({ tools: [tool({ tool_id: "cursor" })] })], NOW)).toEqual([]);
  });

  it("shows each AI only the windows its plan actually has", () => {
    // Claude = 5h + 周, Codex = 正常/Spark, Cursor = 月 only. A window a plan doesn't have arrives
    // as used:0/reset:0 and must stay hidden — showing it as "0% used" would invent a limit.
    const soon = epoch("2026-07-16T15:00:00+08:00");
    const later = epoch("2026-07-31T23:59:00+08:00");
    const n = node({
      quota_usage: {
        claude_code: { h5_used: 29, h5_reset: soon, week_used: 40, week_reset: later, month_used: 0, month_reset: 0 },
        codex: { h5_used: 0, h5_reset: 0, week_used: 100, week_reset: later, month_used: 0, month_reset: 0 },
        cursor: { h5_used: 0, h5_reset: 0, week_used: 0, week_reset: 0, month_used: 24, month_reset: later },
      },
    });
    const out = aggregateQuota([n], NOW, ["claude_code", "codex", "cursor"]);
    expect(out.map((e) => e.windows.map((w) => w.key))).toEqual([
      ["h5", "weekly"],
      ["weekly"],
      ["month"],
    ]);
    expect(quotaRemaining(out[2].windows[0].used)).toBe(76); // Cursor: 24% used -> 76% left
  });

  it("keeps a real 0% monthly window, which has a reset moment", () => {
    // 0% used with a reset is a genuine reading (fresh billing cycle) — only 0/0 means "no window".
    const n = node({
      quota_usage: {
        cursor: { h5_used: 0, h5_reset: 0, week_used: 0, week_reset: 0, month_used: 0, month_reset: epoch("2026-07-31T23:59:00+08:00") },
      },
    });
    const out = aggregateQuota([n], NOW);
    expect(out[0].windows).toEqual([
      { key: "month", used: 0, reset: epoch("2026-07-31T23:59:00+08:00"), tokens: 0 },
    ]);
  });

  it("treats a node with no monthly field (older build) as having no monthly window", () => {
    const n = node({
      quota_usage: { codex: { h5_used: 12, h5_reset: epoch("2026-07-16T15:00:00+08:00"), week_used: -1, week_reset: 0 } },
    });
    expect(aggregateQuota([n], NOW)[0].windows.map((w) => w.key)).toEqual(["h5"]);
  });

  it("reads a resident reading for a tool that isn't connected", () => {
    // Codex is closed, so it's absent from tools[] — but its Spark percentage still exists.
    const n = node({
      tools: [],
      quota_usage: {
        codex: { h5_used: 20, h5_reset: epoch("2026-07-16T15:00:00+08:00"), week_used: -1, week_reset: 0 },
      },
    });
    const out = aggregateQuota([n], NOW);
    expect(out).toHaveLength(1);
    expect(out[0].toolId).toBe("codex");
    expect(out[0].toolName).toBe("ChatGPT"); // named, not a raw id
    expect(out[0].windows[0].used).toBe(20);
  });

  it("keeps the newest provider extras even when no quota window is present", () => {
    const older = node({
      id: "old",
      quota_usage: {
        claude_code: {
          h5_used: 0,
          h5_reset: 0,
          week_used: 0,
          week_reset: 0,
          current_balance: "$88.00",
          extras_updated_at: 100,
        },
        codex: {
          h5_used: 0,
          h5_reset: 0,
          week_used: 0,
          week_reset: 0,
          reset_credits: 2,
          reset_credits_expire_at: epoch("2026-08-08T12:00:00+08:00"),
          extras_updated_at: 100,
        },
      },
    });
    const newer = node({
      id: "new",
      quota_usage: {
        claude_code: {
          h5_used: 0,
          h5_reset: 0,
          week_used: 0,
          week_reset: 0,
          promotional_credit: "$102.30",
          extras_updated_at: 200,
        },
        codex: {
          h5_used: 0,
          h5_reset: 0,
          week_used: 0,
          week_reset: 0,
          reset_credits: 1,
          reset_credits_expire_at: epoch("2026-08-09T12:00:00+08:00"),
          extras_updated_at: 200,
        },
      },
    });

    const out = aggregateQuota([older, newer], NOW);
    expect(out.find((entry) => entry.toolId === "claude_code")).toMatchObject({
      promotionalCredit: "$102.30",
      windows: [],
    });
    expect(out.find((entry) => entry.toolId === "codex")).toMatchObject({
      resetCredits: 1,
      resetCreditsExpireAt: epoch("2026-08-09T12:00:00+08:00"),
      windows: [],
    });
  });

  it("prefers the resident reading over a connected tool's copy", () => {
    const n = node({
      tools: [tool({ quota_usage: { h5_used: 10, h5_reset: 0, week_used: -1, week_reset: 0 } })],
      quota_usage: {
        claude_code: { h5_used: 77, h5_reset: epoch("2026-07-16T15:00:00+08:00"), week_used: -1, week_reset: 0 },
      },
    });
    expect(aggregateQuota([n], NOW)[0].windows[0].used).toBe(77);
  });

  it("keeps a row for every requested tool, empty where nothing is known", () => {
    // The blank board that started this: quota is resident, so rows can't come and go with
    // whichever AI happens to be running.
    const ids = ["claude_code", "codex", "cursor"];
    const out = aggregateQuota([node({ tools: [] })], NOW, ids);
    expect(out.map((e) => e.toolId)).toEqual(ids);
    expect(out.map((e) => e.toolName)).toEqual(["Claude Code", "ChatGPT", "Grok Build"]);
    expect(out.every((e) => e.windows.length === 0 && !e.blocked)).toBe(true);
  });

  it("keeps the requested order and fills in real readings", () => {
    const n = node({
      quota_usage: {
        codex: { h5_used: 30, h5_reset: epoch("2026-07-16T15:00:00+08:00"), week_used: -1, week_reset: 0 },
      },
    });
    const out = aggregateQuota([n], NOW, ["claude_code", "codex"]);
    expect(out[0].windows).toEqual([]);
    expect(out[1].windows[0].used).toBe(30);
  });
});

describe("blockedQuotaDisplay", () => {
  const h5 = { key: "h5" as const, used: 98, reset: epoch("2026-07-16T15:10:00+08:00"), tokens: 0 };
  const weekly = { key: "weekly" as const, used: 35, reset: epoch("2026-07-23T15:15:00+08:00"), tokens: 0 };
  const base = (): import("../aggregate").QuotaEntry => ({
    toolId: "claude_code",
    toolName: "Claude Code",
    accent: "#ef8068",
    windows: [h5, weekly],
  });

  it("uses the same fixed provider order even when readings arrive out of order", () => {
    const reset = epoch("2026-07-31T23:59:00+08:00");
    const n = node({
      quota_usage: {
        cursor: { h5_used: 0, h5_reset: 0, week_used: 0, week_reset: 0, month_used: 20, month_reset: reset },
        codex: { h5_used: 0, h5_reset: 0, week_used: 30, week_reset: reset },
        claude_code: { h5_used: 40, h5_reset: reset, week_used: 50, week_reset: reset },
      },
    });
    expect(aggregateQuota([n], NOW).map((entry) => entry.toolId)).toEqual([
      "claude_code",
      "codex",
      "cursor",
    ]);
  });

  it("replaces a matching live h5 window in place", () => {
    const entry = { ...base(), blocked: { hint: "session|3:10pm", reset: h5.reset, weekly: false } };
    expect(blockedQuotaDisplay(entry, NOW)).toEqual({ replaceWindow: "h5", showSeparate: false, reset: h5.reset });
  });

  it("replaces a matching live weekly window symmetrically", () => {
    const entry = { ...base(), blocked: { hint: "weekly|Thursday 3:15pm", reset: weekly.reset, weekly: true } };
    expect(blockedQuotaDisplay(entry, NOW)).toEqual({ replaceWindow: "weekly", showSeparate: false, reset: weekly.reset });
  });

  it("ignores an old blocked signal when another node has a newer sampled cycle", () => {
    const entry = { ...base(), blocked: { hint: "session|1pm", reset: h5.reset - 3600, weekly: false } };
    expect(blockedQuotaDisplay(entry, NOW)).toEqual({ replaceWindow: null, showSeparate: false, reset: 0 });
  });

  it("uses the same account's persisted future window when the blocked node lacks an epoch", () => {
    const entry = { ...base(), blocked: { hint: "session|", reset: 0, weekly: false } };
    expect(blockedQuotaDisplay(entry, NOW)).toEqual({ replaceWindow: "h5", showSeparate: false, reset: h5.reset });
  });

  it("keeps an unknown-reset block separate when no sampled window can supply the reset", () => {
    const entry = { ...base(), windows: [weekly], blocked: { hint: "session|", reset: 0, weekly: false } };
    expect(blockedQuotaDisplay(entry, NOW)).toEqual({ replaceWindow: null, showSeparate: true, reset: 0 });
  });
});

describe("aggregateUsage", () => {
  it("sums one AI's tokens across machines and totals them", () => {
    const nodes = [
      node({
        id: "a",
        tools: [tool()],
        usage: { tools: [{ id: "claude_code", d: 100, m: 1000 }] },
      }),
      node({
        id: "b",
        tools: [tool()],
        usage: { tools: [{ id: "claude_code", d: 50, m: 300 }] },
      }),
    ];
    const out = aggregateUsage(nodes);
    expect(out.day).toBe(150);
    expect(out.month).toBe(1300);
    expect(out.tools).toHaveLength(1);
    expect(out.tools[0]).toMatchObject({ id: "claude_code", day: 150, month: 1300, known: true });
  });

  it("names a tool from the ledger even when it isn't connected", () => {
    // Codex closed: its month total is in the ledger but it's absent from tools[].
    // It must still read "ChatGPT", not the raw id.
    const nodes = [node({ tools: [], usage: { tools: [{ id: "codex", d: 0, m: 147_000_000 }] } })];
    const out = aggregateUsage(nodes);
    expect(out.tools[0].name).toBe("ChatGPT");
    expect(out.tools[0].month).toBe(147_000_000);
  });

  it("keeps a zero row for every requested tool", () => {
    const out = aggregateUsage([node({ tools: [] })], ["claude_code", "codex", "cursor"]);
    expect(out.tools.map((t) => t.id)).toEqual(["claude_code", "codex", "cursor"]);
    expect(out.tools.every((t) => t.month === 0)).toBe(true);
    expect(out.day).toBe(0);
  });

  it("lists only the requested tools when a set is given", () => {
    const nodes = [
      node({
        tools: [],
        usage: {
          tools: [
            { id: "codex", d: 1, m: 2 },
            { id: "cursor", d: 3, m: 4 },
          ],
        },
      }),
    ];
    // Cursor switched off in settings: it drops out of the list, but its tokens still count
    // toward the totals the ledger reports.
    const out = aggregateUsage(nodes, ["claude_code", "codex"]);
    expect(out.tools.map((t) => t.id)).toEqual(["claude_code", "codex"]);
    expect(out.month).toBe(6);
  });

  it("names a tool that reports no tokens without changing provider order", () => {
    const nodes = [
      node({
        tools: [tool({ tool_id: "cursor", tool_name: "Cursor" }), tool()],
        usage: { tools: [{ id: "claude_code", d: 5, m: 9 }] },
      }),
    ];
    const out = aggregateUsage(nodes);
    expect(out.tools.map((t) => t.id)).toEqual(["claude_code", "cursor"]);
    const cursor = out.tools[1];
    expect(cursor.known).toBe(false);
    expect(cursor.name).toBe("Grok Build");
  });

  it("keeps provider order regardless of monthly usage", () => {
    const nodes = [
      node({
        tools: [tool(), tool({ tool_id: "codex", tool_name: "ChatGPT" })],
        usage: {
          tools: [
            { id: "claude_code", d: 900, m: 10 },
            { id: "codex", d: 0, m: 5000 },
          ],
        },
      }),
    ];
    expect(aggregateUsage(nodes).tools.map((t) => t.id)).toEqual(["claude_code", "codex"]);
  });

  it("keeps the newest inferred Claude reset record across machines", () => {
    const nodes = [
      node({
        id: "a",
        usage: {
          tools: [],
          quota_resets: {
            h5: { last: 100, next: 500 },
            week: { last: 200, next: 600 },
            month: { last: 300, next: 700 },
          },
        },
      }),
      node({
        id: "b",
        usage: {
          tools: [],
          quota_resets: {
            h5: { last: 150, next: 450 },
            week: { last: 180, next: 650 },
            month: { last: 350, next: 680 },
          },
        },
      }),
    ];

    expect(aggregateUsage(nodes).quotaResets).toEqual({
      h5: { last: 150, next: 500 },
      week: { last: 200, next: 650 },
      month: { last: 350, next: 700 },
    });
  });

  it("uses empty reset records for older nodes", () => {
    const out = aggregateUsage([node()]);
    expect(out.quotaResets).toEqual({
      h5: { last: 0, next: 0 },
      week: { last: 0, next: 0 },
      month: { last: 0, next: 0 },
    });
    expect(claudeCalibrationReady(out.calibration)).toBe(false);
  });

  it("uses the newest ready previous-week Claude calibration", () => {
    const out = aggregateUsage([
      node({
        id: "a",
        usage: {
          tools: [],
          claude_equivalent_calibration: {
            source_week: "2026-W28",
            tokens: 1_000_000,
            percent: 50,
            tokens_per_percent: 20_000,
          },
        },
      }),
      node({
        id: "b",
        usage: {
          tools: [],
          claude_equivalent_calibration: {
            source_week: "2026-W29",
            tokens: 2_400_000,
            percent: 80,
            tokens_per_percent: 30_000,
          },
        },
      }),
    ]);
    expect(out.calibration.source_week).toBe("2026-W29");
    expect(out.calibration.tokens_per_percent).toBe(30_000);
    expect(claudeCalibrationReady(out.calibration)).toBe(true);
    expect(claudeCalibrationTitle(out.calibration)).toContain(
      "2.4m ÷ 80.0%",
    );
  });
});

describe("formatInferredReset", () => {
  it("shows a future same-day reset as a clock", () => {
    expect(
      formatInferredReset(
        { last: epoch("2026-07-16T07:00:00+08:00") * 1000, next: epoch("2026-07-16T15:30:00+08:00") * 1000 },
        NOW,
      ),
    ).toBe("15:30");
  });

  it("marks a past observed reset and includes its date", () => {
    expect(
      formatInferredReset(
        { last: epoch("2026-07-15T11:00:00+08:00") * 1000, next: 0 },
        NOW,
      ),
    ).toBe("↺7/15 11:00");
  });

  it("shows an honest dash when no reset has been observed", () => {
    expect(formatInferredReset({ last: 0, next: 0 }, NOW)).toBe("—");
  });
});

describe("resident usage tools", () => {
  it("adds Claude Design and Claude Chat only to token usage", () => {
    const enabled = { claude_code: true, codex: true, cursor: true };
    expect(residentToolIds(enabled, [])).toEqual(["claude_code", "codex", "cursor"]);
    expect(residentUsageToolIds(enabled, [])).toEqual([
      "claude_code",
      "claude_design",
      "claude_chat",
      "codex",
      "cursor",
    ]);
  });

  it("renders equivalent rows in the token section without empty quota rows", () => {
    const html = renderToStaticMarkup(
      createElement(FullBoard, {
        state: { nodes: [node({ tools: [tool()] })], source: "local", error: "" },
        toolsEnabled: { claude_code: true, codex: false, cursor: false },
      }),
    );
    const sections = html.match(/<section class="full-sec">.*?<\/section>/gs) ?? [];
    expect(sections).toHaveLength(2);
    expect(sections[0]).not.toContain("Claude Design");
    expect(sections[0]).not.toContain("Claude Chat");
    expect(sections[1]).toContain("Claude Design");
    expect(sections[1]).toContain("Claude Chat");
  });
});

describe("nodeToolGroups", () => {
  it("hides a blocked tool's paused tasks and its duplicate limit row", () => {
    const n = node({
      tools: [tool({ quota: "session|9:30pm" })],
      tasks: [task({ task_id: "p", visible_status: "paused" }), task({ task_id: "r" })],
    });
    const groups = nodeToolGroups(n);
    expect(groups).toHaveLength(1);
    expect(groups[0].tool.quota).toBeNull(); // stated once in the quota block instead
    expect(groups[0].tasks.map((t) => t.task_id)).toEqual(["r"]);
  });

  it("drops a blocked tool entirely when nothing of it is still running", () => {
    const n = node({
      tools: [tool({ quota: "session|9:30pm" })],
      tasks: [task({ task_id: "p", visible_status: "paused" })],
    });
    expect(nodeToolGroups(n)).toEqual([]);
  });

  it("keeps a healthy tool with no tasks", () => {
    expect(nodeToolGroups(node({ tools: [tool()] }))).toHaveLength(1);
  });

  it("uses the same provider order inside every computer block", () => {
    const n = node({
      tools: [
        tool({ tool_id: "cursor", tool_name: "Cursor" }),
        tool({ tool_id: "claude_code", tool_name: "Claude Code" }),
        tool({ tool_id: "codex", tool_name: "ChatGPT" }),
      ],
    });
    expect(nodeToolGroups(n).map((group) => group.tool.tool_id)).toEqual([
      "claude_code",
      "codex",
      "cursor",
    ]);
  });
});

describe("formatBlockedQuota", () => {
  it("counts down to an epoch reset", () => {
    const out = formatBlockedQuota(
      { hint: "session|3pm", reset: epoch("2026-07-16T14:30:00+08:00"), weekly: false },
      NOW,
    );
    expect(out.restored).toBe(false);
    expect(out.text).toContain("7/16");
    expect(out.text).toContain("2h30m");
    expect(out.text).not.toContain("14:30");
  });

  it("flips to restored once the reset moment arrives", () => {
    const out = formatBlockedQuota(
      { hint: "session|11am", reset: epoch("2026-07-16T11:59:00+08:00"), weekly: false },
      NOW,
    );
    expect(out.restored).toBe(true);
  });

  it("falls back to the clock hint when there is no epoch", () => {
    const out = formatBlockedQuota({ hint: "session|3pm", reset: 0, weekly: false }, NOW);
    expect(out.text).toContain("7/16");
    expect(out.text).toContain("3h00m");
  });

  it("freezes at restored when the hinted clock time just passed", () => {
    // 11am today is behind us: rolling to tomorrow would be 23h out, past any 5h window.
    const out = formatBlockedQuota({ hint: "session|11am", reset: 0, weekly: false }, NOW);
    expect(out.restored).toBe(true);
  });

  it("does not leak an unanchored weekday hint", () => {
    const out = formatBlockedQuota({ hint: "weekly|Monday 9am", reset: 0, weekly: true }, NOW);
    expect(out.text).not.toContain("Monday");
    expect(out.text).not.toContain("9am");
    expect(out.restored).toBe(false);
  });
});

describe("FullBoard blocked quota rendering", () => {
  it("renders ChatGPT normal and Spark as two fixed quota rows", () => {
    const html = renderToStaticMarkup(
      createElement(FullBoard, {
        state: {
          nodes: [
            node({
              quota_usage: {
                codex: {
                  h5_used: 35,
                  h5_reset: epoch("2026-07-17T12:00:00+08:00"),
                  week_used: 62,
                  week_reset: epoch("2026-07-20T12:00:00+08:00"),
                },
              },
            }),
          ],
          source: "local",
          error: "",
        },
        toolsEnabled: { claude_code: false, codex: true, cursor: false },
      }),
    );
    const quotaHtml = html.match(/<section class="full-sec">.*?<\/section>/s)?.[0] ?? "";
    expect(quotaHtml).toContain('<span class="full-quota-win">正常</span>');
    expect(quotaHtml).toContain('<span class="full-quota-win">Spark</span>');
    expect(quotaHtml.match(/class="full-quota-metric"/g)).toHaveLength(2);
  });

  it("renders Claude promotional credit and ChatGPT reset-card expiry as separate account extras", () => {
    vi.useFakeTimers();
    vi.setSystemTime(NOW);
    try {
      const extrasNode = node({
        quota_usage: {
          claude_code: {
            h5_used: 0,
            h5_reset: 0,
            week_used: 0,
            week_reset: 0,
            promotional_credit: "$102.30",
            extras_updated_at: 200,
          },
          codex: {
            h5_used: 0,
            h5_reset: 0,
            week_used: 0,
            week_reset: 0,
            promotional_credit: "$88.00",
            reset_credits: 1,
            reset_credits_expire_at: epoch("2026-08-09T12:00:00+08:00"),
            extras_updated_at: 200,
          },
        },
      });
      const html = renderToStaticMarkup(
        createElement(FullBoard, {
          state: { nodes: [extrasNode], source: "local", error: "" },
          toolsEnabled: { claude_code: true, codex: true, cursor: false },
        }),
      );
      expect(html).toContain("用量余额");
      expect(html).toContain("$102.30");
      expect(html).toContain("$88.00");
      expect(html).toContain("重置卡");
      expect(html).toContain("最近到期");
      expect(html).toContain('<details class="full-reset-cards"');
      expect(html).toContain("8/9");
    } finally {
      vi.useRealTimers();
    }
  });

  it("uses the hook clock as a 5h countdown when no sampled epoch exists", () => {
    vi.useFakeTimers();
    vi.setSystemTime(NOW);
    try {
      const blockedNode = node({
        tools: [tool({ quota: "session|3pm" })],
        tasks: [task({ visible_status: "paused" })],
      });
      const html = renderToStaticMarkup(
        createElement(FullBoard, {
          state: { nodes: [blockedNode], source: "local", error: "" },
          toolsEnabled: { claude_code: true, codex: false, cursor: false },
        }),
      );
      expect(html).toContain("7/16");
      expect(html).toContain("3h00m");
      expect(html).not.toContain("3pm");
      expect(html).not.toContain("配额耗尽");
      const quotaHtml = html.match(/<section class="full-sec">.*?<\/section>/s)?.[0] ?? "";
      expect(quotaHtml.match(/full-gauge exhausted/g)).toHaveLength(1);
      expect(quotaHtml.match(/full-quota-win">5h/g)).toHaveLength(1);
      expect(quotaHtml).not.toContain("暂无数据");
      expect(quotaHtml.match(/Claude Code/g)).toHaveLength(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("uses a weekly hook in the weekly row without duplicating its no-data placeholder", () => {
    vi.useFakeTimers();
    vi.setSystemTime(NOW);
    try {
      const blockedNode = node({
        tools: [tool({ quota: "weekly|" })],
        tasks: [task({ visible_status: "paused" })],
      });
      const html = renderToStaticMarkup(
        createElement(FullBoard, {
          state: { nodes: [blockedNode], source: "local", error: "" },
          toolsEnabled: { claude_code: true, codex: false, cursor: false },
        }),
      );
      const quotaHtml = html.match(/<section class="full-sec">.*?<\/section>/s)?.[0] ?? "";
      expect(quotaHtml.match(/full-gauge exhausted/g)).toHaveLength(1);
      expect(quotaHtml.match(/full-quota-win">周/g)).toHaveLength(1);
      expect(quotaHtml.match(/暂无数据/g)).toHaveLength(1);
      expect(quotaHtml.match(/Claude Code/g)).toHaveLength(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("hides Claude weekly when only the real 5h reading is known", () => {
    vi.useFakeTimers();
    vi.setSystemTime(NOW);
    try {
      const h5Only = node({
        quota_usage: {
          claude_code: {
            h5_used: 65,
            h5_reset: epoch("2026-07-16T15:00:00+08:00"),
            week_used: 0,
            week_reset: 0,
            month_used: 0,
            month_reset: 0,
          },
        },
      });
      const html = renderToStaticMarkup(
        createElement(FullBoard, {
          state: { nodes: [h5Only], source: "local", error: "" },
          toolsEnabled: { claude_code: true, codex: false, cursor: false },
        }),
      );
      const quotaHtml = html.match(/<section class="full-sec">.*?<\/section>/s)?.[0] ?? "";
      expect(html).toContain('<span class="full-quota-win">5h</span>');
      expect(quotaHtml.match(/full-quota-group/g)).toHaveLength(1);
      expect(quotaHtml.match(/class="full-quota-metric"/g)).toHaveLength(1);
      expect(quotaHtml.match(/Claude Code/g)).toHaveLength(1);
      expect(html).not.toContain('<span class="full-quota-win">周</span>');
      expect(html).not.toContain('<span class="full-quota-reset">暂无数据</span>');
      // Full-view gauge rows show a bare countdown (no "7/16" date), leaving room for tokens.
      expect(html).toContain("3h00m");
      expect(html).not.toContain("7/16");
    } finally {
      vi.useRealTimers();
    }
  });

  it("shows the window's own burned tokens at the far right of its gauge row", () => {
    vi.useFakeTimers();
    vi.setSystemTime(NOW);
    try {
      const n = node({
        quota_usage: {
          claude_code: {
            h5_used: 65,
            h5_reset: epoch("2026-07-16T15:00:00+08:00"),
            week_used: 40,
            week_reset: epoch("2026-07-23T15:00:00+08:00"),
            h5_tokens: 830_000,
            // weekly window: no count (older build) -> honest dash, not 0
          },
        },
      });
      const html = renderToStaticMarkup(
        createElement(FullBoard, {
          state: { nodes: [n], source: "local", error: "" },
          toolsEnabled: { claude_code: true, codex: false, cursor: false },
        }),
      );
      expect(html).toContain('<span class="full-quota-tokens">830.0k</span>');
      expect(html).toContain('<span class="full-quota-tokens">—</span>');
    } finally {
      vi.useRealTimers();
    }
  });

  it("shows no-data text instead of a blank reset column", () => {
    vi.useFakeTimers();
    vi.setSystemTime(NOW);
    try {
      const cursorWithoutReset = node({
        quota_usage: {
          cursor: {
            h5_used: 0,
            h5_reset: 0,
            week_used: 0,
            week_reset: 0,
            month_used: 24,
            month_reset: 0,
          },
        },
      });
      const html = renderToStaticMarkup(
        createElement(FullBoard, {
          state: { nodes: [cursorWithoutReset], source: "local", error: "" },
          toolsEnabled: { claude_code: false, codex: false, cursor: true },
        }),
      );
      expect(html).toContain('<span class="full-quota-pct ok">76%</span>');
      expect(html).toContain('<span class="full-quota-reset">暂无数据</span>');
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("small helpers", () => {
  it("floors remaining percent like Codex's own UI", () => {
    expect(quotaRemaining(94.2)).toBe(5);
    expect(quotaRemaining(0)).toBe(100);
    expect(quotaRemaining(120)).toBe(0);
  });

  it("formats every reset with both month/day and a remaining-time phrase", () => {
    const h5 = formatWindowReset(epoch("2026-07-16T15:10:00+08:00"), "h5", NOW);
    const month = formatWindowReset(epoch("2026-07-31T23:59:00+08:00"), "month", NOW);
    const weekly = formatWindowReset(epoch("2026-07-19T09:00:00+08:00"), "weekly", NOW);
    expect(h5).toContain("3h10m");
    expect(month).toContain("15d11h");
    expect(weekly).toContain("2d21h");
    expect(h5).toContain("7/16");
    expect(month).toContain("7/31");
    expect(weekly).toContain("7/19");
    expect(`${h5} ${month} ${weekly}`).not.toMatch(/15:10|09:00|Mon|Tue|Wed|Thu|Fri|Sat|Sun/);
    expect(formatWindowReset(0, "month", NOW)).toBe("");
  });

  it("hides a window with no number or one that already reset", () => {
    expect(quotaWindowVisible(-1, 0, NOW)).toBe(false);
    expect(quotaWindowVisible(50, epoch("2026-07-16T09:00:00+08:00"), NOW)).toBe(false);
    expect(quotaWindowVisible(50, epoch("2026-07-16T15:00:00+08:00"), NOW)).toBe(true);
  });

  it("reads the window kind out of a quota hint", () => {
    expect(quotaIsWeekly("weekly|Monday 9am")).toBe(true);
    expect(quotaIsWeekly("session|3pm")).toBe(false);
  });

  it("scales token counts up to billions", () => {
    expect(formatUsageTokens(0)).toBe("—");
    expect(formatUsageTokens(950)).toBe("950");
    expect(formatUsageTokens(1500)).toBe("1.5k");
    expect(formatUsageTokens(2_400_000)).toBe("2.4m");
    expect(formatUsageTokens(3_100_000_000)).toBe("3.1b");
  });

  it("formats countdowns from minutes to days", () => {
    expect(formatCountdown(9)).toBe("9m");
    expect(formatCountdown(150)).toBe("2h30m");
    expect(formatCountdown(2000)).toBe("1d09h");
  });
});
