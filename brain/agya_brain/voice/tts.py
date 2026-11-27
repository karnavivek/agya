"""Spoken replies using the voices built into Windows (SAPI). Free, offline, no download.

All speech runs on one background thread (SAPI is a COM object and must stay on
the thread that created it). New speech interrupts old speech.
"""

from __future__ import annotations

import logging
import queue
import threading

log = logging.getLogger("agya.brain")

SVSF_ASYNC = 1
SVSF_PURGE = 2


class Speaker:
    def __init__(self, voice_name: str | None = None, rate: int = 1) -> None:
        self.voice_name = voice_name
        self.rate = rate
        self._q: queue.Queue[tuple[str, str]] = queue.Queue()
        self._thread = threading.Thread(target=self._run, name="tts", daemon=True)
        self._thread.start()

    def say(self, text: str) -> None:
        if text.strip():
            self._q.put(("say", text))

    def stop(self) -> None:
        self._q.put(("stop", ""))

    def _run(self) -> None:
        try:
            import comtypes
            import comtypes.client

            comtypes.CoInitialize()
            voice = comtypes.client.CreateObject("SAPI.SpVoice", dynamic=True)
            voice.Rate = self.rate
            if self.voice_name:
                voices = voice.GetVoices()
                for i in range(voices.Count):
                    token = voices.Item(i)
                    if self.voice_name.lower() in token.GetDescription().lower():
                        voice.Voice = token
                        break
        except Exception as exc:
            log.warning("text-to-speech unavailable: %s", exc)
            return

        while True:
            kind, text = self._q.get()
            try:
                if kind == "say":
                    voice.Speak(text, SVSF_ASYNC | SVSF_PURGE)
                else:
                    voice.Speak("", SVSF_ASYNC | SVSF_PURGE)
            except Exception as exc:
                log.warning("speak failed: %s", exc)
