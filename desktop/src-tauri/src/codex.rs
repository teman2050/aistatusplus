use crate::store::{IncomingEvent, QuotaUsage, Store};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

const POLL_SECS: u64 = 2;
/// token 累计扫描的间隔（比状态轮询慢：要读每个活跃 rollout 的 tail）。
const TOKEN_SCAN_INTERVAL: Duration = Duration::from_secs(10);
// consider a rollout active if written in the last ~30 min: when a turn thinks for a long time or
// runs long commands without writing logs, keep it "running" as long as the tail is still
// task_started (not complete), to avoid false-completion flicker.
const ACTIVE_WINDOW: Duration = Duration::from_secs(1800);
const TAIL_BYTES: u64 = 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
enum RolloutLine {
    TaskStarted,
    TaskComplete,
    TurnAborted,
    Activity,
    Other,
}

/// Determine the current turn status from the rollout tail: take the last relevant event_msg.
/// task_started -> running; turn_aborted -> error (aborted); task_complete -> None (finished).
pub fn turn_status(tail_lines: &[String]) -> Option<&'static str> {
    let mut status = None;
    let mut activity_since_terminal = false;
    for line in tail_lines {
        match classify_rollout_line(line) {
            RolloutLine::TaskStarted => {
                status = Some("running");
                activity_since_terminal = false;
            }
            RolloutLine::TurnAborted => {
                status = Some("error");
                activity_since_terminal = false;
            }
            RolloutLine::TaskComplete => {
                status = None;
                activity_since_terminal = false;
            }
            RolloutLine::Activity if status.is_none() => {
                activity_since_terminal = true;
            }
            _ => {}
        }
    }
    status.or(activity_since_terminal.then_some("running"))
}

fn classify_rollout_line(line: &str) -> RolloutLine {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
        return RolloutLine::Other;
    };
    let top_type = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
    let payload_type = v
        .get("payload")
        .and_then(|p| p.get("type"))
        .and_then(|t| t.as_str())
        .unwrap_or("");

    if top_type == "event_msg" {
        return match payload_type {
            "task_started" => RolloutLine::TaskStarted,
            "task_complete" => RolloutLine::TaskComplete,
            "turn_aborted" => RolloutLine::TurnAborted,
            "user_message"
            | "token_count"
            | "agent_reasoning"
            | "agent_message"
            | "patch_apply_end"
            | "web_search_end"
            | "mcp_tool_call_end"
            | "image_generation_end"
            | "context_compacted" => RolloutLine::Activity,
            _ => RolloutLine::Other,
        };
    }

    match top_type {
        "response_item" | "turn_context" | "compacted" | "world_state" => RolloutLine::Activity,
        _ => RolloutLine::Other,
    }
}

fn workspace_from_cwd(cwd: &str) -> String {
    let trimmed = cwd.trim_end_matches(|c| c == '/' || c == '\\');
    let basename = trimmed
        .rsplit(|c| c == '/' || c == '\\')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("Codex")
        .to_string();
    normalize_workspace_name(&basename)
}

fn normalize_workspace_name(name: &str) -> String {
    for prefix in ["https-github-com-", "github-com-"] {
        if let Some(rest) = name.strip_prefix(prefix) {
            let parts: Vec<&str> = rest.split('-').filter(|s| !s.is_empty()).collect();
            if parts.len() >= 2 {
                return parts[1..].join("-");
            }
        }
    }
    name.to_string()
}

fn parse_session_meta(first_line: &str) -> Option<(String, String)> {
    let v: serde_json::Value = serde_json::from_str(first_line).ok()?;
    let p = v.get("payload").unwrap_or(&v);
    let sid = p
        .get("session_id")
        .or_else(|| p.get("id"))
        .and_then(|s| s.as_str())?
        .to_string();
    let cwd = p.get("cwd").and_then(|c| c.as_str()).unwrap_or("").to_string();
    Some((sid, workspace_from_cwd(&cwd)))
}

/// How many day directories back to scan. See `recent_day_dirs` for why this isn't 2.
const SCAN_DAY_DIRS: usize = 30;

