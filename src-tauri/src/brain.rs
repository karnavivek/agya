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
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};

pub struct Brain {
    app: AppHandle,
    apps: Arc<AppIndex>,
    stdin: Mutex<Option<ChildStdin>>,
    child: Mutex<Option<Child>>,
    ready: AtomicBool,
    model: Mutex<String>,
    model_error: Mutex<String>,
    wake_word: AtomicBool,
    /// Set while we stop the brain on purpose (so it isn't auto-restarted).
    stopping: AtomicBool,
    /// Bumped on every start, so an old process's exit can't clobber a newer one.
    generation: AtomicU64,
    next_id: AtomicU64,
    /// Requests the LLM is still working on (the bar shrinks to a bubble while any run).
    active: Mutex<HashSet<String>>,
    /// Settings-panel probes waiting for an answer.
    probes: Mutex<HashMap<String, mpsc::Sender<Value>>>,
}

pub fn emit(app: &AppHandle, kind: &str, request_id: Option<&str>, text: &str) {
    let _ = app.emit("agya-event", json!({ "kind": kind, "request_id": request_id, "text": text }));
}

/// How to start the brain: (program, arguments, working folder).
///
/// - Installed app: the packaged `agya-brain.exe` that ships inside the installer
///   (built by brain/packaging/build_brain.py), so users don't need Python.
/// - Development: `python -m agya_brain` from brain/.venv.
/// AGYA_PYTHON / AGYA_BRAIN_DIR force the Python way.
fn brain_command(app: &AppHandle) -> (PathBuf, Vec<&'static str>, PathBuf) {
    let forced = std::env::var("AGYA_PYTHON").is_ok() || std::env::var("AGYA_BRAIN_DIR").is_ok();
    if !forced && !cfg!(debug_assertions) {
        if let Ok(res) = app.path().resource_dir() {
            let dir = res.join("agya-brain");
            let exe = dir.join("agya-brain.exe");
            if exe.exists() {
                return (exe, vec![], dir);
            }
        }
    }
    let dir = brain_dir();
    (python_exe(&dir), vec!["-m", "agya_brain"], dir)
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
            model_error: Mutex::new(String::new()),
            wake_word: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            next_id: AtomicU64::new(1),
            active: Mutex::new(HashSet::new()),
            probes: Mutex::new(HashMap::new()),
        })
    }

    pub fn status(&self) -> Value {
        json!({
            "running": self.child.lock().unwrap().is_some(),
            "ready": self.ready.load(Ordering::SeqCst),
            "model": self.model.lock().unwrap().clone(),
            "model_error": self.model_error.lock().unwrap().clone(),
            "wake_word": self.wake_word.load(Ordering::SeqCst),
            "busy": self.busy(),
        })
    }

    /// Is the LLM working on something right now?
    pub fn busy(&self) -> bool {
        !self.active.lock().unwrap().is_empty()
    }

    /// The brain went away: end every open task (so the UI's progress ring can't spin
    /// forever) and reset any listening state.
    fn fail_active(&self, reason: &str) {
        let ids: Vec<String> = self.active.lock().unwrap().drain().collect();
        for id in &ids {
            emit(&self.app, "error", Some(id), reason);
        }
        let _ = self.app.emit("agya-voice", "idle");
        if !ids.is_empty() {
            log!("ended {} open task(s): {reason}", ids.len());
        }
    }

    pub fn start(self: &Arc<Self>) {
        if self.child.lock().unwrap().is_some() {
            return;
        }
        self.stopping.store(false, Ordering::SeqCst);
        let my_gen = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let (program, args, dir) = brain_command(&self.app);
        log!("starting brain: {} {} (in {})", program.display(), args.join(" "), dir.display());
        let spawned = crate::win::hidden_command(&program)
            .args(&args)
            .current_dir(&dir)
            .env("PYTHONUNBUFFERED", "1")
            .env("PYTHONIOENCODING", "utf-8")
            // numpy's maths library otherwise reserves a buffer per CPU thread (~350 MB on 16 threads).
            .env("OPENBLAS_NUM_THREADS", "1")
            // The chosen cloud model's key, from Windows Credential Manager (never on disk).
            .env("AGYA_API_KEY", crate::settings::active_key().unwrap_or_default())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        let mut child = match spawned {
            Ok(c) => c,
            Err(e) => {
                let msg = if cfg!(debug_assertions) { format!("Couldn't start the Python brain ({e}). Run `uv sync` in the brain folder.") } else { format!("Couldn't start Agya's AI process ({e}). Reinstalling Agya should fix this.") };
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
            if me.generation.load(Ordering::SeqCst) != my_gen {
                return; // a newer brain is already running
            }
            me.ready.store(false, Ordering::SeqCst);
            me.fail_active("Agya's AI process stopped unexpectedly. Please try again.");
            *me.stdin.lock().unwrap() = None;
            if let Some(mut c) = me.child.lock().unwrap().take() {
                let _ = c.wait();
            }
            if me.stopping.load(Ordering::SeqCst) {
                log!("brain stopped");
                return;
            }
            // It crashed: start it again (the wake word must keep listening).
            log!("brain exited unexpectedly; restarting in 2 s");
            emit(&me.app, "status", None, "Brain restarting…");
            std::thread::sleep(Duration::from_secs(2));
            me.start();
        });
    }

    pub fn stop(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        self.fail_active("Stopped because Agya restarted its AI (for example after changing the model).");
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
    pub fn chat(self: &Arc<Self>, text: &str, screen: &str) -> Result<String, String> {
        if self.stdin.lock().unwrap().is_none() {
            self.start();
        }
        let id = format!("r{}", self.next_id.fetch_add(1, Ordering::SeqCst));
        self.active.lock().unwrap().insert(id.clone());
        if self.send(&json!({ "type": "chat", "request_id": id, "text": text, "screen": screen })) {
            Ok(id)
        } else {
            self.active.lock().unwrap().remove(&id);
            Err("The Python brain isn't running.".into())
        }
    }

    /// Settings panel: list models / test a connection. Blocks until the brain answers.
    pub fn probe(self: &Arc<Self>, mut req: Value) -> Result<Value, String> {
        if self.stdin.lock().unwrap().is_none() {
            self.start();
        }
        let id = format!("p{}", self.next_id.fetch_add(1, Ordering::SeqCst));
        req["type"] = json!("probe");
        req["probe_id"] = json!(id);
        let (tx, rx) = mpsc::channel();
        self.probes.lock().unwrap().insert(id.clone(), tx);
        if !self.send(&req) {
            self.probes.lock().unwrap().remove(&id);
            return Err("The Python brain isn't running.".into());
        }
        let result = rx.recv_timeout(Duration::from_secs(45));
        self.probes.lock().unwrap().remove(&id);
        result.map_err(|_| "No answer from the model in 45 s.".to_string())
    }

    pub fn cancel(&self, request_id: &str) {
        self.send(&json!({ "type": "cancel", "request_id": request_id }));
    }

    /// Voice messages: "listen_start", "listen_stop", "listen_cancel", "stop_speaking".
    /// Send a message to the brain if it's running (never starts it).
    pub fn send_json(&self, msg: &Value) {
        if self.stdin.lock().unwrap().is_some() {
            self.send(msg);
        }
    }

    /// Tell the wake-word listener whether the PC's speakers are playing something
    /// (a video's voices can sound like "Hey Agya"). Never starts the brain.
    pub fn speakers_playing(&self, playing: bool) {
        if self.stdin.lock().unwrap().is_some() {
            self.send(&json!({ "type": "audio_out", "playing": playing }));
        }
    }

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
                *self.model_error.lock().unwrap() = msg["error"].as_str().unwrap_or("").to_string();
                self.wake_word.store(msg["wake_word"].as_bool().unwrap_or(false), Ordering::SeqCst);
                emit(&self.app, "status", None, &format!("Brain ready · {model}"));
            }
            "tool_call" => {
                // Run tools off the reader thread so the brain can keep talking to us.
                let me = Arc::clone(self);
                std::thread::spawn(move || {
                    let name = msg["name"].as_str().unwrap_or("");
                    let call_id = msg["call_id"].clone();
                    let reply = match actions::run_tool(&me.app, &me.apps, name, &msg["args"]) {
                        Ok(result) => json!({ "type": "tool_result", "call_id": call_id, "ok": true, "result": result }),
                        Err(error) => json!({ "type": "tool_result", "call_id": call_id, "ok": false, "error": error }),
                    };
                    log!("tool {name}: {}", reply["ok"]);
                    me.send(&reply);
                });
            }
            "progress" | "final" | "error" | "voice_error" => {
                let text = msg["text"].as_str().or(msg["message"].as_str()).unwrap_or("");
                if kind != "progress" {
                    log!("{kind} ({}): {text}", rid.unwrap_or("-"));
                }
                if matches!(kind, "final" | "error") {
                    if let Some(rid) = rid {
                        self.active.lock().unwrap().remove(rid);
                    }
                }
                emit(&self.app, kind, rid, text);
            }
            "listening" => {
                let _ = self.app.emit("agya-voice", "listening");
            }
            "wake_detected" => {
                // "Hey Agya": show the bubble without stealing focus from the user's app.
                log!("wake word heard");
                crate::show_bubble(&self.app);
                let _ = self.app.emit("agya-wake", ());
            }
            "probe_result" => {
                let id = msg["probe_id"].as_str().unwrap_or("").to_string();
                if let Some(tx) = self.probes.lock().unwrap().remove(&id) {
                    let _ = tx.send(msg);
                }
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
                    json!({ "text": text, "reason": msg["reason"], "ms": msg["ms"], "source": msg["source"] }),
                );
            }
            "pong" => {}
            other => log!("brain sent unknown message type '{other}'"),
        }
    }
}
