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
    assert v.sent == [] and v.chimes == 0 and w.awaiting_until > time.monotonic()  # one chime per "Hey Agya"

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
    assert v.stt.calls == [WAKE_PROMPT, None]  # the unhinted second opinion already had the command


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


# (name-hinted reading, unhinted reading) pairs taken from real use.
REAL_FALSE_WAKES = [
    ("Hey Agya.", "Sired in the pop hotel."),
    ("Hey Agya.", "I'm a little bit nervous. I'm a little bit nervous."),
    ("Hey Agya.", "I'm going to take a few minutes to take a few minutes."),
    ("Hey Agya.", "How are you doing?"),
    ("Hey Agya, I have calculated 24 multiplied by 27.", "I have calculated 24 multiplied by 27."),
    ("Hey Agya.", ""),
]
REAL_WAKES = [  # the user's own recordings
    ("Hey Agya.", "Hey, Aga."),
    ("Hey Agy.", "Hey edgy."),
    ("Hey AG. Hey AG.", "Hey G. Hey G. Hey G."),
    ("Hey Agya.", "heregia"),
    ("Hey Agya.", "here I go"),
    ("Hey Agya, open calculator.", "Hey, Aga, open calculator."),
]


@pytest.mark.parametrize("hinted, plain", REAL_FALSE_WAKES)
def test_false_wakes_from_real_use_are_rejected(hinted: str, plain: str) -> None:
    from agya_brain.voice.wake import confirm_wake

    assert parse_wake(hinted)[0]  # the old check fired on these
    assert not confirm_wake(hinted, plain)


@pytest.mark.parametrize("hinted, plain", REAL_WAKES)
def test_real_wakes_still_count(hinted: str, plain: str) -> None:
    from agya_brain.voice.wake import confirm_wake

    assert confirm_wake(hinted, plain)


def test_stricter_while_the_speakers_play() -> None:
    from agya_brain.voice.wake import confirm_wake

    assert confirm_wake("Hey Agya.", "Hey, Aga.", strict=True)  # sounds like the name
    assert not confirm_wake("Hey, Agya. This is annoying.", "Hey, Doug, this is annoying.", strict=True)
    assert not confirm_wake("Hey Agya.", "here I go", strict=True)  # just a greeting isn't enough


class _FollowVoice:
    """A stand-in VoiceIO for the follow-up tests."""

    def __init__(self, heard: str, speakers: bool = False) -> None:
        self.stt = type("S", (), {"transcribe": lambda _s, a, prompt="x": heard})()
        self.sent: list[str] = []
        self.timeouts = 0
        self.speakers = speakers

    def wake_text(self, t: str) -> None:
        self.sent.append(t)

    def follow_up_timeout(self) -> None:
        self.timeouts += 1

    def speakers_recently(self, _s: float) -> bool:
        return self.speakers

    def chime(self) -> None:
        pass


def _following(voice: _FollowVoice):
    import time

    from agya_brain.voice.wake import WakeListener

    w = WakeListener(voice)  # type: ignore[arg-type]
    w.start_follow_up(6)
    assert w.follow_up and w.awaiting_until > time.monotonic()
    w._handle(np.zeros(SAMPLE_RATE * 2, dtype=np.float32))
    return w


def test_follow_up_runs_the_next_task_without_the_wake_word() -> None:
    v = _FollowVoice("Open YouTube.")
    w = _following(v)
    assert v.sent == ["Open YouTube."] and not w.follow_up and w.awaiting_until == 0.0


def test_follow_up_no_thanks_ends_it() -> None:
    v = _FollowVoice("No, thanks.")
    w = _following(v)
    assert v.sent == [] and v.timeouts == 1 and w.awaiting_until == 0.0


def test_follow_up_ignores_noise_and_keeps_listening() -> None:
    v = _FollowVoice("you")
    w = _following(v)
    assert v.sent == [] and v.timeouts == 0 and w.follow_up and w.awaiting_until > 0


def test_follow_up_never_takes_a_playing_video_as_a_task() -> None:
    v = _FollowVoice("Welcome back to the stream.", speakers=True)
    w = _following(v)
    assert v.sent == [] and v.timeouts == 1 and not w.follow_up


def test_follow_up_verdicts() -> None:
    from agya_brain.voice.wake import follow_up_verdict

    assert follow_up_verdict("Open Notepad.") == "task"
    assert follow_up_verdict("That's all.") == "dismiss"
    assert follow_up_verdict("Thank you.") == "dismiss"
    assert follow_up_verdict("Hmm.") == "noise"
    assert follow_up_verdict("") == "noise"


def test_agyas_own_voice_doesnt_count_as_speakers_playing() -> None:
    import time

    from agya_brain.voice import VoiceIO

    v = VoiceIO.__new__(VoiceIO)  # just the speaker bookkeeping
    v._speakers_on, v._speakers_off_at = False, 0.0
    v._mute_until = time.monotonic() + 2  # Agya is talking
    v.speakers_playing(True)
    assert not v.speakers_recently(0.5)
    v._mute_until = 0.0  # a video plays
    v.speakers_playing(True)
    assert v.speakers_recently(0.5)


def test_echo_of_the_chime_never_rechimes() -> None:
    """Seen in real use: the chime's own echo was transcribed as '' and set off another
    chime, again and again."""
    import time

    from agya_brain.voice.wake import WakeListener

    class Voice:
        def __init__(self) -> None:
            self.stt = type("S", (), {"transcribe": lambda _s, a, prompt="x": ""})()
            self.chimes, self.sent = 0, []

        def chime(self) -> None:
            self.chimes += 1

        def wake_text(self, t: str) -> None:
            self.sent.append(t)

    v = Voice()
    w = WakeListener(v)  # type: ignore[arg-type]
    until = time.monotonic() + 5
    w.awaiting_until = until
    for _ in range(3):
        w._handle(np.zeros(SAMPLE_RATE, dtype=np.float32))
    assert v.chimes == 0 and v.sent == [] and w.awaiting_until == until  # quietly keeps waiting


def test_the_start_sound_is_one_short_tone() -> None:
    import io
    import wave

    from agya_brain.voice import _chime_wav

    with wave.open(io.BytesIO(_chime_wav())) as w:
        assert w.getnframes() / w.getframerate() <= 0.15