/// Session directories worth scanning, newest first (`sessions/YYYY/MM/DD`).
///
/// A rollout file stays in the directory of the day the session **started**, and Codex keeps
/// appending to it for as long as that session lives. So "today's activity" is NOT necessarily
/// in today's directory: a session opened three days ago and still running right now is writing
/// into a three-day-old folder.
///
/// This used to take only the two newest day dirs, which silently lost every session older than
/// that — the tool row, its quota and its tokens all vanished while Codex was visibly running.
/// Worse, the dirs are sparse (a user who skips days leaves gaps), so "2 newest dirs" could be
/// two weeks of calendar. Scanning is cheap (a real machine: 66 files across 14 dirs, ~0.1s for
/// a full mtime pass), so reach back far enough that a long-lived session stays visible; the
/// callers still filter by file mtime, so extra dirs cost a stat, not a misread.
fn recent_day_dirs(base: &PathBuf) -> Vec<PathBuf> {
    fn largest_children(dir: &PathBuf, n: usize) -> Vec<PathBuf> {
        let mut kids: Vec<PathBuf> = fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        kids.sort();
        kids.into_iter().rev().take(n).collect()
    }
    let mut out = Vec::new();
    // Months are walked too: a session can outlive a month boundary the same way it outlives a day.
    for year in largest_children(base, 2) {
        for month in largest_children(&year, 2) {
            for day in largest_children(&month, SCAN_DAY_DIRS) {
                out.push(day);
            }
        }
    }
    out
}

fn recently_modified(path: &PathBuf, window: Duration) -> bool {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .map(|mt| {
            SystemTime::now()
                .duration_since(mt)
                .map(|age| age < window)
                .unwrap_or(true)
        })
        .unwrap_or(false)
}

fn read_first_line(path: &PathBuf) -> Option<String> {
    use std::io::BufRead;
    let f = fs::File::open(path).ok()?;
    std::io::BufReader::new(f).lines().next()?.ok()
}

fn read_tail(path: &PathBuf) -> Vec<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = match fs::File::open(path) {
        Ok(f) => f,
        Err(_) => return Vec::new(),
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let start = len.saturating_sub(TAIL_BYTES);
    if f.seek(SeekFrom::Start(start)).is_err() {
        return Vec::new();
    }
    let mut buf = String::new();
    if f.read_to_string(&mut buf).is_err() {
        return Vec::new();
    }
    buf.lines().map(|s| s.to_string()).collect()
}

/// Any rollout modified within `window` = Codex has been used recently. This — not process
/// presence — is what "Codex online" means: the ChatGPT desktop app keeps `codex.exe` alive
/// in the background 24/7, but rollout files are only written during real Codex use.
fn any_rollout_recent(base: &PathBuf, window: Duration) -> bool {
    for day in recent_day_dirs(base) {
        let Ok(rd) = fs::read_dir(&day) else {
            continue;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            if recently_modified(&p, window) {
                return true;
            }
        }
    }
    false
}

/// Tool-level connect/disconnect for Codex (no session): disconnect clears the tool row and
/// any leftover tasks, so an idle Codex disappears instead of latching "online" forever.
fn tool_event(connected: bool) -> IncomingEvent {
    IncomingEvent {
        tool_id: "codex".to_string(),
        event_type: if connected {
            "tool_connected"
        } else {
            "tool_disconnected"
        }
        .to_string(),
        workspace: None,
        cwd: None,
        session_id: None,
        task_id: None,
        status: None,
        message: None,
        tokens: None,
        model: None,
        transcript_path: None,
        quota_reset: None,
        timestamp: None,
    }
}

fn event(
    tool_id: &str,
    event_type: &str,
    task_id: &str,
    workspace: &str,
    msg: &str,
    transcript: Option<&str>,
) -> IncomingEvent {
    IncomingEvent {
        tool_id: tool_id.to_string(),
        event_type: event_type.to_string(),
        workspace: Some(workspace.to_string()),
        cwd: None,
        session_id: Some(task_id.to_string()),
        task_id: Some(task_id.to_string()),
        status: None,
        message: Some(msg.to_string()),
        tokens: None,
        model: None,
        // The rollout path lets the store's mtime heartbeat (refresh_liveness) keep a long
        // running turn alive: codex.rs only emits on status change, so without this a turn
        // that runs quietly past RUNNING_STALE_TTL would be misread as "waiting for input".
        transcript_path: transcript.map(str::to_string),
        quota_reset: None,
        timestamp: None,
    }
}

fn token_event(
    task_id: &str,
    workspace: &str,
    transcript: &str,
    total: u64,
) -> IncomingEvent {
    let mut ev = event(
        "codex",
        "task_update",
        task_id,
        workspace,
        "",
        Some(transcript),
    );
    ev.tokens = Some(total);
    ev
}

