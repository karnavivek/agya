//! Phase 3: see and operate app windows through Windows UI Automation (the
//! accessibility tree) — as compact text, no screenshots, works with any LLM.
//!
//!   read_window  → "[1] Button "Save"  [2] Edit "Search" value="" …"
//!   click 2 / type into 2 / …   ← the LLM refers to elements by these numbers
//!
//! UI Automation objects must stay on the thread that created them, so all work
//! runs on one dedicated worker thread; callers send it closures via `with`.

use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};

use windows::core::BSTR;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::*;

/// At most this many elements are listed (keeps the LLM prompt small).
const MAX_ELEMENTS: usize = 100;
const MAX_TEXTS: usize = 25;
/// With a search word, at most this many matches are listed.
const MAX_FOUND: usize = 40;

pub struct Item {
    el: IUIAutomationElement,
    pub kind: &'static str,
    pub name: String,
    pub automation_id: String,
    pub is_password: bool,
    rect: RECT,
}

/// What the safety gate needs to know about an element before acting on it.
#[derive(Clone, Debug)]
pub struct ItemInfo {
    pub kind: &'static str,
    pub name: String,
    pub automation_id: String,
    pub is_password: bool,
}

pub struct Session {
    auto: IUIAutomation,
    items: Vec<Item>,
    pub hwnd: isize,
}

type Job = Box<dyn FnOnce(Option<&mut Session>) + Send>;

fn worker() -> &'static Mutex<mpsc::Sender<Job>> {
    static TX: OnceLock<Mutex<mpsc::Sender<Job>>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("uia".into())
            .spawn(move || {
                let mut session = unsafe {
                    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                    CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
                        .map(|auto| Session { auto, items: Vec::new(), hwnd: 0 })
                };
                if let Err(e) = &session {
                    log!("UI Automation unavailable: {e}");
                }
                for job in rx {
                    job(session.as_mut().ok());
                }
            })
            .expect("spawn uia thread");
        Mutex::new(tx)
    })
}

/// Run `f` on the UI Automation thread and wait for its result.
pub fn with<R: Send + 'static>(f: impl FnOnce(&mut Session) -> Result<R, String> + Send + 'static) -> Result<R, String> {
    let (tx, rx) = mpsc::channel();
    let job: Job = Box::new(move |s| {
        let _ = tx.send(match s {
            Some(s) => f(s),
            None => Err("Windows UI Automation isn't available".into()),
        });
    });
    worker().lock().unwrap().send(job).map_err(|e| e.to_string())?;
    rx.recv_timeout(std::time::Duration::from_secs(20)).map_err(|_| "the window didn't respond in time".to_string())?
}

fn kind_of(id: UIA_CONTROLTYPE_ID) -> &'static str {
    match id.0 {
        50000 => "Button",
        50002 => "CheckBox",
        50003 => "ComboBox",
        50004 => "Edit",
        50005 => "Link",
        50007 => "ListItem",
        50008 => "List",
        50009 => "Menu",
        50011 => "MenuItem",
        50013 => "RadioButton",
        50015 => "Slider",
        50016 => "Spinner",
        50018 => "Tab",
        50019 => "TabItem",
        50020 => "Text",
        50024 => "TreeItem",
        50029 => "DataItem",
        50030 => "Document",
        50031 => "SplitButton",
        50035 => "HeaderItem",
        _ => "",
    }
}

fn is_interactive(kind: &str) -> bool {
    !matches!(kind, "" | "Text" | "List" | "Menu" | "Tab")
}

fn clip(s: &str, n: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() > n {
        format!("{}…", s.chars().take(n).collect::<String>())
    } else {
        s
    }
}

