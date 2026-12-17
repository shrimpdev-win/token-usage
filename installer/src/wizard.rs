use crate::{
    payload::{self, Failure, Progress, CANCELLED},
    platform,
};
use serde::{Deserialize, Serialize};
use std::{
    error::Error,
    time::{Duration, Instant},
};
use tao::{
    dpi::{PhysicalPosition, PhysicalSize},
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    platform::{
        run_return::EventLoopExtRunReturn,
        windows::{IconExtWindows, WindowExtWindows},
    },
    window::{Icon, WindowBuilder},
};
use wry::{NewWindowResponse, WebContext, WebViewBuilder, WebViewBuilderExtWindows};

pub const WINDOW_WIDTH: f64 = 424.0;
pub const WINDOW_HEIGHT: f64 = 518.0;

#[derive(Deserialize, Debug)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Action {
    Close,
    Drag,
    FitSize {
        css_width: f64,
        css_height: f64,
    },
    Install {
        autostart: bool,
        desktop_shortcut: bool,
    },
    RetryOptions {
        autostart: bool,
        desktop_shortcut: bool,
    },
    Launch,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BootConfig<'a> {
    lang: &'a str,
    theme: &'a str,
    version: &'a str,
    installed_version: Option<&'a str>,
    path: &'a str,
    newer_installed: bool,
    autostart: bool,
    desktop_shortcut: bool,
}

enum Update {
    User(Action),
    Stage(Progress),
    InstallDone(Result<i32, Failure>),
    OptionsDone(Result<(), Failure>),
}

fn literal(value: &str) -> String {
    serde_json::to_string(value)
        .expect("strings are serializable")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

fn json_literal<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value)
        .expect("config is serializable")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

fn html(config: &BootConfig<'_>) -> String {
    include_str!("wizard.html")
        .replace(
            "__ICON__",
            include_str!(concat!(env!("OUT_DIR"), "/mark.txt")),
        )
        .replace("__CSS__", include_str!("wizard.css"))
        .replace("__JS__", include_str!("wizard.js"))
        .replace("__BOOT__", &json_literal(config))
}

// WebView2 reports NavigateToString as either about:blank or an HTML data URL.
// Only the first navigation, initiated by with_html, may load a document.
fn initial_document() -> impl Fn(String) -> bool {
    use std::sync::atomic::{AtomicBool, Ordering};
    let pending = AtomicBool::new(true);
    move |url| {
        pending.swap(false, Ordering::Relaxed)
            && (url == "about:blank" || url.starts_with("data:text/html;charset=utf-8"))
    }
}

