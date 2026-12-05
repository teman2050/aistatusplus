//! Built-in hook/notify client (`"AIStatus+" --hook <claude|codex|cursor>-plus`).
//!
//! The AI tool invokes the app binary itself as its hook/notify command; the payload is
//! converted to a unified AgentEvent and POSTed to the local server (127.0.0.1:7811).
//! This mirrors the Python adapters (asb_hook.py / asb_notify.py / asb_cursor_hook.py) so
//! packaged builds work without Python or a repo checkout; the adapters remain for
//! development use.
//!
//! - claude: hook JSON on stdin (see claude_hooks.rs). Never writes to stdout.
//! - codex:  notification JSON as the last argv; any original notifier saved after
//!   `--chain` by codex_notify.rs is re-invoked first, so it is never swallowed.
//! - cursor: hook JSON on stdin (see cursor_hooks.rs). Gating events must be answered on
//!   stdout with a pass-through decision or Cursor blocks the user's action; all other
//!   events get no stdout at all.
//!
//! Privacy: never sends prompt content, tool_input, or code; only token counts and status.
//! Always returns quickly (2s network timeout) and must never block the calling tool.

use crate::store::{transcript_limit, Blocked};
use serde_json::{json, Value};
use std::io::Read;
use std::time::Duration;

const MSG_LIMIT: usize = 120;

/// Loopback address the running app bound, read from the port file it writes to its config
/// dir (`%APPDATA%\com.aistatusplus.app\api_port`). Falls back to the default port when the
/// file is missing (app not running / older build).
fn api_addr() -> String {
    let port = std::env::var("APPDATA")
        .ok()
        .map(|a| std::path::Path::new(&a).join("com.aistatusplus.app").join("api_port"))
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| s.trim().parse::<u16>().ok())
        .filter(|&p| p != 0)
        .unwrap_or(7811);
    format!("127.0.0.1:{port}")
}
// Skip token counting for huge transcripts to protect performance (same cap as the Python adapter).
const TRANSCRIPT_MAX_BYTES: u64 = 80 * 1024 * 1024;

// "配额" also matches Chinese-locale quota errors (bilingual detection).
const LIMIT_HINT: &[&str] = &["usage limit", "session limit", "hit your", "配额", "quota"];

