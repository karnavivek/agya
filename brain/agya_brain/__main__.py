"""Entry point.

    python -m agya_brain          # normal mode: started by the Rust core, JSON over stdio
    python -m agya_brain --repl   # dev mode: chat in your terminal; tools are only printed
"""

from __future__ import annotations

import os

# Must be set before numpy is imported anywhere: its maths library otherwise reserves a
# work buffer per CPU thread (~350 MB on a 16-thread CPU) that speech recognition doesn't need.
os.environ.setdefault("OPENBLAS_NUM_THREADS", "1")

import argparse  # noqa: E402
import logging
import sys
import threading
from concurrent.futures import ThreadPoolExecutor
from typing import Any

from . import __version__
from .agent import Agent
from .config import load_config
from .llm import LLMError, make_provider
from .protocol import Bridge

log = logging.getLogger("agya.brain")


def _warmup(provider: Any) -> None:
    try:
        provider.warmup()
        log.info("model %s warmed up", provider.model)
    except Exception as exc:
        log.warning("warmup failed: %s", exc)


def serve() -> None:
    # Rust writes UTF-8; make sure we read it that way whatever the console code page is.
    sys.stdin.reconfigure(encoding="utf-8")  # type: ignore[union-attr]
    cfg = load_config()
    provider = make_provider(cfg.llm)
    bridge = Bridge()
    agent = Agent(provider, bridge, cfg.agent)
    pool = ThreadPoolExecutor(max_workers=2, thread_name_prefix="chat")

    if cfg.llm.warmup:
        threading.Thread(target=_warmup, args=(provider,), daemon=True).start()

    # Voice is created on first use, so an Agya that's only typed to stays small
    # (numpy, the mic and the speech model are never loaded).
    voice: Any = None

    def get_voice() -> Any:
        nonlocal voice
        if voice is None:
            from .voice import VoiceIO

            voice = VoiceIO(cfg.voice, bridge)
        return voice

    def fetch_speech_model() -> None:
        from .voice import download_speech_model, speech_model_cached

        if not speech_model_cached(cfg.voice.stt_model):
            try:
                download_speech_model(cfg.voice.stt_model)
            except Exception as exc:
                log.warning("couldn't download speech model %s: %s", cfg.voice.stt_model, exc)

    threading.Thread(target=fetch_speech_model, name="stt-download", daemon=True).start()

    def handle_chat(msg: dict[str, Any]) -> None:
        rid = str(msg.get("request_id", ""))
        try:
            text = agent.run(rid, str(msg.get("text", "")))
            bridge.send({"type": "final", "request_id": rid, "text": text})
        except LLMError as exc:
            bridge.send({"type": "error", "request_id": rid, "message": str(exc)})
        except Exception as exc:
            log.exception("chat failed")
            bridge.send({"type": "error", "request_id": rid, "message": f"Brain error: {exc}"})

    bridge.send({"type": "ready", "version": __version__, "provider": provider.name, "model": provider.model})
    log.info("ready (%s / %s)", provider.name, provider.model)

    for msg in bridge.messages():
        kind = msg.get("type")
        if kind == "tool_result":
            bridge.resolve(msg)
        elif kind == "chat":
            pool.submit(handle_chat, msg)
        elif kind == "cancel":
            agent.cancel(str(msg.get("request_id", "")))
        elif kind == "listen_start":
            get_voice().start_listening()
        elif kind == "listen_stop":
            get_voice().stop_listening()
        elif kind == "listen_cancel":
            get_voice().cancel_listening()
        elif kind == "speak":
            get_voice().speak(str(msg.get("text", "")))
        elif kind == "stop_speaking":
            if voice is not None:
                voice.stop_speaking()
        elif kind == "ping":
            bridge.send({"type": "pong"})
        elif kind == "shutdown":
            break
        else:
            log.warning("unknown message type %r", kind)
    log.info("stdin closed, exiting")


class _PrintRunner:
    """Dev stand-in for the Rust core: prints tool calls instead of running them."""

    def send(self, msg: dict[str, Any]) -> None:
        if msg.get("type") == "progress":
            print(f"  … {msg['text']}")

    def call_tool(self, request_id: str, name: str, args: dict[str, Any], timeout: float = 30.0) -> dict[str, Any]:
        print(f"  [tool] {name}({args})  (not executed in --repl mode)")
        return {"ok": True, "result": "simulated success"}


def repl() -> None:
    cfg = load_config()
    provider = make_provider(cfg.llm)
    agent = Agent(provider, _PrintRunner(), cfg.agent)
    print(f"Agya brain REPL — {provider.name} / {provider.model}. Ctrl+C to quit.")
    n = 0
    while True:
        try:
            text = input("you> ").strip()
        except (EOFError, KeyboardInterrupt):
            print()
            return
        if not text:
            continue
        n += 1
        try:
            print("agya>", agent.run(f"repl{n}", text))
        except LLMError as exc:
            print("error>", exc)


def main() -> None:
    parser = argparse.ArgumentParser(prog="agya_brain")
    parser.add_argument("--repl", action="store_true", help="chat in the terminal (tools are simulated)")
    parser.add_argument("--debug", action="store_true", help="verbose logs on stderr")
    args = parser.parse_args()
    logging.basicConfig(
        stream=sys.stderr,
        level=logging.DEBUG if args.debug else logging.INFO,
        format="[brain] %(levelname)s %(message)s",
    )
    logging.getLogger("httpx").setLevel(logging.WARNING)
    repl() if args.repl else serve()


if __name__ == "__main__":
    main()
