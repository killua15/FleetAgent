// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // An agent's CLI starting the chat MCP: no window, no single-instance.
    let argv: Vec<String> = std::env::args().collect();
    if hangar_lib::chat_mcp_main(&argv) {
        return;
    }
    hangar_lib::run()
}