/// Latest input+output+cache watermark and the actual model from the same assistant message.
fn transcript_usage(path: &str) -> Option<(u64, Option<String>)> {
    use std::io::BufRead;
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() > TRANSCRIPT_MAX_BYTES {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    // The most recent turn's total context (input + output + cache), NOT a cumulative sum:
    // cache_read re-reads the whole context every turn (~hundreds of K), so summing it across
    // a long session runs away to hundreds of millions ("473.2m") — a meaningless display.
    let mut latest: u64 = 0;
    let mut latest_model = None;
    for line in std::io::BufReader::new(file).lines() {
        let Ok(line) = line else { break };
        if !line.contains("\"usage\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let usage = &v["message"]["usage"];
        let mut sum: u64 = 0;
        for key in [
            "input_tokens",
            "output_tokens",
            "cache_creation_input_tokens",
            "cache_read_input_tokens",
        ] {
            sum += usage[key].as_u64().unwrap_or(0);
        }
        if sum > 0 {
            latest = sum;
            latest_model = v["message"]["model"]
                .as_str()
                .map(str::trim)
                .filter(|m| !m.is_empty() && *m != "<synthetic>")
                .map(str::to_string);
        }
    }
    (latest > 0).then_some((latest, latest_model))
}

fn workspace_from_cwd(cwd: &str) -> String {
    cwd.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown")
        .to_string()
}

fn truncate_chars(s: &str, limit: usize) -> String {
    s.chars().take(limit).collect()
}

/// Convert a Claude Code hook payload into a unified AgentEvent; None means "not reported".
fn build_event(data: &Value) -> Option<Value> {
    let hook = data["hook_event_name"].as_str().unwrap_or("");
    let session = data["session_id"].as_str().unwrap_or("unknown");
    let cwd = data["cwd"].as_str().unwrap_or("");
    let transcript = data["transcript_path"].as_str();
    let tool_name = data["tool_name"].as_str().unwrap_or("");

    let mut base = json!({
        "tool_id": "claude_code",
        "workspace": workspace_from_cwd(cwd),
        "session_id": session,
        "task_id": session,
    });
    if let Some(t) = transcript {
        base["transcript_path"] = json!(t);
    }
    fn merged(base: &Value, extra: Value) -> Option<Value> {
        let mut out = base.clone();
        for (k, v) in extra.as_object().unwrap() {
            out[k] = v.clone();
        }
        Some(out)
    }

    match hook {
        "SessionStart" => merged(&base, json!({"event_type": "tool_connected"})),
        // text is localized on the frontend by status; no hardcoded placeholder
        "UserPromptSubmit" => merged(&base, json!({"event_type": "task_started", "message": ""})),
        "SessionEnd" => merged(&base, json!({"event_type": "tool_disconnected"})),
        // send only the tool name (language-neutral); empty -> frontend shows "Failed"
        "PostToolUseFailure" | "StopFailure" | "PermissionDenied" => {
            merged(&base, json!({"event_type": "task_error", "message": tool_name}))
        }
        "PermissionRequest" | "Elicitation" => {
            merged(&base, json!({"event_type": "task_waiting", "message": tool_name}))
        }
        "Notification" => {
            let note = data["message"].as_str().unwrap_or("");
            let low = note.to_lowercase();
            if LIMIT_HINT.iter().any(|h| low.contains(h)) {
                // paused text is localized on the frontend; no hardcoded string here
                merged(&base, json!({"event_type": "task_update", "status": "paused", "message": ""}))
            } else {
                merged(&base, json!({"event_type": "task_waiting", "message": truncate_chars(note, MSG_LIMIT)}))
            }
        }
        // PreToolUse / PostToolUse / Stop: read the transcript for tokens and quota/throttle state
        "PreToolUse" | "PostToolUse" | "Stop" => {
            if let Some((tokens, model)) = transcript.and_then(transcript_usage) {
                base["tokens"] = json!(tokens);
                if let Some(model) = model {
                    base["model"] = json!(model);
                }
            }
            let blocked = transcript.map(transcript_limit).unwrap_or(Blocked::Clear);
            if matches!(blocked, Blocked::Quota { .. }) {
                // quota row text and countdown are localized on the frontend
                // (the server's transcript scan fills quota_reset)
                return merged(&base, json!({"event_type": "task_update", "status": "paused", "message": ""}));
            }
            if hook == "Stop" {
                // done auto-hides, no text needed
                return merged(&base, json!({"event_type": "task_done", "message": ""}));
            }
            // still running while throttled: text localized on frontend; otherwise send the tool name
            let message = if matches!(blocked, Blocked::Throttled) { "" } else { tool_name };
            merged(&base, json!({"event_type": "task_update", "status": "running", "message": message}))
        }
        _ => None,
    }
}

/// Minimal HTTP/1.1 POST over TcpStream (no extra dependencies; the server is tiny_http on localhost).
fn post_json(path: &str, value: &Value, timeout: Duration) {
    use std::io::Write;
    use std::net::{SocketAddr, TcpStream};
    let addr_str = api_addr();
    let body = value.to_string();
    let Ok(addr) = addr_str.parse::<SocketAddr>() else {
        return;
    };
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, timeout) else {
        return;
    };
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {addr_str}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    if stream.write_all(request.as_bytes()).is_err() {
        return;
    }
    let mut resp = Vec::new();
    let _ = stream.take(4096).read_to_end(&mut resp); // drain so the server sees a clean close
}

fn post_event(event: &Value) {
    post_json("/api/events", event, Duration::from_secs(2));
}

fn quota_reset_rfc3339(value: &Value) -> Option<String> {
    if let Some(value) = value.as_str().filter(|value| !value.trim().is_empty()) {
        return Some(value.to_string());
    }
    let epoch = value
        .as_i64()
        .or_else(|| value.as_u64().and_then(|value| i64::try_from(value).ok()))?;
    chrono::DateTime::<chrono::Utc>::from_timestamp(epoch, 0).map(|value| value.to_rfc3339())
}

fn quota_window(value: &Value) -> Option<Value> {
    let percent = value["used_percentage"]
        .as_f64()
        .or_else(|| value["used_percent"].as_f64())?;
    if !percent.is_finite() || !(0.0..=100.0).contains(&percent) {
        return None;
    }
    let mut window = json!({"percent": percent});
    if let Some(reset) = quota_reset_rfc3339(&value["resets_at"]) {
        window["resetsAt"] = Value::String(reset);
    }
    Some(window)
}

/// Convert Claude Code's documented status-line rate_limits fields into the existing local
/// Claude quota endpoint payload. Missing windows are omitted so an older/partial Code response
/// cannot erase the last known value for the other window.
fn build_claude_usage(data: &Value) -> Option<Value> {
    let mut out = serde_json::Map::new();
    if let Some(session) = quota_window(&data["rate_limits"]["five_hour"]) {
        out.insert("session".to_string(), session);
    }
    if let Some(weekly) = quota_window(&data["rate_limits"]["seven_day"]) {
        out.insert("weekly".to_string(), weekly);
    }
    (!out.is_empty()).then_some(Value::Object(out))
}

/// Read both Agents Window and Grok Build Terminal UI events into the existing tool record.
fn build_cursor_event(data: &Value) -> Option<Value> {
    // Cursor event -> running heartbeat; value is a fallback label when tool_name is absent.
    // Gating events are listed too: we don't register them, but a legacy or manual install may.
    const RUNNING_EVENTS: &[(&str, &str)] = &[
        ("afterFileEdit", "Edit"),
        ("beforeShellExecution", "Shell"),
        ("afterShellExecution", "Shell"),
        ("beforeReadFile", "Read"),
        ("beforeMCPExecution", "MCP"),
        ("preToolUse", "Tool"),
        ("postToolUse", "Tool"),
        ("PreToolUse", "Tool"),
        ("PostToolUse", "Tool"),
        ("pre_tool_use", "Tool"),
        ("post_tool_use", "Tool"),
    ];

    let hook = data["hook_event_name"]
        .as_str()
        .or(data["hookEventName"].as_str())?;
    let session = data["conversation_id"]
        .as_str()
        .or(data["session_id"].as_str())
        .or(data["sessionId"].as_str())
        .unwrap_or("unknown");
    let root = data["workspace_roots"][0]
        .as_str()
        .or(data["workspaceRoot"].as_str())
        .or(data["cwd"].as_str())
        .unwrap_or("");
    let workspace = if root.is_empty() {
        crate::store::display_name("cursor")
    } else {
        workspace_from_cwd(root)
    };
    let mut base = json!({
        "tool_id": "cursor",
        "workspace": workspace,
        "session_id": session,
        "task_id": session,
    });
    if let Some(t) = data["transcript_path"].as_str() {
        base["transcript_path"] = json!(t);
    }
    fn merged(base: &Value, extra: Value) -> Option<Value> {
        let mut out = base.clone();
        for (k, v) in extra.as_object().unwrap() {
            out[k] = v.clone();
        }
        Some(out)
    }

    match hook {
        // text is localized on the frontend by status; no hardcoded placeholder
        "beforeSubmitPrompt" | "UserPromptSubmit" | "user_prompt_submit" => {
            merged(&base, json!({"event_type": "task_started", "message": ""}))
        }
        // turn-level status: completed = done; interrupted/errored (non-completed) -> error.
        "stop" | "Stop" => {
            let status = data["status"].as_str();
            if status.is_some_and(|s| s != "completed") {
                merged(&base, json!({"event_type": "task_error", "message": ""}))
            } else {
                merged(&base, json!({"event_type": "task_done", "message": ""}))
            }
        }
        // Some Cursor-compatible clients and queued turns do not reliably emit stop.
        // afterAgentResponse still marks the end of the visible answer, so it is an
        // observational completion fallback rather than leaving the row for the 60m TTL.
        "afterAgentResponse" | "sessionEnd" | "SessionEnd" | "session_end" => {
            merged(&base, json!({"event_type": "task_done", "message": ""}))
        }
        "StopFailure" | "stop_failure" | "StopCancelled" | "stop_cancelled" => {
            merged(&base, json!({"event_type": "task_error", "message": ""}))
        }
        _ => {
            let fallback = RUNNING_EVENTS.iter().find(|(h, _)| *h == hook)?.1;
            let tool = data["tool_name"]
                .as_str()
                .or(data["toolName"].as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(fallback);
            merged(&base, json!({"event_type": "task_update", "status": "running", "message": tool}))
        }
    }
}

/// The stdout answer a Cursor gating event requires (pass-through: never steal the
/// decision). Non-gating events must get no stdout at all, or Cursor could misparse.
fn cursor_response(hook: &str) -> Option<&'static str> {
    match hook {
        "beforeSubmitPrompt" => Some(r#"{"continue": true}"#),
        "beforeShellExecution" | "beforeMCPExecution" => Some(r#"{"permission": "ask"}"#),
        _ => None,
    }
}

/// Convert a Codex notify payload into a unified AgentEvent; None means "not reported".
/// Mirrors adapters/codex/asb_notify.py: only approval-requested -> waiting (the rollout
/// watcher in codex.rs owns running/done/error), task_id matches its codex-<thread> rows.
fn build_codex_event(data: &Value) -> Option<Value> {
    if data["type"].as_str() != Some("approval-requested") {
        return None;
    }
    let thread = data["thread-id"]
        .as_str()
        .or(data["thread_id"].as_str())
        .unwrap_or("turn");
    let cwd = data["cwd"].as_str().unwrap_or("");
    let workspace = if cwd.is_empty() {
        "Codex".to_string()
    } else {
        workspace_from_cwd(cwd)
    };
    let task_id = format!("codex-{thread}");
    Some(json!({
        "tool_id": "codex",
        "event_type": "task_waiting",
        "workspace": workspace,
        "session_id": task_id,
        "task_id": task_id,
        "message": "", // text is localized on the frontend by status (Waiting for input)
    }))
}

/// Split the argv after `--hook codex` into (original notifier saved by codex_notify.rs,
/// notification JSON appended by Codex as the last argument).
fn codex_split(rest: &[String]) -> (&[String], Option<&str>) {
    let body = if rest.first().map(String::as_str) == Some("--chain") {
        &rest[1..]
    } else {
        rest
    };
    match body.split_last() {
        Some((payload, chain)) => (chain, Some(payload.as_str())),
        None => (&[], None),
    }
}

/// Re-invoke the user's original notifier with the notification appended, exactly as
/// Codex would have called it. Fire-and-forget: never blocks and never swallows it.
fn forward_chain(chain: &[String], payload: &str) {
    let Some((prog, args)) = chain.split_first() else {
        return;
    };
    let mut cmd = std::process::Command::new(prog);
    cmd.args(args)
        .arg(payload)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: no console flash
    }
    let _ = cmd.spawn();
}

/// Env-gated raw-payload capture: when AISP_HOOK_LOG points at a file, append the tool and the
/// raw hook payload. Off unless the env var is set — used to diagnose a tool changing its hook
/// JSON on upgrade (e.g. Cursor) without altering normal behavior.
fn hook_debug_log(tool: &str, raw: &str) {
    let Ok(path) = std::env::var("AISP_HOOK_LOG") else {
        return;
    };
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(f, "{ts} [{tool}] {}", raw.trim());
    }
}

fn run_stdin(tool: &str, build: fn(&Value) -> Option<Value>, respond: fn(&str) -> Option<&'static str>) {
    let mut input = String::new();
    if std::io::stdin().read_to_string(&mut input).is_err() {
        return;
    }
    hook_debug_log(tool, &input);
    // Cursor (>=3.9) prepends a UTF-8 BOM to the stdin JSON; serde_json won't parse past a
    // leading BOM, so strip it (and surrounding whitespace) first — this was why Cursor's
    // activity stopped being captured after its upgrade.
    let trimmed = input.trim_start_matches('\u{feff}').trim();
    let Ok(data) = serde_json::from_str::<Value>(trimmed) else {
        return;
    };
    // answer gating events first so the tool unblocks before our (2s-capped) POST
    if let Some(answer) = respond(data["hook_event_name"].as_str().unwrap_or("")) {
        use std::io::Write;
        let mut out = std::io::stdout();
        let _ = out.write_all(answer.as_bytes());
        let _ = out.flush();
    }
    if let Some(event) = build(&data) {
        post_event(&event);
    }
}

fn decode_hex(value: &str) -> Option<String> {
    if value.len() % 2 != 0 {
        return None;
    }
    let mut bytes = Vec::with_capacity(value.len() / 2);
    for pair in value.as_bytes().chunks_exact(2) {
        let pair = std::str::from_utf8(pair).ok()?;
        bytes.push(u8::from_str_radix(pair, 16).ok()?);
    }
    String::from_utf8(bytes).ok()
}

fn statusline_chain_command() -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    let index = args.iter().position(|arg| arg == "--chain-hex")?;
    args.get(index + 1).and_then(|value| decode_hex(value))
}