pub fn run() -> Result<i32, Box<dyn Error>> {
    let path = platform::install_dir().ok_or("LocalAppData unavailable")?;
    let installed_ver = platform::installed_version();
    let is_upgrade = installed_ver.is_some();
    let dark = platform::system_dark_mode();
    let default_autostart = is_upgrade && platform::existing_autostart();
    let default_desktop = if is_upgrade {
        platform::existing_desktop_shortcut()
    } else {
        false
    };
    let path_string = path.to_string_lossy().into_owned();
    let config = BootConfig {
        lang: platform::system_language(),
        theme: if dark { "dark" } else { "light" },
        version: env!("CARGO_PKG_VERSION"),
        installed_version: installed_ver.as_deref(),
        path: &path_string,
        newer_installed: payload::newer_installed(
            installed_ver.as_deref(),
            env!("CARGO_PKG_VERSION"),
        ),
        autostart: default_autostart,
        desktop_shortcut: default_desktop,
    };

    let profile = platform::TempDir::webview()?;
    let mut events = EventLoopBuilder::<Update>::with_user_event().build();
    let target = platform::cursor_monitor();
    let mut builder = WindowBuilder::new()
        .with_title("Token Usage Setup")
        .with_window_icon(Icon::from_resource(32512, None).ok())
        .with_decorations(false)
        .with_resizable(false)
        .with_maximizable(false)
        .with_visible(false);
    if let Some(m) = target {
        let (pw, ph) = m.physical_size(WINDOW_WIDTH, WINDOW_HEIGHT);
        let (px, py) = m.centered_position(pw, ph);
        builder = builder
            .with_inner_size(PhysicalSize::new(pw, ph))
            .with_position(PhysicalPosition::new(px, py));
    } else {
        builder =
            builder.with_inner_size(PhysicalSize::new(WINDOW_WIDTH as u32, WINDOW_HEIGHT as u32));
    }
    let window = builder.build(&events)?;

    // Synchronously align the initial client rect to the actual monitor DPI before creating
    // WebView2; once WebView2 paints, Action::FitSize locks the client rect to exact CSS pixels.
    let mut last_scale = window.scale_factor();
    let exact_w = (WINDOW_WIDTH * last_scale).round().max(1.0) as i32;
    let exact_h = (WINDOW_HEIGHT * last_scale).round().max(1.0) as i32;
    platform::resize_and_center_client(window.hwnd(), exact_w, exact_h, true);
    platform::style_window(window.hwnd(), dark);

    let bg = if dark {
        (20, 22, 28, 255)
    } else {
        (248, 249, 252, 255)
    };
    let mut context = WebContext::new(Some(profile.path().to_owned()));
    let sender = events.create_proxy();
    let view = WebViewBuilder::new_with_web_context(&mut context)
        .with_html(html(&config))
        .with_background_color(bg)
        .with_devtools(false)
        .with_browser_extensions_enabled(false)
        .with_hotkeys_zoom(false)
        .with_browser_accelerator_keys(false)
        .with_default_context_menus(false)
        .with_navigation_handler(initial_document())
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_ipc_handler(move |ipc| {
            if ipc.body().len() <= 256 {
                if let Ok(action) = serde_json::from_str::<Action>(ipc.body()) {
                    let _ = sender.send_event(Update::User(action));
                }
            }
        })
        .build(&window)?;

    let mut shown = false;
    let show_deadline = Instant::now() + Duration::from_millis(1200);
    let mut fit_passes = 0u8;
    let mut busy = false;
    let mut nsis_installed = false;
    let mut fully_done = false;
    let mut exit = 1602;
    let notify = |stage: &str, code: i32| {
        let _ = view.evaluate_script(&format!("window.setupUpdate({}, {code})", literal(stage)));
    };
    let mut worker: Option<std::thread::JoinHandle<()>> = None;
    let updates = events.create_proxy();

    events.run_return(|event, _, flow| {
        *flow = if shown {
            ControlFlow::Wait
        } else {
            ControlFlow::WaitUntil(show_deadline)
        };
        if !shown && Instant::now() >= show_deadline {
            window.set_visible(true);
            shown = true;
            *flow = ControlFlow::Wait;
        }
        match event {
            Event::UserEvent(Update::User(Action::FitSize {
                css_width,
                css_height,
            })) => {
                if fit_passes < 6 {
                    if let Some((cur_w, cur_h)) = platform::client_size(window.hwnd()) {
                        if let Some((want_w, want_h)) = platform::fit_physical_size(
                            cur_w,
                            cur_h,
                            css_width,
                            css_height,
                            WINDOW_WIDTH,
                            WINDOW_HEIGHT,
                        ) {
                            fit_passes += 1;
                            platform::resize_and_center_client(
                                window.hwnd(),
                                want_w,
                                want_h,
                                !shown,
                            );
                        }
                    }
                }
                if !shown {
                    window.set_visible(true);
                    shown = true;
                    *flow = ControlFlow::Wait;
                }
            }
            Event::WindowEvent {
                event:
                    WindowEvent::ScaleFactorChanged {
                        scale_factor,
                        new_inner_size,
                    },
                ..
            } => {
                last_scale = scale_factor;
                fit_passes = 0;
                *new_inner_size = PhysicalSize::new(
                    (WINDOW_WIDTH * scale_factor).round().max(1.0) as u32,
                    (WINDOW_HEIGHT * scale_factor).round().max(1.0) as u32,
                );
                let _ = view.evaluate_script("window.recheckFit && window.recheckFit()");
            }
            Event::WindowEvent {
                event: WindowEvent::Moved(_),
                ..
            } => {
                let sf = window.scale_factor();
                if (sf - last_scale).abs() > 0.01 {
                    last_scale = sf;
                    fit_passes = 0;
                    let _ = view.evaluate_script("window.recheckFit && window.recheckFit()");
                }
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            }
            | Event::UserEvent(Update::User(Action::Close))
                if !busy =>
            {
                *flow = ControlFlow::Exit
            }
            Event::UserEvent(Update::User(Action::Drag)) => {
                let _ = window.drag_window();
            }
            Event::UserEvent(Update::User(Action::Launch)) if fully_done => {
                if platform::launch() {
                    *flow = ControlFlow::Exit;
                } else {
                    notify("launchError", 0);
                }
            }
            Event::UserEvent(Update::User(Action::Install {
                autostart,
                desktop_shortcut,
            })) if !busy && !fully_done => {
                busy = true;
                notify("verify", 0);
                let proxy = updates.clone();
                let options = payload::Options {
                    autostart,
                    desktop_shortcut,
                };
                if let Some(prev) = worker.take() {
                    let _ = prev.join();
                }
                match std::thread::Builder::new()
                    .name("token-usage-setup".into())
                    .spawn(move || {
                        let result = payload::install(options, |p| {
                            let _ = proxy.send_event(Update::Stage(p));
                        });
                        let _ = proxy.send_event(Update::InstallDone(result));
                    }) {
                    Ok(handle) => worker = Some(handle),
                    Err(_) => {
                        busy = false;
                        exit = 1603;
                        notify("failed", exit);
                    }
                }
            }
            Event::UserEvent(Update::User(Action::RetryOptions {
                autostart,
                desktop_shortcut,
            })) if !busy && nsis_installed && !fully_done => {
                busy = true;
                notify("options", 0);
                let proxy = updates.clone();
                let options = payload::Options {
                    autostart,
                    desktop_shortcut,
                };
                if let Some(prev) = worker.take() {
                    let _ = prev.join();
                }
                match std::thread::Builder::new()
                    .name("token-usage-options".into())
                    .spawn(move || {
                        let result = payload::apply_options(options);
                        let _ = proxy.send_event(Update::OptionsDone(result));
                    }) {
                    Ok(handle) => worker = Some(handle),
                    Err(_) => {
                        busy = false;
                        exit = 1603;
                        notify("optionsError", exit);
                    }
                }
            }
            Event::UserEvent(Update::Stage(phase)) => notify(
                match phase {
                    Progress::Verify => "verify",
                    Progress::Installing => "installing",
                    Progress::Options => "options",
                },
                0,
            ),
            Event::UserEvent(Update::InstallDone(result)) => {
                busy = false;
                exit = result.unwrap_or_else(Failure::code);
                match result {
                    Ok(0) => {
                        nsis_installed = true;
                        fully_done = true;
                        notify("done", 0);
                    }
                    Ok(CANCELLED) => {
                        notify("cancelled", 0);
                    }
                    Err(Failure::Options) => {
                        nsis_installed = true;
                        notify("optionsError", exit);
                    }
                    Err(Failure::Missing) => notify("missing", exit),
                    Err(Failure::Integrity) => notify("integrity", exit),
                    Err(Failure::Extract) => notify("extract", exit),
                    Err(Failure::Start) => notify("startError", exit),
                    _ => notify("failed", exit),
                }
            }
            Event::UserEvent(Update::OptionsDone(result)) => {
                busy = false;
                match result {
                    Ok(()) => {
                        fully_done = true;
                        exit = 0;
                        notify("done", 0);
                    }
                    Err(err) => {
                        exit = err.code();
                        notify("optionsError", exit);
                    }
                }
            }
            _ => {}
        }
    });

    if let Some(handle) = worker {
        let _ = handle.join();
    }
    drop(view);
    drop(context);
    drop(window);
    drop(events);
    drop(profile);
    Ok(exit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_embedded_initial_navigation_is_allowed() {
        for first in ["about:blank", "data:text/html;charset=utf-8;base64,WA=="] {
            let allow = initial_document();
            assert!(allow(first.into()));
            assert!(!allow(first.into()));
            assert!(!allow("https://example.org/".into()));
        }
        for blocked in [
            "file:///setup",
            "https://example.org/",
            "javascript:alert(1)",
        ] {
            assert!(!initial_document()(blocked.into()));
        }
    }

    #[test]
    fn html_and_js_literals_never_interpolate_markup() {
        let attack = "</script><script>&\\\"\n\u{2028}\u{2029}";
        let value = literal(attack);
        assert_eq!(serde_json::from_str::<String>(&value).unwrap(), attack);
        assert!(!value.contains(['<', '>', '&', '\n', '\u{2028}', '\u{2029}']));
        let cfg = BootConfig {
            lang: "ko",
            theme: "light",
            version: "0.4.0",
            installed_version: Some(attack),
            path: attack,
            newer_installed: false,
            autostart: true,
            desktop_shortcut: false,
        };
        let page = html(&cfg);
        assert_eq!(page.matches("</script>").count(), 1);
        assert!(!page.contains("__BOOT__"));
    }

    #[test]
    fn only_typed_choices_cross_ipc() {
        assert!(matches!(
            serde_json::from_str::<Action>(
                r#"{"action":"fitSize","cssWidth":564,"cssHeight":678}"#
            ),
            Ok(Action::FitSize {
                css_width,
                css_height
            }) if (css_width - 564.0).abs() < 0.1 && (css_height - 678.0).abs() < 0.1
        ));
        assert!(matches!(
            serde_json::from_str::<Action>(
                r#"{"action":"install","autostart":true,"desktopShortcut":false}"#
            ),
            Ok(Action::Install {
                autostart: true,
                desktop_shortcut: false
            })
        ));
        assert!(matches!(
            serde_json::from_str::<Action>(
                r#"{"action":"retryOptions","autostart":false,"desktopShortcut":true}"#
            ),
            Ok(Action::RetryOptions {
                autostart: false,
                desktop_shortcut: true
            })
        ));
        for input in [
            r#"{"action":"install"}"#,
            r#"{"action":"install","autostart":true,"desktopShortcut":false,"args":"/S"}"#,
            r#"{"action":"exec"}"#,
        ] {
            assert!(serde_json::from_str::<Action>(input).is_err());
        }
    }

    #[test]
    #[ignore = "requires an interactive Windows session and WebView2 Runtime"]
    fn native_webview_profile_loads_token_usage_setup() {
        use std::time::{Duration, Instant};
        use tao::platform::windows::EventLoopBuilderExtWindows;

        let profile = platform::TempDir::webview().unwrap();
        let path = profile.path().to_owned();
        let mut events = EventLoopBuilder::<bool>::with_user_event()
            .with_any_thread(true)
            .build();
        let window = WindowBuilder::new()
            .with_visible(false)
            .with_inner_size(PhysicalSize::new(WINDOW_WIDTH as u32, WINDOW_HEIGHT as u32))
            .build(&events)
            .unwrap();
        let mut context = WebContext::new(Some(path.clone()));
        let sender = events.create_proxy();
        let cfg = BootConfig {
            lang: "ko",
            theme: "light",
            version: "0.4.0",
            installed_version: None,
            path: r"C:\Users\Alex\AppData\Local\Token Usage",
            newer_installed: false,
            autostart: true,
            desktop_shortcut: false,
        };
        let page = html(&cfg).replace(
            "</script>",
            r#"
            window.ipc.postMessage(
                document.getElementById('s-start').classList.contains('active') &&
                document.getElementById('o-auto').getAttribute('aria-pressed') === 'true' &&
                document.getElementById('o-desk').getAttribute('aria-pressed') === 'false' &&
                document.getElementById('btn-go').textContent.includes('설치')
                ? 'ready' : 'invalid');
            </script>"#,
        );
        let view = WebViewBuilder::new_with_web_context(&mut context)
            .with_html(page)
            .with_navigation_handler(initial_document())
            .with_ipc_handler(move |ipc| {
                let _ = sender.send_event(ipc.body() == "ready");
            })
            .build(&window)
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(35);
        let mut ready = false;
        events.run_return(|event, _, flow| {
            if let Event::UserEvent(ok) = event {
                ready = ok;
                *flow = ControlFlow::Exit;
            } else if Instant::now() >= deadline {
                *flow = ControlFlow::Exit;
            } else {
                *flow = ControlFlow::WaitUntil(deadline);
            }
        });
        drop(view);
        drop(context);
        drop(window);
        drop(events);
        drop(profile);
        assert!(ready, "WebView2 did not render Token Usage setup properly");
        assert!(!path.exists());
    }
}
