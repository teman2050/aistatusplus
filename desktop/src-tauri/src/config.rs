use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// User settings, persisted to config.json in the app config directory.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub theme: String,          // "dark" | "light"
    pub floating_visible: bool, // whether the floating widget is shown
    #[serde(default = "default_floating_surface")]
    pub floating_surface: String, // "classic" | "hud"
    pub opacity: f64,           // 0.6 ~ 1.0, floating widget only
    pub always_on_top: bool,
    pub tools_enabled: HashMap<String, bool>, // tool_id -> shown or not
    pub network_probe: bool,    // whether to run network probing
    #[serde(default)]
    pub launch_at_login: bool, // launch at login
    #[serde(default)]
    pub menubar_progress: bool, // show progress rings in the menu bar (max 4)
    #[serde(default)]
    pub compact: bool, // legacy mirror of view_mode == "compact"; kept so an older build downgrades cleanly
    // Absent (older config) deserializes to "", which `normalize_view_mode` resolves from `compact`.
    #[serde(default)]
    pub view_mode: String, // floating widget: "normal" | "compact" | "full"
    #[serde(default = "default_lang")]
    pub language: String, // "auto" | "zh" | "en"
    #[serde(default = "default_true")]
    pub claude_hooks: bool, // auto-manage Claude Code hook entries (built-in hook client)
    #[serde(default = "default_true")]
    pub codex_notify: bool, // auto-manage the Codex notify entry (chains any original notifier)
    #[serde(default = "default_true")]
    pub cursor_hooks: bool, // auto-manage Cursor hook entries (built-in hook client)
    #[serde(default)]
    pub device_api: bool, // LAN device API for hardware displays (ESP32 etc.); off = loopback only
    #[serde(default = "default_device_port")]
    pub device_api_port: u16,
    #[serde(default)]
    pub device_api_token: String, // optional; empty = no auth on the device API
    // Fixed in the UI; kept internal so tests and legacy config can still deserialize cleanly.
    #[serde(default = "default_relay_url", skip_serializing)]
    pub relay_url: String,
    #[serde(default)]
    pub relay_token: String, // one X-Token for both reporting and reading the aggregate
    // Upgrade-only compatibility: old builds persisted a second read-token field. It is accepted
    // once during deserialization, migrated into `relay_token`, and never written back out.
    #[serde(default, rename = "relay_read_token", skip_serializing)]
    pub legacy_relay_read_token: String,
    #[serde(default)]
    pub node_id: String, // stable per-machine id; generated once on first run
    #[serde(default = "default_node_name")]
    pub node_name: String, // friendly name shown for this machine in the aggregate
}

fn default_lang() -> String {
    "auto".to_string()
}

fn default_view_mode() -> String {
    "normal".to_string()
}

fn default_floating_surface() -> String {
    "classic".to_string()
}

pub fn normalize_floating_surface(surface: &str) -> String {
    match surface {
        "hud" => "hud".to_string(),
        _ => "classic".to_string(),
    }
}

/// The floating widget's three views. Anything else on disk (older build, hand-edited file)
/// falls back to the legacy `compact` flag rather than rendering an unknown mode.
pub fn normalize_view_mode(mode: &str, legacy_compact: bool) -> String {
    match mode {
        "normal" | "compact" | "full" => mode.to_string(),
        _ if legacy_compact => "compact".to_string(),
        _ => "normal".to_string(),
    }
}

fn default_true() -> bool {
    true
}

fn default_device_port() -> u16 {
    7788
}

pub const DEFAULT_RELAY_URL: &str = "https://aistatusplus.whereismytoken.com";

fn default_relay_url() -> String {
    DEFAULT_RELAY_URL.to_string()
}

fn default_node_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "AIStatus+ node".to_string())
}

/// Stable per-machine node id. It is deterministic so deleting/recreating app config does not
/// create another cloud node for the same computer.
fn generate_node_id() -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    "aistatusplus-node-v1".hash(&mut h);
    default_node_name().to_ascii_lowercase().hash(&mut h);
    std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_default()
        .to_ascii_lowercase()
        .hash(&mut h);
    let a = h.finish();
    a.hash(&mut h);
    let b = h.finish();
    format!("{a:016x}{b:016x}")
}

