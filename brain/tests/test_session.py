"""The app's side of the wire, over a real WebSocket on a unix socket. No model, no input."""
import asyncio
import json
from io import BytesIO

import pytest
from PIL import Image
from websockets.exceptions import ConnectionClosed

from freefall.commands import parse_line
from freefall.config import Config
from freefall.decide.fake import FakeDecider
from freefall.providers.fake import FakeProvider
from freefall.server.dispatch import MAX_RECOVERIES, WireGate, stale
from freefall.server.session import HEADER, Session

from support import ack, act, client, frame, next_command, send, until


def planner(monkeypatch, *script):
    p = FakeProvider(script=list(script))
    monkeypatch.setattr("freefall.server.session.get_provider", lambda *_: p)
    return p


def test_lines_reach_the_app_while_the_model_still_writes(monkeypatch):
    ready = asyncio.Event()

    class Planner(FakeProvider):
        async def stream(self, *a, **kw):
            yield "click 4"
            yield " 6\n"
            await ready.wait()
            yield 'done "ok"'

    monkeypatch.setattr("freefall.server.session.get_provider", lambda *_: Planner())

    async def run():
        async with client() as (ws, s):
            await send(ws, "input.text.append", text="look around")
            c = await next_command(ws)
            assert c["seq"] == 17 and c["target"] == dict(x=4, y=6, display=7)
            await ack(ws, c)
            assert (await until(ws, "clock.report"))["disp"] >= 0
            ready.set()
            await ack(ws, await next_command(ws))
            await until(ws, "task.updated", state="done")

    asyncio.run(run())


@pytest.mark.parametrize("scope", ["user-input", "escape"])
def test_a_takeover_stops_the_task_and_the_next_one_needs_a_fresh_frame(scope):
    async def run():
        async with client() as (ws, s):
            await send(ws, "input.text.append", text="test")
            await next_command(ws)
            await send(ws, "computer.input.nack", scope=scope, cmd_ids=[], released=[])
            await until(ws, "computer.label.updated", label="Paused")
            await until(ws, "task.updated", state="stopped")
            assert not s.pending and s.job.done()
            await send(ws, "input.text.append", text="retry")
            await until(ws, "computer.label.updated", label="Thinking")
            await ws.send(frame(18))
            assert (await next_command(ws))["seq"] == 18

    asyncio.run(run())


def test_deleting_asks_and_a_no_ends_it():
    async def run():
        async with client("background") as (ws, s):
            work = asyncio.create_task(act(s, "hold shift", "press q", "release shift"))
            for line in ("hold shift", "press q", "release shift"):
                c = await next_command(ws)
                assert c["line"] == line
                await ack(ws, c)
            assert all("denied" not in r for r in await work) and not s.held
            work = asyncio.create_task(act(s, "press shift+delete", "press a"))
            q = await until(ws, "confirm.request")
            assert q["summary"] == "press shift+delete"
            await send(ws, "confirm.reply", confirm_id=q["confirm_id"], approved=False)
            assert len(out := await work) == 1 and "denied" in out[0]

    asyncio.run(run())


def test_a_yes_runs_it_and_the_command_id_cannot_confirm_itself():
    async def run():
        async with client("background") as (ws, s):
            work = asyncio.create_task(act(s, "press shift+delete"))
            q = await until(ws, "confirm.request")
            await send(ws, "confirm.reply", confirm_id=q["cmd_id"], approved=True)
            await asyncio.sleep(0.05)
            assert not work.done()
            await send(ws, "confirm.reply", confirm_id=q["confirm_id"], approved=True)
            await ack(ws, await next_command(ws))
            assert await work == ["press shift+delete (ok)"]

    asyncio.run(run())


def test_confirmations_off_never_asks():
    async def run():
        async with client("background", confirmations=False) as (ws, s):
            work = asyncio.create_task(act(s, "press shift+delete"))
            await ack(ws, await next_command(ws))
            assert await work == ["press shift+delete (ok)"]

    asyncio.run(run())


def test_drive_needs_consent_and_losing_it_stops_the_task(monkeypatch):
    planner(monkeypatch, "click 3 3\n")

    async def refused():
        with pytest.raises(ConnectionClosed):
            async with client("drive"):
                pass

    async def run():
        async with client("drive", Config(provider="openai:x", decider="fake"), drive_consent=True) as (ws, s):
            await send(ws, "input.text.append", text="test")
            await next_command(ws)
            await send(ws, "client.state", held=[], drive_consent=False)
            await until(ws, "computer.label.updated", label="Paused")
            assert s.mode == "dry-run" and s.job.done()

    asyncio.run(refused())
    asyncio.run(run())


