from __future__ import annotations

from typing import Any

from agya_brain.agent import NUDGE, STALE_SHOT, Agent, needs_plan, parse_plan
from agya_brain.config import AgentConfig
from agya_brain.llm.anthropic_provider import _to_claude
from agya_brain.llm.base import LLMResponse, ToolCall, ToolSpec
from agya_brain.llm.ollama import OllamaProvider
from agya_brain.llm.openai_compat import OpenAICompatProvider

CFG = AgentConfig(max_steps=6, history_turns=2)


class Scripted:
    name, model = "scripted", "test"

    def __init__(self, responses: list[LLMResponse], vision: bool = False) -> None:
        self.responses = list(responses)
        self.seen: list[list[dict[str, Any]]] = []
        self.tools_seen: list[list[str]] = []
        self.vision = vision

    def chat(self, messages: list[dict[str, Any]], tools: list[ToolSpec]) -> LLMResponse:
        self.seen.append([dict(m) for m in messages])
        self.tools_seen.append([t.name for t in tools])
        return self.responses.pop(0)

    def supports_vision(self) -> bool:
        return self.vision


class Runner:
    def __init__(self, results: dict[str, dict[str, Any]] | None = None) -> None:
        self.calls: list[tuple[str, dict[str, Any]]] = []
        self.sent: list[dict[str, Any]] = []
        self.results = results or {}

    def send(self, msg: dict[str, Any]) -> None:
        self.sent.append(msg)

    def call_tool(self, request_id: str, name: str, args: dict[str, Any], timeout: float = 30.0) -> dict[str, Any]:
        self.calls.append((name, args))
        return self.results.get(name, {"ok": True, "result": {"done": name}})


def test_which_requests_get_planned() -> None:
    assert needs_plan("Go to browser, open Salman Khan's page in Wikipedia, into its filmography")
    assert needs_plan("open notepad and type hello")
    assert needs_plan("search for cats then open the first result")
    assert not needs_plan("Hey Agya, open the chats of Instagram.")  # the comma after the name doesn't count
    assert not needs_plan("open the chats of instagram")
    assert not needs_plan("what's 7 multiplied by 27?")


def test_parse_plan() -> None:
    assert parse_plan('Sure! {"steps": ["Open the browser", "Open the page"]}', "x") == ["Open the browser", "Open the page"]
    assert parse_plan("no json here", "the request") == ["the request"]
    assert parse_plan('{"steps": []}', "the request") == ["the request"]
    assert len(parse_plan('{"steps": ' + str([f"s{i}" for i in range(20)]).replace("'", '"') + "}", "x")) == 6


def test_multi_step_request_runs_every_step() -> None:
    provider = Scripted(
        [
            LLMResponse('{"steps": ["Open the browser", "Open Salman Khan\'s Wikipedia page", "Go to Filmography"]}'),
            LLMResponse("", [ToolCall("1", "open_app", {"name": "browser"})]),
            LLMResponse("Browser is open. Now I'll open the page."),  # not pushed: step 2 is next anyway
            LLMResponse("", [ToolCall("2", "open_url", {"url": "https://en.wikipedia.org/wiki/Salman_Khan"})]),
            LLMResponse("Opened his page."),
            LLMResponse("", [ToolCall("3", "read_window", {"find": "Filmography"})]),
            LLMResponse("", [ToolCall("4", "click", {"element": 2})]),
            LLMResponse("I opened the Filmography section."),
        ]
    )
    runner = Runner()
    answer = Agent(provider, runner, CFG).run("r1", "Go to browser, open Salman Khan's page in Wikipedia, into its filmography")
    assert answer == "I opened the Filmography section."
    assert [c[0] for c in runner.calls] == ["open_app", "open_url", "read_window", "click"]
    # the planner got no tools; the steps were then fed one at a time
    assert provider.tools_seen[0] == []
    user_msgs = [m["content"] for m in provider.seen[-1] if m["role"] == "user"]
    assert "Do ONLY step 1 now" in user_msgs[0] and "Step 1: Open the browser" in user_msgs[0]
    assert user_msgs[1] == "Step 1 is done. Now step 2 of 3: Open Salman Khan's Wikipedia page. Do only this step."
    assert user_msgs[2] == "Step 2 is done. Now step 3 of 3: Go to Filmography."


