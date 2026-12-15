"""The brain against protocol/freefall-protocol.v1.json."""
import ast
import asyncio
import json
from pathlib import Path

from jsonschema import Draft202012Validator

import freefall
from freefall.config import Config
from freefall.server import SESSION_PATH, session
from freefall.server.dispatch import RECOVERABLE

from support import ack, client, next_command, send

SPEC = json.loads((Path(__file__).parents[2] / "protocol/freefall-protocol.v1.json").read_text(encoding="utf-8"))
DEFS = SPEC["$defs"]
VALID = Draft202012Validator(SPEC)
SERVER = Path(freefall.__file__).parent / "server"


def events(direction):
    return {ev: d for d in DEFS.values() if d.get("x-direction") == direction for ev in d.get("x-events", [])}


def test_examples_validate_and_every_event_has_a_shape():
    Draft202012Validator.check_schema(SPEC)
    both = {**events("client-to-brain"), **events("brain-to-client")}
    assert set(both) == set(DEFS["Envelope"]["properties"]["type"]["enum"])
    for kind, d in both.items():
        for example in d["examples"]:
            assert not list(VALID.iter_errors(dict(type=kind, id="e", session="s", ts=0.5, data=example))), kind


def test_the_brain_handles_and_sends_exactly_the_listed_events():
    tree = ast.parse((SERVER / "session.py").read_text(encoding="utf-8"))
    handled = {"session.create"} | {
        v.value.value for case in ast.walk(tree) if isinstance(case, ast.match_case)
        for v in ast.walk(case.pattern) if isinstance(v, ast.MatchValue)
    }
    assert handled == set(events("client-to-brain"))
    sent = set()
    for file in SERVER.glob("*.py"):
        for call in ast.walk(ast.parse(file.read_text(encoding="utf-8"))):
            if isinstance(call, ast.Call) and isinstance(call.func, ast.Attribute) and call.func.attr in ("emit", "request"):
                arg = call.args[1 if call.func.attr == "request" else 0]
                if isinstance(arg, ast.Constant):
                    sent.add(arg.value)
    assert sent == set(events("brain-to-client"))


def test_shared_constants():
    assert SPEC["x-endpoint"]["path"] == SESSION_PATH
    assert SPEC["x-media"]["header_struct"] == session.HEADER.format and set(SPEC["x-modes"]) == session.MODES
    assert set(SPEC["x-client-errors"]["replan"]) == set(RECOVERABLE)


def test_every_event_of_a_dry_run_validates():
    async def run():
        async with client(config=Config(provider="fake:demo")) as (ws, s):
            seen = []
            real = s.ws.send

            async def record(text):
                seen.append(json.loads(text))
                await real(text)

            s.ws.send = record
            await send(ws, "input.text.append", text="show me a dry run")
            for _ in range(3):  # its click is outside this small picture
                await ack(ws, await next_command(ws))
            await asyncio.wait_for(s.job, 5)
            return seen

    seen = asyncio.run(run())
    assert {"computer.commands", "task.updated", "clock.report"} <= {e["type"] for e in seen}
    for event in seen:
        assert not list(VALID.iter_errors(event)), event
