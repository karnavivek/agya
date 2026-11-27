from __future__ import annotations

import io
import json
import threading
from typing import Any

from agya_brain.agent import Agent
from agya_brain.config import AgentConfig, load_config
from agya_brain.llm.base import LLMResponse, ToolCall, ToolSpec
from agya_brain.llm.ollama import OllamaProvider
from agya_brain.protocol import Bridge


class ScriptedProvider:
    """Returns pre-written responses so the agent loop can be tested without a model."""

    name = "scripted"
    model = "test"

    def __init__(self, responses: list[LLMResponse]) -> None:
        self.responses = list(responses)
        self.seen: list[list[dict[str, Any]]] = []

    def chat(self, messages: list[dict[str, Any]], tools: list[ToolSpec]) -> LLMResponse:
        self.seen.append(list(messages))
        return self.responses.pop(0)

    def warmup(self) -> None:
        pass


class RecordingRunner:
    def __init__(self) -> None:
        self.calls: list[tuple[str, dict[str, Any]]] = []
        self.sent: list[dict[str, Any]] = []

    def send(self, msg: dict[str, Any]) -> None:
        self.sent.append(msg)

    def call_tool(self, request_id: str, name: str, args: dict[str, Any], timeout: float = 30.0) -> dict[str, Any]:
        self.calls.append((name, args))
        return {"ok": True, "result": {"opened": args.get("name")}}


CFG = AgentConfig(max_steps=4, history_turns=2)


def test_tool_call_then_answer() -> None:
    provider = ScriptedProvider(
        [
            LLMResponse("", [ToolCall("1", "open_app", {"name": "Notepad"})]),
            LLMResponse("Notepad is open."),
        ]
    )
    runner = RecordingRunner()
    answer = Agent(provider, runner, CFG).run("r1", "open notepad")

    assert answer == "Notepad is open."
    assert runner.calls == [("open_app", {"name": "Notepad"})]
    assert runner.sent[0] == {"type": "progress", "request_id": "r1", "text": "Opening Notepad"}
    # the tool result was given back to the model
    last = provider.seen[1][-1]
    assert last["role"] == "tool" and json.loads(last["content"])["ok"] is True


def test_local_tool_runs_in_python() -> None:
    provider = ScriptedProvider(
        [LLMResponse("", [ToolCall("1", "get_datetime", {})]), LLMResponse("It's Friday.")]
    )
    runner = RecordingRunner()
    assert Agent(provider, runner, CFG).run("r1", "what day is it") == "It's Friday."
    assert runner.calls == []  # never went to Rust


def test_step_limit() -> None:
    loop = LLMResponse("", [ToolCall("1", "find_apps", {"query": "x"})])
    provider = ScriptedProvider([loop] * 4)
    answer = Agent(provider, RecordingRunner(), CFG).run("r1", "do something impossible")
    assert "stopped after 4 steps" in answer


def test_history_is_kept() -> None:
    provider = ScriptedProvider([LLMResponse("Hi."), LLMResponse("Again.")])
    agent = Agent(provider, RecordingRunner(), CFG)
    agent.run("r1", "hello")
    agent.run("r2", "hello again")
    roles = [m["role"] for m in provider.seen[1]]
    assert roles == ["system", "user", "assistant", "user"]


def test_bridge_tool_roundtrip() -> None:
    out = io.StringIO()
    bridge = Bridge(inp=io.StringIO(), out=out)
    result: dict[str, Any] = {}

    def worker() -> None:
        result.update(bridge.call_tool("r1", "open_app", {"name": "Spotify"}, timeout=5))

    t = threading.Thread(target=worker)
    t.start()
    # wait until the tool_call line has been written, then answer it like Rust would
    for _ in range(500):
        if out.getvalue():
            break
        threading.Event().wait(0.01)
    sent = json.loads(out.getvalue().splitlines()[0])
    assert sent["type"] == "tool_call" and sent["name"] == "open_app"
    bridge.resolve({"type": "tool_result", "call_id": sent["call_id"], "ok": True, "result": "ok"})
    t.join(5)
    assert result == {"ok": True, "result": "ok", "error": None}


def test_ollama_message_conversion() -> None:
    msg = {"role": "assistant", "content": "", "tool_calls": [ToolCall("1", "open_app", {"name": "Paint"})]}
    assert OllamaProvider._to_ollama(msg) == {
        "role": "assistant",
        "content": "",
        "tool_calls": [{"function": {"name": "open_app", "arguments": {"name": "Paint"}}}],
    }


def test_config_defaults_and_merge(tmp_path) -> None:
    p = tmp_path / "config.json"
    p.write_text(json.dumps({"llm": {"model": "llama3.2:3b"}}), encoding="utf-8")
    cfg = load_config(p)
    assert cfg.llm.model == "llama3.2:3b"
    assert cfg.llm.provider == "ollama"  # default kept
    assert cfg.agent.max_steps == 6
