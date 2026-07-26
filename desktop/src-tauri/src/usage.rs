//! 各 AI 的 token 用量，按自然日 / 自然月累计（本地时区），落盘到 usage.json。
//!
//! 关键：各家报的都是「这个**会话**到目前为止累计用了多少」——Claude Code 是 hook 把 transcript 里
//! 的 input+output+cache 求和，Codex 是 rollout 里的 `total_token_usage.total_tokens`。这个值会在
//! 一个会话内反复上报且不断变大，直接相加会把同一批 token 计好几遍。所以这里按 (工具, 会话) 记一条
//! 水位线，每次只把「新值 − 水位」这段增量折进当天/当月的桶。
//!
//! 新工具接入不用改这里：adapter 只要在事件里带上 `tokens` + `session_id`，就自动进这套累加。

use chrono::{Local, TimeZone};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// 落盘节流：用量是流水账，掉最后几秒不要紧，别每个事件都写盘。
const SAVE_INTERVAL: Duration = Duration::from_secs(15);
/// 会话水位线保留多久。**必须跨天保留**——会话可能横跨午夜，水位线一丢，
/// 下次上报就会把整个会话的累计值当成增量重算一遍，凭空多出一大笔。
const MARK_TTL: u64 = 7 * 24 * 3600;

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 一个会话的累计水位线。
#[derive(Serialize, Deserialize, Clone, Debug)]
struct Mark {
    total: u64,
    seen: u64, // epoch 秒，用来清理早就结束的会话
}

#[derive(Default, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct QuotaResetRecord {
    /// First history sample after the most recently observed percentage drop, epoch milliseconds.
    pub last: i64,
    /// Inferred next reset for the active window, epoch milliseconds; zero means unknown.
    pub next: i64,
}

#[derive(Default, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ClaudeQuotaResets {
    pub h5: QuotaResetRecord,
    pub week: QuotaResetRecord,
    pub month: QuotaResetRecord,
}

#[derive(Default, Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ClaudeEquivalentCalibration {
    /// ISO week used as the source, for example "2026-W29".
    pub source_week: String,
    /// Real transcript tokens observed in that source week.
    pub tokens: u64,
    /// Sum of positive shared five-hour quota movements in that same week.
    pub percent: f64,
    /// `tokens / percent`; zero means the source week was incomplete or unusable.
    pub tokens_per_percent: f64,
}

#[derive(Default, Serialize, Deserialize, Clone, Debug)]
pub struct Usage {
    day: String,   // "2026-07-15"
    month: String, // "2026-07"
    #[serde(default)]
    day_tokens: HashMap<String, u64>, // tool_id -> 今日
    #[serde(default)]
    month_tokens: HashMap<String, u64>, // tool_id -> 本月
    #[serde(default)]
    day_model_tokens: HashMap<String, HashMap<String, u64>>, // tool_id -> model_id -> 今日
    #[serde(default)]
    month_model_tokens: HashMap<String, HashMap<String, u64>>, // tool_id -> model_id -> 本月
    #[serde(default)]
    marks: HashMap<String, Mark>, // "tool|session" -> 会话累计水位
    #[serde(default)]
    claude_quota_resets: ClaudeQuotaResets,
    #[serde(default)]
    claude_equivalent_calibration: ClaudeEquivalentCalibration,
    #[serde(default)]
    claude_equivalent_version: u8,

    #[serde(skip)]
    dir: Option<PathBuf>, // None = 纯内存（测试/未 attach），不落盘
    #[serde(skip)]
    dirty: bool,
    #[serde(skip)]
    last_save: Option<Instant>,
}

fn usage_path(dir: &Path) -> PathBuf {
    dir.join("usage.json")
}

/// 本地时区的今天 / 本月。
fn today() -> (String, String) {
    let n = Local::now();
    (
        n.format("%Y-%m-%d").to_string(),
        n.format("%Y-%m").to_string(),
    )
}

/// 毫秒时间戳 → 本地时区的 (日, 月) 字符串。台账按自然日/月归桶，Cursor 事件也得用本地日期，
/// 否则和 Claude/Codex 的口径以及跨午夜的归日会对不上。
fn local_day_month(ts_ms: i64) -> (String, String) {
    match Local.timestamp_millis_opt(ts_ms).single() {
        Some(dt) => (
            dt.format("%Y-%m-%d").to_string(),
            dt.format("%Y-%m").to_string(),
        ),
        None => (String::new(), String::new()),
    }
}

