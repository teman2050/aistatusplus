import { useEffect, useMemo, useRef, useState } from "react";
import type { CSSProperties, MouseEvent as ReactMouseEvent } from "react";
import { LogicalSize } from "@tauri-apps/api/dpi";
import { currentMonitor, getCurrentWindow } from "@tauri-apps/api/window";
import appPackage from "../package.json";
import {
  aggregateQuota,
  aggregateUsage,
  blockedQuotaDisplay,
  claudeCalibrationReady,
  claudeCalibrationTitle,
  formatInferredReset,
  formatUsageTokens,
  formatWindowCountdown,
  nodeToolGroups,
  quotaRemaining,
} from "./core/aggregate";
import type { QuotaEntry, QuotaWindowKey, UsageTotals } from "./core/aggregate";
import { useConfig } from "./core/config";
import { hudCssToLogicalScale } from "./core/hudSizing";
import { t } from "./core/i18n";
import { toolAccent } from "./core/status";
import {
  isEquivalentUsageTool,
  residentToolIds,
  residentUsageToolIds,
  toolName,
} from "./core/tools";
import type { NodeSnapshot, TaskInfo, VisibleStatus } from "./core/types";
import { useNodes } from "./core/useNodes";
import "./hud.css";

const IN_TAURI = "__TAURI_INTERNALS__" in window;
const HUD_WIDTH = 344;
const HUD_MIN_HEIGHT = 92;
const HUD_SCREEN_MARGIN = 24;
const DRAG_THRESHOLD_SQ = 25;
const HUD_STATE_KEY = "aistatusplus.hud.state.v1";
const HUD_HISTORY_KEY = "aistatusplus.hud.token-history.v1";

type TokenRange = "day" | "month";

interface HudState {
  openQuota: boolean;
  openTasks: boolean;
  openToken: boolean;
  tokenRange: TokenRange;
}

interface TokenPoint {
  index: number;
  value: number;
}

interface TokenHistory {
  dayKey: string;
  day: TokenPoint[];
  monthKey: string;
  month: TokenPoint[];
}

interface HudQuotaRow {
  key: QuotaWindowKey;
  remaining: number;
  reset: number;
  tokens: number;
}

const DEFAULT_HUD_STATE: HudState = {
  openQuota: false,
  openTasks: false,
  openToken: false,
  tokenRange: "day",
};

function loadJson<T>(key: string, fallback: T): T {
  try {
    const raw = localStorage.getItem(key);
    return raw ? ({ ...fallback, ...JSON.parse(raw) } as T) : fallback;
  } catch {
    return fallback;
  }
}

function saveJson(key: string, value: unknown) {
  try {
    localStorage.setItem(key, JSON.stringify(value));
  } catch {
    // A denied WebView storage write must not affect the always-on HUD.
  }
}

function localDayKey(now: Date): string {
  return `${now.getFullYear()}-${now.getMonth() + 1}-${now.getDate()}`;
}

function localMonthKey(now: Date): string {
  return `${now.getFullYear()}-${now.getMonth() + 1}`;
}

function updatePoint(points: TokenPoint[], index: number, value: number): TokenPoint[] {
  const next = points.filter((point) => point.index !== index);
  next.push({ index, value });
  return next.sort((a, b) => a.index - b.index);
}

function useTokenHistory(usage: UsageTotals): TokenHistory {
  const [history, setHistory] = useState<TokenHistory>(() =>
    loadJson(HUD_HISTORY_KEY, {
      dayKey: "",
      day: [],
      monthKey: "",
      month: [],
    }),
  );

  useEffect(() => {
    const now = new Date();
    const dayKey = localDayKey(now);
    const monthKey = localMonthKey(now);
    setHistory((previous) => {
      const day = previous.dayKey === dayKey ? previous.day : [];
      const month = previous.monthKey === monthKey ? previous.month : [];
      const next = {
        dayKey,
        day: updatePoint(day, now.getHours(), usage.day),
        monthKey,
        month: updatePoint(month, now.getDate() - 1, usage.month),
      };
      saveJson(HUD_HISTORY_KEY, next);
      return next;
    });
  }, [usage.day, usage.month]);

  return history;
}

