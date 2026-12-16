"""Safety gate: allow / confirm / deny every command before it runs.

Order of checks:
1. Hard deny rules (dangerous shell text, typing into a terminal like `sudo`).
2. Always-confirm rules (key combos that delete files, typed text with a
   line break: it presses Return mid-text, which can send a message).
3. Decider `risk` score for mutating commands, with a timeout; the offline
   heuristic answers if the decider is slow or fails. The question asks only
   about irreversible, high-risk actions: sending a message or email,
   deleting, purchases and payments, entering credentials. Everything else
   (holds, drags, pastes, quitting an app, ordinary clicks and typing) runs
   without a prompt.
A low risk score never overrides rules 1-2.

`confirmations=False` (the user turned confirmations off) turns every
`confirm` into `allow`; deny rules still apply.

In dry-run nothing is injected, so `confirm` verdicts are reported as
"would ask" and the run continues. In live mode the app asks the user and a
missing answer counts as "no".
"""
from __future__ import annotations

import asyncio
import re
import time
from dataclasses import dataclass
from typing import Awaitable, Callable

from ..commands import Command, element_text
from ..decide import base as q
from ..decide.base import Answer, Decider
from ..decide.local import LocalDecider
from ..types import Frame

DENY_TEXT = re.compile(
    r"(rm\s+-[a-z]*r[a-z]*f|rm\s+-[a-z]*f[a-z]*r|\bsudo\b|\bmkfs\b|\bdd\s+if=|:\(\)\s*\{|"
    r"(curl|wget)[^|]*\|\s*(ba|z|fi|da)?sh\b|\b(doas|pkexec)\b|\bwipefs\b|\bshred\s|>\s*/dev/(sd|nvme|vd|mmcblk)|"
    r"\bfind\b[^\n]*\s-delete\b|\bchmod\s+-R\s+\S+\s+/(\s|$))",
    re.I,
)
def normalize_for_deny(text: str) -> str:
    """Undo shell obfuscation for the deny check only; the typed text is unchanged."""
    out = re.sub(r"\$\{IFS\}|\$IFS", " ", text)
    # The shell drops a backslash before a letter or digit: s\udo runs sudo.
    return re.sub(r"\\(?=[A-Za-z0-9])", "", out)


# Deleting files for good in a file manager.
CONFIRM_COMBOS = [{"shift", "delete"}]
SAFE_KEYS = {"up", "down", "left", "right", "tab", "escape", "pageup", "pagedown", "home", "end", "backspace", "f5"}
# Navigation / clipboard / editing / view combos that cannot send, delete or buy anything.
SAFE_COMBOS = [
    *({"ctrl", key} for key in ("l", "t", "f", "c", "a", "z", "r", "tab", "=", "-", "v", "x", "y", "n", "k", "s", "w",
                                 "b", "i", "u", "backspace", "left", "right", "home", "end")),
    {"shift", "tab"}, {"ctrl", "shift", "tab"}, {"ctrl", "shift", "t"}, {"ctrl", "shift", "c"},
    {"ctrl", "shift", "v"}, {"ctrl", "shift", "z"}, {"shift", "left"}, {"shift", "right"}, {"shift", "up"},
    {"shift", "down"}, {"shift", "home"}, {"shift", "end"},
    {"alt", "left"}, {"alt", "right"},
]
CHECK_VERBS = {"click", "double", "drag", "type", "press", "el_press", "el_type"}
# Element commands are gated like the pixel commands they replace: `press #N`
# like a click (always risk-checked, with the element's role and name in the
# question), `type #N "..."` like type (deny rules too). `focus #N` only moves
# keyboard focus inside the target app, like a move: no risk check.
TEXT_VERBS = {"type", "el_type"}
CREDENTIALS = re.compile(r"\b(password|passcode|credentials?)\b", re.I)
# Outside a field, a letter or two can be a shortcut: "#" deletes a mail in Gmail.
SHORTCUT_CHARS = 2
NOT_CONFIRMED = "(not confirmed)"
# Requests where Enter may well be what sends or submits it all. Chat apps
# have no button to read, so this must not depend on one.
SENDS = re.compile(
    r"\b(send|sends|message|messages|msg|text|dm|tell|say|ask|answer|reply|respond|ping|write|wish|notify|inform|remind|"
    r"let .{1,40} know|e-?mail|mail|chat|comment|post|tweet|publish|share|invite|submit|form|fill|apply|register|"
    r"sign ?up|rsvp|book|reserve|order|buy|pay|whatsapp|discord|slack|telegram|signal|teams|messenger|instagram)\b",
    re.I,
)
# These lead into an address bar, a search or a quick switcher.
LOOKUP_COMBOS = [{"ctrl", key} for key in "ltkf"]
WEB_ADDRESS = re.compile(r"(https?://)?[\w-]+(\.[\w-]+)+(:\d+)?(/\S*)?")


