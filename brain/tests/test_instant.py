"""Instant commands: matched before any model call, run through the safety
gate and the session's mode. No TCP, no model, no key, no real input."""

import asyncio
import statistics
import time

import pytest

from freefall import instant
from freefall.commands import Command, Rejected, parse_line
from freefall.providers.fake import FakeProvider
from freefall.safety.gate import SafetyGate

from support import ack, client, frame, next_command, send, until


# ------------------------------------------------------------------ grammar
def test_move_pointer_has_no_click_or_keyboard_events():
    for text, expected in [
        ("Move your pointer to the center of this window.", "move 500 300"),
        ("Move the mouse to the top right", "move 900 60"),
        ("Move cursor to bottom-left corner", "move 100 540"),
    ]:
        assert instant.plan(instant.match(text), 1000, 600, (2, 5)) == [expected]
    assert instant.match("move the mouse to the center and click") is None


def test_browser_visit_uses_the_existing_window():
    request = "Open YouTube in the current Brave browser."
    intent = instant.match(request, target_app="Brave Origin")
    assert instant.plan(intent, 1024, 768) == [
        "press ctrl+t", "wait 300", "press ctrl+l", 'type "https://www.youtube.com/"', "press return",
    ]
    for name in ("Foot", "Firefox", "brave-chatgpt.com__-Default", None):
        assert instant.match(request, target_app=name) is None
    assert instant.match("open example.org", target_app="Firefox").kind == "visit"
    for task in ("open youtube and post", "open https://name@example.org", "open javascript:alert(1)"):
        assert instant.match(task, target_app="Brave Origin") is None


@pytest.mark.parametrize(
    "text, kind, extra",
    [
        ("scroll down", "scroll", dict(dy=360)),
        ("Scroll up 5", "scroll", dict(dy=-600)),
        ("scroll down by 2 notches", "scroll", dict(dy=240)),
        ("scroll down a bit", "scroll", dict(dy=120)),
        ("scroll up a lot", "scroll", dict(dy=-960)),
        ("please scroll down.", "scroll", dict(dy=360)),
        ("next tab", "press", dict(keys=("ctrl", "tab"))),
        ("go to the previous tab", "press", dict(keys=("ctrl", "shift", "tab"))),
        ("zoom in", "press", dict(keys=("ctrl", "="))),
        ("zoom out", "press", dict(keys=("ctrl", "-"))),
        ("press ctrl+t", "press", dict(keys=("ctrl", "t"))),
        ("press control shift t", "press", dict(keys=("ctrl", "shift", "t"))),
        ("press return", "press", dict(keys=("return",))),
        ("click", "click", dict(count=1, button="left")),
        ("double click", "click", dict(count=2)),
        ("right-click here", "click", dict(button="right")),
        ("type hello world", "type", dict(text="hello world")),
        ('type "see you at 5, ok"', "type", dict(text="see you at 5, ok")),
        ("type Hello!", "type", dict(text="Hello!")),
        ("please type really?", "type", dict(text="really?")),
        ("type it’s late.", "type", dict(text="it’s late.")),
        ('type "done." please', "type", dict(text="done.")),
        ("open Firefox", "open", dict(text="Firefox")),
        ("open the Downloads folder", "open", dict(text="Downloads")),
        ("open System Settings", "open", dict(text="System Settings")),
        ("open ~/Projects", "open", dict(text="~/Projects")),
    ],
)
def test_grammar_matches(text, kind, extra):
    m = instant.match(text)
    assert m is not None and m.kind == kind
    for k, v in extra.items():
        assert getattr(m, k) == v


@pytest.mark.parametrize(
    "text",
    [
        "find the cheapest flight to Lisbon",
        "open settings and turn on dark mode",
        "open a new tab",
        "open the file in Preview",
        "type a reply to Anna",
        "type thanks, see you then",
        "type thanks please",
        "press the blue button",
        "scroll down and click buy",
        "scroll down 500",
        "click the Send button",
        "again",  # no scroll yet
        "a little more",
        "",
        "   ",
        "type",
        "open",
    ],
)
def test_everything_else_goes_to_the_model(text):
    assert instant.match(text) is None


