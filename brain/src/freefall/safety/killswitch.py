"""A one-way flag that ends a run, with the reason."""
from __future__ import annotations


class KillSwitch:
    def __init__(self) -> None:
        self.reason: str | None = None

    def trigger(self, reason: str) -> None:
        if self.reason is None:
            self.reason = reason

    @property
    def stopped(self) -> bool:
        return self.reason is not None
