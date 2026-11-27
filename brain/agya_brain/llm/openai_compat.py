"""Any OpenAI-compatible Chat Completions API.

Covers OpenAI, Groq, OpenRouter, Together, LM Studio, vLLM, llama.cpp server,
and the OpenAI-compatible endpoints offered by Google Gemini and Anthropic.
Set `base_url` to the provider's /v1 URL and `api_key_env` to the name of the
environment variable holding your key.
"""

from __future__ import annotations

import json
import logging
from typing import Any

import httpx

from .base import LLMError, LLMResponse, RateLimited, ToolCall, ToolSpec, retry_after, vision_setting

log = logging.getLogger("agya.brain")

# Presets whose models generally accept images (others: set "vision": true in config.json).
_VISION_PRESETS = {"openai", "gemini", "openrouter"}


class OpenAICompatProvider:
    name = "openai_compat"

    def __init__(
        self,
        model: str,
        base_url: str,
        api_key: str | None,
        temperature: float,
        timeout_s: float,
        vision: bool | str = "auto",
        preset: str = "",
    ) -> None:
        self.model = model
        v = vision_setting(vision)
        self._vision = v if v is not None else preset in _VISION_PRESETS
        self._low_effort = True  # ask gpt-oss models for low reasoning effort (see chat)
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
        if msg.get("images"):
            parts: list[dict[str, Any]] = [{"type": "text", "text": msg["content"]}]
            for img in msg["images"]:
                parts.append({"type": "image_url", "image_url": {"url": f"data:image/png;base64,{img}"}})
            return {"role": role, "content": parts}
        return {"role": role, "content": msg["content"]}

    def chat(self, messages: list[dict[str, Any]], tools: list[ToolSpec]) -> LLMResponse:
        body: dict[str, Any] = {
            "model": self.model,
            "messages": [self._to_openai(m) for m in messages],
            "temperature": self.temperature,
        }
        if tools:
            body["tools"] = [t.as_openai() for t in tools]
        if "gpt-oss" in self.model.lower() and self._low_effort:
            # gpt-oss "thinks" before every answer, and those tokens count towards per-minute
            # limits (Groq free: 8,000). Low effort is plenty for picking the next tool.
            body["reasoning_effort"] = "low"
        try:
            resp = self._http.post(f"{self.base_url}/chat/completions", json=body)
            if resp.status_code == 400 and "reasoning_effort" in body and "reasoning" in resp.text.lower():
                self._low_effort = False  # this server doesn't take the option: never send it again
                log.info("%s doesn't accept reasoning_effort; sending requests without it", self.base_url)
                del body["reasoning_effort"]
                resp = self._http.post(f"{self.base_url}/chat/completions", json=body)
        except httpx.ConnectError as exc:
            raise LLMError(f"Can't reach {self.base_url}") from exc
        except httpx.TimeoutException as exc:
            raise LLMError("The model took too long to answer.") from exc
        if resp.status_code == 401:
            raise LLMError("The API key was rejected (401). Check it in Agya's settings.")
        if resp.status_code == 429:
            host = self.base_url.split("://")[-1].split("/")[0].removeprefix("api.")
            wait = retry_after(resp.headers, resp.text)
            if wait is None:
                wait = 20.0
            raise RateLimited(f"{host}'s usage limit for this model is used up for now", wait)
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

    def list_models(self) -> list[str]:
        try:
            resp = self._http.get(f"{self.base_url}/models")
        except httpx.HTTPError as exc:
            raise LLMError(f"Can't reach {self.base_url}") from exc
        if resp.status_code == 401:
            raise LLMError("The API key was rejected (401).")
        if resp.status_code >= 400:
            raise LLMError(f"Couldn't list models ({resp.status_code}): {resp.text[:200]}")
        data = resp.json()
        items = data.get("data", data.get("models", [])) if isinstance(data, dict) else data
        ids = [str(m.get("id") or m.get("name", "")) for m in items if isinstance(m, dict)]
        # Gemini's OpenAI-compatible endpoint returns ids like "models/gemini-…"
        return sorted({i.removeprefix("models/") for i in ids if i})

    def supports_vision(self) -> bool:
        return self._vision

    def warmup(self) -> None:
        pass  # cloud models are always warm
