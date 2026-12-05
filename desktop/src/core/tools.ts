/**
 * The AI tools this app knows by name.
 *
 * Needed wherever a tool must be named or listed while it ISN'T running: the full view's quota
 * and token blocks show resident values (a weekly percentage, a month's tokens), which exist
 * whether or not the tool is open right now — and a live snapshot only names connected tools.
 */
export interface KnownTool {
  id: string;
  name: string;
}

export const KNOWN_TOOLS: KnownTool[] = [
  { id: "claude_code", name: "Claude Code" },
  { id: "codex", name: "ChatGPT" },
  { id: "cursor", name: "Grok Build" },
];

/** Usage-only Claude Desktop surfaces. They share a plan quota and never belong in quota/tasks. */
export const USAGE_ONLY_TOOLS: KnownTool[] = [
  { id: "claude_design", name: "Claude Design" },
  { id: "claude_chat", name: "Claude Chat" },
];

const ORDERED_TOOLS: KnownTool[] = [
  KNOWN_TOOLS[0],
  ...USAGE_ONLY_TOOLS,
  ...KNOWN_TOOLS.slice(1),
];

const NAMES: Record<string, string> = Object.fromEntries(
  ORDERED_TOOLS.map((t) => [t.id, t.name]),
);
const ORDER = new Map(ORDERED_TOOLS.map((tool, index) => [tool.id, index]));

/** Claude Code -> Claude Design -> Claude Chat -> ChatGPT -> Grok Build -> unknown tools. */
export function compareToolIds(a: string, b: string): number {
  const aOrder = ORDER.get(a) ?? ORDERED_TOOLS.length;
  const bOrder = ORDER.get(b) ?? ORDERED_TOOLS.length;
  return aOrder - bOrder || a.localeCompare(b);
}

/** Display name for a tool id; falls back to the id so an unknown tool still shows something. */
export function toolName(id: string, fallback?: string): string {
  return NAMES[id] ?? fallback ?? id;
}

/** Is this tool switched on in settings? Unknown tools default to on, matching the other views. */
export function toolEnabled(enabled: Record<string, boolean>, id: string): boolean {
  return enabled[id] ?? true;
}

/**
 * The tool ids the full view's resident blocks should list: every known tool the user hasn't
 * switched off, plus anything else actually seen in the data (another machine may run a tool
 * this build doesn't know about). Known tools keep their listed order; extras follow.
 */
export function residentToolIds(
  enabled: Record<string, boolean>,
  seen: Iterable<string>,
): string[] {
  const out = KNOWN_TOOLS.filter((t) => toolEnabled(enabled, t.id)).map((t) => t.id);
  for (const id of seen) {
    if (id && !out.includes(id) && toolEnabled(enabled, id)) out.push(id);
  }
  return out;
}

/** Usage rows include the two equivalent-token surfaces, without adding them to quota/settings. */
export function residentUsageToolIds(
  enabled: Record<string, boolean>,
  seen: Iterable<string>,
): string[] {
  const out = ORDERED_TOOLS.filter(
    (tool) =>
      USAGE_ONLY_TOOLS.some((usageTool) => usageTool.id === tool.id) ||
      toolEnabled(enabled, tool.id),
  ).map((tool) => tool.id);
  for (const id of seen) {
    if (id && !out.includes(id) && toolEnabled(enabled, id)) out.push(id);
  }
  return out;
}

export function isEquivalentUsageTool(id: string): boolean {
  return USAGE_ONLY_TOOLS.some((tool) => tool.id === id);
}