/// Scan active rollouts once, returning task_id -> (workspace, status, rollout_path).
/// status = "running" or "error" (turn_aborted); finished turns are not returned.
/// rollout_path feeds the store's liveness heartbeat so a long, quiet turn stays "running".
fn scan_active(base: &PathBuf) -> HashMap<String, (String, &'static str, String)> {
    let mut active = HashMap::new();
    for day in recent_day_dirs(base) {
        let files = match fs::read_dir(&day) {
            Ok(rd) => rd,
            Err(_) => continue,
        };
        for entry in files.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            if !recently_modified(&path, ACTIVE_WINDOW) {
                continue;
            }
            let tail = read_tail(&path);
            let Some(status) = turn_status(&tail) else {
                continue;
            };
            // read only the first line (session_meta); don't read the whole rollout for one line (can be several MB)
            let first = read_first_line(&path);
            if let Some((sid, ws)) = first.as_deref().and_then(parse_session_meta) {
                active.insert(
                    format!("codex-{sid}"),
                    (ws, status, path.to_string_lossy().to_string()),
                );
            }
        }
    }
    active
}

/// Parse the last recognized `token_count` rate limit from a rollout tail.
///
/// Current Codex emits the normal and Spark quotas as separate limit records, not as the
/// primary/secondary windows of one record:
///   limit_id="codex"            -> normal quota
///   limit_id="codex_bengalfox" -> GPT-5.3-Codex-Spark quota
/// Both currently use `primary` and both are seven-day windows. The QuotaUsage h5/week field
/// names are legacy storage slots; the frontend labels them Normal/Codex Spark for Codex.
fn parse_rate_limits(tail: &[String]) -> Option<QuotaUsage> {
    let mut current_model: Option<String> = None;
    let mut latest = None;

    for line in tail {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if v.get("type").and_then(|t| t.as_str()) == Some("turn_context") {
            current_model = v
                .get("payload")
                .and_then(|p| p.get("model"))
                .and_then(|m| m.as_str())
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .map(str::to_string);
            continue;
        }
        if !line.contains("\"rate_limits\"") {
            continue;
        }
        // Current desktop rollouts put it under payload.info. Keep the older flattened shapes
        // as fallbacks so an upgrade does not lose a still-running CLI session.
        let rl = v
            .get("payload")
            .and_then(|p| {
                p.get("info")
                    .and_then(|i| i.get("rate_limits"))
                    .or_else(|| p.get("rate_limits"))
            })
            .or_else(|| v.get("rate_limits"));
        let Some(rl) = rl else { continue };
        let limit_id = rl
            .get("limit_id")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let limit_name = rl
            .get("limit_name")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !limit_id.starts_with("codex") && !limit_name.contains("codex") {
            continue;
        }
        // Some Spark sessions now report the generic limit_id="codex". The model attached to
        // the preceding turn_context is authoritative; limit id/name remain a legacy fallback.
        let model_is_spark = current_model
            .as_deref()
            .map(|model| model.to_ascii_lowercase().contains("spark"));
        let is_spark = model_is_spark
            .unwrap_or(limit_id == "codex_bengalfox" || limit_name.contains("spark"));
        let is_normal = !is_spark && (model_is_spark.is_some() || limit_id == "codex");
        if !is_normal && !is_spark {
            continue;
        }
        let window = ["primary", "secondary"]
            .into_iter()
            .filter_map(|key| rl.get(key))
            .find(|value| !value.is_null());
        let Some(window) = window else { continue };
        let Some(used) = window.get("used_percent").and_then(|x| x.as_f64()) else {
            continue;
        };
        let Some(reset) = window.get("resets_at").and_then(|x| x.as_i64()) else {
            continue;
        };
        if !(0.0..=100.0).contains(&used) || reset <= 0 {
            continue;
        }
        let mut q = QuotaUsage::default();
        if is_spark {
            q.week_used = used;
            q.week_reset = reset;
        } else {
            q.h5_used = used;
            q.h5_reset = reset;
        }
        latest = Some(q);
    }
    latest
}

