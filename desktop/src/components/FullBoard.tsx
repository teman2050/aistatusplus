import type { CSSProperties } from "react";
import {
  aggregateQuota,
  aggregateUsage,
  blockedQuotaDisplay,
  claudeCalibrationReady,
  claudeCalibrationTitle,
  formatBlockedQuota,
  formatInferredReset,
  formatUsageTokens,
  formatWindowCountdown,
  nodeToolGroups,
  quotaRemaining,
} from "../core/aggregate";
import type { QuotaEntry, QuotaWindow, QuotaWindowKey } from "../core/aggregate";
import { t } from "../core/i18n";
import { toolAccent } from "../core/status";
import {
  isEquivalentUsageTool,
  residentToolIds,
  residentUsageToolIds,
} from "../core/tools";
import type { NodesState } from "../core/useNodes";
import type { NodeSnapshot } from "../core/types";
import { ToolSection } from "./ToolSection";

/**
 * The full view: the same three blocks as the 4" hardware screen —
 *   top    every computer's AI activity (device -> tool -> task),
 *   middle one unified quota-left block across all AIs,
 *   bottom token usage.
 * Everything the AIs are doing, on every machine, in one board.
 */

/** <=10% left is red, <=30% amber — same thresholds as the hardware screen's gauges. */
function gaugeState(remaining: number): string {
  if (remaining <= 10) return "low";
  if (remaining <= 30) return "warn";
  return "ok";
}

const QUOTA_WINDOW_ORDER: QuotaWindowKey[] = ["h5", "weekly", "month"];
const EXPECTED_QUOTA_WINDOWS: Record<string, QuotaWindowKey[]> = {
  claude_code: ["h5"],
  codex: ["h5", "weekly"],
};

function quotaWindowLabel(toolId: string, key: QuotaWindowKey): string {
  if (toolId === "codex" && key === "weekly") return t("q_win_spark");
  if (toolId === "codex" && key === "h5") return t("q_win_normal");
  return t(`q_win_${key}`);
}

/**
 * Known primary windows stay visible before a browser has supplied a reading. Optional windows
 * (Claude weekly, for example) appear only when real data or a matching block is present, so an
 * unavailable plan is not shown as a permanent no-data row. Extra real windows are added
 * automatically in the normal order.
 */
function quotaDisplayWindows(entry: QuotaEntry): Array<{
  key: QuotaWindowKey;
  window?: QuotaWindow;
}> {
  const actual = new Map(entry.windows.map((window) => [window.key, window]));
  const wanted = new Set<QuotaWindowKey>([
    ...(EXPECTED_QUOTA_WINDOWS[entry.toolId] ?? []),
    ...actual.keys(),
  ]);
  if (entry.blocked) wanted.add(entry.blocked.weekly ? "weekly" : "h5");
  return QUOTA_WINDOW_ORDER.filter((key) => wanted.has(key)).map((key) => ({
    key,
    window: actual.get(key),
  }));
}

