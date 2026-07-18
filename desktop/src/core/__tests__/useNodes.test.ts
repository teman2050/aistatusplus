import { describe, expect, it } from "vitest";
import { mergeLocalAndRelay, parseNodes } from "../useNodes";
import type { NodeSnapshot } from "../types";

function node(over: Partial<NodeSnapshot>): NodeSnapshot {
  return { id: "x", name: "x", online: true, network: "ok", tools: [], tasks: [], ...over };
}

/**
 * parseNodes rebuilds each node field by field, so any field it forgets is silently dropped —
 * no type error, no crash, just data missing on screen. These tests pin the fields that matter.
 */
const RELAY_BODY = JSON.stringify({
  ok: true,
  v: 2,
  nodes: [
    {
      id: "n-win",
      name: "Win home",
      online: true,
      network: "ok",
      tools: [{ tool_id: "claude_code", tool_name: "Claude Code", status: "connected", updated_at: "" }],
      tasks: [],
      usage: { tools: [{ id: "claude_code", d: 1, m: 2 }] },
      quota_usage: {
        codex: { h5_used: 0, h5_reset: 0, week_used: 73, week_reset: 1784228999 },
        cursor: { h5_used: 0, h5_reset: 0, week_used: 0, week_reset: 0, month_used: 43, month_reset: 1785261021 },
      },
    },
  ],
});

describe("parseNodes", () => {
  it("carries the resident quota through from the relay", () => {
    // Dropping this field silently costs every other machine its quota — closed tools would
    // read "no data yet" forever, the exact symptom the resident map exists to prevent.
    const nodes = parseNodes(RELAY_BODY)!;
    expect(nodes[0].quota_usage?.codex.week_used).toBe(73);
    expect(nodes[0].quota_usage?.cursor.month_used).toBe(43);
  });

  it("carries identity, tools, tasks and usage", () => {
    const n = parseNodes(RELAY_BODY)![0];
    expect(n).toMatchObject({ id: "n-win", name: "Win home", online: true, network: "ok" });
    expect(n.tools[0].tool_id).toBe("claude_code");
    expect(n.usage?.tools?.[0].m).toBe(2);
  });

  it("tolerates a node from an older build with no resident quota", () => {
    const body = JSON.stringify({ ok: true, nodes: [{ id: "old", name: "Old", online: true }] });
    const n = parseNodes(body)![0];
    expect(n.quota_usage).toBeNull();
    expect(n.tools).toEqual([]);
    expect(n.tasks).toEqual([]);
  });

  it("rejects a body that isn't a usable aggregate", () => {
    expect(parseNodes("not json")).toBeNull();
    expect(parseNodes(JSON.stringify({ ok: false, error: "unauthorized" }))).toBeNull();
    expect(parseNodes(JSON.stringify({ ok: true }))).toBeNull();
  });
});

describe("mergeLocalAndRelay", () => {
  it("keeps this machine live even when the relay only knows an offline peer", () => {
    // The blank-board bug: relay is reachable but only has a stale offline peer; this machine's
    // own report hasn't landed yet. It must still appear (from the local read), not vanish.
    const local = node({ id: "win", name: "Win home", online: true });
    const relay = [node({ id: "mac", name: "iMac Office", online: false })];
    const out = mergeLocalAndRelay(local, relay);
    expect(out.map((n) => n.id)).toEqual(["mac", "win"]); // sorted by name; both present
    expect(out.find((n) => n.id === "win")?.online).toBe(true);
  });

  it("prefers the live local copy over the relay's stale echo of the same machine", () => {
    const local = node({ id: "win", name: "Win home", online: true, tasks: [{ task_id: "t" } as never] });
    const relay = [
      node({ id: "win", name: "Win home", online: false, tasks: [] }), // relay's stale copy of us
      node({ id: "mac", name: "iMac Office", online: true }),
    ];
    const out = mergeLocalAndRelay(local, relay);
    expect(out).toHaveLength(2); // the relay's duplicate of us is dropped
    const win = out.find((n) => n.id === "win")!;
    expect(win.online).toBe(true); // the live local copy won
    expect(win.tasks).toHaveLength(1);
  });

  it("passes relay nodes through untouched when there is no local node", () => {
    const relay = [node({ id: "b", name: "B" }), node({ id: "a", name: "A" })];
    expect(mergeLocalAndRelay(null, relay).map((n) => n.name)).toEqual(["A", "B"]);
  });

  it("drops a stale relay id when the same local machine name is reused", () => {
    const local = node({ id: "new-id", name: "win home", online: true });
    const relay = [
      node({ id: "old-id", name: "Win Home", online: false }),
      node({ id: "mac", name: "iMac Office", online: true }),
    ];
    const out = mergeLocalAndRelay(local, relay);
    expect(out.map((n) => n.id).sort()).toEqual(["mac", "new-id"]);
  });
});
