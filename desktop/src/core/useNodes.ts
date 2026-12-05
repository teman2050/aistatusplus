/**
 * Every computer's status for the full view.
 *
 * Source of truth is the cloud relay's aggregate (`/api/nodes/summary`), pulled in the backend
 * (relay_client::start_pull) and read here from its cache — the same feed the hardware screen
 * reads, so both agree. With no relay configured (or while it's unreachable) this falls back to
 * the local node so the full view still shows THIS machine instead of an empty board.
 */
import { useEffect, useRef, useState } from "react";
import { mockNodes } from "./mock";
import { pruneDoneTasks } from "./status";
import type { NodeSnapshot } from "./types";

const POLL_MS = 1000;
const USE_MOCK = import.meta.env.VITE_USE_MOCK === "1";

export type NodesSource = "relay" | "local";

export interface NodesState {
  nodes: NodeSnapshot[];
  source: NodesSource;
  /** "" when fine; "unauthorized" = the relay token is wrong/missing; otherwise transport text. */
  error: string;
}

const EMPTY: NodesState = { nodes: [], source: "local", error: "" };

interface RelaySummary {
  ok: boolean;
  body: string;
  error: string;
  fetched_at: number;
}

// Compatibility key for duplicate relay records created before display names were separated from
// identity. It intentionally ignores only whitespace/case; arbitrary renames are resolved by the
// server's registered-device-token binding, not by guessing in the UI.
function canonicalMachineName(name: string): string {
  return name.trim().toLocaleLowerCase().replace(/\s+/gu, "");
}

/**
 * This machine (live) plus every OTHER relay node, sorted by name. The relay's own — possibly
 * stale or offline — echo of this machine is dropped in favour of the live local copy, so the
 * board never goes blank just because the relay currently only knows an offline peer and this
 * computer's own report hasn't propagated back yet.
 */
export function mergeLocalAndRelay(
  local: NodeSnapshot | null,
  relayNodes: NodeSnapshot[],
): NodeSnapshot[] {
  const localName = local ? canonicalMachineName(local.name) : "";
  const others = local
    ? relayNodes.filter(
        (n) =>
          n.id !== local.id &&
          (!localName || canonicalMachineName(n.name) !== localName),
      )
    : relayNodes;
  const merged = local ? [local, ...others] : others;
  return merged.sort(
    (a, b) => (a.name || "").localeCompare(b.name || "") || a.id.localeCompare(b.id),
  );
}

export function parseNodes(body: string): NodeSnapshot[] | null {
  try {
    const doc = JSON.parse(body);
    if (!doc?.ok || !Array.isArray(doc.nodes)) return null;
    return doc.nodes.map(
      (n: Record<string, unknown>): NodeSnapshot => ({
        id: String(n.id ?? ""),
        name: String(n.name ?? "?"),
        online: Boolean(n.online),
        network: (n.network as NodeSnapshot["network"]) ?? "ok",
        tools: Array.isArray(n.tools) ? (n.tools as NodeSnapshot["tools"]) : [],
        tasks: Array.isArray(n.tasks) ? (n.tasks as NodeSnapshot["tasks"]) : [],
        usage: (n.usage as NodeSnapshot["usage"]) ?? null,
        // Rebuilt field by field, so anything not listed here is silently dropped: leaving
        // quota_usage out cost the other machines their resident quota entirely — their closed
        // tools would read "no data" forever, which is exactly what this field exists to fix.
        quota_usage: (n.quota_usage as NodeSnapshot["quota_usage"]) ?? null,
      }),
    );
  } catch {
    return null;
  }
}

export function useNodes(enabled: boolean): NodesState {
  const [state, setState] = useState<NodesState>(EMPTY);
  // Per node: pruneDoneTasks drops ids missing from the list it's given, so one shared map would
  // let each node's prune reset the other nodes' timers and no done task would ever expire.
  const doneSeen = useRef(new Map<string, Map<string, number>>());

  useEffect(() => {
    if (!enabled) return;
    let alive = true;

    async function tick() {
      if (USE_MOCK) {
        setState({ nodes: prune(mockNodes(), doneSeen.current), source: "relay", error: "" });
        return;
      }
      const { invoke } = await import("@tauri-apps/api/core");
      // Always read THIS machine too, not just as a fallback: once a relay is configured the view
      // must never lose the local machine. Otherwise, while the relay only knows a stale/offline
      // peer (and this machine's own report hasn't landed yet), the board goes blank even though
      // this computer is right here, running. The local live copy also beats the relay's ~seconds
      // -old echo of the same node.
      const [summary, local] = await Promise.all([
        invoke<RelaySummary>("get_relay_summary").catch(
          (): RelaySummary => ({ ok: false, body: "", error: "off", fetched_at: 0 }),
        ),
        invoke<NodeSnapshot>("get_local_node").catch(() => null),
      ]);
      if (!alive) return;
      const relayNodes = summary.ok ? parseNodes(summary.body) : null;
      if (relayNodes) {
        const merged = mergeLocalAndRelay(local, relayNodes);
        setState({ nodes: prune(merged, doneSeen.current), source: "relay", error: "" });
        return;
      }
      // No usable aggregate: show this machine, and say why the others are missing.
      setState({
        nodes: local ? prune([local], doneSeen.current) : [],
        source: "local",
        error: summary.error === "off" ? "" : summary.error,
      });
    }

    void tick();
    const id = setInterval(() => void tick(), POLL_MS);
    return () => {
      alive = false;
      clearInterval(id);
    };
  }, [enabled]);

  return state;
}

/** done_event tasks are transient everywhere else; keep the full view consistent with that. */
function prune(
  nodes: NodeSnapshot[],
  seen: Map<string, Map<string, number>>,
): NodeSnapshot[] {
  const now = Date.now();
  const live = new Set(nodes.map((n) => n.id));
  for (const id of [...seen.keys()]) {
    if (!live.has(id)) seen.delete(id); // a node that dropped out shouldn't leak its timers
  }
  return nodes.map((node) => {
    let nodeSeen = seen.get(node.id);
    if (!nodeSeen) {
      nodeSeen = new Map<string, number>();
      seen.set(node.id, nodeSeen);
    }
    return { ...node, tasks: pruneDoneTasks(node.tasks ?? [], nodeSeen, now) };
  });
}