def test_again_and_a_little_more_only_within_15_s_of_a_scroll():
    last = (100.0, 0, 360)
    again = instant.match("again", last_scroll=last, now=114.9)
    assert again.kind == "repeat" and again.scale == 1.0
    more = instant.match("a little more", last_scroll=last, now=101)
    assert more.kind == "repeat" and more.scale == 0.5
    assert instant.plan(more, 200, 100) == ["scroll 100 50 0 180"]
    assert instant.plan(again, 200, 100) == ["scroll 100 50 0 360"]
    assert instant.match("again", last_scroll=last, now=115.1) is None
    assert instant.match("keep going", last_scroll=(0, 0, -120), now=3).dy == -120
    # Half of a one-line scroll is still one line, same direction.
    assert instant.plan(instant.match("a bit more", last_scroll=(0, 0, -40), now=1), 10, 10) == ["scroll 5 5 0 -40"]


def test_plan_lines_parse_and_pass_through_the_gate():
    lines = []
    for text in ["scroll down", "next tab", "zoom in", "press ctrl+t", "type hi", "open Firefox"]:
        lines += instant.plan(instant.match(text), 640, 400)
    assert lines == [
        "scroll 320 200 0 360", "press ctrl+tab", "press ctrl+=", "press ctrl+t", 'type "hi"', 'open "Firefox"',
    ]
    for line in lines:
        assert isinstance(parse_line(line, width=640, height=400), Command)
    # The click needs the pointer; outside the frame it is refused.
    click = instant.match("click")
    assert instant.plan(click, 640, 400, (10, 20)) == ["click 10 20"]
    assert instant.plan(instant.match("right click"), 640, 400, (10, 20)) == ["click 10 20 right"]
    assert instant.plan(instant.match("double click"), 640, 400, (10, 20)) == ["double 10 20"]
    with pytest.raises(instant.InstantError):
        instant.plan(click, 640, 400, None)
    with pytest.raises(instant.InstantError):
        instant.plan(click, 640, 400, (700, 20))
    # Scrolls land at the pointer when it is over the frame.
    assert instant.plan(instant.match("scroll up"), 640, 400, (5, 6)) == ["scroll 5 6 0 -360"]


def test_opening_an_app_never_asks():
    cmd = parse_line('open "Firefox"')
    assert isinstance(cmd, Command) and cmd.verb == "open" and cmd.args["text"] == "Firefox"
    assert isinstance(parse_line('open ""'), Rejected)
    assert not SafetyGate().needs_risk_check(cmd)
    # Scrolls and the tab and zoom combos are navigation: no risk call.
    for text in ["scroll down", "next tab", "previous tab", "zoom in", "zoom out"]:
        line = instant.plan(instant.match(text), 640, 400)[0]
        assert not SafetyGate().needs_risk_check(parse_line(line, width=640, height=400)), line
    # Dangerous text typed instantly is still denied by the gate's rules.
    deny = asyncio.run(SafetyGate().check(parse_line(instant.plan(instant.match('type "sudo rm -rf /"'), 10, 10)[0])))
    assert deny.action == "deny"


# ------------------------------------------------------------- session wire
@pytest.fixture
def no_model(monkeypatch):
    def build(*_):
        raise AssertionError("a model was built")

    monkeypatch.setattr("freefall.server.session.get_provider", build)


def test_browser_drive_stops_before_typing_if_new_tab_fails(no_model):
    async def run():
        async with client("drive", drive_consent=True, target_app="Brave Origin") as (ws, session):
            await send(ws, "input.text.append", text="Open YouTube in the current Brave browser.")
            command = await next_command(ws)
            assert command["line"] == "press ctrl+t"
            await ack(ws, command, error="off_target_window")
            await ws.send(frame(18))  # the desktop refresh after a rejected action
            await until(ws, "error", code="instant")
            await asyncio.wait_for(session.job, 1)

    asyncio.run(run())


