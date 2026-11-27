"""Push-to-talk voice: record while the hotkey is held, transcribe locally, speak replies.

Messages (see protocol.py):
    Rust -> Python: listen_start, listen_stop, listen_cancel, speak {text}, stop_speaking
    Python -> Rust: listening, level {value}, transcript {text, ms, audio_s}, voice_error {message}
"""

from __future__ import annotations

import logging
import threading
import time
from typing import Any, Protocol

import numpy as np

from ..config import VoiceConfig, data_dir
from .recorder import SAMPLE_RATE, Recorder
from .stt import Transcriber
from .tts import Speaker

log = logging.getLogger("agya.brain")

MIN_AUDIO_S = 0.35  # shorter than this is a tap, not speech


class Sender(Protocol):
    def send(self, msg: dict[str, Any]) -> None: ...


def speech_model_cached(model: str) -> bool:
    models = data_dir() / "models"
    return models.exists() and any(models.glob(f"models--*faster-whisper-{model}"))


def download_speech_model(model: str) -> None:
    """One-time download of the speech model (~75–480 MB depending on size)."""
    from faster_whisper.utils import download_model

    log.info("downloading speech model %s (one time)…", model)
    download_model(model, cache_dir=str(data_dir() / "models"))
    log.info("speech model %s downloaded", model)


class VoiceIO:
    def __init__(self, cfg: VoiceConfig, out: Sender, recorder: Any = None, transcriber: Any = None, speaker: Any = None):
        self.cfg = cfg
        self.out = out
        self.recorder = recorder or Recorder(
            max_seconds=cfg.max_record_s,
            on_level=lambda v: self.out.send({"type": "level", "value": round(v, 4)}),
            on_limit=self.stop_listening,
        )
        self.stt = transcriber or Transcriber(
            cfg.stt_model,
            data_dir() / "models",
            device=cfg.stt_device,
            compute_type=cfg.stt_compute_type,
            language=cfg.language,
            unload_after_s=cfg.unload_after_s,
        )
        self._speaker = speaker
        self._lock = threading.Lock()
        threading.Thread(target=self._housekeeping, name="voice-housekeeping", daemon=True).start()

    @property
    def speaker(self) -> Speaker:
        if self._speaker is None:
            self._speaker = Speaker(self.cfg.tts_voice, self.cfg.tts_rate)
        return self._speaker

    def _housekeeping(self) -> None:
        # Unload the speech model when it hasn't been used for a while.
        while True:
            time.sleep(30)
            if not self.recorder.active:
                self.stt.maybe_unload()

    # -- listening ----------------------------------------------------------------------------

    def start_listening(self) -> None:
        with self._lock:
            if self.recorder.active:
                return
            if self._speaker is not None:
                self._speaker.stop()  # talking over Agya interrupts it
            try:
                self.recorder.start()
            except Exception as exc:
                self.out.send({"type": "voice_error", "message": f"Couldn't open the microphone: {exc}"})
                return
        self.out.send({"type": "listening"})
        # Load the speech model while the user is still talking.
        threading.Thread(target=self._preload, daemon=True).start()

    def _preload(self) -> None:
        try:
            self.stt.ensure_loaded()
        except Exception as exc:
            log.warning("speech model failed to load: %s", exc)

    def stop_listening(self) -> None:
        with self._lock:
            if not self.recorder.active:
                return
            audio = self.recorder.stop()
        threading.Thread(target=self._transcribe, args=(audio,), name="stt", daemon=True).start()

    def cancel_listening(self) -> None:
        with self._lock:
            if self.recorder.active:
                self.recorder.stop()
        self.out.send({"type": "transcript", "text": "", "reason": "cancelled"})

    def _transcribe(self, audio: np.ndarray) -> None:
        seconds = audio.size / SAMPLE_RATE
        if seconds < MIN_AUDIO_S:
            self.out.send({"type": "transcript", "text": "", "reason": "too_short", "audio_s": round(seconds, 2)})
            return
        t0 = time.perf_counter()
        try:
            text = self.stt.transcribe(audio)
        except Exception as exc:
            log.exception("transcription failed")
            self.out.send({"type": "voice_error", "message": f"Speech recognition failed: {exc}"})
            return
        ms = int((time.perf_counter() - t0) * 1000)
        log.info("heard %r (%.1fs audio, %d ms)", text, seconds, ms)
        self.out.send(
            {
                "type": "transcript",
                "text": text,
                "reason": "ok" if text else "silence",
                "ms": ms,
                "audio_s": round(seconds, 2),
            }
        )

    # -- speaking -----------------------------------------------------------------------------

    def speak(self, text: str) -> None:
        if self.cfg.speak_replies:
            self.speaker.say(text)

    def stop_speaking(self) -> None:
        if self._speaker is not None:
            self._speaker.stop()
