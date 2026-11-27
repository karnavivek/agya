# Agya

<img src="assets/agya-logo.svg" width="96" alt="Agya logo" />

A light assistant for your PC. **Hold Ctrl+Alt+J and speak**, or tap it and type — "open Claude",
"volume 30", "search lofi beats on youtube", "open the app I use for quick notes" — and Agya does it.
Works with **any LLM**, local-first with [Ollama](https://ollama.com). Speech recognition runs on your PC.

> Status: Windows — typed commands, push-to-talk voice, and multi-step tasks inside apps (early). See [PLAN.md](PLAN.md).

## Using it

| Do this | What happens |
|---|---|
| Say **"Hey Agya"** or **"Hey AG"** | Hands-free: "Hey Agya, open Calculator" — or say the name, pause, then the command. |
| **Tap** Ctrl+Alt+J | Bar opens; type a command, Enter. Tap again (or Esc) to close. |
| **Hold** Ctrl+Alt+J, speak, release | Agya listens while you hold, transcribes locally, runs it and answers out loud. |
| Click the 🎙 button | Same as holding the hotkey: click to start, click to send. |
| Esc | Cancel listening · stop a running LLM task · hide the bar. |
| ⚙ (gear) | **Choose your AI model**: Ollama, LM Studio, Anthropic Claude, OpenAI, Google Gemini, Groq, OpenRouter, or any OpenAI-compatible server. Load the model list, test it, save. Keys are stored in Windows Credential Manager. |

While Agya works on a longer task it shrinks into a **bubble** in the top-right corner: a ring spins around the logo,
turns green with ✓ when done (red with ! on error). Click the bubble to expand it again.

**After a spoken task** the bubble says **"Task completed"** and keeps listening for **6 seconds** (the ring circles
slowly): just say the next task, no "Hey Agya" needed. Say nothing (or "no thanks") and the bubble goes away. While a
video or music is playing, the follow-up ignores what it hears, so voices from the speakers never become tasks.

The **trash icon** in the bar clears the history: the list of earlier tasks and the AI's memory of them.

**Free cloud tiers** (e.g. Groq: 8,000 tokens per minute) can run out mid-task. Agya then waits as long as the
provider asks (the task shows "Usage limit reached: waiting N s") and carries on; if the wait would be longer than
~2.5 minutes it stops with a clear message. gpt-oss models are asked for low reasoning effort, which uses far fewer
tokens (a page-reading task on Groq: 39 s with limit waits → 3 s without).

### Tasks inside apps

Ask for things like "open Notepad and write a shopping list: milk, eggs, bread" or "in Calculator, work out 36 divided
by 4". Agya reads the window's buttons and text fields (Windows UI Automation), then clicks, types and presses keys.

**It knows what you're looking at.** Every command goes to the model together with the app in front, its window
title and, in a browser, the page address. So "open the chats" while Instagram is open means Instagram's chats, and
"show my notifications here" on YouTube clicks YouTube's bell.

**It can look at the screen.** With a model that reads images (your local `qwen3.5:4b` does, as do Claude, GPT and
Gemini) Agya can take a screenshot of the window with the clickable parts numbered, and look at it, e.g. "what is
this video about?". Locally this takes ~30–40 s on a 4 GB GPU; set `"vision": false` under `llm` to turn it off.

**Several things in one go.** "Go to the browser, open Salman Khan's page on Wikipedia, then his filmography" is split
into steps and done one at a time. Small models sometimes say "Now I'll do X" and stop; Agya notices and makes them
do it. Every click also names what it means to click, and is refused if the number doesn't match that name.

**Agya asks you first** (a coral card in the bar — click, press **Y**/**N**, or say "yes"/"no") before it:
clicks anything like Send, Delete, Buy, Pay, Submit, Post, Install or Sign out · presses Enter in a chat app ·
presses Shift+Delete or Ctrl+Enter · types into a document that already has text.
**It never** types into password fields. These rules are enforced in code (`src-tauri/src/safety.rs`), so text in a
web page or email can't talk Agya out of them.

## How it works

```
Ctrl+Alt+J ─► command bar (Svelte)
                 │
                 ▼
        Rust core (Tauri) ── Tier 0: common commands, no LLM, ~1–250 ms
                 │ not understood
                 ▼
        Python brain ── LLM (Ollama / any OpenAI-compatible API) picks a tool
                 │ tool call
                 ▼
        Rust core runs it (open/close/focus app, open URL, search, volume, media, lock)
```

| Folder | What's in it |
|---|---|
| `src/` | Command bar UI (Svelte 5 + TypeScript) |
| `src-tauri/src/` | Rust core: `router.rs` (instant commands), `actions.rs` (everything Agya can do), `apps.rs` (installed-app index), `uia.rs` (reads/operates app windows), `safety.rs` + `confirm.rs` (Yes/No gate), `win.rs` (Windows APIs), `brain.rs` (talks to Python) |
| `brain/agya_brain/` | Python brain: `agent.py` (LLM loop), `tools.py` (tool list), `llm/` (providers), `voice/` (mic, speech-to-text, spoken replies), `protocol.py` (Rust ↔ Python messages) |
| `assets/agya-logo.svg` | The logo. App icons are generated from it with `npx tauri icon assets/agya-logo.svg`. |

## Run it (development)

Needs: Windows 10/11, Node 20+, Rust (MSVC), Python 3.11+ with [uv](https://docs.astral.sh/uv/), Ollama.

```powershell
ollama pull qwen3.5:4b          # or any model with tool support
cd brain; uv sync; cd ..        # Python brain + its virtualenv
npm install
npm run tauri dev
```

Then press **Ctrl+Alt+J**. Agya also lives in the system tray (right-click for *Restart brain* / *Quit*).

### Try the brain on its own

```powershell
cd brain
uv run python -m agya_brain --repl    # chat in the terminal; tool calls are printed, not run
uv run pytest                           # brain tests
uv run python scripts/stt_selftest.py   # speech-to-text check without a mic (Windows speaks test phrases)
uv run python scripts/wake_selftest.py  # "Hey Agya" detection check without a mic
uv run python scripts/wake_false_triggers.py NEGATIVES_FOLDER  # false "Hey Agya" triggers vs your recordings
```

### Rust tests

```powershell
cd src-tauri
cargo test --lib
cargo test --lib real_index -- --ignored --nocapture   # searches your real installed apps
cargo test --lib real_windows -- --ignored --nocapture # prints what the LLM sees for open Notepad/Calculator windows
```

## Make the installer (for people to download)

```powershell
npm run package
```

This packages the Python brain as a standalone program (`brain/packaging/build_brain.py`, so users don't need
Python), then builds the app and its Windows installer:
`src-tauri/target/release/bundle/nsis/Agya_0.1.0_x64-setup.exe`. Upload that file (e.g. to a GitHub Release).

What people get when they run it:
- Installs just for them (no admin prompt), with the Agya logo as the app and installer icon.
- **Start menu** entry "Agya", a **"Create desktop shortcut"** checkbox and **"Run Agya"** at the end.
- **Taskbar:** Windows doesn't let apps pin themselves; right-click Agya in the Start menu → *Pin to taskbar*.
  While running, Agya also sits in the system tray (next to the clock).
- On first use of voice, the speech model (~145 MB) downloads once. For the AI: install
  [Ollama](https://ollama.com) for a free local model, or pick a cloud model and paste a key in settings (gear icon).
- The installer isn't code-signed yet, so Windows SmartScreen shows "Windows protected your PC" the first time
  (*More info → Run anyway*). Signing it removes that (a code-signing certificate, or Azure Trusted Signing).

## Settings

`%APPDATA%\Agya\config.json` (created on first run):

```json
{
  "hotkey": "Ctrl+Alt+J",
  "llm": { "provider": "ollama", "model": "qwen3.5:4b", "base_url": "http://127.0.0.1:11434", "think": false },
  "agent": { "max_steps": 15 },
  "voice": {
    "stt_model": "base.en",       // tiny.en (fastest) · base.en · small.en (most accurate); "base" + "language": null for other languages
    "language": "en",
    "speak_replies": true,        // answer out loud when you asked by voice
    "tts_voice": null,            // part of a Windows voice name, e.g. "Zira"
    "unload_after_s": 600         // free the speech model's memory when idle
  }
}
```

The speech model (~145 MB for `base.en`) downloads once to `%APPDATA%\Agya\models`. Audio is kept in memory only
while you hold the key, and is never saved or sent anywhere.

Use a cloud or other local server with `"provider": "openai_compat"`, its `/v1` URL as `base_url`,
and `"api_key_env": "NAME_OF_ENV_VAR"` holding your key (keys are never stored in the file).
Restart the brain from the tray after editing.

## Safety

- All OS actions go through one file (`src-tauri/src/actions.rs`).
- Only `http`/`https` links can be opened; closing an app sends a normal close request (apps can still ask to save).
- Text returned by tools is treated as data, never as instructions.
- Rust and Python talk over stdin/stdout only, with no network port.

## License

MIT
