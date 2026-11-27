"""Check local speech-to-text without a microphone.

Windows' built-in voice speaks a few commands into WAV files, then the local
Whisper model transcribes them and we print what it heard and how fast.

    uv run python scripts/stt_selftest.py            # uses the model from config.json
    uv run python scripts/stt_selftest.py tiny.en    # try another size
"""

from __future__ import annotations

import sys
import tempfile
import time
import wave
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from agya_brain.config import data_dir, load_config  # noqa: E402
from agya_brain.voice.stt import Transcriber  # noqa: E402

PHRASES = [
    "Open Calculator",
    "Hey Agya, close Google Chrome",
    "Set the volume to thirty percent",
    "Search YouTube for lo-fi beats",
    "Open the app I use for quick notes",
]


def synthesize(text: str, path: Path) -> np.ndarray:
    import comtypes.client

    fmt = comtypes.client.CreateObject("SAPI.SpAudioFormat", dynamic=True)
    fmt.Type = 18  # SAFT16kHz16BitMono
    stream = comtypes.client.CreateObject("SAPI.SpFileStream", dynamic=True)
    stream.Format = fmt
    stream.Open(str(path), 3)  # SSFMCreateForWrite
    voice = comtypes.client.CreateObject("SAPI.SpVoice", dynamic=True)
    voice.AudioOutputStream = stream
    voice.Speak(text)
    stream.Close()
    with wave.open(str(path), "rb") as w:
        pcm = np.frombuffer(w.readframes(w.getnframes()), dtype=np.int16)
    return pcm.astype(np.float32) / 32768.0


def main() -> None:
    cfg = load_config().voice
    model = sys.argv[1] if len(sys.argv) > 1 else cfg.stt_model
    stt = Transcriber(model, data_dir() / "models", cfg.stt_device, cfg.stt_compute_type, cfg.language)
    t0 = time.perf_counter()
    stt.ensure_loaded()
    print(f"model {model}: loaded in {time.perf_counter() - t0:.1f}s (first run also downloads it)\n")
    with tempfile.TemporaryDirectory() as tmp:
        for i, phrase in enumerate(PHRASES):
            audio = synthesize(phrase, Path(tmp) / f"{i}.wav")
            t = time.perf_counter()
            heard = stt.transcribe(audio)
            ms = (time.perf_counter() - t) * 1000
            print(f"said : {phrase}\nheard: {heard}\n       {audio.size / 16000:.1f}s audio -> {ms:.0f} ms\n")


if __name__ == "__main__":
    main()
