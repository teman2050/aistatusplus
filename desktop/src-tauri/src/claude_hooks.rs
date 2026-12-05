//! Manage AIStatus+'s own hook entries in Claude Code's global settings
//! (`$CLAUDE_CONFIG_DIR/settings.json`, or `~/.claude/settings.json` by default), so
//! packaged builds connect to Claude Code out of the box
//! without Python or the repo installer scripts.
//!
//! Ownership rule: only entries whose command ends with `--hook claude-plus` (this app
//! acting as the hook client) are ever touched. The `-plus` token is product-specific so
//! this build never disturbs the open-source build's `--hook claude` entries — both can
//! coexist in the same file and each Claude event fires both. Entries from any other tool
//! are preserved as-is, including key order (serde_json's preserve_order keeps layout stable).

use serde_json::{json, Map, Value};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Same event set as scripts/install-claude-hooks.py.
const EVENTS: [&str; 12] = [
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "PermissionRequest",
    "PermissionDenied",
    "Elicitation",
    "Notification",
    "StopFailure",
    "Stop",
    "SessionEnd",
];

pub(crate) fn home_dir() -> PathBuf {
    std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_default()
}

fn resolve_config_dir(home: &Path, configured: Option<OsString>) -> PathBuf {
    configured
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".claude"))
}

/// Claude Code relocates both settings and transcripts when CLAUDE_CONFIG_DIR is set.
/// The reported failure was on Windows (`P:\...`), but the environment-variable lookup
/// and `PathBuf` handling are deliberately platform-neutral: macOS keeps `$HOME/.claude`
/// unless its own `$CLAUDE_CONFIG_DIR` is set. Keep this resolver shared with the transcript
/// watcher so the two detection paths cannot silently point at different installations.
pub(crate) fn claude_config_dir() -> PathBuf {
    resolve_config_dir(&home_dir(), std::env::var_os("CLAUDE_CONFIG_DIR"))
}

fn settings_path() -> PathBuf {
    claude_config_dir().join("settings.json")
}

fn hook_command(exe: &Path) -> String {
    format!("\"{}\" --hook claude-plus", exe.display())
}

const STATUSLINE_MARKER: &str = "--hook claude-status-plus";
const STATUSLINE_CHAIN_ARG: &str = "--chain-hex";

fn hex_encode(value: &str) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(value.len() * 2);
    for byte in value.as_bytes() {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn hex_decode(value: &str) -> Option<String> {
    if value.len() % 2 != 0 {
        return None;
    }
    let mut bytes = Vec::with_capacity(value.len() / 2);
    for pair in value.as_bytes().chunks_exact(2) {
        let pair = std::str::from_utf8(pair).ok()?;
        bytes.push(u8::from_str_radix(pair, 16).ok()?);
    }
    String::from_utf8(bytes).ok()
}

fn statusline_command(exe: &Path, chained: Option<&str>) -> String {
    let mut command = format!("\"{}\" {STATUSLINE_MARKER}", exe.display());
    if let Some(chained) = chained.filter(|command| !command.trim().is_empty()) {
        command.push_str(&format!(" {STATUSLINE_CHAIN_ARG} {}", hex_encode(chained)));
    }
    command
}

fn is_our_statusline(value: &Value) -> bool {
    value["command"]
        .as_str()
        .is_some_and(|command| command.contains(STATUSLINE_MARKER))
}

fn statusline_exe(value: &Value) -> Option<String> {
    let command = value["command"].as_str()?.trim();
    if let Some(rest) = command.strip_prefix('"') {
        return rest.split('"').next().map(str::to_string);
    }
    command
        .split_once(STATUSLINE_MARKER)
        .map(|(exe, _)| exe.trim().to_string())
}

fn statusline_chain(value: &Value) -> Option<String> {
    let command = value["command"].as_str()?;
    let (_, encoded) = command.split_once(&format!(" {STATUSLINE_CHAIN_ARG} "))?;
    hex_decode(encoded.trim())
}

/// Claude Code >=2.1.80 exposes account quota percentages to status-line commands. Install an
/// invisible collector so quota moves while Code is running even when claude.ai/Chrome is closed.
/// A pre-existing user status line is re-run by the hook client and restored exactly on uninstall.
fn sync_statusline(root: &mut Value, exe: &Path, enabled: bool) {
    let Some(object) = root.as_object_mut() else {
        return;
    };

    if !enabled {
        let Some(current) = object.get("statusLine") else {
            return;
        };
        if !is_our_statusline(current) {
            return;
        }
        if let Some(original) = statusline_chain(current) {
            if let Some(statusline) = object.get_mut("statusLine").and_then(Value::as_object_mut) {
                statusline.insert("command".to_string(), Value::String(original));
            }
        } else {
            object.remove("statusLine");
        }
        return;
    }

    match object.get_mut("statusLine") {
        None | Some(Value::Null) => {
            object.insert(
                "statusLine".to_string(),
                json!({"type": "command", "command": statusline_command(exe, None)}),
            );
        }
        Some(current) if is_our_statusline(current) => {
            let live_exe = statusline_exe(current)
                .is_some_and(|path| !path.contains("asb_statusline.py") && Path::new(&path).is_file());
            if !live_exe {
                let chained = statusline_chain(current);
                current["command"] = Value::String(statusline_command(exe, chained.as_deref()));
            }
        }
        Some(current) => {
            let Some(statusline) = current.as_object_mut() else {
                return;
            };
            if statusline
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|kind| kind != "command")
            {
                return;
            }
            let Some(command) = statusline.get("command").and_then(Value::as_str) else {
                return;
            };
            let wrapped = statusline_command(exe, Some(command));
            statusline.insert("command".to_string(), Value::String(wrapped));
        }
    }
}

