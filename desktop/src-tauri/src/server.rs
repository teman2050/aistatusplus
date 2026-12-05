use crate::store::Store;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tiny_http::{Header, Method, Request, Response, Server};

pub(crate) type Resp = Response<std::io::Cursor<Vec<u8>>>;

#[derive(Default, serde::Deserialize)]
struct AdditionalLimitsPayload {
    #[serde(default, rename = "additionalLimits")]
    limits: Option<Vec<crate::store::AdditionalQuotaLimit>>,
}

impl AdditionalLimitsPayload {
    fn valid(&self) -> bool {
        self.limits.as_ref().is_none_or(|limits| {
            let mut ids = std::collections::HashSet::new();
            limits.len() <= 32 && limits.iter().all(|l| {
                !l.id.is_empty() && l.id.len() <= 64
                    && l.id.bytes().all(|c| c.is_ascii_alphanumeric() || b"_:-".contains(&c))
                    && ids.insert(&l.id) && !l.label.trim().is_empty() && l.label.len() <= 64
                    && !l.label.chars().any(char::is_control)
                    && (0.0..=100.0).contains(&l.used) && (0..=253402300799).contains(&l.reset)
            })
        })
    }

    fn apply(self, quota: &mut crate::store::QuotaUsage) {
        if let Some(limits) = self.limits {
            quota.additional_limits = limits;
            quota.limits_updated_at = chrono::Utc::now().timestamp();
        }
    }
}

#[cfg(test)]
mod additional_limit_tests {
    use super::*;

    #[test]
    fn provider_limits_roundtrip_and_invalid_updates_leave_snapshot_untouched() {
        let store = Arc::new(Mutex::new(Store::new()));
        let port = start(store.clone(), &[7981, 7983, 7985]).unwrap();
        for (route, id) in [("claude-usage", "claude_code"), ("chatgpt-usage", "codex"), ("cursor-usage", "cursor")] {
            let url = format!("http://127.0.0.1:{port}/api/{route}");
            let valid = serde_json::json!({"additionalLimits":[{"id":"pool_week","label":"Pool 7d","used":12.5,"reset":0}]});
            ureq::post(&url).send_string(&valid.to_string()).unwrap();
            let before = store.lock().unwrap().quota_usage_for(id).unwrap();
            assert_eq!(before.additional_limits[0].used, 12.5);
            assert!(before.limits_updated_at > 0);
            for limits in [
                serde_json::json!([{"id":"pool_week","label":"Pool","used":101,"reset":0}]),
                serde_json::json!([{"id":"pool_week","label":"Pool","used":null,"reset":0}]),
                serde_json::json!([valid["additionalLimits"][0], valid["additionalLimits"][0]]),
            ] {
                let response = ureq::post(&url).send_string(&serde_json::json!({"additionalLimits":limits}).to_string());
                assert!(matches!(response, Err(ureq::Error::Status(400, _))));
                assert_eq!(store.lock().unwrap().quota_usage_for(id).unwrap(), before);
            }
            let body = ureq::get(&format!("http://127.0.0.1:{port}/api/tools")).call().unwrap().into_string().unwrap();
            let json: serde_json::Value = serde_json::from_str(&body).unwrap();
            assert_eq!(json["quota_usage"][id]["additional_limits"][0]["used"], 12.5);
        }
    }
}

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

