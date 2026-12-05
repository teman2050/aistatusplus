//! AIStatus+ cloud relay — aggregator behind `aistatusplus.whereismytoken.com`.
//!
//! Each AIStatus+ desktop uses one relay token for both reporting its raw snapshot
//! (`POST /api/node/report`) and reading the combined list (`GET /api/nodes/summary`).
//! The access token works as that relay token; legacy registered device tokens remain valid for
//! these two node-status routes only. Aggregation lives here so the ESP32 makes one request.
//!
//! Auth:
//!   ACCESS_TOKEN  one relay/admin secret; accepted for report, summary and /api/admin/*.
//!                 Empty = dev mode: everything open (no auth). Set it to enable secure mode.
//!   Legacy per-node tokens remain accepted for report+summary, but never gain admin privileges.
//!
//! Env: PORT (7810), ACCESS_TOKEN (""), ONLINE_TTL (30), PRUNE_TTL (3600).
//!
//! This Rust build is the local, testable reference; the deployed relay is `relay/php/`.

use serde_json::{json, Value};
use std::collections::hash_map::RandomState;
use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use tiny_http::{Header, Method, Request, Response, Server};

const PROTOCOL_VERSION: u64 = 2;
const BOARD_HTML: &str = include_str!("../../web/board.html");

type Resp = Response<std::io::Cursor<Vec<u8>>>;

/// One node's latest report plus when we received it.
struct Node {
    ts: u64,
    body: Value,
}

/// A legacy registered per-node token, still valid for report+summary only.
struct TokenEntry {
    label: String,
    created: u64,
    last_seen: u64,
    node_id: String,
}

struct State {
    nodes: Mutex<HashMap<String, Node>>,
    tokens: Mutex<HashMap<String, TokenEntry>>,
}

struct Config {
    access_token: String,
    online_ttl: u64,
    prune_ttl: u64,
}

impl Config {
    fn secure(&self) -> bool {
        !self.access_token.is_empty()
    }
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// OS-seeded random 32-hex token (RandomState reseeds from the OS each call).
fn gen_token() -> String {
    let mut out = String::new();
    for i in 0..2u64 {
        let mut h = RandomState::new().build_hasher();
        h.write_u64(now_unix().wrapping_add(i));
        h.write_usize(out.len());
        out.push_str(&format!("{:016x}", h.finish()));
    }
    out
}

fn json_response(status: u16, body: String) -> Resp {
    let mut resp = Response::from_string(body).with_status_code(status);
    for (k, v) in [
        ("Content-Type", "application/json"),
        ("Access-Control-Allow-Origin", "*"),
        ("Access-Control-Allow-Methods", "GET, POST, OPTIONS"),
        ("Access-Control-Allow-Headers", "Content-Type, X-Token"),
    ] {
        resp.add_header(Header::from_bytes(k.as_bytes(), v.as_bytes()).unwrap());
    }
    resp
}

fn req_token(req: &Request, url: &str) -> Option<String> {
    if let Some(q) = url.split('?').nth(1) {
        for kv in q.split('&') {
            if let Some(t) = kv.strip_prefix("token=") {
                return Some(t.to_string());
            }
        }
    }
    req.headers()
        .iter()
        .find(|h| h.field.equiv("X-Token"))
        .map(|h| h.value.as_str().to_string())
}

/// Access-token gate (admin/read). Open when ACCESS_TOKEN is unset (dev mode).
fn access_ok(cfg: &Config, token: Option<&str>) -> bool {
    !cfg.secure() || token == Some(cfg.access_token.as_str())
}

/// Node-status read/write gate. The one access token works everywhere; legacy registered device
/// tokens remain compatible for report+summary only and never pass the admin `access_ok` gate.
fn report_or_summary_ok(st: &State, cfg: &Config, token: Option<&str>) -> bool {
    if access_ok(cfg, token) {
        return true;
    }
    token
        .map(|value| st.tokens.lock().unwrap().contains_key(value))
        .unwrap_or(false)
}

fn read_body(req: &mut Request) -> Option<Value> {
    let mut raw = String::new();
    if req.as_reader().read_to_string(&mut raw).is_err() {
        return None;
    }
    let raw = raw.trim_start_matches('\u{feff}').trim();
    serde_json::from_str::<Value>(raw).ok()
}

/// Compatibility key for duplicate records created before registered tokens owned a node id.
/// Display names remain presentation only; arbitrary future renames use `previous_id` below.
fn canonical_machine_name(name: &str) -> String {
    name.chars().filter(|c| !c.is_whitespace()).flat_map(char::to_lowercase).collect()
}

fn apply_report(
    nodes: &mut HashMap<String, Node>,
    now: u64,
    prune_ttl: u64,
    previous_id: Option<&str>,
    body: Value,
) -> Result<String, &'static str> {
    let id = body
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or("missing id")?
        .to_string();
    let incoming_name = body
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(canonical_machine_name);
    nodes.retain(|_, n| now.saturating_sub(n.ts) <= prune_ttl);
    // A registered per-device token replaces its previous node even after an arbitrary rename.
    // Compact-name matching repairs older duplicates such as "Win Home" and "winhome".
    nodes.retain(|old_id, n| {
        if old_id == &id {
            return true;
        }
        let same_token_device = previous_id == Some(old_id.as_str());
        let same_legacy_name = incoming_name.as_ref().is_some_and(|name| {
            n.body
                .get("name")
                .and_then(Value::as_str)
                .map(canonical_machine_name)
                .as_deref()
                == Some(name.as_str())
        });
        !same_token_device && !same_legacy_name
    });
    nodes.insert(id.clone(), Node { ts: now, body });
    Ok(id)
}