function QuotaRows({ entry }: { entry: QuotaEntry }) {
  const style = { "--accent": entry.accent } as CSSProperties;
  const blockedDisplay = blockedQuotaDisplay(entry);
  const rows = quotaDisplayWindows(entry);
  const blockedKey = entry.blocked?.weekly ? "weekly" : "h5";
  // Nothing known yet (that AI hasn't synced a reading): keep the row, say so with a dash.
  // Its absence would read as "no limit", which is a different and wrong claim.
  if (rows.length === 0 && !entry.blocked) {
    return (
      <div className="full-quota-group" style={style}>
        <span className="full-quota-name">{entry.toolName}</span>
        <div className="full-quota-metrics">
          <div className="full-quota-metric">
            <span className="full-quota-none">{t("no_data")}</span>
          </div>
          <QuotaExtras entry={entry} />
        </div>
      </div>
    );
  }
  return (
    <div className="full-quota-group" style={style}>
      <span className="full-quota-name">{entry.toolName}</span>
      <div className="full-quota-metrics">
        {rows.map(({ key, window }) => {
          if (entry.blocked && blockedDisplay.showSeparate && key === blockedKey) {
            return (
              <BlockedRow
                key={`${entry.toolId}:${key}`}
                toolId={entry.toolId}
                windowKey={key}
                blocked={entry.blocked}
              />
            );
          }
          if (entry.blocked && blockedDisplay.replaceWindow === key) {
            return (
              <BlockedGaugeRow
                key={`${entry.toolId}:${key}`}
                toolId={entry.toolId}
                windowKey={key}
                reset={blockedDisplay.reset}
                tokens={window?.tokens ?? 0}
              />
            );
          }
          if (!window) {
            return (
              <div className="full-quota-metric" key={`${entry.toolId}:${key}`}>
                <span className="full-quota-win">{quotaWindowLabel(entry.toolId, key)}</span>
                <span className="full-gauge" />
                <span className="full-quota-pct">—</span>
                <span className="full-quota-reset">{t("no_data")}</span>
              </div>
            );
          }
          const remaining = quotaRemaining(window.used);
          const reset = formatWindowCountdown(window.reset) || t("no_data");
          return (
            <div className="full-quota-metric" key={`${entry.toolId}:${window.key}`}>
              <span className="full-quota-win">{quotaWindowLabel(entry.toolId, window.key)}</span>
              <span className="full-gauge">
                <span
                  className={`full-gauge-fill ${gaugeState(remaining)}`}
                  style={{ width: `${remaining}%` }}
                />
              </span>
              <span className={`full-quota-pct ${gaugeState(remaining)}`}>{remaining}%</span>
              <span className="full-quota-reset">{reset}</span>
              <WindowTokens tokens={window.tokens} />
            </div>
          );
        })}
        <QuotaExtras entry={entry} />
      </div>
    </div>
  );
}