/// Cursor 云用量的一条按次记录里，我们关心的 token 分项。
#[derive(Deserialize, Clone, Debug)]
pub struct CursorEvent {
    #[serde(rename = "ts")]
    pub ts_ms: i64,
    #[serde(default)]
    pub input: u64,
    #[serde(default)]
    pub output: u64,
    #[serde(default, rename = "cacheRead")]
    pub cache_read: u64,
    #[serde(default, rename = "cacheWrite")]
    pub cache_write: u64,
}
impl CursorEvent {
    pub fn tokens(&self) -> u64 {
        self.input + self.output + self.cache_read + self.cache_write
    }
}

fn safe_model_id(model: Option<&str>) -> Option<&str> {
    let model = model?.trim();
    if model.is_empty()
        || model == "<synthetic>"
        || model.len() > 128
        || !model
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'))
    {
        return None;
    }
    Some(model)
}

impl Usage {
    pub fn load(dir: &Path) -> Usage {
        let mut u: Usage = fs::read_to_string(usage_path(dir))
            .ok()
            .and_then(|s| serde_json::from_str::<Usage>(&s).ok())
            .unwrap_or_default();
        u.dir = Some(dir.to_path_buf());
        // v1 used a fixed 10k-token-per-percent guess. It has no factual basis and must never be
        // mixed with v2's previous-week calibration, so discard only those two derived rows once.
        if u.claude_equivalent_version < 2 {
            for id in ["claude_design", "claude_chat"] {
                u.day_tokens.remove(id);
                u.month_tokens.remove(id);
                u.day_model_tokens.remove(id);
                u.month_model_tokens.remove(id);
            }
            u.claude_equivalent_version = 2;
            u.dirty = true;
        }
        u.roll();
        u
    }

    /// 跨天/跨月就清空对应的桶。水位线不动——会话还活着。
    fn roll(&mut self) {
        let (day, month) = today();
        if self.day != day {
            self.day = day;
            self.day_tokens.clear();
            self.day_model_tokens.clear();
            self.dirty = true;
        }
        if self.month != month {
            self.month = month;
            self.month_tokens.clear();
            self.month_model_tokens.clear();
            self.dirty = true;
        }
    }

    /// 记一次会话累计值。`session_total` 是「这个会话到目前为止一共用了多少」，不是增量。
    ///
    /// 头一次见到某个会话时只立水位、不计数：装上本工具之前那个会话已经烧掉的 token 无从知道
    /// 是哪天烧的，一股脑记到今天会凭空冒出个巨大的数（Codex 一个长会话可以累计到几千万）。
    /// 代价只是每个新会话第一次上报的那一点点不计——稳态下新会话本来就从 0 开始，几乎不损失。
    #[cfg(test)]
    pub fn record(&mut self, tool_id: &str, session: &str, session_total: u64) {
        self.record_model(tool_id, session, session_total, None);
    }

    /// Record a cumulative session watermark and attribute only its new delta to the actual model.
    /// Missing/unsafe model ids are deliberately left out of the model buckets; snapshot() exposes
    /// their difference from the preserved tool total as `unknown`.
    ///
    /// Returns the delta that was actually counted, so callers can fold the same tokens into
    /// other ledgers (the per-quota-window counters) without redoing the watermark math.
    pub fn record_model(
        &mut self,
        tool_id: &str,
        session: &str,
        session_total: u64,
        model: Option<&str>,
    ) -> u64 {
        self.roll();
        let key = format!("{tool_id}|{session}");
        let seen = now_secs();
        let delta = match self.marks.get(&key) {
            None => 0, // 头一次见：只立水位
            // 会话被压缩、日志轮转都可能让累计值变小 —— 以新值为新基线，不倒扣
            Some(m) if session_total <= m.total => 0,
            Some(m) => session_total - m.total,
        };
        let changed = self
            .marks
            .get(&key)
            .map(|m| m.total != session_total)
            .unwrap_or(true);
        self.marks.insert(
            key,
            Mark {
                total: session_total,
                seen,
            },
        );
        if delta > 0 {
            *self.day_tokens.entry(tool_id.to_string()).or_default() += delta;
            *self.month_tokens.entry(tool_id.to_string()).or_default() += delta;
            if let Some(model) = safe_model_id(model) {
                *self
                    .day_model_tokens
                    .entry(tool_id.to_string())
                    .or_default()
                    .entry(model.to_string())
                    .or_default() += delta;
                *self
                    .month_model_tokens
                    .entry(tool_id.to_string())
                    .or_default()
                    .entry(model.to_string())
                    .or_default() += delta;
            }
        }
        if changed {
            self.dirty = true;
        }
        delta
    }