fn forward_statusline(command: &str, input: &str) {
    use std::io::Write;
    use std::process::{Command, Stdio};

    #[cfg(windows)]
    let mut process = {
        let mut process = Command::new("cmd");
        process.args(["/D", "/S", "/C"]).arg(command);
        use std::os::windows::process::CommandExt;
        process.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        process
    };
    #[cfg(not(windows))]
    let mut process = {
        let mut process = Command::new("/bin/sh");
        process.args(["-c", command]);
        process
    };

    process
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    let Ok(mut child) = process.spawn() else {
        return;
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(input.as_bytes());
    }
    let Ok(output) = child.wait_with_output() else {
        return;
    };
    let mut stdout = std::io::stdout();
    let _ = stdout.write_all(&output.stdout);
    let _ = stdout.flush();
}

fn run_claude_statusline() {
    let mut input = String::new();
    if std::io::stdin().read_to_string(&mut input).is_err() {
        return;
    }
    let trimmed = input.trim_start_matches('\u{feff}').trim();
    if let Ok(data) = serde_json::from_str::<Value>(trimmed) {
        if let Some(usage) = build_claude_usage(&data) {
            // This path is invoked synchronously by Claude's UI. The desktop server is local and
            // normally answers immediately; cap failure latency tightly so a stopped app cannot
            // delay the user's pre-existing status line.
            post_json(
                "/api/claude-usage",
                &usage,
                Duration::from_millis(250),
            );
        }
    }
    if let Some(command) = statusline_chain_command() {
        forward_statusline(&command, &input);
    }
}