def test_announcing_instead_of_doing_gets_pushed() -> None:
    provider = Scripted(
        [
            LLMResponse("", [ToolCall("1", "open_app", {"name": "Calculator"})]),
            LLMResponse("I've opened Calculator. Let me type that in to get the result."),
            LLMResponse("", [ToolCall("2", "type_text", {"text": "7*27="})]),
            LLMResponse("7 times 27 is 189."),
        ]
    )
    answer = Agent(provider, Runner(), CFG).run("r1", "what's 7 multiplied by 27?")
    assert answer == "7 times 27 is 189."
    assert provider.seen[2][-1] == {"role": "user", "content": NUDGE}


def test_nudge_gives_up_after_two_tries() -> None:
    talk = LLMResponse("Let me do that now.")
    provider = Scripted([talk, talk, talk])
    assert Agent(provider, Runner(), CFG).run("r1", "do it") == "Let me do that now."
    assert len(provider.seen) == 3


def test_screen_context_goes_with_the_request_but_not_into_history() -> None:
    provider = Scripted([LLMResponse("", [ToolCall("1", "open_url", {"url": "https://www.instagram.com/direct/inbox/"})]), LLMResponse("Opened your Instagram chats."), LLMResponse("Hi.")])
    agent = Agent(provider, Runner(), CFG)
    agent.run("r1", "open the chats", screen='Google Chrome is in front, window title "Instagram", web address instagram.com')
    first_user = provider.seen[0][-1]["content"]
    assert first_user.startswith("open the chats\n\nScreen: Google Chrome is in front")
    agent.run("r2", "hello")
    history_user = [m["content"] for m in provider.seen[-1] if m["role"] == "user"]
    assert history_user[0] == "open the chats"


def test_vision_tool_only_for_models_that_can_see() -> None:
    blind, seeing = Scripted([LLMResponse("ok")]), Scripted([LLMResponse("ok")], vision=True)
    Agent(blind, Runner(), CFG).run("r1", "hi")
    Agent(seeing, Runner(), CFG).run("r1", "hi")
    assert "look_at_screen" not in blind.tools_seen[0]
    assert "look_at_screen" in seeing.tools_seen[0]
    assert "look_at_screen" in seeing.seen[0][0]["content"]  # and the prompt mentions it


def test_screenshot_is_attached_and_old_ones_dropped() -> None:
    shot = {"ok": True, "result": {"text": 'Screenshot attached.\nWindow "Instagram"\n[1] Link "Messages"', "image_png": "AAAA"}}
    provider = Scripted(
        [
            LLMResponse("", [ToolCall("1", "look_at_screen", {})]),
            LLMResponse("", [ToolCall("2", "look_at_screen", {})]),
            LLMResponse("", [ToolCall("3", "click", {"element": 1})]),
            LLMResponse("Opened Messages."),
        ],
        vision=True,
    )
    Agent(provider, Runner({"look_at_screen": shot}), CFG).run("r1", "open the chats")
    final = provider.seen[-1]
    with_images = [m for m in final if m.get("images")]
    assert len(with_images) == 1 and with_images[0]["images"] == ["AAAA"]
    assert any(m["content"] == STALE_SHOT for m in final)
    tool_msg = next(m for m in final if m["role"] == "tool" and m["name"] == "look_at_screen")
    assert "AAAA" not in tool_msg["content"]  # the picture isn't pasted into the text


