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
mod confirm;
mod fuzzy;
mod router;
mod safety;
mod screen;
mod settings;
mod uia;
mod win;

use apps::AppIndex;
use brain::Brain;
use serde::Serialize;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Instant;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, LogicalSize, Manager, PhysicalPosition, RunEvent, State, WindowEvent};
use tauri_plugin_global_shortcut::ShortcutState;

const DEFAULT_HOTKEY: &str = "Ctrl+Alt+J";

struct AppState {
    apps: Arc<AppIndex>,
    brain: Arc<Brain>,
    hotkey: String,
}

/// The hotkey from %APPDATA%\Agya\config.json (shared with the Python brain).
fn configured_hotkey() -> String {
    settings::read_config()["hotkey"].as_str().map(str::to_string).unwrap_or_else(|| DEFAULT_HOTKEY.to_string())
}

// ---------------------------------------------------------------- command bar window
//
// One window, three modes:
//   hidden · bar (the full command bar, top-centre, focused)
//   bubble (a small circle in the top-right showing progress; never steals focus)

const BAR_W: f64 = 680.0;
const BAR_H: f64 = 460.0;
const BUBBLE: f64 = 72.0;
/// Width of the bubble window while it shows a note ("Task completed") to its left.
const BUBBLE_WIDE: f64 = 300.0;
static BUBBLE_IS_WIDE: AtomicBool = AtomicBool::new(false);
const MODE_HIDDEN: u8 = 0;
const MODE_BAR: u8 = 1;
const MODE_BUBBLE: u8 = 2;
static MODE: AtomicU8 = AtomicU8::new(MODE_HIDDEN);

/// Remember which window the user was in, so "this window" / "here" means that one.
fn remember_target() {
    actions::TARGET.store(0, Ordering::SeqCst);
    if let Some(w) = actions::front_window() {
        actions::TARGET.store(w.hwnd, Ordering::SeqCst);
    }
}

fn monitor_of(w: &tauri::WebviewWindow) -> Option<tauri::Monitor> {
    w.current_monitor().ok().flatten().or_else(|| w.primary_monitor().ok().flatten())
}

pub(crate) fn show_bar(app: &AppHandle) {
    let Some(w) = app.get_webview_window("main") else { return };
    remember_target();
    MODE.store(MODE_BAR, Ordering::SeqCst);
    let _ = w.set_size(LogicalSize::new(BAR_W, BAR_H));
    // Top-centre of the monitor.
    if let Some(m) = monitor_of(&w) {
        let (pos, size, scale) = (m.position(), m.size(), m.scale_factor());
        let x = pos.x + (size.width as i32 - (BAR_W * scale) as i32) / 2;
        let y = pos.y + size.height as i32 / 6;
        let _ = w.set_position(PhysicalPosition::new(x, y));
    }
    let _ = w.show();
    let _ = w.set_focus();
    let _ = app.emit("agya-mode", "bar");
    let _ = app.emit("bar-shown", ());
}

/// Shrink to (or appear as) the progress bubble in the top-right corner, without
/// taking keyboard focus, so Agya can keep working in other apps.
pub(crate) fn show_bubble(app: &AppHandle) {
    let Some(w) = app.get_webview_window("main") else { return };
    let was_visible = really_visible(&w);
    if !was_visible {
        remember_target();
    }
    MODE.store(MODE_BUBBLE, Ordering::SeqCst);
    let _ = app.emit("agya-mode", "bubble");
    place_bubble(&w);
    if !was_visible {
        if let Ok(h) = w.hwnd() {
            win::show_no_activate(h.0 as isize);
        }
    }
}

/// Size and place the bubble window. The circle always sits at the same spot (clear of
/// the screen edge so it never looks cut off, and a little below the top so it doesn't
/// cover title-bar buttons); a wide bubble grows to the LEFT to make room for a note.
fn place_bubble(w: &tauri::WebviewWindow) {
    let width = if BUBBLE_IS_WIDE.load(Ordering::SeqCst) { BUBBLE_WIDE } else { BUBBLE };
    let _ = w.set_size(LogicalSize::new(width, BUBBLE));
    if let Some(m) = monitor_of(w) {
        let (pos, size, scale) = (m.position(), m.size(), m.scale_factor());
        let x = pos.x + size.width as i32 - ((width + 36.0) * scale) as i32;
        let y = pos.y + (64.0 * scale) as i32;
        let _ = w.set_position(PhysicalPosition::new(x, y));
    }
}

