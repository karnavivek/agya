"""Check "Hey Agya" detection without a microphone: Windows speaks the phrases into WAV
files, the local Whisper model transcribes them, and we run the wake-phrase matcher.

    uv run python scripts/wake_selftest.py
"""

from __future__ import annotations

import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parent))

from agya_brain.config import data_dir, load_config  # noqa: E402
from agya_brain.voice.stt import Transcriber  # noqa: E402
from agya_brain.voice.wake import WAKE_PROMPT, parse_wake  # noqa: E402
from stt_selftest import synthesize  # noqa: E402

CASES = [
    ("Hey Agya, open calculator", True),
    ("Hey Agya", True),
    ("Hey A G", True),
    ("Hey A G, what time is it", True),
    ("Okay Agya, volume thirty", True),
    ("Hey, can you pass the salt", False),
    ("I think the agenda is ready", False),
]


def main() -> None:
    cfg = load_config().voice
    stt = Transcriber(cfg.stt_model, data_dir() / "models", cfg.stt_device, cfg.stt_compute_type, cfg.language)
    stt.ensure_loaded()
    right = 0
    with tempfile.TemporaryDirectory() as tmp:
        for i, (phrase, expected) in enumerate(CASES):
            audio = synthesize(phrase, Path(tmp) / f"{i}.wav")
            t = time.perf_counter()
            heard = stt.transcribe(audio, prompt=WAKE_PROMPT)
            ok, command = parse_wake(heard)
            right += ok == expected
            mark = "OK " if ok == expected else "MISS"
            print(f"{mark} said {phrase!r:32} heard {heard!r:38} wake={ok} command={command!r} ({(time.perf_counter() - t) * 1000:.0f} ms)")
    print(f"\n{right}/{len(CASES)} correct")


if __name__ == "__main__":
    main()
