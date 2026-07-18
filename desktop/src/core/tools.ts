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
  { id: "codex", name: "Codex" },
  { id: "cursor", name: "Cursor" },
];

const NAMES: Record<string, string> = Object.fromEntries(
  KNOWN_TOOLS.map((t) => [t.id, t.name]),
);
const ORDER = new Map(KNOWN_TOOLS.map((tool, index) => [tool.id, index]));

/** One provider order for every surface: Claude Code -> Codex -> Cursor -> unknown tools. */
export function compareToolIds(a: string, b: string): number {
  const aOrder = ORDER.get(a) ?? KNOWN_TOOLS.length;
  const bOrder = ORDER.get(b) ?? KNOWN_TOOLS.length;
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
