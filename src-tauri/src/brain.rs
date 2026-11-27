//! Starts the Python brain as a child process and talks to it over stdin/stdout
//! (one JSON object per line — see brain/agya_brain/protocol.py).
//!
//! When the brain asks for a tool (`tool_call`), Rust runs it with `actions::run_tool`
//! and sends back a `tool_result`. Progress and answers are forwarded to the UI
//! as `agya-event` events.

use crate::actions;
use crate::apps::AppIndex;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter};

pub struct Brain {
    app: AppHandle,
    apps: Arc<AppIndex>,
    stdin: Mutex<Option<ChildStdin>>,
    child: Mutex<Option<Child>>,
    ready: AtomicBool,
    model: Mutex<String>,
    next_id: AtomicU64,
}

pub fn emit(app: &AppHandle, kind: &str, request_id: Option<&str>, text: &str) {
    let _ = app.emit("agya-event", json!({ "kind": kind, "request_id": request_id, "text": text }));
}

/// Where the Python project lives. Override with AGYA_BRAIN_DIR.
fn brain_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("AGYA_BRAIN_DIR") {
        return PathBuf::from(dir);
    }
    let dev = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("brain");
    if dev.exists() {
        return dev;
    }
    std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("brain"))).unwrap_or(dev)
}

/// The brain's own virtualenv Python if it exists (created by `uv sync`), else `python`.
fn python_exe(dir: &std::path::Path) -> PathBuf {
    if let Ok(p) = std::env::var("AGYA_PYTHON") {
        return PathBuf::from(p);
    }
    let venv = dir.join(".venv").join("Scripts").join("python.exe");
    if venv.exists() { venv } else { PathBuf::from("python") }
}

impl Brain {
    pub fn new(app: AppHandle, apps: Arc<AppIndex>) -> Arc<Self> {
        Arc::new(Self {
            app,
            apps,
            stdin: Mutex::new(None),
            child: Mutex::new(None),
            ready: AtomicBool::new(false),
            model: Mutex::new(String::new()),
            next_id: AtomicU64::new(1),
        })
    }

    pub fn status(&self) -> Value {
        json!({
            "running": self.child.lock().unwrap().is_some(),
            "ready": self.ready.load(Ordering::SeqCst),
            "model": self.model.lock().unwrap().clone(),
        })
    }

