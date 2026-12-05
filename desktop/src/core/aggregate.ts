/**
 * Cross-machine aggregation for the full view: turn a list of node snapshots into the same
 * three blocks the hardware screen shows — every computer's tasks, one unified quota block,
 * and one token-usage block.
 *
 * The rules here are ported from firmware/aistatus_large_screen (buildItems / mergeQuotaUsage /
 * the usage roll-up) so both screens agree: an AI appears once in the quota block no matter how
 * many machines report it, and token usage for one AI is summed across machines.
 */
import { t } from "./i18n";
import {
  formatCountdown as formatQuotaCountdown,
  formatEpochReset,
  toolAccent,
} from "./status";
import { compareToolIds, toolName } from "./tools";
import type {
  ClaudeEquivalentCalibration,
  ClaudeQuotaResets,
  NodeSnapshot,
  QuotaResetRecord,
  TaskInfo,
  ToolInfo,
} from "./types";

export type QuotaWindowKey = "h5" | "weekly" | "month";

export interface QuotaWindow {
  key: QuotaWindowKey;
  used: number; // 0-100, percent consumed
  reset: number; // epoch seconds; 0 = unknown
  tokens: number; // tokens burned inside this window, summed across machines; 0 = unknown
}

export interface QuotaEntry {
  additionalLimits?: Array<{ id: string; label: string; used: number; reset: number }>;
  limitsUpdatedAt?: number;
  toolId: string;
  toolName: string;
  accent: string;
  windows: QuotaWindow[]; // only windows that still have data and haven't reset yet
  blocked?: { hint: string; reset: number; weekly: boolean };
  promotionalCredit?: string;
  resetCredits?: number;
  resetCreditCards?: Array<{ granted_at: number; expires_at: number }>;
  resetCreditsTotalEarned?: number;
  resetCreditsExpireAt?: number;
}

export interface BlockedQuotaDisplay {
  replaceWindow: QuotaWindowKey | null;
  showSeparate: boolean;
  reset: number;
}

/**
 * Decide whether an account-level blocked signal replaces a sampled percentage in-place.
 * A newer structured reset wins over an older blocked signal from another machine; otherwise a
 * live blocked reset is stronger evidence than the last percentage sampled for that same window.
 */
export function blockedQuotaDisplay(
  entry: QuotaEntry,
  now: number = Date.now(),
): BlockedQuotaDisplay {
  const blocked = entry.blocked;
  if (!blocked) return { replaceWindow: null, showSeparate: false, reset: 0 };
  const key: QuotaWindowKey = blocked.weekly ? "weekly" : "h5";
  const sampled = entry.windows.find((window) => window.key === key);
  const validReset = Number.isFinite(blocked.reset) && blocked.reset > 0;

  // Another node already reports a newer cycle, so this blocked signal is stale and disappears.
  if (validReset && sampled && sampled.reset > blocked.reset) {
    return { replaceWindow: null, showSeparate: false, reset: 0 };
  }

  const resetIsFuture = validReset && blocked.reset * 1000 > now;
  if (resetIsFuture && sampled && (sampled.reset <= 0 || blocked.reset >= sampled.reset)) {
    return { replaceWindow: key, showSeparate: false, reset: blocked.reset };
  }
  // Some hook-only nodes know the account is blocked but do not carry quota_usage. The same
  // account's persisted future window from another node supplies the one missing reset moment.
  if (!validReset && sampled && sampled.reset > 0 && sampled.reset * 1000 > now) {
    return { replaceWindow: key, showSeparate: false, reset: sampled.reset };
  }
  return { replaceWindow: null, showSeparate: true, reset: blocked.reset };
}

export interface UsageEntry {
  id: string;
  name: string;
  day: number;
  month: number;
  known: boolean; // false = this AI can't report token counts (Cursor keeps them in SQLite)
}

export interface UsageTotals {
  day: number;
  month: number;
  tools: UsageEntry[]; // fixed provider order, matching quota and status rows
  quotaResets: ClaudeQuotaResets;
  calibration: ClaudeEquivalentCalibration;
}