fn build_nodes(nodes: &HashMap<String, Node>, now: u64, online_ttl: u64) -> Value {
    let mut arr: Vec<Value> = nodes
        .iter()
        .map(|(id, n)| {
            let online = now.saturating_sub(n.ts) < online_ttl;
            let mut obj = match &n.body {
                Value::Object(m) => m.clone(),
                _ => serde_json::Map::new(),
            };
            if let Some(Value::Array(tools)) = obj.get_mut("tools") {
                for tool in tools {
                    if tool.get("tool_id").and_then(Value::as_str) == Some("codex") {
                        if let Value::Object(fields) = tool {
                            fields.insert("tool_name".to_string(), json!("ChatGPT"));
                        }
                    }
                }
            }
            obj.insert("id".to_string(), json!(id));
            obj.insert("online".to_string(), json!(online));
            obj.insert("ts".to_string(), json!(n.ts));
            Value::Object(obj)
        })
        .collect();
    arr.sort_by(|a, b| {
        let ka = (a["name"].as_str().unwrap_or(""), a["id"].as_str().unwrap_or(""));
        let kb = (b["name"].as_str().unwrap_or(""), b["id"].as_str().unwrap_or(""));
        ka.cmp(&kb)
    });
    json!({ "ok": true, "v": PROTOCOL_VERSION, "nodes": arr })
}

fn tokens_list(tokens: &HashMap<String, TokenEntry>, now: u64, online_ttl: u64) -> Value {
    let mut arr: Vec<Value> = tokens
        .iter()
        .map(|(tok, e)| {
            json!({
                "token": tok,
                "label": e.label,
                "created": e.created,
                "last_seen": e.last_seen,
                "node_id": e.node_id,
                "online": e.last_seen > 0 && now.saturating_sub(e.last_seen) < online_ttl,
            })
        })
        .collect();
    arr.sort_by(|a, b| a["label"].as_str().unwrap_or("").cmp(b["label"].as_str().unwrap_or("")));
    json!({ "ok": true, "tokens": arr })
}

