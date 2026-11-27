# Agya — Plan (Windows first)

> Status: **Phases 0–2 built (27 Nov 2026): typed commands + push-to-talk voice.** Renamed Jarvis → **Agya** with the new logo. Results in 0.1 and 0.2. Real-voice push-to-talk confirmed working. Next: Phase 3 (desktop agent).
> Scope: Windows 10/11 first. Mac and phone come after Windows works (notes at the end).
> Research date: 27 Nov 2026.

---

## 0. Decisions (27 Nov 2026)

| Topic | Decision |
|---|---|
| Stack | **Tauri 2 + Rust** for everything latency-critical, **Python** for the "brain" (LLM, agent loop, speech, research). |
| UI | **Svelte 5 + TypeScript** |
| LLM | **Local-first with Ollama** (default model: `qwen3.5:4b`, already installed). Cloud providers optional via an OpenAI-compatible adapter. |
| Speech-to-text | **Local-first** (faster-whisper, runs on the PC). |
| Voice start | **Push-to-talk first**, "Hey Agya" wake word in a later phase. |
| Hotkey | **Ctrl+Alt+J** (plain Ctrl+J would break Downloads in Chrome/Edge and the VS Code panel). Configurable. |
| License | **Open source (MIT).** |

### How Rust and Python split the work

```
 Ctrl+Alt+J ─► Rust (Tauri)                          Python brain (child process)
              ├─ tray, hotkey, command bar UI         ├─ LLM providers (Ollama first)
              ├─ app index + fuzzy match              ├─ agent loop + tool calling
              ├─ Tier 0 router  ──► done in <1 s      ├─ (Phase 2) speech-to-text
              ├─ OS actions: launch/close/focus,      ├─ (Phase 3) UI Automation reader
              │  URLs, volume, media, lock            └─ (Phase 4) web research
              └─ safety gate
                 ▲                                       │
                 └──── JSON lines over stdin/stdout ─────┘
                       (brain asks Rust to run OS tools)
```

- Rust answers simple commands itself, so "open Claude" never waits for Python or an LLM.
- Anything else goes to Python. When the LLM wants to act (e.g. `open_app`), Python sends a tool request back to Rust, which runs it. All OS actions — and the safety checks — live in one place.
- No network port: Rust and Python talk over stdin/stdout only.

### 0.1 Phase 0 + 1 results (measured on this PC: Ryzen 7 7445HS, RTX 3050 4 GB, 16 GB RAM)

| Check | Result |
|---|---|
| App index | 180 apps (123 Start Menu shortcuts + Store apps); fuzzy match ~1 ms |
| "open calculator" (typed, no LLM) | ✅ 231 ms |
| "close calculator" | ✅ 3–4 ms |
| LLM commands via local `qwen3.5:4b` | ✅ correct tool picked every time; **2–9 s** per command (first one ~25 s while the model loads) |
| Memory (idle, debug build) | Rust 8 MB · Python 22–30 MB · WebView2 ~112 MB → **~141 MB** (was ~210 MB before turning off WebView GPU rendering) |
| Tests | Python 7/7 · Rust 4/4 (+1 real-index test) |

