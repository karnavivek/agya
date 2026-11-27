//! Things Agya can do on the PC. Used both by the instant router (Tier 0) and by
//! the LLM's tool calls (Tier 1), so every OS action — and every safety check —
//! lives in exactly one place.

use crate::apps::{AppIndex, Launch};
use crate::fuzzy::{normalize, score};
use crate::win::{self, Media, WindowInfo};
use serde_json::{json, Value};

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
    let (wins, label) = matching_windows(apps, name);
    let w = wins.first().ok_or_else(|| format!("{name} isn't running."))?;
    win::focus_window(w);
    done(format!("Switched to {label}"), json!({"window": w.title}))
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

// ---------------------------------------------------------------- tool calls from the brain

/// Run a tool the LLM asked for. Returns JSON data for the LLM.
pub fn run_tool(apps: &AppIndex, name: &str, args: &Value) -> Result<Value, String> {
    crate::win::com_init();
    let s = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("").to_string();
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