    /// 权威地设定某工具的今日/本月用量（覆盖，不累加）。
    ///
    /// 给 Cursor 这类【云端有完整账、本地读不到】的工具用：数据从 cursor.com 的用量接口拉来，
    /// 本身就是每次请求的真实 token（不是会话累计值），所以走这条覆盖式路径，而不是 record()
    /// 那套「会话水位算增量」的逻辑——两者混用会重复计数。0 表示今天/本月还没有用量，清掉。
    pub fn set_external(&mut self, tool_id: &str, day_total: u64, month_total: u64) {
        self.roll();
        if day_total > 0 {
            self.day_tokens.insert(tool_id.to_string(), day_total);
        } else {
            self.day_tokens.remove(tool_id);
        }
        if month_total > 0 {
            self.month_tokens.insert(tool_id.to_string(), month_total);
        } else {
            self.month_tokens.remove(tool_id);
        }
        self.dirty = true;
    }

    /// Add a provider-derived increment to the natural-day/month ledger.
    ///
    /// Unlike `record_model`, this value is already an increment rather than a cumulative
    /// session watermark. The timestamp decides which current bucket receives it, so a quota
    /// sample observed just after midnight is not silently charged to the wrong day.
    pub fn add_external_at(&mut self, tool_id: &str, delta: u64, ts_ms: i64) {
        if delta == 0 {
            return;
        }
        self.roll();
        let (event_day, event_month) = local_day_month(ts_ms);
        let mut changed = false;
        if event_month == self.month {
            *self.month_tokens.entry(tool_id.to_string()).or_default() += delta;
            changed = true;
        }
        if event_day == self.day {
            *self.day_tokens.entry(tool_id.to_string()).or_default() += delta;
            changed = true;
        }
        if changed {
            self.dirty = true;
        }
    }

    pub fn set_claude_quota_resets(&mut self, resets: ClaudeQuotaResets) -> bool {
        if self.claude_quota_resets == resets {
            return false;
        }
        self.claude_quota_resets = resets;
        self.dirty = true;
        true
    }

    pub fn set_claude_equivalent_calibration(
        &mut self,
        calibration: ClaudeEquivalentCalibration,
    ) -> bool {
        if self.claude_equivalent_calibration == calibration {
            return false;
        }
        self.claude_equivalent_calibration = calibration;
        self.dirty = true;
        true
    }

    /// 把一批 Cursor 用量事件折进台账。events 是 cursor.com/api/dashboard/get-filtered-usage-events
    /// 返回的按次记录，每条的 token = input+output+cacheRead+cacheWrite（与网页 Tokens 列一致，
    /// 已用真实数据核对：33167+638+52992=86797≈网页的 8.7万）。按事件时间戳的本地日期归日。
    pub fn apply_cursor_events(&mut self, events: &[CursorEvent]) {
        self.roll();
        let mut day_total = 0u64;
        let mut month_total = 0u64;
        for e in events {
            let (d, m) = local_day_month(e.ts_ms);
            let tok = e.tokens();
            if m == self.month {
                month_total += tok;
                if d == self.day {
                    day_total += tok;
                }
            }
        }
        self.set_external("cursor", day_total, month_total);
    }