function polar(cx: number, cy: number, radius: number, degrees: number) {
  const radians = ((degrees - 90) * Math.PI) / 180;
  return { x: cx + radius * Math.cos(radians), y: cy + radius * Math.sin(radians) };
}

function arcPath(cx: number, cy: number, radius: number, from: number, to: number): string {
  if (to <= from) return "";
  const start = polar(cx, cy, radius, from);
  const end = polar(cx, cy, radius, to);
  return `M ${start.x.toFixed(2)} ${start.y.toFixed(2)} A ${radius} ${radius} 0 0 1 ${end.x.toFixed(2)} ${end.y.toFixed(2)}`;
}

function quotaColor(remaining: number): string {
  if (remaining <= 10) return "#E5484D";
  if (remaining <= 30) return "#E0A82E";
  return "#3FCF8E";
}

function windowLabel(toolId: string, key: QuotaWindowKey): string {
  if (key === "h5") {
    return toolId === "codex" ? t("q_win_normal") : t("q_win_h5");
  }
  if (key === "weekly") {
    return toolId === "codex" ? t("q_win_spark") : t("q_win_weekly");
  }
  return t("q_win_month");
}

function compactReset(reset: number): string {
  const full = formatWindowCountdown(reset);
  return full.split("·")[0]?.trim() || "—";
}

function MiniGauge({ remaining }: { remaining: number | null }) {
  const safe = remaining ?? 0;
  const color = remaining === null ? "#39424F" : quotaColor(safe);
  const ticks = Array.from({ length: 11 }, (_, index) => {
    const angle = -90 + index * 18;
    const inner = polar(21, 22, 13.6, angle);
    const outer = polar(21, 22, 17, angle);
    return `M ${inner.x.toFixed(2)} ${inner.y.toFixed(2)} L ${outer.x.toFixed(2)} ${outer.y.toFixed(2)}`;
  }).join(" ");
  const needleAngle = -90 + (180 * safe) / 100;
  const needleFrom = polar(21, 22, 2, needleAngle);
  const needleTo = polar(21, 22, 9, needleAngle);
  return (
    <svg className="hud-mini-gauge" width="42" height="25" aria-hidden="true">
      <path d={ticks} className="hud-gauge-ticks" />
      <path d={arcPath(21, 22, 10, -90, 90)} className="hud-gauge-track" />
      <path
        d={arcPath(21, 22, 10, -90, -90 + 1.8 * safe)}
        className="hud-gauge-value"
        style={{ stroke: color }}
      />
      {remaining !== null && (
        <path
          d={`M ${needleFrom.x.toFixed(2)} ${needleFrom.y.toFixed(2)} L ${needleTo.x.toFixed(2)} ${needleTo.y.toFixed(2)}`}
          className="hud-gauge-needle"
        />
      )}
    </svg>
  );
}

function statusKind(status: VisibleStatus): "running" | "waiting" | "error" {
  if (status === "running" || status === "done_event") return "running";
  if (status === "error") return "error";
  return "waiting";
}

const STATUS_COLORS = {
  running: "#3FCF8E",
  waiting: "#E0A82E",
  error: "#E5484D",
};

function ringArc(from: number, to: number): string {
  const start = polar(13, 12.5, 9.4, from);
  const end = polar(13, 12.5, 9.4, to);
  const large = to - from > 180 ? 1 : 0;
  return `M ${start.x.toFixed(2)} ${start.y.toFixed(2)} A 9.4 9.4 0 ${large} 1 ${end.x.toFixed(2)} ${end.y.toFixed(2)}`;
}

function StatusRing({ tasks }: { tasks: TaskInfo[] }) {
  const counts = new Map<keyof typeof STATUS_COLORS, number>();
  for (const task of tasks) {
    const kind = statusKind(task.visible_status);
    counts.set(kind, (counts.get(kind) ?? 0) + 1);
  }
  const segments = [...counts.entries()];
  const total = Math.max(1, tasks.length);
  let cursor = -90;
  return (
    <svg className="hud-status-ring" width="26" height="25" aria-hidden="true">
      <circle cx="13" cy="12.5" r="9.4" />
      {segments.map(([kind, count], index) => {
        const span = (count / total) * 360;
        const gap = Math.min(10, span * 0.25);
        const from = cursor + gap / 2;
        const to = cursor + span - gap / 2;
        cursor += span;
        return (
          <path
            key={`${kind}:${index}`}
            d={ringArc(from, to)}
            style={{ stroke: STATUS_COLORS[kind] }}
          />
        );
      })}
    </svg>
  );
}