def test_scroll_runs_fast_and_without_a_model(no_model):
    took = []

    async def run():
        async with client() as (ws, s):
            for _ in range(7):
                start = time.perf_counter()
                await send(ws, "input.text.append", text="scroll down")
                c = await next_command(ws)
                took.append((time.perf_counter() - start) * 1000)
                assert c["line"] == "scroll 64 48 0 360" and c["mode"] == "dry-run"
                await ack(ws, c)
                await until(ws, "computer.label.updated", label="Listening")
                await asyncio.wait_for(s.job, 1)

    asyncio.run(run())
    assert statistics.median(took) < 50


def test_a_click_lands_at_the_pointer(no_model):
    async def run():
        async with client() as (ws, s):
            await send(ws, "media.frame.meta", seq=17, display=0, region=[100, 50, 256, 192])
            await send(ws, "client.state", pointer={"x": 140, "y": 70})
            await send(ws, "input.text.append", text="click")
            c = await next_command(ws)
            assert c["line"].startswith("click 20 10")
            await ack(ws, c)
            await asyncio.wait_for(s.job, 1)

            await send(ws, "client.state", pointer={"x": 5, "y": 5})
            await send(ws, "input.text.append", text="click")
            assert "Say what to click" in (await until(ws, "error", code="instant"))["message"]

    asyncio.run(run())


def test_a_first_command_that_fails_still_ends(no_model):
    async def run():
        async with client("guide") as (ws, s):
            await send(ws, "input.text.append", text="scroll down")
            await until(ws, "error", code="instant")
            await until(ws, "computer.label.updated", label="Listening")
            await asyncio.wait_for(s.job, 1)

    asyncio.run(run())


def test_instant_commands_pass_the_gate_and_repeat(no_model):
    async def run():
        async with client("background") as (ws, s):
            await send(ws, "input.text.append", text="next tab")
            c = await next_command(ws)
            assert c["line"] == "press ctrl+tab" and c["mode"] == "background"
            await ack(ws, c)
            await until(ws, "task.updated", state="done", title="next tab")
            await asyncio.wait_for(s.job, 1)

            await send(ws, "input.text.append", text='type "sudo rm -rf ~"')
            assert (await until(ws, "computer.safety.finished"))["outcome"] == "block"
            assert "did not run" in (await until(ws, "error", code="instant"))["message"]
            await asyncio.wait_for(s.job, 1)

            for text, line in (("scroll down 2", "scroll 64 48 0 240"), ("a little more", "scroll 64 48 0 120")):
                await send(ws, "input.text.append", text=text)
                c = await next_command(ws)
                assert c["line"] == line
                await ack(ws, c)
                await asyncio.wait_for(s.job, 1)

            await send(ws, "input.text.append", text="click")
            assert "Say what to click" in (await until(ws, "error", code="instant"))["message"]
            await asyncio.wait_for(s.job, 1)

            await send(ws, "input.text.append", text="open Nonexistent App")
            c = await next_command(ws)
            assert c["line"] == 'open "Nonexistent"'
            await ws.send(frame(18))
            await ack(ws, c, "open_not_found")
            assert "no app or folder" in (await until(ws, "error", code="instant"))["message"]

    asyncio.run(run())


def test_unmatched_text_goes_to_the_model(monkeypatch):
    built = []
    planner = FakeProvider(script=['done "ok"\n'])
    monkeypatch.setattr("freefall.server.session.get_provider", lambda *_: built.append(1) or planner)

    async def run():
        async with client() as (ws, s):
            await send(ws, "input.text.append", text="open the settings and turn on dark mode")
            await ack(ws, await next_command(ws))
            await until(ws, "task.updated", state="done")

    asyncio.run(run())
    assert built == [1]


def test_typed_text_arrives_to_the_letter():
    for text in ("it’s “late”.", 'say "hi" to l’été', "plain"):
        intent = instant.match(f'type "{text}"')
        (line,) = instant.plan(intent, 100, 100)
        assert parse_line(line).args["text"] == text
    assert parse_line("type “it’s”").args["text"] == "it's"