/// 取 tail 里最后一条 `token_count` 的 `info.total_token_usage.total_tokens`。
/// 这是**该会话到目前为止的累计值**（不是单次请求），会话内会反复出现且越来越大 ——
/// 折算成增量是 usage 账本的事，这里只负责把最新的累计值读出来。
fn parse_total_tokens_model(tail: &[String]) -> Option<(u64, Option<String>)> {
    let mut current_model = None;
    let mut latest = None;
    for line in tail {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if v.get("type").and_then(|t| t.as_str()) == Some("turn_context") {
            current_model = v
                .get("payload")
                .and_then(|p| p.get("model"))
                .and_then(|m| m.as_str())
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .map(str::to_string);
        }
        let total = v
            .get("payload")
            .and_then(|p| p.get("info"))
            .or_else(|| v.get("info"))
            .and_then(|i| i.get("total_token_usage"))
            .and_then(|u| u.get("total_tokens"))
            .and_then(|x| x.as_u64());
        if let Some(total) = total {
            latest = Some((total, current_model.clone()));
        }
    }
    latest
}

#[cfg(test)]
fn parse_total_tokens(tail: &[String]) -> Option<u64> {
    parse_total_tokens_model(tail).map(|(total, _)| total)
}

/// 近期活跃的每个 rollout 的会话累计 token。key = rollout 路径（一个会话一个文件，天然是会话 id）。
/// 不看 turn 是否还在跑：一轮结束后最后那条 token_count 也得收进来。
fn scan_session_tokens(base: &PathBuf) -> Vec<(String, u64, Option<String>)> {
    let mut out = Vec::new();
    for day in recent_day_dirs(base) {
        let Ok(rd) = fs::read_dir(&day) else {
            continue;
        };
        for entry in rd.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            if !recently_modified(&path, ACTIVE_WINDOW) {
                continue;
            }
            if let Some((total, model)) = parse_total_tokens_model(&read_tail(&path)) {
                out.push((path.to_string_lossy().to_string(), total, model));
            }
        }
    }
    out
}

/// Read rollout tails newest-first until both independent account limits are found.
/// A normal-model session only reports `codex`; a Spark session only reports
/// `codex_bengalfox`, so selecting just the newest rollout can never produce both rows.
fn latest_rate_limits(base: &PathBuf) -> Option<QuotaUsage> {
    let mut files = Vec::<(SystemTime, PathBuf)>::new();
    for day in recent_day_dirs(base) {
        let Ok(rd) = fs::read_dir(&day) else {
            continue;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            if let Ok(mt) = fs::metadata(&p).and_then(|m| m.modified()) {
                files.push((mt, p));
            }
        }
    }
    files.sort_by(|a, b| b.0.cmp(&a.0));
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);
    let mut merged = QuotaUsage::default();
    let mut normal_found = false;
    let mut spark_found = false;
    for (_, path) in files {
        let Some(found) = parse_rate_limits(&read_tail(&path)) else {
            continue;
        };
        if !normal_found && found.h5_reset > now {
            merged.h5_used = found.h5_used;
            merged.h5_reset = found.h5_reset;
            normal_found = true;
        }
        if !spark_found && found.week_reset > now {
            merged.week_used = found.week_used;
            merged.week_reset = found.week_reset;
            spark_found = true;
        }
        if normal_found && spark_found {
            break;
        }
    }
    (normal_found || spark_found).then_some(merged)
}