fn toggle_bar(app: &AppHandle) {
    if bar_is_open(app) {
        hide(app);
    } else {
        show_bar(app);
    }
}

fn bar_is_open(app: &AppHandle) -> bool {
    app.get_webview_window("main").is_some_and(|w| really_visible(&w) && w.is_focused().unwrap_or(false))
}

/// Ask Windows directly: Tauri's own flag goes stale when we show the bubble with
/// `win::show_no_activate` (needed so the bubble doesn't steal focus).
fn really_visible(w: &tauri::WebviewWindow) -> bool {
    w.hwnd().map(|h| win::is_visible(h.0 as isize)).unwrap_or_else(|_| w.is_visible().unwrap_or(false))
}

fn hide(app: &AppHandle) {
    MODE.store(MODE_HIDDEN, Ordering::SeqCst);
    BUBBLE_IS_WIDE.store(false, Ordering::SeqCst); // the next bubble starts as just the circle
    let _ = app.emit("agya-mode", "hidden");
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.hide();
        // Make sure it's really gone, however it was shown (see win::hide_window).
        if let Ok(h) = w.hwnd() {
            win::hide_window(h.0 as isize);
        }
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
    if router::clean(&text).is_empty() {
        // Just "Hey Agya" (or only filler words): nothing to do, don't bother the AI.
        return Ok(SubmitResult { mode: "instant", text: "I'm listening — what should I do?".into(), request_id: None, ms: 0 });
    }
    let result = match router::route(&state.apps, &text) {
        Some(Ok(o)) => SubmitResult { mode: "instant", text: o.say, request_id: None, ms: 0 },
        Some(Err(e)) => SubmitResult { mode: "instant_error", text: e, request_id: None, ms: 0 },
        None => {
            // What the user is looking at, so "open the chats" or "this page" make sense.
            let screen = actions::screen_context(&state.apps);
            log!("screen: {screen}");
            let id = state.brain.chat(&text, &screen)?;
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

/// The user's Yes/No to a safety question (see confirm.rs).
#[tauri::command]
fn confirm_answer(id: u64, yes: bool) {
    confirm::answer(id, yes);
}

#[tauri::command]
fn stop_speaking(state: State<'_, AppState>) {
    state.brain.voice("stop_speaking");
}

/// The UI asks for a mode change: "bar" (expand), "bubble" (shrink) or "hidden".
#[tauri::command]
fn set_mode(mode: String, app: AppHandle) {
    match mode.as_str() {
        "bar" => show_bar(&app),
        "bubble" => show_bubble(&app),
        _ => hide(&app),
    }
}

/// Keep the brain told whether the speakers are playing (checked 5× a second). While a
/// video or music plays, "Hey Agya" must sound like the name, not just "hey…": the
/// voices coming out of the speakers were waking Agya up.
fn watch_speakers(brain: Arc<Brain>) {
    std::thread::Builder::new()
        .name("speakers".into())
        .spawn(move || {
            let mut meter: Option<win::OutputMeter> = None;
            let mut last_loud: Option<Instant> = None;
            let mut sent: Option<(bool, Instant)> = None;
            loop {
                std::thread::sleep(std::time::Duration::from_millis(200));
                if meter.is_none() {
                    meter = win::OutputMeter::new().ok(); // no speakers yet / device changed
                }
                match meter.as_ref().map(|m| m.level()) {
                    Some(Ok(level)) if level > 0.02 => last_loud = Some(Instant::now()),
                    Some(Ok(_)) => {}
                    _ => meter = None,
                }
                let playing = last_loud.is_some_and(|t| t.elapsed().as_millis() < 1500);
                // On every change, and every 2 s while playing (so a restarted brain catches up).
                if sent.is_none_or(|(p, at)| p != playing || (playing && at.elapsed().as_secs() >= 2)) {
                    brain.speakers_playing(playing);
                    sent = Some((playing, Instant::now()));
                }
            }
        })
        .expect("spawn speakers thread");
}

/// The bubble shows a note beside it ("Task completed") or not.
#[tauri::command]
fn bubble_wide(wide: bool, app: AppHandle) {
    BUBBLE_IS_WIDE.store(wide, Ordering::SeqCst);
    if MODE.load(Ordering::SeqCst) == MODE_BUBBLE {
        if let Some(w) = app.get_webview_window("main") {
            place_bubble(&w);
        }
    }
}

/// After a spoken task: keep listening for a few seconds so the next task needs no "Hey Agya".
#[tauri::command]
fn follow_up(seconds: f64, state: State<'_, AppState>) {
    state.brain.send_json(&serde_json::json!({ "type": "follow_up", "seconds": seconds.clamp(1.0, 30.0) }));
}

/// Forget the conversation (the AI's memory of earlier commands).
#[tauri::command]
fn clear_history(state: State<'_, AppState>) {
    state.brain.send_json(&serde_json::json!({ "type": "clear_history" }));
}

/// Lets the UI write a line to Agya's log (layout checks, UI errors).
#[tauri::command]
fn ui_log(msg: String) {
    eprintln!("[ui] {msg}");
}

#[tauri::command]
fn get_settings() -> serde_json::Value {
    settings::snapshot()
}

/// Save model + voice settings, store/remove the API key, then restart the brain.
#[tauri::command]
async fn save_settings(
    llm: serde_json::Map<String, serde_json::Value>,
    voice: serde_json::Map<String, serde_json::Value>,
    api_key: Option<String>,
    clear_key: bool,
    state: State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    let preset = llm.get("preset").and_then(|v| v.as_str()).unwrap_or("").to_string();
    settings::update_section("llm", &llm)?;
    settings::update_section("voice", &voice)?;
    if clear_key {
        settings::delete_key(&preset)?;
    } else if let Some(key) = api_key.filter(|k| !k.trim().is_empty()) {
        settings::set_key(&preset, &key)?;
    }
    log!("settings saved (model: {} / {})", preset, llm.get("model").and_then(|v| v.as_str()).unwrap_or(""));
    let brain = Arc::clone(&state.brain);
    std::thread::spawn(move || {
        brain.stop();
        brain.start();
    });
    Ok(settings::snapshot())
}

/// List a provider's models and/or test it, without saving anything.
#[tauri::command]
async fn probe_llm(mut req: serde_json::Value, state: State<'_, AppState>) -> Result<serde_json::Value, String> {
    if req["api_key"].as_str().unwrap_or("").is_empty() {
        let preset = req["preset"].as_str().unwrap_or("").to_string();
        req["api_key"] = serde_json::json!(settings::get_key(&preset).unwrap_or_default());
    }
    let brain = Arc::clone(&state.brain);
    let (preset, test) = (req["preset"].as_str().unwrap_or("").to_string(), req["test"].as_bool().unwrap_or(false));
    let result = tauri::async_runtime::spawn_blocking(move || brain.probe(req)).await.map_err(|e| e.to_string())??;
    log!(
        "probe {preset} ({}): ok={} models={} {}",
        if test { "test" } else { "list" },
        result["ok"],
        result["models"].as_array().map_or(0, |m| m.len()),
        result["error"].as_str().unwrap_or("")
    );
    Ok(result)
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
                std::thread::spawn(move || apps.refresh(&settings::data_dir().join("packaged_apps.json")));
            }

            let brain = Brain::new(handle.clone(), Arc::clone(&apps));
            brain.start();
            watch_speakers(Arc::clone(&brain));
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
            // Clicking elsewhere: if Agya is still working (or listening), shrink to the
            // progress bubble; otherwise hide. The X never quits the app.
            WindowEvent::Focused(false) => {
                if MODE.load(Ordering::SeqCst) != MODE_BAR {
                    return;
                }
                // Decide a moment later: dropdowns (<select>, model list) are separate
                // WebView2 popup windows and briefly take focus without the user leaving.
                let app = window.app_handle().clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                    let Some(w) = app.get_webview_window("main") else { return };
                    if MODE.load(Ordering::SeqCst) != MODE_BAR || w.is_focused().unwrap_or(false) {
                        return;
                    }
                    let fg = win::window_info(win::foreground_window());
                    let to = fg.as_ref().map(|w| w.exe_stem()).unwrap_or_default();
                    let ours = to.eq_ignore_ascii_case("msedgewebview2")
                        || fg.is_some_and(|w| std::env::current_exe().is_ok_and(|me| me == w.exe));
                    if ours {
                        return;
                    }
                    let busy = app.state::<AppState>().brain.busy() || PTT.listening.load(Ordering::SeqCst);
                    log!("bar lost focus to '{to}' -> {}", if busy { "bubble" } else { "hide" });
                    if busy {
                        show_bubble(&app);
                    } else {
                        hide(&app);
                    }
                });
            }
            WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                hide(window.app_handle());
            }
            _ => {}
        })
        .invoke_handler(tauri::generate_handler![
            submit, cancel, hide_bar, status, listen, speak, stop_speaking, confirm_answer, set_mode, get_settings,
            save_settings, probe_llm, ui_log, bubble_wide, follow_up, clear_history
        ])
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
