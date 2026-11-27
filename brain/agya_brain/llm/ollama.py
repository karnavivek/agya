"""Local models through Ollama's native /api/chat endpoint."""

from __future__ import annotations

import itertools
import json
from typing import Any

import httpx

from .base import LLMError, LLMResponse, ToolCall, ToolSpec

_ids = itertools.count(1)


class OllamaProvider:
    name = "ollama"

    def __init__(self, model: str, base_url: str, temperature: float, think: bool, timeout_s: float) -> None:
        self.model = model
        self.base_url = base_url.rstrip("/")
        self.temperature = temperature
        self.think = think
        self._http = httpx.Client(timeout=httpx.Timeout(timeout_s, connect=3.0))

    @staticmethod
    def _to_ollama(msg: dict[str, Any]) -> dict[str, Any]:
        role = msg["role"]
        if role == "assistant":
            out: dict[str, Any] = {"role": "assistant", "content": msg.get("content") or ""}
            if msg.get("tool_calls"):
                out["tool_calls"] = [
                    {"function": {"name": tc.name, "arguments": tc.arguments}} for tc in msg["tool_calls"]
                ]
            return out
        if role == "tool":
            return {"role": "tool", "content": msg["content"], "tool_name": msg.get("name", "")}
        return {"role": role, "content": msg["content"]}

    def chat(self, messages: list[dict[str, Any]], tools: list[ToolSpec]) -> LLMResponse:
        body: dict[str, Any] = {
            "model": self.model,
            "messages": [self._to_ollama(m) for m in messages],
            "stream": False,
            "think": self.think,
            "keep_alive": "15m",
            "options": {"temperature": self.temperature},
        }
        if tools:
            body["tools"] = [t.as_openai() for t in tools]
        try:
            resp = self._http.post(f"{self.base_url}/api/chat", json=body)
        except httpx.ConnectError as exc:
            raise LLMError("Can't reach Ollama. Is it running? (start the Ollama app or run `ollama serve`)") from exc
        except httpx.TimeoutException as exc:
            raise LLMError("Ollama took too long to answer.") from exc
        if resp.status_code == 404:
            raise LLMError(f"Ollama doesn't have the model '{self.model}'. Run: ollama pull {self.model}")
        if resp.status_code >= 400:
            raise LLMError(f"Ollama error {resp.status_code}: {resp.text[:300]}")

        message = resp.json().get("message", {})
        calls: list[ToolCall] = []
        for raw in message.get("tool_calls") or []:
            fn = raw.get("function", {})
            args = fn.get("arguments") or {}
            if isinstance(args, str):  # some models return a JSON string
                try:
                    args = json.loads(args)
                except json.JSONDecodeError:
                    args = {}
            calls.append(ToolCall(id=raw.get("id") or f"call_{next(_ids)}", name=fn.get("name", ""), arguments=args))
        return LLMResponse(content=(message.get("content") or "").strip(), tool_calls=calls)

    def warmup(self) -> None:
        # An empty chat request makes Ollama load the model into memory.
        self._http.post(
            f"{self.base_url}/api/chat",
            json={"model": self.model, "messages": [], "keep_alive": "15m"},
        )
