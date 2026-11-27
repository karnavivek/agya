"""Tools the LLM can use.

Most tools touch the operating system, so they run in the Rust core (fast, and
all safety checks live there). The brain just forwards the call over the
bridge. A few tools that need no OS access run right here in Python.

Keep this list short and the descriptions precise: small local models choose
tools much more reliably when there are few of them.
"""

from __future__ import annotations

import datetime as _dt
import time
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

# Phase 3: working inside app windows (read controls as text, then click/type).
RUST_TOOLS += [
    ToolSpec(
        "read_window",
        "List the controls of an app window or web page (buttons, links, text boxes, menu items, labels), each "
        "with a number like [12]. Call it after opening an app, and again after acting to check the result. "
        "On busy pages pass `find` with a word to list only matching items, e.g. find='Messages'.",
        {
            "type": "object",
            "properties": {
                "app": {"type": "string", "description": "App name, e.g. 'Notepad'. Omit for the window the user is in."},
                "find": {"type": "string", "description": "Optional word to search for, e.g. 'Filmography'."},
            },
        },
    ),
    ToolSpec(
        "click",
        "Click/press the control with this number from the latest listing. Also give its name exactly as listed, "
        "e.g. click(element=30, name='Notifications'): if the number doesn't match that name, nothing is clicked.",
        {
            "type": "object",
            "properties": {
                "element": {"type": "integer"},
                "name": {"type": "string", "description": "The element's name as shown in the listing."},
            },
            "required": ["element", "name"],
        },
    ),
    ToolSpec(
        "type_text",
        "Type text. Give the element number of the text box or document to type into. Multi-line text is fine.",
        {
            "type": "object",
            "properties": {"text": _str, "element": {"type": "integer"}},
            "required": ["text"],
        },
    ),
    ToolSpec(
        "press_keys",
        "Press a key or shortcut in the app, e.g. 'enter', 'ctrl+s', 'ctrl+a', 'escape', 'tab', 'alt+f4'.",
        {"type": "object", "properties": {"keys": _str}, "required": ["keys"]},
    ),
]

# Only offered when the model can see images.
LOOK_TOOL = ToolSpec(
    "look_at_screen",
    "Take a screenshot of the app window, with its controls numbered (same numbers as read_window), and "
    "look at it. Use it when the text listing isn't enough to understand what's on screen.",
    {
        "type": "object",
        "properties": {"app": {"type": "string", "description": "App name. Omit for the window the user is in."}},
    },
)

RUST_TOOL_NAMES = {t.name for t in RUST_TOOLS} | {LOOK_TOOL.name}

# --- Tools executed here in Python -----------------------------------------------------------


def _get_datetime(_: dict[str, Any]) -> dict[str, Any]:
    now = _dt.datetime.now().astimezone()
    return {"datetime": now.isoformat(timespec="minutes"), "weekday": now.strftime("%A")}


def _wait(args: dict[str, Any]) -> dict[str, Any]:
    seconds = max(0.2, min(float(args.get("seconds") or 1), 5.0))
    time.sleep(seconds)
    return {"waited_seconds": seconds}


LOCAL_TOOLS: dict[str, tuple[ToolSpec, Callable[[dict[str, Any]], dict[str, Any]]]] = {
    "get_datetime": (
        ToolSpec("get_datetime", "Get the current local date, time and weekday.", {"type": "object", "properties": {}}),
        _get_datetime,
    ),
    "wait": (
        ToolSpec(
            "wait",
            "Wait a moment (max 5 s) for an app to load or finish something.",
            {"type": "object", "properties": {"seconds": {"type": "number"}}},
        ),
        _wait,
    ),
}

ALL_TOOLS: list[ToolSpec] = RUST_TOOLS + [spec for spec, _ in LOCAL_TOOLS.values()]
VISION_TOOLS: list[ToolSpec] = ALL_TOOLS + [LOOK_TOOL]
