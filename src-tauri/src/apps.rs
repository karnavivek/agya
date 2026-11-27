//! The index of installed apps, so "open Claude" needs no LLM and no screen reading.
//!
//! Two sources:
//! 1. Start Menu shortcuts (.lnk) for all users and the current user. Fast to scan,
//!    and the shortcut tells us the target .exe (used for "close"/"switch to").
//! 2. Microsoft Store / packaged apps from `Get-StartApps` (PowerShell). Slower
//!    (~1–2 s), so it runs in the background and is cached on disk.

use crate::fuzzy::{normalize, score};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::RwLock;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Launch {
    /// Path to a .lnk shortcut.
    Shortcut(PathBuf),
    /// AppUserModelID, launched through `shell:AppsFolder\<id>`.
    AppsFolder(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppEntry {
    pub name: String,
    pub norm: String,
    pub launch: Launch,
    /// Target executable, when known (shortcuts only).
    pub exe: Option<PathBuf>,
}

#[derive(Default)]
pub struct AppIndex {
    entries: RwLock<Vec<AppEntry>>,
}

impl AppIndex {
    pub fn len(&self) -> usize {
        self.entries.read().unwrap().len()
    }

    /// Best matches for `query`, highest score first.
    pub fn search(&self, query: &str, limit: usize) -> Vec<(AppEntry, f64)> {
        let q = normalize(query);
        let entries = self.entries.read().unwrap();
        let mut scored: Vec<(AppEntry, f64)> =
            entries.iter().map(|e| (e.clone(), score(&q, &e.norm))).filter(|(_, s)| *s > 0.5).collect();
        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        scored.truncate(limit);
        scored
    }

    pub fn best(&self, query: &str, min_score: f64) -> Option<AppEntry> {
        self.search(query, 1).into_iter().find(|(_, s)| *s >= min_score).map(|(e, _)| e)
    }

    pub fn name_for_exe(&self, exe: &Path) -> Option<String> {
        let entries = self.entries.read().unwrap();
        entries
            .iter()
            .find(|e| e.exe.as_deref().is_some_and(|p| p.as_os_str().eq_ignore_ascii_case(exe.as_os_str())))
            .map(|e| e.name.clone())
    }

    /// Replace the index with shortcuts + packaged apps (deduplicated by name).
    fn set(&self, mut shortcuts: Vec<AppEntry>, packaged: Vec<AppEntry>) {
        for p in packaged {
            if !shortcuts.iter().any(|s| s.norm == p.norm) {
                shortcuts.push(p);
            }
        }
        *self.entries.write().unwrap() = shortcuts;
    }

    /// Build the index. Call from a background thread (it does COM + spawns PowerShell).
    pub fn refresh(&self, cache_file: &Path) {
        crate::win::com_init();
        let shortcuts = scan_shortcuts();
        // 1) Use the cached packaged-app list immediately…
        let cached: Vec<AppEntry> = std::fs::read(cache_file)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        self.set(shortcuts.clone(), cached);
        log!("app index: {} apps (from shortcuts + cache)", self.len());
        // 2) …then refresh it from Get-StartApps.
        match packaged_apps() {
            Ok(packaged) => {
                if let Some(dir) = cache_file.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                let _ = std::fs::write(cache_file, serde_json::to_vec(&packaged).unwrap_or_default());
                self.set(shortcuts, packaged);
                log!("app index: {} apps (refreshed)", self.len());
            }
            Err(e) => log!("app index: Get-StartApps failed: {e}"),
        }
    }
}

fn start_menu_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(pd) = std::env::var("ProgramData") {
        dirs.push(PathBuf::from(pd).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    if let Ok(ad) = std::env::var("APPDATA") {
        dirs.push(PathBuf::from(ad).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    dirs
}

fn scan_shortcuts() -> Vec<AppEntry> {
    let mut out = Vec::new();
    let mut stack = start_menu_dirs();
    while let Some(dir) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else { continue };
        for item in read.flatten() {
            let path = item.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let is_lnk = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk"));
            if !is_lnk {
                continue;
            }
            let Some(name) = path.file_stem().map(|s| s.to_string_lossy().into_owned()) else { continue };
            let norm = normalize(&name);
            if out.iter().any(|e: &AppEntry| e.norm == norm) {
                continue;
            }
            let exe = crate::win::resolve_shortcut(&path);
            out.push(AppEntry { name, norm, launch: Launch::Shortcut(path), exe });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Uses the real apps on this PC. Run with: cargo test --lib real_index -- --ignored --nocapture
    #[test]
    #[ignore]
    fn real_index() {
        let index = AppIndex::default();
        let t0 = std::time::Instant::now();
        crate::win::com_init();
        let shortcuts = scan_shortcuts();
        println!("{} shortcuts in {:?}", shortcuts.len(), t0.elapsed());
        let t1 = std::time::Instant::now();
        let packaged = packaged_apps().unwrap();
        println!("{} packaged apps in {:?}", packaged.len(), t1.elapsed());
        index.set(shortcuts, packaged);
        for q in ["claude", "chrome", "vs code", "notepad", "spotify", "file explorer", "settings", "calculator", "word", "instagram"] {
            let t = std::time::Instant::now();
            let top: Vec<String> = index.search(q, 3).iter().map(|(e, s)| format!("{} ({s:.2})", e.name)).collect();
            println!("{q:>14} -> {top:?}  [{:?}]", t.elapsed());
        }
    }
}

#[derive(Deserialize)]
struct StartApp {
    #[serde(rename = "Name")]
    name: String,
    #[serde(rename = "AppID")]
    app_id: String,
}

fn packaged_apps() -> Result<Vec<AppEntry>, String> {
    let out = crate::win::hidden_command("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "[Console]::OutputEncoding=[Text.Encoding]::UTF8; Get-StartApps | ConvertTo-Json -Compress",
        ])
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let text = text.trim_start_matches('\u{feff}').trim();
    // ConvertTo-Json gives an object (not an array) when there is exactly one app.
    let apps: Vec<StartApp> = if text.starts_with('[') {
        serde_json::from_str(text).map_err(|e| e.to_string())?
    } else {
        vec![serde_json::from_str(text).map_err(|e| e.to_string())?]
    };
    Ok(apps
        .into_iter()
        .filter(|a| !a.app_id.starts_with("http"))
        .map(|a| AppEntry { norm: normalize(&a.name), name: a.name, launch: Launch::AppsFolder(a.app_id), exe: None })
        .collect())
}
