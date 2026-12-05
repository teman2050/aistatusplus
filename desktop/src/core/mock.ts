import type { NodeSnapshot, Snapshot } from "./types";

export function mockSnapshot(): Snapshot {
  return {
    network: "ok",
    tools: [
      { tool_id: "claude_code", tool_name: "Claude Code", status: "connected", updated_at: "" },
      { tool_id: "codex", tool_name: "ChatGPT", status: "connected", updated_at: "" },
      { tool_id: "cursor", tool_name: "Grok Build", status: "connected", updated_at: "" },
    ],
    tasks: [
      { task_id: "m1", tool_id: "claude_code", workspace: "SizeKit", title: "SizeKit", summary: "Generate sitemap and verify links", visible_status: "running", elapsed_seconds: 102, updated_at: "" },
      { task_id: "m2", tool_id: "claude_code", workspace: "EmojiTree", title: "EmojiTree", summary: "confirm command", visible_status: "waiting", elapsed_seconds: 31, updated_at: "" },
      { task_id: "m3", tool_id: "codex", workspace: "LifeAdminPet", title: "LifeAdminPet", summary: "Fixing an on-device crash; running xcodebuild — this long line verifies the marquee scrolls correctly", visible_status: "running", elapsed_seconds: 381, updated_at: "" },
      { task_id: "m4", tool_id: "codex", workspace: "LinkKit", title: "LinkKit", summary: "xcodebuild failed: exit 65", visible_status: "error", elapsed_seconds: 77, updated_at: "" },
      { task_id: "m5", tool_id: "codex", workspace: "ReadyKit", title: "ReadyKit", summary: "done", visible_status: "done_event", elapsed_seconds: 45, updated_at: "" },
    ],
  };
}

/**
 * Mock aggregate for the full view (VITE_USE_MOCK=1): two machines, a live quota gauge, a
 * blocked account, and token counters — enough to see all three blocks without a relay.
 */
export function mockNodes(): NodeSnapshot[] {
  const snap = mockSnapshot();
  const nowMs = Date.now();
  const soon = Math.floor(nowMs / 1000) + 2 * 3600 + 29 * 60;
  const nextWeek = Math.floor(nowMs / 1000) + 3 * 86400;
  const cycleEnd = Math.floor(nowMs / 1000) + 14 * 86400; // Cursor 的计费周期末
  return [
    {
      id: "mock-a",
      name: "MacBook Pro",
      online: true,
      network: "ok",
      tools: [
        {
          ...snap.tools[0],
          // *_tokens = 本配额窗口内烧掉的 token（跨机相加），和下方自然月台账口径不同
          quota_usage: {
            h5_used: 62.5, h5_reset: soon, week_used: 41, week_reset: nextWeek,
            h5_tokens: 830_000, week_tokens: 21_400_000,
          },
        },
        {
          ...snap.tools[1],
          quota_usage: {
            h5_used: 94.2, h5_reset: soon, week_used: 12, week_reset: nextWeek,
            h5_tokens: 1_260_000, week_tokens: 4_800_000,
          },
        },
        snap.tools[2],
      ],
      tasks: snap.tasks,
      usage: {
        claude_equivalent_calibration: {
          source_week: "2026-W29",
          tokens: 2_400_000,
          percent: 80,
          tokens_per_percent: 30_000,
        },
        quota_resets: {
          h5: { last: nowMs - 2 * 3600_000, next: nowMs + 3 * 3600_000 },
          week: { last: nowMs - 4 * 86400_000, next: nowMs + 3 * 86400_000 },
          month: { last: nowMs - 25 * 86400_000, next: nowMs + 6 * 86400_000 },
        },
        tools: [
          { id: "claude_code", d: 1_240_000, m: 48_300_000 },
          { id: "claude_design", d: 620_000, m: 5_480_000 },
          { id: "claude_chat", d: 180_000, m: 1_720_000 },
          { id: "codex", d: 470_000, m: 12_900_000 },
        ],
      },
    },
    {
      // Mirrors the real shape that exposed the blank board: only Claude Code is connected,
      // while Codex/Cursor exist solely as resident values (ledger + persisted quota).
      id: "mock-b",
      name: "Windows PC",
      online: false,
      network: "flaky",
      // 每个 AI 只有它自己那种窗口：Codex=周，Cursor=月（按月计费）。没有的窗口是 0/0。
      quota_usage: {
        // 和 mock-a 的 codex 同一个周窗口（同 reset）：聚合时 used 取高、token 相加
        codex: { h5_used: 0, h5_reset: 0, week_used: 73, week_reset: nextWeek, week_tokens: 6_100_000 },
        cursor: { h5_used: 0, h5_reset: 0, week_used: 0, week_reset: 0, month_used: 43, month_reset: cycleEnd },
      },
      tools: [{ ...snap.tools[0], quota: "session|9:30pm" }],
      tasks: [
        {
          task_id: "m6",
          tool_id: "claude_code",
          workspace: "aistatus",
          title: "aistatus",
          summary: "throttled",
          visible_status: "paused",
          elapsed_seconds: 12,
          updated_at: "",
        },
      ],
      usage: {
        tools: [
          { id: "claude_code", d: 90_000, m: 3_100_000 },
          { id: "cursor", d: 0, m: 147_200_000 }, // closed all day, month total still stands
        ],
      },
    },
  ];
}
