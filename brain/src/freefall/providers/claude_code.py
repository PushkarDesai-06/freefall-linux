"""Claude plan provider: plans through the user's own signed-in Claude Code.

`claude-code:` runs `claude -p` once per planner turn, so a Claude
subscription can drive Freefall without an API key.

- Freefall finds `claude` the way it finds Codex (see `_cli`) and never reads
  its credentials. Sign-in state comes from `claude auth status`.
- Claude Code runs with nothing but the model: no built-in tools, no MCP
  servers, no hooks, plugins, skills, project files or settings, no saved
  session, and an empty working folder. The first event it prints lists what
  is switched on; any tool or MCP server there stops the step (fail closed).
- The reply is plain text, so every line goes through the same parser, safety
  gate and mode as any other model's.
- Screenshots go in over stdin and never touch the disk.

Starting the CLI takes about a second, so the next turn's process starts
while this one is answering and waits on its stdin.
"""
from __future__ import annotations

import asyncio
import json
from collections import deque
from pathlib import Path
from typing import Any, AsyncIterator, Callable, Sequence

from . import _cli
from .base import Frame, Message, ProviderError, StreamTiming, ToolSpec

DEFAULT_MODEL = "sonnet"
SIGN_IN_HINT = "Run `claude` in a terminal and sign in with your Claude account."
INSTALL_HINT = ("Freefall could not find a trusted Claude Code CLI. Install it yourself (see claude.com/claude-code), "
                "sign in once, or set claude_bin / FREEFALL_CLAUDE_BIN to its absolute path.")
_ENV_KEEP = {"CLAUDE_CONFIG_DIR"}
# Background traffic and updates have no place in a process that answers one turn.
_ENV_SET = {"CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1", "DISABLE_AUTOUPDATER": "1"}
LOCKDOWN = ("--tools", "", "--strict-mcp-config", "--setting-sources", "", "--disable-slash-commands",
            "--safe-mode", "--no-session-persistence", "--permission-prompts", "none")
MAX_LINE = 32 * 1024 * 1024
WARM_SECONDS = 90.0


def find_claude(config: Any = None, env: dict[str, str] | None = None, home: Path | None = None) -> str | None:
    return _cli.find_cli("claude", getattr(config, "claude_bin", "") or "", env, home)


def login_status(claude: str, run: Callable[..., Any] = _cli.run_cli) -> str:
    """"claude-plan", "api-key", "signed-out" or "unknown". Account details are never returned."""
    r = run([claude, "auth", "status"], _ENV_KEEP)
    if r is None:
        return "unknown"
    try:
        data = json.loads(r.stdout)
    except (TypeError, ValueError):
        return "unknown"
    if not isinstance(data, dict) or data.get("loggedIn") is not True:
        return "signed-out"
    return "claude-plan" if data.get("authMethod") == "claude.ai" else "api-key"


def launch_argv(claude: str, model: str, effort: str, system: str) -> list[str]:
    argv = [claude, "-p", "--input-format", "stream-json", "--output-format", "stream-json",
            "--include-partial-messages", "--verbose", *LOCKDOWN, "--model", model]
    if effort:
        argv += ["--effort", effort]
    return [*argv, "--system-prompt", system]


def build_input(messages: Sequence[Message], images: Sequence[Frame]) -> tuple[str, dict]:
    system = "\n\n".join(m.content for m in messages if m.role == "system" and m.content)
    convo = [m for m in messages if m.role != "system" and m.content]
    text = convo[0].content if len(convo) == 1 else "\n\n".join(f"[{m.role}]\n{m.content}" for m in convo)
    content: list[dict] = [
        {"type": "image", "source": {"type": "base64", "media_type": f.mime, "data": f.b64()}} for f in images
    ]
    content.append({"type": "text", "text": text or "Look at the screen and choose the next commands."})
    return system, {"type": "user", "message": {"role": "user", "content": content}}


