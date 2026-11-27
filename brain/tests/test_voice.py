from __future__ import annotations

import time
from typing import Any

import numpy as np

from agya_brain.config import DEFAULTS, VoiceConfig
from agya_brain.voice import VoiceIO
from agya_brain.voice.recorder import SAMPLE_RATE, resample


class Out:
    def __init__(self) -> None:
        self.sent: list[dict[str, Any]] = []

    def send(self, msg: dict[str, Any]) -> None:
        self.sent.append(msg)

    def wait_for(self, kind: str, timeout: float = 3.0) -> dict[str, Any]:
        end = time.time() + timeout
        while time.time() < end:
            for m in self.sent:
                if m["type"] == kind:
                    return m
            time.sleep(0.01)
        raise AssertionError(f"no {kind!r} message; got {self.sent}")


class FakeRecorder:
    def __init__(self, seconds: float) -> None:
        self.seconds = seconds
        self.active = False

    def start(self) -> None:
        self.active = True

    def stop(self) -> np.ndarray:
        self.active = False
        return np.zeros(int(self.seconds * SAMPLE_RATE), dtype=np.float32)


class FakeSTT:
    def __init__(self, text: str) -> None:
        self.text = text
        self.loaded = False

    def ensure_loaded(self) -> None:
        self.loaded = True

    def transcribe(self, audio: np.ndarray) -> str:
        return self.text

    def maybe_unload(self) -> None:
        pass


class FakeSpeaker:
    def __init__(self) -> None:
        self.said: list[str] = []
        self.stops = 0

    def say(self, text: str) -> None:
        self.said.append(text)

    def stop(self) -> None:
        self.stops += 1


CFG = VoiceConfig(**DEFAULTS["voice"])


def make(seconds: float, text: str = "open calculator") -> tuple[VoiceIO, Out, FakeSpeaker]:
    out, speaker = Out(), FakeSpeaker()
    return VoiceIO(CFG, out, recorder=FakeRecorder(seconds), transcriber=FakeSTT(text), speaker=speaker), out, speaker


def test_push_to_talk_produces_transcript() -> None:
    v, out, speaker = make(1.5)
    v.start_listening()
    assert out.sent[0] == {"type": "listening"}
    assert speaker.stops == 1  # starting to talk interrupts Agya's speech
    v.stop_listening()
    msg = out.wait_for("transcript")
    assert msg["text"] == "open calculator" and msg["reason"] == "ok" and msg["audio_s"] == 1.5


def test_tap_is_ignored() -> None:
    v, out, _ = make(0.1)
    v.start_listening()
    v.stop_listening()
    msg = out.wait_for("transcript")
    assert msg["text"] == "" and msg["reason"] == "too_short"


def test_cancel() -> None:
    v, out, _ = make(2.0)
    v.start_listening()
    v.cancel_listening()
    assert out.wait_for("transcript")["reason"] == "cancelled"


def test_speak_respects_setting() -> None:
    v, _, speaker = make(1.0)
    v.speak("Opening Calculator")
    assert speaker.said == ["Opening Calculator"]


def test_resample_length() -> None:
    audio = np.ones(48_000, dtype=np.float32)  # 1 s at 48 kHz
    assert resample(audio, 48_000).size == SAMPLE_RATE
