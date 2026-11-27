"""Claude models through the official Anthropic Python SDK.

Notes for current Claude models (Opus 5.5 / Sonnet 5.5 / Haiku 5.5 / Fable 5.2):
- Thinking is adaptive and on by default; sampling params (temperature…) are not sent.
- Forced tool choice isn't supported, so tools use the default ("auto").
- The assistant's full content (including thinking blocks) is replayed unchanged
  during a tool loop, as the API expects.
- Server-side refusal fallbacks are enabled for the models that support them.
"""

from __future__ import annotations

from typing import Any

import anthropic

from .base import LLMError, LLMResponse, RateLimited, ToolCall, ToolSpec, retry_after

# Suggestions for the model picker (the live list comes from the Models API).
SUGGESTED_MODELS = ["claude-opus-5-5", "claude-sonnet-5-5", "claude-haiku-5-5", "claude-fable-5-2"]

# Models that accept the server-side fallback beta (re-runs a declined request on a fallback model).
_FALLBACK_MODELS = {"claude-fable-5-2", "claude-fable-5-1", "claude-opus-5-5", "claude-opus-5", "claude-sonnet-5-5"}


def _to_claude(messages: list[dict[str, Any]]) -> tuple[str, list[dict[str, Any]]]:
    """Convert Agya's provider-neutral messages to (system, messages) for the Messages API."""
    system_parts: list[str] = []
    out: list[dict[str, Any]] = []
    for m in messages:
        role = m["role"]
        if role == "system":
            system_parts.append(m["content"])
        elif role == "user":
            if not m.get("images"):
                out.append({"role": "user", "content": m["content"]})
                continue
            blocks: list[dict[str, Any]] = [
                {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": img}}
                for img in m["images"]
            ]
            blocks.append({"type": "text", "text": m["content"]})
            prev = out[-1] if out else None
            if prev and prev["role"] == "user" and isinstance(prev["content"], list):
                prev["content"].extend(blocks)  # right after tool results: same user turn
            else:
                out.append({"role": "user", "content": blocks})
        elif role == "assistant":
            if m.get("raw") is not None:
                # Replay Claude's own content blocks unchanged (thinking + tool_use).
                out.append({"role": "assistant", "content": m["raw"]})
                continue
            blocks: list[dict[str, Any]] = []
            if m.get("content"):
                blocks.append({"type": "text", "text": m["content"]})
            for tc in m.get("tool_calls") or []:
                blocks.append({"type": "tool_use", "id": tc.id, "name": tc.name, "input": tc.arguments})
            out.append({"role": "assistant", "content": blocks or "…"})
        elif role == "tool":
            block: dict[str, Any] = {"type": "tool_result", "tool_use_id": m["tool_call_id"], "content": m["content"]}
            if str(m["content"]).startswith("ERROR:"):
                block["is_error"] = True
            prev = out[-1] if out else None
            # All results for one assistant turn go back in ONE user message.
            if (
                prev
                and prev["role"] == "user"
                and isinstance(prev["content"], list)
                and prev["content"]
                and prev["content"][0].get("type") == "tool_result"
            ):
                prev["content"].append(block)
            else:
                out.append({"role": "user", "content": [block]})
    return "\n\n".join(system_parts), out


class AnthropicProvider:
    name = "anthropic"

    def __init__(self, model: str, api_key: str | None, timeout_s: float, effort: str | None = None) -> None:
        if not api_key:
            raise LLMError("No Anthropic API key saved. Add one in Agya's settings (gear icon).")
        self.model = model or SUGGESTED_MODELS[0]
        self.effort = effort
        self._client = anthropic.Anthropic(api_key=api_key, timeout=timeout_s, max_retries=2)

    def chat(self, messages: list[dict[str, Any]], tools: list[ToolSpec]) -> LLMResponse:
        system, conv = _to_claude(messages)
        kwargs: dict[str, Any] = {
            "model": self.model,
            "max_tokens": 16000,
            "messages": conv,
            "cache_control": {"type": "ephemeral"},  # system + tools are stable: cache them
        }
        if system:
            kwargs["system"] = system
        if tools:
            kwargs["tools"] = [{"name": t.name, "description": t.description, "input_schema": t.parameters} for t in tools]
        if self.effort:
            kwargs["output_config"] = {"effort": self.effort}
        if self.model in _FALLBACK_MODELS:
            kwargs["betas"] = ["server-side-fallback-2026-07-01"]
            kwargs["fallbacks"] = "default"
        try:
            resp = self._client.beta.messages.create(**kwargs)
        except anthropic.AuthenticationError as exc:
            raise LLMError("Anthropic rejected the API key. Check it in Agya's settings.") from exc
        except anthropic.NotFoundError as exc:
            raise LLMError(f"Anthropic doesn't know the model '{self.model}'.") from exc
        except anthropic.RateLimitError as exc:
            wait = retry_after(getattr(exc.response, "headers", None), "") or 20.0
            raise RateLimited("Anthropic's rate limit is reached for now", wait) from exc
        except anthropic.APIStatusError as exc:
            raise LLMError(f"Anthropic error {exc.status_code}: {exc.message}") from exc
        except anthropic.APIConnectionError as exc:
            raise LLMError("Can't reach Anthropic. Check your internet connection.") from exc

        if resp.stop_reason == "refusal":
            return LLMResponse(content="I can't help with that one.")
        text = " ".join(b.text for b in resp.content if b.type == "text").strip()
        calls = [ToolCall(id=b.id, name=b.name, arguments=dict(b.input or {})) for b in resp.content if b.type == "tool_use"]
        return LLMResponse(content=text, tool_calls=calls, raw=list(resp.content))

    def list_models(self) -> list[str]:
        try:
            return [m.id for m in self._client.models.list()]
        except anthropic.AuthenticationError as exc:
            raise LLMError("Anthropic rejected the API key.") from exc
        except anthropic.APIError as exc:
            raise LLMError(f"Couldn't list Anthropic models: {exc}") from exc

    def supports_vision(self) -> bool:
        return True  # current Claude models all read images

    def warmup(self) -> None:
        pass