/// Claude Code status lines report the quota snapshot from that terminal's last API response.
/// With multiple/idle terminals, an older percentage can therefore arrive after a newer one.
/// Usage is monotonic inside one provider window, so keep the high-water mark for the same reset
/// and reject reports from an older reset. A later reset identifies a genuinely new window and
/// is the only case where the percentage may move backwards.
fn merge_claude_window(
    current_used: f64,
    current_reset: i64,
    incoming_used: f64,
    incoming_reset: i64,
) -> (f64, i64) {
    if current_reset <= 0 {
        return (incoming_used, incoming_reset);
    }
    if incoming_reset <= 0 || incoming_reset == current_reset {
        return (current_used.max(incoming_used), current_reset);
    }
    if incoming_reset < current_reset {
        return (current_used, current_reset);
    }
    (incoming_used, incoming_reset)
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
                serde_json::json!({"tools": s.tools_snapshot(), "network": s.network(), "quota_usage": s.quota_usage_snapshot()})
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
            // 月配额（Cursor 是按月计费，额度窗口就是计费周期）：油猴脚本从
            // cursor.com/api/dashboard/get-current-period-usage 读 planUsage.totalPercentUsed
            // （网页 Spending 页那个 Total %）+ billingCycleEnd。老版本脚本不带 quota，
            // 那时必须【原样保留】已存的读数 —— 不能把它清成 0。
            #[derive(serde::Deserialize)]
            struct CursorQuota {
                percent: f64,
                #[serde(default, rename = "resetsAtMs")]
                resets_at_ms: i64,
                // Tokens burned in the current billing cycle, summed by the userscript (it alone
                // sees events back to the cycle start). Absent from older scripts -> window token
                // stays unknown ("—") rather than a wrong number. This is the cursor month window's
                // per-window token; the day/month ledger below is a separate (calendar) count.
                #[serde(default, rename = "cycleTokens")]
                cycle_tokens: Option<u64>,
            }
            #[derive(serde::Deserialize)]
            struct Payload {
                #[serde(flatten)]
                extra: AdditionalLimitsPayload,
                #[serde(default)]
                events: Option<Vec<crate::usage::CursorEvent>>,
                #[serde(default)]
                quota: Option<CursorQuota>,
            }
            match serde_json::from_str::<Payload>(&body) {
                Ok(p) => {
                    if !p.extra.valid() || p.quota.as_ref().is_some_and(|q| !(0.0..=100.0).contains(&q.percent)) {
                        return json_response(400, r#"{"ok":false,"error":"invalid percent"}"#.to_string());
                    }
                    let mut s = store.lock().unwrap();
                    let has_limits = p.extra.limits.is_some();
                    let mut updated = s.quota_usage_for("cursor").unwrap_or_default();
                    p.extra.apply(&mut updated);
                    if let Some(q) = &p.quota {
                        updated.month_used = q.percent;
                        updated.month_reset = if q.resets_at_ms > 0 { q.resets_at_ms / 1000 } else { 0 };
                        s.set_quota_usage(
                            "cursor",
                            Some(updated),
                        );
                        // Overwrite the month window's per-window token with the userscript's
                        // cycle sum (authoritative snapshot). Must run after set_quota_usage, which
                        // just created/updated the cursor window that this attaches the count to.
                        if let Some(ct) = q.cycle_tokens {
                            s.set_window_tokens("cursor", ct);
                        }
                    } else if has_limits {
                        s.set_quota_usage("cursor", Some(updated));
                    }
                    // 字段缺席 = 网页事件请求本轮失败，保留旧 token；Some([]) = 网页成功确认
                    // 当前周期没有事件，才允许权威清零。两者不能用 serde default 混在一起。
                    if let Some(events) = &p.events {
                        s.usage.apply_cursor_events(events);
                    }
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
                percent: f64,
                #[serde(default, rename = "resetsAt")]
                resets_at: Option<String>,
            }
            #[derive(serde::Deserialize)]
            struct Payload {
                #[serde(flatten)]
                extra: AdditionalLimitsPayload,
                #[serde(default)]
                session: Option<Win>,
                #[serde(default)]
                weekly: Option<Win>,
                #[serde(
                    default,
                    rename = "promotionalCredit",
                    alias = "currentBalance"
                )]
                promotional_credit: Option<String>,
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
                    if p.session.is_none()
                        && p.weekly.is_none()
                        && p.promotional_credit.is_none()
                        && p.extra.limits.is_none()
                    {
                        return json_response(
                            400,
                            r#"{"ok":false,"error":"no Claude usage data"}"#.to_string(),
                        );
                    }
                    if !p.extra.valid() || p
                        .session
                        .iter()
                        .chain(p.weekly.iter())
                        .any(|window| !(0.0..=100.0).contains(&window.percent))
                    {
                        return json_response(
                            400,
                            r#"{"ok":false,"error":"invalid percent"}"#.to_string(),
                        );
                    }
                    let mut s = store.lock().unwrap();
                    // 只覆盖【这次真的报了】的窗口，其余原样保留。
                    // claude.ai 的 usage 响应不是每次都带 weekly（limits[] 里就没有 weekly 组），
                    // 而这里以前是整个结构覆盖写入：一次 session-only 的推送就把已知的周配额
                    // 抹成 0/0，周配额那一行随即消失 —— 每 30 分钟就可能抹一次。
                    // Claude has no monthly window; zeros there mean "no such number" to readers.
                    let mut q = s
                        .quota_usage_for("claude_code")
                        .unwrap_or_default();
                    p.extra.apply(&mut q);
                    if p.session.is_some() {
                        let (used, reset) = epoch(&p.session);
                        (q.h5_used, q.h5_reset) =
                            merge_claude_window(q.h5_used, q.h5_reset, used, reset);
                    }
                    if p.weekly.is_some() {
                        let (used, reset) = epoch(&p.weekly);
                        (q.week_used, q.week_reset) =
                            merge_claude_window(q.week_used, q.week_reset, used, reset);
                    }
                    if let Some(credit) = p.promotional_credit {
                        let credit = credit.trim();
                        if credit.is_empty()
                            || credit.len() > 32
                            || credit.chars().any(char::is_control)
                        {
                            return json_response(
                                400,
                                r#"{"ok":false,"error":"invalid promotional credit"}"#.to_string(),
                            );
                        }
                        q.promotional_credit = Some(credit.to_string());
                        q.extras_updated_at = chrono::Utc::now().timestamp();
                    }
                    s.set_quota_usage("claude_code", Some(q));
                    json_response(200, r#"{"ok":true}"#.to_string())
                }
                Err(e) => json_response(
                    400,
                    serde_json::json!({"ok": false, "error": e.to_string()}).to_string(),
                ),
            }
        }
        // ChatGPT 账号级配额：油猴脚本从 chatgpt.com/backend-api/wham/usage 获取。
        // 这份读数覆盖本机、云任务和其他电脑，因此标记为 authoritative；Codex rollout
        // watcher 仍可在首次同步前兜底，但不能再把这份全账号快照压回本机旧值。
        (Method::Post, "/api/chatgpt-usage") => {
            let mut body = String::new();
            if req.as_reader().read_to_string(&mut body).is_err() {
                return json_response(400, r#"{"ok":false,"error":"unreadable body"}"#.to_string());
            }
            #[derive(serde::Deserialize)]
            struct Win {
                percent: f64,
                #[serde(default, rename = "resetsAt")]
                resets_at: Option<String>,
            }
            #[derive(serde::Deserialize)]
            struct Payload {
                #[serde(flatten)]
                extra: AdditionalLimitsPayload,
                #[serde(default)]
                session: Option<Win>,
                #[serde(default)]
                weekly: Option<Win>,
                #[serde(default, rename = "resetCredits")]
                reset_credits: Option<u32>,
                #[serde(default, rename = "resetCreditsTotalEarned")]
                reset_credits_total_earned: Option<u32>,
                #[serde(default, rename = "resetCreditsExpireAt")]
                reset_credits_expire_at: Option<String>,
                #[serde(
                    default,
                    rename = "promotionalCredit",
                    alias = "currentBalance"
                )]
                promotional_credit: Option<String>,
            }
            let epoch = |w: &Win| {
                w.resets_at
                    .as_deref()
                    .and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
                    .map(|value| value.timestamp())
                    .unwrap_or(0)
            };
            match serde_json::from_str::<Payload>(&body) {
                Ok(p) => {
                    if p.session.is_none()
                        && p.weekly.is_none()
                        && p.reset_credits.is_none()
                        && p.reset_credits_total_earned.is_none()
                        && p.promotional_credit.is_none()
                        && p.extra.limits.is_none()
                    {
                        return json_response(
                            400,
                            r#"{"ok":false,"error":"no ChatGPT usage data"}"#.to_string(),
                        );
                    }
                    if !p.extra.valid() || p
                        .session
                        .iter()
                        .chain(p.weekly.iter())
                        .any(|window| !(0.0..=100.0).contains(&window.percent))
                    {
                        return json_response(
                            400,
                            r#"{"ok":false,"error":"invalid percent"}"#.to_string(),
                        );
                    }
                    let mut s = store.lock().unwrap();
                    let mut q = s.quota_usage_for("codex").unwrap_or_default();
                    let has_promotional_credit = p.promotional_credit.is_some();
                    p.extra.apply(&mut q);
                    if let Some(session) = p.session {
                        q.h5_used = session.percent;
                        q.h5_reset = epoch(&session);
                        q.authoritative = true;
                    }
                    if let Some(weekly) = p.weekly {
                        q.week_used = weekly.percent;
                        q.week_reset = epoch(&weekly);
                        q.authoritative = true;
                    }
                    if let Some(reset_credits) = p.reset_credits {
                        if reset_credits > 10_000 {
                            return json_response(
                                400,
                                r#"{"ok":false,"error":"invalid reset credits"}"#.to_string(),
                            );
                        }
                        q.reset_credits = Some(reset_credits);
                        if reset_credits == 0 { q.reset_credit_cards.clear(); }
                        q.reset_credits_expire_at = p
                            .reset_credits_expire_at
                            .as_deref()
                            .and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
                            .map(|value| value.timestamp())
                            .unwrap_or(0);
                    }
                    if let Some(total_earned) = p.reset_credits_total_earned {
                        q.reset_credits_total_earned = Some(total_earned);
                    }
                    if let Some(credit) = p.promotional_credit {
                        let credit = credit.trim();
                        if credit.is_empty()
                            || credit.len() > 32
                            || credit.chars().any(char::is_control)
                        {
                            return json_response(
                                400,
                                r#"{"ok":false,"error":"invalid promotional credit"}"#.to_string(),
                            );
                        }
                        q.promotional_credit = Some(credit.to_string());
                    }
                    if p.reset_credits.is_some()
                        || p.reset_credits_total_earned.is_some()
                        || has_promotional_credit
                    {
                        q.extras_updated_at = chrono::Utc::now().timestamp();
                    }
                    s.set_quota_usage("codex", Some(q));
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
    fn invalid_provider_percentages_do_not_create_quota_snapshots() {
        let store = Arc::new(Mutex::new(Store::new()));
        let port = start(store.clone(), &[7961, 7962, 7963]).expect("bind test port");
        for (path, body) in [
            ("cursor", r#"{"quota":{}}"#),
            ("cursor", r#"{"quota":{"percent":-1}}"#),
            ("cursor", r#"{"quota":{"percent":101}}"#),
            ("claude", r#"{"session":{}}"#),
            ("claude", r#"{"session":{"percent":null}}"#),
            ("chatgpt", r#"{"session":{}}"#),
        ] {
            let result = ureq::post(&format!("http://127.0.0.1:{port}/api/{path}-usage"))
                .set("Content-Type", "application/json")
                .send_string(body);
            assert!(matches!(result, Err(ureq::Error::Status(400, _))), "{path}: {body}");
        }
        for tool in ["cursor", "claude_code", "codex"] {
            assert!(store.lock().unwrap().quota_usage_for(tool).is_none());
        }
    }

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
            ],
            "quota": {"percent": 43.5, "resetsAtMs": 1_785_513_540_000_i64, "cycleTokens": 9_200_000}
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

        // 月配额与 token 事件走同一个端点；毫秒必须转成 epoch 秒并保留小数百分比。
        let quota = store
            .lock()
            .unwrap()
            .quota_usage_for("cursor")
            .expect("cursor 应保存月配额");
        assert_eq!(quota.month_used, 43.5);
        assert_eq!(quota.month_reset, 1_785_513_540);
        assert_eq!(quota.h5_reset, 0);
        assert_eq!(quota.week_reset, 0);
        // cycleTokens is the cursor month window's per-window token (authoritative cloud snapshot).
        assert_eq!(quota.month_tokens, 9_200_000);

        // 配额能成功而事件接口临时失败。省略 events 必须只更新配额，不能把真实 token 清零。
        let quota_only = serde_json::json!({
            "quota": {"percent": 44.0, "resetsAtMs": 1_785_513_540_000_i64}
        })
        .to_string();
        let resp = ureq::post(&format!("http://127.0.0.1:{port}/api/cursor-usage"))
            .set("Content-Type", "application/json")
            .send_string(&quota_only)
            .expect("POST quota-only cursor-usage");
        assert_eq!(resp.status(), 200);
        let snap = store.lock().unwrap().usage.snapshot();
        let cursor = snap["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == "cursor")
            .expect("quota-only push 不应清掉 cursor token");
        assert_eq!(cursor["d"], 86_797 + 178_940);
        let q = store.lock().unwrap().quota_usage_for("cursor").unwrap();
        assert_eq!(q.month_used, 44.0);
        // No cycleTokens in this push (event/quota-only round): the last snapshot must be kept,
        // not cleared — same billing cycle, so the count carries.
        assert_eq!(q.month_tokens, 9_200_000);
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
            "weekly":  {"percent": 40, "resetsAt": "2026-07-18T16:59:59.696362+00:00"},
            "promotionalCredit": "$102.30"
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
        assert_eq!(q.promotional_credit.as_deref(), Some("$102.30"));
        assert!(q.extras_updated_at > 0);

        let legacy = serde_json::json!({"currentBalance": "$88.00"}).to_string();
        let legacy_resp = ureq::post(&format!("http://127.0.0.1:{port}/api/claude-usage"))
            .set("Content-Type", "application/json")
            .send_string(&legacy)
            .expect("POST legacy Claude extra");
        assert_eq!(legacy_resp.status(), 200);
        assert_eq!(
            store
                .lock()
                .unwrap()
                .quota_usage_for("claude_code")
                .unwrap()
                .promotional_credit
                .as_deref(),
            Some("$88.00")
        );
    }

    /// 真实链路上的坑：claude.ai 的 usage 响应不是每次都带 weekly。
    /// 以前整个 QuotaUsage 覆盖写入，于是一次 session-only 的推送就把已知的周配额抹成 0/0，
    /// 周配额那行消失 —— 每 30 分钟可能抹一次。用户机器上抓到的 quota.json 正是
    /// {h5_used: 64.0, week_used: 0.0, week_reset: 0}。
    #[test]
    fn claude_session_only_push_keeps_the_known_weekly() {
        let store = Arc::new(Mutex::new(Store::new()));
        let port = start(store.clone(), &[7931, 7933, 7937]).expect("bind a test port");
        let post = |body: String| {
            ureq::post(&format!("http://127.0.0.1:{port}/api/claude-usage"))
                .set("Content-Type", "application/json")
                .send_string(&body)
                .expect("POST claude-usage")
        };

        // 先来一次两个窗口都有的完整推送
        post(serde_json::json!({
            "session": {"percent": 70, "resetsAt": "2026-07-15T17:49:59.862690+00:00"},
            "weekly":  {"percent": 40, "resetsAt": "2026-07-18T16:59:59.696362+00:00"}
        })
        .to_string());
        // 再来一次只有 session 的（weekly 组这次没返回）
        post(serde_json::json!({
            "session": {"percent": 64, "resetsAt": "2026-07-15T19:09:59.000000+00:00"}
        })
        .to_string());

        let q = store
            .lock()
            .unwrap()
            .quota_usage_for("claude_code")
            .expect("claude_code 应有 quota_usage");
        assert_eq!(q.h5_used, 64.0, "session 应该更新成新值");
        assert_eq!(q.week_used, 40.0, "这次没报 weekly，就不该动它");
        assert!(q.week_reset > 1_784_000_000, "周的重置时刻也不该被抹掉");
    }

    /// 反过来也一样：只报 weekly 时，别把 session 抹了。
    #[test]
    fn claude_weekly_only_push_keeps_the_known_session() {
        let store = Arc::new(Mutex::new(Store::new()));
        let port = start(store.clone(), &[7941, 7943, 7947]).expect("bind a test port");
        let post = |body: String| {
            ureq::post(&format!("http://127.0.0.1:{port}/api/claude-usage"))
                .set("Content-Type", "application/json")
                .send_string(&body)
                .expect("POST claude-usage")
        };
        post(serde_json::json!({
            "session": {"percent": 70, "resetsAt": "2026-07-15T17:49:59.862690+00:00"},
            "weekly":  {"percent": 40, "resetsAt": "2026-07-18T16:59:59.696362+00:00"}
        })
        .to_string());
        post(serde_json::json!({
            "weekly": {"percent": 55, "resetsAt": "2026-07-18T16:59:59.696362+00:00"}
        })
        .to_string());

        let q = store.lock().unwrap().quota_usage_for("claude_code").unwrap();
        assert_eq!(q.week_used, 55.0);
        assert_eq!(q.h5_used, 70.0, "这次没报 session，就不该动它");
    }

    #[test]
    fn claude_stale_statusline_cannot_roll_back_the_same_window() {
        let store = Arc::new(Mutex::new(Store::new()));
        let port = start(store.clone(), &[7949, 7950, 7952]).expect("bind a test port");
        let post = |body: String| {
            ureq::post(&format!("http://127.0.0.1:{port}/api/claude-usage"))
                .set("Content-Type", "application/json")
                .send_string(&body)
                .expect("POST claude-usage")
        };
        let session_reset = "2026-08-20T15:00:00Z";
        let weekly_reset = "2026-08-24T00:00:00Z";

        post(serde_json::json!({
            "session": {"percent": 37, "resetsAt": session_reset},
            "weekly": {"percent": 55, "resetsAt": weekly_reset}
        }).to_string());
        // An idle Claude Code terminal can keep rendering an older snapshot for these same
        // account-wide windows. Neither percentage may move backwards.
        post(serde_json::json!({
            "session": {"percent": 4, "resetsAt": session_reset},
            "weekly": {"percent": 12, "resetsAt": weekly_reset}
        }).to_string());

        let q = store.lock().unwrap().quota_usage_for("claude_code").unwrap();
        assert_eq!(q.h5_used, 37.0);
        assert_eq!(q.week_used, 55.0);
    }

    #[test]
    fn claude_later_reset_starts_a_new_window_and_rejects_the_old_one() {
        let store = Arc::new(Mutex::new(Store::new()));
        let port = start(store.clone(), &[7954, 7956, 7958]).expect("bind a test port");
        let post = |percent: f64, resets_at: &str| {
            let body = serde_json::json!({
                "session": {"percent": percent, "resetsAt": resets_at}
            }).to_string();
            ureq::post(&format!("http://127.0.0.1:{port}/api/claude-usage"))
                .set("Content-Type", "application/json")
                .send_string(&body)
                .expect("POST claude-usage");
        };

        post(91.0, "2026-08-20T15:00:00Z");
        post(3.0, "2026-08-20T20:00:00Z");
        post(99.0, "2026-08-20T15:00:00Z");

        let q = store.lock().unwrap().quota_usage_for("claude_code").unwrap();
        assert_eq!(q.h5_used, 3.0, "new reset must allow a real quota drop");
        assert_eq!(
            q.h5_reset,
            chrono::DateTime::parse_from_rfc3339("2026-08-20T20:00:00Z")
                .unwrap()
                .timestamp(),
            "older window must stay rejected"
        );
    }

    #[test]
    fn chatgpt_web_quota_becomes_the_account_wide_authority() {
        let store = Arc::new(Mutex::new(Store::new()));
        let future = chrono::Utc::now() + chrono::Duration::days(5);
        let port = start(store.clone(), &[7951, 7953, 7957]).expect("bind a test port");
        let body = serde_json::json!({
            "session": {
                "percent": 64.0,
                "resetsAt": (chrono::Utc::now() + chrono::Duration::hours(4)).to_rfc3339()
            },
            "weekly": {
                "percent": 27.5,
                "resetsAt": future.to_rfc3339()
            },
            "resetCredits": 1,
            "resetCreditsTotalEarned": 7,
            "resetCreditsExpireAt": (future + chrono::Duration::days(7)).to_rfc3339(),
            "promotionalCredit": "$102.30"
        })
        .to_string();
        let resp = ureq::post(&format!("http://127.0.0.1:{port}/api/chatgpt-usage"))
            .set("Content-Type", "application/json")
            .send_string(&body)
            .expect("POST chatgpt-usage");
        assert_eq!(resp.status(), 200);

        let q = store.lock().unwrap().quota_usage_for("codex").unwrap();
        assert_eq!(q.h5_used, 64.0);
        assert!(q.h5_reset > chrono::Utc::now().timestamp());
        assert_eq!(q.week_used, 27.5);
        assert!(q.week_reset > chrono::Utc::now().timestamp());
        assert!(q.authoritative);
        assert_eq!(q.reset_credits, Some(1));
        assert_eq!(q.reset_credits_total_earned, Some(7));
        assert!(q.reset_credits_expire_at > q.week_reset);
        assert_eq!(q.promotional_credit.as_deref(), Some("$102.30"));
        assert!(q.extras_updated_at > 0);

        store.lock().unwrap().set_quota_usage_fallback(
            "codex",
            crate::store::QuotaUsage {
                week_used: 88.0,
                week_reset: q.week_reset,
                ..Default::default()
            },
        );
        assert_eq!(
            store.lock().unwrap().quota_usage_for("codex").unwrap().week_used,
            27.5,
            "local rollout must not overwrite the provider-wide browser sample"
        );
    }

    #[test]
    fn chatgpt_partial_window_push_preserves_the_other_window() {
        let store = Arc::new(Mutex::new(Store::new()));
        let future = chrono::Utc::now() + chrono::Duration::days(5);
        let port = start(store.clone(), &[7961, 7963, 7967]).expect("bind a test port");
        let post = |body: String| {
            ureq::post(&format!("http://127.0.0.1:{port}/api/chatgpt-usage"))
                .set("Content-Type", "application/json")
                .send_string(&body)
                .expect("POST chatgpt-usage")
        };
        post(serde_json::json!({
            "session": {
                "percent": 40,
                "resetsAt": (chrono::Utc::now() + chrono::Duration::hours(4)).to_rfc3339()
            },
            "weekly": {"percent": 27.5, "resetsAt": future.to_rfc3339()}
        }).to_string());
        post(serde_json::json!({
            "session": {
                "percent": 0,
                "resetsAt": (chrono::Utc::now() + chrono::Duration::hours(5)).to_rfc3339()
            }
        }).to_string());

        let q = store.lock().unwrap().quota_usage_for("codex").unwrap();
        assert_eq!(q.h5_used, 0.0);
        assert_eq!(q.week_used, 27.5, "missing weekly must preserve the known value");
    }
}
