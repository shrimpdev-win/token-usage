#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod payload;
mod platform;
mod wizard;

fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let code = if let Some(result) = payload::headless(&args) {
        result.unwrap_or_else(payload::Failure::code)
    } else {
        // The wizard owns its WebView2 profile and runtime settings.
        // Never inherit caller debugger or profile overrides.
        for key in [
            "WEBVIEW2_USER_DATA_FOLDER",
            "WEBVIEW2_BROWSER_EXECUTABLE_FOLDER",
            "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS",
            "WEBVIEW2_WAIT_FOR_SCRIPT_DEBUGGER",
            "WEBVIEW2_PIPE_FOR_SCRIPT_DEBUGGER",
        ] {
            std::env::remove_var(key);
        }
        match wizard::run() {
            Ok(code) => code,
            Err(_) => {
                // If WebView2 is unavailable, fall back to the verified embedded NSIS UI
                // (which also includes Tauri's WebView2 bootstrapper).
                match payload::run_fallback_nsis() {
                    Ok(code) => code,
                    Err(_) => {
                        platform::unavailable();
                        1603
                    }
                }
            }
        }
    };
    std::process::exit(code);
}
