"""Tools the LLM can use.

Most tools touch the operating system, so they run in the Rust core (fast, and
all safety checks live there). The brain just forwards the call over the
bridge. A few tools that need no OS access run right here in Python.

Keep this list short and the descriptions precise: small local models choose
tools much more reliably when there are few of them.
"""

from __future__ import annotations

import datetime as _dt
from typing import Any, Callable

from .llm.base import ToolSpec

_str = {"type": "string"}

# --- Tools executed by the Rust core --------------------------------------------------------

RUST_TOOLS: list[ToolSpec] = [
    ToolSpec(
        "find_apps",
        "Search the apps installed on this PC. Returns the best matching app names. "
        "Use it when you're not sure of an app's exact name.",
        {"type": "object", "properties": {"query": _str}, "required": ["query"]},
    ),
    ToolSpec(
        "open_app",
        "Open (or bring to front, if already running) an installed app by name, e.g. 'Notepad', 'Spotify'.",
        {"type": "object", "properties": {"name": _str}, "required": ["name"]},
    ),
    ToolSpec(
        "close_app",
        "Close a running app by name. The app may ask the user to save unsaved work.",
        {"type": "object", "properties": {"name": _str}, "required": ["name"]},
    ),
    ToolSpec(
        "focus_app",
        "Switch to a window of an app that is already running.",
        {"type": "object", "properties": {"name": _str}, "required": ["name"]},
    ),
    ToolSpec(
        "open_url",
        "Open a website in the default browser. Use for web apps that are not installed "
        "(e.g. instagram.com, mail.google.com).",
        {"type": "object", "properties": {"url": _str}, "required": ["url"]},
    ),
    ToolSpec(
        "search_web",
        "Open a search results page in the browser.",
        {
            "type": "object",
            "properties": {
                "query": _str,
                "site": {
                    "type": "string",
                    "enum": ["google", "youtube", "bing", "duckduckgo", "wikipedia", "amazon"],
                    "description": "Where to search. Default google.",
                },
            },
            "required": ["query"],
        },
    ),
    ToolSpec(
        "system_control",
        "Control the PC: volume, media playback, or lock the screen.",
        {
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": [
                        "volume_set",
                        "volume_up",
                        "volume_down",
                        "mute",
                        "unmute",
                        "play_pause",
                        "next_track",
                        "previous_track",
                        "lock",
                    ],
                },
                "value": {"type": "integer", "description": "Volume percent 0-100, only for volume_set."},
            },
            "required": ["action"],
        },
    ),
]

RUST_TOOL_NAMES = {t.name for t in RUST_TOOLS}

# --- Tools executed here in Python -----------------------------------------------------------


def _get_datetime(_: dict[str, Any]) -> dict[str, Any]:
    now = _dt.datetime.now().astimezone()
    return {"datetime": now.isoformat(timespec="minutes"), "weekday": now.strftime("%A")}


LOCAL_TOOLS: dict[str, tuple[ToolSpec, Callable[[dict[str, Any]], dict[str, Any]]]] = {
    "get_datetime": (
        ToolSpec("get_datetime", "Get the current local date, time and weekday.", {"type": "object", "properties": {}}),
        _get_datetime,
    ),
}

ALL_TOOLS: list[ToolSpec] = RUST_TOOLS + [spec for spec, _ in LOCAL_TOOLS.values()]