class ClaudeProcess:
    """One `claude -p` process: one message in, one streamed reply out."""

    def __init__(self, argv: list[str], cwd: str | None, env: dict[str, str] | None = None):
        self.argv, self.cwd = argv, cwd
        self.env = env if env is not None else {**_cli.child_env(argv[0], _ENV_KEEP), **_ENV_SET}
        self.proc: asyncio.subprocess.Process | None = None
        self._err: deque[str] = deque(maxlen=20)
        self._err_task: asyncio.Task | None = None

    async def start(self) -> "ClaudeProcess":
        try:
            self.proc = await asyncio.create_subprocess_exec(
                *self.argv, cwd=self.cwd, env=self.env, stdin=asyncio.subprocess.PIPE,
                stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE, limit=MAX_LINE,
            )
        except OSError as exc:
            raise ProviderError(f"could not start Claude Code ({exc.strerror or exc})") from exc
        _cli.LIVE_PIDS.add(self.proc.pid)
        self._err_task = asyncio.create_task(self._drain_stderr())
        return self

    async def _drain_stderr(self) -> None:
        while line := await self.proc.stderr.readline():
            self._err.append(line.decode("utf-8", "replace").rstrip())

    @property
    def alive(self) -> bool:
        return self.proc is not None and self.proc.returncode is None

    def stderr_tail(self) -> str:
        return " | ".join(list(self._err)[-3:])[-400:]

    async def send(self, message: dict) -> None:
        try:
            self.proc.stdin.write((json.dumps(message, separators=(",", ":")) + "\n").encode())
            await self.proc.stdin.drain()
            self.proc.stdin.close()
        except (BrokenPipeError, ConnectionResetError) as exc:
            raise ProviderError(f"Claude Code closed its input {self.stderr_tail()}".strip()) from exc

    async def recv(self) -> dict | None:
        while line := await self.proc.stdout.readline():
            try:
                event = json.loads(line)
            except ValueError:
                continue
            if isinstance(event, dict):
                return event
        return None

    async def close(self) -> None:
        p = self.proc
        if p is None:
            return
        if p.returncode is None:
            try:
                p.kill()
                await p.wait()
            except ProcessLookupError:
                pass
        _cli.LIVE_PIDS.discard(p.pid)
        if self._err_task:
            self._err_task.cancel()


class WarmPool:
    """At most one idle process, for the command line the next turn will use."""

    def __init__(self) -> None:
        self.key: tuple | None = None
        self.task: asyncio.Task | None = None
        self.expiry: asyncio.TimerHandle | None = None
        self.closers: set[asyncio.Task] = set()

    async def take(self, argv: list[str], cwd: str | None) -> ClaudeProcess:
        task, key = self.task, self.key
        self._forget()
        if task is not None:
            if key == (tuple(argv), cwd) and task.get_loop() is asyncio.get_running_loop():
                try:
                    process = await task
                    if process.alive:
                        return process
                    await process.close()
                except ProviderError:
                    pass
            else:
                self._discard(task)
        return await ClaudeProcess(argv, cwd).start()

    def warm(self, argv: list[str], cwd: str | None) -> None:
        if self.task is not None:
            return
        self.key = (tuple(argv), cwd)
        self.task = asyncio.create_task(ClaudeProcess(argv, cwd).start())
        self.task.add_done_callback(lambda t: t.cancelled() or t.exception())
        self.expiry = asyncio.get_running_loop().call_later(WARM_SECONDS, self.drop)

    def _forget(self) -> None:
        if self.expiry:
            self.expiry.cancel()
        self.key = self.task = self.expiry = None

    def drop(self) -> None:
        task = self.task
        self._forget()
        if task is not None:
            self._discard(task)

    def _discard(self, task: asyncio.Task) -> None:
        async def close() -> None:
            try:
                await (await task).close()
            except ProviderError:
                pass

        closer = asyncio.ensure_future(close())
        self.closers.add(closer)
        closer.add_done_callback(self.closers.discard)

    async def close(self) -> None:
        self.drop()
        await asyncio.gather(*self.closers, return_exceptions=True)


_POOL = WarmPool()


async def close_all() -> None:
    await _POOL.close()


def check_lockdown(init: dict) -> None:
    """Refuse a Claude Code that still has tools or MCP servers."""
    on = [str(t) for t in init.get("tools") or []] + [str((s or {}).get("name")) if isinstance(s, dict) else str(s)
                                                     for s in init.get("mcp_servers") or []]
    if on or not isinstance(init.get("tools"), list) or not isinstance(init.get("mcp_servers"), list):
        raise ProviderError("this Claude Code did not switch off its tools "
                            f"({', '.join(on[:5]) or 'it does not say'}), so Freefall will not use it")


