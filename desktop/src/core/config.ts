import { useEffect, useRef, useState } from "react";
import type { LangSetting } from "./i18n";
import { setLang } from "./i18n";

/**
 * The floating widget's three views:
 *   normal  — this machine's tools and tasks (the default)
 *   compact — one row per tool, no title
 *   full    — every computer's activity + unified quota + token usage (the hardware screen's board)
 * Clicking the AIStatus+ title cycles them in this order.
 */
export type ViewMode = "normal" | "compact" | "full";
export type FloatingSurface = "classic" | "hud";

export const VIEW_MODES: ViewMode[] = ["normal", "compact", "full"];

export function nextViewMode(mode: ViewMode): ViewMode {
  const i = VIEW_MODES.indexOf(mode);
  return VIEW_MODES[(i + 1) % VIEW_MODES.length];
}

export interface AppConfig {
  theme: "dark" | "light";
  floating_visible: boolean;
  floating_surface: FloatingSurface; // which floating desktop UI is active
  opacity: number; // 0.6 ~ 1.0, applies to the floating widget only
  always_on_top: boolean;
  tools_enabled: Record<string, boolean>;
  network_probe: boolean;
  launch_at_login: boolean;
  menubar_progress: boolean;
  compact: boolean; // legacy mirror of view_mode === "compact"; the backend keeps it in sync
  view_mode: ViewMode; // floating widget view
  language: LangSetting;
  claude_hooks: boolean; // auto-manage Claude Code hook entries (built-in hook client)
  codex_notify: boolean; // auto-manage the Codex notify entry (chains any original notifier)
  cursor_hooks: boolean; // auto-manage Cursor hook entries (built-in hook client)
  device_api: boolean; // LAN device API for hardware displays (ESP32 etc.)
  device_api_port: number;
  device_api_token: string; // optional; empty = no auth
  relay_token: string; // one relay token for both reporting and reading the aggregate
  node_id: string; // stable per-machine id (backend-generated; not shown in UI)
  node_name: string; // friendly name for this machine in the aggregate
}

export const DEFAULT_CONFIG: AppConfig = {
  theme: "dark",
  floating_visible: true,
  floating_surface: "classic",
  opacity: 0.95,
  always_on_top: true,
  tools_enabled: { claude_code: true, codex: true, cursor: true },
  network_probe: true,
  launch_at_login: false,
  menubar_progress: false,
  compact: false,
  view_mode: "normal",
  language: "auto",
  claude_hooks: true,
  codex_notify: true,
  cursor_hooks: true,
  device_api: false,
  device_api_port: 7788,
  device_api_token: "",
  relay_token: "",
  node_id: "",
  node_name: "",
};

// Guarded so this module is importable outside a browser (unit tests run on plain node).
export const IN_TAURI = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

/** Apply theme and opacity to the current window's root element (shared by both surfaces). */
export function applyTheme(config: AppConfig) {
  const root = document.documentElement;
  root.setAttribute("data-theme", config.theme);
  root.style.setProperty("--op", String(config.opacity));
  setLang(config.language);
}

/**
 * Keep user changes made during startup, but layer them on top of the persisted config.
 * In particular, an unrelated early click must not replace a saved relay token with the
 * empty value from DEFAULT_CONFIG.
 */
export function mergePersistedConfig(
  persisted: AppConfig,
  pendingPatch: Partial<AppConfig>,
): AppConfig {
  return { ...persisted, ...pendingPatch };
}

/**
 * Read the config and subscribe to changes. Returns [config, update].
 * update applies locally right away + persists via a Tauri command; the other window syncs via an event.
 */
export function useConfig(): [AppConfig, (patch: Partial<AppConfig>) => void] {
  const [config, setConfig] = useState<AppConfig>(DEFAULT_CONFIG);
  const configRef = useRef<AppConfig>(DEFAULT_CONFIG);
  const hydratedRef = useRef(!IN_TAURI);
  const pendingPatchRef = useRef<Partial<AppConfig>>({});
  const saveTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);

  useEffect(() => {
    if (!IN_TAURI) {
      applyTheme(DEFAULT_CONFIG);
      return;
    }
    let unlisten: (() => void) | undefined;
    (async () => {
      const { invoke } = await import("@tauri-apps/api/core");
      const { listen } = await import("@tauri-apps/api/event");
      try {
        const persisted = await invoke<AppConfig>("get_config");
        const pendingPatch = pendingPatchRef.current;
        pendingPatchRef.current = {};
        const next = mergePersistedConfig(persisted, pendingPatch);
        hydratedRef.current = true;
        configRef.current = next;
        setConfig(next);
        applyTheme(next);
        if (Object.keys(pendingPatch).length > 0) {
          await invoke("set_config", { config: next });
        }
      } catch {
        applyTheme(DEFAULT_CONFIG);
      }
      unlisten = await listen<AppConfig>("config-changed", (e) => {
        hydratedRef.current = true;
        configRef.current = e.payload;
        setConfig(e.payload);
        applyTheme(e.payload);
      });
    })();
    return () => {
      clearTimeout(saveTimer.current);
      unlisten?.();
    };
  }, []);

  const update = (patch: Partial<AppConfig>) => {
    const next = { ...configRef.current, ...patch };
    configRef.current = next;
    setConfig(next); // update locally immediately
    applyTheme(next); // theme/opacity take effect instantly (pure CSS)
    if (!IN_TAURI) return;
    if (!hydratedRef.current) {
      pendingPatchRef.current = { ...pendingPatchRef.current, ...patch };
      return;
    }
    // debounce persistence: while dragging the slider, write to disk only once it settles
    clearTimeout(saveTimer.current);
    saveTimer.current = setTimeout(() => {
      import("@tauri-apps/api/core").then(({ invoke }) => {
        void invoke("set_config", { config: next });
      });
    }, 160);
  };

  return [config, update];
}
