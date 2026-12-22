"""Per-run bridge from the streaming planner to the app, which acknowledges every command."""
from __future__ import annotations

import uuid
from io import BytesIO

from PIL import Image

from ..brain.loop import Brain
from ..clock import ActionTiming
from ..commands import COORD_VERBS, ELEMENT_REF_VERBS, GUIDE_VERBS, MUTATING, Command, describe_command, format_command, parse_line
from ..safety.gate import SafetyGate
from ..safety.killswitch import KillSwitch
from ..sink import ExecResult, Held

COMMAND_TIMEOUT_S = 30
CONFIRM_TIMEOUT_S = 60
# Errors the model can plan around: it gets the reason and a fresh frame.
# Anything else (input failed, the user took over, no answer) ends the run.
RECOVERABLE = {
    "stale_target": "the screen changed since the screenshot",
    "no_element_here": "nothing at that point can be pressed in Background mode; aim at a button, link or field, "
                       "or use the keyboard",
    "no_elements_in_app": "this app does not share its buttons, so clicks cannot work in Background mode; use the "
                          "keyboard, or tell the user to switch to Drive mode",
    "element_disabled": "that element is disabled",
    "needs_drive": "that needs Drive mode; use the keyboard or an element instead (and movetoworkspace, not "
                   "workspace N: it leaves the user's screen alone)",
    "open_not_found": "no app or folder by that name",
    "off_target_app": "this session may only act in its target app",
    "off_target_window": "that point is outside the target app's windows",
    "off_target_element": "that element is outside the target app",
    "blocked_shortcut": "that shortcut belongs to the desktop; use open \"App Name\", workspace N, movetoworkspace "
                        "or the app's own shortcuts",
    "own_window": "that point was on Freefall's own panel, look again after it tries to move aside",
    "not_editable": "that element does not take text; click the field first",
    "off_target_display": "that workspace is on another screen, or none is free; pick another number",
    "no_window": "there is no window to move; open the app first",
    "grouped_window": "that window is grouped with other windows that would move with it; work where it is",
}
MAX_RECOVERIES = 4


