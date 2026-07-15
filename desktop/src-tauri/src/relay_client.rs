//! Push this machine's status to the AIStatus+ cloud relay as one "node".
//!
//! Every few seconds, if a relay URL is configured, this posts the same summary the LAN
//! device API serves (`device::build_summary`) plus this node's `id`/`name` to
//! `<relay_url>/api/node/report`. The relay aggregates all machines so devices/web read one
//! combined list. Off by default (empty `relay_url`); failures are logged, never fatal.
//!
//! Privacy: this sends status text (task titles, workspace names) to the configured relay
//! over HTTPS. Only enable with a relay you control.

use crate::config::Config;
use crate::store::Store;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const PUSH_INTERVAL: Duration = Duration::from_secs(5);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(4);
const READ_TIMEOUT: Duration = Duration::from_secs(4);

/// Build the report body: this node's identity plus the **raw** snapshot the AI-status
/// frontend consumes (tools + tasks + network), so the relay/board/device can apply the
/// exact same rendering logic (status glyphs, status-derived text, elapsed timers, quota
/// countdowns) instead of a divergent projection.
fn node_body(store: &Arc<Mutex<Store>>, id: &str, name: &str) -> serde_json::Value {
    let now = Instant::now();
    let (tools, tasks, network, usage) = {
        let mut s = store.lock().unwrap();
        s.refresh_liveness();
        s.purge(now);
        let usage = s.usage.snapshot();
        s.usage.maybe_save(); // 节流落盘：这里是天然的低频节拍点（5s 一次推送）
        (s.tools_snapshot(), s.tasks_snapshot(now), s.network(), usage)
    };
    serde_json::json!({
        "id": id,
        "name": name,
        "network": network,
        "tools": tools,
        "tasks": tasks,
        // 日/月 token 用量：{day, month, tools:[{id, d, m}]}，屏幕下半屏用它
        "usage": usage,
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

pub fn start(store: Arc<Mutex<Store>>, config: Arc<Mutex<Config>>) {
    thread::spawn(move || {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(CONNECT_TIMEOUT)
            .timeout_read(READ_TIMEOUT)
            .build();
        loop {
            let (url, token, id, name) = {
                let c = config.lock().unwrap();
                (
                    c.relay_url.clone(),
                    c.relay_token.clone(),
                    c.node_id.clone(),
                    c.node_name.clone(),
                )
            };
            if url.is_empty() {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{IncomingEvent, Store};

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
    }
}