/// An entry is ours only when a hook command is this app in `claude-plus` hook mode. The
/// open-source build's `--hook claude` entries are foreign and left untouched.
fn is_ours(entry: &Value) -> bool {
    entry["hooks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|h| h["command"].as_str())
        .any(|c| c.trim_end().ends_with("--hook claude-plus"))
}

/// Extract the executable path from a `"<exe>" --hook claude` command.
fn command_exe(entry: &Value) -> Option<String> {
    let cmd = entry["hooks"].as_array()?.first()?["command"].as_str()?;
    let cmd = cmd.trim();
    if let Some(rest) = cmd.strip_prefix('"') {
        return rest.split('"').next().map(str::to_string);
    }
    cmd.strip_suffix("--hook claude-plus")
        .map(|s| s.trim().to_string())
}

fn our_entry(command: &str) -> Value {
    json!({
        "hooks": [{
            "type": "command",
            "command": command,
            "timeout": 5,
            "async": true,
        }]
    })
}

/// Bring one event's entry list to the desired state; foreign entries are never touched.
/// Keeps an existing app-based entry whose executable still exists (so a dev build and an
/// installed build don't fight over the path); anything else of ours is replaced.
fn sync_event(entries: &mut Vec<Value>, command: &str, enabled: bool) {
    let mut keep: Option<Value> = None;
    if enabled {
        keep = entries
            .iter()
            .find(|e| {
                is_ours(e)
                    && command_exe(e).is_some_and(|exe| {
                        !exe.contains("asb_hook.py") && Path::new(&exe).is_file()
                    })
            })
            .cloned()
            .or_else(|| Some(our_entry(command)));
    }
    entries.retain(|e| !is_ours(e));
    if let Some(entry) = keep {
        entries.push(entry);
    }
}

/// Install (or remove) our hook entries in the given settings file. Returns whether the
/// file changed. A missing file is created only when enabling; an unparseable file is
/// left untouched (never clobber the user's settings).
fn apply(path: &Path, exe: &Path, enabled: bool) -> std::io::Result<bool> {
    let original = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if !enabled {
                return Ok(false);
            }
            String::from("{}")
        }
        Err(e) => return Err(e),
    };
    let Ok(mut root) = serde_json::from_str::<Value>(&original) else {
        return Ok(false);
    };
    if !root.is_object() {
        return Ok(false);
    }
    if root["hooks"].is_null() {
        root["hooks"] = Value::Object(Map::new());
    }
    let Some(hooks) = root["hooks"].as_object_mut() else {
        return Ok(false);
    };

    let command = hook_command(exe);
    // Sweep every event key so uninstall/migration also covers events outside EVENTS.
    let mut names: Vec<String> = hooks.keys().cloned().collect();
    for ev in EVENTS {
        if !names.iter().any(|n| n == ev) {
            names.push(ev.to_string());
        }
    }
    for name in names {
        let wanted = enabled && EVENTS.contains(&name.as_str());
        let entries = hooks
            .entry(name.clone())
            .or_insert_with(|| Value::Array(Vec::new()));
        let Some(list) = entries.as_array_mut() else {
            continue;
        };
        sync_event(list, &command, wanted);
        if list.is_empty() {
            hooks.remove(&name);
        }
    }

    sync_statusline(&mut root, exe, enabled);

    let mut updated = serde_json::to_string_pretty(&root).unwrap_or(original.clone());
    updated.push('\n');
    if updated == original {
        return Ok(false);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if path.exists() {
        let backup = path.with_file_name(format!(
            "settings.json.bak-{}",
            chrono::Local::now().format("%Y%m%d-%H%M%S")
        ));
        let _ = std::fs::copy(path, backup);
    }
    std::fs::write(path, updated)?;
    Ok(true)
}