impl Default for Config {
    fn default() -> Self {
        let mut tools = HashMap::new();
        tools.insert("claude_code".to_string(), true);
        tools.insert("codex".to_string(), true);
        tools.insert("cursor".to_string(), true);
        Config {
            theme: "dark".to_string(),
            floating_visible: true,
            floating_surface: default_floating_surface(),
            opacity: 0.95,
            always_on_top: true,
            tools_enabled: tools,
            network_probe: true,
            launch_at_login: false,
            menubar_progress: false,
            compact: false,
            view_mode: default_view_mode(),
            language: "auto".to_string(),
            claude_hooks: true,
            codex_notify: true,
            cursor_hooks: true,
            device_api: false,
            device_api_port: 7788,
            device_api_token: String::new(),
            relay_url: default_relay_url(),
            relay_token: String::new(),
            legacy_relay_read_token: String::new(),
            node_id: String::new(),
            node_name: default_node_name(),
        }
    }
}

/// Launch at login: write/remove a macOS LaunchAgent plist (no third-party deps).
pub fn apply_launch_at_login(enabled: bool) {
    let home = match std::env::var("HOME") {
        Ok(h) => h,
        Err(_) => return,
    };
    let dir = PathBuf::from(&home).join("Library/LaunchAgents");
    let plist = dir.join("com.aistatus.app.plist");
    if !enabled {
        let _ = fs::remove_file(&plist);
        return;
    }
    let exe = std::env::current_exe()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    if exe.is_empty() {
        return;
    }
    let _ = fs::create_dir_all(&dir);
    let content = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
<plist version=\"1.0\"><dict>\n\
  <key>Label</key><string>com.aistatus.app</string>\n\
  <key>ProgramArguments</key><array><string>{exe}</string></array>\n\
  <key>RunAtLoad</key><true/>\n\
</dict></plist>\n"
    );
    let _ = fs::write(&plist, content);
}

/// Shared config (the net thread and commands share one Arc).
pub struct ConfigState(pub Arc<Mutex<Config>>);
/// Config directory (for saving).
pub struct ConfigDir(pub PathBuf);

fn config_path(dir: &PathBuf) -> PathBuf {
    dir.join("config.json")
}

pub fn load(dir: &PathBuf) -> Config {
    let path = config_path(dir);
    let mut config = fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<Config>(&s).ok())
        .unwrap_or_default();
    let mut changed = false;
    let floating_surface = normalize_floating_surface(&config.floating_surface);
    if config.floating_surface != floating_surface {
        config.floating_surface = floating_surface;
        changed = true;
    }
    // Configs written before view_mode existed only carry `compact`; carry that choice over.
    config.view_mode = normalize_view_mode(&config.view_mode, config.compact);
    config.compact = config.view_mode == "compact";
    // Old dual-token builds stored the aggregate access token separately. That token is the best
    // single-token choice because the simplified relay accepts it for both report and summary.
    if !config.legacy_relay_read_token.trim().is_empty() {
        config.relay_token = config.legacy_relay_read_token.clone();
        config.legacy_relay_read_token.clear();
        changed = true;
    }
    if config.relay_url != DEFAULT_RELAY_URL {
        config.relay_url = default_relay_url();
        changed = true;
    }
    // Generate and persist a stable node id on first run.
    if config.node_id.is_empty() {
        config.node_id = generate_node_id();
        changed = true;
    }
    if changed {
        save(dir, &config);
    }
    config
}

