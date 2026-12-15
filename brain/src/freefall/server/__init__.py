"""The brain's WebSocket server: loopback only, one token per launch."""
from __future__ import annotations

import asyncio
import hmac
import json
import struct
import sys

from websockets.asyncio.server import serve as listen
from websockets.exceptions import ConnectionClosed

from .dispatch import DryRunOnly
from .session import Session

SESSION_PATH = "/v1/session"
MAX_MESSAGE = 8 << 20
BAD_EVENT = (ValueError, TypeError, KeyError, AttributeError, RecursionError, OverflowError, SyntaxError,
             struct.error, OSError)


class Hub:
    def __init__(self, cfg, token: str | None = None):
        self.cfg = cfg
        self.token = token
        self.sessions: set[Session] = set()

    def authorized(self, request) -> bool:
        """The token from this launch. A browser page cannot send the header,
        and one that announces its Origin is refused whatever it sends."""
        if request.headers.get("Origin") is not None:
            return False
        if self.token is None:
            return True
        scheme, _, presented = (request.headers.get("Authorization") or "").partition(" ")
        return scheme.lower() == "bearer" and hmac.compare_digest(presented.encode(), self.token.encode())

    async def websocket(self, ws):
        if ws.request.path != SESSION_PATH:
            await ws.close(1008, f"expected {SESSION_PATH}")
            return
        if not self.authorized(ws.request):
            await ws.close(1008, "not authorized")
            return
        s = Session(self.cfg, ws)
        try:
            raw = await asyncio.wait_for(ws.recv(), 10)
            first = json.loads(raw) if isinstance(raw, str) else None
            if not isinstance(first, dict) or first["type"] != "session.create" or not isinstance(first["data"], dict):
                raise ValueError
            await s.create(first["data"])
            self.sessions.add(s)
            async for msg in ws:
                try:
                    await s.receive(msg)
                except DryRunOnly as exc:
                    await s.emit("error", code="dry_run_only", message=str(exc))
                except BAD_EVENT as exc:
                    detail = str(exc) if type(exc) is ValueError else "invalid event"
                    await s.emit("error", code="bad_event", message=detail[:300])
        except (ValueError, TypeError, KeyError, IndexError, RecursionError, TimeoutError):
            await ws.close(1008, "invalid session.create or missing consent")
        except ConnectionClosed:
            pass
        finally:
            self.sessions.discard(s)
            await s.close()


async def stdin_closed() -> None:
    """Returns when the app that started this brain goes away."""
    loop = asyncio.get_running_loop()
    reader = asyncio.StreamReader()
    await loop.connect_read_pipe(lambda: asyncio.StreamReaderProtocol(reader), sys.stdin)
    while await reader.read(4096):
        pass


async def serve(cfg, port: int = 8765, *, token: str | None = None, exit_with_app: bool = False, ready=None) -> None:
    hub = Hub(cfg, token)
    async with listen(hub.websocket, "127.0.0.1", port, max_size=MAX_MESSAGE, compression=None) as server:
        if ready:
            ready(server.sockets[0].getsockname()[1])
        try:
            if exit_with_app:
                await stdin_closed()
            else:
                await asyncio.get_running_loop().create_future()
        finally:
            from ..providers import close_all

            await close_all()