@pytest.mark.parametrize("error", ["stale_target", "no_element_here", "needs_drive: drag"])
def test_the_model_replans_after_an_error_it_can_fix(monkeypatch, error):
    p = planner(monkeypatch, "click 2 3\npress space\n", 'done "new"')

    async def run():
        async with client() as (ws, s):
            await send(ws, "input.text.append", text="test")
            c = await next_command(ws)
            await ws.send(frame(18, "red"))
            await ack(ws, c, error)
            c = await next_command(ws)
            assert c["seq"] == 18 and c["line"] == 'done "new"'  # the rest of that turn never ran
            await ack(ws, c)
            await until(ws, "task.updated", state="done")
            context = p.calls[1]["messages"][1].content
            assert "click 2 3 did not run" in context and "The rest of that turn was skipped" in context

    asyncio.run(run())


def test_the_same_dead_end_stops_after_a_few_tries(monkeypatch):
    planner(monkeypatch, "click 2 3\n")

    async def run():
        async with client(config=Config(provider="fake", decider="fake", app_response_timeout_s=0.05)) as (ws, s):
            await send(ws, "input.text.append", text="test")
            for i in range(MAX_RECOVERIES + 1):
                c = await next_command(ws)
                await ws.send(frame(18 + i))
                await ack(ws, c, "no_element_here")
            assert "gave up" in (await until(ws, "error"))["message"]
            await until(ws, "task.updated", state="stopped")

    asyncio.run(run())


def test_any_other_error_ends_the_task(monkeypatch):
    planner(monkeypatch, "click 2 3\n")

    async def run():
        async with client() as (ws, s):
            await send(ws, "input.text.append", text="test")
            await ack(ws, await next_command(ws), "input_failed: no keyboard")
            error = await until(ws, "error")
            assert error["code"] == "stopped" and "no keyboard" in error["message"]

    asyncio.run(run())


def test_scripted_models_never_act_on_the_whole_desktop():
    async def run():
        async with client("background", config=Config(provider="fake:demo")) as (ws, s):
            await send(ws, "input.text.append", text="show me")
            assert (await until(ws, "error"))["code"] == "dry_run_only"

    asyncio.run(run())


def test_the_demo_never_acts_not_even_in_one_app():
    async def run():
        async with client("background", config=Config(provider="fake:demo"), target_app="Notes") as (ws, s):
            for text in ("show me", "type hello", "scroll down"):
                await send(ws, "input.text.append", text=text)
                assert (await until(ws, "error"))["code"] == "dry_run_only"

    asyncio.run(run())


def test_the_gate_stays_on_for_real_input_whatever_the_config_says():
    decider = FakeDecider({"risk": 4})
    s = Session(Config(decider="fake", risk_check="off"))
    s.cmd_id = "c_test"
    try:
        assert WireGate(s, decider).mode == "off"  # a dry run sends nothing
        for s.mode in ("background", "drive"):
            assert WireGate(s, decider).mode == "mutating"
    finally:
        s.tasks.close()


def test_old_coordinates_are_stale_only_where_the_screen_changed():
    s = Session(Config())
    try:
        s.media(frame(1))
        old, cmd = s.ring.newest(), parse_line("click 5 5")
        s.media(frame(2))
        assert not stale(cmd, old, s.ring.newest(), old.t + 2)
        s.media(frame(3, "red"))
        assert not stale(cmd, old, s.ring.newest(), old.t + 1)
        assert stale(cmd, old, s.ring.newest(), old.t + 2)
    finally:
        s.tasks.close()


def test_malformed_events_do_not_end_the_session():
    async def run():
        async with client() as (ws, s):
            for bad in (b"x", b"\x01" + bytes(12) + b"not a jpeg", "[]", '{"type":"nope","data":{}}',
                        '{"type":"input.text.append","data":{"text":""}}', frame(17)):
                await ws.send(bad)
                assert (await until(ws, "error"))["code"] == "bad_event"
            await send(ws, "input.text.append", text="still here")
            await next_command(ws)

    asyncio.run(run())


def test_oversized_pictures_are_refused():
    s = Session(Config())
    data = BytesIO()
    Image.new("L", (5000, 4000)).save(data, "JPEG")
    try:
        with pytest.raises(ValueError, match="too large"):
            s.media(HEADER.pack(1, 0.0, 1) + data.getvalue())
    finally:
        s.tasks.close()


def test_running_out_of_time_says_so(monkeypatch):
    class Slow(FakeProvider):
        async def stream(self, *a, **kw):
            await asyncio.sleep(30)
            yield ""

    monkeypatch.setattr("freefall.server.session.get_provider", lambda *_: Slow())

    async def run():
        async with client(config=Config(provider="fake", decider="fake", max_seconds=0.1)) as (ws, s):
            await send(ws, "input.text.append", text="test")
            assert (await until(ws, "error"))["code"] == "timeout"
            await until(ws, "task.updated", state="stopped")

    asyncio.run(run())


