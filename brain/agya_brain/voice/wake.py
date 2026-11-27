"""Hands-free "Hey Agya" / "Hey AG".

There is no ready-made wake-word model for "Agya", so this uses a two-stage approach
that runs entirely on the PC:

  1. A cheap loudness detector watches the mic and cuts out each spoken phrase
     (silence costs almost nothing).
  2. Only those short phrases go to the local Whisper model, and we check whether the
     text starts with "Hey Agya" / "Hey AG" (and common mis-hearings).

"Hey Agya, open Calculator"  → runs "open Calculator" straight away.
"Hey Agya" … (pause) … "open Calculator" → waits up to 6 s for the command.
"""

from __future__ import annotations

import logging
import queue
import re
import threading
import time
from collections import deque
from typing import TYPE_CHECKING

import numpy as np

from .recorder import SAMPLE_RATE

if TYPE_CHECKING:  # pragma: no cover
    from . import VoiceIO

log = logging.getLogger("agya.brain")

FRAME = 480  # 30 ms at 16 kHz
FRAME_S = FRAME / SAMPLE_RATE

# Spelling hint for Whisper, chosen on the user's REAL recordings (scripts/compare_wake_hints.py):
#   "Hey Agya. Hey AG."  23/23 real phrases · 4/5 Windows-voice · 0 false triggers (10 sentences + noise)
#   "Agya, AG." (old)     5/23 real phrases — it heard "Hey, Aga." and dropped the "Hey"
#   no hint               1/23
# (The old hint had looked best on a synthetic Windows voice only — real voices matter.)
WAKE_PROMPT = "Hey Agya. Hey AG."

# "hey agya", "hey ag", "hey, A.G.", "ok agya", and how Whisper tends to mis-hear the name.
_WAKE = re.compile(
    r"^\W*(?:hey|hi|hay|hai|heya|okay|ok)[\s,.!-]+"
    r"(?:agya|aagya|agia|aagia|agiya|agyaa|aggie|aggy|agee|agy|aga|agi|ajia|ajya|adya|egya|a\.?\s?g\.?|ag|aj)"
    r"(?![a-z])[\s,.!?-]*(?P<rest>.*)$",
    re.IGNORECASE,
)


def parse_wake(text: str) -> tuple[bool, str]:
    """(said the wake phrase?, the command that followed it — may be empty)."""
    m = _WAKE.match(text.strip())
    if not m:
        return False, ""
    rest = m.group("rest").strip()
    # "Hey AG. Hey AG. open Notepad" (seen in real recordings): drop every repeat of the name.
    while (again := _WAKE.match(rest)) is not None:
        rest = again.group("rest").strip()
    return True, rest if re.search(r"[A-Za-z0-9]", rest) else ""


# How a real "Hey Agya" starts when read WITHOUT the name hint (from the user's recordings):
# "Hey, Aga." · "Hey edgy." · "Hey G." · "here I go" · "heregia" · "Hehehe…"
_GREETING = re.compile(r"^(?:hey\w*|he+(?:he)*\w*|hi|hay|hai|here\w*|okay|ok)$")
_NAMEY = re.compile(r"^(?:g|ag|aj|aa)$|agy|agi|aga|agg|ajy|ajia|adya|egya|egia|edgy")


def _words(text: str) -> list[str]:
    return re.findall(r"[a-z0-9']+", text.lower())


def confirm_wake(hinted: str, plain: str, strict: bool = False) -> bool:
    """Was the wake phrase really said? `hinted` is Whisper's reading with the name as a
    hint, `plain` a second reading of the same clip with no hint at all.

    With the name as a hint, Whisper tends to "hear" it in any unclear speech (a video
    playing nearby became "Hey Agya."), while the plain reading shows what was actually
    said ("How are you doing?"). Real wake phrases leave room for the name in the plain
    reading: it starts with a greeting or something name-like ("Hey, a guy…", "Aga…"),
    followed by the same command.

    strict (the PC's speakers are playing): a greeting isn't enough ("Hey, Doug…" in a
    video), something must sound like the name ("Aga", "edgy", "A.G.")."""
    if parse_wake(plain)[0]:
        return True
    pw = _words(plain)
    if not pw:
        return False  # nothing recognisable at all: the "name" was made up
    cw = _words(parse_wake(hinted)[1])
    if cw:
        # "Hey Agya, open Notepad": the plain reading must have the command too, with a
        # short bit before it where the name was said.
        k = min(2, len(cw))
        starts = [i for i in range(len(pw) - k + 1) if pw[i : i + k] == cw[:k]]
        prefix = pw[: starts[0]] if starts else pw[: max(0, len(pw) - len(cw))]
        if not 1 <= len(prefix) <= 4:
            return False  # no room for the name before the command
    else:
        prefix = pw[:4]  # just the name (maybe repeated): look at how it starts
    if any(_NAMEY.search(w) for w in prefix):
        return True
    return not strict and bool(_GREETING.match(prefix[0]))