    /// 上报/展示用：每个工具的今日与本月用量。按 id 排序，输出稳定（签名比对靠它）。
    pub fn snapshot(&mut self) -> serde_json::Value {
        self.roll();
        let mut ids: Vec<&String> = self
            .day_tokens
            .keys()
            .chain(self.month_tokens.keys())
            .collect();
        ids.sort();
        ids.dedup();
        let tools: Vec<serde_json::Value> = ids
            .iter()
            .map(|id| {
                let day_total = self.day_tokens.get(*id).copied().unwrap_or(0);
                let month_total = self.month_tokens.get(*id).copied().unwrap_or(0);
                let day_models = self.day_model_tokens.get(*id);
                let month_models = self.month_model_tokens.get(*id);
                let mut model_ids: Vec<&String> = day_models
                    .into_iter()
                    .flat_map(|m| m.keys())
                    .chain(month_models.into_iter().flat_map(|m| m.keys()))
                    .collect();
                model_ids.sort();
                model_ids.dedup();
                let mut models: Vec<serde_json::Value> = model_ids
                    .iter()
                    .map(|model| {
                        serde_json::json!({
                            "id": model,
                            "d": day_models.and_then(|m| m.get(*model)).copied().unwrap_or(0),
                            "m": month_models.and_then(|m| m.get(*model)).copied().unwrap_or(0),
                        })
                    })
                    .collect();
                let known_day = day_models.map(|m| m.values().sum()).unwrap_or(0);
                let known_month = month_models.map(|m| m.values().sum()).unwrap_or(0);
                let unknown_day = day_total.saturating_sub(known_day);
                let unknown_month = month_total.saturating_sub(known_month);
                if unknown_day > 0 || unknown_month > 0 {
                    models.push(serde_json::json!({
                        "id": "unknown",
                        "d": unknown_day,
                        "m": unknown_month,
                    }));
                }
                serde_json::json!({
                    "id": id,
                    "d": day_total,
                    "m": month_total,
                    "models": models,
                })
            })
            .collect();
        serde_json::json!({
            "day": self.day,
            "month": self.month,
            "tools": tools,
            "quota_resets": self.claude_quota_resets,
            "claude_equivalent_calibration": self.claude_equivalent_calibration,
        })
    }

    /// 节流落盘。顺手清掉早就结束的会话水位线，免得 marks 无限长大。
    pub fn maybe_save(&mut self) {
        let Some(dir) = self.dir.clone() else { return };
        if !self.dirty {
            return;
        }
        if let Some(t) = self.last_save {
            if t.elapsed() < SAVE_INTERVAL {
                return;
            }
        }
        let cutoff = now_secs().saturating_sub(MARK_TTL);
        self.marks.retain(|_, m| m.seen >= cutoff);
        let _ = fs::create_dir_all(&dir);
        if let Ok(s) = serde_json::to_string(self) {
            let _ = fs::write(usage_path(&dir), s);
        }
        self.dirty = false;
        self.last_save = Some(Instant::now());
    }

