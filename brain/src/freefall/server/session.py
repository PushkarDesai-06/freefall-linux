"""One app connection: its frames, its task list and at most one task acting at a time."""
from __future__ import annotations

import asyncio
import json
import math
import struct
import uuid
from functools import partial
from io import BytesIO

from PIL import Image

from .. import instant
from ..brain import BrainConfig
from ..capture.ring import FrameRing
from ..clock import SessionClock
from ..commands import PIXELS
from ..config import split_spec
from ..decide import get_decider
from ..elements import ElementStore
from ..providers import get_provider
from ..redact import redact
from ..tasks import TaskStore
from ..types import Frame
from .dispatch import DryRunOnly, SessionBrain, WireGate, WireSink, scripted

HEADER = struct.Struct(">BdI")
MODES = {"dry-run", "background", "drive", "guide"}
GUIDE_HISTORY = 6  # earlier question/answer pairs a Guide follow-up sees
MAX_FRAME_PIXELS = 16_000_000
MAX_TASK_CHARS = 8_000
FRAME_META = ("display", "scale", "changed_rect", "region", "windows")


class NoModel:
    """The planner stand-in for instant commands: they never call a model."""

    name = "instant"
    coordinate_space = PIXELS
    timing = None

    def stream(self, *args, **kwargs):
        raise RuntimeError("instant commands never call a model")


