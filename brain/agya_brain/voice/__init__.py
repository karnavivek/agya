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


def _chime_wav() -> bytes:
    import io
    import wave

    # One short, soft tone (~0.12 s) that fades out: a simple "I'm listening".
    rate = 22050
    t = np.arange(int(rate * 0.12)) / rate
    envelope = np.minimum(1.0, t / 0.008) * np.exp(-t / 0.045)  # quick attack, gentle fade
    tone = 0.2 * np.sin(2 * np.pi * 880.0 * t) * envelope
    pcm = (tone * 32767).astype("<i2").tobytes()
    buf = io.BytesIO()
    with wave.open(buf, "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(rate)
        w.writeframes(pcm)
    return buf.getvalue()


_CHIME: bytes | None = None


def _play_chime() -> None:
    global _CHIME
    try:
        import winsound

        _CHIME = _CHIME or _chime_wav()
        winsound.PlaySound(_CHIME, winsound.SND_MEMORY)
    except Exception as exc:  # sound is a nicety; never fail because of it
        log.debug("chime failed: %s", exc)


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
        self._wake: Any = None
        self._mute_until = 0.0  # ignore the mic while Agya itself is talking
        self._speakers_on = False  # the PC's speakers are playing something (not Agya)
        self._speakers_off_at = 0.0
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
            if not self.recorder.active and self._wake is None:  # the wake word needs the model loaded
                self.stt.maybe_unload()

    # -- "Hey Agya" -----------------------------------------------------------------------------

    def start_wake(self) -> None:
        from .wake import WakeListener

        if self._wake is None:
            self._wake = WakeListener(self)
            self._wake.start()

    def wake_paused(self) -> bool:
        return self.recorder.active or time.monotonic() < self._mute_until

    def speakers_playing(self, playing: bool) -> None:
        """From the Rust core: is the PC playing sound (video, music)?"""
        now = time.monotonic()
        if playing and now < self._mute_until + 1.7:
            return  # that's Agya's own voice or chime (the meter holds for ~1.5 s)
        if playing != self._speakers_on:
            self._speakers_on = playing
            if not playing:
                self._speakers_off_at = now
            log.info("speakers %s", "playing: wake word is stricter" if playing else "quiet")

    def speakers_recently(self, within_s: float) -> bool:
        return self._speakers_on or time.monotonic() - self._speakers_off_at < within_s

    def follow_up(self, seconds: float) -> None:
        """A spoken task finished: listen `seconds` more for the next one, no "Hey Agya" needed."""
        if self._wake is None or not self._wake.is_alive():
            self.follow_up_timeout()  # the mic isn't open (wake word off)
            return
        log.info("listening %.0f s for a follow-up task", seconds)
        self._wake.start_follow_up(seconds)

    def follow_up_timeout(self) -> None:
        self.out.send({"type": "transcript", "text": "", "reason": "timeout", "source": "followup"})

    def wake_detected(self) -> None:
        self.out.send({"type": "wake_detected"})

    def chime(self) -> None:
        """A soft two-note "I'm listening" sound (~0.2 s), played without blocking."""
        self._mute_until = time.monotonic() + 0.6  # don't hear our own chime (or its echo)
        threading.Thread(target=_play_chime, daemon=True).start()

    def wake_with_command(self, command: str) -> None:
        self.out.send({"type": "wake_detected"})
        self.out.send({"type": "transcript", "text": command, "reason": "ok", "source": "wake"})

    def wake_command(self, audio: np.ndarray) -> None:
        self._transcribe(audio, source="wake")

    def wake_text(self, text: str) -> None:
        """The command spoken after "Hey Agya", already transcribed."""
        log.info("heard command %r", text)
        self.out.send({"type": "transcript", "text": text, "reason": "ok", "source": "wake"})

    def wake_timeout(self) -> None:
        self.out.send({"type": "transcript", "text": "", "reason": "timeout", "source": "wake"})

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

    def _transcribe(self, audio: np.ndarray, source: str = "push") -> None:
        seconds = audio.size / SAMPLE_RATE
        if seconds < MIN_AUDIO_S:
            self.out.send(
                {"type": "transcript", "text": "", "reason": "too_short", "audio_s": round(seconds, 2), "source": source}
            )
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
                "source": source,
            }
        )

    # -- speaking -----------------------------------------------------------------------------

    def speak(self, text: str) -> None:
        if self.cfg.speak_replies:
            # Don't let the wake word hear Agya's own voice (~13 characters per second).
            self._mute_until = time.monotonic() + len(text) / 13 + 1.0
            self.speaker.say(text)

    def stop_speaking(self) -> None:
        if self._speaker is not None:
            self._speaker.stop()
