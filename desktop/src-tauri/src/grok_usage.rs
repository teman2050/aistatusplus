//! Read the billing snapshots written by Grok Build's Terminal UI.
//! These snapshots contain the provider's period and allowance, without needing account credentials.
use crate::store::Store;
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::{thread, time::Duration};

const BILLING_MESSAGE: &str = "billing: fetched credits config";
const TAIL_BYTES: u64 = 512 * 1024;

#[derive(Debug, PartialEq)]
enum Period {
    Week,
    Month,
}

#[derive(Debug, PartialEq)]
struct Snapshot {
    period: Period,
    used: f64,
    reset: i64,
    sampled_at: i64,
    prepaid_cents: Option<u64>,
}

fn epoch(value: &Value) -> Option<i64> {
    let text = value.as_str()?;
    DateTime::parse_from_rfc3339(text).ok().map(|date| date.timestamp())
}

fn parse(line: &[u8], now: i64) -> Option<Snapshot> {
    let entry: Value = serde_json::from_slice(line).ok()?;
    let message = entry["message"].as_str().or(entry["msg"].as_str())?;
    if message != BILLING_MESSAGE {
        return None;
    }
    let sampled_at = epoch(&entry["timestamp"]).or_else(|| epoch(&entry["ts"]))?;
    let config = &entry["ctx"]["config"];
    let window = &config["currentPeriod"];
    let period = match window["type"].as_str()? {
        "USAGE_PERIOD_TYPE_WEEKLY" => Period::Week,
        "USAGE_PERIOD_TYPE_MONTHLY" => Period::Month,
        _ => return None,
    };
    let reset = epoch(&window["end"])?;
    let used = config["creditUsagePercent"]
        .as_f64()
        .filter(|value| (0.0..=100.0).contains(value))?;
    if sampled_at > now || reset <= now || epoch(&window["start"]).is_some_and(|start| sampled_at < start) {
        return None;
    }
    // Grok's proto JSON encodes zero cents as an empty object. An absent object is unknown.
    let prepaid_cents = config["prepaidBalance"].as_object().and_then(|amount| {
        if amount.is_empty() {
            return Some(0);
        }
        let value = amount.get("val")?;
        value.as_u64().or_else(|| value.as_str()?.parse().ok())
    });
    Some(Snapshot { period, used, reset, sampled_at, prepaid_cents })
}

fn read_latest(path: &Path, now: i64) -> Option<Snapshot> {
    let mut file = File::open(path).ok()?;
    let start = file.metadata().ok()?.len().saturating_sub(TAIL_BYTES);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut tail = Vec::new();
    file.take(TAIL_BYTES).read_to_end(&mut tail).ok()?;
    tail.split(|b| *b == b'\n')
        .rev()
        .filter(|line| line.windows(BILLING_MESSAGE.len()).any(|part| part == BILLING_MESSAGE.as_bytes()))
        .find_map(|line| parse(line, now))
}

fn apply(store: &mut Store, sample: Snapshot) {
    // Keep the existing tool key used by settings, usage history, and relay clients.
    let mut quota = store.quota_usage_for("cursor").unwrap_or_default();
    if sample.sampled_at <= quota.extras_updated_at {
        return;
    }
    match sample.period {
        Period::Week => {
            quota.week_used = sample.used;
            quota.week_reset = sample.reset;
        }
        Period::Month => {
            quota.week_used = 0.0;
            quota.week_reset = 0;
            quota.month_used = sample.used;
            quota.month_reset = sample.reset;
        }
    }
    quota.extras_updated_at = sample.sampled_at;
    quota.promotional_credit = sample.prepaid_cents.map(|cents| format!("${}.{:02}", cents / 100, cents % 100));
    store.set_quota_usage("cursor", Some(quota));
}

