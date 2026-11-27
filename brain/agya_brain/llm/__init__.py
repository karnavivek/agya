from __future__ import annotations

from ..config import LLMConfig
from .base import LLMError, LLMProvider, LLMResponse, ToolCall, ToolSpec
from .ollama import OllamaProvider
from .openai_compat import OpenAICompatProvider

__all__ = ["LLMError", "LLMProvider", "LLMResponse", "ToolCall", "ToolSpec", "make_provider"]


def make_provider(cfg: LLMConfig, api_key: str | None = None) -> LLMProvider:
    """Build the provider from settings. `api_key` overrides the saved key (used by "Test")."""
    key = api_key or cfg.api_key
    if cfg.provider == "ollama":
        return OllamaProvider(cfg.model, cfg.base_url, cfg.temperature, cfg.think, cfg.timeout_s, cfg.num_ctx, cfg.vision)
    if cfg.provider == "openai_compat":
        return OpenAICompatProvider(cfg.model, cfg.base_url, key, cfg.temperature, cfg.timeout_s, cfg.vision, cfg.preset)
    if cfg.provider == "anthropic":
        from .anthropic_provider import AnthropicProvider  # imported only when used

        return AnthropicProvider(cfg.model, key, cfg.timeout_s, cfg.effort)
    raise ValueError(f"unknown LLM provider '{cfg.provider}' (use 'ollama', 'openai_compat' or 'anthropic')")
