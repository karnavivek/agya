"""See how Agya hears YOUR voice saying "Hey Agya" / "Hey AG".

Put recordings (mp3, m4a, wav, ogg…) in brain/voice_samples/ — one phrase per file, or
one long recording with pauses between phrases (it's split automatically). Then:

    uv run python scripts/test_recordings.py
    uv run python scripts/test_recordings.py path/to/folder

For every phrase it prints what Whisper heard with each spelling hint and whether the
wake phrase matched, then a score per hint. Nothing is uploaded; the folder is git-ignored.
"""

from __future__ import annotations

import sys
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from agya_brain.config import data_dir, load_config  # noqa: E402
from agya_brain.voice.recorder import SAMPLE_RATE  # noqa: E402
from agya_brain.voice.stt import PROMPT, Transcriber  # noqa: E402
from agya_brain.voice.wake import FRAME, WAKE_PROMPT, Segmenter, parse_wake  # noqa: E402

AUDIO = {".mp3", ".m4a", ".wav", ".ogg", ".flac", ".aac", ".webm", ".opus"}
HINTS = {"wake hint": WAKE_PROMPT, "general hint": PROMPT, "no hint": None, "names list": "Hey Agya. Hey AG."}


def phrases(audio: np.ndarray) -> list[np.ndarray]:
    """Split a recording into spoken phrases the same way the live listener does."""
    seg = Segmenter()
    out = [s for i in range(0, audio.size - FRAME + 1, FRAME) if (s := seg.feed(audio[i : i + FRAME])) is not None]
    tail = np.zeros(int(SAMPLE_RATE * 1.5), dtype=np.float32)  # flush a phrase that runs to the end
    out += [s for i in range(0, tail.size - FRAME + 1, FRAME) if (s := seg.feed(tail[i : i + FRAME])) is not None]
    return [p for p in out if p.size / SAMPLE_RATE >= 0.4] or [audio]


def decode_audio(path: str) -> np.ndarray:
    """Any audio file -> 16 kHz mono float32 (uses PyAV, installed with faster-whisper)."""
    import av

    resampler = av.AudioResampler(format="s16", layout="mono", rate=SAMPLE_RATE)
    chunks: list[np.ndarray] = []
    with av.open(path) as container:
        for frame in container.decode(audio=0):
            for out in resampler.resample(frame):
                chunks.append(out.to_ndarray().reshape(-1))
        for out in resampler.resample(None):  # flush
            chunks.append(out.to_ndarray().reshape(-1))
    pcm = np.concatenate(chunks) if chunks else np.zeros(0, dtype=np.int16)
    return pcm.astype(np.float32) / 32768.0


def main() -> None:
    folder = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).resolve().parents[1] / "voice_samples"
    files = sorted(f for f in folder.glob("*") if f.suffix.lower() in AUDIO)
    if not files:
        print(f"No recordings in {folder} (looked for {', '.join(sorted(AUDIO))})")
        return
    cfg = load_config().voice
    stt = Transcriber(cfg.stt_model, data_dir() / "models", cfg.stt_device, cfg.stt_compute_type, cfg.language)
    stt.ensure_loaded()

    scores = {h: 0 for h in HINTS}
    total = 0
    for f in files:
        audio = decode_audio(str(f))
        parts = phrases(audio)
        print(f"\n=== {f.name}  ({audio.size / SAMPLE_RATE:.1f} s, {len(parts)} phrase(s))")
        for n, part in enumerate(parts, 1):
            total += 1
            level = float(np.sqrt(np.mean(part * part)))
            print(f"  phrase {n}: {part.size / SAMPLE_RATE:.1f} s, level {level:.3f}")
            for name, hint in HINTS.items():
                heard = stt.transcribe(part, prompt=hint)
                ok, command = parse_wake(heard)
                scores[name] += ok
                print(f"    {'WAKE' if ok else '  - '} [{name:12}] {heard!r}" + (f"  -> command {command!r}" if command else ""))
    print(f"\nWake phrase detected (out of {total} phrases):")
    for name, s in sorted(scores.items(), key=lambda kv: -kv[1]):
        print(f"  {name:12} {s}/{total}")
    print("\n(Phrases without the wake word should NOT match — mention which files those are.)")


if __name__ == "__main__":
    main()
