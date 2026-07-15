use crate::store::Store;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tiny_http::{Header, Method, Request, Response, Server};

pub(crate) type Resp = Response<std::io::Cursor<Vec<u8>>>;

pub(crate) fn json_response(status: u16, body: String) -> Resp {
    let mut resp = Response::from_string(body).with_status_code(status);
    for (key, value) in [
        ("Content-Type", "application/json"),
        ("Access-Control-Allow-Origin", "*"),
        ("Access-Control-Allow-Methods", "GET, POST, OPTIONS"),
        ("Access-Control-Allow-Headers", "Content-Type"),
    ] {
        resp.add_header(Header::from_bytes(key.as_bytes(), value.as_bytes()).unwrap());
    }
    resp
}

fn handle(req: &mut Request, store: &Arc<Mutex<Store>>) -> Resp {
    let method = req.method().clone();
    let path = req.url().split('?').next().unwrap_or("").to_string();
    if method == Method::Options {
        return json_response(204, String::new());
    }
    let now = Instant::now();
    match (method, path.as_str()) {
        (Method::Post, "/api/events") => {
            let mut body = String::new();
            if req.as_reader().read_to_string(&mut body).is_err() {
                return json_response(400, r#"{"ok":false,"error":"unreadable body"}"#.to_string());
            }
            match serde_json::from_str::<crate::store::IncomingEvent>(&body) {
                Ok(event) => {
                    let mut s = store.lock().unwrap();
                    s.apply(event);
                    s.purge(now);
                    json_response(200, r#"{"ok":true}"#.to_string())
                }
                Err(e) => json_response(
                    400,
                    serde_json::json!({"ok": false, "error": e.to_string()}).to_string(),
                ),
            }
        }
        (Method::Get, "/api/tools") => {
            let mut s = store.lock().unwrap();
            s.purge(now);
            json_response(
                200,
                serde_json::json!({"tools": s.tools_snapshot(), "network": s.network()})
                    .to_string(),
            )
        }
        (Method::Get, "/api/tasks") => {
            let mut s = store.lock().unwrap();
            s.refresh_liveness();
            s.purge(now);
            json_response(
                200,
                serde_json::json!({"tasks": s.tasks_snapshot(now)}).to_string(),
            )
        }
        // Cursor 云用量：油猴脚本在 cursor.com 页面里用你的登录态拉到按次 token 事件，POST 到这里
        // （只监听 127.0.0.1，loopback 内、非敏感 token 计数，无需鉴权）。载荷：
        //   {"events":[{"ts":<毫秒>,"input":N,"output":N,"cacheRead":N,"cacheWrite":N}, ...]}
        // 折成 cursor 的今日/本月用量（覆盖式，见 usage::apply_cursor_events）。
        (Method::Post, "/api/cursor-usage") => {
            let mut body = String::new();
            if req.as_reader().read_to_string(&mut body).is_err() {
                return json_response(400, r#"{"ok":false,"error":"unreadable body"}"#.to_string());
            }
            #[derive(serde::Deserialize)]
            struct Payload {
                #[serde(default)]
                events: Vec<crate::usage::CursorEvent>,
            }
            match serde_json::from_str::<Payload>(&body) {
                Ok(p) => {
                    let mut s = store.lock().unwrap();
                    s.usage.apply_cursor_events(&p.events);
                    let snap = s.usage.snapshot();
                    s.usage.maybe_save();
                    json_response(200, serde_json::json!({"ok": true, "usage": snap}).to_string())
                }
                Err(e) => json_response(
                    400,
                    serde_json::json!({"ok": false, "error": e.to_string()}).to_string(),
                ),
            }
        }
        // Claude 计划额度：油猴脚本从 claude.ai 的 /api/organizations/{org}/usage 拿到会话/周的
        // 使用百分比 + 重置时刻，POST 到这里，写进 claude_code 的 quota_usage（复用 Codex 那套 use:{h5,wk}
        // 展示通道）。载荷：{"session":{"percent":70,"resetsAt":"<RFC3339>"},"weekly":{...}}
        (Method::Post, "/api/claude-usage") => {
            let mut body = String::new();
            if req.as_reader().read_to_string(&mut body).is_err() {
                return json_response(400, r#"{"ok":false,"error":"unreadable body"}"#.to_string());
            }
            #[derive(serde::Deserialize)]
            struct Win {
                #[serde(default)]
                percent: f64,
                #[serde(default, rename = "resetsAt")]
                resets_at: Option<String>,
            }
            #[derive(serde::Deserialize)]
            struct Payload {
                #[serde(default)]
                session: Option<Win>,
                #[serde(default)]
                weekly: Option<Win>,
            }
            // RFC3339 → epoch 秒（前端本地化重置时间用；解析不了给 0）
            let epoch = |w: &Option<Win>| -> (f64, i64) {
                match w {
                    Some(x) => {
                        let ts = x
                            .resets_at
                            .as_deref()
                            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                            .map(|d| d.timestamp())
                            .unwrap_or(0);
                        (x.percent, ts)
                    }
                    None => (0.0, 0),
                }
            };
            match serde_json::from_str::<Payload>(&body) {
                Ok(p) => {
                    let (h5_used, h5_reset) = epoch(&p.session);
                    let (week_used, week_reset) = epoch(&p.weekly);
                    let mut s = store.lock().unwrap();
                    s.set_quota_usage(
                        "claude_code",
                        Some(crate::store::QuotaUsage { h5_used, h5_reset, week_used, week_reset }),
                    );
                    json_response(200, r#"{"ok":true}"#.to_string())
                }
                Err(e) => json_response(
                    400,
                    serde_json::json!({"ok": false, "error": e.to_string()}).to_string(),
                ),
            }
        }
        _ => json_response(404, r#"{"ok":false,"error":"not found"}"#.to_string()),
    }
}

/// Bind the API server on the first available port from `ports`, returning the bound port
/// (None if every candidate is taken). Trying a list — instead of one fixed port that a
/// silent bind failure could kill — keeps the board from mysteriously showing "no tools"
/// when something else already holds the default port.
pub fn start(store: Arc<Mutex<Store>>, ports: &[u16]) -> Option<u16> {
    for &port in ports {
        match Server::http(("127.0.0.1", port)) {
            Ok(server) => {
                let store = store.clone();
                std::thread::spawn(move || {
                    for mut request in server.incoming_requests() {
                        let resp = handle(&mut request, &store);
                        let _ = request.respond(resp);
                    }
                });
                eprintln!("[ai-status] HTTP server on 127.0.0.1:{port}");
                return Some(port);
            }
            Err(e) => eprintln!("[ai-status] API port {port} unavailable: {e}"),
        }
    }
    eprintln!("[ai-status] API server: no free port among {ports:?}");
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_usage_endpoint_folds_into_the_ledger() {
        let store = Arc::new(Mutex::new(Store::new()));
        let port = start(store.clone(), &[7911, 7913, 7917]).expect("bind a test port");

        // 今天 12:00 的本地毫秒时间戳（和油猴脚本发来的形状一致）
        use chrono::{Datelike, Local, TimeZone};
        let n = Local::now();
        let ts = Local
            .with_ymd_and_hms(n.year(), n.month(), n.day(), 12, 0, 0)
            .single()
            .unwrap()
            .timestamp_millis();
        let body = serde_json::json!({
            "events": [
                {"ts": ts, "input": 33167, "output": 638, "cacheRead": 52992, "cacheWrite": 0},
                {"ts": ts, "input": 172850, "output": 74, "cacheRead": 6016, "cacheWrite": 0},
            ]
        })
        .to_string();

        let resp = ureq::post(&format!("http://127.0.0.1:{port}/api/cursor-usage"))
            .set("Content-Type", "application/json")
            .send_string(&body)
            .expect("POST cursor-usage");
        assert_eq!(resp.status(), 200);
        let v: serde_json::Value = serde_json::from_str(&resp.into_string().unwrap()).unwrap();
        assert_eq!(v["ok"], true);

        // 台账里 cursor 的今日用量 = 两条之和（86797 + 178940）
        let snap = store.lock().unwrap().usage.snapshot();
        let cursor = snap["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == "cursor")
            .expect("cursor 应出现在台账里");
        assert_eq!(cursor["d"], 86_797 + 178_940);
    }

    #[test]
    fn claude_usage_endpoint_sets_quota_percentages() {
        use crate::store::IncomingEvent;
        let store = Arc::new(Mutex::new(Store::new()));
        // quota_usage 只在工具存在时才会显现，先让 claude_code 上线
        store.lock().unwrap().apply(IncomingEvent {
            tool_id: "claude_code".to_string(),
            event_type: "tool_connected".to_string(),
            workspace: None, cwd: None, session_id: Some("s".to_string()), task_id: None,
            status: None, message: None, tokens: None, model: None, transcript_path: None,
            quota_reset: None, timestamp: Some("2026-07-15T10:00:00+08:00".to_string()),
        });
        let port = start(store.clone(), &[7921, 7923, 7927]).expect("bind a test port");

        let body = serde_json::json!({
            "session": {"percent": 70, "resetsAt": "2026-07-15T17:49:59.862690+00:00"},
            "weekly":  {"percent": 40, "resetsAt": "2026-07-18T16:59:59.696362+00:00"}
        })
        .to_string();
        let resp = ureq::post(&format!("http://127.0.0.1:{port}/api/claude-usage"))
            .set("Content-Type", "application/json")
            .send_string(&body)
            .expect("POST claude-usage");
        assert_eq!(resp.status(), 200);

        let tools = store.lock().unwrap().tools_snapshot();
        let cc = tools.iter().find(|t| t.tool_id == "claude_code").unwrap();
        let q = cc.quota_usage.as_ref().expect("claude_code 应有 quota_usage");
        assert_eq!(q.h5_used, 70.0);
        assert_eq!(q.week_used, 40.0);
        assert!(q.week_reset > 1_784_000_000, "重置时刻应解析成 epoch 秒");
    }
}