def test_a_provider_error_is_shown_without_keys(monkeypatch):
    monkeypatch.setenv("OPENAI_API_KEY", "sk-secret-value-123456")

    class Broken(FakeProvider):
        async def stream(self, *a, **kw):
            raise RuntimeError("bad key sk-secret-value-123456")
            yield ""

    monkeypatch.setattr("freefall.server.session.get_provider", lambda *_: Broken())

    async def run():
        async with client() as (ws, s):
            await send(ws, "input.text.append", text="test")
            message = (await until(ws, "error"))["message"]
            assert "bad key" in message and "sk-secret" not in message

    asyncio.run(run())


# ------------------------------------------------------------------ the door
def test_only_the_app_that_started_the_brain_gets_in():
    async def connects(**kwargs):
        try:
            async with client(**kwargs):
                return True
        except ConnectionClosed as exc:
            assert exc.rcvd.code == 1008
            return False

    async def run():
        from websockets.asyncio.client import unix_connect
        from websockets.asyncio.server import unix_serve
        from tempfile import TemporaryDirectory
        from freefall.server import Hub

        assert await connects(token="right")
        hub = Hub(Config(provider="fake"), "right")
        with TemporaryDirectory(dir="/tmp") as tmp:
            async with unix_serve(hub.websocket, tmp + "/ws"):
                good = {"Authorization": "Bearer right"}
                for headers in ({}, {"Authorization": "Bearer wrong"}, {"Authorization": "right"},
                                {**good, "Origin": "https://example.invalid"}):
                    async with unix_connect(tmp + "/ws", uri="ws://localhost/v1/session",
                                            additional_headers=headers) as ws:
                        with pytest.raises(ConnectionClosed):
                            await ws.recv()
                        assert ws.close_code == 1008
                for first in (b"{}", '{"type":"session.create","data":null}', "[" * 2000):
                    async with unix_connect(tmp + "/ws", uri="ws://localhost/v1/session",
                                            additional_headers=good) as ws:
                        await ws.send(first)
                        with pytest.raises(ConnectionClosed):
                            await ws.recv()

    asyncio.run(run())


def test_the_served_brain_prints_its_port_and_leaves_with_the_app():
    import os
    import subprocess
    import sys

    env = {**os.environ, "FREEFALL_BRAIN_TOKEN": "t" * 32}
    p = subprocess.Popen([sys.executable, "-m", "freefall.cli", "serve", "--provider", "fake:demo", "--exit-with-app"],
                         stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, env=env)
    try:
        ready = json.loads(p.stdout.readline())
        assert ready["ready"] and ready["port"] > 0 and ready["provider"] == "fake:demo"
        p.stdin.close()
        assert p.wait(5) == 0
    finally:
        p.kill()
        p.stdout.close()


def test_a_server_without_a_token_must_be_asked_for():
    import subprocess
    import sys

    r = subprocess.run([sys.executable, "-m", "freefall.cli", "serve"], capture_output=True, text=True, timeout=20,
                       env={"PATH": "/usr/bin"})
    assert r.returncode == 2 and "FREEFALL_BRAIN_TOKEN" in r.stderr


def test_an_announced_step_is_put_to_the_user_in_its_words(monkeypatch):
    p = planner(monkeypatch, 'final "say “hi” to Bob"\ntype "hi"\npress return\n', 'done "x"')

    async def run():
        async with client("background", config=Config(provider="ollama:x", decider="fake")) as (ws, s):
            await send(ws, "input.text.append", text="look around")
            c = await next_command(ws)
            assert c["line"] == 'type "hi"'
            await ack(ws, c)
            q = await until(ws, "confirm.request")
            assert q["purpose"] == "say “hi” to Bob" and q["summary"] == "press return"
            await send(ws, "confirm.reply", confirm_id=q["confirm_id"], approved=False)
            assert "did not allow this: say “hi” to Bob" in (await until(ws, "error"))["message"]
            await until(ws, "task.updated", state="stopped")
            assert len(p.calls) == 1, "a no ends the task"

    asyncio.run(run())


def test_a_report_without_workspaces_forgets_the_old_summary():
    async def run():
        async with client() as (ws, s):
            await send(ws, "client.state", held=[], workspaces="1 (shown): Notes, Mail")
            while s.state.get("workspaces") is None:
                await asyncio.sleep(0.01)
            await send(ws, "client.state", held=[])
            while "workspaces" in s.state:
                await asyncio.sleep(0.01)

    asyncio.run(asyncio.wait_for(run(), 5))
