"""Local models through Ollama's native /api/chat endpoint."""

from __future__ import annotations

import itertools
import json
from typing import Any

import httpx

from .base import LLMError, LLMResponse, ToolCall, ToolSpec, vision_setting

_ids = itertools.count(1)


class OllamaProvider:
    name = "ollama"

    def __init__(
        self,
        model: str,
        base_url: str,
        temperature: float,
        think: bool,
        timeout_s: float,
        num_ctx: int = 8192,
        vision: bool | str = "auto",
    ) -> None:
        self.model = model
        self._vision = vision_setting(vision)
        self.base_url = base_url.rstrip("/")
        self.temperature = temperature
        self.think = think
        self.num_ctx = num_ctx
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
        out = {"role": role, "content": msg["content"]}
        if msg.get("images"):
            out["images"] = list(msg["images"])
        return out

    def chat(self, messages: list[dict[str, Any]], tools: list[ToolSpec]) -> LLMResponse:
        body: dict[str, Any] = {
            "model": self.model,
            "messages": [self._to_ollama(m) for m in messages],
            "stream": False,
            "think": self.think,
            "keep_alive": "15m",
            "options": {"temperature": self.temperature, "num_ctx": self.num_ctx},
        }
        if tools:
            body["tools"] = [t.as_openai() for t in tools]
        attempts = 3
        for attempt in range(attempts):
            try:
                resp = self._http.post(f"{self.base_url}/api/chat", json=body)
            except httpx.ConnectError as exc:
                raise LLMError("Can't reach Ollama. Is it running? (start the Ollama app or run `ollama serve`)") from exc
            except httpx.TimeoutException as exc:
                raise LLMError("Ollama took too long to answer.") from exc
            # Small models now and then write a malformed tool call that Ollama can't parse
            # ("XML syntax error…"). Sample again, a bit more freely; the last try also
            # tells the model what went wrong.
            malformed = resp.status_code == 500 and any(k in resp.text.lower() for k in ("syntax error", "parse", "unexpected"))
            if malformed and attempt < attempts - 1:
                body["options"] = {**body["options"], "temperature": max(0.6 + 0.2 * attempt, self.temperature)}
                if attempt == attempts - 2:
                    body["messages"] = [
                        *body["messages"],
                        {"role": "user", "content": "Your last tool call was malformed. Call ONE tool with short, plain arguments."},
                    ]
                continue
            break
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

    def list_models(self) -> list[str]:
        try:
            resp = self._http.get(f"{self.base_url}/api/tags")
            resp.raise_for_status()
        except httpx.HTTPError as exc:
            raise LLMError("Can't reach Ollama. Is it running? (start the Ollama app)") from exc
        return sorted(m["name"] for m in resp.json().get("models", []))

    def supports_vision(self) -> bool:
        """Ask Ollama once whether this model can see images ("vision" capability)."""
        if self._vision is None:
            try:
                resp = self._http.post(f"{self.base_url}/api/show", json={"model": self.model}, timeout=10)
                self._vision = "vision" in (resp.json().get("capabilities") or [])
            except (httpx.HTTPError, ValueError):
                return False  # ask again next time
        return self._vision

    def warmup(self) -> None:
        # An empty chat request makes Ollama load the model into memory.
        self._http.post(
            f"{self.base_url}/api/chat",
            json={"model": self.model, "messages": [], "keep_alive": "15m"},
        )