function chartGeometry(points: TokenPoint[], width: number, height: number, slots: number) {
  if (points.length === 0) return { line: "", area: "", last: null as { x: number; y: number } | null };
  const max = Math.max(1, ...points.map((point) => point.value));
  const coords = points.map((point) => ({
    x: (point.index / Math.max(1, slots - 1)) * width,
    y: height - 2 - (point.value / max) * (height - 5),
  }));
  const line = coords
    .map((point, index) => `${index === 0 ? "M" : "L"} ${point.x.toFixed(2)} ${point.y.toFixed(2)}`)
    .join(" ");
  const last = coords[coords.length - 1];
  const area =
    coords.length > 1
      ? `${line} L ${last.x.toFixed(2)} ${height} L ${coords[0].x.toFixed(2)} ${height} Z`
      : "";
  return { line, area, last };
}

function Sparkline({ points, slots }: { points: TokenPoint[]; slots: number }) {
  const chart = chartGeometry(points, 36, 25, slots);
  return (
    <svg className="hud-spark" width="36" height="25" aria-hidden="true">
      {chart.area && <path d={chart.area} className="hud-spark-area" />}
      {chart.line && <path d={chart.line} className="hud-spark-line" />}
      {chart.last && <circle cx={chart.last.x} cy={chart.last.y} r="1.6" />}
    </svg>
  );
}

function machineInitials(name: string): string {
  const words = name.trim().split(/[\s_-]+/u).filter(Boolean);
  if (words.length >= 2) return `${words[0][0]}${words[1][0]}`.toUpperCase();
  return [...(words[0] || "?")].slice(0, 2).join("").toUpperCase();
}

function formatElapsed(seconds: number): string {
  const safe = Math.max(0, Math.floor(seconds || 0));
  const hours = Math.floor(safe / 3600);
  const minutes = Math.floor((safe % 3600) / 60);
  const secs = safe % 60;
  return hours > 0
    ? `${String(hours).padStart(2, "0")}:${String(minutes).padStart(2, "0")}`
    : `${String(minutes).padStart(2, "0")}:${String(secs).padStart(2, "0")}`;
}

function taskStatusLabel(task: TaskInfo): string {
  if (task.visible_status === "waiting") return "等待输入";
  if (task.visible_status === "error") return task.summary || "执行失败";
  if (task.visible_status === "paused") return "已暂停";
  return task.summary || task.title || "处理中";
}

function TaskStatusIcon({ status }: { status: VisibleStatus }) {
  const kind = statusKind(status);
  if (kind === "waiting") return <span className="hud-task-icon waiting">?</span>;
  if (kind === "error") return <span className="hud-task-icon error">!</span>;
  return (
    <svg className="hud-task-icon running" width="11" height="11" aria-hidden="true">
      <circle cx="5.5" cy="5.5" r="4" />
    </svg>
  );
}

const EXPECTED_WINDOW: Record<string, QuotaWindowKey> = {
  claude_code: "h5",
  codex: "weekly",
  cursor: "weekly",
};

const TOOL_BADGES: Record<string, string> = {
  claude_code: "CC",
  codex: "GPT",
  cursor: "GRK",
};

function quotaRows(entry: QuotaEntry): HudQuotaRow[] {
  const blocked = blockedQuotaDisplay(entry);
  const rows = entry.windows.map((window) => ({
    key: window.key,
    remaining: blocked.replaceWindow === window.key ? 0 : quotaRemaining(window.used),
    reset: blocked.replaceWindow === window.key ? blocked.reset : window.reset,
    tokens: window.tokens,
  }));
  if (blocked.showSeparate && entry.blocked) {
    rows.push({
      key: entry.blocked.weekly ? "weekly" : "h5",
      remaining: 0,
      reset: entry.blocked.reset,
      tokens: 0,
    });
  }
  return rows;
}