class ClaudeCodeProvider:
    """Plans with the user's Claude plan through their own Claude Code."""

    supports_images = True
    supports_audio_in = False
    coordinate_space = "pixels"

    def __init__(self, model: str = "", *, claude_bin: str | None = None, workdir: str | None = None,
                 effort: str = "low", turn_timeout_s: float = 90.0, prewarm: bool = True):
        self.model = DEFAULT_MODEL if model in ("", "default") else model
        self.name = f"claude-code:{self.model}"
        self.claude_bin = claude_bin
        self.workdir = workdir
        self.effort = effort
        self.turn_timeout_s = turn_timeout_s
        self.prewarm = prewarm
        self.timing = StreamTiming()

    async def stream(
        self,
        messages: list[Message],
        *,
        images: Sequence[Frame] = (),
        tools: Sequence[ToolSpec] = (),
        max_tokens: int = 800,
    ) -> AsyncIterator[str]:
        self.timing = StreamTiming()
        if not self.claude_bin:
            raise ProviderError(INSTALL_HINT)
        if self.workdir:
            Path(self.workdir).mkdir(mode=0o700, parents=True, exist_ok=True)
        system, message = build_input(messages, images)
        argv = launch_argv(self.claude_bin, self.model, self.effort, system)
        process = await _POOL.take(argv, self.workdir)
        loop = asyncio.get_running_loop()
        deadline = loop.time() + self.turn_timeout_s
        checked = False
        try:
            await process.send(message)
            if self.prewarm:
                _POOL.warm(argv, self.workdir)
            while True:
                # A deadline per read, not asyncio.timeout(): that would span
                # the yields below and could cancel the brain's own task.
                event = await asyncio.wait_for(process.recv(), max(0.01, deadline - loop.time()))
                if event is None:
                    raise ProviderError(f"Claude Code stopped before it answered. {process.stderr_tail()}".strip())
                kind = event.get("type")
                if kind == "system" and event.get("subtype") == "init":
                    check_lockdown(event)
                    checked = True
                elif kind == "stream_event":
                    if not checked:
                        raise ProviderError("Claude Code did not say which tools are on, so Freefall will not use it")
                    if text := self._text(event.get("event") or {}):
                        yield text
                elif kind == "result":
                    if event.get("is_error"):
                        raise ProviderError(self._why(event))
                    yield "\n"
                    return
        except TimeoutError as exc:
            raise ProviderError(f"Claude Code took longer than {self.turn_timeout_s:.0f} s") from exc
        finally:
            self.timing.mark_done()
            await process.close()

    def _text(self, event: dict) -> str:
        match event.get("type"):
            case "message_start":
                self.timing.mark_headers()
                self._usage((event.get("message") or {}).get("usage"))
            case "message_delta":
                self._usage(event.get("usage"))
            case "content_block_start":
                block = (event.get("content_block") or {}).get("type")
                if block not in ("text", "thinking", "redacted_thinking"):
                    raise ProviderError(f"Claude Code started a {block} step, which Freefall does not allow")
            case "content_block_delta":
                delta = event.get("delta") or {}
                if delta.get("type") == "text_delta" and (text := str(delta.get("text") or "")):
                    self.timing.mark_token()
                    return text
        return ""

    def _usage(self, usage: Any) -> None:
        if not isinstance(usage, dict):
            return
        parts = [usage.get(k) for k in ("input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens")]
        if any(isinstance(p, int) for p in parts):
            self.timing.input_tokens = sum(p for p in parts if isinstance(p, int))
        if isinstance(usage.get("output_tokens"), int):
            self.timing.output_tokens = usage["output_tokens"]

    @staticmethod
    def _why(event: dict) -> str:
        text = str(event.get("result") or event.get("error") or event.get("subtype") or "unknown error")[:300]
        low = text.lower()
        if "login" in low or "authenticat" in low or "api key" in low or "oauth" in low:
            return f"Claude Code is not signed in. {SIGN_IN_HINT}"
        return f"Claude Code error: {text}"


def create(model: str, config: Any) -> ClaudeCodeProvider:
    return ClaudeCodeProvider(
        model,
        claude_bin=find_claude(config),
        workdir=str(Path(config.data_dir).expanduser() / "claude-workdir"),
        effort=config.claude_effort,
    )
