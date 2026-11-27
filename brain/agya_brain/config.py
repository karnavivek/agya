"""Settings shared by the Rust core and the Python brain.

Stored at %APPDATA%\\Agya\\config.json (or the path in the AGYA_CONFIG
environment variable). Missing keys fall back to DEFAULTS, so an old or
partial file keeps working.

API keys are never stored here. For cloud providers, set `api_key_env` to the
name of an environment variable that holds the key.
"""

from __future__ import annotations

import copy
import json
import logging
import os
from dataclasses import dataclass
from pathlib import Path
from typing import Any

log = logging.getLogger("agya.brain")

DEFAULTS: dict[str, Any] = {
    "hotkey": "Ctrl+Alt+J",
    "llm": {
        # Which entry of the model picker this is (ollama, lmstudio, openai, anthropic,
        # gemini, groq, openrouter, custom). API keys are kept in Windows Credential
        # Manager under this name — never in this file.
        "preset": "ollama",
        # How to talk to it: "ollama" (native), "anthropic" (official SDK) or
        # "openai_compat" (OpenAI, Gemini, Groq, OpenRouter, LM Studio, vLLM, ...).
        "provider": "ollama",
        "model": "qwen3.5:4b",
        "base_url": "http://127.0.0.1:11434",
        "api_key_env": None,
        "temperature": 0.2,
        # Thinking makes small models slower; off by default for snappy commands.
        "think": False,
        "timeout_s": 120,
        # Context window (tokens). Window listings need room; 8192 fits most apps.
        "num_ctx": 8192,
        # Load the model into memory when Agya starts, so the first command is fast.
        "warmup": True,
        # Claude only: reasoning effort (low · medium · high · xhigh · max); null = model default.
        "effort": None,
        # Let the model look at screenshots: "auto" (if the model supports images), true or false.
        "vision": "auto",
    },
    "agent": {
        "max_steps": 15,
        "history_turns": 4,
    },
    "voice": {
        # Local speech-to-text (faster-whisper). Sizes: tiny.en (fastest) · base.en · small.en (most accurate).
        # Use a model without ".en" (e.g. "base") and set language to null for other languages.
        "stt_model": "base.en",
        "stt_device": "cpu",
        "stt_compute_type": "int8",
        "language": "en",
        # Free the speech model's memory after this many idle seconds.
        "unload_after_s": 600,
        "max_record_s": 30,
        # Speak answers out loud when you asked by voice (typed commands stay silent).
        "speak_replies": True,
        # Always listen for "Hey Agya" / "Hey AG" (keeps the mic open; runs locally).
        "wake_word": True,
        # Part of a Windows voice name, e.g. "Zira" or "David"; null = system default.
        "tts_voice": None,
        "tts_rate": 1,
    },
}


def data_dir() -> Path:
    base = os.environ.get("APPDATA") or str(Path.home())
    return Path(base) / "Agya"


def config_path() -> Path:
    override = os.environ.get("AGYA_CONFIG")
    if override:
        return Path(override)
    return data_dir() / "config.json"


def _merge(base: dict[str, Any], override: dict[str, Any]) -> dict[str, Any]:
    out = copy.deepcopy(base)
    for key, value in override.items():
        if isinstance(value, dict) and isinstance(out.get(key), dict):
            out[key] = _merge(out[key], value)
        else:
            out[key] = value
    return out


@dataclass
class LLMConfig:
    preset: str
    provider: str
    model: str
    base_url: str
    api_key_env: str | None
    temperature: float
    think: bool
    timeout_s: float
    num_ctx: int
    warmup: bool
    effort: str | None = None
    vision: bool | str = "auto"

    @property
    def api_key(self) -> str | None:
        # The Rust core reads the key from Windows Credential Manager and passes it
        # to this process as AGYA_API_KEY. api_key_env is an optional override.
        if self.api_key_env and os.environ.get(self.api_key_env):
            return os.environ[self.api_key_env]
        return os.environ.get("AGYA_API_KEY") or None


@dataclass
class AgentConfig:
    max_steps: int
    history_turns: int


@dataclass
class VoiceConfig:
    stt_model: str
    stt_device: str
    stt_compute_type: str
    language: str | None
    unload_after_s: float
    max_record_s: float
    speak_replies: bool
    wake_word: bool
    tts_voice: str | None
    tts_rate: int


@dataclass
class Config:
    llm: LLMConfig
    agent: AgentConfig
    voice: VoiceConfig
    raw: dict[str, Any]


def load_config(path: Path | None = None) -> Config:
    path = path or config_path()
    data: dict[str, Any] = {}
    if not path.exists():
        # First run: write the defaults so the user has a file to edit.
        try:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(json.dumps(DEFAULTS, indent=2), encoding="utf-8")
            log.info("wrote default config to %s", path)
        except OSError as exc:
            log.warning("could not write default config %s (%s)", path, exc)
    else:
        try:
            data = json.loads(path.read_text(encoding="utf-8-sig"))  # tolerate a BOM
        except (OSError, json.JSONDecodeError) as exc:
            log.warning("could not read %s (%s); using defaults", path, exc)
    merged = _merge(DEFAULTS, data)
    if data and any(key not in data for key in DEFAULTS):
        # A newer Agya added settings sections: write them into the file so they're discoverable.
        try:
            path.write_text(json.dumps(merged, indent=2), encoding="utf-8")
            log.info("added new settings to %s", path)
        except OSError:
            pass
    return Config(
        llm=LLMConfig(**merged["llm"]),
        agent=AgentConfig(**merged["agent"]),
        voice=VoiceConfig(**merged["voice"]),
        raw=merged,
    )
