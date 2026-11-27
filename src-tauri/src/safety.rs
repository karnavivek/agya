//! The safety gate. Every desktop action the LLM asks for is checked here, in code —
//! not in the prompt — so text on a web page or in an email can't talk Agya out of it.
//!
//!   Allow → just do it
//!   Ask   → Agya shows the question in the bar (and says it, for voice); you say Yes/No
//!   Block → never done, whatever the LLM says

use crate::fuzzy::normalize;
use crate::uia::ItemInfo;

#[derive(Debug, PartialEq)]
pub enum Verdict {
    Allow,
    Ask(String),
    Block(String),
}

/// Words on a button that mean "this can't easily be undone or affects other people/money".
const RISKY_WORDS: &[&str] = &[
    "send", "delete", "remove", "erase", "discard", "permanently", "empty recycle bin", "buy", "purchase", "pay",
    "payment", "checkout", "check out", "place order", "order now", "subscribe", "unsubscribe", "submit", "post",
    "publish", "tweet", "share", "forward", "reply all", "transfer", "withdraw", "uninstall", "install", "format",
    "reset", "factory", "sign out", "log out", "logout", "accept", "agree", "allow", "grant", "confirm", "approve",
];

/// Apps where pressing Enter usually sends a message.
const MESSAGING_APPS: &[&str] = &[
    "whatsapp", "telegram", "discord", "slack", "teams", "outlook", "mail", "gmail", "messenger", "signal", "skype",
    "instagram", "linkedin", "zoom", "chatgpt", "claude",
];

fn has_word(haystack: &str, word: &str) -> bool {
    format!(" {} ", normalize(haystack)).contains(&format!(" {word} "))
}

fn risky_word(text: &str) -> Option<&'static str> {
    RISKY_WORDS.iter().copied().find(|w| has_word(text, w))
}

pub fn is_messaging(window_title: &str, app: &str) -> bool {
    MESSAGING_APPS.iter().any(|m| has_word(window_title, m) || has_word(app, m))
}

pub fn check_click(item: &ItemInfo, window_title: &str) -> Verdict {
    let label = if item.name.trim().is_empty() { &item.automation_id } else { &item.name };
    match risky_word(&item.name).or_else(|| risky_word(&item.automation_id)) {
        Some(_) => Verdict::Ask(format!("Click \u{201c}{label}\u{201d} in {}?", short(window_title))),
        None => Verdict::Allow,
    }
}

pub fn check_type(item: Option<&ItemInfo>, text: &str, window_title: &str, app: &str, doc_has_text: bool) -> Verdict {
    if item.is_some_and(|i| i.is_password) {
        return Verdict::Block("Agya never types into password fields. Please type it yourself.".into());
    }
    if doc_has_text {
        return Verdict::Ask(format!(
            "The document in {} already has text. Add this to it?\n\u{201c}{}\u{201d}",
            short(window_title),
            short(text)
        ));
    }
    if text.contains('\n') && (is_messaging(window_title, app) || item.is_some_and(|i| i.kind == "Edit")) {
        return Verdict::Ask(format!(
            "Type this and press Enter in {} (that may send it)?\n\u{201c}{}\u{201d}",
            short(window_title),
            short(text)
        ));
    }
    Verdict::Allow
}

pub fn check_keys(combo: &str, window_title: &str, app: &str) -> Verdict {
    let c = combo.to_lowercase().replace(' ', "");
    match c.as_str() {
        "ctrl+alt+delete" | "ctrl+alt+del" => Verdict::Block("That key combination is reserved for you.".into()),
        "shift+delete" | "shift+del" | "ctrl+shift+delete" => {
            Verdict::Ask(format!("Press {combo} in {}? It deletes permanently.", short(window_title)))
        }
        "ctrl+enter" | "alt+s" | "ctrl+shift+enter" => {
            Verdict::Ask(format!("Press {combo} in {}? It usually sends or submits.", short(window_title)))
        }
        "enter" | "return" if is_messaging(window_title, app) => {
            Verdict::Ask(format!("Press Enter in {}? That will probably send the message.", short(window_title)))
        }
        _ => Verdict::Allow,
    }
}

fn short(s: &str) -> String {
    let s = s.trim();
    if s.chars().count() > 80 {
        format!("{}…", s.chars().take(80).collect::<String>())
    } else {
        s.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(kind: &'static str, name: &str) -> ItemInfo {
        ItemInfo { kind, name: name.into(), automation_id: String::new(), is_password: false }
    }

    #[test]
    fn clicks() {
        assert_eq!(check_click(&item("Button", "Bold"), "Notepad"), Verdict::Allow);
        assert_eq!(check_click(&item("Button", "Seven"), "Calculator"), Verdict::Allow);
        assert!(matches!(check_click(&item("Button", "Send"), "WhatsApp"), Verdict::Ask(_)));
        assert!(matches!(check_click(&item("Button", "Delete file"), "Explorer"), Verdict::Ask(_)));
        assert!(matches!(check_click(&item("Button", "Place order"), "Amazon"), Verdict::Ask(_)));
        // word boundaries: "Postman" isn't "post", "Display" isn't "pay"
        assert_eq!(check_click(&item("Button", "Postman"), "x"), Verdict::Allow);
        assert_eq!(check_click(&item("Text", "Display is 0"), "Calculator"), Verdict::Allow);
    }

    #[test]
    fn typing_and_keys() {
        let pw = ItemInfo { kind: "Edit", name: "Password".into(), automation_id: String::new(), is_password: true };
        assert!(matches!(check_type(Some(&pw), "hunter2", "Login", "app", false), Verdict::Block(_)));
        assert_eq!(check_type(None, "milk\neggs", "Untitled - Notepad", "Notepad", false), Verdict::Allow);
        assert!(matches!(check_type(None, "hi\n", "WhatsApp", "WhatsApp", false), Verdict::Ask(_)));
        let doc = ItemInfo { kind: "Document", name: "Text editor".into(), automation_id: String::new(), is_password: false };
        assert!(matches!(check_type(Some(&doc), "hello", "My notes - Notepad", "Notepad", true), Verdict::Ask(_)));
        assert_eq!(check_type(Some(&doc), "hello", "Untitled - Notepad", "Notepad", false), Verdict::Allow);
        assert!(matches!(check_keys("enter", "WhatsApp", "WhatsApp"), Verdict::Ask(_)));
        assert_eq!(check_keys("enter", "Untitled - Notepad", "Notepad"), Verdict::Allow);
        assert!(matches!(check_keys("shift+delete", "Explorer", "File Explorer"), Verdict::Ask(_)));
        assert_eq!(check_keys("ctrl+s", "Notepad", "Notepad"), Verdict::Allow);
    }
}
