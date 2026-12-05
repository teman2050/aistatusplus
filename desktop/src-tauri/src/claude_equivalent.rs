//! Attribute Claude Desktop's shared five-hour quota movement to its Chat and Design surfaces.
//!
//! Claude Desktop persists only a percentage watermark (`fh`) for the shared plan limit. It does
//! not expose raw tokens or per-surface counters, so these rows are deliberately *equivalent*
//! tokens. Their conversion rate is calibrated from the previous complete local calendar week:
//! real Claude transcript tokens divided by the sum of positive `fh` movements in the same week.
//! Foreground time between two plan samples selects the surface; unattributed movement is left out
//! rather than guessed. If the previous week cannot be measured, no equivalent tokens are emitted.

use crate::store::Store;
use crate::usage::{
    ClaudeEquivalentCalibration, ClaudeQuotaResets, QuotaResetRecord,
};
use chrono::{DateTime, Datelike, Duration as ChronoDuration, Local, TimeZone};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const POLL_SECS: u64 = 3;
const STATE_FILE: &str = "claude-equivalent-usage.json";
const FIVE_HOURS_MS: i64 = 5 * 60 * 60 * 1000;
const SEVEN_DAYS_MS: i64 = 7 * 24 * 60 * 60 * 1000;
const RESET_DROP_EPSILON: f64 = 0.5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClaudeSurface {
    Design,
    Chat,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct SurfaceWeights {
    design: u64,
    chat: u64,
}

impl SurfaceWeights {
    fn observe(&mut self, surface: ClaudeSurface) {
        match surface {
            ClaudeSurface::Design => self.design += 1,
            ClaudeSurface::Chat => self.chat += 1,
        }
    }

    fn total(&self) -> u64 {
        self.design + self.chat
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
struct PlanUsage {
    #[serde(default)]
    fh: Option<f64>,
    #[serde(default)]
    sd: Option<f64>,
    #[serde(default)]
    so: Option<f64>,
    #[serde(default)]
    oa: Option<f64>,
    #[serde(default)]
    cw: Option<f64>,
    #[serde(default)]
    om: Option<f64>,
    #[serde(default)]
    sn: Option<f64>,
    #[serde(default)]
    xu: Option<f64>,
}

fn valid_percentage(value: Option<f64>) -> Option<f64> {
    value.filter(|value| value.is_finite() && (0.0..=100.0).contains(value))
}

impl PlanUsage {
    fn has_supported_value(&self) -> bool {
        [
            self.fh, self.sd, self.so, self.oa, self.cw, self.om, self.sn, self.xu,
        ]
        .into_iter()
        .any(|value| valid_percentage(value).is_some())
    }
}

#[derive(Debug, Clone, Deserialize)]
struct PlanSample {
    t: i64,
    org: Option<String>,
    u: PlanUsage,
}

#[derive(Debug, Deserialize)]
struct PlanHistory {
    #[serde(default)]
    samples: Vec<PlanSample>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct WeekBounds {
    label: String,
    start_ms: i64,
    end_ms: i64,
}

fn previous_local_week(reference_ms: i64) -> Option<WeekBounds> {
    let at = Local.timestamp_millis_opt(reference_ms).single()?;
    let current_monday =
        at.date_naive() - ChronoDuration::days(at.weekday().num_days_from_monday() as i64);
    let current_start = Local
        .from_local_datetime(&current_monday.and_hms_opt(0, 0, 0)?)
        .single()?;
    let previous_start = current_start - ChronoDuration::days(7);
    let iso = previous_start.iso_week();
    Some(WeekBounds {
        label: format!("{:04}-W{:02}", iso.year(), iso.week()),
        start_ms: previous_start.timestamp_millis(),
        end_ms: current_start.timestamp_millis(),
    })
}

fn positive_fh_points(
    history: &PlanHistory,
    bounds: &WeekBounds,
) -> Option<f64> {
    let account = history
        .samples
        .iter()
        .filter(|sample| sample.t < bounds.end_ms && valid_percentage(sample.u.fh).is_some())
        .max_by_key(|sample| sample.t)?
        .org
        .clone();
    let mut samples: Vec<&PlanSample> = history
        .samples
        .iter()
        .filter(|sample| sample.org == account && valid_percentage(sample.u.fh).is_some())
        .collect();
    samples.sort_by_key(|sample| sample.t);

    // A reading at or before the boundary is required. Without it, the first in-week percentage
    // cannot be separated from usage that happened before collection began.
    let mut previous = samples
        .iter()
        .filter(|sample| sample.t <= bounds.start_ms)
        .last()
        .and_then(|sample| valid_percentage(sample.u.fh))?;
    let mut total = 0.0;
    for sample in samples
        .into_iter()
        .filter(|sample| sample.t > bounds.start_ms && sample.t < bounds.end_ms)
    {
        let next = valid_percentage(sample.u.fh)?;
        if next > previous {
            total += next - previous;
        }
        // A decrease is a five-hour reset: use it as the next baseline and never subtract it.
        previous = next;
    }
    Some(total)
}

fn collect_transcript_files(dir: &Path, cutoff: SystemTime, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_symlink() {
            continue;
        }
        let path = entry.path();
        if kind.is_dir() {
            collect_transcript_files(&path, cutoff, out);
            continue;
        }
        if !kind.is_file() || path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
            continue;
        }
        let recent_enough = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .map(|modified| modified >= cutoff)
            .unwrap_or(false);
        if recent_enough {
            out.push(path);
        }
    }
}

fn transcript_tokens_between(base: &Path, start_ms: i64, end_ms: i64) -> u64 {
    let cutoff = UNIX_EPOCH + Duration::from_millis(start_ms.max(0) as u64);
    let mut files = Vec::new();
    collect_transcript_files(base, cutoff, &mut files);
    let mut total = 0u64;

    for path in files {
        let Ok(file) = fs::File::open(path) else {
            continue;
        };
        for line in BufReader::new(file).lines().map_while(Result::ok) {
            let Ok(row) = serde_json::from_str::<serde_json::Value>(&line) else {
                continue;
            };
            let timestamp_ms = row
                .get("timestamp")
                .and_then(|value| value.as_str())
                .and_then(|value| DateTime::parse_from_rfc3339(value).ok())
                .map(|value| value.timestamp_millis())
                .or_else(|| row.get("timestamp").and_then(|value| value.as_i64()));
            let Some(timestamp_ms) = timestamp_ms else {
                continue;
            };
            if timestamp_ms < start_ms || timestamp_ms >= end_ms {
                continue;
            }
            let usage = &row["message"]["usage"];
            let line_total = [
                "input_tokens",
                "output_tokens",
                "cache_creation_input_tokens",
                "cache_read_input_tokens",
            ]
            .into_iter()
            .map(|key| usage[key].as_u64().unwrap_or(0))
            .sum::<u64>();
            total = total.saturating_add(line_total);
        }
    }
    total
}

fn previous_week_calibration(
    history: &PlanHistory,
    transcript_base: &Path,
    reference_ms: i64,
) -> ClaudeEquivalentCalibration {
    let Some(bounds) = previous_local_week(reference_ms) else {
        return ClaudeEquivalentCalibration::default();
    };
    let mut calibration = ClaudeEquivalentCalibration {
        source_week: bounds.label.clone(),
        ..Default::default()
    };
    let Some(percent) = positive_fh_points(history, &bounds) else {
        return calibration;
    };
    if !percent.is_finite() || percent <= 0.0 {
        return calibration;
    }
    let tokens = transcript_tokens_between(transcript_base, bounds.start_ms, bounds.end_ms);
    calibration.tokens = tokens;
    calibration.percent = percent;
    if tokens > 0 {
        calibration.tokens_per_percent = tokens as f64 / percent;
    }
    calibration
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct TrackerState {
    #[serde(default)]
    last_t: i64,
    #[serde(default)]
    last_org: Option<String>,
    #[serde(default)]
    last_fh: f64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Attribution {
    design: u64,
    chat: u64,
}

fn infer_window<F>(
    samples: &[&PlanSample],
    value_for: F,
    duration_ms: i64,
) -> QuotaResetRecord
where
    F: Fn(&PlanUsage) -> Option<f64>,
{
    let mut record = QuotaResetRecord::default();
    let mut previous = None;
    let mut latest_t = 0;

    for sample in samples {
        let Some(value) = valid_percentage(value_for(&sample.u)) else {
            continue;
        };
        latest_t = latest_t.max(sample.t);
        if let Some(previous_value) = previous {
            if previous_value - value >= RESET_DROP_EPSILON {
                record.last = sample.t;
                record.next = if value > RESET_DROP_EPSILON {
                    sample.t + duration_ms
                } else {
                    0
                };
            } else if previous_value <= RESET_DROP_EPSILON && value > RESET_DROP_EPSILON {
                // The first increase after a zero/reset sample starts a fresh quota window.
                record.next = sample.t + duration_ms;
            }
        }
        previous = Some(value);
    }

    if record.next <= latest_t {
        record.next = 0;
    }
    record
}

fn next_month_start_ms(ts_ms: i64) -> i64 {
    let Some(at) = Local.timestamp_millis_opt(ts_ms).single() else {
        return 0;
    };
    let (year, month) = if at.month() == 12 {
        (at.year() + 1, 1)
    } else {
        (at.year(), at.month() + 1)
    };
    Local
        .with_ymd_and_hms(year, month, 1, 0, 0, 0)
        .single()
        .map(|time| time.timestamp_millis())
        .unwrap_or(0)
}

fn infer_quota_resets(samples: &[PlanSample]) -> ClaudeQuotaResets {
    let Some(latest) = samples
        .iter()
        .filter(|sample| sample.u.has_supported_value())
        .max_by_key(|sample| sample.t)
    else {
        return ClaudeQuotaResets::default();
    };

    let mut account_samples: Vec<&PlanSample> = samples
        .iter()
        .filter(|sample| sample.org == latest.org)
        .collect();
    account_samples.sort_by_key(|sample| sample.t);
    let latest_t = latest.t;

    let h5 = infer_window(&account_samples, |usage| usage.fh, FIVE_HOURS_MS);
    let weekly_records = [
        infer_window(&account_samples, |usage| usage.sd, SEVEN_DAYS_MS),
        infer_window(&account_samples, |usage| usage.so, SEVEN_DAYS_MS),
        infer_window(&account_samples, |usage| usage.oa, SEVEN_DAYS_MS),
        infer_window(&account_samples, |usage| usage.cw, SEVEN_DAYS_MS),
        infer_window(&account_samples, |usage| usage.om, SEVEN_DAYS_MS),
        infer_window(&account_samples, |usage| usage.sn, SEVEN_DAYS_MS),
    ];
    let week = QuotaResetRecord {
        last: weekly_records
            .iter()
            .map(|record| record.last)
            .max()
            .unwrap_or(0),
        next: weekly_records
            .iter()
            .map(|record| record.next)
            .filter(|next| *next > latest_t)
            .min()
            .unwrap_or(0),
    };

    let mut month = infer_window(&account_samples, |usage| usage.xu, 31 * 24 * 60 * 60 * 1000);
    if let Some(latest_month_sample) = account_samples
        .iter()
        .rev()
        .find(|sample| valid_percentage(sample.u.xu).is_some())
    {
        month.next = next_month_start_ms(latest_month_sample.t);
    }

    ClaudeQuotaResets { h5, week, month }
}

impl TrackerState {
    fn baseline(&mut self, sample: &PlanSample) {
        self.last_t = sample.t;
        self.last_org = sample.org.clone();
        self.last_fh = sample.u.fh.unwrap_or_default();
    }

    /// Returns `None` for a duplicate/older sample. `Some` means the watermark advanced and the
    /// caller must persist it and start a new foreground-weight interval.
    fn advance(
        &mut self,
        sample: &PlanSample,
        weights: &SurfaceWeights,
        tokens_per_percent: Option<f64>,
    ) -> Option<Attribution> {
        if sample.t <= self.last_t {
            return None;
        }

        let next_fh = valid_percentage(sample.u.fh);
        let same_org = sample.org == self.last_org;
        let mut out = Attribution::default();
        if let Some(next_fh) = next_fh {
            if same_org
                && next_fh > self.last_fh
                && weights.total() > 0
                && tokens_per_percent.is_some_and(|rate| rate.is_finite() && rate > 0.0)
            {
                let equivalent = ((next_fh - self.last_fh) * tokens_per_percent.unwrap_or_default())
                    .round()
                    .max(0.0) as u64;
                out.design = ((equivalent as u128 * weights.design as u128
                    + (weights.total() as u128 / 2))
                    / weights.total() as u128) as u64;
                out.design = out.design.min(equivalent);
                out.chat = equivalent - out.design;
            }
            self.last_fh = next_fh;
        } else if !same_org {
            self.last_fh = 0.0;
        }

        // A decrease is a quota-window reset. It becomes the new baseline and never subtracts.
        self.last_t = sample.t;
        self.last_org = sample.org.clone();
        Some(out)
    }
}

fn plan_history_path() -> Option<PathBuf> {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .map(|dir| dir.join("Claude").join("plan-usage-history.json"))
}

fn state_path(config_dir: &Path) -> PathBuf {
    config_dir.join(STATE_FILE)
}

fn load_state(config_dir: &Path) -> TrackerState {
    fs::read_to_string(state_path(config_dir))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn save_state(config_dir: &Path, state: &TrackerState) {
    let _ = fs::create_dir_all(config_dir);
    if let Ok(raw) = serde_json::to_string(state) {
        let _ = fs::write(state_path(config_dir), raw);
    }
}

fn plan_history_from_str(raw: &str) -> Option<PlanHistory> {
    let mut history = serde_json::from_str::<PlanHistory>(raw).ok()?;
    history
        .samples
        .retain(|sample| sample.u.has_supported_value());
    Some(history)
}

fn latest_sample(history: &PlanHistory) -> Option<&PlanSample> {
    history.samples.iter().max_by_key(|sample| sample.t)
}

fn read_plan_history(path: &Path) -> Option<PlanHistory> {
    plan_history_from_str(&fs::read_to_string(path).ok()?)
}

fn modified(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|meta| meta.modified()).ok()
}

fn classify_claude_window(image_path: &str, title: &str) -> Option<ClaudeSurface> {
    let image = image_path.to_ascii_lowercase().replace('/', "\\");
    if !image.ends_with("\\claude.exe") || !image.contains("\\anthropicclaude\\") {
        return None;
    }

    let title = title.trim().to_lowercase();
    if title == "design" || title.contains("claude design") || title.contains("设计") {
        Some(ClaudeSurface::Design)
    } else {
        // The normal Claude Desktop window is titled "Claude". Other visible main-window titles
        // are treated as Chat; subprocesses cannot become the foreground window without a title.
        Some(ClaudeSurface::Chat)
    }
}

#[cfg(windows)]
fn foreground_surface() -> Option<ClaudeSurface> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId,
    };

    unsafe {
        let window = GetForegroundWindow();
        if window.is_null() {
            return None;
        }
        let mut process_id = 0u32;
        GetWindowThreadProcessId(window, &mut process_id);
        if process_id == 0 {
            return None;
        }
        let image_path = crate::watcher::process_image_path(process_id)?;
        let mut title = vec![0u16; 512];
        let len = GetWindowTextW(window, title.as_mut_ptr(), title.len() as i32);
        let title = if len > 0 {
            String::from_utf16_lossy(&title[..len as usize])
        } else {
            String::new()
        };
        classify_claude_window(&image_path, &title)
    }
}

#[cfg(not(windows))]
fn foreground_surface() -> Option<ClaudeSurface> {
    None
}

pub fn start(store: Arc<Mutex<Store>>, config_dir: PathBuf) {
    let Some(history_path) = plan_history_path() else {
        return;
    };
    thread::spawn(move || {
        let transcript_base = crate::claude_hooks::claude_config_dir().join("projects");
        let mut state = load_state(&config_dir);
        let mut weights = SurfaceWeights::default();
        let mut last_modified = None;
        let mut calibration = ClaudeEquivalentCalibration::default();

        // Never import old plan movement on first install or after the app was not running. We
        // can only attribute an interval for which foreground samples were actually observed.
        if let Some(history) = read_plan_history(&history_path) {
            last_modified = modified(&history_path);
            calibration =
                previous_week_calibration(&history, &transcript_base, now_millis());
            {
                let resets = infer_quota_resets(&history.samples);
                let mut locked = store.lock().unwrap();
                let changed = locked.usage.set_claude_quota_resets(resets)
                    | locked
                        .usage
                        .set_claude_equivalent_calibration(calibration.clone());
                if changed {
                    locked.usage.flush();
                }
            }
            if let Some(sample) = latest_sample(&history) {
                if state.last_t != sample.t {
                    state.baseline(sample);
                    save_state(&config_dir, &state);
                }
            }
        }

        loop {
            if let Some(surface) = foreground_surface() {
                weights.observe(surface);
            }

            let current_modified = modified(&history_path);
            if current_modified.is_some() && current_modified != last_modified {
                // Only accept the mtime after a complete JSON parse. Claude may replace the file
                // while we read it; a partial read is retried on the next three-second tick.
                if let Some(history) = read_plan_history(&history_path) {
                    last_modified = current_modified;
                    let source_week = previous_local_week(now_millis())
                        .map(|bounds| bounds.label)
                        .unwrap_or_default();
                    let calibration_changed = source_week != calibration.source_week;
                    if calibration_changed {
                        calibration =
                            previous_week_calibration(&history, &transcript_base, now_millis());
                    }
                    let resets = infer_quota_resets(&history.samples);
                    let mut resets_changed = false;
                    {
                        let mut locked = store.lock().unwrap();
                        if locked.usage.set_claude_quota_resets(resets) {
                            resets_changed = true;
                        }
                        if calibration_changed
                            && locked
                                .usage
                                .set_claude_equivalent_calibration(calibration.clone())
                        {
                            resets_changed = true;
                        }
                    }
                    if let Some(sample) = latest_sample(&history) {
                        let rate = (calibration.tokens_per_percent > 0.0)
                            .then_some(calibration.tokens_per_percent);
                        if let Some(attribution) = state.advance(sample, &weights, rate) {
                            weights = SurfaceWeights::default();
                            if attribution.design > 0
                                || attribution.chat > 0
                                || resets_changed
                            {
                                let mut locked = store.lock().unwrap();
                                locked.usage.add_external_at(
                                    "claude_design",
                                    attribution.design,
                                    sample.t,
                                );
                                locked.usage.add_external_at(
                                    "claude_chat",
                                    attribution.chat,
                                    sample.t,
                                );
                                locked.usage.flush();
                            }
                            save_state(&config_dir, &state);
                        } else if resets_changed {
                            let mut locked = store.lock().unwrap();
                            locked.usage.flush();
                        }
                    } else if resets_changed {
                        let mut locked = store.lock().unwrap();
                        locked.usage.flush();
                    }
                }
            }

            thread::sleep(Duration::from_secs(POLL_SECS));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(t: i64, org: &str, fh: f64) -> PlanSample {
        PlanSample {
            t,
            org: Some(org.to_string()),
            u: PlanUsage {
                fh: Some(fh),
                ..Default::default()
            },
        }
    }

    fn sample_usage(t: i64, usage: PlanUsage) -> PlanSample {
        PlanSample {
            t,
            org: Some("a".to_string()),
            u: usage,
        }
    }

    #[test]
    fn parses_the_real_plan_history_shape_and_selects_the_latest_sample() {
        let raw = r#"{"version":2,"samples":[
            {"t":100,"org":"a","u":{"fh":11}},
            {"t":200,"org":"a","u":{"fh":17}}
        ]}"#;
        let history = plan_history_from_str(raw).unwrap();
        let latest = latest_sample(&history).unwrap();
        assert_eq!(latest.t, 200);
        assert_eq!(latest.u.fh, Some(17.0));
    }

    #[test]
    fn five_hour_reset_and_next_window_are_inferred_from_the_wave() {
        let reset_at = 20_000_000;
        let restart_at = reset_at + 300_000;
        let history = vec![
            sample(reset_at - 600_000, "a", 91.0),
            sample(reset_at, "a", 0.0),
            sample(restart_at, "a", 7.0),
            sample(restart_at + 300_000, "a", 11.0),
        ];
        let resets = infer_quota_resets(&history);
        assert_eq!(resets.h5.last, reset_at);
        assert_eq!(resets.h5.next, restart_at + FIVE_HOURS_MS);
    }

    #[test]
    fn weekly_reset_uses_all_real_seven_day_fields() {
        let reset_at = 30_000_000;
        let restart_at = reset_at + 300_000;
        let history = vec![
            sample_usage(
                reset_at - 300_000,
                PlanUsage {
                    sd: Some(72.0),
                    om: Some(48.0),
                    ..Default::default()
                },
            ),
            sample_usage(
                reset_at,
                PlanUsage {
                    sd: Some(0.0),
                    om: Some(0.0),
                    ..Default::default()
                },
            ),
            sample_usage(
                restart_at,
                PlanUsage {
                    om: Some(3.0),
                    ..Default::default()
                },
            ),
        ];
        let resets = infer_quota_resets(&history);
        assert_eq!(resets.week.last, reset_at);
        assert_eq!(resets.week.next, restart_at + SEVEN_DAYS_MS);
    }

    #[test]
    fn monthly_extra_usage_resets_on_the_next_calendar_month() {
        let july_25 = Local
            .with_ymd_and_hms(2026, 7, 25, 12, 0, 0)
            .single()
            .unwrap()
            .timestamp_millis();
        let august_1 = Local
            .with_ymd_and_hms(2026, 8, 1, 0, 0, 0)
            .single()
            .unwrap()
            .timestamp_millis();
        let history = vec![sample_usage(
            july_25,
            PlanUsage {
                xu: Some(22.0),
                ..Default::default()
            },
        )];
        let resets = infer_quota_resets(&history);
        assert_eq!(resets.month.next, august_1);
        assert_eq!(resets.month.last, 0);
    }

    #[test]
    fn absent_weekly_and_monthly_fields_stay_unknown() {
        let resets = infer_quota_resets(&[sample(100, "a", 20.0)]);
        assert_eq!(resets.week, QuotaResetRecord::default());
        assert_eq!(resets.month, QuotaResetRecord::default());
    }

    #[test]
    fn positive_delta_uses_previous_week_rate_and_foreground_weight() {
        let mut state = TrackerState::default();
        state.baseline(&sample(100, "a", 20.0));
        let weights = SurfaceWeights { design: 3, chat: 1 };
        let out = state
            .advance(&sample(200, "a", 22.0), &weights, Some(25_000.0))
            .unwrap();
        assert_eq!(out, Attribution { design: 37_500, chat: 12_500 });
    }

    #[test]
    fn positive_delta_without_a_previous_week_rate_is_not_fabricated() {
        let mut state = TrackerState::default();
        state.baseline(&sample(100, "a", 20.0));
        let out = state
            .advance(
                &sample(200, "a", 22.0),
                &SurfaceWeights { design: 3, chat: 1 },
                None,
            )
            .unwrap();
        assert_eq!(out, Attribution::default());
    }

    #[test]
    fn a_reset_updates_the_baseline_without_subtracting_tokens() {
        let mut state = TrackerState::default();
        state.baseline(&sample(100, "a", 97.0));
        let out = state
            .advance(
                &sample(200, "a", 0.0),
                &SurfaceWeights { design: 10, chat: 0 },
                Some(25_000.0),
            )
            .unwrap();
        assert_eq!(out, Attribution::default());
        assert_eq!(state.last_fh, 0.0);
    }

    #[test]
    fn movement_without_a_known_foreground_surface_is_not_fabricated() {
        let mut state = TrackerState::default();
        state.baseline(&sample(100, "a", 10.0));
        let out = state
            .advance(
                &sample(200, "a", 15.0),
                &SurfaceWeights::default(),
                Some(25_000.0),
            )
            .unwrap();
        assert_eq!(out, Attribution::default());
    }

    #[test]
    fn duplicate_samples_are_not_counted_twice() {
        let mut state = TrackerState::default();
        state.baseline(&sample(200, "a", 22.0));
        assert!(state
            .advance(
                &sample(200, "a", 22.0),
                &SurfaceWeights { design: 1, chat: 0 },
                Some(25_000.0),
            )
            .is_none());
    }

    #[test]
    fn calibration_uses_real_tokens_and_positive_points_from_the_same_previous_week() {
        let reference = Local
            .with_ymd_and_hms(2026, 7, 22, 12, 0, 0)
            .single()
            .unwrap()
            .timestamp_millis();
        let bounds = previous_local_week(reference).unwrap();
        let history = PlanHistory {
            samples: vec![
                sample(bounds.start_ms - 300_000, "a", 10.0),
                sample(bounds.start_ms + 3_600_000, "a", 12.0),
                sample(bounds.start_ms + 7_200_000, "a", 0.0),
                sample(bounds.start_ms + 10_800_000, "a", 8.0),
            ],
        };
        let dir = std::env::temp_dir().join(format!(
            "aistatusplus_calibration_{}_{}",
            std::process::id(),
            bounds.start_ms
        ));
        fs::create_dir_all(&dir).unwrap();
        let transcript = dir.join("week.jsonl");
        fs::write(
            &transcript,
            concat!(
                "{\"timestamp\":\"2026-07-13T01:00:00+08:00\",\"message\":{\"usage\":{\"input_tokens\":20000,\"output_tokens\":10000,\"cache_read_input_tokens\":30000}}}\n",
                "{\"timestamp\":\"2026-07-14T02:00:00+08:00\",\"message\":{\"usage\":{\"input_tokens\":10000,\"output_tokens\":5000,\"cache_creation_input_tokens\":25000}}}\n",
                "{\"timestamp\":\"2026-07-20T01:00:00+08:00\",\"message\":{\"usage\":{\"input_tokens\":999999}}}\n"
            ),
        )
        .unwrap();

        let calibration = previous_week_calibration(&history, &dir, reference);
        assert_eq!(calibration.source_week, "2026-W29");
        assert_eq!(calibration.tokens, 100_000);
        assert!((calibration.percent - 10.0).abs() < f64::EPSILON);
        assert!((calibration.tokens_per_percent - 10_000.0).abs() < f64::EPSILON);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn classifies_real_claude_desktop_windows_only() {
        let claude =
            r"C:\Users\Admin\AppData\Local\AnthropicClaude\app-1.24012.9\claude.exe";
        assert_eq!(
            classify_claude_window(claude, "Design"),
            Some(ClaudeSurface::Design)
        );
        assert_eq!(
            classify_claude_window(claude, "Claude"),
            Some(ClaudeSurface::Chat)
        );
        assert_eq!(
            classify_claude_window(r"C:\tools\claude-code\claude.exe", "Claude"),
            None
        );
    }
}