impl Session {
    /// List the useful elements of a window as numbered lines.
    /// With `find`, list only the elements whose name or value contains it (any case):
    /// how the model finds "Messages" or "Filmography" on a busy web page.
    pub fn snapshot(&mut self, hwnd: isize, title: &str, app: &str, find: Option<&str>) -> Result<String, String> {
        let find = find.map(|f| f.trim().to_lowercase()).filter(|f| !f.is_empty());
        let e = |e: windows::core::Error| e.to_string();
        unsafe {
            let root = self.auto.ElementFromHandle(HWND(hwnd as *mut _)).map_err(e)?;
            let cache = self.auto.CreateCacheRequest().map_err(e)?;
            for p in [
                UIA_NamePropertyId,
                UIA_ControlTypePropertyId,
                UIA_AutomationIdPropertyId,
                UIA_IsEnabledPropertyId,
                UIA_IsPasswordPropertyId,
                UIA_BoundingRectanglePropertyId,
                UIA_HasKeyboardFocusPropertyId,
                UIA_ValueValuePropertyId,
                UIA_ToggleToggleStatePropertyId,
            ] {
                cache.AddProperty(p).map_err(e)?;
            }
            let on_screen = self
                .auto
                .CreatePropertyCondition(UIA_IsOffscreenPropertyId, &VARIANT::from(false))
                .map_err(e)?;
            let cond = self.auto.CreateAndCondition(&self.auto.ControlViewCondition().map_err(e)?, &on_screen).map_err(e)?;
            let found = root.FindAllBuildCache(TreeScope_Descendants, &cond, &cache).map_err(e)?;

            self.items.clear();
            self.hwnd = hwnd;
            let mut lines = vec![format!("Window \"{}\" ({app})", clip(title, 80))];
            if let Some(f) = &find {
                lines.push(format!("Only showing elements that contain \"{f}\":"));
            }
            let limit = if find.is_some() { MAX_FOUND } else { MAX_ELEMENTS };
            let mut texts = 0;
            let total = found.Length().map_err(e)?;
            for i in 0..total {
                if self.items.len() >= limit {
                    lines.push(format!("… more elements not shown (limit {limit}). Use find to search for a word."));
                    break;
                }
                let Ok(el) = found.GetElement(i) else { continue };
                let kind = kind_of(el.CachedControlType().unwrap_or_default());
                let name = el.CachedName().map(|b| b.to_string()).unwrap_or_default();
                let interactive = is_interactive(kind);
                if let Some(f) = &find {
                    let value = el
                        .GetCachedPropertyValue(UIA_ValueValuePropertyId)
                        .ok()
                        .and_then(|v| BSTR::try_from(&v).ok())
                        .map(|b| b.to_string())
                        .unwrap_or_default();
                    if kind.is_empty() || !(name.to_lowercase().contains(f.as_str()) || value.to_lowercase().contains(f.as_str())) {
                        continue;
                    }
                } else if kind.is_empty() || (!interactive && (name.trim().is_empty() || texts >= MAX_TEXTS)) {
                    continue;
                }
                if kind == "Text" {
                    texts += 1;
                }
                // Unnamed buttons etc. are useless to the model, except text inputs.
                if interactive && name.trim().is_empty() && !matches!(kind, "Edit" | "Document" | "ComboBox") {
                    continue;
                }
                let automation_id = el.CachedAutomationId().map(|b| b.to_string()).unwrap_or_default();
                let is_password = el.CachedIsPassword().map(|b| b.as_bool()).unwrap_or(false);
                let enabled = el.CachedIsEnabled().map(|b| b.as_bool()).unwrap_or(true);
                let focused = el.CachedHasKeyboardFocus().map(|b| b.as_bool()).unwrap_or(false);
                let rect = el.CachedBoundingRectangle().unwrap_or_default();

                let mut line = format!("[{}] {kind} \"{}\"", self.items.len() + 1, clip(&name, 70));
                if matches!(kind, "Edit" | "ComboBox") && !is_password {
                    if let Ok(v) = el.GetCachedPropertyValue(UIA_ValueValuePropertyId) {
                        if let Ok(v) = BSTR::try_from(&v) {
                            line.push_str(&format!(" value=\"{}\"", clip(&v.to_string(), 80)));
                        }
                    }
                }
                if kind == "CheckBox" {
                    if let Ok(v) = el.GetCachedPropertyValue(UIA_ToggleToggleStatePropertyId) {
                        if let Ok(state) = i32::try_from(&v) {
                            line.push_str(if state == 1 { " [checked]" } else { " [unchecked]" });
                        }
                    }
                }
                if is_password {
                    line.push_str(" (password field)");
                }
                if !enabled {
                    line.push_str(" (disabled)");
                }
                if focused {
                    line.push_str(" (focused)");
                }
                lines.push(line);
                self.items.push(Item { el, kind, name, automation_id, is_password, rect });
            }
            if self.items.is_empty() {
                lines.push(match &find {
                    Some(f) => format!("(nothing on screen contains \"{f}\" — try another word, or read_window without find)"),
                    None => "(no readable controls — this app may not support UI Automation)".into(),
                });
            }
            Ok(lines.join("\n"))
        }
    }