function emptyResetRecord(): QuotaResetRecord {
  return { last: 0, next: 0 };
}

function emptyClaudeQuotaResets(): ClaudeQuotaResets {
  return {
    h5: emptyResetRecord(),
    week: emptyResetRecord(),
    month: emptyResetRecord(),
  };
}

function emptyClaudeCalibration(): ClaudeEquivalentCalibration {
  return {
    source_week: "",
    tokens: 0,
    percent: 0,
    tokens_per_percent: 0,
  };
}

export function claudeCalibrationReady(
  calibration: ClaudeEquivalentCalibration,
): boolean {
  return (
    calibration.source_week.length > 0 &&
    Number.isFinite(calibration.tokens_per_percent) &&
    calibration.tokens_per_percent > 0 &&
    Number.isFinite(calibration.percent) &&
    calibration.percent > 0 &&
    calibration.tokens > 0
  );
}

export function claudeCalibrationTitle(
  calibration: ClaudeEquivalentCalibration,
): string {
  if (!claudeCalibrationReady(calibration)) {
    return "等效 Token：等待上一完整周的真实 Token 与额度百分点样本";
  }
  return `等效 Token：按 ${calibration.source_week} 的 ${formatUsageTokens(calibration.tokens)} ÷ ${calibration.percent.toFixed(1)}% 动态换算（1% ≈ ${formatUsageTokens(calibration.tokens_per_percent)}）`;
}

export function formatInferredReset(
  record: QuotaResetRecord,
  now: number = Date.now(),
): string {
  const value = record.next > now ? record.next : record.last;
  if (!Number.isFinite(value) || value <= 0) return "—";
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return "—";
  const current = new Date(now);
  const sameDay =
    date.getFullYear() === current.getFullYear() &&
    date.getMonth() === current.getMonth() &&
    date.getDate() === current.getDate();
  const time = `${String(date.getHours()).padStart(2, "0")}:${String(date.getMinutes()).padStart(2, "0")}`;
  const text = sameDay ? time : `${date.getMonth() + 1}/${date.getDate()} ${time}`;
  return record.next > now ? text : `↺${text}`;
}

/** "session|9:30pm" / "weekly|Monday 9am" -> is this the weekly window? */
export function quotaIsWeekly(hint: string): boolean {
  return hint.split("|")[0]?.trim().toLowerCase().startsWith("week") ?? false;
}

function hasResetHint(hint: string): boolean {
  return (hint.split("|")[1] ?? "").trim().length > 0;
}

/**
 * Merge one machine's reading of a window into the running best.
 * Same window (equal reset) -> keep the higher `used`; different windows -> the newer reset wins.
 * used/reset always move together, so a percentage never gets paired with another window's clock.
 * Tokens: each machine only counts its own burn, so the same window SUMS them; a newer window
 * replaces the count outright (the old window's tokens belong to a window that no longer exists).
 */
function mergeWindow(
  incoming: { used: number; reset: number; tokens: number },
  best: { used: number; reset: number; tokens: number } | null,
): { used: number; reset: number; tokens: number } | null {
  if (incoming.used < 0) return best;
  if (!best) return incoming;
  if (incoming.reset > 0 && best.reset <= 0) {
    return { ...incoming, tokens: incoming.tokens + best.tokens };
  }
  if (incoming.reset > 0 && best.reset > 0 && incoming.reset !== best.reset) {
    return incoming.reset > best.reset ? incoming : best;
  }
  if (incoming.reset === best.reset || (incoming.reset <= 0 && best.reset <= 0)) {
    return {
      used: Math.max(incoming.used, best.used),
      reset: best.reset,
      tokens: incoming.tokens + best.tokens,
    };
  }
  return best;
}

/** A window is worth a row only if it has a number and hasn't already reset. */
export function quotaWindowVisible(
  used: number,
  reset: number,
  now: number = Date.now(),
): boolean {
  return used >= 0 && !(reset > 0 && reset * 1000 <= now);
}

/** Percent LEFT, floored — matches Codex's own UI (94.2 used -> 5% left, never 6). */
export function quotaRemaining(used: number): number {
  return Math.max(0, Math.min(100, Math.floor(100 - used)));
}

