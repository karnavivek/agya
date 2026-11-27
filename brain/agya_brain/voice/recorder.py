"""Microphone recording for push-to-talk.

The mic is opened only while you hold the hotkey (Windows shows the mic-in-use
icon only then) and audio stays in memory — nothing is written to disk.
"""

from __future__ import annotations

import logging
import threading
import time
from typing import Callable

import numpy as np

log = logging.getLogger("agya.brain")

SAMPLE_RATE = 16_000  # what Whisper expects


def resample(audio: np.ndarray, src_rate: int, dst_rate: int = SAMPLE_RATE) -> np.ndarray:
    """Simple linear resampling (good enough for speech recognition)."""
    if src_rate == dst_rate or audio.size == 0:
        return audio.astype(np.float32)
    n_out = int(round(audio.size * dst_rate / src_rate))
    x_old = np.linspace(0.0, 1.0, num=audio.size, endpoint=False)
    x_new = np.linspace(0.0, 1.0, num=n_out, endpoint=False)
    return np.interp(x_new, x_old, audio).astype(np.float32)


class Recorder:
    def __init__(
        self,
        max_seconds: float = 30.0,
        on_level: Callable[[float], None] | None = None,
        on_limit: Callable[[], None] | None = None,
    ) -> None:
        self.max_seconds = max_seconds
        self.on_level = on_level
        self.on_limit = on_limit
        self._stream = None
        self._rate = SAMPLE_RATE
        self._chunks: list[np.ndarray] = []
        self._lock = threading.Lock()
        self._last_level = 0.0
        self._samples = 0
        self._limit_hit = False

    @property
    def active(self) -> bool:
        return self._stream is not None

    def _callback(self, indata, frames, _time, status) -> None:  # runs on PortAudio's thread
        mono = indata[:, 0].copy()
        with self._lock:
            self._chunks.append(mono)
            self._samples += frames
        now = time.monotonic()
        if self.on_level and now - self._last_level > 0.08:
            self._last_level = now
            self.on_level(float(np.sqrt(np.mean(mono**2))) if mono.size else 0.0)
        if not self._limit_hit and self._samples / self._rate >= self.max_seconds:
            self._limit_hit = True
            if self.on_limit:
                threading.Thread(target=self.on_limit, daemon=True).start()

    def start(self) -> None:
        import sounddevice as sd  # imported lazily: keeps the idle brain small

        if self._stream is not None:
            return
        self._chunks, self._samples, self._limit_hit = [], 0, False
        try:
            stream = sd.InputStream(samplerate=SAMPLE_RATE, channels=1, dtype="float32", callback=self._callback)
            self._rate = SAMPLE_RATE
        except Exception:
            # Some devices refuse 16 kHz; record at their native rate and resample later.
            native = int(sd.query_devices(kind="input")["default_samplerate"])
            stream = sd.InputStream(samplerate=native, channels=1, dtype="float32", callback=self._callback)
            self._rate = native
            log.info("mic doesn't support 16 kHz; recording at %d Hz", native)
        stream.start()
        self._stream = stream

    def stop(self) -> np.ndarray:
        """Stop recording and return 16 kHz mono float32 audio."""
        stream, self._stream = self._stream, None
        if stream is not None:
            stream.stop()
            stream.close()
        with self._lock:
            audio = np.concatenate(self._chunks) if self._chunks else np.zeros(0, dtype=np.float32)
            self._chunks = []
        return resample(audio, self._rate)
