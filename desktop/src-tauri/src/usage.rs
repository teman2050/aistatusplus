//! 各 AI 的 token 用量，按自然日 / 自然月累计（本地时区），落盘到 usage.json。
//!
//! 关键：各家报的都是「这个**会话**到目前为止累计用了多少」——Claude Code 是 hook 把 transcript 里
//! 的 input+output+cache 求和，Codex 是 rollout 里的 `total_token_usage.total_tokens`。这个值会在
//! 一个会话内反复上报且不断变大，直接相加会把同一批 token 计好几遍。所以这里按 (工具, 会话) 记一条
//! 水位线，每次只把「新值 − 水位」这段增量折进当天/当月的桶。
//!
//! 新工具接入不用改这里：adapter 只要在事件里带上 `tokens` + `session_id`，就自动进这套累加。

use chrono::Local;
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

#[derive(Default, Serialize, Deserialize, Clone, Debug)]
pub struct Usage {
    day: String,   // "2026-07-15"
    month: String, // "2026-07"
    #[serde(default)]
    day_tokens: HashMap<String, u64>, // tool_id -> 今日
    #[serde(default)]
    month_tokens: HashMap<String, u64>, // tool_id -> 本月
    #[serde(default)]
    marks: HashMap<String, Mark>, // "tool|session" -> 会话累计水位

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

impl Usage {
    pub fn load(dir: &Path) -> Usage {
        let mut u: Usage = fs::read_to_string(usage_path(dir))
            .ok()
            .and_then(|s| serde_json::from_str::<Usage>(&s).ok())
            .unwrap_or_default();
        u.dir = Some(dir.to_path_buf());
        u.roll();
        u
    }

    /// 跨天/跨月就清空对应的桶。水位线不动——会话还活着。
    fn roll(&mut self) {
        let (day, month) = today();
        if self.day != day {
            self.day = day;
            self.day_tokens.clear();
            self.dirty = true;
        }
        if self.month != month {
            self.month = month;
            self.month_tokens.clear();
            self.dirty = true;
        }
    }

    /// 记一次会话累计值。`session_total` 是「这个会话到目前为止一共用了多少」，不是增量。
    ///
    /// 头一次见到某个会话时只立水位、不计数：装上本工具之前那个会话已经烧掉的 token 无从知道
    /// 是哪天烧的，一股脑记到今天会凭空冒出个巨大的数（Codex 一个长会话可以累计到几千万）。
    /// 代价只是每个新会话第一次上报的那一点点不计——稳态下新会话本来就从 0 开始，几乎不损失。
    pub fn record(&mut self, tool_id: &str, session: &str, session_total: u64) {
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
        }
        if changed {
            self.dirty = true;
        }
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
                serde_json::json!({
                    "id": id,
                    "d": self.day_tokens.get(*id).copied().unwrap_or(0),
                    "m": self.month_tokens.get(*id).copied().unwrap_or(0),
                })
            })
            .collect();
        serde_json::json!({
            "day": self.day,
            "month": self.month,
            "tools": tools,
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
