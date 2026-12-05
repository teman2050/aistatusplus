use crate::usage::Usage;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// done_event is kept server-side for 5s, then cleared.
pub const DONE_TTL: Duration = Duration::from_secs(5);
/// After running goes silent past this TTL it becomes stale (⇄ lost, awaiting recovery) — not done, not removed.
/// During normal work PostToolUse events keep arriving; a long gap usually means the user interrupted
/// (an interrupt in Claude Code doesn't fire the Stop hook) or the session was lost. A new event restores the real status.
pub const RUNNING_STALE_TTL: Duration = Duration::from_secs(300);
/// Only reclaim a task row after 60 min of silence (back to idle, no ✓ — completion is expressed only by task_done).
pub const REMOVE_TTL: Duration = Duration::from_secs(3600);
/// paused (out of quota) is a known-reason pause; reclaim is relaxed to 3 hours (a usage reset can be far off).
pub const PAUSED_REMOVE_TTL: Duration = Duration::from_secs(10800);

/// A transcript file modified within the ttl = the session is still alive (thinking / streaming both write to it).
/// This is a more reliable heartbeat than "tool completion events": alive-but-silent is no longer misjudged as lost.
pub(crate) fn transcript_recent(path: &str, ttl: Duration) -> bool {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .map(|mtime| {
            SystemTime::now()
                .duration_since(mtime)
                .map(|age| age < ttl)
                .unwrap_or(true) // an mtime in the future (clock drift) is treated as just-updated
        })
        .unwrap_or(false)
}

/// Parse the reset time from a limit error line: take what's after "resets" up to "(" or end of line.
/// The 5h limit yields "9:30pm"; the weekly limit yields e.g. "next Monday 9am" (the frontend only counts down clock times).
fn parse_reset_time(line: &str) -> Option<String> {
    let low = line.to_lowercase();
    let idx = low.find("resets")?;
    let after = line.get(idx + 6..)?.trim_start();
    let after = after.strip_prefix("at ").unwrap_or(after).trim_start();
    let end = after
        .find(['(', '"', '\\'])
        .unwrap_or(after.len())
        .min(40);
    let token = after[..end].trim().to_string();
    if token.is_empty() {
        None
    } else {
        Some(token)
    }
}

/// Parse a clock reset token ("9:30pm" / "3pm" / "15:40") into (hour, minute);
/// None for weekday-style texts ("next Monday 9am") the countdown can't anchor.
fn parse_reset_clock(reset: &str) -> Option<(u32, u32)> {
    let s = reset.trim().to_lowercase();
    let (num, ap) = if let Some(p) = s.strip_suffix("pm") {
        (p.trim_end(), Some("pm"))
    } else if let Some(p) = s.strip_suffix("am") {
        (p.trim_end(), Some("am"))
    } else {
        (s.as_str(), None)
    };
    let (h_str, m_str) = match num.split_once(':') {
        Some((h, m)) => (h, Some(m)),
        None => (num, None),
    };
    let mut hour: u32 = h_str.parse().ok()?;
    let min: u32 = match m_str {
        Some(m) => m.parse().ok()?,
        None => 0,
    };
    if hour > 23 || min > 59 {
        return None;
    }
    match ap {
        Some("pm") if hour < 12 => hour += 12,
        Some("am") if hour == 12 => hour = 0,
        _ => {}
    }
    Some((hour, min))
}

/// The stated reset moment: the next occurrence of the wall-clock time strictly after `anchor`.
/// The anchor decides the day (today vs tomorrow) once, so the target never rolls over later.
fn reset_target_after(anchor: SystemTime, reset: &str) -> Option<SystemTime> {
    use chrono::{DateTime, Duration as CDuration, Local};
    let (h, m) = parse_reset_clock(reset)?;
    let anchor_local: DateTime<Local> = DateTime::from(anchor);
    let mut naive = anchor_local.date_naive().and_hms_opt(h, m, 0)?;
    let mut target = naive.and_local_timezone(Local).earliest()?;
    if target <= anchor_local {
        naive += CDuration::days(1);
        target = naive.and_local_timezone(Local).earliest()?;
    }
    Some(target.into())
}

/// A quota block is over once its stated reset moment has passed. Resolving a bare clock ("1:20am")
/// to an absolute moment needs an anchor: when the limit was *reported*. `reported_at` is the limit
/// line's own timestamp; mtime is only a fallback for lines that carry none.
///
/// The mtime is not trustworthy as the anchor: a blocked session keeps getting touched (Claude Code
/// appends `last-prompt` / `mode` records whenever the user pokes it), so the mtime can drift past
/// the stated reset — and then "1:20am" resolves to *tomorrow's* 1:20am, the block never expires,
/// and the frozen tail re-pauses the tool for hours while other sessions run fine.
pub(crate) fn quota_reset_passed(path: &str, reset: &str, reported_at: Option<SystemTime>) -> bool {
    const GRACE: Duration = Duration::from_secs(60); // absorb provider/client clock skew
    let anchor = match reported_at {
        Some(t) => t,
        None => match fs::metadata(path).and_then(|m| m.modified()) {
            Ok(mtime) => mtime,
            Err(_) => return false,
        },
    };
    let Some(target) = reset_target_after(anchor, reset) else {
        return false; // unparseable (weekly texts): keep the pause, PAUSED_REMOVE_TTL reclaims it
    };
    SystemTime::now() >= target + GRACE
}

/// The `timestamp` of a transcript line (RFC3339), if it has one.
fn line_timestamp(line: &str) -> Option<SystemTime> {
    let v: serde_json::Value = serde_json::from_str(line).ok()?;
    let ts = v.get("timestamp")?.as_str()?;
    chrono::DateTime::parse_from_rfc3339(ts).ok().map(SystemTime::from)
}

fn reset_looks_like_clock(reset: Option<&String>) -> bool {
    let Some(reset) = reset else {
        return false;
    };
    let reset = reset.trim().to_ascii_lowercase();
    let mut chars = reset.chars().peekable();
    let mut digits = 0;
    while matches!(chars.peek(), Some(c) if c.is_ascii_digit()) {
        chars.next();
        digits += 1;
    }
    if digits == 0 || digits > 2 {
        return false;
    }
    matches!(chars.peek(), Some(':') | Some('a') | Some('p'))
}

