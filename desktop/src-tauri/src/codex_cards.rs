//! Read earned-reset cards via the installed, authenticated Codex app server.
//! Only initialize and account/rateLimits/read are sent. No session or redemption is started.
use crate::store::{ResetCreditCard, Store};
use serde_json::{json, Value};
use std::{io::{BufRead, BufReader, Write}, path::{Path, PathBuf}, process::{Command, Stdio}, sync::{mpsc, Arc, Mutex}, thread, time::{Duration, Instant}};

#[derive(Debug, PartialEq)]
pub(crate) struct Cards {
    pub available: u32,
    pub total_earned: Option<u32>,
    pub details: Vec<ResetCreditCard>,
}

pub(crate) fn parse(value: &Value) -> Option<Cards> {
    let root = value.get("rateLimitResetCredits")?;
    let available = root.get("availableCount")?.as_u64().filter(|n| *n <= 10_000)? as u32;
    let total_earned = root.get("totalEarnedCount").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok());
    let mut details = Vec::new();
    if let Some(rows) = root.get("credits").and_then(Value::as_array) {
        if rows.len() > 10_000 { return None; }
        for row in rows.iter().filter(|row| row.get("status").and_then(Value::as_str) == Some("available")).take(32) {
            let time = |key| match row.get(key) {
                None | Some(Value::Null) => Some(0),
                Some(v) => v.as_i64().filter(|n| (0..=253402300799).contains(n)),
            };
            let (Some(granted_at), Some(expires_at)) = (time("grantedAt"), time("expiresAt")) else { continue; };
            if expires_at > 0 && granted_at > expires_at { continue; }
            details.push(ResetCreditCard { granted_at, expires_at });
        }
    }
    if available == 0 { details.clear(); }
    details.sort_by_key(|c| if c.expires_at == 0 { i64::MAX } else { c.expires_at });
    Some(Cards { available, total_earned, details })
}

fn executable() -> Option<PathBuf> {
    let name = if cfg!(windows) { "codex.exe" } else { "codex" };
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let path = dir.join(name);
            if path.is_file() { return Some(path); }
        }
    }
    #[cfg(windows)]
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let dir = PathBuf::from(local).join("OpenAI/Codex/bin");
        let mut candidates: Vec<_> = std::fs::read_dir(dir).ok()?.flatten()
            .map(|entry| entry.path().join("codex.exe")).filter(|p| p.is_file()).collect();
        candidates.sort_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
        if let Some(path) = candidates.pop() { return Some(path); }
    }
    ["/Applications/Codex.app/Contents/Resources/codex", "/opt/homebrew/bin/codex", "/usr/local/bin/codex"]
        .into_iter().map(PathBuf::from).find(|p| p.is_file())
}

fn read_from(exe: &Path) -> Result<Cards, &'static str> {
    let mut command = Command::new(exe);
    command.args(["app-server", "--stdio"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(windows)] {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let mut child = command.spawn().map_err(|_| "codex-start-failed")?;
    let result = (|| {
        let mut input = child.stdin.take().ok_or("codex-stdin")?;
        let output = child.stdout.take().ok_or("codex-stdout")?;
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut reader = BufReader::new(output);
            loop {
                let mut line = Vec::new();
                // Bound each frame; the account response never needs a multi-megabyte line.
                use std::io::Read;
                match reader.by_ref().take(1024 * 1024).read_until(b'\n', &mut line) {
                    Ok(0) | Err(_) => break,
                    _ if line.len() >= 1024 * 1024 => break,
                    _ => if tx.send(line).is_err() { break; },
                }
            }
        });
        let send = |input: &mut std::process::ChildStdin, msg: Value| writeln!(input, "{msg}").map_err(|_| "codex-write-failed");
        send(&mut input, json!({"id":1,"method":"initialize","params":{"clientInfo":{"name":"aistatusplus","version":env!("CARGO_PKG_VERSION")},"capabilities":{"experimentalApi":true}}}))?;
        let deadline = Instant::now() + Duration::from_secs(25);
        loop {
            let line = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).map_err(|_| "codex-account-timeout")?;
            let Ok(msg) = serde_json::from_slice::<Value>(&line) else { continue; };
            let id = msg.get("id").and_then(Value::as_u64);
            if (id == Some(1) || id == Some(2)) && msg.get("error").is_some() { return Err("codex-account-unavailable"); }
            if id == Some(1) {
                send(&mut input, json!({"method":"initialized"}))?;
                send(&mut input, json!({"id":2,"method":"account/rateLimits/read"}))?;
            } else if id == Some(2) {
                return parse(&msg["result"]).ok_or("codex-cards-not-provided");
            }
        }
    })();
    // Only the short-lived child created above is stopped, never the user's Codex process.
    let _ = child.kill();
    let _ = child.wait();
    result
}

