# Agya

<img src="assets/agya-logo.svg" width="96" alt="Agya logo" />

A light assistant for your PC. **Hold Ctrl+Alt+J and speak**, or tap it and type — "open Claude",
"volume 30", "search lofi beats on youtube", "open the app I use for quick notes" — and Agya does it.
Works with **any LLM**, local-first with [Ollama](https://ollama.com). Speech recognition runs on your PC.

> Status: Windows — typed commands + push-to-talk voice. See [PLAN.md](PLAN.md).

## Using it

| Do this | What happens |
|---|---|
| **Tap** Ctrl+Alt+J | Bar opens; type a command, Enter. Tap again (or Esc) to close. |
| **Hold** Ctrl+Alt+J, speak, release | Agya listens while you hold, transcribes locally, runs it and answers out loud. |
| Click the 🎙 button | Same as holding the hotkey: click to start, click to send. |
| Esc | Cancel listening · stop a running LLM task · hide the bar. |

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
| `src-tauri/src/` | Rust core: `router.rs` (instant commands), `actions.rs` (everything Agya can do), `apps.rs` (installed-app index), `win.rs` (Windows APIs), `brain.rs` (talks to Python) |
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
```

### Rust tests

```powershell
cd src-tauri
cargo test --lib
cargo test --lib real_index -- --ignored --nocapture   # searches your real installed apps
```

## Settings

`%APPDATA%\Agya\config.json` (created on first run):

```json
{
  "hotkey": "Ctrl+Alt+J",
  "llm": { "provider": "ollama", "model": "qwen3.5:4b", "base_url": "http://127.0.0.1:11434", "think": false },
  "agent": { "max_steps": 6 },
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