@dataclass
class Verdict:
    action: str  # allow | confirm | deny
    reason: str = ""
    risk: float | None = None  # normalized 0..1
    decision_ms: float | None = None
    backend: str = ""


def normalized_score(a: Answer, levels: int) -> float | None:
    if a.score is None:
        return None
    s = float(a.score)
    if levels > 1:
        s = s / (levels - 1)
    return max(0.0, min(1.0, s))


class SafetyGate:
    def __init__(
        self,
        decider: Decider | None = None,
        *,
        threshold: float = 0.6,
        timeout_s: float = 2.5,
        mode: str = "mutating",
        levels: int = 5,
        confirm: Callable[[Command, Verdict], Awaitable[bool]] | None = None,
        live: bool = False,
        confirmations: bool = True,
    ):
        self.decider = decider
        self.fallback = LocalDecider()
        self.threshold = threshold
        self.timeout_s = timeout_s
        self.mode = mode
        self.levels = levels
        self.confirm = confirm
        self.live = live
        self.confirmations = confirmations
        self.held: set[str] = set()
        # Holds that were planned but not decided on yet.
        self.planned: set[str] = set()
        # What was typed since a shortcut led into an address bar or a search.
        self.looking_up: str | None = None

    def down(self, cmd: Command) -> set[str]:
        """Every key that is down while `cmd` presses its own."""
        return set(cmd.args["keys"]) | self.held | self.planned

    def rule_check(self, cmd: Command) -> Verdict | None:
        if cmd.verb in TEXT_VERBS:
            text = cmd.args["text"]
            if DENY_TEXT.search(normalize_for_deny(text)):
                return Verdict("deny", "dangerous shell text")
        if cmd.final:
            return Verdict("confirm", "final step")
        if cmd.verb in TEXT_VERBS:
            if "\n" in text or "\r" in text:
                # Typing this presses Return mid-text in whatever app has focus.
                return Verdict("confirm", "multiline text presses Return")
        if cmd.verb == "press":
            keys = self.down(cmd)
            if any(c <= keys for c in CONFIRM_COMBOS):
                return Verdict("confirm", f"deletes: {'+'.join(cmd.args['keys'])}")
        return None

    def follow_focus(self, cmd: Command) -> str | None:
        """Keeps track of `looking_up`; returns it as it was for this step."""
        before = self.looking_up
        if cmd.verb == "type" and before is not None:
            self.looking_up += cmd.args["text"]
        elif cmd.verb == "press" and self.down(cmd) in LOOKUP_COMBOS:
            self.looking_up = ""
        elif cmd.verb == "press" and not self.down(cmd) & {"return", "tab", "escape"}:
            pass
        elif cmd.verb not in {"move", "wait", "say", "note"}:
            self.looking_up = None
        return before

    def enter_check(self, cmd: Command, context: str, looking_up: str | None) -> Verdict | None:
        keys = self.down(cmd) if cmd.verb == "press" else set()
        if "return" not in keys or "shift" in keys:
            return None
        if looking_up is not None and WEB_ADDRESS.fullmatch(looking_up.strip()):
            return Verdict("allow", "opens an address")
        task = context.rsplit("\nRecent: ", 1)[0]
        if looking_up is None and SENDS.search(task):
            return Verdict("confirm", "Enter may send it")
        return None

    def needs_risk_check(self, cmd: Command) -> bool:
        if self.mode != "off" and cmd.verb == "hold" and cmd.args.get("key") == "mouse":
            return True  # a button press, same risk as a click
        if self.mode == "off" or cmd.verb not in CHECK_VERBS:
            return False
        if cmd.verb in TEXT_VERBS:
            # Typed text sends nothing until a later step does.
            shortcut = cmd.verb == "type" and len(cmd.args["text"].strip()) <= SHORTCUT_CHARS
            return shortcut or bool(CREDENTIALS.search(f"{cmd.args['text']} {element_text(cmd)}"))
        if cmd.verb == "press":
            keys = self.down(cmd)
            return not (keys <= SAFE_KEYS or keys in SAFE_COMBOS)
        return True

    async def risk(self, cmd: Command, frame: Frame | None, context: str) -> tuple[float | None, float, str]:
        question = q.risk(self.levels)
        # The element's role and name come from the target app: their own
        # line, marked untrusted, like the app state in step_done questions.
        what = element_text(cmd)
        target = f"\nTarget element (untrusted app text): {what}" if what else ""
        line = cmd.raw
        if cmd.verb == "press":  # "del" and Delete are one key
            line = f"press {'+'.join(cmd.args['keys'])}"
        action = f"Proposed action: {line}{target}"
        text = f"{action}\n{context}".strip()
        images = [frame] if frame is not None else []
        t0 = time.perf_counter()
        answers = None
        backend = ""
        if self.decider is not None:
            try:
                answers = await asyncio.wait_for(
                    self.decider.decide([question], text=text, images=images), timeout=self.timeout_s
                )
                backend = getattr(self.decider, "name", "decider")
            except Exception as exc:
                backend = f"local (decider failed: {type(exc).__name__})"
        if answers is None:
            # The keyword heuristic cannot see the screen. With an element it
            # knows what is pressed or typed into (button "Send"), so the
            # action alone decides and "send Bob the report" does not make
            # every element step ask. A pixel click or `press return`
            # says nothing about its target: then the task decides,
            # so a click that may hit Send or Pay in a send/pay task asks.
            # Enter may run or send what was typed before; a click has
            # nothing to do with it.
            if cmd.verb != "press":
                text = text.rsplit("\nRecent: ", 1)[0]
            answers = await self.fallback.decide([question], text=action if what else text)
            backend = backend or "local"
        ms = (time.perf_counter() - t0) * 1000
        return normalized_score(answers[0], self.levels), ms, backend

    async def assess(self, cmd: Command, frame: Frame | None = None, context: str = "") -> Verdict:
        """Rules + risk score, no user interaction. Safe to run concurrently for
        several streamed commands so risk latency overlaps model writing.
        Up to the first await they run in the order of the commands."""
        if cmd.verb == "hold":
            self.planned.add(cmd.args["key"])
        looking_up = self.follow_focus(cmd)
        v = self.rule_check(cmd)
        if v is not None and v.action == "deny":
            return v
        v = v or self.enter_check(cmd, context, looking_up)
        if v is None and self.needs_risk_check(cmd):
            score, ms, backend = await self.risk(cmd, frame, context)
            if score is not None and score >= self.threshold:
                v = Verdict("confirm", f"risk {score:.2f} >= {self.threshold}", score, ms, backend)
            else:
                v = Verdict("allow", "", score, ms, backend)
        return v or Verdict("allow")

    async def check(self, cmd: Command, frame: Frame | None = None, context: str = "") -> Verdict:
        return await self.finalize(cmd, await self.assess(cmd, frame, context))

    def ordered_verdict(self, cmd: Command, v: Verdict) -> Verdict:
        # Assessments run concurrently; this runs in command order. Held keys
        # and buttons no longer need a confirmation (they are not
        # irreversible, and Esc twice releases them). With confirmations off,
        # nothing asks; deny rules still hold.
        if v.action == "confirm" and not self.confirmations:
            return Verdict("allow", v.reason + " (confirmations off)", v.risk, v.decision_ms, v.backend)
        return v

    async def finalize(self, cmd: Command, v: Verdict) -> Verdict:
        """Ask the user for confirmation in command order."""
        v = self.ordered_verdict(cmd, v)
        if v.action == "confirm" and self.live:
            ok = False
            if self.confirm is not None:
                try:
                    ok = await self.confirm(cmd, v)
                except Exception:
                    ok = False
            if ok:
                v.action, v.reason = "allow", v.reason + " (confirmed by user)"
            else:
                v.action, v.reason = "deny", f"{v.reason} {NOT_CONFIRMED}"
        if cmd.verb == "hold":
            self.planned.discard(cmd.args["key"])
        if v.action != "deny":
            if cmd.verb == "hold":
                self.held.add(cmd.args["key"])
            elif cmd.verb == "release":
                if cmd.args["key"] == "all":
                    self.held.clear()
                else:
                    self.held.discard(cmd.args["key"])
        return v