/// Sync the hook installation with the config toggle. Errors are logged, never fatal:
/// the board still runs (process detection / transcript scan) without hooks.
pub fn sync(enabled: bool) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let path = settings_path();
    match apply(&path, &exe, enabled) {
        Ok(true) => eprintln!(
            "[ai-status] claude hooks {} in {}",
            if enabled { "installed" } else { "removed" },
            path.display()
        ),
        Ok(false) => {}
        Err(e) => eprintln!("[ai-status] claude hooks sync failed: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let mut p = std::env::temp_dir();
            p.push(format!("asb_hooks_{tag}_{}", std::process::id()));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(&p).unwrap();
            TempDir(p)
        }
        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn fake_exe(dir: &TempDir) -> PathBuf {
        let exe = dir.path("AI STATUS.exe");
        fs::write(&exe, "x").unwrap();
        exe
    }

    fn foreign_settings() -> String {
        serde_json::to_string_pretty(&json!({
            "hooks": {
                "PreToolUse": [{
                    "matcher": "*",
                    "hooks": [{"type": "command", "command": "py -3 D:/Other/tool_hook.py PreToolUse"}]
                }]
            },
            "otherSetting": true
        }))
        .unwrap()
    }

    #[test]
    fn install_adds_all_events_and_preserves_foreign_entries() {
        let dir = TempDir::new("install");
        let exe = fake_exe(&dir);
        let settings = dir.path("settings.json");
        fs::write(&settings, foreign_settings()).unwrap();

        assert!(apply(&settings, &exe, true).unwrap());
        let root: Value = serde_json::from_str(&fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(root["otherSetting"], true);
        for ev in EVENTS {
            let entries = root["hooks"][ev].as_array().unwrap();
            assert!(entries.iter().any(is_ours), "{ev} missing our entry");
        }
        // the foreign PreToolUse entry is untouched and comes first
        let pre = root["hooks"]["PreToolUse"].as_array().unwrap();
        assert_eq!(pre.len(), 2);
        assert!(pre[0]["hooks"][0]["command"]
            .as_str()
            .unwrap()
            .contains("tool_hook.py"));
        assert!(is_our_statusline(&root["statusLine"]));
    }

    #[test]
    fn install_is_idempotent() {
        let dir = TempDir::new("idem");
        let exe = fake_exe(&dir);
        let settings = dir.path("settings.json");
        assert!(apply(&settings, &exe, true).unwrap());
        assert!(!apply(&settings, &exe, true).unwrap(), "second run must not rewrite");
    }

    #[test]
    fn uninstall_removes_only_our_entries() {
        let dir = TempDir::new("uninstall");
        let exe = fake_exe(&dir);
        let settings = dir.path("settings.json");
        fs::write(&settings, foreign_settings()).unwrap();
        apply(&settings, &exe, true).unwrap();

        assert!(apply(&settings, &exe, false).unwrap());
        let root: Value = serde_json::from_str(&fs::read_to_string(&settings).unwrap()).unwrap();
        let hooks = root["hooks"].as_object().unwrap();
        assert_eq!(hooks.len(), 1, "only the foreign event key remains");
        assert_eq!(root["hooks"]["PreToolUse"].as_array().unwrap().len(), 1);
        assert_eq!(root["otherSetting"], true);
        assert!(root.get("statusLine").is_none());
    }

    #[test]
    fn open_build_hook_entries_are_left_untouched() {
        // The open-source build registers `--hook claude` (no -plus). We must treat those as
        // foreign so both products coexist and each Claude event fires both hooks.
        let dir = TempDir::new("coexist");
        let exe = fake_exe(&dir);
        let settings = dir.path("settings.json");
        let open = json!({
            "hooks": {
                "Stop": [{
                    "hooks": [{"type": "command", "command": "\"C:/Open/AI STATUS.exe\" --hook claude"}]
                }]
            }
        });
        fs::write(&settings, serde_json::to_string_pretty(&open).unwrap()).unwrap();

        assert!(apply(&settings, &exe, true).unwrap());
        let root: Value = serde_json::from_str(&fs::read_to_string(&settings).unwrap()).unwrap();
        let stop = root["hooks"]["Stop"].as_array().unwrap();
        // open entry survives + our claude-plus entry is added alongside it
        assert_eq!(stop.len(), 2);
        assert!(stop.iter().any(|e| e["hooks"][0]["command"]
            .as_str()
            .unwrap()
            .ends_with("--hook claude")));
        assert!(stop.iter().any(is_ours));
        // uninstall removes only ours, leaving the open entry
        assert!(apply(&settings, &exe, false).unwrap());
        let root: Value = serde_json::from_str(&fs::read_to_string(&settings).unwrap()).unwrap();
        let stop = root["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(stop.len(), 1);
        assert!(!stop.iter().any(is_ours));
    }

    #[test]
    fn existing_entry_with_live_exe_is_kept_even_if_path_differs() {
        let dir = TempDir::new("keep");
        let exe_a = fake_exe(&dir);
        let exe_b = dir.path("AI STATUS 2.exe");
        fs::write(&exe_b, "x").unwrap();
        let settings = dir.path("settings.json");
        apply(&settings, &exe_a, true).unwrap();
        // another build syncs: exe_a still exists, so its entries stay put
        assert!(!apply(&settings, &exe_b, true).unwrap());
        // exe_a disappears -> next sync repairs the command to exe_b
        fs::remove_file(&exe_a).unwrap();
        assert!(apply(&settings, &exe_b, true).unwrap());
        let root: Value = serde_json::from_str(&fs::read_to_string(&settings).unwrap()).unwrap();
        let cmd = root["hooks"]["Stop"][0]["hooks"][0]["command"].as_str().unwrap();
        assert!(cmd.contains("AI STATUS 2.exe"));
    }

    #[test]
    fn existing_statusline_is_chained_and_restored_exactly() {
        let dir = TempDir::new("statusline_chain");
        let exe = fake_exe(&dir);
        let settings = dir.path("settings.json");
        let original = "jq -r '.model.display_name'";
        fs::write(
            &settings,
            serde_json::to_string_pretty(&json!({
                "statusLine": {
                    "type": "command",
                    "command": original,
                    "padding": 2,
                    "refreshInterval": 10
                }
            }))
            .unwrap(),
        )
        .unwrap();

        assert!(apply(&settings, &exe, true).unwrap());
        let installed: Value = serde_json::from_str(&fs::read_to_string(&settings).unwrap()).unwrap();
        assert!(is_our_statusline(&installed["statusLine"]));
        assert_eq!(statusline_chain(&installed["statusLine"]).as_deref(), Some(original));
        assert_eq!(installed["statusLine"]["padding"], 2);
        assert_eq!(installed["statusLine"]["refreshInterval"], 10);

        assert!(apply(&settings, &exe, false).unwrap());
        let restored: Value = serde_json::from_str(&fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(restored["statusLine"]["command"], original);
        assert_eq!(restored["statusLine"]["padding"], 2);
        assert_eq!(restored["statusLine"]["refreshInterval"], 10);
    }

    #[test]
    fn foreign_non_command_statusline_is_left_untouched() {
        let dir = TempDir::new("statusline_foreign");
        let exe = fake_exe(&dir);
        let settings = dir.path("settings.json");
        let foreign = json!({"type": "plugin", "command": "foreign-status"});
        fs::write(
            &settings,
            serde_json::to_string_pretty(&json!({"statusLine": foreign})).unwrap(),
        )
        .unwrap();

        assert!(apply(&settings, &exe, true).unwrap());
        let root: Value = serde_json::from_str(&fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(root["statusLine"], foreign);
    }

    #[test]
    fn unparseable_settings_are_left_untouched() {
        let dir = TempDir::new("badjson");
        let exe = fake_exe(&dir);
        let settings = dir.path("settings.json");
        fs::write(&settings, "{ not json").unwrap();
        assert!(!apply(&settings, &exe, true).unwrap());
        assert_eq!(fs::read_to_string(&settings).unwrap(), "{ not json");
    }

    #[test]
    fn config_dir_uses_claude_override_when_present() {
        let home = Path::new("C:/Users/Test");
        assert_eq!(
            resolve_config_dir(home, Some(OsString::from("P:/Claude/config"))),
            PathBuf::from("P:/Claude/config")
        );
    }

    #[test]
    fn config_dir_falls_back_to_home_dot_claude() {
        let windows_home = Path::new("C:/Users/Test");
        assert_eq!(
            resolve_config_dir(windows_home, None),
            PathBuf::from("C:/Users/Test/.claude")
        );
        assert_eq!(
            resolve_config_dir(windows_home, Some(OsString::new())),
            PathBuf::from("C:/Users/Test/.claude")
        );

        let macos_home = Path::new("/Users/test");
        assert_eq!(
            resolve_config_dir(macos_home, None),
            PathBuf::from("/Users/test/.claude")
        );
    }
}