def target(cmd, frame):
    if cmd.verb in ELEMENT_REF_VERBS:
        el = cmd.args["element"]
        return dict(x=el["x"] + el["w"] // 2, y=el["y"] + el["h"] // 2, display=frame.meta.get("display", 0))
    if cmd.verb not in COORD_VERBS:
        return None
    a = cmd.args
    return dict(x=a.get("x", a.get("x1")), y=a.get("y", a.get("y1")), display=frame.meta.get("display", 0))


def stale(cmd, frame, latest, now):
    if cmd.verb in ELEMENT_REF_VERBS:
        return False  # the app re-reads the element itself before acting
    point = target(cmd, frame)
    if not point or latest is frame or now - frame.t <= 1.5:
        return False
    if (frame.width, frame.height, frame.meta.get("display")) != (
        latest.width, latest.height, latest.meta.get("display"),
    ):
        return True
    if frame.jpeg == latest.jpeg:
        return False
    x, y = point["x"], point["y"]
    u, v = cmd.args.get("x2", x), cmd.args.get("y2", y)
    box = (min(x, u) - 8, min(y, v) - 8, max(x, u) + 9, max(y, v) + 9)

    def pixels(f):
        with Image.open(BytesIO(f.jpeg)) as im:
            return im.crop(box).tobytes()

    return pixels(frame) != pixels(latest)


class WireGate(SafetyGate):
    def __init__(self, session, decider):
        self.s = session
        cfg = session.cfg
        live = session.mode != "dry-run"
        super().__init__(
            decider,
            live=live,
            confirm=self.ask,
            threshold=cfg.risk_threshold,
            timeout_s=cfg.risk_timeout_s,
            # risk_check = "off" only applies to dry runs. In background and
            # drive mode, sends, deletes, purchases, payments and credentials
            # are always risk-checked; they ask first unless the user turned
            # confirmations off in the app.
            mode=cfg.risk_check if not live else "mutating",
            confirmations=session.confirmations,
        )
        self.held = session.held

    async def ask(self, cmd, verdict):
        s = self.s
        key = uuid.uuid4().hex
        about = {}
        if cmd.verb in ELEMENT_REF_VERBS and cmd.args.get("table") is not None:
            about["element"] = dict(table=cmd.args["table"], n=cmd.args["el"])
        if cmd.final:
            about["purpose"] = cmd.final
        await s.label("Waiting for you")
        approved = await s.request(
            key,
            "confirm.request",
            CONFIRM_TIMEOUT_S,
            confirm_id=key,
            cmd_id=s.cmd_id,
            summary=describe_command(cmd) + (f" (held: {', '.join(sorted(self.held))})" if self.held else ""),
            countdown_s=CONFIRM_TIMEOUT_S,
            **about,
        )
        await s.label("Working")
        return approved is True

    async def finalize(self, cmd, v):
        v = self.ordered_verdict(cmd, v)
        s = self.s
        await s.emit(
            "computer.safety.finished",
            cmd_id=s.cmd_id,
            outcome="block" if v.action == "deny" else v.action,
            risk=v.risk,
            reason=v.reason,
        )
        return await super().finalize(cmd, v)


class DryRunOnly(ValueError):
    """A scripted (fake:) planner asked to act outside dry-run."""

    MESSAGE = ("The Demo model is scripted and runs in dry-run only. "
               "Switch to Dry-run, or pick a real model for Background or Drive.")

    def __init__(self, message: str = MESSAGE):
        super().__init__(message)


SCRIPTED_VENDORS = {"fake"}


def scripted(spec: str | None) -> bool:
    """True for providers that replay a fixed script instead of looking at the screen."""
    return (spec or "").partition(":")[0].strip().lower() in SCRIPTED_VENDORS


class WireSink:
    def __init__(self, session, scripted=False):
        self.s = session
        # A scripted planner's lines never leave dry-run (see Session.scripted_ok).
        self.scripted = scripted
        self.held = Held()
        self.killswitch = KillSwitch()

    async def execute(self, cmd, frame):
        s = self.s
        if self.scripted and not s.scripted_ok(s.mode):
            return ExecResult(cmd, error="dry_run_only")
        if s.mode == "guide" and cmd.verb not in GUIDE_VERBS:
            return ExecResult(cmd, error="guide_mode")  # the loop refuses these first
        s.validate_mode(s.mode)
        if cmd.verb in ("task", "note"):
            await s.publish_tasks()
        if stale(cmd, frame, s.ring.newest() or frame, s.clock.now()):
            return ExecResult(cmd, error="stale_target")
        item = dict(cmd_id=s.cmd_id, line=format_command(cmd), seq=frame.seq, frame_seq=frame.seq, mode=s.mode)
        if point := target(cmd, frame):
            item["target"] = point
        if cmd.verb in ELEMENT_REF_VERBS:
            if cmd.args.get("table") is None:
                return ExecResult(cmd, error="no element table")
            # The app resolves #N in this table and re-reads the element.
            item["element"] = dict(table=cmd.args["table"], n=cmd.args["el"])
        await s.label("Working")
        reply = await s.request(s.cmd_id, "computer.commands", COMMAND_TIMEOUT_S, cmds=[item])
        if not reply or reply.get("ok") is not True:
            return ExecResult(cmd, error=(reply or {}).get("error") or "no acknowledgement")
        if cmd.verb == "scroll":  # "again" / "a little more" repeat it (instant.py)
            s.last_scroll = (s.clock.now(), cmd.args["dx"], cmd.args["dy"])
        return ExecResult(cmd, posted_t=s.clock.now())


class SessionBrain(Brain):
    def __init__(self, **kwargs):
        super().__init__(**kwargs)
        self.recoveries = 0

    def frontmost_app(self):
        """The app's last report; None in Private mode when another app is in front."""
        name = self.executor.s.state.get("frontmost_app")
        return name if isinstance(name, str) else None

    def desktop_hints(self):
        """Workspaces as the app last reported them (app names come from the apps)."""
        spaces = self.executor.s.state.get("workspaces")
        if not isinstance(spaces, str) or not spaces:
            return []
        return [f"Workspaces (untrusted app names): {spaces[:400]}"]

    async def _dispatch(self, cmd, timing, frame, assessment=None):
        if self.refuses(cmd):
            # Refused before it gets a command id: nothing reaches the app.
            return await Brain._dispatch(self, cmd, timing, frame, assessment)
        s = self.executor.s
        if self.interrupted.is_set() or self.killswitch.stopped:
            if assessment:
                assessment.cancel()
            return
        self.executor.held.keys = list(s.state.get("held", []))
        s.serial += 1
        s.cmd_id = f"c_{s.serial:012d}"
        await s.emit("computer.safety.started", cmd_id=s.cmd_id)
        await super()._dispatch(cmd, timing, frame, assessment)
        timing.extra["cmd_id"] = s.cmd_id
        await self.report(timing)
        error = timing.extra.get("error")
        denied = timing.extra.get("verdict") == "deny"
        if not error and not denied:
            if cmd.verb in MUTATING:
                self.recoveries = 0
            return
        self._done_summary = None
        self.interrupt("command rejected")
        code = (error or "").split(":")[0].strip()
        if denied or code not in RECOVERABLE:
            if timing.extra.get("declined") or code == "not_confirmed":
                why = f"you did not allow this: {cmd.final}" if cmd.final else "you did not allow the next step"
            else:
                why = "the safety check blocked a step" if denied else f"a step failed: {error}"
            self.killswitch.trigger(why)
            return
        self.recoveries += 1
        if self.recoveries > MAX_RECOVERIES:
            self.killswitch.trigger(f"gave up after {MAX_RECOVERIES} failed steps: {RECOVERABLE[code]}")
            return
        self.feedback[-1:] = [f"{cmd.as_written} did not run: {RECOVERABLE[code]}. The rest of that turn was skipped."]
        if not await s.ring.wait_for(lambda f: f.seq > frame.seq, 5):
            self.killswitch.trigger("no fresh screen frame")

    async def report(self, timing):
        c = timing.clocks()
        await self.executor.s.emit(
            "clock.report",
            cmd_id=timing.extra["cmd_id"],
            obs=c["observation"],
            net=c["transport"],
            inf=c["inference"],
            line=c["line"],
            disp=c["dispatch"],
            app=c["app_response"],
            fb=c["feedback"],
        )

    async def raw(self, lines):
        """Run ready-made lines (instant commands) through the same gate and app."""
        frame = self.ring.newest()
        if not frame or not lines:
            raise ValueError("need a frame and at least one command")
        table = self.elements.for_frame(frame.width, frame.height) if self.elements else None
        commands = [parse_line(line, width=frame.width, height=frame.height, elements=table) for line in lines]
        if any(not isinstance(c, Command) or "\n" in line or "\r" in line for c, line in zip(commands, lines)):
            raise ValueError("invalid command batch")
        self.task = "Direct commands"
        for i, cmd in enumerate(commands, 1):
            t = self.clock.now()
            await self._dispatch(cmd, ActionTiming(1, i, cmd.raw, frame.t, t, t, t, t), frame)
            result = self.timings[-1].extra
            if self.interrupted.is_set() or result.get("error") or result["verdict"] == "deny":
                break
        return self.confirmed