fn apply(store: &mut Store, cards: Cards) {
    let mut q = store.quota_usage_for("codex").unwrap_or_default();
    q.reset_credits = Some(cards.available);
    q.reset_credits_expire_at = cards.details.iter().map(|c| c.expires_at).filter(|t| *t > 0).min().unwrap_or(0);
    q.reset_credit_cards = cards.details;
    if let Some(total) = cards.total_earned { q.reset_credits_total_earned = Some(total); }
    q.extras_updated_at = chrono::Utc::now().timestamp();
    store.set_quota_usage("codex", Some(q));
}

pub fn start(store: Arc<Mutex<Store>>) {
    thread::spawn(move || loop {
        if let Some(exe) = executable() {
            match read_from(&exe) {
                Ok(cards) => apply(&mut store.lock().unwrap(), cards),
                Err(reason) => eprintln!("[ai-status] reset cards: {reason}"),
            }
        }
        thread::sleep(Duration::from_secs(300));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keeps_authoritative_count_without_inventing_cumulative_total() {
        let cards = parse(&json!({"rateLimitResetCredits":{"availableCount":3,"credits":[{"status":"available","grantedAt":100,"expiresAt":200},{"status":"consumed","grantedAt":10,"expiresAt":20}]}})).unwrap();
        assert_eq!(cards.available, 3);
        assert_eq!(cards.total_earned, None);
        assert_eq!(cards.details, vec![ResetCreditCard { granted_at:100, expires_at:200 }]);
        assert!(parse(&json!({"rateLimitResetCredits":{"credits":[]}})).is_none());
        assert!(parse(&json!({"rateLimitResetCredits":{"availableCount":-1}})).is_none());
    }
    #[test]
    fn zero_clears_card_details_and_preserves_existing_quota() {
        let mut store = Store::new();
        let mut q = crate::store::QuotaUsage::default();
        q.h5_used = 12.5;
        store.set_quota_usage("codex", Some(q));
        apply(&mut store, parse(&json!({"rateLimitResetCredits":{"availableCount":0,"credits":null}})).unwrap());
        let q = store.quota_usage_for("codex").unwrap();
        assert_eq!(q.h5_used, 12.5);
        assert_eq!(q.reset_credits, Some(0));
        assert!(q.reset_credit_cards.is_empty());
    }
    #[test]
    #[ignore = "explicit read-only live-account verification"]
    fn live_account_read_roundtrips_through_http_without_persisting_user_data() {
        let cards = read_from(&executable().expect("installed Codex")).expect("authenticated read");
        let count = cards.available;
        let store = Arc::new(Mutex::new(Store::new()));
        apply(&mut store.lock().unwrap(), cards);
        let port = crate::server::start(store, &[7991,7993,7995]).unwrap();
        let body = ureq::get(&format!("http://127.0.0.1:{port}/api/tools")).call().unwrap().into_string().unwrap();
        let json: Value = serde_json::from_str(&body).unwrap();
        let quota = &json["quota_usage"]["codex"];
        assert_eq!(quota["reset_credits"], count);
        if let Some(path) = std::env::var_os("AISTATUS_CARDS_EVIDENCE") {
            std::fs::write(path, serde_json::to_vec_pretty(quota).unwrap()).unwrap();
        }
        println!("live cards available={count}; detail rows={}",quota["reset_credit_cards"].as_array().map_or(0,Vec::len));
    }
}