fn log_path() -> PathBuf {
    std::env::var_os("GROK_HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::claude_hooks::home_dir().join(".grok"))
        .join("logs")
        .join("unified.jsonl")
}

pub(crate) fn start(store: Arc<Mutex<Store>>) {
    let path = log_path();
    thread::spawn(move || loop {
        if let Some(sample) = read_latest(&path, Utc::now().timestamp()) {
            apply(&mut store.lock().unwrap(), sample);
        }
        thread::sleep(Duration::from_secs(30));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry(period: &str, used: Value, balance: Value) -> Value {
        json!({
            "timestamp": "2026-12-05T10:00:00Z",
            "message": BILLING_MESSAGE,
            "ctx": { "config": {
                "creditUsagePercent": used,
                "currentPeriod": {
                    "type": period,
                    "start": "2026-12-01T00:00:00Z",
                    "end": "2026-12-08T00:00:00Z",
                },
                "prepaidBalance": balance,
            } },
        })
    }

    fn now() -> i64 {
        epoch(&json!("2026-12-05T12:00:00Z")).unwrap()
    }

    #[test]
    fn grok_build_reads_the_weekly_pool_and_preserves_legacy_month_data() {
        let mut store = Store::new();
        store.set_quota_usage("cursor", Some(crate::store::QuotaUsage {
            month_used: 68.0,
            month_reset: now() + 60,
            ..Default::default()
        }));
        let line = entry("USAGE_PERIOD_TYPE_WEEKLY", json!(0), json!({"val": "1250"}));
        let snapshot = parse(line.to_string().as_bytes(), now()).unwrap();
        apply(&mut store, snapshot);
        let quota = store.quota_usage_for("cursor").unwrap();
        assert_eq!(quota.week_used, 0.0);
        assert!(quota.week_reset > now());
        assert_eq!(quota.month_used, 68.0);
        assert_eq!(quota.promotional_credit.as_deref(), Some("$12.50"));
        let stale = entry("USAGE_PERIOD_TYPE_WEEKLY", json!(99), json!({}));
        apply(&mut store, parse(stale.to_string().as_bytes(), now()).unwrap());
        assert_eq!(store.quota_usage_for("cursor").unwrap(), quota);
    }

    #[test]
    fn grok_build_checks_the_period_percentage_and_expiry() {
        let monthly = entry("USAGE_PERIOD_TYPE_MONTHLY", json!(42.5), json!({}));
        let got = parse(monthly.to_string().as_bytes(), now()).unwrap();
        assert_eq!(got.period, Period::Month);
        assert_eq!(got.prepaid_cents, Some(0));
        assert!(parse(monthly.to_string().as_bytes(), got.reset).is_none());
        for (period, used) in [
            ("USAGE_PERIOD_TYPE_UNSPECIFIED", json!(20)),
            ("USAGE_PERIOD_TYPE_WEEKLY", json!(null)),
            ("USAGE_PERIOD_TYPE_WEEKLY", json!(112)),
        ] {
            let line = entry(period, used, Value::Null);
            assert!(parse(line.to_string().as_bytes(), now()).is_none());
        }
    }

    #[test]
    fn grok_build_log_reaches_the_running_desktop_api() {
        let path = std::env::temp_dir().join(format!(
            "aistatus-grok-usage-test-{}.jsonl",
            std::process::id()
        ));
        let line = entry("USAGE_PERIOD_TYPE_WEEKLY", json!(38.25), json!({"val": 1250}));
        std::fs::write(&path, format!("{line}\n{{\"msg\":\"an unrelated record\"}}\n")).unwrap();
        let sample = read_latest(&path, now()).unwrap();
        std::fs::remove_file(path).unwrap();

        let store = Arc::new(Mutex::new(Store::new()));
        apply(&mut store.lock().unwrap(), sample);
        let port = crate::server::start(store, &[7999, 8001, 8003]).unwrap();
        let body = ureq::get(&format!("http://127.0.0.1:{port}/api/tools"))
            .call().unwrap().into_string().unwrap();
        let parsed: Value = serde_json::from_str(&body).unwrap();
        let quota = &parsed["quota_usage"]["cursor"];
        assert_eq!(quota["week_used"], 38.25);
        assert_eq!(quota["promotional_credit"], "$12.50");
        assert_eq!(quota["month_reset"], 0);
    }
}