/// The kind of block currently imposed by the API (judged from the transcript tail).
#[derive(Debug, PartialEq)]
pub(crate) enum Blocked {
    /// Usage limit: kind = "weekly"/"session"/"quota" (only labeled when the message says so, otherwise neutral);
    /// reset = the raw reset-time text (may be empty); at = when the limit line was written, the anchor
    /// that resolves a bare clock reset to an absolute moment (see `quota_reset_passed`).
    Quota { kind: &'static str, reset: Option<String>, at: Option<SystemTime> },
    Throttled, // transient throttle (429/overloaded), auto-retrying
    Clear,     // not blocked, or recovered
}

/// Scan the transcript tail: take the last relevant signal. A successful response (output_tokens) means recovery.
/// When quota/throttled the session is blocked and hooks stop firing, so the server scans actively, not relying on adapters.
pub(crate) fn transcript_limit(path: &str) -> Blocked {
    use std::io::{Read, Seek, SeekFrom};
    const TAIL: u64 = 128 * 1024;
    let mut f = match fs::File::open(path) {
        Ok(f) => f,
        Err(_) => return Blocked::Clear,
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    if f.seek(SeekFrom::Start(len.saturating_sub(TAIL))).is_err() {
        return Blocked::Clear;
    }
    let mut buf = String::new();
    if f.read_to_string(&mut buf).is_err() {
        return Blocked::Clear;
    }
    let mut state = Blocked::Clear;
    for line in buf.lines() {
        let low = line.to_lowercase();
        if line.contains("\"output_tokens\"") {
            state = Blocked::Clear; // a successful response -> recovered
        }
        if !low.replace(' ', "").contains("\"isapierrormessage\":true") {
            continue;
        }
        let throttle = low.contains("temporarily")
            || low.contains("overloaded")
            || low.contains("rate limit")
            || low.contains("429");
        let usage_limit = low.contains("usage limit")
            || low.contains("session limit")
            || low.contains("limit reached")
            || low.contains("quota")
            || line.contains("配额"); // also match Chinese-locale quota errors
        if usage_limit {
            // only label the kind when the message says so; otherwise neutral "quota", don't guess
            let reset = parse_reset_time(line);
            let kind = if low.contains("weekly") || low.contains("this week") {
                "weekly"
            } else if low.contains("session limit") || reset_looks_like_clock(reset.as_ref()) {
                "session"
            } else {
                "quota"
            };
            state = Blocked::Quota { kind, reset, at: line_timestamp(line) };
        } else if throttle {
            state = Blocked::Throttled;
        }
    }
    state
}

#[derive(Debug, Deserialize)]
pub struct IncomingEvent {
    pub tool_id: String,
    pub event_type: String,
    #[serde(default)]
    pub workspace: Option<String>,
    #[allow(dead_code)] // spec field the UI doesn't consume yet; kept for adapter-event compatibility
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub tokens: Option<u64>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub transcript_path: Option<String>,
    #[serde(default)]
    pub quota_reset: Option<String>,
    #[serde(default)]
    pub timestamp: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ToolView {
    pub tool_id: String,
    pub tool_name: String,
    pub status: String,
    pub updated_at: String,
    /// Quota exhaustion is a tool-level state (the whole account hit its limit, not a single task).
    /// When Some("session|9:30pm"), the frontend hides all this tool's tasks and shows one red quota row.
    pub quota: Option<String>,
    /// Live quota usage (currently Codex only, parsed from rollout rate_limits). The frontend shows a
    /// warning when a window is close to its limit. None when unknown.
    pub quota_usage: Option<QuotaUsage>,
}

/// A tool's rate-limit usage across its windows. Each AI has different ones, and a tool only
/// fills in the windows its plan actually has — a missing window is `used = 0, reset = 0`, which
/// readers treat as "no such number" rather than "0% used":
///   Claude Code — 5h + weekly     (userscript ← claude.ai usage API)
///   Codex       — normal + Spark  (stored in legacy h5 + weekly compatibility slots)
///   Cursor      — monthly         (userscript ← cursor.com get-current-period-usage;
///                                  the plan is billed monthly, so its limit is the billing cycle)
/// `*_used` is the percent used (0-100); `*_reset` is the epoch-seconds reset time.
///
/// Persisted (quota.json): this is a resident value, not live state. It arrives irregularly —
/// Codex only while a rollout is being written, Claude only while the browser userscript syncs —
/// so dropping it on restart would blank the board until the next sync happens to land. Each
/// window carries its own reset epoch, so a restored reading stays truthful until that moment
/// passes, and readers hide a window once its reset is behind them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AdditionalQuotaLimit {
    pub id: String,
    pub label: String,
    pub used: f64,
    pub reset: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ResetCreditCard {
    pub granted_at: i64,
    pub expires_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct QuotaUsage {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reset_credit_cards: Vec<ResetCreditCard>,
    /// Independent constraints that cannot fit the legacy hardware summary slots.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_limits: Vec<AdditionalQuotaLimit>,
    #[serde(default)]
    pub limits_updated_at: i64,
    pub h5_used: f64,
    pub h5_reset: i64,
    pub week_used: f64,
    pub week_reset: i64,
    /// Monthly window (Cursor's billing cycle). Defaulted so quota.json written before this
    /// window existed, and reports from older nodes, still deserialize.
    #[serde(default)]
    pub month_used: f64,
    #[serde(default)]
    pub month_reset: i64,
    /// Tokens burned inside the CURRENT window, counted on THIS node from the same session
    /// deltas the day/month ledger uses. The store owns these numbers: a quota reading pushed
    /// by a watcher/userscript never carries them, and `set_quota_usage` re-attaches the count
    /// while the reset moment is unchanged (same window) or zeroes it when the window rolled.
    /// Readers sum the field across nodes — each machine only counts its own burn.
    #[serde(default)]
    pub h5_tokens: u64,
    #[serde(default)]
    pub week_tokens: u64,
    #[serde(default)]
    pub month_tokens: u64,
    /// A browser userscript has sampled this account-level reading from the provider website.
    /// Such a reading includes other computers/cloud work and therefore outranks the local
    /// rollout watcher until its window expires. Persisted and relayed so restarts do not
    /// immediately replace it with one machine's older view.
    #[serde(default)]
    pub authoritative: bool,
    /// Provider-side account extras sampled by the browser userscripts. Claude labels the
    /// component grants as "Promotional credit"; older quota.json files used the inaccurate
    /// `current_balance` name, which remains a read-only migration alias.
    #[serde(
        default,
        alias = "current_balance",
        skip_serializing_if = "Option::is_none"
    )]
    pub promotional_credit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_credits: Option<u32>,
    /// Provider-reported cumulative number of reset credits granted to this account.
    /// Unlike the currently available count and its expiry, this fact does not expire with a window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_credits_total_earned: Option<u32>,
    #[serde(default)]
    pub reset_credits_expire_at: i64,
    /// Last successful provider-side extras sample. Promotional-credit-only readings are retained
    /// for one day across restarts; reset credits additionally remain valid until their own expiry.
    #[serde(default)]
    pub extras_updated_at: i64,
}

#[derive(Debug, Clone)]
struct TaskEntry {
    task_id: String,
    tool_id: String,
    session_id: Option<String>,
    workspace: String,
    title: String,
    summary: String,
    visible_status: String,
    tokens: Option<u64>,
    transcript_path: Option<String>,
    quota_reset: Option<String>, // when paused: "session|9:30pm" / "weekly|<reset>"
    updated_at: String,
    started: Instant,
    last_event: Instant,
    done_at: Option<Instant>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TaskView {
    pub task_id: String,
    pub tool_id: String,
    pub workspace: String,
    pub title: String,
    pub summary: String,
    pub visible_status: String,
    pub elapsed_seconds: u64,
    pub tokens: Option<u64>,
    pub quota_reset: Option<String>,
    pub updated_at: String,
}

pub(crate) fn display_name(tool_id: &str) -> String {
    match tool_id {
        "claude_code" => "Claude Code".to_string(),
        "codex" => "ChatGPT".to_string(),
        "cursor" => "Grok Build".to_string(),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        }
    }
}

const VALID_STATUSES: [&str; 5] = ["running", "waiting", "error", "done_event", "paused"];

/// Throttle interval for the quota scan (reads the file tail) — heavier than the mtime heartbeat, no need to run every request.
const LIMIT_SCAN_INTERVAL: Duration = Duration::from_secs(5);

/// 窗口 token 计数的落盘节流，对齐 usage.rs 的 SAVE_INTERVAL：都是流水账，丢尾巴不要紧。
const QUOTA_TOKENS_SAVE_INTERVAL: Duration = Duration::from_secs(15);

fn quota_path(dir: &Path) -> PathBuf {
    dir.join("quota.json")
}

fn now_epoch() -> i64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Restore persisted quota readings, dropping any whose windows have all already reset — a
/// reading with no window still ahead of us describes something that no longer exists, and
/// showing it after a long shutdown would be a lie rather than a stale truth.
///
/// Every window a tool HAS must be checked here, not just some: Cursor only has the monthly one
/// (its 5h/weekly are 0 by nature), so testing 5h/weekly alone would throw its reading away on
/// every restart — the exact bug this whole persistence change exists to prevent.
fn load_quota(dir: &Path) -> HashMap<String, QuotaUsage> {
    let mut map: HashMap<String, QuotaUsage> = fs::read_to_string(quota_path(dir))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let now = now_epoch();
    let alive = |reset: i64| reset > 0 && reset > now;
    map.retain(|_, q| {
        q.additional_limits.retain(|limit| {
            q.limits_updated_at >= now - 3600 && (limit.reset == 0 || alive(limit.reset))
        });
        alive(q.h5_reset)
            || alive(q.week_reset)
            || alive(q.month_reset)
            || alive(q.reset_credits_expire_at)
            || q.reset_credits_total_earned.is_some()
            || !q.additional_limits.is_empty()
            || (q.extras_updated_at > 0 && q.extras_updated_at >= now - 24 * 60 * 60)
    });
    map
}

fn save_quota(dir: &Path, map: &HashMap<String, QuotaUsage>) {
    let _ = fs::create_dir_all(dir);
    if let Ok(s) = serde_json::to_string_pretty(map) {
        let _ = fs::write(quota_path(dir), s);
    }
}

pub struct Store {
    tools: HashMap<String, ToolView>,
    sessions: HashMap<String, HashSet<String>>, // tool_id -> active sessions
    tasks: HashMap<String, TaskEntry>,
    network: &'static str, // ok / flaky / down, updated by the net probe thread
    last_limit_scan: Instant,
    quota_usage: HashMap<String, QuotaUsage>, // tool_id -> window usage (Codex rollout / Claude userscript)
    /// 配额落盘目录。None = 纯内存（测试用）；attach_usage 之后才从盘上载入并落盘。
    quota_dir: Option<PathBuf>,
    /// 窗口 token 计数有未落盘的增量。token 增量每几秒就来一次，不能像配额百分比那样每次都写盘，
    /// 走和 usage.json 一样的节流；丢最后十几秒的计数无所谓。
    quota_tokens_dirty: bool,
    last_quota_save: Option<Instant>,
    /// 日/月 token 累计。默认纯内存（测试用）；attach_usage 之后才从盘上载入并落盘。
    pub usage: Usage,
}

impl Store {
    pub fn new() -> Self {
        Store {
            tools: HashMap::new(),
            sessions: HashMap::new(),
            tasks: HashMap::new(),
            network: "ok",
            // subtract one interval so the first call scans immediately
            last_limit_scan: Instant::now() - LIMIT_SCAN_INTERVAL,
            quota_usage: HashMap::new(),
            quota_dir: None,
            quota_tokens_dirty: false,
            last_quota_save: None,
            usage: Usage::default(),
        }
    }

    /// 挂上持久化的用量账本 + 配额水位（启动时调用一次，dir = 应用配置目录）。
    pub fn attach_usage(&mut self, dir: &std::path::Path) {
        self.usage = Usage::load(dir);
        self.quota_dir = Some(dir.to_path_buf());
        self.quota_usage = load_quota(dir);
    }

    /// 记一个工具某会话的累计 token（Codex rollout 走这条；hook 事件走 apply）。
    pub fn record_tokens_model(
        &mut self,
        tool_id: &str,
        session: &str,
        session_total: u64,
        model: Option<&str>,
    ) {
        let delta = self
            .usage
            .record_model(tool_id, session, session_total, model);
        self.add_window_tokens(tool_id, delta, model);
    }

    /// Fold a freshly counted token delta into every quota window of this tool that is still
    /// open (reset moment known and ahead of us). Without an anchor we cannot say which window
    /// the tokens belong to, so they are deliberately left out rather than guessed into one.
    fn add_window_tokens(&mut self, tool_id: &str, delta: u64, model: Option<&str>) {
        if delta > 0 {
            if let Some(q) = self.quota_usage.get_mut(tool_id) {
                let now = now_epoch();
                let mut touched = false;
                // Codex's normal and Spark quotas are independent model pools. Known normal
                // models burn only the normal slot; GPT-5.3-Codex-Spark burns only the Spark
                // slot. Unknown/legacy model names retain the old both-windows fallback.
                let known_codex_model = tool_id == "codex" && model.is_some();
                let spark_model = known_codex_model
                    && model.is_some_and(|name| name.to_ascii_lowercase().contains("spark"));
                if q.h5_reset > now && (!known_codex_model || !spark_model) {
                    q.h5_tokens += delta;
                    touched = true;
                }
                if q.week_reset > now && (!known_codex_model || spark_model) {
                    q.week_tokens += delta;
                    touched = true;
                }
                if q.month_reset > now {
                    q.month_tokens += delta;
                    touched = true;
                }
                if touched {
                    self.quota_tokens_dirty = true;
                }
            }
        }
        self.maybe_save_quota();
    }

    /// 节流版 quota.json 落盘，只为窗口 token 计数存在（配额百分比变化仍走 set_quota_usage 的立即写）。
    fn maybe_save_quota(&mut self) {
        if !self.quota_tokens_dirty {
            return;
        }
        let Some(dir) = &self.quota_dir else { return };
        if let Some(t) = self.last_quota_save {
            if t.elapsed() < QUOTA_TOKENS_SAVE_INTERVAL {
                return;
            }
        }
        save_quota(dir, &self.quota_usage);
        self.quota_tokens_dirty = false;
        self.last_quota_save = Some(Instant::now());
    }

    /// Record a tool's rate-limit usage (Codex rollout watcher / Claude userscript). None clears it.
    /// Writes through to disk only on a real change — callers re-report the same reading every few
    /// seconds, and that must not turn into a disk write every few seconds.
    pub fn set_quota_usage(&mut self, tool_id: &str, usage: Option<QuotaUsage>) {
        // Window token counters are owned by this store (add_window_tokens), never by the caller:
        // an unchanged reset means the same window is still running, so the count carries over;
        // a different reset means a new window, whose burn starts at 0 again.
        let usage = usage.map(|mut u| {
            let old = self.quota_usage.get(tool_id);
            let carry = |same: bool, kept: u64| if same { kept } else { 0 };
            u.h5_tokens = carry(old.is_some_and(|o| o.h5_reset == u.h5_reset), old.map_or(0, |o| o.h5_tokens));
            u.week_tokens = carry(old.is_some_and(|o| o.week_reset == u.week_reset), old.map_or(0, |o| o.week_tokens));
            u.month_tokens = carry(old.is_some_and(|o| o.month_reset == u.month_reset), old.map_or(0, |o| o.month_tokens));
            u
        });
        let changed = match usage {
            Some(u) => {
                let same = self.quota_usage.get(tool_id) == Some(&u);
                if !same {
                    self.quota_usage.insert(tool_id.to_string(), u);
                }
                !same
            }
            None => self.quota_usage.remove(tool_id).is_some(),
        };
        if changed {
            if let Some(dir) = &self.quota_dir {
                save_quota(dir, &self.quota_usage);
                // The whole map just hit the disk, so any pending token deltas went with it.
                self.quota_tokens_dirty = false;
                self.last_quota_save = Some(Instant::now());
            }
        }
    }

    /// Local watcher fallback for providers that also have an account-level browser snapshot.
    /// Once a still-live authoritative reading exists, a local rollout may keep contributing
    /// token deltas but must not replace the provider-wide percentage/reset pair.
    pub fn set_quota_usage_fallback(&mut self, tool_id: &str, usage: QuotaUsage) {
        let now = now_epoch();
        // ChatGPT's browser source owns every window it reports. A partial provider response is
        // merged by the endpoint, so either still-live window keeps the account snapshot intact.
        let authoritative_alive = self
            .quota_usage
            .get(tool_id)
            .is_some_and(|q| q.authoritative && (q.h5_reset > now || q.week_reset > now));
        if !authoritative_alive {
            let mut usage = usage;
            if let Some(provider) = self.quota_usage.get(tool_id) {
                if provider.limits_updated_at > now - 3600 {
                    usage.additional_limits = provider.additional_limits.clone();
                    usage.limits_updated_at = provider.limits_updated_at;
                }
                // Normal and Spark are sampled from different Codex sessions. A scan that sees
                // only one must not erase the other still-live independent limit.
                if usage.h5_reset <= 0 && provider.h5_reset > now {
                    usage.h5_used = provider.h5_used;
                    usage.h5_reset = provider.h5_reset;
                }
                if usage.week_reset <= 0 && provider.week_reset > now {
                    usage.week_used = provider.week_used;
                    usage.week_reset = provider.week_reset;
                }
                // A rollout fallback only owns quota windows. Account extras come from the
                // browser and must survive local activity, even when the browser did not return
                // a usable weekly window in the same sample.
                let extras_fresh =
                    provider.extras_updated_at > 0
                        && provider.extras_updated_at >= now - 24 * 60 * 60;
                if extras_fresh {
                    usage.promotional_credit = provider.promotional_credit.clone();
                }
                // The cumulative provider fact does not expire with a quota window. Carry the last
                // reading through a local rollout fallback even if the browser has not refreshed.
                usage.reset_credits_total_earned = provider.reset_credits_total_earned;
                let reset_credits_live =
                    provider.reset_credits_expire_at > now
                        || (provider.reset_credits_expire_at <= 0 && extras_fresh);
                if reset_credits_live {
                    usage.reset_credit_cards = provider.reset_credit_cards.clone();
                    usage.reset_credits = provider.reset_credits;
                    usage.reset_credits_expire_at = provider.reset_credits_expire_at;
                }
                if usage.promotional_credit.is_some()
                    || usage.reset_credits.is_some()
                    || usage.reset_credits_total_earned.is_some()
                {
                    usage.extras_updated_at = provider.extras_updated_at;
                }
            }
            self.set_quota_usage(tool_id, Some(usage));
        }
    }

    /// Authoritatively set a tool's window token counts from an external snapshot, overwriting
    /// whatever set_quota_usage's carry produced. Cursor is the only user: its per-window tokens
    /// come from the cloud (the userscript sums the billing cycle), not from local deltas the way
    /// add_window_tokens accumulates them for Claude/Codex — so it must overwrite, not add.
    /// Call AFTER set_quota_usage (which creates the window with its reset). No-op if the tool has
    /// no quota reading yet, or the value is unchanged. Persists on a real change.
    pub fn set_window_tokens(&mut self, tool_id: &str, month_tokens: u64) {
        let changed = match self.quota_usage.get_mut(tool_id) {
            Some(q) if q.month_tokens != month_tokens => {
                q.month_tokens = month_tokens;
                true
            }
            _ => false,
        };
        if changed {
            if let Some(dir) = &self.quota_dir {
                save_quota(dir, &self.quota_usage);
                self.quota_tokens_dirty = false;
                self.last_quota_save = Some(Instant::now());
            }
        }
    }

    fn ensure_tool(&mut self, tool_id: &str, ts: &str) {
        let entry = self
            .tools
            .entry(tool_id.to_string())
            .or_insert_with(|| ToolView {
                tool_id: tool_id.to_string(),
                tool_name: display_name(tool_id),
                status: "connected".to_string(),
                updated_at: ts.to_string(),
                quota: None, // computed dynamically from tasks in tools_snapshot; placeholder here
                quota_usage: None, // filled from the quota_usage map in tools_snapshot
            });
        entry.status = "connected".to_string();
        entry.updated_at = ts.to_string();
    }

    pub fn apply(&mut self, ev: IncomingEvent) {
        let ts = ev.timestamp.clone().unwrap_or_default();
        // 任何带 tokens 的事件都进日/月累计。adapter 报的是「这个会话累计用了多少」，
        // usage 内部按会话记水位、只折算增量，所以同一会话反复上报不会重复计数。
        if let (Some(total), Some(sid)) = (
            ev.tokens,
            ev.session_id.as_deref().or(ev.task_id.as_deref()),
        ) {
            let delta = self
                .usage
                .record_model(&ev.tool_id, sid, total, ev.model.as_deref());
            self.add_window_tokens(&ev.tool_id, delta, ev.model.as_deref());
        }
        match ev.event_type.as_str() {
            "tool_connected" => {
                self.ensure_tool(&ev.tool_id, &ts);
                if let Some(sid) = &ev.session_id {
                    self.sessions
                        .entry(ev.tool_id.clone())
                        .or_default()
                        .insert(sid.clone());
                }
            }
            "tool_disconnected" => match &ev.session_id {
                Some(sid) => {
                    let remaining = {
                        let set = self.sessions.entry(ev.tool_id.clone()).or_default();
                        set.remove(sid);
                        set.len()
                    };
                    self.tasks
                        .retain(|_, t| t.session_id.as_deref() != Some(sid.as_str()));
                    if remaining == 0 {
                        self.tools.remove(&ev.tool_id);
                        self.sessions.remove(&ev.tool_id);
                    }
                }
                None => {
                    self.tools.remove(&ev.tool_id);
                    self.sessions.remove(&ev.tool_id);
                    self.tasks.retain(|_, t| t.tool_id != ev.tool_id);
                }
            },
            "task_started" | "task_update" | "task_waiting" | "task_error" | "task_done" => {
                // a task event implies the tool is online (fallback when the adapter forgets tool_connected)
                self.ensure_tool(&ev.tool_id, &ts);
                let Some(key) = ev.task_id.clone().or_else(|| ev.session_id.clone()) else {
                    return; // can't locate the task, drop it
                };
                let task = self.tasks.entry(key.clone()).or_insert_with(|| TaskEntry {
                    task_id: key.clone(),
                    tool_id: ev.tool_id.clone(),
                    session_id: ev.session_id.clone(),
                    workspace: ev.workspace.clone().unwrap_or_default(),
                    title: ev.workspace.clone().unwrap_or_else(|| key.clone()),
                    summary: String::new(),
                    visible_status: "running".to_string(),
                    tokens: None,
                    transcript_path: ev.transcript_path.clone(),
                    quota_reset: None,
                    updated_at: ts.clone(),
                    started: Instant::now(),
                    last_event: Instant::now(),
                    done_at: None,
                });
                if let Some(ws) = &ev.workspace {
                    if !ws.is_empty() {
                        task.workspace = ws.clone();
                    }
                }
                if let Some(msg) = &ev.message {
                    task.summary = msg.clone();
                }
                if let Some(tk) = ev.tokens {
                    task.tokens = Some(tk);
                }
                if ev.transcript_path.is_some() {
                    task.transcript_path = ev.transcript_path.clone();
                }
                if ev.quota_reset.is_some() {
                    task.quota_reset = ev.quota_reset.clone();
                }
                task.updated_at = ts.clone();
                task.last_event = Instant::now();
                match ev.event_type.as_str() {
                    "task_started" => {
                        task.visible_status = "running".to_string();
                        task.started = Instant::now();
                        task.done_at = None;
                    }
                    "task_update" => {
                        if let Some(s) = &ev.status {
                            if VALID_STATUSES.contains(&s.as_str()) {
                                task.visible_status = s.clone();
                            }
                        }
                    }
                    "task_waiting" => task.visible_status = "waiting".to_string(),
                    "task_error" => task.visible_status = "error".to_string(),
                    "task_done" => {
                        task.visible_status = "done_event".to_string();
                        task.done_at = Some(Instant::now());
                    }
                    _ => {}
                }
            }
            _ => {} // ignore unknown event types
        }
    }

    /// Heartbeat + quota detection: scan each task's transcript.
    /// - file written recently -> refresh last_event (alive-but-silent isn't lost)
    /// - an active usage limit in the tail -> flip to paused (no hook needed; hooks don't fire when quota-blocked)
    pub fn refresh_liveness(&mut self) {
        // the quota scan is heavier (reads the file tail), throttled to once every 5s
        let now = Instant::now();
        let do_limit_scan = now.saturating_duration_since(self.last_limit_scan) >= LIMIT_SCAN_INTERVAL;
        if do_limit_scan {
            self.last_limit_scan = now;
        }
        let mut reset_passed: Vec<String> = Vec::new();
        for (id, t) in self.tasks.iter_mut() {
            if t.done_at.is_some() {
                continue;
            }
            let Some(path) = t.transcript_path.clone() else {
                continue;
            };
            // heartbeat (mtime, lightweight) runs every time
            if transcript_recent(&path, RUNNING_STALE_TTL) {
                t.last_event = now;
            }
            // quota/throttle flip (reads the file, heavier) is throttled; bidirectional: blocked -> paused, cleared -> running
            if do_limit_scan {
                let blocked = transcript_limit(&path);
                // all display text (quota/throttle/recovery) is localized on the frontend by status; the backend sends only
                // status semantics + quota_reset ("kind|reset", for the frontend to compute the countdown / absolute reset time), no hardcoded summary.
                match (t.visible_status.as_str(), &blocked) {
                    ("running" | "waiting" | "paused", Blocked::Quota { kind, reset, at }) => {
                        let reset_txt = reset.clone().unwrap_or_default();
                        if quota_reset_passed(&path, &reset_txt, *at) {
                            // the stated reset moment passed while the tail stayed frozen: the block
                            // is over and the session is simply idle — reclaim a paused row rather
                            // than letting the countdown run past its own reset; never (re)pause
                            // from an expired limit message.
                            if t.visible_status == "paused" {
                                reset_passed.push(id.clone());
                            }
                        } else {
                            let hint = format!("{kind}|{reset_txt}");
                            t.visible_status = "paused".to_string();
                            t.summary = String::new();
                            t.quota_reset = Some(hint);
                        }
                    }
                    ("running" | "waiting" | "paused", Blocked::Throttled) => {
                        t.visible_status = "paused".to_string();
                        t.summary = String::new();
                        t.quota_reset = None;
                    }
                    // paused but cleared and the session is still active -> back to running (don't get stuck)
                    ("paused", Blocked::Clear) if transcript_recent(&path, RUNNING_STALE_TTL) => {
                        t.visible_status = "running".to_string();
                        t.summary = String::new();
                        t.quota_reset = None;
                    }
                    _ => {}
                }
            }
        }
        for id in reset_passed {
            self.tasks.remove(&id);
        }
    }

    pub fn purge(&mut self, now: Instant) {
        self.tasks.retain(|_, t| match t.done_at {
            Some(done) => now.saturating_duration_since(done) < DONE_TTL,
            None => true,
        });
        if self.network != "ok" {
            return; // when offline/flaky, events naturally stop; don't misjudge silence as lost
        }
        // remove once silent past the reclaim threshold (error needs user handling, not auto-cleared; paused is a known pause, relaxed to 3h)
        self.tasks.retain(|_, t| {
            let silence = now.saturating_duration_since(t.last_event);
            match t.visible_status.as_str() {
                "error" => true,
                "paused" => silence < PAUSED_REMOVE_TTL,
                _ => silence < REMOVE_TTL,
            }
        });
        // A running task gone silent means the session is idle — waiting for the user's next input.
        // (Claude Code doesn't write the transcript while sitting at a prompt / a question.) So show
        // it as waiting, not "lost": if the process had actually died, the watcher would remove the
        // tool. paused is a known-reason pause (quota), left as-is.
        for t in self.tasks.values_mut() {
            if t.visible_status == "running"
                && now.saturating_duration_since(t.last_event) >= RUNNING_STALE_TTL
            {
                t.visible_status = "waiting".to_string();
                t.summary = String::new();
            }
        }
    }

    /// Menu-bar progress: take the top `max` task statuses by priority (for drawing the tray rings).
    /// A quota-exhausted tool collapses into a single "quota" (red ring); its tasks aren't expanded — matching the widget.
    pub fn menubar_top_statuses(&self, max: usize) -> Vec<String> {
        const ORDER: [&str; 7] = [
            "error", "quota", "waiting", "paused", "running", "stale", "done_event",
        ];
        let quota_tools: HashSet<String> = self.quota_by_tool().into_keys().collect();
        let mut v: Vec<String> = quota_tools.iter().map(|_| "quota".to_string()).collect();
        for t in self.tasks.values() {
            if quota_tools.contains(&t.tool_id) {
                continue; // a quota tool's tasks fold into the single quota ring above
            }
            v.push(t.visible_status.clone());
        }
        v.sort_by_key(|s| ORDER.iter().position(|o| *o == s.as_str()).unwrap_or(99));
        v.truncate(max);
        v
    }

    pub fn set_network(&mut self, status: &'static str) {
        self.network = status;
    }

    pub fn network(&self) -> &'static str {
        self.network
    }

    /// Tool-level quota: any session paused with a quota_reset (a real quota, not a transient throttle) -> the whole tool is exhausted.
    /// Multiple sessions share one account's limit, so taking the first matching reset hint is enough.
    fn quota_by_tool(&self) -> HashMap<String, String> {
        let mut q: HashMap<String, String> = HashMap::new();
        for t in self.tasks.values() {
            if t.visible_status == "paused" {
                if let Some(hint) = &t.quota_reset {
                    q.entry(t.tool_id.clone()).or_insert_with(|| hint.clone());
                }
            }
        }
        q
    }

    /// One tool's stored quota reading, for sources that can only see SOME windows and must
    /// merge rather than overwrite (see the Claude handler in server.rs).
    pub fn quota_usage_for(&self, tool_id: &str) -> Option<QuotaUsage> {
        self.quota_usage.get(tool_id).cloned()
    }

    /// Every tool's quota reading, keyed by tool_id — independent of whether that tool is
    /// currently connected. `tools_snapshot` only lists tools that are running right now, but a
    /// quota (like the token ledger) is a resident value: Codex's Spark percentage doesn't stop
    /// existing because Codex isn't open. Readers that show resident values use this.
    pub fn quota_usage_snapshot(&self) -> HashMap<String, QuotaUsage> {
        self.quota_usage.clone()
    }

    pub fn tools_snapshot(&self) -> Vec<ToolView> {
        let quota = self.quota_by_tool();
        let mut v: Vec<ToolView> = self
            .tools
            .values()
            .cloned()
            .map(|mut tv| {
                tv.quota = quota.get(&tv.tool_id).cloned();
                tv.quota_usage = self.quota_usage.get(&tv.tool_id).cloned();
                tv
            })
            .collect();
        v.sort_by(|a, b| a.tool_id.cmp(&b.tool_id));
        v
    }

    pub fn tasks_snapshot(&self, now: Instant) -> Vec<TaskView> {
        let mut entries: Vec<&TaskEntry> = self.tasks.values().collect();
        entries.sort_by(|a, b| a.tool_id.cmp(&b.tool_id).then(a.started.cmp(&b.started)));
        entries
            .iter()
            .map(|t| TaskView {
                task_id: t.task_id.clone(),
                tool_id: t.tool_id.clone(),
                workspace: t.workspace.clone(),
                title: t.title.clone(),
                summary: t.summary.clone(),
                visible_status: t.visible_status.clone(),
                elapsed_seconds: now.saturating_duration_since(t.started).as_secs(),
                tokens: t.tokens,
                quota_reset: t.quota_reset.clone(),
                updated_at: t.updated_at.clone(),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {

    fn qu(h5: f64, h5_reset: i64, week: f64, week_reset: i64) -> QuotaUsage {
        QuotaUsage { h5_used: h5, h5_reset, week_used: week, week_reset, ..Default::default() }
    }

    /// Cursor's shape: a monthly window only (billed monthly), no 5h/weekly.
    fn qu_month(month: f64, month_reset: i64) -> QuotaUsage {
        QuotaUsage { month_used: month, month_reset, ..Default::default() }
    }

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("aistatus-quota-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// The blank-board bug: a quota reading arrives irregularly (Codex only while a rollout is
    /// written, Claude only while the browser syncs), so losing it on restart left the board
    /// empty until the next sync happened to land.
    #[test]
    fn quota_survives_a_restart() {
        let dir = temp_dir("restart");
        let future = now_epoch() + 3600;
        {
            let mut s = Store::new();
            s.attach_usage(&dir);
            s.set_quota_usage("codex", Some(qu(62.5, future, 41.0, future + 86400)));
        }
        let mut fresh = Store::new();
        fresh.attach_usage(&dir);
        let got = fresh.quota_usage_snapshot();
        assert_eq!(got.get("codex"), Some(&qu(62.5, future, 41.0, future + 86400)));
        let _ = fs::remove_dir_all(&dir);
    }

    /// A reading whose windows have both already reset describes a window that no longer exists;
    /// restoring it after a long shutdown would be a lie, not a stale truth.
    #[test]
    fn quota_expired_windows_are_not_restored() {
        let dir = temp_dir("expired");
        let past = now_epoch() - 3600;
        {
            let mut s = Store::new();
            s.attach_usage(&dir);
            s.set_quota_usage("codex", Some(qu(62.5, past, 41.0, past)));
        }
        let mut fresh = Store::new();
        fresh.attach_usage(&dir);
        assert!(fresh.quota_usage_snapshot().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    /// One window still live is enough to keep the reading.
    #[test]
    fn quota_keeps_a_reading_while_any_window_lives() {
        let dir = temp_dir("partial");
        let (past, future) = (now_epoch() - 3600, now_epoch() + 86400);
        {
            let mut s = Store::new();
            s.attach_usage(&dir);
            s.set_quota_usage("codex", Some(qu(62.5, past, 41.0, future)));
        }
        let mut fresh = Store::new();
        fresh.attach_usage(&dir);
        assert!(fresh.quota_usage_snapshot().contains_key("codex"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn independent_only_limits_survive_restart_but_stale_limits_do_not() {
        let dir = temp_dir("independent-limits");
        let mut q = QuotaUsage {
            additional_limits: vec![AdditionalQuotaLimit { id: "other_models".into(), label: "Other Models".into(), used: 27.5, reset: 0 }],
            limits_updated_at: now_epoch(),
            ..Default::default()
        };
        save_quota(&dir, &HashMap::from([("cursor".to_string(), q.clone())]));
        assert_eq!(load_quota(&dir).get("cursor").unwrap().additional_limits, q.additional_limits);
        q.limits_updated_at = now_epoch() - 3601;
        save_quota(&dir, &HashMap::from([("cursor".to_string(), q)]));
        assert!(load_quota(&dir).is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn provider_wide_quota_blocks_local_fallback_until_the_window_expires() {
        let future = now_epoch() + 86400;
        let mut s = Store::new();
        let mut web = qu(0.0, 0, 32.0, future);
        web.authoritative = true;
        s.set_quota_usage("codex", Some(web));
        s.set_quota_usage_fallback("codex", qu(0.0, 0, 91.0, future));
        assert_eq!(s.quota_usage_snapshot()["codex"].week_used, 32.0);

        let mut expired = s.quota_usage_snapshot()["codex"].clone();
        expired.week_reset = now_epoch() - 1;
        s.set_quota_usage("codex", Some(expired));
        s.set_quota_usage_fallback("codex", qu(0.0, 0, 47.0, future + 86400));
        let got = &s.quota_usage_snapshot()["codex"];
        assert_eq!(got.week_used, 47.0);
        assert!(!got.authoritative);
    }

    #[test]
    fn provider_wide_h5_also_blocks_local_fallback_while_live() {
        let future = now_epoch() + 3600;
        let mut s = Store::new();
        let mut web = qu(40.0, future, 0.0, 0);
        web.authoritative = true;
        s.set_quota_usage("codex", Some(web));
        s.set_quota_usage_fallback("codex", qu(91.0, future, 47.0, future + 86400));
        let got = &s.quota_usage_snapshot()["codex"];
        assert_eq!(got.h5_used, 40.0);
        assert_eq!(got.week_used, 0.0);
    }

    #[test]
    fn local_fallback_keeps_live_browser_reset_credits() {
        let now = now_epoch();
        let future = now + 14 * 86400;
        let mut s = Store::new();
        let mut browser = qu(0.0, 0, 0.0, 0);
        browser.reset_credits = Some(2);
        browser.reset_credits_total_earned = Some(7);
        browser.reset_credits_expire_at = future;
        browser.extras_updated_at = now;
        s.set_quota_usage("codex", Some(browser));

        s.set_quota_usage_fallback("codex", qu(0.0, 0, 47.0, future));
        let got = &s.quota_usage_snapshot()["codex"];
        assert_eq!(got.week_used, 47.0, "local weekly fallback should still update");
        assert_eq!(
            got.reset_credits,
            Some(2),
            "local rollout must not erase browser reset credits"
        );
        assert_eq!(got.reset_credits_total_earned, Some(7));
        assert_eq!(got.reset_credits_expire_at, future);
        assert_eq!(got.extras_updated_at, now);
    }

    #[test]
    fn cumulative_reset_grants_survive_restart_without_a_live_window() {
        let dir = temp_dir("reset-grants");
        {
            let mut s = Store::new();
            s.attach_usage(&dir);
            s.set_quota_usage(
                "codex",
                Some(QuotaUsage {
                    reset_credits_total_earned: Some(7),
                    extras_updated_at: now_epoch(),
                    ..Default::default()
                }),
            );
        }
        let mut fresh = Store::new();
        fresh.attach_usage(&dir);
        assert_eq!(
            fresh.quota_usage_snapshot()["codex"].reset_credits_total_earned,
            Some(7)
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// Clearing must reach the disk too, or the cleared value would come back on restart.
    #[test]
    fn quota_clear_is_persisted() {
        let dir = temp_dir("clear");
        let future = now_epoch() + 3600;
        {
            let mut s = Store::new();
            s.attach_usage(&dir);
            s.set_quota_usage("codex", Some(qu(10.0, future, 20.0, future)));
            s.set_quota_usage("codex", None);
        }
        let mut fresh = Store::new();
        fresh.attach_usage(&dir);
        assert!(fresh.quota_usage_snapshot().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    /// Callers re-report the same reading every few seconds; that must not rewrite the file
    /// every few seconds.
    #[test]
    fn quota_rewrites_only_on_a_real_change() {
        let dir = temp_dir("idempotent");
        let future = now_epoch() + 3600;
        let mut s = Store::new();
        s.attach_usage(&dir);
        s.set_quota_usage("codex", Some(qu(10.0, future, 20.0, future)));
        let first = fs::metadata(quota_path(&dir)).unwrap().modified().unwrap();
        std::thread::sleep(Duration::from_millis(20));
        s.set_quota_usage("codex", Some(qu(10.0, future, 20.0, future))); // same reading
        let second = fs::metadata(quota_path(&dir)).unwrap().modified().unwrap();
        assert_eq!(first, second, "unchanged reading rewrote the file");
        s.set_quota_usage("codex", Some(qu(11.0, future, 20.0, future))); // moved
        let third = fs::metadata(quota_path(&dir)).unwrap().modified().unwrap();
        assert!(third >= second);
        assert_eq!(s.quota_usage_snapshot()["codex"].h5_used, 11.0);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Cursor's monthly window survives a restart like the others, and is kept alive by its own
    /// reset — the 5h/weekly fields being 0 must not make it look expired.
    #[test]
    fn cursor_monthly_quota_survives_a_restart() {
        let dir = temp_dir("cursor-month");
        let cycle_end = now_epoch() + 14 * 86400;
        {
            let mut s = Store::new();
            s.attach_usage(&dir);
            s.set_quota_usage("cursor", Some(qu_month(43.0, cycle_end)));
        }
        let mut fresh = Store::new();
        fresh.attach_usage(&dir);
        let got = fresh.quota_usage_snapshot();
        assert_eq!(got.get("cursor"), Some(&qu_month(43.0, cycle_end)));
        let _ = fs::remove_dir_all(&dir);
    }

    /// quota.json written before the monthly window existed must still load (serde default).
    #[test]
    fn quota_json_without_month_still_loads() {
        let dir = temp_dir("legacy-json");
        let future = now_epoch() + 3600;
        fs::write(
            quota_path(&dir),
            format!(
                r#"{{"codex":{{"h5_used":62.5,"h5_reset":{future},"week_used":41.0,"week_reset":{future},"current_balance":"$88.00"}}}}"#
            ),
        )
        .unwrap();
        let mut s = Store::new();
        s.attach_usage(&dir);
        let got = s.quota_usage_snapshot();
        let codex = got.get("codex").expect("legacy reading dropped");
        assert_eq!(codex.h5_used, 62.5);
        assert_eq!(codex.month_used, 0.0); // no monthly window -> stays "no such number"
        assert_eq!(codex.month_reset, 0);
        assert_eq!(codex.promotional_credit.as_deref(), Some("$88.00"));
        let _ = fs::remove_dir_all(&dir);
    }

    /// A store with no directory attached (tests, first run before attach) must not panic.
    #[test]
    fn quota_without_a_dir_stays_in_memory() {
        let mut s = Store::new();
        s.set_quota_usage("codex", Some(qu(5.0, 1, 6.0, 2)));
        assert_eq!(s.quota_usage_snapshot().len(), 1);
    }

    /// Session deltas land only in windows that are open (reset known and ahead): a passed
    /// weekly reset must not keep collecting, and the first report only sets the watermark.
    #[test]
    fn window_tokens_count_deltas_into_open_windows_only() {
        let (future, past) = (now_epoch() + 3600, now_epoch() - 60);
        let mut s = Store::new();
        s.set_quota_usage("codex", Some(qu(10.0, future, 20.0, past)));
        s.record_tokens_model("codex", "s1", 1_000, None); // first sighting: baseline only
        s.record_tokens_model("codex", "s1", 4_000, None); // +3000
        let q = s.quota_usage_snapshot().remove("codex").unwrap();
        assert_eq!(q.h5_tokens, 3_000);
        assert_eq!(q.week_tokens, 0, "a passed window must not collect tokens");
    }

    /// Tokens for a tool with no known quota window go nowhere (no anchor to hang them on),
    /// and the day/month ledger still gets them.
    #[test]
    fn window_tokens_without_an_anchor_are_left_out() {
        let mut s = Store::new();
        s.record_tokens_model("codex", "s1", 1_000, None);
        s.record_tokens_model("codex", "s1", 2_000, None);
        assert!(s.quota_usage_snapshot().is_empty());
        let snap = s.usage.snapshot();
        assert_eq!(snap["tools"][0]["d"], 1_000);
    }

    /// A re-reported reading with the same reset is the same window still running: the counted
    /// tokens must survive it. A new reset means a new window, whose count starts over at 0 —
    /// per window, so a rolled 5h must not clear the still-running weekly count.
    #[test]
    fn window_tokens_carry_across_same_window_updates_and_reset_on_a_new_window() {
        let future = now_epoch() + 3600;
        let mut s = Store::new();
        s.set_quota_usage("codex", Some(qu(10.0, future, 20.0, future + 86400)));
        s.record_tokens_model("codex", "s1", 1_000, None);
        s.record_tokens_model("codex", "s1", 3_000, None); // +2000 into both windows
        s.set_quota_usage("codex", Some(qu(15.0, future, 22.0, future + 86400))); // same windows
        let q = s.quota_usage_snapshot().remove("codex").unwrap();
        assert_eq!((q.h5_tokens, q.week_tokens), (2_000, 2_000));

        s.set_quota_usage("codex", Some(qu(1.0, future + 7200, 23.0, future + 86400))); // 5h rolled
        let q = s.quota_usage_snapshot().remove("codex").unwrap();
        assert_eq!(q.h5_tokens, 0, "a new 5h window starts from zero");
        assert_eq!(q.week_tokens, 2_000, "the weekly window kept running");
    }

    /// Window token counts are part of the persisted reading: a restart mid-window must not
    /// forget what this machine already burned in it.
    #[test]
    fn window_tokens_survive_a_restart() {
        let dir = temp_dir("win-tokens");
        let future = now_epoch() + 3600;
        {
            let mut s = Store::new();
            s.attach_usage(&dir);
            s.set_quota_usage("codex", Some(qu(10.0, future, 20.0, future + 86400)));
            s.record_tokens_model("codex", "s1", 1_000, None);
            s.record_tokens_model("codex", "s1", 3_000, None); // +2000
            // a moved percentage flushes the map immediately, tokens included
            s.set_quota_usage("codex", Some(qu(11.0, future, 20.0, future + 86400)));
        }
        let mut fresh = Store::new();
        fresh.attach_usage(&dir);
        let q = fresh.quota_usage_snapshot().remove("codex").unwrap();
        assert_eq!((q.h5_tokens, q.week_tokens), (2_000, 2_000));
        let _ = fs::remove_dir_all(&dir);
    }

    /// The hook-event path (apply) feeds the same window counters as the rollout path.
    #[test]
    fn window_tokens_flow_from_hook_events_too() {
        let future = now_epoch() + 3600;
        let mut s = Store::new();
        s.set_quota_usage("claude_code", Some(qu(30.0, future, 40.0, future + 86400)));
        for total in [10_000u64, 25_000] {
            s.apply(IncomingEvent {
                tool_id: "claude_code".into(),
                event_type: "task_update".into(),
                workspace: None,
                cwd: None,
                session_id: Some("sess".into()),
                task_id: Some("t1".into()),
                status: Some("running".into()),
                message: None,
                tokens: Some(total),
                model: None,
                transcript_path: None,
                quota_reset: None,
                timestamp: Some("2026-07-18T10:00:00+08:00".into()),
            });
        }
        let q = s.quota_usage_snapshot().remove("claude_code").unwrap();
        assert_eq!((q.h5_tokens, q.week_tokens), (15_000, 15_000));
    }

    /// Cursor's window token is an authoritative cloud snapshot (the userscript sums the billing
    /// cycle), so set_window_tokens OVERWRITES — it never accumulates the way add_window_tokens
    /// does for Claude/Codex. It also no-ops before the cursor window exists, and survives a
    /// same-window percentage re-report (carry) until the next snapshot overwrites it.
    #[test]
    fn cursor_window_token_is_an_authoritative_overwrite() {
        let cycle_end = now_epoch() + 14 * 86400;
        let mut s = Store::new();
        // No cursor reading yet: nothing to attach the count to.
        s.set_window_tokens("cursor", 5_000);
        assert!(s.quota_usage_snapshot().get("cursor").is_none());

        s.set_quota_usage("cursor", Some(qu_month(43.0, cycle_end)));
        s.set_window_tokens("cursor", 5_000);
        assert_eq!(s.quota_usage_snapshot()["cursor"].month_tokens, 5_000);
        s.set_window_tokens("cursor", 8_000); // new snapshot replaces, not += 13_000
        assert_eq!(s.quota_usage_snapshot()["cursor"].month_tokens, 8_000);

        // Same cycle, only the percentage moved: the count carries, then the next snapshot wins.
        s.set_quota_usage("cursor", Some(qu_month(44.0, cycle_end)));
        assert_eq!(s.quota_usage_snapshot()["cursor"].month_tokens, 8_000);
        s.set_window_tokens("cursor", 9_500);
        assert_eq!(s.quota_usage_snapshot()["cursor"].month_tokens, 9_500);
    }
    use super::*;

    #[test]
    fn parse_reset_clock_formats() {
        assert_eq!(parse_reset_clock("9:30pm"), Some((21, 30)));
        assert_eq!(parse_reset_clock("3pm"), Some((15, 0)));
        assert_eq!(parse_reset_clock("15:40"), Some((15, 40)));
        assert_eq!(parse_reset_clock("12am"), Some((0, 0)));
        assert_eq!(parse_reset_clock("12pm"), Some((12, 0)));
        assert_eq!(parse_reset_clock("next Monday 9am"), None, "weekday text can't anchor");
        assert_eq!(parse_reset_clock(""), None);
        assert_eq!(parse_reset_clock("25:00"), None);
    }

    #[test]
    fn reset_target_anchored_at_detection_never_rolls_over() {
        use chrono::{DateTime, Local, TimeZone};
        let anchor: SystemTime = Local.with_ymd_and_hms(2026, 7, 8, 14, 0, 0).unwrap().into();
        // stated 2:50pm, seen at 14:00 -> today 14:50, even when checked long after
        let target: DateTime<Local> =
            DateTime::from(reset_target_after(anchor, "2:50pm").unwrap());
        assert_eq!(target, Local.with_ymd_and_hms(2026, 7, 8, 14, 50, 0).unwrap());
        // stated 2:50pm, seen at 15:00 -> already passed at detection = tomorrow
        let late: SystemTime = Local.with_ymd_and_hms(2026, 7, 8, 15, 0, 0).unwrap().into();
        let target: DateTime<Local> = DateTime::from(reset_target_after(late, "2:50pm").unwrap());
        assert_eq!(target, Local.with_ymd_and_hms(2026, 7, 9, 14, 50, 0).unwrap());
        // stated 1:30am, seen at 23:00 -> crosses midnight into tomorrow
        let night: SystemTime = Local.with_ymd_and_hms(2026, 7, 8, 23, 0, 0).unwrap().into();
        let target: DateTime<Local> = DateTime::from(reset_target_after(night, "1:30am").unwrap());
        assert_eq!(target, Local.with_ymd_and_hms(2026, 7, 9, 1, 30, 0).unwrap());
    }

    #[test]
    fn quota_reset_passed_falls_back_to_transcript_mtime() {
        use chrono::{DateTime, Local};
        let dir = std::env::temp_dir().join(format!("asb-quota-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("transcript.jsonl");
        fs::write(&path, "x").unwrap();

        // fresh file (mtime = now): any stated clock is in the future -> still blocked
        assert!(!quota_reset_passed(path.to_str().unwrap(), "9:30pm", None));
        // unparseable weekly text -> never auto-expired (PAUSED_REMOVE_TTL reclaims instead)
        assert!(!quota_reset_passed(path.to_str().unwrap(), "next Monday 9am", None));

        // limit reported 6h ago stating a reset 5h ago -> expired
        let anchor = SystemTime::now() - Duration::from_secs(6 * 3600);
        let f = fs::OpenOptions::new().write(true).open(&path).unwrap();
        f.set_times(fs::FileTimes::new().set_modified(anchor)).unwrap();
        let stated: DateTime<Local> = DateTime::from(anchor + Duration::from_secs(3600));
        let reset = stated.format("%H:%M").to_string();
        assert!(quota_reset_passed(path.to_str().unwrap(), &reset, None));

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn quota_reset_passed_anchors_on_the_limit_line_not_a_later_touch() {
        use chrono::{DateTime, Local};
        let dir = std::env::temp_dir().join(format!("asb-quota-anchor-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("transcript.jsonl");
        fs::write(&path, "x").unwrap();

        // limit reported 3h ago, stating a reset 2h ago; afterwards the blocked session got touched
        // (Claude Code appends last-prompt/mode records), dragging the mtime to now — past the reset.
        // Anchored on the mtime, "1:20am" would resolve to tomorrow and the block would never expire.
        let reported = SystemTime::now() - Duration::from_secs(3 * 3600);
        let stated: DateTime<Local> = DateTime::from(reported + Duration::from_secs(3600));
        let reset = stated.format("%H:%M").to_string();

        let p = path.to_str().unwrap();
        assert!(
            !quota_reset_passed(p, &reset, None),
            "mtime anchor (now) rolls the stated clock to tomorrow — the stuck-quota bug"
        );
        assert!(
            quota_reset_passed(p, &reset, Some(reported)),
            "anchored on the limit line's own timestamp, the reset is correctly seen as passed"
        );

        fs::remove_dir_all(&dir).ok();
    }

    fn ev(event_type: &str, task_id: Option<&str>) -> IncomingEvent {
        IncomingEvent {
            tool_id: "codex".to_string(),
            event_type: event_type.to_string(),
            workspace: Some("LifeAdminPet".to_string()),
            cwd: None,
            session_id: None,
            task_id: task_id.map(|s| s.to_string()),
            status: None,
            message: Some("running xcodebuild".to_string()),
            tokens: None,
            model: None,
            transcript_path: None,
            quota_reset: None,
            timestamp: Some("2026-07-05T10:00:00+09:00".to_string()),
        }
    }

    #[test]
    fn tool_connected_creates_connected_tool() {
        let mut s = Store::new();
        s.apply(ev("tool_connected", None));
        let tools = s.tools_snapshot();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].tool_id, "codex");
        assert_eq!(tools[0].tool_name, "ChatGPT");
        assert_eq!(tools[0].status, "connected");
    }

    #[test]
    fn task_started_creates_running_task() {
        let mut s = Store::new();
        s.apply(ev("task_started", Some("t1")));
        let tasks = s.tasks_snapshot(Instant::now());
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].visible_status, "running");
        assert_eq!(tasks[0].workspace, "LifeAdminPet");
        assert_eq!(tasks[0].summary, "running xcodebuild");
    }

    #[test]
    fn waiting_error_done_transitions() {
        let mut s = Store::new();
        s.apply(ev("task_started", Some("t1")));
        s.apply(ev("task_waiting", Some("t1")));
        assert_eq!(s.tasks_snapshot(Instant::now())[0].visible_status, "waiting");
        s.apply(ev("task_error", Some("t1")));
        assert_eq!(s.tasks_snapshot(Instant::now())[0].visible_status, "error");
        s.apply(ev("task_done", Some("t1")));
        assert_eq!(s.tasks_snapshot(Instant::now())[0].visible_status, "done_event");
    }

    #[test]
    fn done_task_purged_after_ttl() {
        let mut s = Store::new();
        s.apply(ev("task_started", Some("t1")));
        s.apply(ev("task_done", Some("t1")));
        let now = Instant::now();
        s.purge(now);
        assert_eq!(s.tasks_snapshot(now).len(), 1, "kept within TTL");
        let later = now + Duration::from_secs(6);
        s.purge(later);
        assert!(s.tasks_snapshot(later).is_empty(), "cleared past TTL");
    }

    #[test]
    fn disconnect_removes_tool_and_its_tasks() {
        let mut s = Store::new();
        s.apply(ev("task_started", Some("t1")));
        s.apply(ev("tool_disconnected", None));
        assert!(s.tools_snapshot().is_empty());
        assert!(s.tasks_snapshot(Instant::now()).is_empty());
    }

    #[test]
    fn task_event_auto_connects_tool() {
        let mut s = Store::new();
        s.apply(ev("task_started", Some("t1")));
        assert_eq!(s.tools_snapshot().len(), 1);
    }

    fn ev_session(event_type: &str, session: &str) -> IncomingEvent {
        IncomingEvent {
            tool_id: "claude_code".to_string(),
            event_type: event_type.to_string(),
            workspace: Some("SizeKit".to_string()),
            cwd: None,
            session_id: Some(session.to_string()),
            task_id: Some(session.to_string()),
            status: None,
            message: None,
            tokens: None,
            model: None,
            transcript_path: None,
            quota_reset: None,
            timestamp: None,
        }
    }

    #[test]
    fn tool_stays_online_until_last_session_ends() {
        let mut s = Store::new();
        s.apply(ev_session("tool_connected", "s1"));
        s.apply(ev_session("tool_connected", "s2"));
        s.apply(ev_session("tool_disconnected", "s1"));
        assert_eq!(s.tools_snapshot().len(), 1, "s2 remains, tool should stay online");
        s.apply(ev_session("tool_disconnected", "s2"));
        assert!(s.tools_snapshot().is_empty(), "last session ended, tool disappears");
    }

    #[test]
    fn session_disconnect_removes_only_its_tasks() {
        let mut s = Store::new();
        s.apply(ev_session("tool_connected", "s1"));
        s.apply(ev_session("tool_connected", "s2"));
        s.apply(ev_session("task_started", "s1"));
        s.apply(ev_session("task_started", "s2"));
        s.apply(ev_session("tool_disconnected", "s1"));
        let tasks = s.tasks_snapshot(Instant::now());
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].task_id, "s2");
    }

    #[test]
    fn disconnect_without_session_removes_everything() {
        let mut s = Store::new();
        s.apply(ev_session("tool_connected", "s1"));
        s.apply(ev("task_started", Some("t1"))); // codex has no session
        s.apply(IncomingEvent {
            tool_id: "claude_code".to_string(),
            event_type: "tool_disconnected".to_string(),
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
        });
        assert_eq!(s.tools_snapshot().len(), 1, "only codex remains");
    }

    #[test]
    fn task_started_resets_done_state() {
        let mut s = Store::new();
        s.apply(ev("task_started", Some("t1")));
        s.apply(ev("task_done", Some("t1")));
        s.apply(ev("task_started", Some("t1"))); // same session, second prompt
        assert_eq!(s.tasks_snapshot(Instant::now())[0].visible_status, "running");
        let later = Instant::now() + Duration::from_secs(10);
        s.purge(later);
        assert_eq!(s.tasks_snapshot(later).len(), 1, "done_at cleared, should not be purged");
    }

    #[test]
    fn silent_running_becomes_waiting_not_removed() {
        let mut s = Store::new();
        s.apply(ev("task_started", Some("t1")));
        let now = Instant::now();
        s.purge(now + Duration::from_secs(200));
        assert_eq!(s.tasks_snapshot(now)[0].visible_status, "running", "stays running within 5 min");
        s.purge(now + Duration::from_secs(301));
        let tasks = s.tasks_snapshot(now);
        assert_eq!(tasks.len(), 1, "a silent session isn't gone");
        assert_eq!(tasks[0].visible_status, "waiting", "silent running -> waiting for the user, not lost");
        assert_eq!(tasks[0].summary, "", "text localized on frontend, backend summary empty");
    }

    #[test]
    fn waiting_stays_waiting_when_silent() {
        let mut s = Store::new();
        s.apply(ev("task_started", Some("t1")));
        s.apply(ev("task_waiting", Some("t1")));
        let now = Instant::now();
        s.purge(now + Duration::from_secs(301));
        assert_eq!(s.tasks_snapshot(now)[0].visible_status, "waiting");
        s.purge(now + Duration::from_secs(1801));
        assert_eq!(s.tasks_snapshot(now)[0].visible_status, "waiting", "a silent waiting task stays waiting, not lost");
    }

    #[test]
    fn idle_removed_only_after_remove_ttl() {
        let mut s = Store::new();
        s.apply(ev("task_started", Some("t1")));
        let now = Instant::now();
        s.purge(now + Duration::from_secs(1800));
        assert_eq!(s.tasks_snapshot(now).len(), 1, "idle row kept up to 60 min");
        s.purge(now + Duration::from_secs(3601));
        assert!(s.tasks_snapshot(now).is_empty(), "reclaimed after 60 min of silence");
    }

    #[test]
    fn network_down_freezes_stale_detection() {
        let mut s = Store::new();
        s.apply(ev("task_started", Some("t1")));
        s.set_network("down");
        let now = Instant::now();
        s.purge(now + Duration::from_secs(3601));
        assert_eq!(s.tasks_snapshot(now)[0].visible_status, "running", "while offline, don't mark stale or reclaim");
    }

    #[test]
    fn error_task_never_staled() {
        let mut s = Store::new();
        s.apply(ev("task_started", Some("t1")));
        s.apply(ev("task_error", Some("t1")));
        let now = Instant::now();
        s.purge(now + Duration::from_secs(86_400));
        assert_eq!(s.tasks_snapshot(now)[0].visible_status, "error", "error needs user handling, not auto-cleared");
    }

    #[test]
    fn paused_not_degraded_to_stale() {
        let mut s = Store::new();
        s.apply(ev("task_started", Some("t1")));
        let mut u = ev("task_update", Some("t1"));
        u.status = Some("paused".to_string());
        s.apply(u);
        let now = Instant::now();
        s.purge(now + Duration::from_secs(3600));
        assert_eq!(s.tasks_snapshot(now)[0].visible_status, "paused", "quota pause not degraded to stale");
        s.purge(now + Duration::from_secs(10801));
        assert!(s.tasks_snapshot(now).is_empty(), "paused reclaimed only after 3 hours");
    }

    #[test]
    fn fresh_transcript_prevents_stale() {
        use std::io::Write;
        let mut path = std::env::temp_dir();
        path.push(format!("asb_test_{}.jsonl", std::process::id()));
        let mut f = std::fs::File::create(&path).unwrap();
        writeln!(f, "{{}}").unwrap();
        let p = path.to_string_lossy().to_string();

        let mut s = Store::new();
        let mut started = ev("task_started", Some("t1"));
        started.transcript_path = Some(p.clone());
        s.apply(started);
        // simulate 400s of silence (past the running threshold)
        for t in s.tasks.values_mut() {
            t.last_event = Instant::now() - Duration::from_secs(400);
        }
        // without a heartbeat, a silent running task becomes waiting (idle, awaiting the user)
        {
            let mut s2 = Store::new();
            let started2 = ev("task_started", Some("t2"));
            s2.apply(started2);
            for t in s2.tasks.values_mut() {
                t.last_event = Instant::now() - Duration::from_secs(400);
            }
            s2.purge(Instant::now());
            assert_eq!(s2.tasks_snapshot(Instant::now())[0].visible_status, "waiting");
        }
        // transcript just written; refresh_liveness pulls last_event back to now, so purge won't mark stale
        s.refresh_liveness();
        s.purge(Instant::now());
        assert_eq!(
            s.tasks_snapshot(Instant::now())[0].visible_status,
            "running",
            "an active transcript should not go stale"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn quota_limit_flips_running_to_paused() {
        use std::io::Write;
        let mut path = std::env::temp_dir();
        path.push(format!("asb_limit_{}.jsonl", std::process::id()));
        let mut f = std::fs::File::create(&path).unwrap();
        writeln!(f, "{{\"message\":{{\"usage\":{{\"output_tokens\":5}}}}}}").unwrap();
        writeln!(
            f,
            "{{\"isApiErrorMessage\":true,\"message\":{{\"content\":\"session limit reached\"}}}}"
        )
        .unwrap();
        let p = path.to_string_lossy().to_string();

        let mut s = Store::new();
        let mut started = ev("task_started", Some("t1"));
        started.transcript_path = Some(p.clone());
        s.apply(started);
        assert_eq!(s.tasks_snapshot(Instant::now())[0].visible_status, "running");
        s.refresh_liveness(); // the server scans and finds the active limit
        assert_eq!(
            s.tasks_snapshot(Instant::now())[0].visible_status,
            "paused",
            "a quota block (no hook) should still flip to paused"
        );
        // quota is tool-level: tools_snapshot marks the tool with a quota hint, the menu bar folds into one red ring
        let tools = s.tools_snapshot();
        assert_eq!(tools.len(), 1);
        assert_eq!(
            tools[0].quota.as_deref(),
            Some("session|"),
            "tool-level quota hint should carry the kind (session here; reset raw text isn't a pure clock, so empty)"
        );
        assert_eq!(
            s.menubar_top_statuses(4),
            vec!["quota".to_string()],
            "a quota tool folds into a single quota ring in the menu bar, not per-task"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn transient_429_not_treated_as_quota() {
        use std::io::Write;
        let mut path = std::env::temp_dir();
        path.push(format!("asb_429_{}.jsonl", std::process::id()));
        let mut f = std::fs::File::create(&path).unwrap();
        writeln!(
            f,
            "{{\"isApiErrorMessage\":true,\"message\":\"Server is temporarily limiting requests (429)\"}}"
        )
        .unwrap();
        let p = path.to_string_lossy().to_string();
        assert_eq!(
            transcript_limit(&p),
            Blocked::Throttled,
            "transient throttle -> Throttled, not quota"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn transcript_limit_recovers_after_success() {
        use std::io::Write;
        let mut path = std::env::temp_dir();
        path.push(format!("asb_limrec_{}.jsonl", std::process::id()));
        let mut f = std::fs::File::create(&path).unwrap();
        writeln!(f, "{{\"isApiErrorMessage\":true,\"message\":\"usage limit\"}}").unwrap();
        writeln!(f, "{{\"message\":{{\"usage\":{{\"output_tokens\":9}}}}}}").unwrap();
        let p = path.to_string_lossy().to_string();
        assert_eq!(transcript_limit(&p), Blocked::Clear, "a success after a limit -> recovered");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn transcript_limit_parses_reset_time() {
        use std::io::Write;
        let mut path = std::env::temp_dir();
        path.push(format!("asb_reset_{}.jsonl", std::process::id()));
        let mut f = std::fs::File::create(&path).unwrap();
        writeln!(
            f,
            "{{\"isApiErrorMessage\":true,\"message\":\"You've hit your session limit · resets 9:30pm (Asia/Tokyo)\"}}"
        )
        .unwrap();
        let p = path.to_string_lossy().to_string();
        assert_eq!(
            transcript_limit(&p),
            Blocked::Quota {
                kind: "session",
                reset: Some("9:30pm".to_string()),
                at: None
            }
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn transcript_limit_detects_weekly() {
        use std::io::Write;
        let mut path = std::env::temp_dir();
        path.push(format!("asb_weekly_{}.jsonl", std::process::id()));
        let mut f = std::fs::File::create(&path).unwrap();
        writeln!(
            f,
            "{{\"isApiErrorMessage\":true,\"message\":\"You've reached your weekly usage limit · resets Monday 9am\"}}"
        )
        .unwrap();
        let p = path.to_string_lossy().to_string();
        assert_eq!(
            transcript_limit(&p),
            Blocked::Quota {
                kind: "weekly",
                reset: Some("Monday 9am".to_string()),
                at: None
            }
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn transcript_limit_generic_when_type_unclear() {
        use std::io::Write;
        let mut path = std::env::temp_dir();
        path.push(format!("asb_generic_{}.jsonl", std::process::id()));
        let mut f = std::fs::File::create(&path).unwrap();
        writeln!(
            f,
            "{{\"isApiErrorMessage\":true,\"message\":\"Usage limit reached\"}}"
        )
        .unwrap();
        let p = path.to_string_lossy().to_string();
        assert_eq!(
            transcript_limit(&p),
            Blocked::Quota { kind: "quota", reset: None, at: None },
            "kind unstated -> neutral quota, don't guess 5h/weekly"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn transcript_limit_clock_reset_implies_session_limit() {
        use std::io::Write;
        let mut path = std::env::temp_dir();
        path.push(format!("asb_clock_reset_{}.jsonl", std::process::id()));
        let mut f = std::fs::File::create(&path).unwrap();
        writeln!(
            f,
            "{{\"isApiErrorMessage\":true,\"message\":\"Usage limit reached. Resets at 2:50 PM\"}}"
        )
        .unwrap();
        let p = path.to_string_lossy().to_string();
        assert_eq!(
            transcript_limit(&p),
            Blocked::Quota {
                kind: "session",
                reset: Some("2:50 PM".to_string()),
                at: None
            },
            "Claude's current usage-limit text has no explicit session word, but a clock reset means the 5h/session window"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn transcript_limit_captures_the_limit_lines_timestamp() {
        use std::io::Write;
        let mut path = std::env::temp_dir();
        path.push(format!("asb_limit_ts_{}.jsonl", std::process::id()));
        let mut f = std::fs::File::create(&path).unwrap();
        writeln!(
            f,
            "{{\"timestamp\":\"2026-07-14T16:05:19.917Z\",\"isApiErrorMessage\":true,\"message\":\"You've hit your session limit · resets 1:20am (Asia/Shanghai)\"}}"
        )
        .unwrap();
        let expected: SystemTime = chrono::DateTime::parse_from_rfc3339("2026-07-14T16:05:19.917Z")
            .unwrap()
            .into();
        assert_eq!(
            transcript_limit(&path.to_string_lossy()),
            Blocked::Quota {
                kind: "session",
                reset: Some("1:20am".to_string()),
                at: Some(expected)
            },
            "the reset clock is anchored on when the limit was reported, so the timestamp must survive the scan"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn transcript_recent_helper() {
        use std::io::Write;
        let mut path = std::env::temp_dir();
        path.push(format!("asb_recent_{}.jsonl", std::process::id()));
        let mut f = std::fs::File::create(&path).unwrap();
        writeln!(f, "x").unwrap();
        let p = path.to_string_lossy().to_string();
        assert!(transcript_recent(&p, Duration::from_secs(300)), "a just-written file counts as active");
        assert!(!transcript_recent("/no/such/file.jsonl", Duration::from_secs(300)));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn event_revives_idle_task() {
        let mut s = Store::new();
        s.apply(ev("task_started", Some("t1")));
        let now = Instant::now();
        s.purge(now + Duration::from_secs(301));
        assert_eq!(s.tasks_snapshot(now)[0].visible_status, "waiting");
        let mut update = ev("task_update", Some("t1"));
        update.status = Some("running".to_string());
        s.apply(update);
        assert_eq!(s.tasks_snapshot(Instant::now())[0].visible_status, "running", "a new event restores the real status");
    }

    #[test]
    fn menubar_top_statuses_by_priority_and_capped() {
        let mut s = Store::new();
        s.apply(ev("task_started", Some("a"))); // running
        s.apply(ev("task_started", Some("b")));
        s.apply(ev("task_error", Some("b"))); // error
        s.apply(ev("task_started", Some("c")));
        s.apply(ev("task_waiting", Some("c"))); // waiting
        let top = s.menubar_top_statuses(2);
        assert_eq!(top.len(), 2, "at most 2");
        assert_eq!(top[0], "error", "error has the highest priority");
        assert_eq!(top[1], "waiting", "then waiting");
    }

    #[test]
    fn paused_status_and_tokens_via_task_update() {
        let mut s = Store::new();
        s.apply(ev("task_started", Some("t1")));
        let mut update = ev("task_update", Some("t1"));
        update.status = Some("paused".to_string());
        update.tokens = Some(371_000);
        s.apply(update);
        let tasks = s.tasks_snapshot(Instant::now());
        assert_eq!(tasks[0].visible_status, "paused");
        assert_eq!(tasks[0].tokens, Some(371_000));
    }

    #[test]
    fn multiple_tasks_per_tool_stay_independent() {
        let mut s = Store::new();
        s.apply(ev("task_started", Some("t1")));
        s.apply(ev("task_started", Some("t2")));
        s.apply(ev("task_error", Some("t2")));
        let tasks = s.tasks_snapshot(Instant::now());
        assert_eq!(tasks.len(), 2);
        assert_eq!(
            tasks.iter().filter(|t| t.visible_status == "running").count(),
            1
        );
        assert_eq!(
            tasks.iter().filter(|t| t.visible_status == "error").count(),
            1
        );
    }
}