class Session:
    def __init__(self, cfg, ws=None):
        self.ws = ws
        self.cfg = cfg
        self.id = "s_" + uuid.uuid4().hex
        self.clock = SessionClock()
        self.ring = FrameRing(cfg.ring_size)
        self.tasks = TaskStore()
        self.mode = "dry-run"
        self.modes = {"dry-run"}
        self.consent = False
        self.serial = 0
        self.cmd_id = None
        self.pending = {}
        self.job = None
        self.current = None
        self.stopping = False
        self.stopped = set()
        self.state = {}
        self.held = set()
        self.status = "Listening"
        self.fresh_after = None
        self.display = 0
        self.target_app = None  # Private mode: the one app this session sees and acts in
        self.capture_mode = "screen"
        self.confirmations = cfg.confirmations
        self.elements = ElementStore()
        self.guide_history = []  # Guide mode: (question, what was said and shown), oldest first
        self.last_scroll = None  # (time, dx, dy) of the last scroll that ran: "again"
        self.telemetry = None
        if cfg.log_sessions:
            from ..telemetry import Telemetry

            self.telemetry = Telemetry(cfg.runs_dir, self.clock, session_id=self.id)

    # ---------------------------------------------------------------- wire
    async def emit(self, kind, **data):
        if self.ws is None:
            return
        envelope = dict(type=kind, id="evt_" + uuid.uuid4().hex, session=self.id, ts=self.clock.now(), data=data)
        await self.ws.send(json.dumps(envelope, allow_nan=False))

    async def label(self, value, always=False):
        if value in ("Paused", "Listening"):
            self.held.clear()
        if always or value != self.status:
            self.status = value
            await self.emit("computer.label.updated", label=value)

    async def request(self, key, kind, timeout, **data):
        future = self.pending[key] = asyncio.get_running_loop().create_future()
        try:
            await self.emit(kind, **data)
            return await asyncio.wait_for(future, timeout)
        except TimeoutError:
            return None
        finally:
            self.pending.pop(key, None)

    def resolve(self, key, value):
        future = self.pending.get(key)
        if future and not future.done():
            future.set_result(value)

    # --------------------------------------------------------------- session
    def validate_mode(self, mode):
        if mode not in MODES or mode not in self.modes:
            raise ValueError("mode unavailable on this client")
        if mode == "drive" and not self.consent:
            raise ValueError("drive requires explicit app consent")

    def scripted_ok(self, mode):
        """May a scripted model (fake:) send input in `mode`? Dry-run and Guide
        always. The demo promises to touch nothing; other scripts may act in
        Background in a session bound to one declared app (tests)."""
        if mode in ("dry-run", "guide"):
            return True
        demo = split_spec(self.cfg.provider)[1] == "demo"
        return mode == "background" and bool(self.target_app) and not demo

    async def create(self, data):
        modes, displays = data.get("modes", []), data.get("displays", [])
        if not isinstance(modes, list) or not isinstance(displays, list):
            raise ValueError("invalid session capabilities")
        if displays:
            first = displays[0].get("id") if isinstance(displays[0], dict) else None
            if type(first) is not int or not 0 <= first <= 0xFFFFFFFF:
                raise ValueError("invalid display")
            self.display = first
        self.modes = MODES.intersection(modes) | {"dry-run"}
        self.consent = data.get("drive_consent") is True
        self.mode = data.get("mode", "dry-run")
        self.validate_mode(self.mode)
        target = data.get("target_app")
        if target is not None and not (isinstance(target, str) and len(target) <= 256 and target.isprintable()):
            raise ValueError("invalid target_app")
        self.target_app = target if isinstance(target, str) and target.strip() else None
        capture = data.get("capture")
        if capture is not None and capture not in ("screen", "app"):
            raise ValueError("invalid capture")
        self.capture_mode = capture or ("app" if self.target_app else "screen")
        if data.get("confirmations") is False:
            self.confirmations = False
        await self.emit("session.created", session=self.id, brain="freefall/0.2",
                        provider=self.cfg.provider, decider=self.cfg.decider)
        await self.emit("computer.label.updated", label=self.status)

    def media(self, msg):
        kind, ts, seq = HEADER.unpack_from(msg)
        if not math.isfinite(ts) or ts < 0:
            raise ValueError("invalid timestamp")
        payload = msg[HEADER.size:]
        if kind != 1 or (self.ring.newest() and seq <= self.ring.seq):
            raise ValueError("invalid frame kind or sequence")
        try:
            image = Image.open(BytesIO(payload), formats=["JPEG"])
        except Image.DecompressionBombError as exc:
            raise ValueError("frame too large") from exc
        with image as im:
            if im.width * im.height > MAX_FRAME_PIXELS:
                raise ValueError("frame too large")
            im.load()
            w, h = im.size
        prev = self.ring.newest()
        self.ring.push(
            Frame(payload, w, h, self.clock.now(), changed=not prev or prev.jpeg != payload,
                  meta={"client_ts": ts, "display": self.display}),
            seq=seq,
        )

    def frame_meta(self, d):
        display = d.get("display", 0)
        if type(d["seq"]) is not int or type(display) is not int or not 0 <= display <= 0xFFFFFFFF:
            raise ValueError("invalid frame metadata")
        for f in self.ring.latest(self.cfg.ring_size):
            if f.seq == d["seq"]:
                f.meta.update({k: d[k] for k in FRAME_META if k in d})

    async def receive(self, msg):
        if isinstance(msg, bytes):
            return self.media(msg)
        event = json.loads(msg)
        d = event["data"]
        if not isinstance(d, dict):
            raise ValueError("invalid event data")
        match event["type"]:
            case "media.frame.meta":
                self.frame_meta(d)
            case "input.text.append":
                await self.start(d["text"])
            case "client.state":
                await self.client_state(d)
            case "computer.command.results":
                for r in d["results"]:
                    if r["cmd_id"] == self.cmd_id:
                        self.resolve(r["cmd_id"], r)
            case "confirm.reply":
                if d["confirm_id"] != self.cmd_id:
                    self.resolve(d["confirm_id"], d["approved"] is True)
            case "computer.input.nack":
                await self.stop()
            case "ax.elements":
                # Only from a session bound to one app: its tables hold that
                # app's elements and nothing else.
                if not self.target_app:
                    raise ValueError("element tables need a session with a target app")
                self.elements.receive(d)
            case "task.activate" | "task.dismiss" | "task.finish":
                await self.task_action(event["type"], int(d["task_id"]))
            case _:
                raise ValueError("unknown event")

    async def client_state(self, d):
        held = d.get("held", [])
        if not isinstance(held, list) or not all(isinstance(k, str) for k in held):
            raise ValueError("invalid held keys")
        self.state.update(d)
        if "drive_consent" in d:
            self.consent = d["drive_consent"] is True
            if not self.consent and self.mode == "drive":
                await self.stop()
                self.mode = "dry-run"

    # ----------------------------------------------------------------- tasks
    async def task_action(self, kind, key):
        if not self.tasks.get(key):
            raise ValueError("unknown task")
        activate = kind == "task.activate"
        if self.current == key or (activate and self.job and not self.job.done()):
            await self.stop()
        if activate:
            await self.start(self.tasks.get(key).title, key=key)
            return
        self.tasks.done(key)
        (self.stopped.add if kind == "task.dismiss" else self.stopped.discard)(key)
        await self.publish_tasks()

    def describe(self, t):
        return dict(task_id=t.id, title=t.title, state="stopped" if t.id in self.stopped else t.status,
                    notes=self.tasks.notes(t.id))

    async def publish_tasks(self):
        for t in self.tasks.list():
            await self.emit("task.updated", **self.describe(t))

    def brain(self, model=None):
        """A planner run. `model` replaces the configured provider (instant commands)."""
        cfg = self.cfg
        decider = get_decider(cfg.decider, cfg)
        sink = WireSink(self, scripted=model is None and scripted(cfg.provider))
        sink.held.keys = list(self.state.get("held", []))
        guide = self.mode == "guide"
        b = SessionBrain(
            provider=model or get_provider(cfg.provider, cfg),
            decider=decider,
            ring=self.ring,
            executor=sink,
            clock=self.clock,
            tasks=self.tasks,
            gate=WireGate(self, decider),
            elements=self.elements if self.target_app else None,
            telemetry=self.telemetry,
            config=BrainConfig(
                dry_run=self.mode == "dry-run",
                max_turns=cfg.max_turns,
                max_seconds=cfg.max_seconds,
                max_tokens=cfg.max_tokens,
                frames_per_turn=cfg.frames_per_turn,
                app_response_timeout_s=cfg.app_response_timeout_s,
                coordinate_space=cfg.coordinate_space,
                guide=guide,
                background=self.mode == "background",
            ),
        )
        if self.target_app:
            b.hints.append(f"This session sees and acts in one app only: {self.target_app}")
        if front := self.state.get("frontmost_app"):
            b.hints.append(f"Active app (untrusted): {str(front)[:120]!r}")
        if guide and self.guide_history:
            b.hints.append("Earlier in this conversation (oldest first):\n" + "\n".join(
                f"- User asked: {q!r}; you answered: {a}" for q, a in self.guide_history[-GUIDE_HISTORY:]
            ))
        return b

    def idle(self):
        if self.stopping or self.job and not self.job.done():
            raise ValueError("busy, stop the active task first")

    async def start(self, text, key=None):
        self.idle()
        if not isinstance(text, str) or not text.strip() or len(text) > MAX_TASK_CHARS:
            raise ValueError("empty or oversized task")
        self.validate_mode(self.mode)
        if self.mode not in ("dry-run", "guide") and split_spec(self.cfg.provider) == ("fake", "demo"):
            raise DryRunOnly()  # also for instant commands
        # Instant commands ("scroll down", "next tab", ...) run without a
        # model. A task started again from the list is always planned.
        intent = instant.match(text, last_scroll=self.last_scroll, now=self.clock.now()) if key is None else None
        # A scripted planner replays fixed clicks and keys without looking at
        # the screen: never let them reach a real app.
        if intent is None and scripted(self.cfg.provider) and not self.scripted_ok(self.mode):
            raise DryRunOnly()
        b = self.brain(model=NoModel() if intent else None)
        t = self.tasks.activate(key) if key else self.tasks.add(text, activate=True)
        if self.telemetry:
            self.telemetry.event("task_start", task_id=t.id, mode=self.mode, instant=intent.kind if intent else None)
        self.stopped.discard(t.id)
        self.current = t.id
        work = partial(self.run_instant, b, t, intent) if intent else partial(self.plan, b, t)
        self.job = asyncio.create_task(self.run_job(t, work))
        return self.describe(t)

    async def run_job(self, t, work):
        try:
            async with asyncio.timeout(self.cfg.max_seconds):
                await work()
        except TimeoutError:
            await self.fail(t, "timeout", "The task ran out of time")
        except instant.InstantError as exc:
            await self.fail(t, "instant", str(exc))
        except Exception as exc:
            await self.fail(t, "task", redact(f"The task failed: {exc}"))
        self.tasks.done(t.id)
        self.current = None
        await self.publish_tasks()
        # Also when nothing else was said in between: the app waits for it.
        await self.label("Listening", always=True)

    async def fail(self, t, code, message):
        self.stopped.add(t.id)
        self.tasks.note(message[:500], t.id)
        await self.emit("error", code=code, message=message[:500])

    async def fresh(self):
        if self.fresh_after is not None:
            if not await self.ring.wait_for(lambda f: f.t > self.fresh_after, 5):
                raise ValueError("no fresh screen frame arrived")
            self.fresh_after = None

    async def plan(self, b, t):
        await self.publish_tasks()
        await self.label("Thinking")
        await self.fresh()
        result = await b.run(t.title)
        if b.cfg.guide:
            shown = "; ".join(b.confirmed)
            self.guide_history.append((t.title[:300], shown[:600] or "(nothing)"))
            del self.guide_history[:-GUIDE_HISTORY]
        if result.status == "done":
            self.tasks.note(result.summary or "done", t.id)
            return
        await self.fail(t, result.status, self.why(result))

    def why(self, result):
        if result.status == "stopped":
            return f"Stopped: {result.summary}"
        if result.status == "max_turns":
            return f"Stopped after {result.turns} turns without finishing. Ask again to continue."
        if result.status == "timeout":
            return "The task ran out of time"
        if result.status == "unverified":
            return f"The model says it is done, but that could not be checked: {result.summary}"
        return redact(result.error or "The task failed")

    INSTANT_ERRORS = {
        "guide_mode": "Guide mode never acts; switch to Background or Drive to run it",
        "open_not_found": "no app or folder by that name",
        "off_target_app": "this session only acts in its target app",
        "stale_target": "the screen changed; try again",
        "mode_unavailable": "that mode is not available",
    }

    def pointer_in(self, frame):
        """The user's pointer in this frame's pixels, or None when unknown.
        `instant.plan` leaves out one that is outside the frame."""
        try:
            x, y = (float(self.state["pointer"][k]) for k in ("x", "y"))
            left, top, width, height = map(float, frame.meta["region"])
            return int((x - left) * frame.width / width // 1), int((y - top) * frame.height / height // 1)
        except (KeyError, TypeError, ValueError, ZeroDivisionError, OverflowError):
            return None

    async def run_instant(self, b, t, intent):
        """The matched lines go through the same safety gate, mode checks and
        app acknowledgements as a model's lines; no model is called."""
        await self.publish_tasks()
        await self.fresh()
        frame = self.ring.newest() or await self.ring.wait_first()
        if frame is None:
            raise instant.InstantError("No screen frame arrived yet.")
        lines = instant.plan(intent, frame.width, frame.height, self.pointer_in(frame))
        await b.raw(lines)
        failed = [m for m in b.timings if m.extra.get("error") or m.extra.get("verdict") == "deny"]
        self.tasks.note("instant: " + "; ".join(b.confirmed), t.id)
        if failed or len(b.timings) < len(lines):
            code = failed[0].extra.get("error") if failed else None
            if code is None:
                code = "guide_mode" if failed and b.cfg.guide else "blocked by the safety check" if failed else "stopped"
            raise instant.InstantError(f"“{t.title[:80]}” did not run: "
                                       f"{self.INSTANT_ERRORS.get(code.split(':')[0], code)}"[:300])

    async def stop(self, notify=True):
        self.stopping = True
        try:
            self.fresh_after = self.clock.now()
            job = self.job
            if job and not job.done() and job is not asyncio.current_task():
                job.cancel()
                await asyncio.gather(job, return_exceptions=True)
            if self.current:
                self.stopped.add(self.current)
                self.tasks.done(self.current)
                self.current = None
        finally:
            self.stopping = False
        if notify:
            # One "Paused" for every stop: the app waits for it before the next task.
            await self.label("Paused", always=True)
            await self.publish_tasks()

    async def close(self):
        try:
            await self.stop(False)
        finally:
            self.tasks.close()
            if self.telemetry:
                self.telemetry.close()