pub fn save(dir: &PathBuf, config: &Config) {
    let _ = fs::create_dir_all(dir);
    if let Ok(s) = serde_json::to_string_pretty(config) {
        let _ = fs::write(config_path(dir), s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_keeps_known_modes() {
        for mode in ["normal", "compact", "full"] {
            assert_eq!(normalize_view_mode(mode, false), mode);
            assert_eq!(normalize_view_mode(mode, true), mode);
        }
    }

    #[test]
    fn normalize_floating_surface_keeps_hud_and_defaults_to_classic() {
        assert_eq!(normalize_floating_surface("hud"), "hud");
        assert_eq!(normalize_floating_surface("classic"), "classic");
        assert_eq!(normalize_floating_surface("bogus"), "classic");
    }

    #[test]
    fn normalize_falls_back_to_the_legacy_compact_flag() {
        // A config written before view_mode existed deserializes it as "" — the user's compact
        // choice has to survive the upgrade instead of snapping back to normal.
        assert_eq!(normalize_view_mode("", true), "compact");
        assert_eq!(normalize_view_mode("", false), "normal");
        assert_eq!(normalize_view_mode("bogus", false), "normal");
    }

    #[test]
    fn load_migrates_a_legacy_compact_config() {
        let dir = std::env::temp_dir().join(format!("aistatus-cfg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            config_path(&dir),
            r#"{"theme":"dark","floating_visible":true,"opacity":0.95,"always_on_top":true,
                "tools_enabled":{},"network_probe":true,"compact":true,"node_id":"keep-me"}"#,
        )
        .unwrap();
        let cfg = load(&dir);
        assert_eq!(cfg.view_mode, "compact");
        assert!(cfg.compact);
        assert_eq!(cfg.node_id, "keep-me");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_defaults_a_fresh_config_to_normal() {
        let dir = std::env::temp_dir().join(format!("aistatus-cfg-new-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let cfg = load(&dir);
        assert_eq!(cfg.view_mode, "normal");
        assert!(!cfg.compact);
        assert!(!cfg.node_id.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn generated_node_id_is_stable_for_the_same_machine() {
        assert_eq!(generate_node_id(), generate_node_id());
    }

    #[test]
    fn load_migrates_two_relay_tokens_to_one_and_drops_the_legacy_key() {
        let dir = std::env::temp_dir().join(format!("aistatus-cfg-token-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut raw = serde_json::to_value(Config::default()).unwrap();
        raw["relay_token"] = serde_json::json!("old-push");
        raw["relay_read_token"] = serde_json::json!("one-token");
        raw["relay_url"] = serde_json::json!("");
        raw["node_id"] = serde_json::json!("keep-me");
        fs::write(config_path(&dir), serde_json::to_string(&raw).unwrap()).unwrap();
        let cfg = load(&dir);
        assert_eq!(cfg.relay_token, "one-token");
        assert!(cfg.legacy_relay_read_token.is_empty());
        let saved = fs::read_to_string(config_path(&dir)).unwrap();
        assert!(saved.contains(r#""relay_token": "one-token""#));
        assert!(!saved.contains("relay_read_token"));
        assert!(!saved.contains("relay_url"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_legacy_relay_url_is_replaced_with_the_fixed_default() {
        for (index, old_url) in ["", "https://other.example"].iter().enumerate() {
            let dir = std::env::temp_dir().join(format!(
                "aistatus-cfg-url-{}-{index}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            let mut raw = serde_json::to_value(Config::default()).unwrap();
            raw["relay_url"] = serde_json::json!(old_url);
            raw["node_id"] = serde_json::json!("keep-me");
            fs::write(config_path(&dir), serde_json::to_string(&raw).unwrap()).unwrap();
            let cfg = load(&dir);
            assert_eq!(cfg.relay_url, DEFAULT_RELAY_URL);
            assert!(!fs::read_to_string(config_path(&dir)).unwrap().contains("relay_url"));
            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn unified_relay_token_roundtrip_has_no_second_token_or_address_key() {
        let mut cfg = Config::default();
        cfg.relay_token = "one-token".to_string();
        let serialized = serde_json::to_string(&cfg).unwrap();
        assert!(serialized.contains(r#""relay_token":"one-token""#));
        assert!(!serialized.contains("relay_read_token"));
        assert!(!serialized.contains("relay_url"));
        let restored: Config = serde_json::from_str(&serialized).unwrap();
        assert_eq!(restored.relay_token, "one-token");
        assert_eq!(restored.relay_url, DEFAULT_RELAY_URL);
    }

    #[test]
    fn legacy_push_only_token_is_preserved() {
        let mut raw = serde_json::to_value(Config::default()).unwrap();
        raw["relay_token"] = serde_json::json!("device-token");
        let cfg: Config = serde_json::from_value(raw).unwrap();
        assert_eq!(cfg.relay_token, "device-token");
        assert!(cfg.legacy_relay_read_token.is_empty());
    }
}
