"""Local speech-to-text with faster-whisper (runs on your PC, no internet after the
first model download).

To stay light, the model is NOT kept in memory all the time: it starts loading the
moment you press push-to-talk (while you're still speaking) and is unloaded after
a few idle minutes.
"""

from __future__ import annotations

import gc
import logging
import threading
import time
from pathlib import Path

import numpy as np

log = logging.getLogger("agya.brain")

# Helps Whisper spell the assistant's name. Keep it to the name only: example commands
# here bias what it hears (an earlier prompt containing "open Claude" turned
# "open calculator" into "open Claude").
PROMPT = "Hey Agya."


class Transcriber:
    def __init__(
        self,
        model: str,
        models_dir: Path,
        device: str = "cpu",
        compute_type: str = "int8",
        language: str | None = "en",
        unload_after_s: float = 600,
    ) -> None:
        self.model_name = model
        self.models_dir = models_dir
        self.device = device
        self.compute_type = compute_type
        self.language = language
        self.unload_after_s = unload_after_s
        self._model = None
        self._lock = threading.Lock()
        self._last_used = 0.0

    @property
    def loaded(self) -> bool:
        return self._model is not None

    def ensure_loaded(self) -> None:
        with self._lock:
            if self._model is not None:
                return
            t0 = time.perf_counter()
            from faster_whisper import WhisperModel

            cached = self.models_dir.exists() and any(self.models_dir.glob(f"models--*faster-whisper-{self.model_name}"))
            self._model = WhisperModel(
                self.model_name,
                device=self.device,
                compute_type=self.compute_type,
                download_root=str(self.models_dir),
                cpu_threads=4,  # as fast as all 16 threads for short commands, less memory
                local_files_only=cached,  # once downloaded, never contact the internet
            )
            log.info("speech model %s loaded in %.1fs", self.model_name, time.perf_counter() - t0)
            self._last_used = time.monotonic()

    def transcribe(self, audio: np.ndarray, prompt: str | None = PROMPT, hotwords: str | None = None) -> str:
        self.ensure_loaded()
        with self._lock:
            segments, _info = self._model.transcribe(  # type: ignore[union-attr]
                audio,
                language=self.language,
                beam_size=1,
                vad_filter=True,
                initial_prompt=prompt,
                hotwords=hotwords,
                condition_on_previous_text=False,
                without_timestamps=True,
            )
            text = " ".join(s.text.strip() for s in segments).strip()
            self._last_used = time.monotonic()
        return text

    def maybe_unload(self) -> None:
        with self._lock:
            if self._model is not None and time.monotonic() - self._last_used > self.unload_after_s:
                self._model = None
                gc.collect()
                log.info("speech model unloaded after %.0fs idle", self.unload_after_s)