function summaryWindow(entry: QuotaEntry): HudQuotaRow | undefined {
  const expected = EXPECTED_WINDOW[entry.toolId];
  const rows = quotaRows(entry);
  return rows.find((window) => window.key === expected) ?? rows[0];
}

function ModuleTitle({
  label,
  open,
  onClick,
}: {
  label: string;
  open: boolean;
  onClick: (event: ReactMouseEvent) => void;
}) {
  return (
    <div className="hud-module-title" onClick={onClick}>
      <span>{label}</span>
      <span className="hud-caret">{open ? "▾" : "▸"}</span>
    </div>
  );
}

function QuotaDetail({ quota }: { quota: QuotaEntry[] }) {
  return (
    <section className="hud-detail hud-quota-detail">
      <div className="hud-detail-title">
        <span>配额剩余 · 全部窗口</span>
        <i />
      </div>
      {quota.map((entry) => (
        <div
          className="hud-quota-group"
          style={{ "--hud-accent": entry.accent } as CSSProperties}
          key={entry.toolId}
        >
          <span className="hud-brand-rail" />
          <span className="hud-quota-name" title={entry.toolName}>
            {entry.toolName}
          </span>
          <span className="hud-quota-windows">
            {quotaRows(entry).length === 0 ? (
              <span className="hud-quota-row empty">暂无数据</span>
            ) : (
              quotaRows(entry).map((window, index) => {
                const remaining = window.remaining;
                const color = quotaColor(remaining);
                return (
                  <span
                    className="hud-quota-row"
                    key={`${entry.toolId}:${window.key}:${index}`}
                  >
                    <span className="hud-window-name">{windowLabel(entry.toolId, window.key)}</span>
                    <span className="hud-progress">
                      <i style={{ width: `${Math.max(2, remaining)}%`, background: color }} />
                    </span>
                    <span className="hud-quota-percent" style={{ color }}>
                      {remaining}%
                    </span>
                    <span className="hud-reset">{compactReset(window.reset)}</span>
                    <span className="hud-window-tokens">{formatUsageTokens(window.tokens)}</span>
                  </span>
                );
              })
            )}
          </span>
        </div>
      ))}
    </section>
  );
}

function TasksDetail({ nodes, localId }: { nodes: NodeSnapshot[]; localId: string }) {
  const total = nodes.reduce((sum, node) => sum + (node.tasks?.length ?? 0), 0);
  return (
    <section className="hud-detail hud-tasks-detail">
      <div className="hud-detail-title">
        <span>任务 · {nodes.length} 台 · {total} 个</span>
        <i />
      </div>
      {nodes.length === 0 && <div className="hud-empty">还没有电脑上报</div>}
      {nodes.map((node) => (
        <div className="hud-node" key={node.id}>
          <div className="hud-node-head">
            <span className={`hud-node-dot ${node.online ? "online" : "offline"}`} />
            <span className="hud-node-name">{node.name}</span>
            <span className="hud-node-role">{node.id === localId ? "本机" : "中继"}</span>
          </div>
          <div className="hud-node-groups">
            {nodeToolGroups(node).map(({ tool, tasks }) => (
              <div className="hud-tool-group" key={`${node.id}:${tool.tool_id}`}>
                <div className="hud-tool-head">
                  <span style={{ background: toolAccent(tool.tool_id) }} />
                  <b>{toolName(tool.tool_id, tool.tool_name)}</b>
                </div>
                {tasks.length === 0 ? (
                  <div className="hud-task-row empty">空闲</div>
                ) : (
                  tasks.map((task) => (
                    <div className="hud-task-row" key={task.task_id}>
                      <TaskStatusIcon status={task.visible_status} />
                      <span className="hud-task-workspace" title={task.workspace}>
                        {task.workspace || "—"}
                      </span>
                      <span
                        className={`hud-task-summary ${statusKind(task.visible_status)}`}
                        title={taskStatusLabel(task)}
                      >
                        {taskStatusLabel(task)}
                      </span>
                      <span className="hud-task-elapsed">{formatElapsed(task.elapsed_seconds)}</span>
                      <span className="hud-task-tokens">{formatUsageTokens(task.tokens ?? 0)}</span>
                    </div>
                  ))
                )}
              </div>
            ))}
          </div>
        </div>
      ))}
    </section>
  );
}