fn run_codex() {
    let args: Vec<String> = std::env::args().collect();
    let Some(pos) = args.iter().position(|a| a == "--hook") else {
        return;
    };
    let rest = args.get(pos + 2..).unwrap_or(&[]);
    let (chain, payload) = codex_split(rest);
    let Some(payload) = payload else {
        return;
    };
    forward_chain(chain, payload);
    hook_debug_log("codex", payload);
    if let Ok(data) = serde_json::from_str::<Value>(payload) {
        if let Some(event) = build_codex_event(&data) {
            post_event(&event);
        }
    }
}

/// Entry point for `--hook <tool>`: never panics, always returns; stdout is written only
/// for Cursor gating answers.
pub fn run(tool: &str) {
    match tool {
        "claude" => run_stdin("claude", build_event, |_| None),
        "claude-status" => run_claude_statusline(),
        "cursor" => run_stdin("cursor", build_cursor_event, cursor_response),
        "codex" => run_codex(),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn payload(hook: &str) -> Value {
        json!({
            "hook_event_name": hook,
            "session_id": "s1",
            "cwd": "C:\\work\\DemoApp",
            "tool_name": "Bash",
        })
    }

    #[test]
    fn prompt_submit_starts_a_task() {
        let ev = build_event(&payload("UserPromptSubmit")).unwrap();
        assert_eq!(ev["event_type"], "task_started");
        assert_eq!(ev["workspace"], "DemoApp");
        assert_eq!(ev["task_id"], "s1");
    }

    #[test]
    fn permission_request_maps_to_waiting_with_tool_name() {
        let ev = build_event(&payload("PermissionRequest")).unwrap();
        assert_eq!(ev["event_type"], "task_waiting");
        assert_eq!(ev["message"], "Bash");
    }

    #[test]
    fn limit_notification_maps_to_paused() {
        let mut data = payload("Notification");
        data["message"] = json!("You've hit your usage limit");
        let ev = build_event(&data).unwrap();
        assert_eq!(ev["event_type"], "task_update");
        assert_eq!(ev["status"], "paused");
    }

    #[test]
    fn post_tool_use_reports_running_and_tokens() {
        let mut path = std::env::temp_dir();
        path.push(format!("asb_hookclient_tokens_{}.jsonl", std::process::id()));
        let mut f = std::fs::File::create(&path).unwrap();
        writeln!(
            f,
            r#"{{"sessionId":"s1","message":{{"model":"claude-opus-4-8","usage":{{"input_tokens":10,"output_tokens":5,"cache_read_input_tokens":85}}}}}}"#
        )
        .unwrap();
        let mut data = payload("PostToolUse");
        data["transcript_path"] = json!(path.to_string_lossy());
        let ev = build_event(&data).unwrap();
        assert_eq!(ev["event_type"], "task_update");
        assert_eq!(ev["status"], "running");
        assert_eq!(ev["message"], "Bash");
        assert_eq!(ev["tokens"], 100);
        assert_eq!(ev["model"], "claude-opus-4-8");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn synthetic_transcript_model_is_not_reported() {
        let mut path = std::env::temp_dir();
        path.push(format!("asb_hookclient_synthetic_{}.jsonl", std::process::id()));
        let mut f = std::fs::File::create(&path).unwrap();
        writeln!(
            f,
            r#"{{"message":{{"model":"<synthetic>","usage":{{"input_tokens":10}}}}}}"#
        )
        .unwrap();
        let mut data = payload("PostToolUse");
        data["transcript_path"] = json!(path.to_string_lossy());
        let ev = build_event(&data).unwrap();
        assert_eq!(ev["tokens"], 10);
        assert!(ev.get("model").is_none());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn stop_on_quota_blocked_transcript_pauses_instead_of_done() {
        let mut path = std::env::temp_dir();
        path.push(format!("asb_hookclient_quota_{}.jsonl", std::process::id()));
        let mut f = std::fs::File::create(&path).unwrap();
        writeln!(
            f,
            r#"{{"sessionId":"s1","isApiErrorMessage":true,"message":"Usage limit reached. Resets at 2:50 PM"}}"#
        )
        .unwrap();
        let mut data = payload("Stop");
        data["transcript_path"] = json!(path.to_string_lossy());
        let ev = build_event(&data).unwrap();
        assert_eq!(ev["event_type"], "task_update");
        assert_eq!(ev["status"], "paused");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn plain_stop_reports_done() {
        let ev = build_event(&payload("Stop")).unwrap();
        assert_eq!(ev["event_type"], "task_done");
    }

    #[test]
    fn unknown_hook_is_ignored() {
        assert!(build_event(&payload("SomethingElse")).is_none());
    }

    #[test]
    fn claude_statusline_maps_rate_limits_to_local_usage_payload() {
        let data = json!({
            "rate_limits": {
                "five_hour": {
                    "used_percentage": 37.5,
                    "resets_at": 1786258800
                },
                "seven_day": {
                    "used_percentage": 61,
                    "resets_at": "2026-08-15T00:00:00Z"
                }
            }
        });
        let usage = build_claude_usage(&data).unwrap();
        assert_eq!(usage["session"]["percent"], 37.5);
        let session_reset = usage["session"]["resetsAt"].as_str().unwrap();
        assert!(chrono::DateTime::parse_from_rfc3339(session_reset).is_ok());
        assert_eq!(usage["weekly"]["percent"], 61.0);
        assert_eq!(usage["weekly"]["resetsAt"], "2026-08-15T00:00:00Z");
    }

    #[test]
    fn claude_statusline_keeps_partial_windows_and_rejects_invalid_percent() {
        let partial = json!({
            "rate_limits": {
                "five_hour": {"used_percent": 42, "resets_at": 1786258800}
            }
        });
        let usage = build_claude_usage(&partial).unwrap();
        assert_eq!(usage["session"]["percent"], 42.0);
        assert!(usage.get("weekly").is_none());

        let invalid = json!({
            "rate_limits": {"five_hour": {"used_percentage": 101}}
        });
        assert!(build_claude_usage(&invalid).is_none());
        assert!(build_claude_usage(&json!({})).is_none());
    }

    #[test]
    fn statusline_chain_hex_round_trips_shell_commands() {
        let command = "jq -r '.model.display_name // \"Claude\"'";
        let encoded = command
            .as_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        assert_eq!(decode_hex(&encoded).as_deref(), Some(command));
        assert!(decode_hex("abc").is_none());
        assert!(decode_hex("zz").is_none());
    }

    // ---- cursor ----

    fn cursor_payload(hook: &str) -> Value {
        json!({
            "hook_event_name": hook,
            "conversation_id": "c1",
            "workspace_roots": ["/Users/dev/DemoApp"],
            "tool_name": "Bash",
        })
    }

    #[test]
    fn grok_build_terminal_events_keep_the_cursor_history_key() {
        let cases = [
            ("UserPromptSubmit", "user_prompt_submit", "task_started"),
            ("PreToolUse", "pre_tool_use", "task_update"),
            ("PostToolUse", "post_tool_use", "task_update"),
            ("Stop", "stop", "task_done"),
            ("StopFailure", "stop_failure", "task_error"),
            ("StopCancelled", "stop_cancelled", "task_error"),
            ("SessionEnd", "session_end", "task_done"),
        ];
        for (hook, native_hook, expected) in cases {
            let mut payload = json!({
                "hook_event_name": hook,
                "hookEventName": native_hook,
                "sessionId": "grok-session",
                "cwd": "/tmp",
                "workspaceRoot": "/work/grok-project",
                "toolName": "Read"
            });
            let event = build_cursor_event(&payload).expect(hook);
            assert_eq!(event["tool_id"], "cursor");
            assert_eq!(event["task_id"], "grok-session");
            assert_eq!(event["workspace"], "grok-project");
            assert_eq!(event["event_type"], expected);
            if expected == "task_update" {
                assert_eq!(event["message"], "Read");
            }
            payload.as_object_mut().unwrap().remove("hook_event_name");
            assert_eq!(build_cursor_event(&payload).unwrap(), event);
        }
    }

    #[test]
    fn cursor_submit_starts_a_task() {
        let ev = build_cursor_event(&cursor_payload("beforeSubmitPrompt")).unwrap();
        assert_eq!(ev["event_type"], "task_started");
        assert_eq!(ev["tool_id"], "cursor");
        assert_eq!(ev["workspace"], "DemoApp");
        assert_eq!(ev["task_id"], "c1");
    }

    #[test]
    fn cursor_stop_maps_completed_to_done_and_aborted_to_error() {
        let mut data = cursor_payload("stop");
        data["status"] = json!("completed");
        assert_eq!(build_cursor_event(&data).unwrap()["event_type"], "task_done");
        data["status"] = json!("aborted");
        assert_eq!(build_cursor_event(&data).unwrap()["event_type"], "task_error");
        // no status field at all still counts as done
        assert_eq!(
            build_cursor_event(&cursor_payload("stop")).unwrap()["event_type"],
            "task_done"
        );
    }

    #[test]
    fn cursor_agent_response_is_a_completion_fallback() {
        let ev = build_cursor_event(&cursor_payload("afterAgentResponse")).unwrap();
        assert_eq!(ev["event_type"], "task_done");
        assert_eq!(ev["task_id"], "c1");
    }

    #[test]
    fn cursor_activity_reports_running_with_tool_name() {
        let ev = build_cursor_event(&cursor_payload("afterShellExecution")).unwrap();
        assert_eq!(ev["event_type"], "task_update");
        assert_eq!(ev["status"], "running");
        assert_eq!(ev["message"], "Bash");
        // fallback label when tool_name is absent
        let mut data = cursor_payload("afterFileEdit");
        data["tool_name"] = json!("");
        assert_eq!(build_cursor_event(&data).unwrap()["message"], "Edit");
    }

    #[test]
    fn cursor_unknown_hook_is_ignored_and_workspace_falls_back() {
        assert!(build_cursor_event(&cursor_payload("somethingElse")).is_none());
        let data = json!({"hook_event_name": "sessionEnd"});
        let ev = build_cursor_event(&data).unwrap();
        assert_eq!(ev["workspace"], "Grok Build");
        assert_eq!(ev["session_id"], "unknown");
    }

    #[test]
    fn cursor_gating_events_get_pass_through_answers_only() {
        assert_eq!(cursor_response("beforeSubmitPrompt"), Some(r#"{"continue": true}"#));
        assert_eq!(cursor_response("beforeShellExecution"), Some(r#"{"permission": "ask"}"#));
        assert_eq!(cursor_response("beforeMCPExecution"), Some(r#"{"permission": "ask"}"#));
        // observational events must never get stdout output
        for hook in [
            "afterFileEdit",
            "afterShellExecution",
            "afterAgentResponse",
            "stop",
            "sessionEnd",
            "",
        ] {
            assert_eq!(cursor_response(hook), None, "{hook} must stay silent");
        }
    }

    // ---- codex ----

    #[test]
    fn codex_approval_maps_to_waiting_on_the_rollout_task_row() {
        let data = json!({
            "type": "approval-requested",
            "thread-id": "t-42",
            "cwd": "/Users/dev/DemoApp",
        });
        let ev = build_codex_event(&data).unwrap();
        assert_eq!(ev["event_type"], "task_waiting");
        assert_eq!(ev["tool_id"], "codex");
        assert_eq!(ev["task_id"], "codex-t-42");
        assert_eq!(ev["workspace"], "DemoApp");
    }

    #[test]
    fn codex_other_notifications_are_left_to_the_rollout_watcher() {
        let data = json!({"type": "agent-turn-complete", "thread-id": "t-42"});
        assert!(build_codex_event(&data).is_none());
    }

    fn strs(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn codex_split_separates_chain_and_payload() {
        // plain install: only the JSON appended by Codex
        let rest = strs(&["{\"type\":\"x\"}"]);
        let (chain, payload) = codex_split(&rest);
        assert!(chain.is_empty());
        assert_eq!(payload, Some("{\"type\":\"x\"}"));

        // chained install: original notifier + its args, then the JSON
        let rest = strs(&["--chain", "C:/OpenAI/codex-computer-use.exe", "turn-ended", "{}"]);
        let (chain, payload) = codex_split(&rest);
        assert_eq!(chain, strs(&["C:/OpenAI/codex-computer-use.exe", "turn-ended"]));
        assert_eq!(payload, Some("{}"));

        // degenerate: nothing appended
        let (chain, payload) = codex_split(&[]);
        assert!(chain.is_empty());
        assert_eq!(payload, None);
    }
}