/**
 * One quota entry per AI, merged across every machine that reports it.
 * Blocked ("quota exhausted") state is lifted here from the per-tool rows, so the full view
 * shows an account-level limit once instead of once per computer.
 *
 * `toolIds` (optional) forces the result to list exactly those tools, in that order, with an
 * empty entry where there's no reading: a quota is a resident value, so a tool that simply
 * isn't running right now must keep its row instead of dropping off the board.
 */
export function aggregateQuota(
  nodes: NodeSnapshot[],
  now: number = Date.now(),
  toolIds?: string[],
): QuotaEntry[] {
  const byTool = new Map<
    string,
    {
      entry: QuotaEntry;
      h5: { used: number; reset: number; tokens: number } | null;
      weekly: { used: number; reset: number; tokens: number } | null;
      month: { used: number; reset: number; tokens: number } | null;
      extrasUpdatedAt: number;
    }
  >();

  for (const node of nodes) {
    // Resident readings cover tools that aren't connected; a tool row's own copy is the
    // fallback for nodes running a build without the resident map.
    const resident = node.quota_usage ?? {};
    const seen = new Set<string>([
      ...Object.keys(resident),
      ...(node.tools ?? []).map((t) => t.tool_id),
    ]);
    const toolById = new Map((node.tools ?? []).map((t) => [t.tool_id, t]));
    for (const toolId of seen) {
      const tool = toolById.get(toolId);
      const usage = resident[toolId] ?? tool?.quota_usage;
      const blockedHint = tool?.quota ?? "";
      const h5Used = usage && usage.h5_used >= 0 ? usage.h5_used : -1;
      const weekUsed = usage && usage.week_used >= 0 ? usage.week_used : -1;
      const monthUsed = usage && (usage.month_used ?? -1) >= 0 ? (usage.month_used ?? -1) : -1;
      const h5Reset = usage?.h5_reset ?? 0;
      const weekReset = usage?.week_reset ?? 0;
      const monthReset = usage?.month_reset ?? 0;
      // All-zero means "this AI has no such window" — don't draw an empty gauge for it.
      // (A real 0% comes with a reset moment, so it survives this.)
      const h5Live = h5Used === 0 && h5Reset === 0 ? -1 : h5Used;
      const weekLive = weekUsed === 0 && weekReset === 0 ? -1 : weekUsed;
      const monthLive = monthUsed === 0 && monthReset === 0 ? -1 : monthUsed;
      const rawPromotionalCredit = usage?.promotional_credit ?? usage?.current_balance;
      const promotionalCredit =
        typeof rawPromotionalCredit === "string" && rawPromotionalCredit.trim()
          ? rawPromotionalCredit.trim()
          : undefined;
      const resetCredits =
        typeof usage?.reset_credits === "number" && Number.isFinite(usage.reset_credits)
          ? Math.max(0, Math.floor(usage.reset_credits))
          : undefined;
      const resetCreditsTotalEarned =
        typeof usage?.reset_credits_total_earned === "number" && Number.isSafeInteger(usage.reset_credits_total_earned) && usage.reset_credits_total_earned >= 0
          ? usage.reset_credits_total_earned : undefined;
      const additionalLimits = (usage?.additional_limits ?? []).filter((limit) =>
        typeof limit.label === "string" && Number.isFinite(limit.used) && limit.used >= 0 && limit.used <= 100 &&
        Number.isFinite(limit.reset) && quotaWindowVisible(limit.used, limit.reset, now));
      const limitsTime = usage?.limits_updated_at ?? 0;
      const limitsFresh = limitsTime > 0 && limitsTime * 1000 >= now - 3600000;
      const hasExtras = promotionalCredit !== undefined || resetCredits !== undefined || resetCreditsTotalEarned !== undefined || (limitsFresh && additionalLimits.length > 0);
      if (!blockedHint && h5Live < 0 && weekLive < 0 && monthLive < 0 && !hasExtras) continue;

      let slot = byTool.get(toolId);
      if (!slot) {
        slot = {
          entry: {
            toolId,
            toolName: toolName(toolId, tool?.tool_name),
            accent: toolAccent(toolId),
            windows: [],
          },
          h5: null,
          weekly: null,
          month: null,
          extrasUpdatedAt: -1,
        };
        byTool.set(toolId, slot);
      }
      slot.entry.toolName = toolName(toolId, tool?.tool_name);
      if (limitsFresh && limitsTime >= (slot.entry.limitsUpdatedAt ?? 0)) {
        slot.entry.additionalLimits = additionalLimits;
        slot.entry.limitsUpdatedAt = limitsTime;
      }
      slot.h5 = mergeWindow(
        { used: h5Live, reset: h5Reset, tokens: usage?.h5_tokens ?? 0 },
        slot.h5,
      );
      slot.weekly = mergeWindow(
        { used: weekLive, reset: weekReset, tokens: usage?.week_tokens ?? 0 },
        slot.weekly,
      );
      slot.month = mergeWindow(
        { used: monthLive, reset: monthReset, tokens: usage?.month_tokens ?? 0 },
        slot.month,
      );
      const extrasUpdatedAt = usage?.extras_updated_at ?? 0;
      if (hasExtras && extrasUpdatedAt >= slot.extrasUpdatedAt) {
        slot.extrasUpdatedAt = extrasUpdatedAt;
        slot.entry.promotionalCredit = promotionalCredit;
        slot.entry.resetCredits = resetCredits;
        slot.entry.resetCreditCards = (resetCredits === 0 ? [] : usage?.reset_credit_cards ?? []).filter(card =>
          Number.isSafeInteger(card.granted_at) && card.granted_at >= 0 && Number.isSafeInteger(card.expires_at) && card.expires_at >= 0 &&
          (card.expires_at === 0 || card.expires_at * 1000 > now));
        slot.entry.resetCreditsTotalEarned = resetCreditsTotalEarned;
        slot.entry.resetCreditsExpireAt = usage?.reset_credits_expire_at ?? 0;
      }

      if (blockedHint) {
        const weekly = quotaIsWeekly(blockedHint);
        const reset = weekly ? weekReset : h5Reset;
        const prev = slot.entry.blocked;
        const hint = hasResetHint(blockedHint);
        const oldHint = prev ? hasResetHint(prev.hint) : false;
        // Prefer a hint that actually names a reset time; between equals, the later reset wins.
        if (!prev || (hint && !oldHint) || (hint === oldHint && reset > prev.reset)) {
          slot.entry.blocked = { hint: blockedHint, reset, weekly };
        }
      }
    }
  }

  const built = new Map<string, QuotaEntry>();
  for (const [id, { entry, h5, weekly, month }] of byTool) {
    const windows: QuotaWindow[] = [];
    if (h5 && quotaWindowVisible(h5.used, h5.reset, now)) {
      windows.push({ key: "h5", used: h5.used, reset: h5.reset, tokens: h5.tokens });
    }
    if (weekly && quotaWindowVisible(weekly.used, weekly.reset, now)) {
      windows.push({ key: "weekly", used: weekly.used, reset: weekly.reset, tokens: weekly.tokens });
    }
    if (month && quotaWindowVisible(month.used, month.reset, now)) {
      windows.push({ key: "month", used: month.used, reset: month.reset, tokens: month.tokens });
    }
    if (
      windows.length === 0 &&
      !entry.blocked &&
      entry.promotionalCredit === undefined &&
      entry.resetCredits === undefined
      && entry.resetCreditsTotalEarned === undefined
      && !entry.additionalLimits?.length
    ) {
      continue;
    }
    built.set(id, { ...entry, windows });
  }

  if (!toolIds) return [...built.values()].sort((a, b) => compareToolIds(a.toolId, b.toolId));
  // Fixed list: every requested tool keeps a row, empty where nothing is known yet.
  return toolIds.map(
    (id) =>
      built.get(id) ?? {
        toolId: id,
        toolName: toolName(id),
        accent: toolAccent(id),
        windows: [],
      },
  );
}

