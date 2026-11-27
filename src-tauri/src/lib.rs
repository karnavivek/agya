//! Agya — Rust core.
//!
//!   Ctrl+Alt+J ─► command bar (Svelte) ─► `submit`
//!        ├─ router.rs  (Tier 0: instant, no LLM) ─► actions.rs ─► win.rs (Windows APIs)
//!        └─ brain.rs   (anything else → Python brain + LLM; its tool calls come back to actions.rs)

macro_rules! log {
    ($($t:tt)*) => { eprintln!("[agya] {}", format!($($t)*)) };
}

mod actions;
mod apps;
mod brain;
mod fuzzy;
mod router;
mod win;

use apps::AppIndex;
use brain::Brain;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, RunEvent, State, WindowEvent};
use tauri_plugin_global_shortcut::ShortcutState;

const DEFAULT_HOTKEY: &str = "Ctrl+Alt+J";

struct AppState {
    apps: Arc<AppIndex>,
    brain: Arc<Brain>,
    hotkey: String,
}

fn data_dir() -> PathBuf {
    let base = std::env::var("APPDATA").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from("."));
    base.join("Agya")
}

/// The hotkey from %APPDATA%\Agya\config.json (shared with the Python brain).
fn configured_hotkey() -> String {
    std::fs::read(data_dir().join("config.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v["hotkey"].as_str().map(str::to_string))
        .unwrap_or_else(|| DEFAULT_HOTKEY.to_string())
}

// ---------------------------------------------------------------- command bar window

fn show_bar(app: &AppHandle) {
    let Some(w) = app.get_webview_window("main") else { return };
    // Top-centre of the monitor the bar is on.
    if let (Ok(Some(monitor)), Ok(size)) = (w.current_monitor(), w.outer_size()) {
        let (mpos, msize) = (monitor.position(), monitor.size());
        let x = mpos.x + (msize.width as i32 - size.width as i32) / 2;
        let y = mpos.y + msize.height as i32 / 5;
        let _ = w.set_position(PhysicalPosition::new(x, y));
    }
    let _ = w.show();
    let _ = w.set_focus();
    let _ = app.emit("bar-shown", ());
}

fn toggle_bar(app: &AppHandle) {
    if bar_is_open(app) {
        hide(app);
    } else {
        show_bar(app);
    }
}

fn bar_is_open(app: &AppHandle) -> bool {
    app.get_webview_window("main")
        .is_some_and(|w| w.is_visible().unwrap_or(false) && w.is_focused().unwrap_or(false))
}

fn hide(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.hide();
    }
}

// ---------------------------------------------------------------- push-to-talk
//
// Tap the hotkey  → open / close the bar (type a command).
// Hold the hotkey → talk; release → Agya transcribes locally and runs what you said.

/// How long the hotkey must be held before it counts as push-to-talk.
const HOLD_TO_TALK_MS: u64 = 250;

struct Ptt {
    held: AtomicBool,
    listening: AtomicBool,
    hide_on_release: AtomicBool,
    press_id: AtomicU64,
}

static PTT: Ptt = Ptt {
    held: AtomicBool::new(false),
    listening: AtomicBool::new(false),
    hide_on_release: AtomicBool::new(false),
    press_id: AtomicU64::new(0),
};

fn start_listening(app: &AppHandle) {
    if !PTT.listening.swap(true, Ordering::SeqCst) {
        app.state::<AppState>().brain.voice("listen_start");
    }
}

fn stop_listening(app: &AppHandle) {
    if PTT.listening.swap(false, Ordering::SeqCst) {
        app.state::<AppState>().brain.voice("listen_stop");
        let _ = app.emit("agya-voice", "transcribing");
    }
}

fn on_hotkey_pressed(app: &AppHandle) {
    let was_open = bar_is_open(app);
    PTT.held.store(true, Ordering::SeqCst);
    PTT.hide_on_release.store(was_open, Ordering::SeqCst);
    if !was_open {
        show_bar(app);
    }
    let id = PTT.press_id.fetch_add(1, Ordering::SeqCst) + 1;
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(HOLD_TO_TALK_MS));
        if PTT.held.load(Ordering::SeqCst) && PTT.press_id.load(Ordering::SeqCst) == id {
            PTT.hide_on_release.store(false, Ordering::SeqCst);
            if !bar_is_open(&app) {
                show_bar(&app);
            }
            start_listening(&app);
        }
    });
}

fn on_hotkey_released(app: &AppHandle) {
    PTT.held.store(false, Ordering::SeqCst);
    if PTT.listening.load(Ordering::SeqCst) {
        stop_listening(app);
    } else if PTT.hide_on_release.swap(false, Ordering::SeqCst) {
        hide(app); // a quick tap while the bar was open closes it
    }
}

// ---------------------------------------------------------------- commands called from the UI

#[derive(Serialize)]
struct SubmitResult {
    /// "instant" (done by Rust), "instant_error", or "brain" (sent to the LLM; watch events)
    mode: &'static str,
    text: String,
    request_id: Option<String>,
    ms: u128,
}

