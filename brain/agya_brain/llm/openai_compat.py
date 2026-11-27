"""Any OpenAI-compatible Chat Completions API.

Covers OpenAI, Groq, OpenRouter, Together, LM Studio, vLLM, llama.cpp server,
and the OpenAI-compatible endpoints offered by Google Gemini and Anthropic.
Set `base_url` to the provider's /v1 URL and `api_key_env` to the name of the
environment variable holding your key.
"""

from __future__ import annotations

import json
from typing import Any

import httpx

from .base import LLMError, LLMResponse, ToolCall, ToolSpec


class OpenAICompatProvider:
    name = "openai_compat"

    def __init__(self, model: str, base_url: str, api_key: str | None, temperature: float, timeout_s: float) -> None:
        self.model = model
        self.base_url = base_url.rstrip("/")
        self.temperature = temperature
        headers = {"Authorization": f"Bearer {api_key}"} if api_key else {}
        self._http = httpx.Client(timeout=httpx.Timeout(timeout_s, connect=5.0), headers=headers)

    @staticmethod
    def _to_openai(msg: dict[str, Any]) -> dict[str, Any]:
        role = msg["role"]
        if role == "assistant":
            out: dict[str, Any] = {"role": "assistant", "content": msg.get("content") or None}
            if msg.get("tool_calls"):
                out["tool_calls"] = [
                    {"id": tc.id, "type": "function", "function": {"name": tc.name, "arguments": json.dumps(tc.arguments)}}
                    for tc in msg["tool_calls"]
                ]
            return out
        if role == "tool":
            return {"role": "tool", "tool_call_id": msg["tool_call_id"], "content": msg["content"]}
        return {"role": role, "content": msg["content"]}

    def chat(self, messages: list[dict[str, Any]], tools: list[ToolSpec]) -> LLMResponse:
        body: dict[str, Any] = {
            "model": self.model,
            "messages": [self._to_openai(m) for m in messages],
            "temperature": self.temperature,
        }
        if tools:
            body["tools"] = [t.as_openai() for t in tools]
        try:
            resp = self._http.post(f"{self.base_url}/chat/completions", json=body)
        except httpx.ConnectError as exc:
            raise LLMError(f"Can't reach {self.base_url}") from exc
        except httpx.TimeoutException as exc:
            raise LLMError("The model took too long to answer.") from exc
        if resp.status_code == 401:
            raise LLMError("The API key was rejected (401). Check api_key_env in config.json.")
        if resp.status_code >= 400:
            raise LLMError(f"LLM error {resp.status_code}: {resp.text[:300]}")

        message = resp.json()["choices"][0]["message"]
        calls: list[ToolCall] = []
        for raw in message.get("tool_calls") or []:
            fn = raw.get("function", {})
            try:
                args = json.loads(fn.get("arguments") or "{}")
            except json.JSONDecodeError:
                args = {}
            calls.append(ToolCall(id=raw.get("id", ""), name=fn.get("name", ""), arguments=args))
        return LLMResponse(content=(message.get("content") or "").strip(), tool_calls=calls)

    def warmup(self) -> None:
        pass  # cloud models are always warm
