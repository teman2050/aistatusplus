export type VisibleStatus =
  | "running"
  | "waiting"
  | "error"
  | "done_event"
  | "paused"
  | "stale";

/**
 * A tool's quota windows. Each AI has different ones and only fills in the windows its plan has;
 * a missing window is `used = 0, reset = 0`, which readers treat as "no such number", not "0% used":
 *   Claude Code — 5h + weekly
 *   Codex       — normal + Spark (stored in the legacy h5 + weekly compatibility slots)
 *   Cursor      — monthly (billed monthly, so the limit is the billing cycle)
 */
export interface QuotaUsage {
  additional_limits?: Array<{ id: string; label: string; used: number; reset: number }>;
  limits_updated_at?: number;
  h5_used: number; // 5h window used %; Codex compatibility slot = normal quota
  h5_reset: number; // epoch seconds
  week_used: number; // weekly window used %; Codex compatibility slot = Spark quota
  week_reset: number;
  month_used?: number; // monthly window used % (Cursor); absent from older nodes
  month_reset?: number;
  /**
   * Tokens this node burned inside the CURRENT window (absent from older nodes). Each machine
   * counts only its own burn, so readers sum the field across nodes for one account-level total.
   */
  h5_tokens?: number;
  week_tokens?: number;
  month_tokens?: number;
  /** Provider account extras sampled by the browser userscripts. */
  promotional_credit?: string;
  /** Legacy name emitted by AIStatus+ <= 1.1.11. */
  current_balance?: string;
  reset_credits?: number;
  reset_credit_cards?: Array<{ granted_at: number; expires_at: number }>;
  reset_credits_total_earned?: number;
  reset_credits_expire_at?: number;
  extras_updated_at?: number;
}

export interface ToolInfo {
  tool_id: string;
  tool_name: string;
  status: string; // "connected"
  updated_at: string;
  quota?: string | null; // when exhausted: "session|9:30pm"; hide all this tool's tasks, show only the red quota row
  quota_usage?: QuotaUsage | null; // live rate-limit usage (Codex); frontend warns when a window is low
}

export interface TaskInfo {
  task_id: string;
  tool_id: string;
  workspace: string;
  title: string;
  summary: string;
  visible_status: VisibleStatus;
  elapsed_seconds: number;
  tokens?: number | null;
  quota_reset?: string | null; // "session|9:30pm" / "weekly|Monday 9am"
  updated_at: string;
}

export type NetworkStatus = "ok" | "flaky" | "down";

/** Per-tool token counters a node reports: d = today so far, m = this month so far. */
export interface UsageToolEntry {
  id: string;
  d: number;
  m: number;
}

export interface QuotaResetRecord {
  last: number; // observed percentage drop, epoch milliseconds
  next: number; // inferred active-window reset, epoch milliseconds
}

export interface ClaudeQuotaResets {
  h5: QuotaResetRecord;
  week: QuotaResetRecord;
  month: QuotaResetRecord;
}

export interface ClaudeEquivalentCalibration {
  source_week: string;
  tokens: number;
  percent: number;
  tokens_per_percent: number;
}

export interface NodeUsage {
  day?: string;
  month?: string;
  tools?: UsageToolEntry[];
  quota_resets?: ClaudeQuotaResets;
  claude_equivalent_calibration?: ClaudeEquivalentCalibration;
}

/**
 * One machine in the aggregate, exactly as the relay serves it (`/api/nodes/summary`) and as
 * the local backend reports itself (`get_local_node`) — the same raw snapshot the normal view
 * renders, plus this node's identity and token counters. The full view consumes a list of these.
 */
export interface NodeSnapshot {
  id: string;
  name: string;
  online: boolean;
  network: NetworkStatus;
  tools: ToolInfo[];
  tasks: TaskInfo[];
  usage?: NodeUsage | null;
  /**
   * Quota readings by tool_id, independent of which tools are connected — the resident view of
   * the same numbers `tools[].quota_usage` carries for live tools. Absent from nodes running an
   * older build, so readers fall back to the per-tool copy.
   */
  quota_usage?: Record<string, QuotaUsage> | null;
}

export interface Snapshot {
  tools: ToolInfo[];
  tasks: TaskInfo[];
  network: NetworkStatus;
}

export const EMPTY_SNAPSHOT: Snapshot = { tools: [], tasks: [], network: "ok" };