    /// Persist immediately when a separate watermark file is about to advance. This keeps the
    /// ledger and that watermark crash-consistent instead of losing a throttled final delta.
    pub fn flush(&mut self) {
        self.last_save = None;
        self.maybe_save();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem() -> Usage {
        let (day, month) = today();
        Usage {
            day,
            month,
            ..Default::default()
        }
    }

    fn day_of(u: &Usage, tool: &str) -> u64 {
        u.day_tokens.get(tool).copied().unwrap_or(0)
    }

    fn ev(ts_ms: i64, input: u64, output: u64, cache_read: u64) -> CursorEvent {
        CursorEvent { ts_ms, input, output, cache_read, cache_write: 0 }
    }

    // 今天 12:00 的本地毫秒时间戳（用本地时区构造，避免测试受 CI 时区影响）
    fn today_noon_ms() -> i64 {
        use chrono::{Datelike, Local, TimeZone};
        let n = Local::now();
        Local.with_ymd_and_hms(n.year(), n.month(), n.day(), 12, 0, 0)
            .single().unwrap().timestamp_millis()
    }
    // 40 天前 —— 无论今天几号都必然落在上个月，用来验证跨月事件被排除
    fn prev_month_ms() -> i64 {
        today_noon_ms() - 40 * 86_400_000
    }

    #[test]
    fn cursor_token_formula_matches_the_website() {
        // 真实数据（cursor.com get-filtered-usage-events）：这三条在网页 Tokens 列分别是
        // 8.7万 / 17.9万 / 17.9万，正好等于 input+output+cacheRead 之和。
        assert_eq!(ev(0, 33167, 638, 52992).tokens(), 86_797); // ≈ 8.7万
        assert_eq!(ev(0, 172850, 74, 6016).tokens(), 178_940); // ≈ 17.9万
        assert_eq!(ev(0, 251, 539, 177920).tokens(), 178_710); // ≈ 17.9万
    }

    #[test]
    fn cursor_events_fold_today_and_exclude_other_months() {
        let mut u = mem();
        u.apply_cursor_events(&[
            ev(today_noon_ms(), 33167, 638, 52992),   // 今天：86797
            ev(today_noon_ms(), 172850, 74, 6016),    // 今天另一条：178940
            ev(prev_month_ms(), 999999, 0, 0),        // 上个月：既不计今天，也不计本月
        ]);
        assert_eq!(day_of(&u, "cursor"), 86_797 + 178_940);
        assert_eq!(u.month_tokens["cursor"], 86_797 + 178_940);
    }

    #[test]
    fn external_equivalent_tokens_add_to_today_and_month_without_a_watermark() {
        let mut u = mem();
        u.add_external_at("claude_design", 20_000, today_noon_ms());
        u.add_external_at("claude_design", 10_000, today_noon_ms());
        u.add_external_at("claude_chat", 5_000, today_noon_ms());
        assert_eq!(day_of(&u, "claude_design"), 30_000);
        assert_eq!(u.month_tokens["claude_design"], 30_000);
        assert_eq!(day_of(&u, "claude_chat"), 5_000);
    }

    #[test]
    fn external_equivalent_tokens_ignore_an_old_month_sample() {
        let mut u = mem();
        u.add_external_at("claude_design", 999_000, prev_month_ms());
        assert_eq!(day_of(&u, "claude_design"), 0);
        assert!(!u.month_tokens.contains_key("claude_design"));
    }

    #[test]
    fn cursor_event_parses_from_the_userscript_wire_shape() {
        // 油猴脚本实际发来的一条（字段名 camelCase）
        let e: CursorEvent = serde_json::from_str(
            r#"{"ts":1784015817917,"input":33167,"output":638,"cacheRead":52992,"cacheWrite":0}"#,
        )
        .unwrap();
        assert_eq!(e.ts_ms, 1784015817917);
        assert_eq!(e.tokens(), 86_797);
        // 缺字段应默认 0，不报错
        let e2: CursorEvent = serde_json::from_str(r#"{"ts":1,"input":5}"#).unwrap();
        assert_eq!(e2.tokens(), 5);
    }

    #[test]
    fn cursor_reload_overwrites_not_accumulates() {
        // 每次轮询都重发本月全量 —— 必须覆盖，不能像 record() 那样累加，否则每 5 分钟翻一倍
        let mut u = mem();
        let e = [ev(today_noon_ms(), 33167, 638, 52992)];
        u.apply_cursor_events(&e);
        u.apply_cursor_events(&e);
        u.apply_cursor_events(&e);
        assert_eq!(day_of(&u, "cursor"), 86_797);
    }

    #[test]
    fn cursor_zero_today_clears_the_bucket() {
        let mut u = mem();
        u.apply_cursor_events(&[ev(today_noon_ms(), 1000, 0, 0)]);
        assert_eq!(day_of(&u, "cursor"), 1000);
        u.apply_cursor_events(&[]); // 新的一天开始、今天还没用量
        assert_eq!(day_of(&u, "cursor"), 0);
        assert!(!u.day_tokens.contains_key("cursor"));
    }

    #[test]
    fn first_sighting_only_sets_the_baseline() {
        let mut u = mem();
        // 装上工具时会话已经烧了 4700 万 —— 不能一股脑算到今天
        u.record("codex", "s1", 47_000_000);
        assert_eq!(day_of(&u, "codex"), 0);
    }

    #[test]
    fn only_the_delta_is_counted_not_the_running_total() {
        let mut u = mem();
        u.record("claude_code", "s1", 1_000); // 立水位
        u.record("claude_code", "s1", 3_000); // +2000
        u.record("claude_code", "s1", 3_500); // +500
        assert_eq!(day_of(&u, "claude_code"), 2_500);
        assert_eq!(u.month_tokens["claude_code"], 2_500);
    }

    #[test]
    fn sessions_accumulate_independently() {
        let mut u = mem();
        u.record("codex", "s1", 100);
        u.record("codex", "s2", 5_000); // 另一个会话的大基线不该污染 s1
        u.record("codex", "s1", 600); // +500
        u.record("codex", "s2", 5_200); // +200
        assert_eq!(day_of(&u, "codex"), 700);
    }

    #[test]
    fn shrinking_total_rebaselines_without_going_negative() {
        let mut u = mem();
        u.record("claude_code", "s1", 10_000);
        u.record("claude_code", "s1", 12_000); // +2000
        u.record("claude_code", "s1", 300); // transcript 被压缩：以 300 为新基线，不倒扣
        u.record("claude_code", "s1", 800); // +500
        assert_eq!(day_of(&u, "claude_code"), 2_500);
    }

    #[test]
    fn day_rolls_over_but_the_session_mark_survives() {
        let mut u = mem();
        u.record("codex", "s1", 1_000);
        u.record("codex", "s1", 3_000); // 今日 +2000
        assert_eq!(day_of(&u, "codex"), 2_000);

        u.day = "1999-01-01".to_string(); // 假装到了第二天
        u.record("codex", "s1", 3_500); // 跨午夜的同一个会话：只算 +500，不是重算 3500
        assert_eq!(day_of(&u, "codex"), 500);
        assert_eq!(u.month_tokens["codex"], 2_500); // 当月仍在累计
    }

    #[test]
    fn month_rollover_clears_the_month_bucket() {
        let mut u = mem();
        u.record("codex", "s1", 1_000);
        u.record("codex", "s1", 3_000);
        u.month = "1999-01".to_string();
        u.record("codex", "s1", 3_100); // +100
        assert_eq!(u.month_tokens["codex"], 100);
    }

    #[test]
    fn snapshot_lists_every_tool_sorted() {
        let mut u = mem();
        u.record("codex", "s1", 100);
        u.record("codex", "s1", 900); // +800
        u.record("claude_code", "s2", 10);
        u.record("claude_code", "s2", 60); // +50
        let s = u.snapshot();
        let tools = s["tools"].as_array().unwrap();
        assert_eq!(tools[0]["id"], "claude_code");
        assert_eq!(tools[0]["d"], 50);
        assert_eq!(tools[1]["id"], "codex");
        assert_eq!(tools[1]["d"], 800);
    }

    #[test]
    fn snapshot_carries_inferred_claude_reset_records() {
        let mut u = mem();
        let resets = ClaudeQuotaResets {
            h5: QuotaResetRecord {
                last: 100,
                next: 200,
            },
            week: QuotaResetRecord {
                last: 300,
                next: 400,
            },
            month: QuotaResetRecord {
                last: 500,
                next: 600,
            },
        };
        assert!(u.set_claude_quota_resets(resets.clone()));
        assert!(!u.set_claude_quota_resets(resets));
        let snapshot = u.snapshot();
        assert_eq!(snapshot["quota_resets"]["h5"]["last"], 100);
        assert_eq!(snapshot["quota_resets"]["week"]["next"], 400);
        assert_eq!(snapshot["quota_resets"]["month"]["next"], 600);
    }

    #[test]
    fn snapshot_carries_previous_week_claude_calibration() {
        let mut u = mem();
        let calibration = ClaudeEquivalentCalibration {
            source_week: "2026-W29".to_string(),
            tokens: 2_400_000,
            percent: 80.0,
            tokens_per_percent: 30_000.0,
        };
        assert!(u.set_claude_equivalent_calibration(calibration.clone()));
        assert!(!u.set_claude_equivalent_calibration(calibration));
        let snapshot = u.snapshot();
        assert_eq!(
            snapshot["claude_equivalent_calibration"]["source_week"],
            "2026-W29"
        );
        assert_eq!(
            snapshot["claude_equivalent_calibration"]["tokens_per_percent"],
            30_000.0
        );
    }

    #[test]
    fn load_discards_fixed_rate_equivalent_rows_only_once() {
        let dir = std::env::temp_dir().join(format!(
            "aisp-usage-equivalent-migration-{}",
            now_secs()
        ));
        fs::create_dir_all(&dir).unwrap();
        let (day, month) = today();
        let old = serde_json::json!({
            "day": day,
            "month": month,
            "day_tokens": {
                "claude_code": 7,
                "claude_design": 10_000,
                "claude_chat": 20_000
            },
            "month_tokens": {
                "claude_code": 9,
                "claude_design": 30_000,
                "claude_chat": 40_000
            }
        });
        fs::write(usage_path(&dir), serde_json::to_string(&old).unwrap()).unwrap();

        let mut loaded = Usage::load(&dir);
        assert_eq!(loaded.claude_equivalent_version, 2);
        assert_eq!(loaded.day_tokens.get("claude_code"), Some(&7));
        assert!(!loaded.day_tokens.contains_key("claude_design"));
        assert!(!loaded.month_tokens.contains_key("claude_chat"));

        loaded.add_external_at("claude_design", 123, today_noon_ms());
        loaded.flush();
        let reloaded = Usage::load(&dir);
        assert_eq!(reloaded.day_tokens.get("claude_design"), Some(&123));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn same_session_deltas_are_attributed_by_model_without_duplicates() {
        let mut u = mem();
        u.record_model("codex", "s1", 100, Some("gpt-5.5"));
        u.record_model("codex", "s1", 200, Some("gpt-5.5"));
        u.record_model("codex", "s1", 200, Some("gpt-5.5"));
        u.record_model("codex", "s1", 350, Some("gpt-5.6-sol"));
        let snap = u.snapshot();
        let tool = &snap["tools"][0];
        assert_eq!(tool["d"], 250);
        assert_eq!(tool["models"][0]["id"], "gpt-5.5");
        assert_eq!(tool["models"][0]["d"], 100);
        assert_eq!(tool["models"][1]["id"], "gpt-5.6-sol");
        assert_eq!(tool["models"][1]["d"], 150);
    }

    #[test]
    fn old_totals_and_unidentified_models_are_exposed_as_unknown_residual() {
        let mut u = mem();
        u.day_tokens.insert("claude_code".to_string(), 500);
        u.month_tokens.insert("claude_code".to_string(), 900);
        u.record_model("claude_code", "s1", 100, Some("<synthetic>"));
        u.record_model("claude_code", "s1", 200, Some("<synthetic>"));
        let snap = u.snapshot();
        let tool = &snap["tools"][0];
        assert_eq!(tool["d"], 600);
        assert_eq!(tool["m"], 1000);
        assert_eq!(tool["models"][0]["id"], "unknown");
        assert_eq!(tool["models"][0]["d"], 600);
        assert_eq!(tool["models"][0]["m"], 1000);
    }

    #[test]
    fn cursor_without_a_confirmed_model_is_reconciled_as_unknown() {
        let mut u = mem();
        u.apply_cursor_events(&[ev(today_noon_ms(), 10, 20, 30)]);
        let snap = u.snapshot();
        assert_eq!(snap["tools"][0]["id"], "cursor");
        assert_eq!(snap["tools"][0]["d"], 60);
        assert_eq!(snap["tools"][0]["models"][0]["id"], "unknown");
        assert_eq!(snap["tools"][0]["models"][0]["d"], 60);
    }

    #[test]
    fn survives_a_restart_without_recounting() {
        let dir = std::env::temp_dir().join(format!("aisp-usage-{}", now_secs()));
        let _ = fs::create_dir_all(&dir);

        let mut u = Usage::load(&dir);
        u.record("codex", "s1", 1_000);
        u.record("codex", "s1", 5_000); // +4000
        u.last_save = None; // 绕过节流，立刻写盘
        u.maybe_save();
        assert_eq!(day_of(&u, "codex"), 4_000);

        // 重启：水位线和桶都应从盘上回来，同一个会话继续报不会重算
        let mut u2 = Usage::load(&dir);
        assert_eq!(day_of(&u2, "codex"), 4_000);
        u2.record("codex", "s1", 5_500); // +500
        assert_eq!(day_of(&u2, "codex"), 4_500);

        let _ = fs::remove_dir_all(&dir);
    }
}
