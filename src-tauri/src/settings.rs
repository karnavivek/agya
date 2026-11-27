//! Settings shared with the Python brain (%APPDATA%\Agya\config.json) and API keys
//! (Windows Credential Manager, one entry per provider — never written to disk by us).

use serde_json::{json, Map, Value};
use std::path::PathBuf;

const KEY_SERVICE: &str = "Agya";

/// Cloud providers the model picker offers (keys are stored per provider).
pub const CLOUD_PRESETS: &[&str] = &["openai", "anthropic", "gemini", "groq", "openrouter", "custom"];

pub fn data_dir() -> PathBuf {
    let base = std::env::var("APPDATA").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from("."));
    base.join("Agya")
}

pub fn config_path() -> PathBuf {
    data_dir().join("config.json")
}

pub fn read_config() -> Value {
    std::fs::read(config_path())
        .ok()
        .and_then(|b| {
            let b = b.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&b).to_vec(); // tolerate a BOM
            serde_json::from_slice::<Value>(&b).ok()
        })
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}))
}

fn write_config(cfg: &Value) -> Result<(), String> {
    std::fs::create_dir_all(data_dir()).map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    std::fs::write(config_path(), text).map_err(|e| e.to_string())
}

/// Merge `patch` into the section `section` of config.json, keeping every other setting.
pub fn update_section(section: &str, patch: &Map<String, Value>) -> Result<(), String> {
    let mut cfg = read_config();
    let obj = cfg.as_object_mut().ok_or("config.json is not an object")?;
    let sec = obj.entry(section).or_insert_with(|| json!({}));
    if !sec.is_object() {
        *sec = json!({});
    }
    let sec = sec.as_object_mut().unwrap();
    for (k, v) in patch {
        sec.insert(k.clone(), v.clone());
    }
    write_config(&cfg)
}

fn entry(preset: &str) -> Option<keyring::Entry> {
    keyring::Entry::new(KEY_SERVICE, preset).ok()
}

pub fn get_key(preset: &str) -> Option<String> {
    entry(preset)?.get_password().ok().filter(|k| !k.is_empty())
}

pub fn set_key(preset: &str, key: &str) -> Result<(), String> {
    entry(preset).ok_or("Credential Manager unavailable")?.set_password(key.trim()).map_err(|e| e.to_string())
}

pub fn delete_key(preset: &str) -> Result<(), String> {
    match entry(preset).ok_or("Credential Manager unavailable")?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

/// The key for the model currently chosen in config.json (passed to the brain at start).
pub fn active_key() -> Option<String> {
    let cfg = read_config();
    let preset = cfg["llm"]["preset"].as_str().unwrap_or("");
    if preset.is_empty() {
        None
    } else {
        get_key(preset)
    }
}

/// Settings as the UI needs them. Keys are never returned — only whether one is saved.
pub fn snapshot() -> Value {
    let cfg = read_config();
    let llm = &cfg["llm"];
    let voice = &cfg["voice"];
    let has_key: Map<String, Value> = CLOUD_PRESETS.iter().map(|p| (p.to_string(), json!(get_key(p).is_some()))).collect();
    json!({
        "llm": {
            "preset": llm["preset"].as_str().unwrap_or("ollama"),
            "provider": llm["provider"].as_str().unwrap_or("ollama"),
            "model": llm["model"].as_str().unwrap_or(""),
            "base_url": llm["base_url"].as_str().unwrap_or(""),
            "effort": llm["effort"],
        },
        "voice": {
            "wake_word": voice["wake_word"].as_bool().unwrap_or(true),
            "speak_replies": voice["speak_replies"].as_bool().unwrap_or(true),
        },
        "has_key": has_key,
    })
}
