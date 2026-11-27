//! Tier 0: understand common commands instantly, with no LLM.
//!
//! `route` returns `None` when it isn't sure — the text then goes to the Python brain.

use crate::actions::{self, Outcome};
use crate::apps::AppIndex;
use regex::Regex;
use std::sync::LazyLock;

/// Minimum fuzzy score for the router to launch an app on its own.
/// Lower-confidence matches go to the LLM instead of guessing.
const ROUTER_MIN_SCORE: f64 = 0.82;

macro_rules! re {
    ($name:ident, $pat:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pat).unwrap());
    };
}

// Speech-to-text may spell the name a few ways ("Aagya", "Agia"…).
// Short spellings (ag, agy, aga, a.g) only count after "hey/ok", so words like
// "agenda" are never touched.
re!(FILLER_START, r"^(?:(?:hey |hi |ok |okay )?(?:agya|aagya|agia|aagia|agiya|agyaa)[,.!\s]*|(?:hey|hi|ok|okay)[,\s]+(?:ag|agy|aga|a\.g)\b[,.!\s]*|please |can you |could you |would you |i want to |i'd like to )+");
re!(FILLER_END, r"(?:,? please| for me| now)+$");
re!(OPEN, r"^(?:open|launch|start|run|fire up|bring up)\s+(?:up\s+)?(?:the\s+|my\s+)?(.+?)(?:\s+app(?:lication)?)?$");
re!(CLOSE, r"^(?:close|quit|exit|kill)\s+(?:the\s+|my\s+)?(.+?)(?:\s+app(?:lication)?)?$");
re!(FOCUS, r"^(?:switch to|go to|focus|show me|show)\s+(?:the\s+|my\s+)?(.+?)$");
re!(SEARCH_ON, r"^(?:search|look up|find)\s+(?:for\s+)?(.+?)\s+on\s+(youtube|google|bing|amazon|wikipedia|duckduckgo)$");
re!(SEARCH, r"^(?:search(?: the web| google)?|google|look up)\s+(?:for\s+)?(.+)$");
re!(YOUTUBE, r"^(?:youtube|play)\s+(.+?)\s*(?:on youtube)?$");
re!(VOL_SET, r"^(?:set\s+(?:the\s+)?)?volume\s+(?:to\s+|at\s+)?(\d{1,3})\s*(?:%|percent)?$");
re!(VOL_UP, r"^(?:volume up|turn (?:it|the volume) up|louder|increase (?:the )?volume)$");
re!(VOL_DOWN, r"^(?:volume down|turn (?:it|the volume) down|quieter|softer|decrease (?:the )?volume|lower (?:the )?volume)$");
re!(MUTE, r"^(?:mute|silence)(?: (?:the )?(?:sound|audio|volume|pc|computer))?$");
re!(UNMUTE, r"^unmute(?: (?:the )?(?:sound|audio|volume|pc|computer))?$");
re!(PLAY_PAUSE, r"^(?:play|pause|resume|stop)(?: (?:the )?(?:music|song|video|playback))?$");
re!(NEXT, r"^(?:next|skip)(?: (?:song|track))?$");
re!(PREV, r"^(?:previous|last|go back)(?: (?:song|track))?$");
re!(LOCK, r"^lock(?: (?:my |the )?(?:pc|computer|screen|laptop))?$");
// Several things in one go ("go to the browser, open X, then Y"): the LLM plans those.
re!(MULTI, r"[,;]|\b(?:then|after that|afterwards|and (?:then |also )?(?:open|go|click|type|write|search|play|close|switch|show|send|find|scroll|read|tell|navigate))\b");
// Things that only make sense with what's on screen ("the chats of Instagram", "the
// first link", "this tab"): not an app name, so never launch an app for them.
re!(ON_SCREEN, r"\b(?:this|that|it|here|there|chats?|messages?|inbox|dms?|tab|page|link|button|section|first|second|third|last|next|previous|top|bottom|of|in|on)\b");

fn looks_like_url(s: &str) -> bool {
    !s.contains(' ') && (s.contains("://") || Regex::new(r"^[a-z0-9-]+(\.[a-z0-9-]+)+(/.*)?$").unwrap().is_match(s))
}

/// Clean up spoken/typed text: lowercase, strip polite filler and trailing punctuation.
pub fn clean(text: &str) -> String {
    let t = text.trim().to_lowercase();
    let t = t.trim_end_matches(['.', '!', '?', ',']).trim();
    let t = FILLER_START.replace(t, "");
    let t = FILLER_END.replace(t.trim(), "");
    t.trim().to_string()
}