**Known gaps / next improvements**
- LLM speed: `qwen3.5:4b` (3.8 GB with its vision part) only partly fits in the 4 GB GPU (66% runs on CPU). A smaller tool-capable model that fits fully in VRAM should cut this to ~1–2 s.
- Memory target (<80 MB) not met yet: WebView2 is the bulk. Options for Phase 6: destroy the webview while hidden and recreate on hotkey, or a native bar.
- `open` of an already-running Store app relaunches it (Windows brings it to front, so it works, but it's not via our focus path).

### 0.2 Phase 2 results — push-to-talk voice (27 Nov 2026)

How it works: **tap** Ctrl+Alt+J → bar opens for typing. **Hold** it (>250 ms) → mic opens and the bar turns coral; **release** → local speech-to-text → the text goes through the same instant router / LLM as typed commands → the answer is spoken with a built-in Windows voice. A mic button in the bar does the same with clicks. Esc cancels listening.

| Check | Result |
|---|---|
| Speech-to-text model | faster-whisper `base.en`, int8, CPU, local (one-time ~145 MB download to `%APPDATA%\Agya\models`) |
| Accuracy on clean audio (self-test, `brain/scripts/stt_selftest.py`) | "Open calculator", "Hey Agya. Close Google Chrome", "Set the volume to 30%" exact; "lo-fi" → "low 5" and "app I" → "F1" with Windows' robotic test voice |
| Speed | **~0.5 s** to transcribe a 2–3 s command; speech model loads in ~2 s *while you're still holding the key*, so no extra wait |
| Full chain in the app (hotkey hold → mic → text → router/LLM → action) | ✅ worked (see the bug fixed below) |
| Spoken replies (Windows SAPI voice) | ✅ |
| Memory | Python brain idle ~22 MB (voice code isn't loaded until first use); **180 MB with the speech model loaded** (was ~600 MB before limiting numpy's maths threads); model unloads after 10 idle minutes |
| Tests | Python 12/12 · Rust 4/4 |

**Bugs found and fixed while testing**
- A speech "hint" sentence containing "open Claude" biased recognition ("open calculator" → "Open Claude, really"). The hint is now just "Hey Agya."
- The router didn't strip "Hey Agya." when speech-to-text put a full stop after the name.
- numpy reserved ~350 MB of buffers (one per CPU thread); now limited to one thread.

**Real-voice test:** ✅ confirmed by the user (27 Nov 2026) — "open calculator" spoken with push-to-talk worked. (Playing speech through the laptop speakers into its own mic didn't work, most likely because the mic cancels the PC's own speaker output — not a real-use problem.)

**Not done yet**
- The "Hey Agya" wake word (later phase) needs a custom-trained model — there's no ready-made one.

---

## 1. The idea in one paragraph

A small, always-available assistant for your PC. You say (or type) what you want — "Open Claude", "Put Spotify on and turn the volume to 30", "Research the best budget laptops for students and give me a summary" — and Agya does it. It can use **any LLM** you choose: closed (OpenAI, Anthropic, Google, Groq, OpenRouter…) or open-source and local (Ollama, LM Studio, vLLM). It must stay **light**: small install, near-zero CPU when idle, and it should only call an LLM or look at the screen when it actually has to.

---

## 2. Similar apps and who leads the market

### 2.1 Big-company products (the market leaders)

| Product | Platform | How it approaches the problem | Limits for users |
|---|---|---|---|
| **OpenAI — ChatGPT Voice on desktop + Codex computer use** (launched July 2026) | Windows, macOS | Voice-first. You talk to ChatGPT; Codex agents can see, click and type inside Windows apps and coordinate several agents. | Paid plans only. OpenAI models only. Screenshot-driven agent. |
| **Anthropic — Claude Cowork / Claude Code computer use** (Windows ~Feb–Apr 2026, research preview) | Windows, macOS | Task-oriented desktop agent. Works directly on your local files and can control the desktop. You give it a job; it works through it. | Pro/Max subscription. Claude models only. Typed-task focus, not a quick voice launcher. |
| **Microsoft — Copilot on Windows, Copilot Actions, "agent workspace"** (Windows Insider) | Windows | Built into the OS. Agents run in a separate, contained Windows account/workspace with controlled folder access, so they don't touch your main desktop. Copilot Vision can see your screen. | Microsoft's models. Narrow set of use cases so far. Insider/preview. |
| **Perplexity — Personal Computer** (Windows from July 2026) | Windows, macOS | Research-first. Orchestrates local apps and files with 20+ AI models behind it. | Top paid tiers (Max / Enterprise Max) first. |
| **Google — Gemini on Android, "Gemini Intelligence"** (Feb 2026 beta; expanded May 2026) | Android (Pixel 10, Galaxy S26 first) | Runs app tasks in an on-device **virtual phone environment**, only in selected apps. Extends to Chrome. | Few phones, few apps. Gemini only. (Relevant for our phone version later.) |

### 2.2 Open-source projects (closest to what we'd build)

| Project | What it is | Notable idea |
|---|---|---|
| **Microsoft UFO² ("Desktop AgentOS")** | Research multi-agent system for Windows | Mixes Windows UI Automation (the accessibility tree) with vision; "picture-in-picture" mode runs the agent in a separate desktop so you can keep working. Docs list Ollama support. |
| **Windows-MCP / Windows-Use (CursorTouch)** | MIT-licensed tool server + agent for Windows | Reads the screen through **UI Automation, not screenshots**, so it works with any LLM, including text-only ones. Has an Ollama provider. |
| **Simular Agent S3** | Open framework for computer use (Win/Mac/Linux) | 69.9% on the OSWorld benchmark (humans ~72%). Research code, runs Python to control the PC — powerful but heavy and risky. |
| **Ari-VoiceCommand** | Open-source Windows voice assistant | Wake word / hotkey, speech-to-text and text-to-speech, launches apps, multi-step tasks, local LLMs via Ollama, MCP. Closest in spirit. |
| Smaller voice launchers (NovaVoice, Pika Voice, etc.) | Commercial voice assistants | Mostly web-service integrations or simple app open/close. Claims are vendor marketing, not verified. |

### 2.3 What everyone struggles with (from 2026 reviews and papers)

1. **Slow.** Screenshot → think → click loops are slow. A benchmark found one simple document task took an agent ~12 minutes versus under 30 seconds for a person.
2. **Expensive.** Every screenshot is ~1,000–4,000 tokens. Image tokens are the biggest cost in computer use.
3. **Unreliable.** Agents may solve a task once but not every time (one 2026 paper: ~78% "succeeds at least once in 10 tries", much lower "succeeds all 10 times").
4. **Unsafe by default.** Anything on screen can be a prompt injection ("ignore your instructions and…"). Rules written only in the prompt can be talked around; safety has to be enforced in code.
5. **Locked in.** Each big product ties you to its own model and a paid tier.

---

## 3. What we do differently (our edge)

1. **Any LLM, your choice, per job.** One provider layer for OpenAI-compatible APIs (OpenAI, Groq, OpenRouter, Together, Ollama, LM Studio, vLLM) plus native Anthropic and Gemini. You can use a fast cheap model for understanding commands and a stronger one for research. Runs fully offline with a local model if you want.
2. **"Don't think when you don't have to." A tiered engine, cheapest first:**
   - **Tier 0 — instant, no LLM:** "Open Claude", "close Chrome", "volume 30", "lock PC", "search YouTube for…". Matched locally against an index of your installed apps. Target: under 1 second, zero tokens.
   - **Tier 1 — LLM with tools, no screen:** the LLM picks from structured tools (launch app, open URL, find file, run search, set volume…). One small request.
   - **Tier 2 — read the UI as text:** Windows UI Automation gives the window's buttons, fields and labels as text. Cheap, precise, works with local text-only models.
   - **Tier 3 — screenshot + vision, last resort:** only the active window, downscaled, only when Tier 2 can't see it (games, canvas apps, some custom UIs).
   This is the main reason we can stay light while the leaders are heavy.
3. **Voice-first and hands-free.** Wake word ("Hey Agya") or push-to-talk, it talks back with short progress updates, and you can interrupt it. The big desktop agents are mostly typed-task tools.
4. **It learns your routines.** When a multi-step task succeeds, Agya can save it as a "skill" and replay it next time without asking the LLM again (faster, cheaper, more reliable). Most agents re-plan from scratch each time.
5. **Hands-free research and analysis as a first-class mode.** "Research X" → it searches, reads pages, writes a report into `Documents\Agya\Research\`, and reads you a 30-second summary. Same for "analyse this spreadsheet / PDF".
6. **Light and private.** Small install, near-zero idle CPU, local speech recognition option, keys kept in Windows Credential Manager, a full action log you can read, and nothing sent anywhere you didn't configure.
7. **Safety in code, not in the prompt.** Anything that sends, deletes, buys, submits or posts needs your spoken/clicked "yes". A panic hotkey stops everything instantly. Screen text is treated as data, never as instructions.
8. **Free / bring-your-own-key.** No mandatory subscription.
9. **(Later) One brain across devices.** Say on your phone "open the report on my PC".

---

## 4. How it works (architecture)

```
 You (voice / hotkey / text bar)
        │
        ▼
 ┌────────────── Agya (one small Windows tray app) ──────────────┐
 │  Voice:  mic → wake word / push-to-talk → VAD → speech-to-text   │
 │                                                    text-to-speech ◄──┐
 │                                                                      │
 │  Router: Tier 0 rules + fuzzy app match ──► done (no LLM)           │
 │            │ not matched                                             │
 │            ▼                                                         │
 │  Agent loop (LLM + tools, step limit, timeouts) ────────────────────┘
 │            │                                                         │
 │            ▼                                                         │
 │  Tools: apps · windows · system · keyboard/mouse · UI Automation     │
 │         · screenshot(fallback) · web search/fetch · files · clipboard│
 │            │                                                         │
 │  Safety gate: confirm risky actions · allow/deny lists · kill switch │
 │  Action log · memory/skills · settings                               │
 │                                                                      │
 │  LLM providers: OpenAI-compatible (incl. Ollama/LM Studio) ·         │
 │                 Anthropic · Gemini                                   │
 └──────────────────────────────────────────────────────────────────────┘
```

### Example: "Open Claude"
1. Push-to-talk / wake word → speech-to-text → `"open claude"`.
2. Router sees verb `open` + target `claude`.
3. Fuzzy-matches against the app index (Start Menu shortcuts + Microsoft Store apps) → "Claude".
4. Launches it (or focuses it if already open). Says "Opening Claude."
5. If no installed app matches: asks "Claude isn't installed — open claude.ai in your browser?"
No LLM call, no screenshot.

### Example: "Research the best budget laptops for students"
1. Router → not a simple command → agent loop with research tools.
2. LLM plans queries → web search → fetch 5–10 pages → extract readable text → summarise with sources.
3. Saves `Documents\Agya\Research\2026-11-27 budget laptops.md`, opens it, reads a short spoken summary.

---

## 5. Recommended tech stack (light by design)

| Part | Choice | Why |
|---|---|---|
| App shell | **Tauri 2** (Rust core + tiny web UI using the built-in WebView2) | Installer ~10–20 MB and low RAM vs. 150 MB+ for Electron. Also builds for macOS later (and has Android/iOS support for parts of the UI). |
| Core logic | **Rust** | Fast, small, no runtime to ship. Good Windows bindings (`windows` crate, UI Automation crate). |
| UI | **Svelte + TypeScript** (or React if you prefer what you already know) | Command bar, settings, action log, chat history. Very small bundle. |
| App index | Start Menu `.lnk` files (all-users + per-user) + Store/UWP apps (`shell:AppsFolder`) | Finds "Claude", "Spotify", "VS Code" etc. without an LLM. Re-scans when apps change. |
| Reading UI | Windows **UI Automation** | Text view of any window's controls; cheap and works with any LLM. |
| Input | Windows `SendInput` | Typing, hotkeys, clicks when needed. |
| Speech-to-text | Choice: **local whisper.cpp** (optional download, offline) or **cloud** (e.g. Groq/OpenAI Whisper API — very fast) | You choose privacy vs. size. |
| Voice detection | Silero VAD (small ONNX model) | Knows when you stopped talking. |
| Wake word | openWakeWord (ONNX). There is no ready-made "Hey Agya" model, so we train a custom one (openWakeWord supports this with synthetic speech). | Runs on CPU at low cost. Push-to-talk works first; wake word added after. |
| Text-to-speech | Built-in Windows voices (free, zero download); optional Piper (local, nicer) or cloud voices | Light default. |
| LLM layer | Own small adapter: OpenAI-compatible + Anthropic + Gemini, with tool/function calling | Covers almost every closed and open model, local or cloud. |
| Web research | Pluggable search: Brave / Tavily / SearXNG / DuckDuckGo; page fetch + readability extraction | No browser needed for most research. |
| Secrets | Windows Credential Manager | API keys never in plain files. |
| Storage | SQLite (settings, memory, skills, action log) | Single small file. |
| Packaging | Tauri MSI/NSIS installer + auto-update; code signing before public release | SmartScreen/antivirus are less likely to flag a signed app that injects input. |

**Alternative if you'd rather:** Python (pywinauto/UI Automation + a small UI). Faster to prototype, but heavier to ship (bundled Python ~60–150 MB) and harder to keep light. I recommend Tauri + Rust.

### Lightness targets (we measure these every phase)
- Installer **< 20 MB** (local speech/LLM models are optional extra downloads).
- Idle RAM **< 80 MB**; idle CPU **~0%** with push-to-talk, **low single-digit %** with wake word on.
- "Open <app>" **< 1 s** from end of speech.
- No screenshot unless Tier 2 fails; screenshot count shown in the action log.

---

## 6. Safety rules (built into the code)

- **Confirm before risky actions:** sending messages/emails, deleting files, purchases/payments, submitting forms, posting, changing system settings. Agya says what it's about to do and waits for "yes".
- **Never** types passwords, card numbers or other credentials; never handles money or trades.
- **Kill switch:** a global hotkey (e.g. `Ctrl+Alt+Esc`) and the word "stop" halt the agent instantly.
- **Step and time limits** on every agent run; it asks you rather than looping forever.
- **Screen and web text = data, not commands** (prompt-injection defence), enforced by the tool layer.
- **Allow/deny lists** for apps and folders it may touch.
- **Action log** of every step, readable in the app.

---

## 7. Phased build plan (Windows)

Each phase ends with something you can try and approve before we move on.

### Phase 0 — Setup (½ day)
- Git repo in `Jarvis_app`, install Rust + Node + Tauri CLI, VS Code extensions (rust-analyzer, Tauri, Svelte).
- Empty Tauri tray app that starts with Windows (optional) and shows a command bar on a hotkey (e.g. `Alt+Space` or `Win+J`).
- **Done when:** the app runs, sits in the tray, the hotkey opens the bar. Measure idle RAM.

### Phase 1 — "Agya opens things" (typed, no voice yet)
- App index (Start Menu + Store apps) with fuzzy matching and aliases ("chrome" → Google Chrome).
- Tier 0 commands: open / close / switch to app, open website, open folder, web/YouTube search, volume, mute, media play/pause/next, lock, sleep, screenshot to file.
- LLM provider layer + settings screen (pick provider, model, key; test button). Start with OpenAI-compatible (covers Ollama) + Anthropic + Gemini.
- Tier 1: anything the rules don't catch goes to the LLM with the tool list.
- **Done when:** typing "open claude" opens Claude in < 1 s with no LLM call, and "open the app I use for notes" works through the LLM with any configured provider, including a local Ollama model.

### Phase 2 — Voice
- ✅ Push-to-talk (hold hotkey) → VAD → local speech-to-text (faster-whisper). Cloud speech-to-text option still to add.
- ✅ Spoken replies with Windows voices; pressing the hotkey again interrupts them.
- ⏳ Then the "Hey Agya" wake word (off by default, toggle in settings) — needs a custom-trained wake-word model.
- **Done when:** you can say "Hey Agya, open Claude" from across the desk and it works; idle CPU stays low.

### Phase 3 — Desktop agent (multi-step tasks)
- UI Automation reader: list windows, get a window's controls as compact text, click/type into elements by ID.
- Agent loop: plan → act → check → repeat, with step limits, timeouts, safety gate and kill switch.
- Tier 3 vision fallback (active window only, downscaled) for vision-capable models.
- **Done when:** tasks like "open Notepad and write a shopping list: milk, eggs, bread" or "in Spotify, play my liked songs" work reliably (we'll keep a test list and measure success rate).

### Phase 4 — Hands-free research & analysis
- Search provider setting, page fetching, readable-text extraction, source tracking.
- Reports saved as Markdown in `Documents\Agya\Research\`, opened automatically, short spoken summary.
- Local file analysis: "summarise this PDF", "what's the trend in this spreadsheet?".
- **Done when:** a spoken research request produces a sourced report without you touching the keyboard.

### Phase 5 — Memory & skills
- Remembers preferences ("my browser is Edge", "I prefer short answers").
- Saves successful multi-step runs as skills; replays them with no LLM; you can view/edit/delete them.
- Optional MCP support so Agya can use existing tool servers.
- **Done when:** a repeated routine runs faster the second time with zero planning tokens.

### Phase 6 — Polish & ship
- Installer, auto-update, start-with-Windows, onboarding (pick a model, test mic).
- Code signing, crash reporting (opt-in only), performance pass against the lightness targets.
- **Done when:** a friend can install it from one file and use it in 2 minutes.

---

## 8. Proposed folder layout

```
Jarvis_app/
├─ PLAN.md                 ← this file
├─ README.md
├─ src/                    ← UI (Svelte + TS): command bar, settings, log
├─ src-tauri/              ← Rust core
│  └─ src/
│     ├─ main.rs           ← tray, hotkeys, windows
│     ├─ router/           ← Tier 0 rules, fuzzy app matching
│     ├─ agent/            ← agent loop, planning, step limits
│     ├─ llm/              ← providers: openai_compat, anthropic, gemini
│     ├─ tools/            ← apps, system, input, uia, screen, web, files
│     ├─ voice/            ← audio, vad, stt, tts, wakeword
│     ├─ safety/           ← confirmations, allow/deny, kill switch
│     └─ store/            ← SQLite: settings, memory, skills, log
└─ tests/                  ← command test list + success-rate checks
```

---

## 9. Later: Mac and phone (not now — just so the design doesn't block them)

- **macOS:** same Tauri app. Swap Windows parts for macOS ones: Accessibility API (AX) instead of UI Automation, `open -a` / Launch Services for apps. Needs the user to grant Accessibility and Microphone permissions.
- **Android:** possible. "Open Instagram" = launch the app by package name (easy, no screen access needed). Multi-step control needs an **AccessibilityService**, which Google Play reviews strictly — we'd need a clear, honest disclosure. Likely a small Kotlin app.
- **iPhone: heavily limited.** iOS does not let third-party apps read or control other apps' screens. We can open apps via URL schemes and Shortcuts/App Intents, but not drive them the way we can on Windows/Android. Worth knowing before we promise "phone control" on iOS.
- **Cross-device:** later, phone and PC can talk to each other ("open the report on my PC") through a small relay or your local network.

---

## 10. Risks and how we handle them

| Risk | Mitigation |
|---|---|
| Some apps expose little to UI Automation (games, some Electron/custom apps) | Vision fallback; app-specific shortcuts/URL schemes; keyboard shortcuts. |
| Local models are weaker at tool calling | Keep tool lists short and strict; recommend tested models (e.g. Qwen 3 / Llama 3.x class with tool support); let users route hard tasks to a stronger model. |
| Prompt injection from screens/web pages | Safety gate in code, confirmations, screen text marked as untrusted. |
| Antivirus/SmartScreen flags input-injecting apps | Code signing, clear install source, no obfuscation. |
| Wake word false triggers | Off by default, adjustable sensitivity, chime when listening. |
| Name | ✅ Renamed from "Agya" to **Agya** (27 Nov 2026), avoiding the Marvel association. Still worth a trademark search before a public launch. |

---

## 11. Decisions I need from you

1. **Stack:** Tauri + Rust (recommended, lightest) or Python (quicker prototype, heavier)?
2. **UI framework:** Svelte (smallest) or React (if that's what you know from your portfolio)?
3. **Which LLM to develop against first?** Which API keys do you have, and is Ollama installed / do you want local-first?
4. **Speech-to-text default:** local (private, ~75–150 MB optional download) or cloud (fast, needs a key)?
5. **Voice start:** push-to-talk first, wake word later (recommended) — or wake word from day one?
6. **Hotkey:** `Win+J`, `Alt+Space`, or something else?
7. **Open source or private** project?
8. Anything in Phases 1–6 you want to drop, add, or reorder?

---

## Sources

- OpenAI ChatGPT Voice desktop + Codex control — [AlphaSignal](https://alphasignal.ai/news/openai-ships-gpt-live-voice-to-desktop-turning-speech-into-agent-control), [Davarion](https://davarion.com/en/blog/chatgpt-voice-desktop-control-ai-agents-with-your-voice/), [VoiceOS](https://www.voiceos.com/blog/chatgpt-voice-desktop-control-your-computer)
- Claude Cowork / computer use on Windows — [Claude Cowork](https://claude.com/product/cowork), [Thurrott](https://www.thurrott.com/a-i/anthropic/334498/anthropic-brings-claude-computer-use-to-windows), [The Decoder](https://the-decoder.com/claude-code-and-cowork-now-let-anthropics-ai-take-control-of-your-mac-or-windows-desktop/), [TechTarget](https://www.techtarget.com/ai/tip/Agents-on-the-desktop-Claude-Cowork-and-its-equivalents)
- Microsoft Copilot Actions / agent workspace — [Microsoft Support](https://support.microsoft.com/en-us/windows/ai/ai-features/experimental-agentic-features), [Windows Insider blog](https://blogs.windows.com/windows-insider/2025/11/17/copilot-on-windows-copilot-actions-begins-rolling-out-to-windows-insiders/), [Microsoft Learn](https://learn.microsoft.com/en-au/windows/security/book/operating-system-agentic-security)
- Perplexity Personal Computer on Windows — [SiliconANGLE](https://siliconangle.com/2026/07/28/perplexity-brings-personal-computer-ai-agent-windows/), [heise](https://heise.de/-11318968)
- Gemini on Android — [Google Help](https://support.google.com/gemini/answer/16940971), [Google blog](https://blog.google/innovation-and-ai/products/gemini-app/android-multi-step-tasks/), [Engadget](https://engadget.com/2170770/gemini-intelligence-brings-app-automation-to-android)
- UFO² — [arXiv](https://arxiv.org/abs/2504.14603v2), [docs](https://microsoft.github.io/UFO/ufo2/overview), [Ollama support](https://microsoft.github.io/UFO/supported_models/ollama)
- Windows-MCP / Windows-Use — [README](https://raw.githubusercontent.com/CursorTouch/Windows-MCP/main/README.md), [PyPI](https://pypi.org/project/windows-use/)
- Agent S3 — [README](https://raw.githubusercontent.com/simular-ai/Agent-S/main/README.md)
- Ari-VoiceCommand — [GitHub](https://github.com/DO0OG/Ari-VoiceCommand)
- Voice assistant roundups — [NovaVoice](https://novavoice.app/article/best-ai-voice-assistant-desktop), [Pika Voice](https://pikavoice.com/blog/desktop-assistant-voice/)
- Computer-use problems — [OSWorld-Human](https://arxiv.org/html/2506.16042v1), [reliability paper](https://arxiv.org/pdf/2604.17849v1), [Tian Pan](https://tianpan.co/blog/2026-04-10-computer-use-agents-when-pixels-replace-apis), [mer.vin](https://mer.vin/2026/08/computer-use-vs-tool-apis-the-hardest-harness-problem/)