/**
 * Sum each AI's token counters across machines: what did I burn in total, everywhere.
 *
 * `toolIds` (optional) forces the result to list exactly those tools, adding a zero row for one
 * that has no tokens yet — the ledger is a resident value and shouldn't blink out just because
 * that AI is closed or hasn't been used this month.
 */
export function aggregateUsage(nodes: NodeSnapshot[], toolIds?: string[]): UsageTotals {
  const byTool = new Map<string, UsageEntry>();
  let day = 0;
  let month = 0;
  const quotaResets = emptyClaudeQuotaResets();
  let calibration = emptyClaudeCalibration();

  const slotFor = (id: string, name?: string): UsageEntry => {
    const cur = byTool.get(id);
    if (cur) {
      // Never let a live tool name lose to the raw id, or vice versa.
      cur.name = toolName(id, name ?? cur.name);
      return cur;
    }
    const made: UsageEntry = { id, name: toolName(id, name), day: 0, month: 0, known: false };
    byTool.set(id, made);
    return made;
  };

  for (const node of nodes) {
    // Seed names from the tool list: a tool that can't report tokens still gets a row and a name.
    for (const tool of node.tools ?? []) slotFor(tool.tool_id, tool.tool_name);
    for (const entry of node.usage?.tools ?? []) {
      if (!entry.id) continue;
      const cur = slotFor(entry.id);
      cur.day += entry.d || 0;
      cur.month += entry.m || 0;
      cur.known = true;
      day += entry.d || 0;
      month += entry.m || 0;
    }
    const incomingResets = node.usage?.quota_resets;
    if (incomingResets) {
      for (const key of ["h5", "week", "month"] as const) {
        quotaResets[key].last = Math.max(
          quotaResets[key].last,
          incomingResets[key]?.last || 0,
        );
        quotaResets[key].next = Math.max(
          quotaResets[key].next,
          incomingResets[key]?.next || 0,
        );
      }
    }
    const incomingCalibration = node.usage?.claude_equivalent_calibration;
    if (
      incomingCalibration &&
      (incomingCalibration.source_week > calibration.source_week ||
        (incomingCalibration.source_week === calibration.source_week &&
          claudeCalibrationReady(incomingCalibration) &&
          !claudeCalibrationReady(calibration)))
    ) {
      calibration = { ...incomingCalibration };
    }
  }
  for (const id of toolIds ?? []) slotFor(id);

  const wanted = toolIds
    ? [...byTool.values()].filter((t) => toolIds.includes(t.id))
    : [...byTool.values()];
  const tools = wanted.sort((a, b) => compareToolIds(a.id, b.id));
  return { day, month, tools, quotaResets, calibration };
}