#[tauri::command]
async fn submit(text: String, state: State<'_, AppState>) -> Result<SubmitResult, String> {
    win::com_init();
    let t0 = Instant::now();
    let result = match router::route(&state.apps, &text) {
        Some(Ok(o)) => SubmitResult { mode: "instant", text: o.say, request_id: None, ms: 0 },
        Some(Err(e)) => SubmitResult { mode: "instant_error", text: e, request_id: None, ms: 0 },
        None => {
            let id = state.brain.chat(&text)?;
            SubmitResult { mode: "brain", text: String::new(), request_id: Some(id), ms: 0 }
        }
    };
    let ms = t0.elapsed().as_millis();
    log!("{:?} -> {} in {ms} ms", text, result.mode);
    Ok(SubmitResult { ms, ..result })
}

#[tauri::command]
fn cancel(request_id: String, state: State<'_, AppState>) {
    state.brain.cancel(&request_id);
}

#[tauri::command]
fn hide_bar(app: AppHandle) {
    hide(&app);
}

/// Mic button in the bar: "start", "stop" or "cancel".
#[tauri::command]
fn listen(action: String, app: AppHandle) {
    match action.as_str() {
        "start" => start_listening(&app),
        "stop" => stop_listening(&app),
        _ => {
            if PTT.listening.swap(false, Ordering::SeqCst) {
                app.state::<AppState>().brain.voice("listen_cancel");
            }
        }
    }
}

/// Speak a reply out loud (used when the command came from voice).
#[tauri::command]
fn speak(text: String, state: State<'_, AppState>) {
    state.brain.speak(&text);
}

#[tauri::command]
fn stop_speaking(state: State<'_, AppState>) {
    state.brain.voice("stop_speaking");
}

#[tauri::command]
fn status(state: State<'_, AppState>) -> serde_json::Value {
    serde_json::json!({
        "apps": state.apps.len(),
        "brain": state.brain.status(),
        "hotkey": state.hotkey,
    })
}

// ---------------------------------------------------------------- app setup

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let hotkey = configured_hotkey();
    let hotkey_for_plugin = hotkey.clone();

    let app = tauri::Builder::default()
        // A second launch just opens the bar of the running instance.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| show_bar(app)))
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_shortcuts([hotkey_for_plugin.as_str()])
                .unwrap_or_else(|e| {
                    log!("invalid hotkey '{hotkey_for_plugin}' ({e}); using {DEFAULT_HOTKEY}");
                    tauri_plugin_global_shortcut::Builder::new().with_shortcuts([DEFAULT_HOTKEY]).unwrap()
                })
                .with_handler(|app, _shortcut, event| match event.state {
                    ShortcutState::Pressed => on_hotkey_pressed(app),
                    ShortcutState::Released => on_hotkey_released(app),
                })
                .build(),
        )
        .setup(move |app| {
            let handle = app.handle().clone();

            // App index: shortcuts in ~0.2 s, Store apps refreshed in the background.
            let apps = Arc::new(AppIndex::default());
            {
                let apps = Arc::clone(&apps);
                std::thread::spawn(move || apps.refresh(&data_dir().join("packaged_apps.json")));
            }

            let brain = Brain::new(handle.clone(), Arc::clone(&apps));
            brain.start();
            app.manage(AppState { apps, brain, hotkey: hotkey.clone() });

            // Tray icon: left-click opens the bar, right-click shows the menu.
            let show = MenuItem::with_id(app, "show", format!("Open Agya ({hotkey})"), true, None::<&str>)?;
            let restart = MenuItem::with_id(app, "restart", "Restart brain", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit Agya", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show, &restart, &quit])?;
            TrayIconBuilder::with_id("agya")
                .icon(app.default_window_icon().cloned().expect("app icon"))
                .tooltip(format!("Agya — {hotkey}"))
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => show_bar(app),
                    "restart" => {
                        let brain = Arc::clone(&app.state::<AppState>().brain);
                        std::thread::spawn(move || {
                            brain.stop();
                            brain.start();
                        });
                    }
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                        toggle_bar(tray.app_handle());
                    }
                })
                .build(app)?;

            log!("ready — press {hotkey}");
            Ok(())
        })
        .on_window_event(|window, event| match event {
            // The bar hides when you click elsewhere, and the X never quits the app.
            WindowEvent::Focused(false) => {
                let _ = window.hide();
            }
            WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                let _ = window.hide();
            }
            _ => {}
        })
        .invoke_handler(tauri::generate_handler![submit, cancel, hide_bar, status, listen, speak, stop_speaking])
        .build(tauri::generate_context!())
        .expect("error while building Agya");

    app.run(|app, event| {
        if let RunEvent::Exit = event {
            if let Some(state) = app.try_state::<AppState>() {
                state.brain.stop();
            }
        }
    });
}