    /// Where each listed element is on screen (for numbering a screenshot).
    pub fn marks(&self) -> Vec<(usize, RECT)> {
        self.items.iter().enumerate().map(|(i, it)| (i + 1, it.rect)).collect()
    }

    /// The address shown in a browser window's address bar (Chrome, Edge, Brave, Firefox…).
    pub fn browser_url(&self, hwnd: isize) -> Option<String> {
        unsafe {
            let root = self.auto.ElementFromHandle(HWND(hwnd as *mut _)).ok()?;
            let mut any: Option<IUIAutomationCondition> = None;
            for (prop, val) in [
                (UIA_NamePropertyId, "Address and search bar"), // Chromium browsers (English)
                (UIA_AutomationIdPropertyId, "urlbar-input"),   // Firefox
                (UIA_NamePropertyId, "Search or enter address"),
            ] {
                let c = self.auto.CreatePropertyCondition(prop, &VARIANT::from(BSTR::from(val))).ok()?;
                any = Some(match any {
                    Some(a) => self.auto.CreateOrCondition(&a, &c).ok()?,
                    None => c,
                });
            }
            let el = root.FindFirst(TreeScope_Descendants, &any?).ok()?;
            let v = el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId).ok()?.CurrentValue().ok()?;
            Some(v.to_string()).filter(|v| !v.trim().is_empty())
        }
    }

    fn item(&self, id: usize) -> Result<&Item, String> {
        id.checked_sub(1)
            .and_then(|i| self.items.get(i))
            .ok_or_else(|| format!("element {id} doesn't exist — call read_window again to get fresh numbers"))
    }

    pub fn info(&self, id: usize) -> Result<ItemInfo, String> {
        let it = self.item(id)?;
        Ok(ItemInfo { kind: it.kind, name: it.name.clone(), automation_id: it.automation_id.clone(), is_password: it.is_password })
    }

    /// Activate an element the way a user would: press a button, tick a box, pick an item.
    pub fn click(&self, id: usize) -> Result<String, String> {
        let it = self.item(id)?;
        let label = format!("{} \"{}\"", it.kind, clip(&it.name, 50));
        unsafe {
            if let Ok(p) = it.el.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) {
                if p.Invoke().is_ok() {
                    return Ok(format!("pressed {label}"));
                }
            }
            if let Ok(p) = it.el.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId) {
                if p.Toggle().is_ok() {
                    return Ok(format!("toggled {label}"));
                }
            }
            if let Ok(p) = it.el.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId) {
                if p.Select().is_ok() {
                    return Ok(format!("selected {label}"));
                }
            }
            if let Ok(p) = it.el.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId) {
                if p.Expand().is_ok() {
                    return Ok(format!("expanded {label}"));
                }
            }
        }
        // Last resort: a real mouse click in the middle of the element.
        let r = it.rect;
        if r.right <= r.left || r.bottom <= r.top {
            return Err(format!("{label} can't be clicked (it has no position on screen)"));
        }
        crate::win::click_at((r.left + r.right) / 2, (r.top + r.bottom) / 2);
        Ok(format!("clicked {label}"))
    }

    /// Put the keyboard focus on an element (before typing into it).
    pub fn focus(&self, id: usize) -> Result<(), String> {
        let it = self.item(id)?;
        unsafe {
            if it.el.SetFocus().is_err() {
                let r = it.rect;
                if r.right > r.left {
                    crate::win::click_at((r.left + r.right) / 2, (r.top + r.bottom) / 2);
                }
            }
        }
        Ok(())
    }

    /// What currently has keyboard focus: (kind, is_password, its text so far).
    pub fn focused(&self) -> Option<(&'static str, bool, String)> {
        unsafe {
            let el = self.auto.GetFocusedElement().ok()?;
            let kind = kind_of(el.CurrentControlType().unwrap_or_default());
            let is_password = el.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false);
            let text = if is_password {
                String::new()
            } else {
                el.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                    .and_then(|p| p.DocumentRange())
                    .and_then(|r| r.GetText(4000))
                    .map(|b| b.to_string())
                    .or_else(|_| {
                        el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                            .and_then(|p| p.CurrentValue())
                            .map(|b| b.to_string())
                    })
                    .unwrap_or_default()
            };
            Some((kind, is_password, text))
        }
    }

    #[cfg(test)]
    fn doc_text_debug(&self, id: usize) -> String {
        let it = &self.items[id - 1];
        unsafe {
            match it.el.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId) {
                Err(e) => format!("no TextPattern: {e}"),
                Ok(p) => match p.DocumentRange().and_then(|r| r.GetText(40)) {
                    Err(e) => format!("GetText failed: {e}"),
                    Ok(t) => format!("text={:?}", t.to_string()),
                },
            }
        }
    }


}

