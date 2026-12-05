//! Push this machine's status to the AIStatus+ cloud relay as one "node".
//!
//! Every few seconds, if a relay URL is configured, this posts the same summary the LAN
//! device API serves (`device::build_summary`) plus this node's `id`/`name` to
//! the built-in relay's `/api/node/report`. The relay aggregates all machines so devices/web read
//! one combined list. Off when the one relay token is empty; failures are logged, never fatal.
//!
//! Privacy: this sends status text (task titles, workspace names) to the configured relay
//! over HTTPS. Only enable with a relay you control.

use crate::config::Config;
use crate::store::Store;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const PUSH_INTERVAL: Duration = Duration::from_secs(5);
/// The full view reads every machine's status, so it must not lag the hardware screen (3s).
const PULL_INTERVAL: Duration = Duration::from_secs(3);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(4);
const READ_TIMEOUT: Duration = Duration::from_secs(4);

/// Latest `/api/nodes/summary` body (or the error that stopped it), refreshed by `start_pull`.
/// The frontend's full view reads this cache through a command, so a slow/broken relay can
/// never block the UI thread.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct RelaySummary {
    pub ok: bool,
    pub body: String,   // raw JSON from the relay; empty until the first successful fetch
    pub error: String,  // "" when ok; "unauthorized" / "off" / transport text otherwise
    pub fetched_at: u64, // epoch seconds of the last successful fetch; 0 = never
}

pub struct RelayCache(pub Arc<Mutex<RelaySummary>>);

/// Build the report body: this node's identity plus the **raw** snapshot the AI-status
/// frontend consumes (tools + tasks + network), so the relay/board/device can apply the
/// exact same rendering logic (status glyphs, status-derived text, elapsed timers, quota
/// countdowns) instead of a divergent projection.
pub fn node_body(store: &Arc<Mutex<Store>>, id: &str, name: &str) -> serde_json::Value {
    let now = Instant::now();
    let (tools, tasks, network, usage, quota_usage) = {
        let mut s = store.lock().unwrap();
        s.refresh_liveness();
        s.purge(now);
        let usage = s.usage.snapshot();
        s.usage.maybe_save(); // 节流落盘：maybe_save 自带间隔，get_local_node 每秒调也不会砸盘
        (
            s.tools_snapshot(),
            s.tasks_snapshot(now),
            s.network(),
            usage,
            s.quota_usage_snapshot(),
        )
    };
    serde_json::json!({
        "id": id,
        "name": name,
        "network": network,
        "tools": tools,
        "tasks": tasks,
        // 日/月 token 用量：{day, month, tools:[{id, d, m}]}，屏幕下半屏用它
        "usage": usage,
        // 配额水位 {tool_id: {h5_used,...}}：和 token 账本一样是常驻值，与「此刻这个工具开着没」无关。
        // tools[] 只有正在连着的工具，Codex 没开时它的正常/Spark 额度也不该从看板上消失。
        // 加在顶层是纯增量：固件/旧读端只认 tools[].quota_usage，看不见这个字段也不会坏。
        "quota_usage": quota_usage,
    })
}

fn push(agent: &ureq::Agent, url: &str, token: &str, body: &str) {
    let mut req = agent.post(url).set("Content-Type", "application/json");
    if !token.is_empty() {
        req = req.set("X-Token", token);
    }
    if let Err(e) = req.send_string(body) {
        eprintln!("[ai-status] relay push failed: {e}");
    }
}

fn relay_target(config: &Config) -> (String, String) {
    (config.relay_url.clone(), config.relay_token.trim().to_string())
}