def test_images_in_each_provider_format() -> None:
    msg = {"role": "user", "content": "The screenshot:", "images": ["AAAA"]}
    assert OllamaProvider._to_ollama(msg) == {"role": "user", "content": "The screenshot:", "images": ["AAAA"]}
    oa = OpenAICompatProvider._to_openai(msg)
    assert oa["content"][1] == {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA"}}
    # Claude: right after tool results, the image joins the same user turn
    _, conv = _to_claude(
        [
            {"role": "user", "content": "look"},
            {"role": "assistant", "content": "", "tool_calls": [ToolCall("t1", "look_at_screen", {})], "raw": None},
            {"role": "tool", "tool_call_id": "t1", "name": "look_at_screen", "content": "listing"},
            msg,
        ]
    )
    assert [m["role"] for m in conv] == ["user", "assistant", "user"]
    assert [b["type"] for b in conv[2]["content"]] == ["tool_result", "image", "text"]


def test_the_same_click_a_third_time_is_refused() -> None:
    click = LLMResponse("", [ToolCall("1", "click", {"element": 96})])
    provider = Scripted([click, click, click, LLMResponse("I couldn't find it.")])
    runner = Runner()
    assert Agent(provider, runner, CFG).run("r1", "show my notifications") == "I couldn't find it."
    assert runner.calls == [("click", {"element": 96})] * 2  # the third never reached the PC
    refused = [m for m in provider.seen[-1] if m["role"] == "tool"][-1]
    assert refused["content"].startswith("ERROR: You already did exactly this twice")


def test_ollama_retries_a_malformed_tool_call() -> None:
    import httpx

    calls = []

    def handler(request: httpx.Request) -> httpx.Response:
        calls.append(request)
        if len(calls) == 1:
            return httpx.Response(500, json={"error": "XML syntax error on line 3: element <function> closed by </parameter>"})
        return httpx.Response(200, json={"message": {"content": "Done."}})

    p = OllamaProvider("m", "http://x", 0.2, False, 5)
    p._http = httpx.Client(transport=httpx.MockTransport(handler))
    assert p.chat([{"role": "user", "content": "hi"}], []).content == "Done."
    assert len(calls) == 2


def test_retry_after_parsing() -> None:
    from agya_brain.llm.base import retry_after

    groq = 'Rate limit reached ... (TPM): Limit 8000, Used 7674, Requested 3437. Please try again in 23.3325s. Need more tokens?'
    assert abs(retry_after({}, groq) - 23.3325) < 1e-6
    assert retry_after({"retry-after": "24"}, groq) == 24.0
    assert abs(retry_after(None, "Please try again in 1m2.5s.") - 62.5) < 1e-6
    assert abs(retry_after(None, "Please try again in 450ms.") - 0.45) < 1e-6
    assert retry_after(None, "something else") is None


def test_rate_limit_waits_then_carries_on() -> None:
    from agya_brain.llm.base import RateLimited

    class Limited(Scripted):
        def __init__(self, responses):
            super().__init__(responses)
            self.limited = 1

        def chat(self, messages, tools):
            if self.limited:
                self.limited -= 1
                raise RateLimited("groq.com's usage limit for this model is used up for now", 0.01)
            return super().chat(messages, tools)

    provider = Limited([LLMResponse("", [ToolCall("1", "open_app", {"name": "YouTube"})]), LLMResponse("Opened YouTube.")])
    runner = Runner()
    assert Agent(provider, runner, CFG).run("r1", "open youtube") == "Opened YouTube."
    assert any("Usage limit reached: waiting" in m.get("text", "") for m in runner.sent)


def test_rate_limit_that_lasts_too_long_gives_a_clear_error() -> None:
    import pytest

    from agya_brain.llm.base import LLMError, RateLimited

    class Daily(Scripted):
        def chat(self, messages, tools):
            raise RateLimited("groq.com's usage limit for this model is used up for now", 3600)

    with pytest.raises(LLMError, match="Try again in a minute, or pick a model with a higher limit"):
        Agent(Daily([]), Runner(), CFG).run("r1", "open youtube")


def test_groq_429_becomes_rate_limited() -> None:
    import httpx
    import pytest

    from agya_brain.llm.base import RateLimited

    body = {"error": {"message": "Rate limit reached for model `openai/gpt-oss-20b` ... Please try again in 23.3325s."}}
    p = OpenAICompatProvider("openai/gpt-oss-20b", "https://api.groq.com/openai/v1", "k", 0.2, 5)
    p._http = httpx.Client(transport=httpx.MockTransport(lambda r: httpx.Response(429, json=body)))
    with pytest.raises(RateLimited) as e:
        p.chat([{"role": "user", "content": "hi"}], [])
    assert abs(e.value.wait_s - 23.3325) < 1e-3 and "groq.com" in str(e.value)


def test_gpt_oss_asks_for_low_effort_and_falls_back() -> None:
    import json as _json

    import httpx

    seen = []

    def handler(req: httpx.Request) -> httpx.Response:
        body = _json.loads(req.content)
        seen.append(body.get("reasoning_effort"))
        if "reasoning_effort" in body:
            return httpx.Response(400, json={"error": {"message": "unknown parameter: reasoning_effort"}})
        return httpx.Response(200, json={"choices": [{"message": {"content": "ok"}}]})

    p = OpenAICompatProvider("openai/gpt-oss-20b", "http://x/v1", None, 0.2, 5)
    p._http = httpx.Client(transport=httpx.MockTransport(handler))
    assert p.chat([{"role": "user", "content": "hi"}], []).content == "ok"
    assert p.chat([{"role": "user", "content": "hi"}], []).content == "ok"
    assert seen == ["low", None, None]  # tried once, then never again
