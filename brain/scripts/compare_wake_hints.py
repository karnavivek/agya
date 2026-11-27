"""Pick the best spelling hint for "Hey Agya" detection.

Scores each candidate hint on:
  - your recordings in brain/voice_samples/ (should all trigger),
  - Windows-voice phrases that SHOULD trigger,
  - Windows-voice phrases that must NOT trigger (near-misses, everyday speech),
  - background noise / silence (must NOT trigger — hints can make Whisper "hear" the name).

    uv run python scripts/compare_wake_hints.py
"""

from __future__ import annotations

import sys
import tempfile
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parent))

from agya_brain.config import data_dir, load_config  # noqa: E402
from agya_brain.voice.recorder import SAMPLE_RATE  # noqa: E402
from agya_brain.voice.stt import Transcriber  # noqa: E402
from agya_brain.voice.wake import parse_wake  # noqa: E402
from stt_selftest import synthesize  # noqa: E402
from test_recordings import AUDIO, decode_audio, phrases  # noqa: E402

CANDIDATES = {"Hey Agya.": "Hey Agya.", "Hey Agya. Hey AG.": "Hey Agya. Hey AG.", "Agya, AG. (old)": "Agya, AG."}

SHOULD = ["Hey Agya, open calculator", "Hey Agya", "Hey A G", "Hey A G, what time is it", "Okay Agya, volume thirty"]
SHOULD_NOT = [
    "Hey, can you pass the salt",
    "I think the agenda is ready",
    "The agency called this morning",
    "Hey guys, let's go",
    "Hey Siri, what's the weather",
    "Hey Alexa, play music",
    "I agree with you completely",
    "Hey, are you coming tonight",
    "Open the window please",
    "Did you see the game yesterday",
]


def main() -> None:
    cfg = load_config().voice
    stt = Transcriber(cfg.stt_model, data_dir() / "models", cfg.stt_device, cfg.stt_compute_type, cfg.language)
    stt.ensure_loaded()

    real: list[np.ndarray] = []
    folder = Path(__file__).resolve().parents[1] / "voice_samples"
    for f in sorted(folder.glob("*")):
        if f.suffix.lower() in AUDIO:
            real += phrases(decode_audio(str(f)))

    rng = np.random.default_rng(0)
    noise = [
        rng.normal(0, 0.01, SAMPLE_RATE * 2).astype(np.float32),  # hiss
        (0.02 * np.sin(np.linspace(0, 2 * np.pi * 120 * 2, SAMPLE_RATE * 2))).astype(np.float32),  # hum
        np.zeros(SAMPLE_RATE * 2, dtype=np.float32),  # silence
        rng.normal(0, 0.03, SAMPLE_RATE * 3).astype(np.float32),  # louder noise
    ]
    with tempfile.TemporaryDirectory() as tmp:
        should = [synthesize(p, Path(tmp) / f"s{i}.wav") for i, p in enumerate(SHOULD)]
        should_not = [synthesize(p, Path(tmp) / f"n{i}.wav") for i, p in enumerate(SHOULD_NOT)]

    print(f"{len(real)} phrases from your recordings\n")
    for name, hint in CANDIDATES.items():
        r = sum(parse_wake(stt.transcribe(a, prompt=hint))[0] for a in real)
        s = sum(parse_wake(stt.transcribe(a, prompt=hint))[0] for a in should)
        false_hits = []
        for p, a in zip(SHOULD_NOT, should_not):
            heard = stt.transcribe(a, prompt=hint)
            if parse_wake(heard)[0]:
                false_hits.append(f"{p!r} -> {heard!r}")
        for i, a in enumerate(noise):
            heard = stt.transcribe(a, prompt=hint)
            if parse_wake(heard)[0]:
                false_hits.append(f"noise #{i} -> {heard!r}")
        print(f"[{name}]  your voice {r}/{len(real)} · Windows voice {s}/{len(should)} · false triggers {len(false_hits)}")
        for fh in false_hits:
            print("     FALSE:", fh)


if __name__ == "__main__":
    main()