class Segmenter:
    """Splits a stream of 30 ms frames into spoken phrases using loudness only."""

    # end_silence_s: 1.0 s, so a natural pause after "Hey Agya" doesn't split off the command
    # (0.7 s did in real use: only "Hey Agya" reached the model).
    def __init__(self, start_frames: int = 3, end_silence_s: float = 1.0, max_s: float = 10.0, preroll_s: float = 0.3):
        self.start_frames = start_frames
        self.end_frames = int(end_silence_s / FRAME_S)
        self.max_frames = int(max_s / FRAME_S)
        self.pre: deque[np.ndarray] = deque(maxlen=int(preroll_s / FRAME_S))
        self.noise = 0.004  # running estimate of the room's background level
        self.reset()

    def reset(self) -> None:
        self.buf: list[np.ndarray] = []
        self.in_speech = False
        self.loud = 0
        self.quiet = 0
        self.pre.clear()

    def _threshold(self) -> float:
        # Floor 0.005: a real user's speech measured only 0.008–0.009 on a laptop mic,
        # right at the old 0.008 floor. The room-noise term (×3) still filters background.
        return max(self.noise * 3.0, 0.005)

    def feed(self, frame: np.ndarray) -> np.ndarray | None:
        rms = float(np.sqrt(np.mean(frame * frame))) if frame.size else 0.0
        thr = self._threshold()
        if not self.in_speech:
            self.pre.append(frame)
            if rms > thr:
                self.loud += 1
                if self.loud >= self.start_frames:
                    self.in_speech, self.buf, self.quiet = True, list(self.pre), 0
            else:
                self.loud = 0
                self.noise = 0.97 * self.noise + 0.03 * rms  # learn the room only while quiet
            return None
        self.buf.append(frame)
        self.quiet = self.quiet + 1 if rms < thr * 0.7 else 0
        if self.quiet >= self.end_frames or len(self.buf) >= self.max_frames:
            seg = np.concatenate(self.buf)
            if len(self.buf) >= self.max_frames:
                # Constant noise (fan, music)? Raise the bar so we stop transcribing it.
                self.noise = max(self.noise, float(np.sqrt(np.mean(seg * seg))) * 0.5)
            self.reset()
            return seg
        return None


# After a task, the next phrase is taken as a new task without "Hey Agya" (follow-up).
# These end that early ("no thanks"), or are just noise Whisper likes to invent.
_DISMISS = {
    "no", "nope", "no thanks", "no thank you", "nothing", "that's all", "that's it", "thats all", "thats it",
    "thanks", "thank you", "stop", "bye", "goodbye", "done", "cancel", "never mind", "nevermind", "i'm done",
}
_NOISE = {"you", "uh", "um", "umm", "hmm", "mm", "oh", "ah", "huh", "okay", "ok", "the", "a"}


def follow_up_verdict(text: str) -> str:
    """What a phrase heard during a follow-up means: "task", "dismiss" or "noise"."""
    said = " ".join(_words(text))
    if not said or said in _NOISE:
        return "noise"
    return "dismiss" if said in _DISMISS else "task"


