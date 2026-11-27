//! Things Agya can do on the PC. Used both by the instant router (Tier 0) and by
//! the LLM's tool calls (Tier 1), so every OS action — and every safety check —
//! lives in exactly one place.

use crate::apps::{AppIndex, Launch};
use crate::confirm;
use crate::fuzzy::{normalize, score};
use crate::safety::{self, Verdict};
use crate::uia;
use crate::win::{self, Media, WindowInfo};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::Duration;
use tauri::AppHandle;

/// Result of an action: a short sentence for the user and data for the LLM.
pub struct Outcome {
    pub say: String,
    pub data: Value,
}

fn done(say: impl Into<String>, data: Value) -> Result<Outcome, String> {
    Ok(Outcome { say: say.into(), data })
}

// ---------------------------------------------------------------- apps

pub fn open_app(apps: &AppIndex, name: &str, min_score: f64) -> Result<Outcome, String> {
    if is_generic_browser(name) {
        return open_browser(apps);
    }
    let entry = apps.best(name, min_score).ok_or_else(|| format!("No installed app matches '{name}'."))?;
    // Already running? Switch to it instead of starting a second copy.
    if let Some(exe) = &entry.exe {
        if let Some(w) = win::list_windows().into_iter().find(|w| w.exe.as_os_str().eq_ignore_ascii_case(exe.as_os_str())) {
            win::focus_window(&w);
            return done(format!("Switched to {}", entry.name), json!({"app": entry.name, "action": "focused"}));
        }
    }
    match &entry.launch {
        Launch::Shortcut(p) => win::shell_open(&p.to_string_lossy())?,
        Launch::AppsFolder(id) => win::shell_open(&format!("shell:AppsFolder\\{id}"))?,
    }
    done(format!("Opening {}", entry.name), json!({"app": entry.name, "action": "launched"}))
}

/// Processes that host windows of many different apps (Store apps, Explorer).
/// We never treat "all windows of this exe" as one app for these.
const SHARED_HOSTS: &[&str] = &["applicationframehost", "explorer", "dwm", "shellexperiencehost"];

/// Windows that belong to the app the user named, plus a friendly label.
/// Matching by app/exe name returns all its windows; matching only by a window
/// title returns just that window (so "close YouTube" never closes all of Chrome).
fn matching_windows(apps: &AppIndex, name: &str) -> (Vec<WindowInfo>, String) {
    let q = normalize(name);
    let me = std::env::current_exe().ok();
    let wins: Vec<WindowInfo> =
        win::list_windows().into_iter().filter(|w| me.as_deref() != Some(w.exe.as_path())).collect();

    let mut best: Option<(usize, f64, bool)> = None; // (index, score, by_title)
    for (i, w) in wins.iter().enumerate() {
        let stem = w.exe_stem().to_lowercase();
        let shared = SHARED_HOSTS.contains(&stem.as_str());
        let mut s = if shared { 0.0 } else { score(&q, &normalize(&stem)) };
        if let Some(app) = apps.name_for_exe(&w.exe) {
            s = s.max(score(&q, &normalize(&app)));
        }
        let t = score(&q, &normalize(&w.title)) * 0.9;
        let (s, by_title) = if t > s || shared { (t, true) } else { (s, false) };
        if best.is_none_or(|(_, b, _)| s > b) {
            best = Some((i, s, by_title));
        }
    }
    match best {
        Some((i, s, true)) if s >= 0.8 => (vec![wins[i].clone()], wins[i].title.clone()),
        Some((i, s, false)) if s >= 0.8 => {
            let exe = wins[i].exe.clone();
            let label = apps.name_for_exe(&exe).unwrap_or_else(|| wins[i].exe_stem());
            (wins.into_iter().filter(|w| w.exe == exe).collect(), label)
        }
        _ => (vec![], String::new()),
    }
}