/** Tools of one node, in the order the full view shows them, with tasks attached. */
export interface NodeToolGroup {
  tool: ToolInfo;
  tasks: TaskInfo[];
}

/**
 * A node's tools for the device block. A tool whose account is blocked shows only the tasks
 * still running normally — its `paused` tasks and the limit itself are already stated once in
 * the quota block, so repeating them per machine is noise.
 */
export function nodeToolGroups(node: NodeSnapshot): NodeToolGroup[] {
  const groups: NodeToolGroup[] = [];
  const tools = [...(node.tools ?? [])].sort((a, b) =>
    compareToolIds(a.tool_id, b.tool_id),
  );
  for (const tool of tools) {
    const blocked = Boolean(tool.quota);
    const tasks = (node.tasks ?? []).filter(
      (task) => task.tool_id === tool.tool_id && !(blocked && task.visible_status === "paused"),
    );
    if (blocked && tasks.length === 0) continue;
    groups.push({ tool: blocked ? { ...tool, quota: null } : tool, tasks });
  }
  return groups;
}

/** Token counts get big — a month can reach billions, so keep a 'b' step. */
export function formatUsageTokens(total: number): string {
  if (total <= 0) return "—";
  if (total >= 1_000_000_000) return `${(total / 1_000_000_000).toFixed(1)}b`;
  if (total >= 1_000_000) return `${(total / 1_000_000).toFixed(1)}m`;
  if (total >= 1_000) return `${(total / 1_000).toFixed(1)}k`;
  return String(total);
}