#[cfg(test)]
mod tests {
    /// Types into a NEW tab of an "Untitled" Notepad window (never the user's documents).
    /// Run with: cargo test --lib typing_probe -- --ignored --nocapture
    #[test]
    #[ignore]
    fn typing_probe() {
        let w = crate::win::list_windows()
            .into_iter()
            .find(|w| w.exe_stem().eq_ignore_ascii_case("notepad") && w.title.starts_with("Untitled"))
            .expect("open an empty Notepad window first");
        crate::win::focus_window(&w);
        std::thread::sleep(std::time::Duration::from_millis(300));
        crate::win::press_combo("ctrl+n").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(600));
        crate::win::type_text("Typing probe: milk, eggs, bread 123\nsecond line ok");
        println!("typed into {}", w.title);
    }

    /// Prints what the LLM sees for every open Notepad / Calculator window.
    /// Run with: cargo test --lib real_windows -- --ignored --nocapture
    #[test]
    #[ignore]
    fn real_windows() {
        for w in crate::win::list_windows() {
            let stem = w.exe_stem().to_lowercase();
            if !(stem == "notepad" || w.title.contains("Calculator")) {
                continue;
            }
            let (h, t, s) = (w.hwnd, w.title.clone(), stem.clone());
            let t0 = std::time::Instant::now();
            let text = super::with(move |sess| sess.snapshot(h, &t, &s, None)).unwrap();
            println!("---- {} ({:?})", w.title, t0.elapsed());
            let probe = super::with(|sess| {
                let docs: Vec<usize> =
                    (1..=sess.items.len()).filter(|&i| sess.items[i - 1].kind == "Document").collect();
                Ok(docs.into_iter().map(|i| (i, sess.doc_text_debug(i))).collect::<Vec<_>>())
            })
            .unwrap();
            println!("documents: {probe:?}\n{}\n", text.lines().take(3).collect::<Vec<_>>().join("\n"));
        }
    }
}
