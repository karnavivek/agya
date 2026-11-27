from __future__ import annotations

import numpy as np
import pytest

from agya_brain.llm.anthropic_provider import _to_claude
from agya_brain.llm.base import ToolCall
from agya_brain.voice.recorder import SAMPLE_RATE
from agya_brain.voice.wake import FRAME, Segmenter, parse_wake


@pytest.mark.parametrize(
    "heard, command",
    [
        ("Hey Agya, open calculator.", "open calculator."),
        ("Hey AG.", ""),
        ("Hey, A.G. close Chrome", "close Chrome"),
        ("Hey agia what time is it?", "what time is it?"),
        ("Okay Agya.", ""),
        ("Hey AJ, volume 30", "volume 30"),
        # how the user's own recordings came out
        ("Hey, Aga.", ""),
        ("Hey Agy.", ""),
        ("Hey AG. Hey AG. Hey AG.", ""),
        ("Hey Agya. Hey Agya. open Notepad", "open Notepad"),
    ],
)
def test_wake_phrases(heard: str, command: str) -> None:
    assert parse_wake(heard) == (True, command)


@pytest.mark.parametrize("heard", ["Hey again, how are you", "Agya open calculator", "I said hey to Agyan", "Hey, agenda for today"])
def test_not_wake_phrases(heard: str) -> None:
    assert parse_wake(heard)[0] is False


def _frames(signal: np.ndarray):
    for i in range(0, signal.size - FRAME + 1, FRAME):
        yield signal[i : i + FRAME]


def test_segmenter_cuts_one_phrase() -> None:
    rng = np.random.default_rng(0)
    quiet = rng.normal(0, 0.001, SAMPLE_RATE).astype(np.float32)  # 1 s room noise
    speech = (0.1 * np.sin(np.linspace(0, 2000, SAMPLE_RATE))).astype(np.float32)  # 1 s "speech"
    seg = Segmenter()
    out = [s for f in _frames(np.concatenate([quiet, speech, quiet])) if (s := seg.feed(f)) is not None]
    assert len(out) == 1
    assert 1.0 <= out[0].size / SAMPLE_RATE <= 2.5  # the speech plus pre-roll / trailing silence


def test_short_pause_after_the_name_keeps_one_phrase() -> None:
    rng = np.random.default_rng(2)
    quiet = lambda s: rng.normal(0, 0.001, int(SAMPLE_RATE * s)).astype(np.float32)  # noqa: E731
    word = lambda s: (0.1 * np.sin(np.linspace(0, 1500 * s, int(SAMPLE_RATE * s)))).astype(np.float32)  # noqa: E731
    # "Hey Agya" … 0.8 s pause … "open calculator"
    audio = np.concatenate([quiet(1), word(0.7), quiet(0.8), word(1.0), quiet(1.5)])
    seg = Segmenter()
    out = [s for f in _frames(audio) if (s := seg.feed(f)) is not None]
    assert len(out) == 1 and out[0].size / SAMPLE_RATE > 2.4


def test_name_said_again_keeps_waiting_instead_of_running_it() -> None:
    import time

    from agya_brain.voice.wake import WakeListener

    class Voice:
        def __init__(self) -> None:
            self.stt = type("S", (), {"transcribe": lambda self, a, prompt="x": "Hey Agya."})()
            self.sent: list[str] = []
            self.chimes = 0

        def wake_text(self, t: str) -> None:
            self.sent.append(t)

        def chime(self) -> None:
            self.chimes += 1

    v = Voice()
    w = WakeListener(v)  # type: ignore[arg-type]
    w.awaiting_until = time.monotonic() + 5  # we already heard "Hey Agya" and are waiting
    w._handle(np.zeros(SAMPLE_RATE * 2, dtype=np.float32))
    assert v.sent == [] and v.chimes == 1 and w.awaiting_until > time.monotonic()

    v.stt = type("S", (), {"transcribe": lambda self, a, prompt="x": "Hey Agya, open Notepad."})()
    w._handle(np.zeros(SAMPLE_RATE * 2, dtype=np.float32))
    assert v.sent == ["open Notepad."] and w.awaiting_until == 0.0


def test_wake_rereads_when_only_the_name_came_back() -> None:
    from agya_brain.voice.wake import WAKE_PROMPT, WakeListener

    class STT:
        def __init__(self) -> None:
            self.calls: list[str | None] = []

        def transcribe(self, audio, prompt="default"):
            self.calls.append(prompt)
            return "Hey Agya." if prompt == WAKE_PROMPT else "Hey Agya, open calculator."

    class Voice:
        def __init__(self) -> None:
            self.stt = STT()
            self.got: list[str] = []

        def wake_with_command(self, c: str) -> None:
            self.got.append(c)

        def wake_detected(self) -> None:
            self.got.append("<waiting>")

        def chime(self) -> None:
            pass

    v = Voice()
    WakeListener(v)._handle(np.zeros(int(SAMPLE_RATE * 2.5), dtype=np.float32))  # type: ignore[arg-type]
    assert v.got == ["open calculator."]
    assert len(v.stt.calls) == 2


def test_segmenter_ignores_silence() -> None:
    seg = Segmenter()
    quiet = np.random.default_rng(1).normal(0, 0.001, SAMPLE_RATE * 3).astype(np.float32)
    assert all(seg.feed(f) is None for f in _frames(quiet))


def test_claude_conversion_groups_tool_results() -> None:
    msgs = [
        {"role": "system", "content": "You are Agya."},
        {"role": "user", "content": "open notepad and calculator"},
        {
            "role": "assistant",
            "content": "",
            "tool_calls": [ToolCall("t1", "open_app", {"name": "Notepad"}), ToolCall("t2", "open_app", {"name": "Calculator"})],
            "raw": None,
        },
        {"role": "tool", "tool_call_id": "t1", "name": "open_app", "content": '{"app": "Notepad"}'},
        {"role": "tool", "tool_call_id": "t2", "name": "open_app", "content": "ERROR: not found"},
    ]
    system, conv = _to_claude(msgs)
    assert system == "You are Agya."
    assert [m["role"] for m in conv] == ["user", "assistant", "user"]
    assert [b["type"] for b in conv[1]["content"]] == ["tool_use", "tool_use"]
    results = conv[2]["content"]
    assert [r["tool_use_id"] for r in results] == ["t1", "t2"]  # both in ONE user message
    assert results[1]["is_error"] is True


def test_claude_raw_content_is_replayed_unchanged() -> None:
    raw = [object()]  # stands in for SDK content blocks (thinking + tool_use)
    _, conv = _to_claude([{"role": "user", "content": "hi"}, {"role": "assistant", "content": "", "raw": raw}])
    assert conv[1]["content"] is raw
