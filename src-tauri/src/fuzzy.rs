//! Fuzzy matching of what the user said ("vs code") to app names ("Visual Studio Code").
//!
//! Scores are 0.0..=1.0. Rough meaning:
//!   1.00 exact · 0.92 name starts with query · 0.88 every word matches a word start
//!   0.86 initials ("vsc") · 0.80 contained · below that: spelling similarity.

/// Lowercase, turn punctuation into spaces, collapse whitespace.
pub fn normalize(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Words that mark a Start Menu entry as "not the app itself".
const JUNK: &[&str] = &[
    "uninstall", "readme", "read me", "help", "documentation", "release notes", "website", "manual",
    "license", "changelog", "what s new", "support",
];

/// Spoken nicknames → the name Windows uses.
const ALIASES: &[(&str, &str)] = &[
    ("vs code", "visual studio code"),
    ("vscode", "visual studio code"),
    ("code", "visual studio code"),
    ("explorer", "file explorer"),
    ("files", "file explorer"),
    ("my files", "file explorer"),
    ("cmd", "command prompt"),
    ("terminal", "terminal"),
    ("powershell", "windows powershell"),
    ("calc", "calculator"),
    ("control panel", "control panel"),
    ("task manager", "task manager"),
    ("store", "microsoft store"),
    ("edge", "microsoft edge"),
    ("teams", "microsoft teams"),
    ("word", "word"),
    ("excel", "excel"),
    ("powerpoint", "powerpoint"),
    ("paint", "paint"),
    ("notes", "sticky notes"),
];

fn raw_score(q: &str, c: &str) -> f64 {
    if q.is_empty() || c.is_empty() {
        return 0.0;
    }
    if q == c {
        return 1.0;
    }
    let qc = q.replace(' ', "");
    let cc = c.replace(' ', "");
    if qc == cc {
        return 0.98;
    }
    let qw: Vec<&str> = q.split(' ').collect();
    let cw: Vec<&str> = c.split(' ').collect();
    // Prefer short names when several match ("Claude" over "Claude Code").
    let extra_words = cw.len().saturating_sub(qw.len()) as f64 * 0.01;

    if c.starts_with(q) {
        return 0.92 - extra_words;
    }
    if qw.iter().all(|w| cw.iter().any(|cword| cword.starts_with(w))) {
        return 0.88 - extra_words;
    }
    let initials: String = cw.iter().filter_map(|w| w.chars().next()).collect();
    if qc.len() >= 2 && qc == initials {
        return 0.86;
    }
    if qc.len() >= 3 && cc.contains(&qc) {
        return 0.80 - extra_words;
    }
    strsim::jaro_winkler(q, c) * 0.85
}

/// Score a normalized query against a normalized candidate name.
pub fn score(query: &str, candidate: &str) -> f64 {
    let mut best = raw_score(query, candidate);
    for (alias, real) in ALIASES {
        if query == *alias {
            best = best.max(raw_score(real, candidate));
        }
    }
    if JUNK.iter().any(|j| candidate.contains(j)) {
        best -= 0.3;
    }
    best.clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(q: &str, c: &str) -> f64 {
        score(&normalize(q), &normalize(c))
    }

    #[test]
    fn ranks_sensibly() {
        assert_eq!(s("Claude", "Claude"), 1.0);
        assert!(s("claude", "Claude") > s("claude", "Claude Code"));
        assert!(s("chrome", "Google Chrome") >= 0.85);
        assert!(s("vs code", "Visual Studio Code") >= 0.85);
        assert!(s("spotify", "Uninstall Spotify") < s("spotify", "Spotify"));
        assert!(s("notepad", "Notepad++") > 0.8);
        assert!(s("zoom", "Microsoft Edge") < 0.6);
    }
}
