from __future__ import annotations

from ..config import LLMConfig
from .base import LLMError, LLMProvider, LLMResponse, ToolCall, ToolSpec
from .ollama import OllamaProvider
from .openai_compat import OpenAICompatProvider

__all__ = ["LLMError", "LLMProvider", "LLMResponse", "ToolCall", "ToolSpec", "make_provider"]


def make_provider(cfg: LLMConfig) -> LLMProvider:
    if cfg.provider == "ollama":
        return OllamaProvider(cfg.model, cfg.base_url, cfg.temperature, cfg.think, cfg.timeout_s)
    if cfg.provider == "openai_compat":
        return OpenAICompatProvider(cfg.model, cfg.base_url, cfg.api_key, cfg.temperature, cfg.timeout_s)
    raise ValueError(f"unknown LLM provider '{cfg.provider}' (use 'ollama' or 'openai_compat')")
