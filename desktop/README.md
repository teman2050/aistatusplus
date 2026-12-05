# AI STATUS

**An always-on-top desktop widget + menu-bar app that shows, at a glance, the live status of your AI coding tools — Claude Code, Codex, Grok Build.**

See instantly which tool is working, which is waiting for you, which errored, and which hit its quota — no more juggling terminals and windows. Runs fully **local: no network, nothing leaves your machine.**

![Windows English widget](docs/screenshots/windows-english-widget.png)

## Why I built it

Running several AI coding sessions at once, I kept getting distracted wondering "how much quota is left, am I about to get rate-limited?" — and constantly switching windows to guess what each tool was doing. AI STATUS is my way to stop worrying about that: it collects the run status and quota of Claude Code / Codex / Grok Build into one small window, so a quick glance tells me everything and I can keep my focus on the actual work.

Down the road I also want it to **track token usage** — partly to know where my tokens go, partly to keep an eye on these AI tools so they can't quietly "black-box" my tokens.

## Features

Current plan prices, shared quotas, capture semantics, and verification limits are documented in the [provider audit](../docs/provider-plans-and-limits.md). The ChatGPT row monitors Work/Codex usage.

- **Grouped by tool** — Claude Code, Codex, and Grok Build each get a row with a brand-colored accent bar.
- **Per-task status** — spinning green = running, yellow `?` = waiting for you, red `×` = error, green check = just finished (auto-hides after a few seconds). Multiple tasks per tool are shown separately.
- **Quota exhausted** — when the whole account hits its limit, that tool's tasks collapse into a single red clock with the countdown and reset time.
- **Claude Code quota fallback** — scans recent local Claude Code transcripts for `Usage limit reached` signals, so the 5h/session quota can still show even if the AI STATUS hook is not installed.
- **Network hint** — a tool's flaky/offline network is flagged separately.
- **Tokens + timer** — each task shows tokens used and elapsed time; long text auto-scrolls.
- **Latest Codex support** — reads current Codex rollout JSONL logs, accepts both `session_id` and `id`, and recognizes newer activity events such as `agent_message`, `mcp_tool_call_end`, and `web_search_end`.
- **Three views** — click the **AIStatus+** title (or double-click the widget) to cycle:
  - **Normal** — this machine's tools and tasks.
  - **Compact** — one row per tool (name + status ring).
  - **Full** — every computer's AI activity, one unified quota block, and token usage — the same board as the 4" hardware screen. The app uses the built-in relay address and one token for both reporting and reading; with no token, the full view shows this machine only.
- **Menu-bar panel** — click the menu-bar icon for status + settings (dark/light theme, language, opacity, launch at login, menu-bar progress rings, …).
- **Drag anywhere** — grab any spot to reposition; never blocks the center of the screen.
- **Bilingual UI** — English / Chinese.

When upgrading the relay integration, deploy `relay/php/index.php` first, then install the new desktop build. Older relays do not accept one token for both directions.

## Screenshots

| Windows English | Widget | Compact | Settings panel |
| :---: | :---: | :---: | :---: |
| ![Windows English widget](docs/screenshots/windows-english-widget.png) | ![Widget](docs/screenshots/floating-widget.png) | ![Compact](docs/screenshots/floating-compact.png) | ![Settings](docs/screenshots/settings-panel.png) |

## Install

### macOS (Apple Silicon)

1. Download `AI STATUS_x.y.z_aarch64.dmg` from [Releases](../../releases).
2. Open the dmg and drag **AI STATUS** into Applications.
3. The app is unsigned, so on first launch macOS may say "damaged / unidentified developer". Clear the quarantine flag once, then open normally:

   ```bash
   xattr -cr "/Applications/AI STATUS.app"
   ```

### Windows (x64)

Windows installers (`.msi` / `-setup.exe`) are built on demand by GitHub Actions on a Windows runner: go to **Actions → release → Run workflow**; artifacts are published to Releases. Unsigned — if SmartScreen warns, click "More info → Run anyway".

> macOS can't build Windows packages locally, so they go through CI (see [.github/workflows/release.yml](.github/workflows/release.yml)). Getting rid of the first-open security prompts entirely requires Apple / Windows code-signing certificates.

## Connecting your AI tools

Tool status is reported by **local adapters** (hook / notify scripts) to `127.0.0.1:7799` (a localhost-only port). Adapters send only "tool name / project name / session id / status summary / token count" — **never your prompts, code, full logs, API keys, or environment variables.**

- **Claude Code** — connected automatically: on startup the app registers itself as the hook command in the configured Claude directory: `%CLAUDE_CONFIG_DIR%\settings.json` on Windows or `$CLAUDE_CONFIG_DIR/settings.json` on macOS/Linux. When the variable is unset, every platform falls back to `~/.claude/settings.json` (the binary doubles as the hook client via `--hook claude`, so no Python is needed). It only ever adds/updates/removes its own entries — hooks from other tools are left untouched — and the panel's "Auto-connect Claude Code" toggle removes them again. For development, `adapters/claude-code/asb_hook.py` can still be registered manually. Without any hook, AI STATUS scans recent local transcripts from the same Claude config directory to detect activity and usage-limit/quota blocks.
- **Codex** — connected automatically: the app points `notify` in `~/.codex/config.toml` at itself (`--hook codex`). Codex has a single notify slot, so an existing notifier is preserved by chaining — its command is kept after `--chain` and re-invoked on every notification — and restored exactly when the panel's "Auto-connect Codex" toggle is turned off. Turn logs are polled automatically either way, including the newer `payload.id` session field and activity events emitted after recent Codex updates. For development, `adapters/codex/asb_notify_chain.sh` can still be wired manually.
- **Grok Build** — Agents Window and Terminal UI use the Grok-compatible hooks in `~/.cursor/hooks.json` (`--hook cursor-plus`). The "Auto-connect Grok Build" toggle controls those entries. AIStatus+ reads the billing snapshots from the Terminal UI's `~/.grok/logs/unified.jsonl` after Grok has fetched usage. The same row keeps existing Cursor history and accepts legacy monthly usage from the Cursor browser script.

Without hooks configured, the app also falls back to process detection (pgrep) to show whether a tool is running. To add a new tool, see [docs/detection-spec.md](docs/detection-spec.md).

## Privacy

- **Fully local**: listens only on `127.0.0.1:7799`; no network, no uploads, no telemetry.
- **Never collected**: prompt content, code content, full logs, API keys, environment variables.
- Status summaries live only in local memory and are cleared on exit.

## Roadmap

- **Standalone (current, targeting 1.0)** — aggregate the run status and quota of your AI tools on one machine.
- **2.0 hardware support** — drive a physical device to display status.
- **3.0 token insight** — track token usage per tool; using the cumulative usage at the last limit hit as a self-calibrating baseline, estimate how far / how long until the next 5h / weekly limit and warn ahead of time; aggregate across devices to compare, and keep AI tools from "black-boxing" tokens.

## Build from source

```bash
npm install
npm run tauri dev      # dev (hot reload)
npm run tauri build    # build an installer for the current platform
```

Stack: Tauri 2 + React + TypeScript (frontend) + Rust (a local HTTP service with zero network dependency).

## License

[MIT](LICENSE)