function TokenDetail({
  usage,
  history,
  range,
  setRange,
}: {
  usage: UsageTotals;
  history: TokenHistory;
  range: TokenRange;
  setRange: (range: TokenRange) => void;
}) {
  const points = range === "day" ? history.day : history.month;
  const slots = range === "day" ? 24 : 31;
  const chart = chartGeometry(points, 318, 52, slots);
  const total = range === "day" ? usage.day : usage.month;
  const equivalentDay = usage.tools.some(
    (tool) => isEquivalentUsageTool(tool.id) && tool.day > 0,
  );
  const equivalentMonth = usage.tools.some(
    (tool) => isEquivalentUsageTool(tool.id) && tool.month > 0,
  );
  const equivalentTotal = range === "day" ? equivalentDay : equivalentMonth;
  const calibrationReady = claudeCalibrationReady(usage.calibration);
  return (
    <section className="hud-detail hud-token-detail">
      <div className="hud-token-head">
        <span className="hud-token-title">TOKEN 用量</span>
        <span className="hud-token-total">今日 <b>{equivalentDay ? "≈" : ""}{formatUsageTokens(usage.day)}</b></span>
        <span className="hud-token-total">本月 <b>{equivalentMonth ? "≈" : ""}{formatUsageTokens(usage.month)}</b></span>
        <span className="hud-range">
          <button className={range === "day" ? "on" : ""} onClick={() => setRange("day")}>今日</button>
          <button className={range === "month" ? "on" : ""} onClick={() => setRange("month")}>本月</button>
        </span>
      </div>
      <div
        className="hud-token-resets"
        title="Claude 配额 reset：根据约 5 分钟一次的额度水位变化推断；↺ 表示最近观察到的 reset"
      >
        <span>RESET</span>
        <span>5h <b>{formatInferredReset(usage.quotaResets.h5)}</b></span>
        <span>周 <b>{formatInferredReset(usage.quotaResets.week)}</b></span>
        <span>月 <b>{formatInferredReset(usage.quotaResets.month)}</b></span>
      </div>
      <svg className="hud-token-chart" viewBox="0 0 318 52" aria-label="Token 累计趋势">
        {[9, 26, 43].map((y) => <line key={y} x1="0" x2="318" y1={y} y2={y} />)}
        {chart.area && <path d={chart.area} className="area" />}
        {chart.line && <path d={chart.line} className="line" />}
        {chart.last && <circle cx={chart.last.x} cy={chart.last.y} r="2.2" />}
      </svg>
      <div className="hud-axis">
        <span>{range === "day" ? "00:00" : "1 日"}</span>
        <span>{points.length < 2 ? "采集中" : `当前 ${equivalentTotal ? "≈" : ""}${formatUsageTokens(total)}`}</span>
        <span>{range === "day" ? "23:00" : "31 日"}</span>
      </div>
      <div className="hud-usage-head">
        <span>按 AI</span>
        <span>{range === "day" ? "今日占比" : "本月占比"}</span>
        <span>今日</span>
        <span>本月</span>
      </div>
      {usage.tools.map((tool) => {
        const amount = range === "day" ? tool.day : tool.month;
        const share = total > 0 && amount > 0 ? Math.max(1, (amount / total) * 100) : 0;
        const equivalent = isEquivalentUsageTool(tool.id);
        return (
          <div
            className="hud-usage-row"
            key={tool.id}
            title={
              equivalent
                ? claudeCalibrationTitle(usage.calibration)
                : undefined
            }
          >
            <span className="hud-usage-name">
              <i style={{ background: toolAccent(tool.id) }} />
              {tool.name}
            </span>
            <span className="hud-progress">
              <i style={{ width: `${share}%`, background: toolAccent(tool.id) }} />
            </span>
            <span>
              {equivalent && !calibrationReady
                ? "待标定"
                : `${equivalent && tool.day > 0 ? "≈" : ""}${formatUsageTokens(tool.day)}`}
            </span>
            <b>
              {equivalent && !calibrationReady
                ? "待标定"
                : `${equivalent && tool.month > 0 ? "≈" : ""}${formatUsageTokens(tool.month)}`}
            </b>
          </div>
        );
      })}
    </section>
  );
}

