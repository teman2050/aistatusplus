# AIStatus+ Desktop

**An always-on-top desktop widget + menu-bar app that shows, at a glance, the live status of your AI coding tools — Claude Code, Codex, Grok Build.**

See which tools are working, waiting for you, failing, or running out of quota. The desktop works with one computer out of the box. An optional relay connects multiple computers, the web board, and ESP32 displays.

[Installation, screenshots, and companion components](../README.md)

## Why I built it

Running several AI coding sessions at once, I kept getting distracted wondering "how much quota is left, am I about to get rate-limited?" and switching windows to find out what each tool was doing. AIStatus+ puts those tasks and quotas into one small window.

The local usage ledger shows how many tokens each tool used today and this month.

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

For cloud aggregation, use the desktop and relay setup instructions. [PHP relay](../relay/php/README.md)

## Install

Build an installer from the desktop source. The main README lists the prerequisites, Windows NSIS and macOS DMG commands, and output paths. [Installation and startup](../README.md#安装与启动)

## Connecting your AI tools

Local adapters send status and usage to the desktop's loopback API. It starts with `127.0.0.1:7811` and selects a fallback port if needed.

- **Claude Code** — when auto-connect is enabled, the app registers `--hook claude-plus` in `settings.json` in the directory set by `CLAUDE_CONFIG_DIR`, which defaults to `~/.claude`. Turning the setting off removes AIStatus+'s own entries. Recent local transcripts can also reveal active sessions and quota blocks.
- **ChatGPT / Codex** — the app reads local Codex turn logs. With auto-connect enabled it adds `--hook codex-plus` to the Codex notifier, chains an existing notifier, and restores it when the setting is turned off. The browser adapter adds account-level usage, and a signed-in local Codex can provide available reset cards.
- **Grok Build** — Agents Window and Terminal UI use the Grok-compatible hooks in `~/.cursor/hooks.json` (`--hook cursor-plus`). The "Auto-connect Grok Build" toggle controls those entries. AIStatus+ reads the billing snapshots from the Terminal UI's `~/.grok/logs/unified.jsonl` after Grok has fetched usage. The same row keeps existing Cursor history and accepts legacy monthly usage from the Cursor browser script.

The detection specification describes how task events are reported and displayed. [Detection spec](docs/detection-spec.md)

## Privacy

- With the relay token empty, the board uses this computer's data. Settings, token history and recent quota snapshots are stored locally.
- A configured relay receives machine names, status summaries, token usage and quota snapshots over HTTPS. Browser sessions stay in the browser when the optional usage scripts sync.

## Build from source

Run these commands in `desktop/`.

```sh
npm ci
npm run tauri -- dev
npm run tauri -- build
```

The desktop uses Tauri 2, React, TypeScript and Rust.

## License

[MIT](LICENSE)