class WakeListener(threading.Thread):
    COMMAND_WAIT_S = 8.0

    def __init__(self, voice: VoiceIO) -> None:
        super().__init__(name="wake", daemon=True)
        self.voice = voice
        self.frames: queue.Queue[np.ndarray] = queue.Queue(maxsize=400)
        self.seg = Segmenter()
        self.awaiting_until = 0.0  # > now: the next phrase is the command
        self.follow_up = False  # the wait is a follow-up after a finished task
        self._stop = threading.Event()

    def start_follow_up(self, seconds: float) -> None:
        """A task just finished: take the next phrase (within `seconds`) as a new task."""
        self.follow_up = True
        self.awaiting_until = time.monotonic() + seconds

    def stop(self) -> None:
        self._stop.set()

    def _callback(self, indata, frames, _time, status) -> None:
        try:
            self.frames.put_nowait(indata[:, 0].copy())
        except queue.Full:
            pass  # we're behind (e.g. transcribing); dropping audio is fine here

    def run(self) -> None:
        import sounddevice as sd

        self.voice.stt.ensure_loaded()
        with sd.InputStream(samplerate=SAMPLE_RATE, channels=1, dtype="float32", blocksize=FRAME, callback=self._callback):
            log.info('listening for "Hey Agya"')
            while not self._stop.is_set():
                try:
                    frame = self.frames.get(timeout=0.5)
                except queue.Empty:
                    continue
                if self.voice.wake_paused():
                    self.seg.reset()
                    if self.awaiting_until:
                        # Agya is talking (its reply) or recording: the waiting time
                        # only starts counting once it's quiet again.
                        self.awaiting_until += FRAME_S
                    continue
                segment = self.seg.feed(frame)
                now = time.monotonic()
                if segment is None:
                    if self.awaiting_until and now > self.awaiting_until and not self.seg.in_speech:
                        self.awaiting_until = 0.0
                        if self.follow_up:
                            self.follow_up = False
                            log.info("no follow-up task; going back to waiting for \"Hey Agya\"")
                            self.voice.follow_up_timeout()
                        else:
                            log.info("no command heard within %.0f s after the wake phrase", self.COMMAND_WAIT_S)
                            self.voice.wake_timeout()
                    continue
                self._handle(segment)

    def _handle(self, segment: np.ndarray) -> None:
        seconds = segment.size / SAMPLE_RATE
        level = float(np.sqrt(np.mean(segment * segment)))
        if seconds < 0.4:
            return
        if self.awaiting_until:
            # "Hey Agya" … then the command as its own phrase (or a follow-up task).
            if self.follow_up and getattr(self.voice, "speakers_recently", lambda _s: False)(seconds + 0.5):
                # A video or music is playing: its voices must not become tasks.
                # (Saying "Hey Agya" still works, through the normal check.)
                log.info("follow-up: ignored %.1f s of sound while the speakers were playing", seconds)
                self.follow_up = False
                self.awaiting_until = 0.0
                self.voice.follow_up_timeout()
                self._handle(segment)  # still counts if it was "Hey Agya, …"
                return
            log.info("command phrase: %.1f s of audio (level %.3f)", seconds, level)
            text = self.voice.stt.transcribe(segment)
            again, rest = parse_wake(text)
            if again:
                text = rest  # "Hey Agya, open X" said again in full → keep just the command
            if self.follow_up and not again:
                verdict = follow_up_verdict(text)
                if verdict == "noise":
                    log.info("follow-up: ignored %r", text)
                    return
                if verdict == "dismiss":
                    log.info("follow-up: %r — done for now", text)
                    self.follow_up = False
                    self.awaiting_until = 0.0
                    self.voice.follow_up_timeout()
                    return
            if not again and follow_up_verdict(text) == "noise":
                # Nothing recognisable (often just the echo of our own chime): keep waiting,
                # quietly. Chiming again here made the chime repeat over and over.
                log.info("command phrase was only noise (%r); still waiting", text)
                return
            self.follow_up = False
            if not text.strip():
                # Only the name again (seen in real use: the reply was "Hello! How can I help?").
                # Keep waiting instead of sending "Hey Agya" to the AI as a command. No new
                # chime: one per "Hey Agya" is enough.
                log.info("heard the name again; still waiting for the command")
                self.awaiting_until = time.monotonic() + self.COMMAND_WAIT_S
                return
            self.awaiting_until = 0.0
            self.voice.wake_text(text)
            return
        t0 = time.perf_counter()
        text = self.voice.stt.transcribe(segment, prompt=WAKE_PROMPT)
        ok, command = parse_wake(text)
        log.debug("wake check %r (%.1fs audio, %d ms) -> %s", text, seconds, (time.perf_counter() - t0) * 1000, ok)
        if not ok:
            return
        # Second opinion without the name hint: with the hint, Whisper "hears" the name in
        # any unclear speech, e.g. a video playing nearby.
        plain = self.voice.stt.transcribe(segment, prompt=None)
        speakers = getattr(self.voice, "speakers_recently", lambda _s: False)(seconds + 2.5)
        if not confirm_wake(text, plain, strict=speakers):
            log.info(
                "ignored a false wake: %r, but without the hint it was %r%s",
                text, plain, " (speakers playing)" if speakers else "",
            )
            return
        ok2, command2 = parse_wake(plain)
        if not command and ok2 and command2:
            text, command = plain, command2  # the unhinted reading caught the command too
        if not command and seconds > 1.6:
            # A longer clip but only the name came back: the name hint can make Whisper
            # stop early. Re-read the same audio with the general hint to recover the rest.
            text2 = self.voice.stt.transcribe(segment)
            ok2, command2 = parse_wake(text2)
            log.info("re-read %.1f s clip: %r", seconds, text2)
            if ok2 and command2:
                text, command = text2, command2
        log.info("wake phrase heard: %r (%.1f s audio, level %.3f)", text, seconds, level)
        if command:
            self.voice.wake_with_command(command)
        else:
            log.info("waiting for your command…")
            self.voice.chime()  # tell the user Agya is listening
            self.awaiting_until = time.monotonic() + self.COMMAND_WAIT_S
            self.voice.wake_detected()