export default function HudOverlay() {
  const [cfg] = useConfig();
  const nodeState = useNodes(IN_TAURI || import.meta.env.VITE_USE_MOCK === "1");
  const [hudState, setHudState] = useState<HudState>(() =>
    loadJson(HUD_STATE_KEY, DEFAULT_HUD_STATE),
  );
  const contentRef = useRef<HTMLDivElement>(null);
  const lastSize = useRef({ width: 0, height: 0 });
  const press = useRef<{ x: number; y: number; dragging: boolean } | null>(null);

  const residentIds = useMemo(() => {
    const quotaSeen = new Set<string>();
    const usageSeen = new Set<string>();
    for (const node of nodeState.nodes) {
      for (const tool of node.tools ?? []) {
        quotaSeen.add(tool.tool_id);
        usageSeen.add(tool.tool_id);
      }
      for (const id of Object.keys(node.quota_usage ?? {})) quotaSeen.add(id);
      for (const tool of node.usage?.tools ?? []) usageSeen.add(tool.id);
    }
    return {
      quota: residentToolIds(cfg.tools_enabled, quotaSeen),
      usage: residentUsageToolIds(cfg.tools_enabled, usageSeen),
    };
  }, [cfg.tools_enabled, nodeState.nodes]);

  const quota = useMemo(
    () => aggregateQuota(nodeState.nodes, Date.now(), residentIds.quota),
    [nodeState.nodes, residentIds.quota],
  );
  const usage = useMemo(
    () => aggregateUsage(nodeState.nodes, residentIds.usage),
    [nodeState.nodes, residentIds.usage],
  );
  const history = useTokenHistory(usage);
  const equivalentDay = usage.tools.some(
    (tool) => isEquivalentUsageTool(tool.id) && tool.day > 0,
  );
  const equivalentMonth = usage.tools.some(
    (tool) => isEquivalentUsageTool(tool.id) && tool.month > 0,
  );

  useEffect(() => saveJson(HUD_STATE_KEY, hudState), [hudState]);

  useEffect(() => {
    if (!IN_TAURI || !contentRef.current) return;
    const content = contentRef.current;
    let alive = true;
    const fit = async () => {
      const naturalHeight = Math.max(HUD_MIN_HEIGHT, Math.ceil(content.scrollHeight));
      let maxHeight = window.screen.availHeight - HUD_SCREEN_MARGIN;
      let tauriScale = 1;
      try {
        const monitor = await currentMonitor();
        tauriScale = await getCurrentWindow().scaleFactor();
        if (monitor) maxHeight = monitor.workArea.size.height / tauriScale - HUD_SCREEN_MARGIN;
      } catch {
        // Browser work-area fallback above is sufficient.
      }
      if (!alive) return;
      // Windows WebView can apply text/display scaling on top of Tauri's monitor scale.
      // Convert the fixed 344 CSS-pixel design into logical window pixels so all three
      // columns remain visible instead of clipping TASK/TOKEN at higher system scaling.
      const cssToLogical = hudCssToLogicalScale(window.devicePixelRatio, tauriScale);
      const targetWidth = Math.ceil(HUD_WIDTH * cssToLogical);
      const targetHeight = Math.max(
        Math.ceil(HUD_MIN_HEIGHT * cssToLogical),
        Math.floor(Math.min(naturalHeight * cssToLogical, maxHeight)),
      );
      if (
        lastSize.current.width === targetWidth &&
        lastSize.current.height === targetHeight
      ) {
        return;
      }
      lastSize.current = { width: targetWidth, height: targetHeight };
      await getCurrentWindow().setSize(new LogicalSize(targetWidth, targetHeight)).catch(() => {
        lastSize.current = { width: 0, height: 0 };
      });
    };
    const observer = new ResizeObserver(() => void fit());
    observer.observe(content);
    void fit();
    void document.fonts?.ready.then(fit);
    return () => {
      alive = false;
      observer.disconnect();
    };
  }, [hudState.openQuota, hudState.openTasks, hudState.openToken, nodeState.nodes.length]);

  const toggle = (key: "openQuota" | "openTasks" | "openToken") => (event: ReactMouseEvent) => {
    event.stopPropagation();
    if (press.current?.dragging) return;
    setHudState((state) => ({ ...state, [key]: !state[key] }));
  };

  const onMouseDown = (event: ReactMouseEvent) => {
    if (event.button !== 0 || !IN_TAURI) return;
    press.current = { x: event.clientX, y: event.clientY, dragging: false };
  };
  const onMouseMove = (event: ReactMouseEvent) => {
    const start = press.current;
    if (!start || start.dragging) return;
    const dx = event.clientX - start.x;
    const dy = event.clientY - start.y;
    if (dx * dx + dy * dy > DRAG_THRESHOLD_SQ) {
      start.dragging = true;
      void getCurrentWindow().startDragging();
    }
  };
  const onMouseUp = () => {
    press.current = null;
  };

  const quotaById = new Map(quota.map((entry) => [entry.toolId, entry]));
  const summaryQuota = residentIds.quota.slice(0, 3).map((id) => {
    const entry = quotaById.get(id);
    return { id, entry, window: entry ? summaryWindow(entry) : undefined };
  });
  const visibleNodes = nodeState.nodes.slice(0, 2);

  return (
    <div
      ref={contentRef}
      className="hud-shell"
      style={{ opacity: cfg.opacity }}
      onMouseDown={onMouseDown}
      onMouseMove={onMouseMove}
      onMouseUp={onMouseUp}
    >
      <div className="hud-strip">
        <div className="hud-summary-module hud-quota-summary">
          <ModuleTitle label="配额" open={hudState.openQuota} onClick={toggle("openQuota")} />
          <div className="hud-summary-cells">
            {summaryQuota.map(({ id, entry, window }) => {
              const remaining = window?.remaining ?? null;
              const color = remaining === null ? "#4B5563" : quotaColor(remaining);
              return (
                <div className="hud-summary-cell quota" key={id}>
                  <MiniGauge remaining={remaining} />
                  <strong style={{ color }}>{remaining === null ? "—" : `${remaining}%`}</strong>
                  <span className="hud-cell-label">
                    <b style={{ color: entry?.accent ?? toolAccent(id) }}>{TOOL_BADGES[id] ?? id.slice(0, 3).toUpperCase()}</b>
                    <i>{window ? windowLabel(id, window.key) : "—"}</i>
                  </span>
                </div>
              );
            })}
          </div>
        </div>
        <div className="hud-strip-divider" />
        <div className="hud-summary-module hud-task-summary-block">
          <ModuleTitle label="任务" open={hudState.openTasks} onClick={toggle("openTasks")} />
          <div className="hud-summary-cells devices">
            {visibleNodes.length === 0 ? (
              <div className="hud-summary-empty">—</div>
            ) : (
              visibleNodes.map((node) => (
                <div className="hud-summary-cell device" key={node.id}>
                  <StatusRing tasks={node.tasks ?? []} />
                  <strong>{node.tasks?.length ?? 0}</strong>
                  <span>{machineInitials(node.name)}</span>
                </div>
              ))
            )}
          </div>
        </div>
        <div className="hud-strip-divider" />
        <div className="hud-summary-module hud-token-summary">
          <ModuleTitle label="TOKEN" open={hudState.openToken} onClick={toggle("openToken")} />
          <div className="hud-summary-cells">
            <div className="hud-summary-cell token">
              <Sparkline points={history.day} slots={24} />
              <strong>{equivalentDay ? "≈" : ""}{formatUsageTokens(usage.day)}</strong>
              <span>今日</span>
            </div>
            <div className="hud-summary-cell token">
              <Sparkline points={history.month} slots={31} />
              <strong>{equivalentMonth ? "≈" : ""}{formatUsageTokens(usage.month)}</strong>
              <span>本月</span>
            </div>
          </div>
        </div>
      </div>
      {hudState.openQuota && <QuotaDetail quota={quota} />}
      {hudState.openTasks && <TasksDetail nodes={nodeState.nodes} localId={cfg.node_id} />}
      {hudState.openToken && (
        <TokenDetail
          usage={usage}
          history={history}
          range={hudState.tokenRange}
          setRange={(tokenRange) => setHudState((state) => ({ ...state, tokenRange }))}
        />
      )}
      <span className="hud-version" aria-hidden="true">AIS+ {appPackage.version}</span>
    </div>
  );
}
