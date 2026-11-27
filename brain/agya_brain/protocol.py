"""The wire between Rust and Python: one JSON object per line.

stdout -> messages TO Rust. Nothing else may be printed to stdout!
stderr -> human-readable logs (Rust forwards them to its own log).
stdin  <- messages FROM Rust.

Rust -> Python
    {"type": "chat", "request_id": "r1", "text": "open the app I use for notes"}
    {"type": "tool_result", "call_id": "c1", "ok": true, "result": {...}}
    {"type": "cancel", "request_id": "r1"}
    {"type": "ping"} / {"type": "shutdown"}

Python -> Rust
    {"type": "ready", "provider": "ollama", "model": "qwen3.5:4b"}
    {"type": "tool_call", "request_id": "r1", "call_id": "c1", "name": "open_app", "args": {...}}
    {"type": "progress", "request_id": "r1", "text": "Opening Notepad"}
    {"type": "final", "request_id": "r1", "text": "Done."}
    {"type": "error", "request_id": "r1", "message": "..."}
    {"type": "pong"}
"""

from __future__ import annotations

import itertools
import json
import logging
import sys
import threading
from concurrent.futures import Future
from typing import Any, Iterator, Protocol, TextIO

log = logging.getLogger("agya.brain")


class ToolRunner(Protocol):
    """Anything that can run a tool on the Rust side (the real Bridge, or a fake in tests)."""

    def call_tool(self, request_id: str, name: str, args: dict[str, Any], timeout: float = 30.0) -> dict[str, Any]: ...

    def send(self, msg: dict[str, Any]) -> None: ...


class Bridge:
    def __init__(self, inp: TextIO | None = None, out: TextIO | None = None) -> None:
        self._in = inp or sys.stdin
        self._out = out or sys.stdout
        self._write_lock = threading.Lock()
        self._pending: dict[str, Future[dict[str, Any]]] = {}
        self._ids = itertools.count(1)

    def send(self, msg: dict[str, Any]) -> None:
        # ensure_ascii keeps the pipe safe regardless of the console code page.
        line = json.dumps(msg, ensure_ascii=True)
        with self._write_lock:
            self._out.write(line + "\n")
            self._out.flush()

    def call_tool(self, request_id: str, name: str, args: dict[str, Any], timeout: float = 30.0) -> dict[str, Any]:
        """Ask Rust to run a tool and block until it answers (or times out)."""
        call_id = f"c{next(self._ids)}"
        fut: Future[dict[str, Any]] = Future()
        self._pending[call_id] = fut
        self.send({"type": "tool_call", "request_id": request_id, "call_id": call_id, "name": name, "args": args})
        try:
            return fut.result(timeout=timeout)
        except TimeoutError:
            return {"ok": False, "error": f"tool '{name}' timed out after {timeout:.0f}s"}
        finally:
            self._pending.pop(call_id, None)

    def resolve(self, msg: dict[str, Any]) -> None:
        fut = self._pending.get(str(msg.get("call_id")))
        if fut is None or fut.done():
            log.warning("tool_result for unknown call %s", msg.get("call_id"))
            return
        fut.set_result({"ok": bool(msg.get("ok")), "result": msg.get("result"), "error": msg.get("error")})

    def _lines(self) -> Iterator[str]:
        """Lines from Rust. On Windows (a real pipe) we never sit in a blocking read:
        a pending synchronous ReadFile on stdin makes native libraries that check the
        std handles while loading (numpy, pydantic-core…) hang in other threads. So we
        peek for available bytes and only read what's there."""
        if sys.platform != "win32" or self._in is not sys.stdin:
            yield from self._in
            return
        import ctypes
        import msvcrt
        import os
        import time

        fd = sys.stdin.fileno()
        handle = msvcrt.get_osfhandle(fd)
        if ctypes.windll.kernel32.GetFileType(handle) != 3:  # not a pipe (e.g. a console): plain reads
            yield from self._in
            return
        avail = ctypes.c_ulong(0)
        buf = b""
        while True:
            ok = ctypes.windll.kernel32.PeekNamedPipe(handle, None, 0, None, ctypes.byref(avail), None)
            if not ok:
                break  # Rust closed the pipe
            if avail.value == 0:
                time.sleep(0.02)
                continue
            buf += os.read(fd, avail.value)
            *lines, buf = buf.split(b"\n")
            for line in lines:
                yield line.decode("utf-8", errors="replace")
        if buf:
            yield buf.decode("utf-8", errors="replace")

    def messages(self) -> Iterator[dict[str, Any]]:
        for raw in self._lines():
            raw = raw.strip()
            if not raw:
                continue
            try:
                msg = json.loads(raw)
            except json.JSONDecodeError:
                log.warning("ignoring non-JSON line from Rust: %.200s", raw)
                continue
            if isinstance(msg, dict):
                yield msg
