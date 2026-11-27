"""Measure "Hey Agya" false triggers against real wake phrases.

    uv run python scripts/wake_false_triggers.py NEGATIVES_FOLDER [POSITIVES_FOLDER]

NEGATIVES_FOLDER: audio WITHOUT the wake word (talk, videos, TV). Each file is also tested
"through a speaker": quieter, muffled, with room echo and noise, like a video playing nearby.
POSITIVES_FOLDER (default brain/voice_samples): your own "Hey Agya" / "Hey AG" recordings.

Prints, per clip, what each Whisper pass heard and whether the wake check fired.
"""

from __future__ import annotations

import sys
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from agya_brain.config import data_dir, load_config  # noqa: E402
from agya_brain.voice.recorder import SAMPLE_RATE  # noqa: E402
from agya_brain.voice.stt import PROMPT, Transcriber  # noqa: E402
from agya_brain.voice.wake import WAKE_PROMPT, confirm_wake, parse_wake  # noqa: E402

sys.path.insert(0, str(Path(__file__).resolve().parent))
from test_recordings import AUDIO, decode_audio, phrases  # noqa: E402


STRICT = "--speakers" in sys.argv  # test as if the PC were playing sound
if STRICT:
    sys.argv.remove("--speakers")


def through_speaker(audio: np.ndarray, seed: int) -> np.ndarray:
    """Roughly how a video sounds to a laptop mic across the room."""
    rng = np.random.default_rng(seed)
    x = np.convolve(audio, np.ones(6) / 6, mode="same")  # muffled (low-pass)
    ir = rng.normal(0, 1, int(0.25 * SAMPLE_RATE)) * np.exp(-np.linspace(0, 8, int(0.25 * SAMPLE_RATE)))
    ir[0] = 6.0
    x = np.convolve(x, ir / np.abs(ir).sum() * 3, mode="full")[: audio.size + SAMPLE_RATE // 4]  # room echo
    x = x / (np.sqrt(np.mean(x * x)) + 1e-9) * 0.012  # quiet, like a real laptop mic
    x = x + rng.normal(0, 0.0025, x.size)  # room noise
    pad = np.zeros(int(0.3 * SAMPLE_RATE))
    return np.concatenate([pad, x, pad]).astype(np.float32)


def main() -> None:
    neg_dir = Path(sys.argv[1])
    pos_dir = Path(sys.argv[2]) if len(sys.argv) > 2 else Path(__file__).resolve().parents[1] / "voice_samples"
    cfg = load_config().voice
    stt = Transcriber(cfg.stt_model, data_dir() / "models", cfg.stt_device, cfg.stt_compute_type, cfg.language)
    stt.ensure_loaded()

    def check(clip: np.ndarray) -> tuple[bool, bool, str, str]:
        hinted = stt.transcribe(clip, prompt=WAKE_PROMPT)
        old = parse_wake(hinted)[0]
        if not old:
            return False, False, hinted, ""
        plain = stt.transcribe(clip, prompt=None)
        return old, confirm_wake(hinted, plain, strict=STRICT), hinted, plain

    pos = [p for f in sorted(pos_dir.glob("*")) if f.suffix.lower() in AUDIO for p in phrases(decode_audio(str(f)))]
    print(f"=== {len(pos)} real wake phrases (must fire)")
    p_old = p_new = 0
    for clip in pos:
        old, new, h, g = check(clip)
        p_old, p_new = p_old + old, p_new + new
        print(f"  old={'Y' if old else '-'} new={'Y' if new else '-'}  hinted={h!r}  plain={g!r}")

    negs = [f for f in sorted(neg_dir.glob("*")) if f.suffix.lower() in AUDIO]
    print(f"\n=== {len(negs)} negatives x 2 (clean, through a speaker) (must NOT fire)")
    n_old = n_new = n = 0
    for i, f in enumerate(negs):
        audio = decode_audio(str(f))
        for label, clip in (("clean", audio), ("speaker", through_speaker(audio, i))):
            n += 1
            old, new, h, g = check(clip)
            n_old, n_new = n_old + old, n_new + new
            if old or new:
                print(f"  old={'Y' if old else '-'} new={'Y' if new else '-'}  {f.name} [{label}] hinted={h!r} plain={g!r}")

    # Several seconds of continuous talk (a streamer, TV): what actually set Agya off.
    clips = [decode_audio(str(f)) for f in negs]
    gap = np.zeros(int(0.15 * SAMPLE_RATE), dtype=np.float32)
    longs = [np.concatenate([c for j in range(i, i + 4) for c in (clips[j % len(clips)], gap)]) for i in range(0, len(clips), 2)]
    print(f"\n=== {len(longs)} long talk clips through a speaker (must NOT fire)")
    for i, audio in enumerate(longs):
        n += 1
        old, new, h, g = check(through_speaker(audio, 100 + i))
        n_old, n_new = n_old + old, n_new + new
        if old or new:
            print(f"  old={'Y' if old else '-'} new={'Y' if new else '-'}  long {i} ({audio.size / SAMPLE_RATE:.1f} s) hinted={h!r} plain={g!r}")
    print(f"\nreal phrases detected: old {p_old}/{len(pos)}  new {p_new}/{len(pos)}")
    print(f"false triggers:        old {n_old}/{n}  new {n_new}/{n}")


if __name__ == "__main__":
    main()
