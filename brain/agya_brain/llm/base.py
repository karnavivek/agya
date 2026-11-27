"""Provider-neutral types for talking to any LLM.

Messages use one internal shape (close to OpenAI's) and each provider converts
them to its own API format:

    {"role": "system" | "user", "content": "..."}
    {"role": "assistant", "content": "...", "tool_calls": [ToolCall, ...]}
    {"role": "tool", "tool_call_id": "...", "name": "open_app", "content": "<json>"}

A user message may also carry screenshots: {"role": "user", "content": "...", "images": ["<base64 PNG>"]}.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from typing import Any, Protocol


@dataclass
class ToolCall:
    id: str
    name: str
    arguments: dict[str, Any]


@dataclass
class LLMResponse:
    content: str
    tool_calls: list[ToolCall] = field(default_factory=list)
    # Provider-specific original content, replayed unchanged on the next turn when
    # the provider needs it (Claude's thinking + tool_use blocks). Others ignore it.
    raw: Any = None


@dataclass
class ToolSpec:
    """A tool the model may call. `parameters` is a JSON Schema object."""

    name: str
    description: str
    parameters: dict[str, Any]

    def as_openai(self) -> dict[str, Any]:
        return {
            "type": "function",
            "function": {"name": self.name, "description": self.description, "parameters": self.parameters},
        }


class LLMError(RuntimeError):
    pass


class LLMProvider(Protocol):
    name: str
    model: str

    def chat(self, messages: list[dict[str, Any]], tools: list[ToolSpec]) -> LLMResponse: ...

    def list_models(self) -> list[str]: ...

    def warmup(self) -> None: ...

    def supports_vision(self) -> bool: ...


def vision_setting(value: bool | str | None) -> bool | None:
    """The user's "vision" setting: True/False, or None for "decide automatically"."""
    if isinstance(value, bool):
        return value
    v = str(value or "auto").strip().lower()
    return True if v in ("true", "on", "yes") else False if v in ("false", "off", "no") else None