pub fn start(store: Arc<Mutex<Store>>) {
    let base = dirs_codex_sessions();
    thread::spawn(move || {
        // task_id -> last reported status, for diffing
        let mut prev: HashMap<String, &'static str> = HashMap::new();
        // whether the Codex tool row is currently shown (driven by rollout recency, not by process)
        let mut present = false;
        // 减去一个间隔，第一轮就扫一次 token
        let mut last_token_scan = Instant::now() - TOKEN_SCAN_INTERVAL;
        loop {
            let active = scan_active(&base);
            let recent = any_rollout_recent(&base, ACTIVE_WINDOW);
            {
                let mut s = store.lock().unwrap();
                // newly appeared or status changed -> report the corresponding event
                for (id, (ws, status, path)) in &active {
                    if prev.get(id) != Some(status) {
                        // send only the status semantics; text is localized on the frontend, no hardcoded strings
                        let et = match *status {
                            "error" => "task_error",
                            _ => "task_started",
                        };
                        s.apply(event("codex", et, id, ws, "", Some(path)));
                    }
                }
                // turns that disappeared (finished) -> done
                for id in prev.keys() {
                    if !active.contains_key(id) {
                        s.apply(event("codex", "task_done", id, "Codex", "", None));
                    }
                }
                // tool presence: online only while Codex was used recently. Emitted after the
                // task events above so a disconnect (which wipes the tool + its tasks) is never
                // undone by a task_done in the same tick.
                if recent && !present {
                    s.apply(tool_event(true));
                } else if !recent && present {
                    s.apply(tool_event(false));
                }
            }
            // report the latest rate-limit usage (normal + Spark) for the quota warning; only while
            // recently active, so an idle Codex doesn't resurface stale quota on a hidden tool.
            if recent {
                if let Some(usage) = latest_rate_limits(&base) {
                    // The rollout is a useful startup fallback, but a ChatGPT userscript sample
                    // covers cloud tasks and other computers. Do not overwrite that account-wide
                    // reading while its window is still live.
                    store
                        .lock()
                        .unwrap()
                        .set_quota_usage_fallback("codex", usage);
                }
            }
            // 会话累计 token → 日/月账本。比状态扫描慢一档：用量不需要 2s 的新鲜度，
            // 而这一趟要把每个活跃 rollout 的 tail 都读一遍，没必要每轮都做。
            if recent && last_token_scan.elapsed() >= TOKEN_SCAN_INTERVAL {
                last_token_scan = Instant::now();
                let totals = scan_session_tokens(&base);
                if !totals.is_empty() {
                    let mut s = store.lock().unwrap();
                    for (session, total, model) in totals {
                        s.record_tokens_model("codex", &session, total, model.as_deref());
                        if let Some((task_id, (workspace, _, transcript))) =
                            active
                                .iter()
                                .find(|(_, (_, _, path))| path.as_str() == session.as_str())
                        {
                            s.apply(token_event(task_id, workspace, transcript, total));
                        }
                    }
                }
            }
            present = recent;
            let cur: HashMap<String, &'static str> =
                active.iter().map(|(k, (_, st, _))| (k.clone(), *st)).collect();
            prev = cur;
            thread::sleep(Duration::from_secs(POLL_SECS));
        }
    });
}

