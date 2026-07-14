import { invoke } from "@tauri-apps/api/core";
import type { Snapshot } from "./types";
import { EMPTY_SNAPSHOT } from "./types";

// The backend binds the first free port (see server::start), so ask it which one instead of
// hardcoding — a hardcoded port that another app already holds is what made the board look empty.
let basePromise: Promise<string> | null = null;
function apiBase(): Promise<string> {
  if (!basePromise) {
    basePromise = invoke<number>("get_api_port")
      .then((p) => `http://127.0.0.1:${p || 7811}`)
      .catch(() => "http://127.0.0.1:7811");
  }
  return basePromise;
}

export async function fetchSnapshot(): Promise<Snapshot> {
  try {
    const BASE = await apiBase();
    const [toolsRes, tasksRes] = await Promise.all([
      fetch(`${BASE}/api/tools`),
      fetch(`${BASE}/api/tasks`),
    ]);
    const toolsBody = await toolsRes.json();
    const tasks = (await tasksRes.json()).tasks ?? [];
    return {
      tools: toolsBody.tools ?? [],
      tasks,
      network: toolsBody.network ?? "ok",
    };
  } catch {
    return EMPTY_SNAPSHOT; // show an empty board when the service isn't ready
  }
}
