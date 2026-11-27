//! Asking the user Yes/No before a risky action. The tool call waits here until the
//! user answers in the bar (click, Enter/Esc, or by voice) — or 90 s pass (= No).

use serde_json::json;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Mutex, OnceLock};
use std::time::Duration;
use tauri::{AppHandle, Emitter};

const TIMEOUT: Duration = Duration::from_secs(90);

fn pending() -> &'static Mutex<HashMap<u64, mpsc::Sender<bool>>> {
    static P: OnceLock<Mutex<HashMap<u64, mpsc::Sender<bool>>>> = OnceLock::new();
    P.get_or_init(Default::default)
}

static NEXT: AtomicU64 = AtomicU64::new(1);

/// Show `question` to the user and block until they answer. Returns true only for an explicit Yes.
pub fn ask(app: &AppHandle, question: &str) -> bool {
    let id = NEXT.fetch_add(1, Ordering::SeqCst);
    let (tx, rx) = mpsc::channel();
    pending().lock().unwrap().insert(id, tx);
    log!("asking user (#{id}): {question}");
    crate::show_bar(app);
    let _ = app.emit("agya-confirm", json!({ "id": id, "question": question }));
    let yes = rx.recv_timeout(TIMEOUT).unwrap_or(false);
    pending().lock().unwrap().remove(&id);
    let _ = app.emit("agya-confirm-done", id);
    log!("user answered #{id}: {}", if yes { "yes" } else { "no" });
    yes
}

pub fn answer(id: u64, yes: bool) {
    if let Some(tx) = pending().lock().unwrap().remove(&id) {
        let _ = tx.send(yes);
    }
}