pub fn close_app(apps: &AppIndex, name: &str) -> Result<Outcome, String> {
    let (wins, label) = matching_windows(apps, name);
    if wins.is_empty() {
        return Err(format!("{name} isn't running."));
    }
    for w in &wins {
        win::close_window(w);
    }
    done(format!("Closing {label}"), json!({"closed_windows": wins.len(), "app": label}))
}

pub fn focus_app(apps: &AppIndex, name: &str) -> Result<Outcome, String> {
    if is_generic_browser(name) {
        return open_browser(apps);
    }
    let (wins, label) = matching_windows(apps, name);
    let w = wins.first().ok_or_else(|| format!("{name} isn't running."))?;
    win::focus_window(w);
    done(format!("Switched to {label}"), json!({"window": w.title}))
}

// ---------------------------------------------------------------- browsers

const BROWSERS: &[&str] = &["chrome", "msedge", "brave", "firefox", "opera", "vivaldi", "arc"];

pub fn is_browser(w: &WindowInfo) -> bool {
    BROWSERS.contains(&w.exe_stem().to_lowercase().as_str())
}

/// "the browser", "web browser", "internet"… — not a specific app name.
fn is_generic_browser(name: &str) -> bool {
    matches!(
        normalize(name).trim_start_matches("the ").trim_start_matches("my "),
        "browser" | "web browser" | "internet" | "default browser" | "internet browser" | "web"
    )
}

/// The installed app name of the default browser (from Windows' https handler).
fn default_browser_name() -> Option<&'static str> {
    let out = win::hidden_command("reg")
        .args([
            "query",
            r"HKCU\Software\Microsoft\Windows\Shell\Associations\UrlAssociations\https\UserChoice",
            "/v",
            "ProgId",
        ])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout).to_lowercase();
    [("chrome", "Google Chrome"), ("msedge", "Microsoft Edge"), ("brave", "Brave"), ("firefox", "Firefox"), ("opera", "Opera"), ("arc", "Arc")]
        .into_iter()
        .find(|(id, _)| text.contains(id))
        .map(|(_, name)| name)
}

/// Switch to the browser the user already has open (the one they were in, if any),
/// otherwise start their default browser.
fn open_browser(apps: &AppIndex) -> Result<Outcome, String> {
    let target = win::window_info(TARGET.load(Ordering::SeqCst)).filter(is_browser);
    if let Some(w) = target.or_else(|| win::list_windows().into_iter().find(is_browser)) {
        win::focus_window(&w);
        TARGET.store(w.hwnd, Ordering::SeqCst);
        let label = app_label(apps, &w);
        return done(format!("Switched to {label}"), json!({"app": label, "window": w.title, "action": "focused"}));
    }
    match default_browser_name() {
        Some(name) if apps.best(name, 0.8).is_some() => open_app(apps, name, 0.8),
        _ => open_url("https://www.google.com"),
    }
}

// ---------------------------------------------------------------- web

/// Only plain http(s) links — never `file:`, `javascript:` or other schemes.
pub fn safe_url(input: &str) -> Result<String, String> {
    let u = input.trim();
    if u.is_empty() || u.chars().any(char::is_whitespace) {
        return Err(format!("'{u}' isn't a valid web address."));
    }
    let full = if u.contains("://") { u.to_string() } else { format!("https://{u}") };
    let lower = full.to_ascii_lowercase();
    if !(lower.starts_with("https://") || lower.starts_with("http://")) {
        return Err("Only http and https links can be opened.".into());
    }
    Ok(full)
}

pub fn open_url(url: &str) -> Result<Outcome, String> {
    let url = safe_url(url)?;
    win::shell_open(&url)?;
    let host = url.split("://").nth(1).unwrap_or(&url).split('/').next().unwrap_or("").trim_start_matches("www.");
    done(format!("Opening {host}"), json!({"opened": url}))
}