fn handle(req: &mut Request, st: &State, cfg: &Config) -> Resp {
    let method = req.method().clone();
    let url = req.url().to_string();
    let path = url.split('?').next().unwrap_or("").to_string();
    if method == Method::Options {
        return json_response(204, String::new());
    }
    let token = req_token(req, &url);
    let now = now_unix();

    match (method, path.as_str()) {
        (Method::Get, "/") | (Method::Get, "/board") => {
            let mut resp = Response::from_string(BOARD_HTML).with_status_code(200);
            resp.add_header(Header::from_bytes(b"Content-Type", b"text/html; charset=utf-8").unwrap());
            resp
        }
        (Method::Get, "/api/ping") => json_response(
            200,
            format!(r#"{{"ok":true,"app":"aistatusplus-relay","v":{PROTOCOL_VERSION},"secure":{}}}"#, cfg.secure()),
        ),

        (Method::Post, "/api/node/report") => {
            if !report_or_summary_ok(st, cfg, token.as_deref()) {
                return json_response(401, r#"{"ok":false,"error":"unauthorized"}"#.to_string());
            }
            let Some(body) = read_body(req) else {
                return json_response(400, r#"{"ok":false,"error":"bad json"}"#.to_string());
            };
            let previous_id = token.as_deref().and_then(|value| {
                st.tokens.lock().unwrap().get(value).map(|entry| entry.node_id.clone())
            });
            let mut nodes = st.nodes.lock().unwrap();
            match apply_report(&mut nodes, now, cfg.prune_ttl, previous_id.as_deref(), body) {
                Ok(id) => {
                    if let Some(t) = token.as_deref() {
                        if let Some(e) = st.tokens.lock().unwrap().get_mut(t) {
                            e.last_seen = now;
                            e.node_id = id.clone();
                        }
                    }
                    json_response(200, json!({"ok": true, "id": id}).to_string())
                }
                Err(e) => json_response(400, json!({"ok": false, "error": e}).to_string()),
            }
        }

        (Method::Get, "/api/nodes/summary") => {
            if !report_or_summary_ok(st, cfg, token.as_deref()) {
                return json_response(401, r#"{"ok":false,"error":"unauthorized"}"#.to_string());
            }
            let nodes = st.nodes.lock().unwrap();
            json_response(200, build_nodes(&nodes, now, cfg.online_ttl).to_string())
        }

        // ---- admin (access token) ----
        (Method::Get, "/api/admin/tokens") => {
            if !access_ok(cfg, token.as_deref()) {
                return json_response(401, r#"{"ok":false,"error":"unauthorized"}"#.to_string());
            }
            let tokens = st.tokens.lock().unwrap();
            json_response(200, tokens_list(&tokens, now, cfg.online_ttl).to_string())
        }
        (Method::Post, "/api/admin/tokens") => {
            if !access_ok(cfg, token.as_deref()) {
                return json_response(401, r#"{"ok":false,"error":"unauthorized"}"#.to_string());
            }
            let label = read_body(req)
                .and_then(|b| b.get("label").and_then(Value::as_str).map(str::to_string))
                .unwrap_or_default();
            let tok = gen_token();
            st.tokens.lock().unwrap().insert(
                tok.clone(),
                TokenEntry { label, created: now, last_seen: 0, node_id: String::new() },
            );
            json_response(200, json!({"ok": true, "token": tok}).to_string())
        }
        (Method::Post, "/api/admin/tokens/delete") => {
            if !access_ok(cfg, token.as_deref()) {
                return json_response(401, r#"{"ok":false,"error":"unauthorized"}"#.to_string());
            }
            let t = read_body(req).and_then(|b| b.get("token").and_then(Value::as_str).map(str::to_string));
            if let Some(t) = t {
                st.tokens.lock().unwrap().remove(&t);
            }
            json_response(200, r#"{"ok":true}"#.to_string())
        }
        (Method::Post, "/api/node/delete") => {
            if !access_ok(cfg, token.as_deref()) {
                return json_response(401, r#"{"ok":false,"error":"unauthorized"}"#.to_string());
            }
            let id = read_body(req).and_then(|b| b.get("id").and_then(Value::as_str).map(str::to_string));
            if let Some(id) = id {
                st.nodes.lock().unwrap().remove(&id);
            }
            json_response(200, r#"{"ok":true}"#.to_string())
        }

        _ => json_response(404, r#"{"ok":false,"error":"not_found"}"#.to_string()),
    }
}

fn env_u64(key: &str, default: u64) -> u64 {
    std::env::var(key).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

fn main() {
    let port = env_u64("PORT", 7810) as u16;
    let cfg = Config {
        access_token: std::env::var("ACCESS_TOKEN").unwrap_or_default(),
        online_ttl: env_u64("ONLINE_TTL", 30),
        prune_ttl: env_u64("PRUNE_TTL", 3600),
    };
    if !cfg.secure() {
        eprintln!("[relay] WARNING: ACCESS_TOKEN empty — dev mode, no auth");
    }
    let st = State {
        nodes: Mutex::new(HashMap::new()),
        tokens: Mutex::new(HashMap::new()),
    };
    let server = match Server::http(("0.0.0.0", port)) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[relay] failed to bind 0.0.0.0:{port}: {e}");
            std::process::exit(1);
        }
    };
    eprintln!("[relay] listening on 0.0.0.0:{port} (secure={})", cfg.secure());
    for mut req in server.incoming_requests() {
        let resp = handle(&mut req, &st, &cfg);
        let _ = req.respond(resp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(id: &str, name: &str, st: &str) -> Value {
        json!({ "id": id, "name": name, "tools": [{ "tool_id": "claude_code", "st": st }] })
    }

    #[test]
    fn report_then_summary_roundtrips() {
        let mut nodes = HashMap::new();
        apply_report(&mut nodes, 1000, 3600, None, report("pc-a", "PC-A", "RUN")).unwrap();
        apply_report(&mut nodes, 1000, 3600, None, report("pc-b", "PC-B", "IDLE")).unwrap();
        let v = build_nodes(&nodes, 1005, 30);
        let arr = v["nodes"].as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0]["name"], "PC-A");
        assert_eq!(arr[0]["online"], true);
    }

    #[test]
    fn stale_offline_then_pruned() {
        let mut nodes = HashMap::new();
        apply_report(&mut nodes, 1000, 3600, None, report("a", "A", "RUN")).unwrap();
        assert_eq!(build_nodes(&nodes, 1040, 30)["nodes"][0]["online"], false);
        apply_report(&mut nodes, 1000 + 4000, 3600, None, report("b", "B", "RUN")).unwrap();
        assert!(!nodes.contains_key("a") && nodes.contains_key("b"));
    }

    #[test]
    fn report_without_id_rejected() {
        let mut nodes = HashMap::new();
        assert_eq!(apply_report(&mut nodes, 1, 3600, None, json!({"name": "x"})), Err("missing id"));
    }

    #[test]
    fn a_new_id_for_the_same_machine_name_replaces_the_stale_node() {
        let mut nodes = HashMap::new();
        apply_report(&mut nodes, 1000, 3600, None, report("old", "Win Home", "RUN")).unwrap();
        apply_report(&mut nodes, 1001, 3600, None, report("new", "winhome", "RUN")).unwrap();
        assert_eq!(nodes.len(), 1);
        assert!(nodes.contains_key("new"));
    }

    #[test]
    fn a_registered_device_token_replaces_its_previous_id_after_an_arbitrary_rename() {
        let mut nodes = HashMap::new();
        apply_report(&mut nodes, 1000, 3600, None, report("old", "Win Home", "RUN")).unwrap();
        apply_report(
            &mut nodes,
            1001,
            3600,
            Some("old"),
            report("new", "Study PC", "IDLE"),
        )
        .unwrap();
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes["new"].body["name"], "Study PC");
    }

    #[test]
    fn access_gate_open_in_dev_enforced_in_secure() {
        let dev = Config { access_token: String::new(), online_ttl: 30, prune_ttl: 3600 };
        assert!(access_ok(&dev, None));
        let sec = Config { access_token: "sek".to_string(), online_ttl: 30, prune_ttl: 3600 };
        assert!(!access_ok(&sec, None));
        assert!(!access_ok(&sec, Some("nope")));
        assert!(access_ok(&sec, Some("sek")));
    }

    #[test]
    fn one_relay_token_gate_accepts_access_or_registered_but_not_invalid() {
        let cfg = Config { access_token: "access".to_string(), online_ttl: 30, prune_ttl: 3600 };
        let mut registered = HashMap::new();
        registered.insert(
            "device".to_string(),
            TokenEntry { label: "PC".to_string(), created: 1, last_seen: 0, node_id: String::new() },
        );
        let st = State { nodes: Mutex::new(HashMap::new()), tokens: Mutex::new(registered) };
        assert!(report_or_summary_ok(&st, &cfg, Some("access")));
        assert!(report_or_summary_ok(&st, &cfg, Some("device")));
        assert!(!report_or_summary_ok(&st, &cfg, Some("wrong")));
        assert!(!report_or_summary_ok(&st, &cfg, None));
        // Registered device tokens are deliberately not admin tokens.
        assert!(!access_ok(&cfg, Some("device")));
    }

    #[test]
    fn tokens_are_unique_hex() {
        let a = gen_token();
        let b = gen_token();
        assert_eq!(a.len(), 32);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    #[test]
    fn token_list_shows_registered() {
        let mut tokens = HashMap::new();
        tokens.insert(
            "t1".to_string(),
            TokenEntry { label: "书房".to_string(), created: 100, last_seen: 900, node_id: "pc-a".to_string() },
        );
        let v = tokens_list(&tokens, 905, 30);
        let arr = v["tokens"].as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["label"], "书房");
        assert_eq!(arr[0]["online"], true);
        assert_eq!(arr[0]["token"], "t1");
    }
}