    pub fn start(self: &Arc<Self>) {
        if self.child.lock().unwrap().is_some() {
            return;
        }
        let dir = brain_dir();
        let python = python_exe(&dir);
        log!("starting brain: {} -m agya_brain (in {})", python.display(), dir.display());
        let spawned = crate::win::hidden_command(&python)
            .args(["-m", "agya_brain"])
            .current_dir(&dir)
            .env("PYTHONUNBUFFERED", "1")
            .env("PYTHONIOENCODING", "utf-8")
            // numpy's maths library otherwise reserves a buffer per CPU thread (~350 MB on 16 threads).
            .env("OPENBLAS_NUM_THREADS", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        let mut child = match spawned {
            Ok(c) => c,
            Err(e) => {
                let msg = format!("Couldn't start the Python brain ({e}). Run `uv sync` in the brain folder.");
                log!("{msg}");
                emit(&self.app, "status", None, &msg);
                return;
            }
        };
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        *self.stdin.lock().unwrap() = child.stdin.take();
        *self.child.lock().unwrap() = Some(child);

        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                eprintln!("{line}");
            }
        });

        let me = Arc::clone(self);
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                match serde_json::from_str::<Value>(&line) {
                    Ok(msg) => me.handle(msg),
                    Err(_) => log!("brain sent a non-JSON line: {line}"),
                }
            }
            // stdout closed → the brain exited.
            me.ready.store(false, Ordering::SeqCst);
            *me.stdin.lock().unwrap() = None;
            if let Some(mut c) = me.child.lock().unwrap().take() {
                let _ = c.wait();
            }
            log!("brain stopped");
            emit(&me.app, "status", None, "Brain stopped. It restarts on your next command.");
        });
    }

    pub fn stop(&self) {
        self.send(&json!({ "type": "shutdown" }));
        *self.stdin.lock().unwrap() = None; // closing stdin also makes it exit
        if let Some(mut c) = self.child.lock().unwrap().take() {
            std::thread::sleep(std::time::Duration::from_millis(300));
            let _ = c.kill();
            let _ = c.wait();
        }
        self.ready.store(false, Ordering::SeqCst);
    }

    fn send(&self, msg: &Value) -> bool {
        let mut guard = self.stdin.lock().unwrap();
        let Some(stdin) = guard.as_mut() else { return false };
        let ok = writeln!(stdin, "{msg}").and_then(|_| stdin.flush()).is_ok();
        if !ok {
            *guard = None;
        }
        ok
    }

    /// Send user text to the brain. Returns the request id used in later events.
    pub fn chat(self: &Arc<Self>, text: &str) -> Result<String, String> {
        if self.stdin.lock().unwrap().is_none() {
            self.start();
        }
        let id = format!("r{}", self.next_id.fetch_add(1, Ordering::SeqCst));
        if self.send(&json!({ "type": "chat", "request_id": id, "text": text })) {
            Ok(id)
        } else {
            Err("The Python brain isn't running.".into())
        }
    }

    pub fn cancel(&self, request_id: &str) {
        self.send(&json!({ "type": "cancel", "request_id": request_id }));
    }

    /// Voice messages: "listen_start", "listen_stop", "listen_cancel", "stop_speaking".
    pub fn voice(self: &Arc<Self>, kind: &str) {
        if self.stdin.lock().unwrap().is_none() {
            self.start();
        }
        if !self.send(&json!({ "type": kind })) {
            emit(&self.app, "voice_error", None, "The Python brain isn't running.");
        }
    }

    pub fn speak(&self, text: &str) {
        self.send(&json!({ "type": "speak", "text": text }));
    }

    fn handle(self: &Arc<Self>, msg: Value) {
        let kind = msg["type"].as_str().unwrap_or("");
        let rid = msg["request_id"].as_str();
        match kind {
            "ready" => {
                self.ready.store(true, Ordering::SeqCst);
                let model = format!("{} / {}", msg["provider"].as_str().unwrap_or("?"), msg["model"].as_str().unwrap_or("?"));
                log!("brain ready: {model}");
                *self.model.lock().unwrap() = model.clone();
                emit(&self.app, "status", None, &format!("Brain ready · {model}"));
            }
            "tool_call" => {
                // Run tools off the reader thread so the brain can keep talking to us.
                let me = Arc::clone(self);
                std::thread::spawn(move || {
                    let name = msg["name"].as_str().unwrap_or("");
                    let call_id = msg["call_id"].clone();
                    let reply = match actions::run_tool(&me.apps, name, &msg["args"]) {
                        Ok(result) => json!({ "type": "tool_result", "call_id": call_id, "ok": true, "result": result }),
                        Err(error) => json!({ "type": "tool_result", "call_id": call_id, "ok": false, "error": error }),
                    };
                    log!("tool {name}: {}", reply["ok"]);
                    me.send(&reply);
                });
            }
            "progress" | "final" | "error" | "voice_error" => {
                let text = msg["text"].as_str().or(msg["message"].as_str()).unwrap_or("");
                emit(&self.app, kind, rid, text);
            }
            "listening" => {
                let _ = self.app.emit("agya-voice", "listening");
            }
            "level" => {
                let _ = self.app.emit("agya-level", msg["value"].as_f64().unwrap_or(0.0));
            }
            "transcript" => {
                let text = msg["text"].as_str().unwrap_or("");
                log!(
                    "heard {:?} ({}s audio, {} ms, {})",
                    text,
                    msg["audio_s"],
                    msg["ms"],
                    msg["reason"].as_str().unwrap_or("")
                );
                let _ = self.app.emit(
                    "agya-transcript",
                    json!({ "text": text, "reason": msg["reason"], "ms": msg["ms"] }),
                );
            }
            "pong" => {}
            other => log!("brain sent unknown message type '{other}'"),
        }
    }
}