/**
 * Compact but unambiguous reset text for a narrow gauge row. Today's reset includes the local
 * clock (`1h32m · 20:45`); a later day also includes month/day. Empty means unknown.
 */
export function formatWindowCountdown(reset: number, now: number = Date.now()): string {
  if (!Number.isFinite(reset) || reset <= 0) return "";
  const remainMs = reset * 1000 - now;
  if (remainMs <= 0) return t("q_restored");
  const target = new Date(reset * 1000);
  const current = new Date(now);
  const clock = `${String(target.getHours()).padStart(2, "0")}:${String(target.getMinutes()).padStart(2, "0")}`;
  const sameDay =
    target.getFullYear() === current.getFullYear() &&
    target.getMonth() === current.getMonth() &&
    target.getDate() === current.getDate();
  const moment = sameDay ? clock : `${target.getMonth() + 1}/${target.getDate()} ${clock}`;
  return `${formatCountdown(Math.ceil(remainMs / 60000))} · ${moment}`;
}

/**
 * One reset language for every gauge row: month/day plus remaining duration. The window key stays in the
 * signature because callers use it for the adjacent 5h/week/month label, not for time wording.
 */
export function formatWindowReset(
  reset: number,
  _key: QuotaWindowKey,
  now: number = Date.now(),
): string {
  return formatEpochReset(reset, now);
}

export interface BlockedQuotaText {
  text: string;
  restored: boolean; // countdown hit zero: the limit is over, the relay just hasn't caught up
}

/**
 * Text for a blocked AI in the quota block: countdown to the reset moment.
 * The epoch reset carries a date, so it wins whenever we have it; the "9:30pm" style hint is
 * only a fallback. At zero the row flips to "restored" rather than sitting at red forever —
 * the backend releases the pause a moment later.
 */
export function formatBlockedQuota(
  blocked: { hint: string; reset: number; weekly: boolean },
  now: number = Date.now(),
): BlockedQuotaText {
  const hintReset = (blocked.hint.split("|")[1] ?? "").trim();
  if (blocked.reset > 0) {
    const remainMs = blocked.reset * 1000 - now;
    if (remainMs <= 0) return { text: t("q_restored"), restored: true };
    return {
      text: formatWindowReset(blocked.reset, blocked.weekly ? "weekly" : "h5", now),
      restored: false,
    };
  }
  if (!hintReset) return { text: t("q_exhausted"), restored: false };
  const parsed = parseClockHint(hintReset, now);
  if (!parsed) return { text: t("q_exhausted"), restored: false };
  if (parsed.passed) return { text: t("q_restored"), restored: true };
  const totalMin = Math.ceil((parsed.target - now) / 60000);
  if (totalMin <= 0) return { text: t("q_restored"), restored: true };
  return {
    text: formatEpochReset(Math.floor(parsed.target / 1000), now),
    restored: false,
  };
}

export function formatCountdown(totalMin: number): string {
  return formatQuotaCountdown(totalMin);
}

/**
 * Same rule as status.ts parseResetToMs: a clock hint with no date belongs to a 5h window, so a
 * "next occurrence" more than 6h out means the moment actually just passed.
 */
function parseClockHint(reset: string, now: number): { target: number; passed: boolean } | null {
  const m = reset.trim().match(/^(\d{1,2})(?::(\d{2}))?\s*(am|pm)?$/i);
  if (!m) return null;
  let hour = parseInt(m[1], 10);
  const min = m[2] ? parseInt(m[2], 10) : 0;
  const ap = m[3]?.toLowerCase();
  if (ap === "pm" && hour < 12) hour += 12;
  if (ap === "am" && hour === 12) hour = 0;
  const d = new Date(now);
  d.setHours(hour, min, 0, 0);
  let target = d.getTime();
  let passed = false;
  if (target <= now) {
    target += 24 * 3600_000;
    passed = target - now > 6 * 3600_000;
  }
  return { target, passed };
}