pub fn route(apps: &AppIndex, text: &str) -> Option<Result<Outcome, String>> {
    let t = clean(text);
    if t.is_empty() {
        return None;
    }
    if MULTI.is_match(&t) {
        return None;
    }
    let cap = |re: &Regex| re.captures(&t).map(|c| c[1].trim().to_string());

    if let Some(v) = cap(&VOL_SET) {
        return Some(actions::system_control("volume_set", v.parse().ok()));
    }
    for (re, action) in [
        (&*VOL_UP, "volume_up"),
        (&*VOL_DOWN, "volume_down"),
        (&*UNMUTE, "unmute"),
        (&*MUTE, "mute"),
        (&*PLAY_PAUSE, "play_pause"),
        (&*NEXT, "next_track"),
        (&*PREV, "previous_track"),
        (&*LOCK, "lock"),
    ] {
        if re.is_match(&t) {
            return Some(actions::system_control(action, None));
        }
    }

    if let Some(c) = SEARCH_ON.captures(&t) {
        return Some(actions::search_web(&c[1], &c[2]));
    }
    if let Some(q) = cap(&SEARCH) {
        return Some(actions::search_web(&q, "google"));
    }

    if let Some(target) = cap(&OPEN) {
        if looks_like_url(&target) {
            return Some(actions::open_url(&target));
        }
        if ON_SCREEN.is_match(&target) {
            return None;
        }
        if apps.best(&target, ROUTER_MIN_SCORE).is_some() {
            return Some(actions::open_app(apps, &target, ROUTER_MIN_SCORE));
        }
        if let Some(site) = actions::known_site(&target) {
            return Some(actions::open_url(site).map(|mut o| {
                o.say = format!("{target} isn't installed, so I opened {}", site.trim_start_matches("https://"));
                o
            }));
        }
        return None; // let the LLM figure out what "open the thing I use for notes" means
    }

    if let Some(target) = cap(&CLOSE) {
        return Some(actions::close_app(apps, &target));
    }

    if let Some(target) = cap(&FOCUS) {
        if looks_like_url(&target) {
            return Some(actions::open_url(&target));
        }
        if ON_SCREEN.is_match(&target) {
            return None;
        }
        if let Ok(o) = actions::focus_app(apps, &target) {
            return Some(Ok(o));
        }
        return None;
    }

    // "play despacito on youtube" / "youtube lofi beats" (after the plain play/pause check above)
    if let Some(q) = cap(&YOUTUBE) {
        if t.starts_with("youtube") || t.ends_with("on youtube") {
            return Some(actions::search_web(&q, "youtube"));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_filler() {
        assert_eq!(clean("Hey Agya, open Claude please."), "open claude");
        // how speech-to-text punctuates it
        assert_eq!(clean("Hey Agya. Close Google Chrome."), "close google chrome");
        assert_eq!(clean("Set the volume to 30%."), "set the volume to 30%");
        assert_eq!(clean("Hey AG. Open Notepad."), "open notepad");
        assert_eq!(clean("Hey, Aga, open notepad"), "open notepad");
        assert_eq!(clean("Hey Agya. Hey AG."), "");
        assert_eq!(clean("hey again open notepad"), "hey again open notepad"); // not the name
        assert_eq!(clean("Agya can you open spotify for me"), "open spotify");
        assert_eq!(clean("Could you lock my PC?"), "lock my pc");
    }

    #[test]
    fn patterns() {
        let c = |re: &Regex, s: &str| re.captures(s).map(|c| c[1].to_string());
        assert_eq!(c(&OPEN, "open the claude app"), Some("claude".into()));
        assert_eq!(c(&OPEN, "launch vs code"), Some("vs code".into()));
        assert_eq!(c(&VOL_SET, "set the volume to 30 percent"), Some("30".into()));
        assert_eq!(c(&VOL_SET, "volume 40"), Some("40".into()));
        assert!(LOCK.is_match("lock my pc"));
        assert!(PLAY_PAUSE.is_match("pause the music"));
        assert_eq!(c(&SEARCH_ON, "search for lofi beats on youtube"), Some("lofi beats".into()));
        assert!(looks_like_url("instagram.com"));
        assert!(!looks_like_url("visual studio code"));
    }

    #[test]
    fn unknown_goes_to_brain() {
        let apps = AppIndex::default();
        assert!(route(&apps, "what's the weather like").is_none());
        assert!(route(&apps, "open the app I use for notes").is_none());
        assert!(route(&apps, "open the chats of instagram").is_none());
        assert!(route(&apps, "open the first link").is_none());
        assert!(route(&apps, "go to browser, open salman khan's page in wikipedia, into its filmography").is_none());
        assert!(route(&apps, "open notepad and type hello").is_none());
        assert!(route(&apps, "search for cats then open the first result").is_none());
    }

    #[test]
    fn click_labels() {
        use crate::actions::label_matches;
        assert!(label_matches("Notifications", "Notifications"));
        assert!(label_matches("notifications", "Notifications (3 new)"));
        assert!(label_matches("", "anything"));
        assert!(label_matches("Filmography", "Filmography"));
        assert!(!label_matches("Notifications", "All"));
        assert!(!label_matches("Notifications", "GTA 6 - CHAPTER 4 CONTINUES! 4 hours, 19 minutes"));
        assert!(label_matches("Messages", "")); // unnamed: can't check
    }

    #[test]
    fn single_commands_stay_instant() {
        assert!(!MULTI.is_match("open notepad"));
        assert!(!MULTI.is_match("search for salt and pepper"));
        assert!(!ON_SCREEN.is_match("visual studio code"));
        assert!(!ON_SCREEN.is_match("spotify"));
    }
}
