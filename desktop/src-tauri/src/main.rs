// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // Hook-client mode: Claude Code / Codex / Cursor invoke this same binary as their
    // hook or notify command (`"AIStatus+" --hook <claude|codex|cursor>-plus`). Handle it
    // before any Tauri setup so no window, tray, or server is touched, then exit.
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--hook") {
        let raw = args.get(i + 1).map(String::as_str).unwrap_or("claude");
        // Registered commands carry a product-specific `-plus` token so this build's hook
        // entries never collide with the open-source build's `--hook claude`. Strip it back
        // to the base tool name for dispatch.
        let tool = raw.strip_suffix("-plus").unwrap_or(raw);
        aistatusplus_lib::hook_client_main(tool);
        return;
    }
    aistatusplus_lib::run()
}