pub fn start(store: Arc<Mutex<Store>>, config: Arc<Mutex<Config>>) {
    thread::spawn(move || {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(CONNECT_TIMEOUT)
            .timeout_read(READ_TIMEOUT)
            .build();
        loop {
            let (url, token, id, name) = {
                let c = config.lock().unwrap();
                let (url, token) = relay_target(&c);
                (url, token, c.node_id.clone(), c.node_name.clone())
            };
            if token.is_empty() {
                thread::sleep(PUSH_INTERVAL);
                continue;
            }
            let endpoint = format!("{}/api/node/report", url.trim_end_matches('/'));
            let body = node_body(&store, &id, &name).to_string();
            push(&agent, &endpoint, &token, &body);
            thread::sleep(PUSH_INTERVAL);
        }
    });
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Reject transport-success responses that are unusable as an aggregate. Keeping this check in
/// the desktop client prevents an empty/truncated relay body from replacing the last good cache
/// and gives the UI a stable error instead of a later JSON.parse failure.
fn validate_summary_body(body: &str) -> Result<(), String> {
    if body.trim().is_empty() {
        return Err("empty_body".to_string());
    }
    let value: serde_json::Value =
        serde_json::from_str(body).map_err(|e| format!("invalid_json:{e}"))?;
    if value.get("ok").and_then(serde_json::Value::as_bool) != Some(true) {
        return Err("ok_false_or_missing".to_string());
    }
    if !value
        .get("nodes")
        .map(serde_json::Value::is_array)
        .unwrap_or(false)
    {
        return Err("nodes_missing_or_not_array".to_string());
    }
    Ok(())
}

fn mark_pull_failure(cache: &Arc<Mutex<RelaySummary>>, error: String) {
    let mut c = cache.lock().unwrap();
    // Preserve body/fetched_at: a transient bad response must not erase the last usable snapshot.
    c.ok = false;
    c.error = error;
}

/// Poll the relay's aggregate into `cache` for the full view.
///
/// The same relay token is used for both reporting this machine and reading the aggregate.
/// Empty or whitespace-only means local-only mode and never sends a request.
pub fn start_pull(config: Arc<Mutex<Config>>, cache: Arc<Mutex<RelaySummary>>) {
    thread::spawn(move || {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(CONNECT_TIMEOUT)
            .timeout_read(READ_TIMEOUT)
            .build();
        loop {
            let (url, token) = {
                let c = config.lock().unwrap();
                relay_target(&c)
            };
            if token.is_empty() {
                // Not an error: with no relay token the full view falls back to this machine alone.
                let mut c = cache.lock().unwrap();
                *c = RelaySummary {
                    ok: false,
                    body: String::new(),
                    error: "off".to_string(),
                    fetched_at: 0,
                };
                drop(c);
                thread::sleep(PULL_INTERVAL);
                continue;
            }
            let endpoint = format!("{}/api/nodes/summary", url.trim_end_matches('/'));
            let req = agent
                .get(&endpoint)
                .set("X-Token", &token)
                .set("Accept", "application/json")
                .set("Accept-Encoding", "identity")
                .set("Connection", "close");
            match req.call() {
                Ok(resp) => match resp.into_string() {
                    Ok(body) => match validate_summary_body(&body) {
                        Ok(()) => {
                            let mut c = cache.lock().unwrap();
                            *c = RelaySummary {
                                ok: true,
                                body,
                                error: String::new(),
                                fetched_at: now_secs(),
                            };
                        }
                        Err(e) => {
                            mark_pull_failure(&cache, format!("invalid_summary:{e}"));
                        }
                    },
                    Err(e) => {
                        mark_pull_failure(&cache, format!("read_failed:{e}"));
                    }
                },
                Err(e) => {
                    // 401 means the relay token is wrong/missing — the frontend says so instead of
                    // showing a generic network error the user can't act on.
                    let error = match &e {
                        ureq::Error::Status(401, _) => "unauthorized".to_string(),
                        other => other.to_string(),
                    };
                    mark_pull_failure(&cache, error);
                }
            }
            thread::sleep(PULL_INTERVAL);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{IncomingEvent, Store};

    /// A stub relay on a real socket: asserts the X-Token header, answers the aggregate.
    /// Returns after serving `serve` requests.
    fn stub_relay(port: u16, want_token: &'static str, body: &'static str) -> std::thread::JoinHandle<()> {
        let server = tiny_http::Server::http(("127.0.0.1", port)).unwrap();
        thread::spawn(move || {
            for req in server.incoming_requests() {
                let token = req
                    .headers()
                    .iter()
                    .find(|h| h.field.equiv("X-Token"))
                    .map(|h| h.value.as_str().to_string())
                    .unwrap_or_default();
                let (code, out) = if req.url() != "/api/nodes/summary" {
                    (404, "{}".to_string())
                } else if token != want_token {
                    (401, r#"{"ok":false,"error":"unauthorized"}"#.to_string())
                } else {
                    (200, body.to_string())
                };
                let _ = req.respond(
                    tiny_http::Response::from_string(out).with_status_code(code),
                );
            }
        })
    }

    fn wait_for<F: Fn() -> bool>(cond: F) -> bool {
        for _ in 0..60 {
            if cond() {
                return true;
            }
            thread::sleep(Duration::from_millis(100));
        }
        false
    }

    fn config_with(url: &str, token: &str) -> Arc<Mutex<Config>> {
        let mut c = Config::default();
        c.relay_url = url.to_string();
        c.relay_token = token.to_string();
        Arc::new(Mutex::new(c))
    }

    #[test]
    fn relay_target_trims_the_one_token_and_treats_spaces_as_empty() {
        let c = config_with("https://unused.invalid", "   ");
        let (_, token) = relay_target(&c.lock().unwrap());
        assert!(token.is_empty());
        let c = config_with("https://unused.invalid", "  one-token  ");
        let (_, token) = relay_target(&c.lock().unwrap());
        assert_eq!(token, "one-token");
    }

    #[test]
    fn summary_validation_rejects_empty_truncated_and_wrong_shapes() {
        assert_eq!(validate_summary_body("   ").unwrap_err(), "empty_body");
        assert!(validate_summary_body(r#"{"ok":true,"nodes":["#)
            .unwrap_err()
            .starts_with("invalid_json:"));
        assert_eq!(
            validate_summary_body(r#"{"ok":false,"nodes":[]}"#).unwrap_err(),
            "ok_false_or_missing"
        );
        assert_eq!(
            validate_summary_body(r#"{"ok":true,"nodes":{}}"#).unwrap_err(),
            "nodes_missing_or_not_array"
        );
        assert!(validate_summary_body(r#"{"ok":true,"nodes":[]}"#).is_ok());
    }

    #[test]
    fn pull_failure_preserves_the_last_good_snapshot() {
        let cache = Arc::new(Mutex::new(RelaySummary {
            ok: true,
            body: r#"{"ok":true,"nodes":[]}"#.to_string(),
            error: String::new(),
            fetched_at: 123,
        }));
        mark_pull_failure(&cache, "invalid_summary:empty_body".to_string());
        let got = cache.lock().unwrap().clone();
        assert!(!got.ok);
        assert_eq!(got.body, r#"{"ok":true,"nodes":[]}"#);
        assert_eq!(got.fetched_at, 123);
        assert_eq!(got.error, "invalid_summary:empty_body");
    }

    /// The full view lives on this: pull the aggregate over real HTTP with the one relay token.
    #[test]
    fn pull_caches_the_aggregate_with_the_relay_token() {
        let body = r#"{"ok":true,"nodes":[{"id":"n1","name":"PC-A","online":true}]}"#;
        let _srv = stub_relay(17899, "read-me", body);
        let cache = Arc::new(Mutex::new(RelaySummary::default()));
        start_pull(config_with("http://127.0.0.1:17899", "read-me"), cache.clone());
        assert!(wait_for(|| cache.lock().unwrap().ok), "never fetched");
        let got = cache.lock().unwrap().clone();
        assert_eq!(got.body, body);
        assert_eq!(got.error, "");
        assert!(got.fetched_at > 0);
    }

    /// A rejected relay token is reported precisely instead of as a generic network error.
    #[test]
    fn pull_reports_a_rejected_relay_token_as_unauthorized() {
        let _srv = stub_relay(17898, "right", r#"{"ok":true,"nodes":[]}"#);
        let cache = Arc::new(Mutex::new(RelaySummary::default()));
        start_pull(config_with("http://127.0.0.1:17898", "wrong"), cache.clone());
        assert!(
            wait_for(|| cache.lock().unwrap().error == "unauthorized"),
            "got {:?}",
            cache.lock().unwrap().error
        );
        assert!(!cache.lock().unwrap().ok);
    }

    /// No relay token is not an error state; the full view just shows this machine.
    #[test]
    fn pull_marks_a_missing_relay_token_as_off() {
        let cache = Arc::new(Mutex::new(RelaySummary::default()));
        start_pull(config_with("https://unused.invalid", "   "), cache.clone());
        assert!(wait_for(|| cache.lock().unwrap().error == "off"));
        assert!(!cache.lock().unwrap().ok);
    }

    /// A trailing slash in the user's relay URL must not produce a double slash in the path.
    #[test]
    fn pull_tolerates_a_trailing_slash_in_the_url() {
        let body = r#"{"ok":true,"nodes":[]}"#;
        let _srv = stub_relay(17897, "one-token", body);
        let cache = Arc::new(Mutex::new(RelaySummary::default()));
        start_pull(config_with("http://127.0.0.1:17897/", "one-token"), cache.clone());
        assert!(wait_for(|| cache.lock().unwrap().ok), "never fetched");
        assert_eq!(cache.lock().unwrap().body, body);
    }

    fn store_with_running_task() -> Arc<Mutex<Store>> {
        let mut s = Store::new();
        s.apply(IncomingEvent {
            tool_id: "claude_code".to_string(),
            event_type: "task_started".to_string(),
            workspace: Some("aistatus".to_string()),
            cwd: None,
            session_id: None,
            task_id: Some("t1".to_string()),
            status: None,
            message: Some("editing server.rs".to_string()),
            tokens: None,
            model: None,
            transcript_path: None,
            quota_reset: None,
            timestamp: Some("2026-07-12T10:00:00+08:00".to_string()),
        });
        Arc::new(Mutex::new(s))
    }

    #[test]
    fn node_body_carries_identity_and_raw_snapshot() {
        let store = store_with_running_task();
        {
            let mut s = store.lock().unwrap();
            s.usage
                .record_model("claude_code", "t1", 100, Some("claude-opus-4-8"));
            s.usage
                .record_model("claude_code", "t1", 250, Some("claude-opus-4-8"));
            s.set_quota_usage(
                "codex",
                Some(crate::store::QuotaUsage {
                    reset_credits_total_earned: Some(7),
                    ..Default::default()
                }),
            );
        }
        let body = node_body(&store, "node-abc", "PC-A");
        assert_eq!(body["id"], "node-abc");
        assert_eq!(body["name"], "PC-A");
        // raw snapshot shape (same as the frontend consumes): tools + tasks + network
        let tools = body["tools"].as_array().unwrap();
        assert!(tools.iter().any(|t| t["tool_id"] == "claude_code"));
        let tasks = body["tasks"].as_array().unwrap();
        assert!(tasks.iter().any(|t| t["visible_status"] == "running"));
        assert!(body["network"].as_str().is_some());
        let usage_tool = body["usage"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == "claude_code")
            .unwrap();
        assert_eq!(usage_tool["d"], 150);
        assert_eq!(usage_tool["models"][0]["id"], "claude-opus-4-8");
        assert_eq!(body["quota_usage"]["codex"]["reset_credits_total_earned"], 7);
    }
}