function QuotaExtras({ entry }: { entry: QuotaEntry }) {
  const cardDate = (epoch: number) => epoch > 0
    ? new Date(epoch * 1000).toLocaleString(undefined, { month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit", hour12: false })
    : t("q_cards_unknown");
  const expiry =
    entry.resetCreditsExpireAt && entry.resetCreditsExpireAt > 0
      ? formatWindowCountdown(entry.resetCreditsExpireAt)
      : "";
  return (
    <>
      {entry.additionalLimits?.map((limit) => (
        <div className="full-quota-limit" key={limit.id}>
          <span>{limit.label}</span>
          <b className={gaugeState(quotaRemaining(limit.used))}>{quotaRemaining(limit.used)}%</b>
          <span>{formatWindowCountdown(limit.reset) || t("no_data")}</span>
        </div>
      ))}
      {entry.promotionalCredit !== undefined && (
        <div className="full-quota-extra">
          <span className="full-quota-extra-label">{t(entry.toolId === "cursor" ? "q_prepaid_credit" : "q_promotional_credit")}</span>
          <span className="full-quota-extra-value">{entry.promotionalCredit}</span>
        </div>
      )}
      {(entry.toolId === "codex" || entry.resetCredits !== undefined || entry.resetCreditsTotalEarned !== undefined) && (
        <details className="full-reset-cards" onMouseDown={(event) => event.stopPropagation()} onDoubleClick={(event) => event.stopPropagation()}>
          <summary>{t("q_reset_credits")}<span>{t("q_cards_available")} <b>{entry.resetCredits ?? t("q_cards_unknown")}</b></span></summary>
          <div className="full-reset-card-info">
            {entry.resetCredits === undefined && <span className="full-reset-card-note">{t("q_cards_waiting")}</span>}
            {entry.resetCreditsTotalEarned !== undefined && <><span>{t("q_cards_earned")}</span><b>{entry.resetCreditsTotalEarned}</b></>}
            {entry.resetCreditCards?.length ? entry.resetCreditCards.map((card, index) => (
              <div className="full-reset-card-item" key={`${card.granted_at}:${card.expires_at}:${index}`}>
                <span>#{index + 1} {t("q_cards_granted")} {cardDate(card.granted_at)}</span>
                <span>{t("q_cards_expires")} {cardDate(card.expires_at)}</span>
              </div>
            )) : entry.resetCredits !== undefined && <><span>{t("q_cards_expiry")}</span><span>{expiry || t("q_cards_unknown")}</span></>}
          </div>
        </details>
      )}
    </>
  );
}

/**
 * Tokens burned inside the current window, far right of its gauge row. 0 means "no number"
 * (an older node, or a tool whose burn isn't counted locally), so the cell shows a dash —
 * a real freshly-reset window reaches 0 only for the instant before its first delta lands.
 */
function WindowTokens({ tokens }: { tokens: number }) {
  return <span className="full-quota-tokens">{formatUsageTokens(tokens)}</span>;
}

/** Known reset: use the same columns as a normal quota, with one unambiguous 0% + reset time. */
function BlockedGaugeRow({
  toolId,
  windowKey,
  reset,
  tokens = 0,
}: {
  toolId: string;
  windowKey: QuotaWindowKey;
  reset: number;
  tokens?: number;
}) {
  const resetText = formatWindowCountdown(reset) || t("no_data");
  return (
    <div className="full-quota-metric">
      <span className="full-quota-win">{quotaWindowLabel(toolId, windowKey)}</span>
      <span className="full-gauge exhausted" />
      <span className="full-quota-pct low">0%</span>
      <span className="full-quota-reset">{resetText}</span>
      <WindowTokens tokens={tokens} />
    </div>
  );
}

/** Missing/passed reset: keep one concise fallback row, without duplicate countdown + clock. */
function BlockedRow({
  toolId,
  windowKey,
  blocked,
}: {
  toolId: string;
  windowKey: QuotaWindowKey;
  blocked: NonNullable<QuotaEntry["blocked"]>;
}) {
  if (blocked.reset > 0 && blocked.reset * 1000 > Date.now()) {
    return (
      <BlockedGaugeRow
        toolId={toolId}
        windowKey={blocked.weekly ? "weekly" : "h5"}
        reset={blocked.reset}
      />
    );
  }
  const formatted = formatBlockedQuota(blocked);
  const restored = formatted.restored;
  if (!restored) {
    return (
      <div className="full-quota-metric">
        <span className="full-quota-win">{quotaWindowLabel(toolId, windowKey)}</span>
        <span className="full-gauge exhausted" />
        <span className="full-quota-pct low">0%</span>
        <span className="full-quota-reset">{formatted.text}</span>
      </div>
    );
  }
  return (
    <div className="full-quota-metric restored">
      <span className="full-quota-win">{quotaWindowLabel(toolId, windowKey)}</span>
      <span className="full-gauge" />
      <span className="full-quota-pct">—</span>
      <span className="full-quota-reset restored">{formatted.text}</span>
    </div>
  );
}

function DeviceBlock({ node }: { node: NodeSnapshot }) {
  const groups = nodeToolGroups(node);
  return (
    <section className="full-node">
      <div className="full-node-head">
        <span className="full-node-name">{node.name}</span>
        {!node.online && <span className="full-node-offline">{t("node_offline")}</span>}
      </div>
      {groups.length === 0 ? (
        <div className="task-row">
          <span className="status-icon online">●</span>
          <span className="idle-text">{t("idle")}</span>
        </div>
      ) : (
        groups.map(({ tool, tasks }) => (
          <ToolSection
            key={`${node.id}:${tool.tool_id}`}
            tool={tool}
            tasks={tasks}
            network={node.network}
            showQuotaWarnings={false}
          />
        ))
      )}
    </section>
  );
}

export function FullBoard({
  state,
  toolsEnabled,
}: {
  state: NodesState;
  toolsEnabled: Record<string, boolean>;
}) {
  const { nodes, error } = state;
  // Quota and tokens are resident values, so both blocks list the same fixed set of AIs every
  // time. Rows must not appear and vanish with whatever happens to be running.
  const quotaSeen = new Set<string>();
  const usageSeen = new Set<string>();
  for (const node of nodes) {
    for (const tool of node.tools ?? []) {
      quotaSeen.add(tool.tool_id);
      usageSeen.add(tool.tool_id);
    }
    for (const id of Object.keys(node.quota_usage ?? {})) quotaSeen.add(id);
    for (const entry of node.usage?.tools ?? []) usageSeen.add(entry.id);
  }
  const toolIds = residentToolIds(toolsEnabled, quotaSeen);
  const usageToolIds = residentUsageToolIds(toolsEnabled, usageSeen);
  const quota = aggregateQuota(nodes, Date.now(), toolIds);
  const usage = aggregateUsage(nodes, usageToolIds);
  const equivalentDay = usage.tools.some(
    (entry) => isEquivalentUsageTool(entry.id) && entry.day > 0,
  );
  const equivalentMonth = usage.tools.some(
    (entry) => isEquivalentUsageTool(entry.id) && entry.month > 0,
  );
  const calibrationReady = claudeCalibrationReady(usage.calibration);

  return (
    <>
      {error && (
        <div className="full-note">
          {error === "unauthorized" ? t("relay_denied") : t("relay_unreachable")}
        </div>
      )}
      {nodes.length === 0 ? (
        <div className="board-empty">{t("no_nodes")}</div>
      ) : (
        nodes.map((node) => <DeviceBlock key={node.id} node={node} />)
      )}

      <section className="full-sec">
        <div className="full-sec-head">
          <span className="full-sec-title">{t("sec_quota_left")}</span>
        </div>
        {quota.map((entry) => (
          <QuotaRows key={entry.toolId} entry={entry} />
        ))}
      </section>

      <section className="full-sec">
        <div className="full-sec-head">
          <span className="full-sec-title">{t("sec_tokens")}</span>
          <span className="full-sec-meta">
            {t("usage_today")} <b>{equivalentDay ? "≈" : ""}{formatUsageTokens(usage.day)}</b>
            <span className="full-sec-sep">·</span>
            {t("usage_month")} <b>{equivalentMonth ? "≈" : ""}{formatUsageTokens(usage.month)}</b>
          </span>
        </div>
        <div
          className="full-use-resets"
          title="Claude 配额 reset：根据约 5 分钟一次的额度水位变化推断；↺ 表示最近观察到的 reset"
        >
          <span>RESET</span>
          <span>5h <b>{formatInferredReset(usage.quotaResets.h5)}</b></span>
          <span>周 <b>{formatInferredReset(usage.quotaResets.week)}</b></span>
          <span>月 <b>{formatInferredReset(usage.quotaResets.month)}</b></span>
        </div>
        {usage.tools.map((u) => {
          const style = { "--accent": toolAccent(u.id) } as CSSProperties;
          const equivalent = isEquivalentUsageTool(u.id);
          // Any real usage keeps at least a sliver of bar, so a small spender never reads as 0.
          const share =
            usage.month > 0 && u.month > 0 ? Math.max(1, (u.month / usage.month) * 100) : 0;
          return (
            <div
              className="full-use-row"
              style={style}
              key={u.id}
              title={
                equivalent
                  ? claudeCalibrationTitle(usage.calibration)
                  : undefined
              }
            >
              <span className="full-use-name">{u.name}</span>
              <span className="full-gauge">
                <span className="full-gauge-fill accent" style={{ width: `${share}%` }} />
              </span>
              <span className="full-use-total">
                {equivalent && !calibrationReady
                  ? "待标定"
                  : `${equivalent && u.month > 0 ? "≈" : ""}${formatUsageTokens(u.month)}`}
              </span>
            </div>
          );
        })}
      </section>
    </>
  );
}
