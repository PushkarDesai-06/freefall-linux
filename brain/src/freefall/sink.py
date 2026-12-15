"""Where the planner's commands go, and what comes back for each one."""
from __future__ import annotations

from dataclasses import dataclass, field
from typing import Protocol

from .commands import Command
from .safety.killswitch import KillSwitch
from .types import Frame


@dataclass
class Held:
    """Keys and buttons the app reports as held down."""

    keys: list[str] = field(default_factory=list)

    def describe(self) -> str:
        return ", ".join(self.keys) or "none"


@dataclass
class ExecResult:
    command: Command
    posted_t: float | None = None  # session time the app acknowledged the command
    error: str | None = None


class CommandSink(Protocol):
    held: Held
    killswitch: KillSwitch

    async def execute(self, cmd: Command, frame: Frame) -> ExecResult: ...