fn encode(q: &str) -> String {
    let mut out = String::new();
    for b in q.trim().bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub fn search_web(query: &str, site: &str) -> Result<Outcome, String> {
    let q = encode(query);
    let (label, url) = match site {
        "youtube" => ("YouTube", format!("https://www.youtube.com/results?search_query={q}")),
        "bing" => ("Bing", format!("https://www.bing.com/search?q={q}")),
        "duckduckgo" => ("DuckDuckGo", format!("https://duckduckgo.com/?q={q}")),
        "wikipedia" => ("Wikipedia", format!("https://en.wikipedia.org/w/index.php?search={q}")),
        "amazon" => ("Amazon", format!("https://www.amazon.com/s?k={q}")),
        _ => ("Google", format!("https://www.google.com/search?q={q}")),
    };
    win::shell_open(&url)?;
    done(format!("Searching {label} for \u{201c}{}\u{201d}", query.trim()), json!({"opened": url}))
}

/// Well-known web apps, used when the app isn't installed ("open Instagram").
pub fn known_site(name: &str) -> Option<&'static str> {
    Some(match normalize(name).as_str() {
        "instagram" | "insta" => "https://www.instagram.com",
        "youtube" => "https://www.youtube.com",
        "gmail" | "mail" | "email" => "https://mail.google.com",
        "google" => "https://www.google.com",
        "google drive" | "drive" => "https://drive.google.com",
        "google maps" | "maps" => "https://maps.google.com",
        "facebook" => "https://www.facebook.com",
        "twitter" | "x" => "https://x.com",
        "whatsapp" | "whatsapp web" => "https://web.whatsapp.com",
        "linkedin" => "https://www.linkedin.com",
        "reddit" => "https://www.reddit.com",
        "github" => "https://github.com",
        "netflix" => "https://www.netflix.com",
        "amazon" => "https://www.amazon.com",
        "spotify" => "https://open.spotify.com",
        "outlook" => "https://outlook.live.com",
        "chatgpt" | "chat gpt" => "https://chatgpt.com",
        "claude" => "https://claude.ai",
        "gemini" => "https://gemini.google.com",
        "perplexity" => "https://www.perplexity.ai",
        _ => return None,
    })
}

// ---------------------------------------------------------------- system

pub fn system_control(action: &str, value: Option<i64>) -> Result<Outcome, String> {
    match action {
        "volume_set" => {
            let v = value.ok_or("volume_set needs a value 0-100")?.clamp(0, 100) as u32;
            win::set_volume(v)?;
            done(format!("Volume {v}%"), json!({"volume": v}))
        }
        "volume_up" | "volume_down" => {
            let step = value.unwrap_or(10).clamp(1, 100) as i64;
            let cur = win::get_volume()? as i64;
            let v = if action == "volume_up" { cur + step } else { cur - step }.clamp(0, 100) as u32;
            win::set_volume(v)?;
            done(format!("Volume {v}%"), json!({"volume": v}))
        }
        "mute" => win::set_mute(true).and_then(|_| done("Muted", json!({"muted": true}))),
        "unmute" => win::set_mute(false).and_then(|_| done("Unmuted", json!({"muted": false}))),
        "play_pause" => {
            win::media(Media::PlayPause);
            done("Play/pause", json!({}))
        }
        "next_track" => {
            win::media(Media::Next);
            done("Next track", json!({}))
        }
        "previous_track" => {
            win::media(Media::Previous);
            done("Previous track", json!({}))
        }
        "lock" => win::lock_pc().and_then(|_| done("Locking the PC", json!({}))),
        other => Err(format!("unknown system action '{other}'")),
    }
}

// ---------------------------------------------------------------- desktop agent (Phase 3)

/// The window the user was looking at before opening the bar ("this window").
pub static TARGET: AtomicIsize = AtomicIsize::new(0);

fn app_label(apps: &AppIndex, w: &WindowInfo) -> String {
    apps.name_for_exe(&w.exe).unwrap_or_else(|| w.exe_stem())
}

fn is_own(w: &WindowInfo) -> bool {
    std::env::current_exe().is_ok_and(|me| me == w.exe)
}

