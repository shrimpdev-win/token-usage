#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // Helper mode: started by the app to put the taskbar back if the app dies (see taskbar.rs).
    let args: Vec<String> = std::env::args().collect();
    if let Some(pid) = args
        .iter()
        .position(|a| a == token_usage_lib::taskbar::WATCHDOG_ARG)
        .and_then(|i| args.get(i + 1))
        .and_then(|p| p.parse().ok())
    {
        token_usage_lib::taskbar::watch(pid);
        return;
    }
    token_usage_lib::run();
}
