"""Shared pieces for tests: a planner sink that records, and an app over a unix socket."""
import asyncio
import json
from contextlib import asynccontextmanager
from io import BytesIO
from tempfile import TemporaryDirectory

from PIL import Image
from websockets.asyncio.client import unix_connect
from websockets.asyncio.server import unix_serve

from freefall.commands import MUTATING
from freefall.config import Config
from freefall.server import Hub
from freefall.server.session import HEADER, NoModel
from freefall.sink import ExecResult, Held


class RecordingSink:
    def __init__(self, clock, killswitch, errors=()):
        self.clock, self.killswitch = clock, killswitch
        self.held = Held()
        self.lines = []
        self.errors = list(errors)

    @property
    def acted(self):
        return [line for verb, line in self.lines if verb in MUTATING]

    async def execute(self, cmd, frame):
        self.lines.append((cmd.verb, cmd.raw))
        if cmd.verb == "hold":
            self.held.keys.append(cmd.args["key"])
        elif cmd.verb == "release":
            self.held.keys = [k for k in self.held.keys if cmd.args["key"] not in (k, "all")]
        error = self.errors.pop(0) if self.errors and cmd.verb in MUTATING else None
        return ExecResult(cmd, posted_t=None if error else self.clock.now(), error=error)


def frame(seq=1, color="white", size=(128, 96)):
    data = BytesIO()
    Image.new("RGB", size, color).save(data, "JPEG")
    return HEADER.pack(1, 0.5, seq) + data.getvalue()


async def send(ws, kind, **data):
    await ws.send(json.dumps(dict(type=kind, data=data)))


async def until(ws, kind, timeout=5, **fields):
    async with asyncio.timeout(timeout):
        while True:
            event = json.loads(await ws.recv())
            if event["type"] == kind and fields.items() <= event["data"].items():
                return event["data"]
            assert event["type"] != "computer.commands", event


@asynccontextmanager
async def client(mode="dry-run", config=None, token=None, **create):
    """A hub and a connected app session that already sent one frame (seq 17)."""
    hub = Hub(config or Config(provider="fake", decider="fake"), token)
    headers = {"Authorization": f"Bearer {token}"} if token else {}
    with TemporaryDirectory(dir="/tmp") as tmp:
        path = tmp + "/ws"
        async with (
            unix_serve(hub.websocket, path),
            unix_connect(path, uri="ws://localhost/v1/session", additional_headers=headers) as ws,
        ):
            await send(ws, "session.create", mode=mode,
                       **{"modes": ["dry-run", "background", "drive", "guide"], **create})
            await until(ws, "session.created")
            await ws.send(frame(17))
            await send(ws, "media.frame.meta", seq=17, display=7)
            s = next(iter(hub.sessions))
            await s.ring.wait_first()
            yield ws, s


async def ack(ws, command, error=None):
    result = dict(cmd_id=command["cmd_id"], at=1, ok=error is None, **({"error": error} if error else {}))
    await send(ws, "computer.command.results", results=[result])


async def next_command(ws):
    return (await until(ws, "computer.commands"))["cmds"][0]


def act(session, *lines):
    """Run ready-made lines through the session's gate and wire, without a model."""
    return session.brain(NoModel()).raw(list(lines))