fn dirs_codex_sessions() -> PathBuf {
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_default();
    PathBuf::from(home).join(".codex").join("sessions")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 复现真实机器上的目录形状：日期目录稀疏（02 04 06 08 09 12 14 15 16），
    /// 而【还在写】的会话在 07/14 —— 它是第 3 新的目录，不是最新的两个之一。
    /// 旧代码只取名字最大的两个目录（16、15），于是正在跑的 Codex 完全隐身：
    /// 任务行、配额、token 三样一起没。
    #[test]
    fn scan_finds_a_live_session_in_an_older_day_dir() {
        let base = std::env::temp_dir().join(format!("aistatus-codex-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        for day in ["02", "04", "06", "08", "09", "12", "14", "15", "16"] {
            fs::create_dir_all(base.join("2026").join("07").join(day)).unwrap();
        }
        // 老会话开在 07/14，此刻仍在追加（tail 里带着正常额度）。重置时间使用
        // 相对当前时间，避免固定样例跨过 2026-07-20 后把测试本身变成过期额度。
        let live = base
            .join("2026")
            .join("07")
            .join("14")
            .join("rollout-2026-07-14T02-11-57-live.jsonl");
        let future_reset = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 3600;
        let live_quota = REAL_TOKEN_COUNT.replace(
            "\"resets_at\":1784518622",
            &format!("\"resets_at\":{future_reset}"),
        );
        fs::write(&live, format!("{live_quota}\n")).unwrap();

        let dirs = recent_day_dirs(&base);
        assert!(
            dirs.iter().any(|d| d.ends_with("14")),
            "07/14 不在扫描范围里，正在跑的会话会隐身：{dirs:?}"
        );
        // 扫得到 = 配额读得出来（普通 Codex 记录映射到“正常”槽位）
        let usage = latest_rate_limits(&base).expect("活会话的 rate_limits 没读出来");
        assert_eq!(usage.h5_used, 78.0);
        let _ = fs::remove_dir_all(&base);
    }

    /// 会话也能跨月活着：月初那天，上个月的目录不能整个消失。
    #[test]
    fn scan_reaches_into_the_previous_month() {
        let base = std::env::temp_dir().join(format!("aistatus-codex-mo-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("2026").join("08").join("01")).unwrap();
        let june = base.join("2026").join("07").join("30");
        fs::create_dir_all(&june).unwrap();
        fs::write(june.join("rollout-live.jsonl"), format!("{REAL_TOKEN_COUNT}
")).unwrap();
        let dirs = recent_day_dirs(&base);
        assert!(
            dirs.iter().any(|d| d.ends_with("30")),
            "跨月的活会话被漏了：{dirs:?}"
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn turn_status_running() {
        let lines = vec![
            r#"{"type":"event_msg","payload":{"type":"task_started","turn_id":"t1"}}"#.to_string(),
            r#"{"type":"response_item","payload":{"type":"custom_tool_call"}}"#.to_string(),
        ];
        assert_eq!(turn_status(&lines), Some("running"));
    }

    #[test]
    fn turn_status_none_after_complete() {
        let lines = vec![
            r#"{"type":"event_msg","payload":{"type":"task_started","turn_id":"t1"}}"#.to_string(),
            r#"{"type":"event_msg","payload":{"type":"task_complete","turn_id":"t1"}}"#.to_string(),
        ];
        assert_eq!(turn_status(&lines), None, "complete -> inactive");
    }

    #[test]
    fn turn_status_error_on_abort() {
        let lines = vec![
            r#"{"type":"event_msg","payload":{"type":"task_started","turn_id":"t1"}}"#.to_string(),
            r#"{"type":"event_msg","payload":{"type":"turn_aborted","turn_id":"t1"}}"#.to_string(),
        ];
        assert_eq!(turn_status(&lines), Some("error"), "turn_aborted -> error");
    }

    #[test]
    fn turn_status_running_when_start_scrolled_out() {
        let lines = vec![
            r#"{"type":"response_item","payload":{"type":"function_call","name":"exec_command"}}"#.to_string(),
            r#"{"type":"response_item","payload":{"type":"function_call_output","output":"..."}}"#.to_string(),
            r#"{"type":"event_msg","payload":{"type":"token_count","info":{}}}"#.to_string(),
        ];
        assert_eq!(
            turn_status(&lines),
            Some("running"),
            "ongoing activity should stay running even if task_started is outside the tail"
        );
    }

    #[test]
    fn turn_status_running_for_new_codex_activity_events() {
        let lines = vec![
            r#"{"type":"event_msg","payload":{"type":"mcp_tool_call_end"}}"#.to_string(),
            r#"{"type":"event_msg","payload":{"type":"web_search_end"}}"#.to_string(),
            r#"{"type":"event_msg","payload":{"type":"agent_message"}}"#.to_string(),
        ];
        assert_eq!(
            turn_status(&lines),
            Some("running"),
            "new Codex activity event types should keep a tailed turn running"
        );
    }

    #[test]
    fn turn_status_complete_clears_activity() {
        let lines = vec![
            r#"{"type":"event_msg","payload":{"type":"task_started","turn_id":"t1"}}"#.to_string(),
            r#"{"type":"response_item","payload":{"type":"message","role":"assistant"}}"#.to_string(),
            r#"{"type":"event_msg","payload":{"type":"task_complete","turn_id":"t1"}}"#.to_string(),
        ];
        assert_eq!(turn_status(&lines), None, "task_complete -> inactive");
    }

    #[test]
    fn turn_status_new_user_activity_after_complete_is_running() {
        let lines = vec![
            r#"{"type":"event_msg","payload":{"type":"task_complete","turn_id":"t1"}}"#.to_string(),
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"next"}}"#.to_string(),
        ];
        assert_eq!(
            turn_status(&lines),
            Some("running"),
            "a new turn can be active before task_started is written"
        );
    }

    #[test]
    fn turn_status_last_wins() {
        let lines = vec![
            r#"{"type":"event_msg","payload":{"type":"turn_aborted","turn_id":"t1"}}"#.to_string(),
            r#"{"type":"event_msg","payload":{"type":"task_started","turn_id":"t2"}}"#.to_string(),
        ];
        assert_eq!(turn_status(&lines), Some("running"), "a new turn overrides");
    }

    #[test]
    fn parse_session_meta_extracts_id_and_workspace() {
        let line = r#"{"type":"session_meta","payload":{"session_id":"abc-123","cwd":"/Users/x/proj/LifeAdminPet"}}"#;
        let (sid, ws) = parse_session_meta(line).unwrap();
        assert_eq!(sid, "abc-123");
        assert_eq!(ws, "LifeAdminPet");
    }

    #[test]
    fn parse_session_meta_accepts_payload_id_without_session_id() {
        let line = r#"{"type":"session_meta","payload":{"id":"abc-123","cwd":"C:\\Users\\Admin\\proj\\github-com-owner-ai-status"}}"#;
        let (sid, ws) = parse_session_meta(line).unwrap();
        assert_eq!(sid, "abc-123");
        assert_eq!(ws, "ai-status");
    }

    #[test]
    fn workspace_from_cwd_basename() {
        assert_eq!(workspace_from_cwd("/a/b/SizeKit/"), "SizeKit");
        assert_eq!(workspace_from_cwd("/a/b/SizeKit"), "SizeKit");
        assert_eq!(workspace_from_cwd(r"C:\Users\Admin\proj\LifeAdminPet\"), "LifeAdminPet");
        assert_eq!(workspace_from_cwd(""), "Codex");
    }

    /// 真实 rollout 里抓来的一整行（~/.codex/sessions/2026/07/14/rollout-*.jsonl），一字未改。
    const REAL_TOKEN_COUNT: &str = r#"{"timestamp":"2026-07-14T08:12:33.005Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":47374553,"cached_input_tokens":45582336,"output_tokens":70226,"reasoning_output_tokens":23958,"total_tokens":47444779},"last_token_usage":{"input_tokens":173886,"cached_input_tokens":170752,"output_tokens":338,"reasoning_output_tokens":68,"total_tokens":174224},"model_context_window":258400},"rate_limits":{"limit_id":"codex","limit_name":null,"primary":{"used_percent":78.0,"window_minutes":10080,"resets_at":1784518622},"secondary":null,"credits":null,"individual_limit":null,"plan_type":"plus","rate_limit_reached_type":null}}}"#;

    #[test]
    fn parse_total_tokens_reads_the_session_total_from_a_real_rollout_line() {
        // 会话累计，不是 last_token_usage 的单次 174224
        assert_eq!(
            parse_total_tokens(&[REAL_TOKEN_COUNT.to_string()]),
            Some(47_444_779)
        );
    }

    #[test]
    fn parse_total_tokens_takes_the_latest_line() {
        let lines = vec![
            r#"{"payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":100}}}}"#.to_string(),
            r#"{"payload":{"type":"turn_complete"}}"#.to_string(),
            r#"{"payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":900}}}}"#.to_string(),
        ];
        assert_eq!(parse_total_tokens(&lines), Some(900));
    }

    #[test]
    fn parse_total_tokens_uses_latest_applicable_turn_context_model() {
        let lines = vec![
            r#"{"type":"turn_context","payload":{"model":"gpt-5.5"}}"#.to_string(),
            r#"{"payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":100}}}}"#.to_string(),
            r#"{"type":"turn_context","payload":{"model":"gpt-5.6-sol"}}"#.to_string(),
            r#"{"payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":900}}}}"#.to_string(),
            r#"{"type":"turn_context","payload":{"model":"future-model-not-yet-used"}}"#.to_string(),
        ];
        assert_eq!(
            parse_total_tokens_model(&lines),
            Some((900, Some("gpt-5.6-sol".to_string())))
        );
    }

    #[test]
    fn parse_total_tokens_none_when_absent_and_skips_junk() {
        let lines = vec![
            "not json at all".to_string(),
            r#"{"payload":{"type":"turn_complete"}}"#.to_string(),
        ];
        assert_eq!(parse_total_tokens(&lines), None);
    }

    #[test]
    fn token_event_updates_the_matching_codex_task() {
        let ev = token_event("codex-sess-1", "aistatusplus", "rollout.jsonl", 371_000);
        assert_eq!(ev.event_type, "task_update");
        assert_eq!(ev.task_id.as_deref(), Some("codex-sess-1"));
        assert_eq!(ev.tokens, Some(371_000));
        assert_eq!(ev.transcript_path.as_deref(), Some("rollout.jsonl"));
    }

    /// The normal account quota is `limit_id=codex`; its seven-day duration does not make it
    /// the separate Spark quota.
    #[test]
    fn parse_rate_limits_maps_codex_to_normal() {
        let u = parse_rate_limits(&[REAL_TOKEN_COUNT.to_string()]).unwrap();
        assert_eq!(u.h5_used, 78.0);
        assert_eq!(u.h5_reset, 1784518622);
        assert_eq!(u.week_used, 0.0);
    }

    #[test]
    fn parse_rate_limits_maps_bengalfox_to_spark() {
        let line = r#"{"type":"event_msg","payload":{"type":"token_count","info":{"rate_limits":{"limit_id":"codex_bengalfox","limit_name":"GPT-5.3-Codex-Spark","primary":{"used_percent":3.0,"window_minutes":10080,"resets_at":1787569898},"secondary":null}}}}"#.to_string();
        let u = parse_rate_limits(&[line]).unwrap();
        assert_eq!(u.h5_used, 0.0);
        assert_eq!(u.week_used, 3.0);
        assert_eq!(u.week_reset, 1787569898);
    }

    #[test]
    fn parse_rate_limits_uses_spark_model_when_limit_id_is_codex() {
        let lines = vec![
            r#"{"type":"turn_context","payload":{"model":"gpt-5.3-codex-spark"}}"#.to_string(),
            r#"{"type":"event_msg","payload":{"type":"token_count","info":{"rate_limits":{"limit_id":"codex","primary":{"used_percent":7.0,"window_minutes":10080,"resets_at":1787569774}}}}}"#.to_string(),
        ];
        let u = parse_rate_limits(&lines).unwrap();
        assert_eq!(u.h5_used, 0.0);
        assert_eq!(u.week_used, 7.0);
        assert_eq!(u.week_reset, 1787569774);
    }

    #[test]
    fn parse_rate_limits_takes_latest() {
        let lines = vec![
            r#"{"type":"event_msg","payload":{"type":"token_count","info":{"rate_limits":{"limit_id":"codex","primary":{"used_percent":1.0,"resets_at":1787000010}}}}}"#.to_string(),
            r#"{"type":"response_item","payload":{"type":"custom_tool_call"}}"#.to_string(),
            r#"{"type":"event_msg","payload":{"type":"token_count","info":{"rate_limits":{"limit_id":"codex","primary":{"used_percent":90.0,"resets_at":1787000011}}}}}"#.to_string(),
        ];
        let u = parse_rate_limits(&lines).unwrap();
        assert_eq!(u.h5_used, 90.0, "the latest reading wins");
        assert_eq!(u.week_used, 0.0);
    }

    #[test]
    fn parse_rate_limits_none_when_absent() {
        let lines = vec![
            r#"{"type":"event_msg","payload":{"type":"task_started","turn_id":"t1"}}"#.to_string(),
        ];
        assert!(parse_rate_limits(&lines).is_none());
    }

    #[test]
    fn any_rollout_recent_reflects_activity_not_process() {
        use std::time::Duration as StdDuration;
        let dir = std::env::temp_dir().join(format!("asb_codex_recent_{}", std::process::id()));
        let day = dir.join("2026").join("07").join("12");
        fs::create_dir_all(&day).unwrap();

        // no rollout yet -> not recent (Codex not in use even if codex.exe is running)
        assert!(!any_rollout_recent(&dir, StdDuration::from_secs(1800)));

        // a just-written rollout -> recent
        let path = day.join("rollout-abc.jsonl");
        fs::write(&path, "{}\n").unwrap();
        assert!(any_rollout_recent(&dir, StdDuration::from_secs(1800)));

        // age it past the window -> no longer recent (idle Codex disappears)
        let old = SystemTime::now() - StdDuration::from_secs(3600);
        let f = fs::OpenOptions::new().write(true).open(&path).unwrap();
        f.set_times(fs::FileTimes::new().set_modified(old)).unwrap();
        assert!(!any_rollout_recent(&dir, StdDuration::from_secs(1800)));

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn scan_active_carries_rollout_path_for_heartbeat() {
        // The rollout path must ride along so the store's mtime heartbeat can keep a long,
        // quiet running turn alive instead of flipping it to "waiting for input".
        let dir = std::env::temp_dir().join(format!("asb_codex_scanpath_{}", std::process::id()));
        let day = dir.join("2026").join("07").join("12");
        fs::create_dir_all(&day).unwrap();
        let path = day.join("rollout-xyz.jsonl");
        let content = concat!(
            r#"{"type":"session_meta","payload":{"session_id":"sess-1","cwd":"P:/AI/coding2026/aistatus"}}"#,
            "\n",
            r#"{"type":"event_msg","payload":{"type":"task_started","turn_id":"t1"}}"#,
            "\n",
        );
        fs::write(&path, content).unwrap();

        let active = scan_active(&dir);
        let (ws, status, rollout) = active.get("codex-sess-1").expect("session should be active");
        assert_eq!(*status, "running");
        assert_eq!(ws, "aistatus");
        assert_eq!(rollout, &path.to_string_lossy().to_string());

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn workspace_from_generated_github_slug() {
        assert_eq!(
            workspace_from_cwd(r"C:\Users\Admin\Documents\Codex\2026-07-09\https-github-com-teman2050-ai-status"),
            "ai-status"
        );
        assert_eq!(normalize_workspace_name("github-com-owner-my-repo"), "my-repo");
    }
}