/// The app window the user is looking at: the one they were in before Agya, else the
/// foreground window, else the topmost visible window (Windows sometimes reports no
/// foreground window, e.g. right after Agya starts).
pub fn front_window() -> Option<WindowInfo> {
    [TARGET.load(Ordering::SeqCst), win::foreground_window()]
        .into_iter()
        .filter_map(win::window_info)
        .find(|w| !is_own(w) && !w.title.trim().is_empty())
        .or_else(|| win::list_windows().into_iter().find(|w| !is_own(w) && !win::is_minimized(w.hwnd)))
}

/// The window to work in: the named app's window (waiting up to ~6 s for it to
/// appear after open_app), else the window the user was in before Agya.
fn resolve_window(apps: &AppIndex, app_name: &str) -> Result<WindowInfo, String> {
    if !app_name.trim().is_empty() {
        for _ in 0..30 {
            if let Some(w) = matching_windows(apps, app_name).0.into_iter().next() {
                return Ok(w);
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        return Err(format!("No open window for '{app_name}'. Open it first with open_app."));
    }
    front_window().ok_or_else(|| "No app window to work in. Say which app.".to_string())
}

fn read_window(apps: &AppIndex, app_name: &str, find: &str) -> Result<Value, String> {
    let w = resolve_window(apps, app_name)?;
    TARGET.store(w.hwnd, Ordering::SeqCst);
    let (hwnd, title, label) = (w.hwnd, w.title.clone(), app_label(apps, &w));
    let find = find.to_string();
    let text = uia::with(move |s| s.snapshot(hwnd, &title, &label, Some(&find)))?;
    Ok(json!({ "text": text }))
}

/// read_window plus a screenshot with the same numbers drawn on it (for models that
/// can see images). The window is brought to the front so the picture is accurate.
fn look_at_screen(apps: &AppIndex, app_name: &str) -> Result<Value, String> {
    let w = resolve_window(apps, app_name)?;
    TARGET.store(w.hwnd, Ordering::SeqCst);
    win::focus_window(&w);
    std::thread::sleep(Duration::from_millis(250));
    let (hwnd, title, label) = (w.hwnd, w.title.clone(), app_label(apps, &w));
    let (text, marks) = uia::with(move |s| {
        let text = s.snapshot(hwnd, &title, &label, None)?;
        Ok((text, s.marks()))
    })?;
    let shot = crate::screen::capture(w.hwnd, &marks)?;
    Ok(json!({
        "text": format!("Screenshot attached ({}x{}). The coral numbers on it are the element numbers below.\n{text}", shot.width, shot.height),
        "image_png": crate::screen::base64(&shot.png),
    }))
}

/// One line about what the user is looking at right now, sent with every command so
/// "open the chats" or "click the first link" can be understood.
pub fn screen_context(apps: &AppIndex) -> String {
    let Some(w) = front_window() else {
        return String::new();
    };
    let mut line = format!("{} is in front, window title \"{}\"", app_label(apps, &w), w.title.trim());
    if is_browser(&w) {
        let h = w.hwnd;
        if let Ok(Some(url)) = uia::with(move |s| Ok(s.browser_url(h))) {
            line.push_str(&format!(", web address {url}"));
        }
    }
    line
}

/// Bring the snapshot's window to the front before sending input to it.
fn focus_snapshot_window() -> Result<WindowInfo, String> {
    let hwnd = uia::with(|s| Ok(s.hwnd))?;
    let hwnd = if hwnd != 0 { hwnd } else { TARGET.load(Ordering::SeqCst) };
    let w = win::window_info(hwnd).ok_or("That window was closed. Call read_window again.")?;
    win::focus_window(&w);
    std::thread::sleep(Duration::from_millis(120));
    Ok(w)
}

fn gate(app: &AppHandle, verdict: Verdict) -> Result<(), String> {
    match verdict {
        Verdict::Allow => Ok(()),
        Verdict::Block(reason) => Err(reason),
        Verdict::Ask(question) => {
            if confirm::ask(app, &question) {
                Ok(())
            } else {
                Err("The user said NO. Do not do this; tell them you stopped.".into())
            }
        }
    }
}

/// Does the label the model gave match the element's real name? Small models often
/// mix up numbers in a long listing; this catches "click 60" meant for "Notifications".
pub fn label_matches(said: &str, actual: &str) -> bool {
    let (a, b) = (normalize(said), normalize(actual));
    if a.is_empty() {
        return true; // no label given: nothing to check
    }
    // An unnamed element (e.g. a text box) can't be checked.
    b.is_empty() || b.contains(&a) || a.contains(&b) || score(&a, &b) >= 0.75
}

fn click(app: &AppHandle, id: usize, said: &str) -> Result<Value, String> {
    let (info, hwnd) = uia::with(move |s| Ok((s.info(id)?, s.hwnd)))?;
    if !label_matches(said, &info.name) {
        return Err(format!(
            "Element {id} is {} \"{}\", not \"{said}\". Nothing was clicked. Find the right number in the latest \
             listing, or call read_window(find=\"{said}\").",
            info.kind, info.name
        ));
    }
    let title = win::window_info(hwnd).map(|w| w.title).unwrap_or_default();
    gate(app, safety::check_click(&info, &title))?;
    focus_snapshot_window()?;
    let what = uia::with(move |s| s.click(id))?;
    std::thread::sleep(Duration::from_millis(500)); // let the app react
    after_action(&what)
}

/// After a click or key press, re-read the window so the model sees the result right
/// away (small models often forget to check). Numbers in the new listing replace the old.
fn after_action(what: &str) -> Result<Value, String> {
    let hwnd = uia::with(|s| Ok(s.hwnd))?;
    let Some(w) = win::window_info(hwnd).or_else(|| win::window_info(win::foreground_window())).filter(|w| !is_own(w))
    else {
        return Ok(json!({ "text": format!("Done: {what}. (The window closed.)") }));
    };
    TARGET.store(w.hwnd, Ordering::SeqCst);
    let (h, title, label) = (w.hwnd, w.title.clone(), w.exe_stem());
    let listing = uia::with(move |s| s.snapshot(h, &title, &label, None))?;
    Ok(json!({ "text": format!("Done: {what}. The window now looks like this (new numbers):\n{listing}") }))
}

fn type_into(app: &AppHandle, apps: &AppIndex, id: Option<usize>, text: &str) -> Result<Value, String> {
    if text.is_empty() {
        return Err("type_text needs some text".into());
    }
    // Small models often send an escaped "\n" (backslash + n) instead of a real line break.
    let text = &text.replace("\\n", "\n").replace("\\t", "\t");
    // Only focus the element if it's something you can type into. Models sometimes pick
    // a tab or label; then we type into whatever text field the window already focuses.
    let info = match id {
        Some(id) => Some(uia::with(move |s| s.info(id))?),
        None => None,
    };
    let target_el = id.filter(|_| info.as_ref().is_some_and(|i| matches!(i.kind, "Edit" | "Document" | "ComboBox")));
    let note = match (&info, target_el) {
        (Some(i), None) => format!("Element {} is a {}, not a text field, so I typed into the window's text field. ", id.unwrap_or(0), i.kind),
        _ => String::new(),
    };
    let hwnd = uia::with(|s| Ok(s.hwnd))?;
    let w = win::window_info(if hwnd != 0 { hwnd } else { TARGET.load(Ordering::SeqCst) });
    let (title, label) = w.as_ref().map(|w| (w.title.clone(), app_label(apps, w))).unwrap_or_default();

    let focus_target = || -> Result<(), String> {
        focus_snapshot_window()?;
        if let Some(id) = target_el {
            uia::with(move |s| s.focus(id))?;
            std::thread::sleep(Duration::from_millis(120));
        }
        Ok(())
    };
    focus_target()?;

    // Judge safety by what ACTUALLY has focus, not by the number the model gave.
    let (kind, is_password, before) = uia::with(|s| Ok(s.focused()))?.unwrap_or(("", false, String::new()));
    let focused = ItemInfoLite { kind, is_password };
    let verdict = safety::check_type(
        Some(&focused.as_info()),
        text,
        &title,
        &label,
        kind == "Document" && !before.trim().is_empty(),
    );
    if !matches!(verdict, Verdict::Allow) {
        gate(app, verdict)?; // may show the bar (which takes focus) …
        focus_target()?; // … so put the focus back before typing
    }
    win::type_text(text);
    std::thread::sleep(Duration::from_millis(250));

    // Verify: did the text actually land?
    let after = uia::with(|s| Ok(s.focused()))?.map(|f| f.2).unwrap_or_default();
    let first_line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or(text).trim();
    let landed = !after.is_empty() && after.replace('\r', "\n").contains(first_line);
    let can_check = matches!(kind, "Edit" | "Document" | "ComboBox");
    Ok(json!({
        "typed_characters": text.chars().count(),
        "verified": if can_check { Value::from(landed) } else { Value::from("unknown (not a text field)") },
        "note": if can_check && !landed {
            format!("{note}WARNING: the text does not appear in the focused field. Check with read_window before claiming success.")
        } else { note },
    }))
}

/// Minimal description of the focused element for the safety gate.
struct ItemInfoLite {
    kind: &'static str,
    is_password: bool,
}

impl ItemInfoLite {
    fn as_info(&self) -> uia::ItemInfo {
        uia::ItemInfo { kind: self.kind, name: String::new(), automation_id: String::new(), is_password: self.is_password }
    }
}

fn press_keys(app: &AppHandle, apps: &AppIndex, keys: &str) -> Result<Value, String> {
    let hwnd = uia::with(|s| Ok(s.hwnd))?;
    let w = win::window_info(if hwnd != 0 { hwnd } else { TARGET.load(Ordering::SeqCst) });
    let (title, label) = w.as_ref().map(|w| (w.title.clone(), app_label(apps, w))).unwrap_or_default();
    gate(app, safety::check_keys(keys, &title, &label))?;
    focus_snapshot_window()?;
    win::press_combo(keys)?;
    std::thread::sleep(Duration::from_millis(500));
    after_action(&format!("pressed {keys}"))
}

// ---------------------------------------------------------------- tool calls from the brain

/// Run a tool the LLM asked for. Returns JSON data for the LLM.
pub fn run_tool(app: &AppHandle, apps: &AppIndex, name: &str, args: &Value) -> Result<Value, String> {
    crate::win::com_init();
    let s = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let element = || args.get("element").and_then(Value::as_u64).map(|n| n as usize);
    match name {
        "read_window" => return read_window(apps, &s("app"), &s("find")),
        "look_at_screen" => return look_at_screen(apps, &s("app")),
        "click" => return click(app, element().ok_or("click needs an element number")?, &s("name")),
        "type_text" => return type_into(app, apps, element(), &s("text")),
        "press_keys" => return press_keys(app, apps, &s("keys")),
        _ => {}
    }
    let out = match name {
        "find_apps" => {
            let names: Vec<String> = apps.search(&s("query"), 6).into_iter().map(|(e, _)| e.name).collect();
            return Ok(json!({ "matches": names }));
        }
        "open_app" => open_app(apps, &s("name"), 0.75),
        "close_app" => close_app(apps, &s("name")),
        "focus_app" => focus_app(apps, &s("name")),
        "open_url" => open_url(&s("url")),
        "search_web" => search_web(&s("query"), &s("site")),
        "system_control" => system_control(&s("action"), args.get("value").and_then(Value::as_i64)),
        other => Err(format!("unknown tool '{other}'")),
    }?;
    Ok(out.data)
}
