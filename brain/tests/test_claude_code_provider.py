"""`claude-code:`: the user's own Claude Code. A stub plays the CLI; no model is called."""
import asyncio
import json
import os
import stat
import sys
from pathlib import Path
from types import SimpleNamespace

import pytest

from freefall.cli import account
from freefall.config import Config
from freefall.providers import claude_code, get_provider
from freefall.providers.base import Message, ProviderError
from freefall.types import Frame

STUB = Path(__file__).with_name("claude_stub.py")
MSGS = [Message("system", "SYSTEM PROMPT"), Message("user", "Task: open a new tab")]
FRAME = Frame(b"\xff\xd8jpeg", 64, 40, 0.0)


@pytest.fixture
def claude(tmp_path):
    exe = tmp_path / "bin" / "claude"
    exe.parent.mkdir()
    settings, log = tmp_path / "settings.json", tmp_path / "log.jsonl"
    exe.write_text(f"#!{sys.executable}\nimport json, os, runpy\n"
                   f"os.environ.update(json.load(open({str(settings)!r})))\n"
                   f"runpy.run_path({str(STUB)!r}, run_name='__main__')\n", encoding="utf-8")
    exe.chmod(exe.stat().st_mode | stat.S_IXUSR)

    def mode(value):
        settings.write_text(json.dumps({"CLAUDE_STUB_MODE": value, "CLAUDE_STUB_LOG": str(log)}), encoding="utf-8")

    def entries(key):
        rows = [json.loads(x) for x in log.read_text(encoding="utf-8").splitlines()] if log.exists() else []
        return [r for r in rows if key in r]

    mode("lines")
    cfg = Config(provider="claude-code:", claude_bin=str(exe), data_dir=str(tmp_path / "data"))
    return SimpleNamespace(exe=str(exe), mode=mode, entries=entries, cfg=cfg, home=tmp_path)


def collect(provider, turns=1):
    async def go():
        try:
            return ["".join([c async for c in provider.stream(MSGS, images=[FRAME])]) for _ in range(turns)]
        finally:
            await claude_code.close_all()

    return asyncio.run(go())


def test_one_turn_is_text_only_and_locked_down(claude, monkeypatch):
    monkeypatch.setenv("ANTHROPIC_API_KEY", "sk-ant-not-for-the-child")
    p = get_provider("claude-code:", claude.cfg)
    assert collect(p) == ['press ctrl+t\ndone "ok"\n']  # thinking never becomes a command
    assert (p.timing.input_tokens, p.timing.output_tokens) == (1002, 12)
    run = claude.entries("argv")[0]
    argv = run["argv"]
    assert argv[argv.index("--tools") + 1] == "" and argv[argv.index("--setting-sources") + 1] == ""
    assert {"--strict-mcp-config", "--safe-mode", "--disable-slash-commands", "--no-session-persistence"} <= set(argv)
    assert argv[argv.index("--model") + 1] == "sonnet" and argv[argv.index("--effort") + 1] == "low"
    assert argv[argv.index("--system-prompt") + 1] == "SYSTEM PROMPT"
    assert "ANTHROPIC_API_KEY" not in run["env"]
    assert run["cwd"] == str(claude.home / "data" / "claude-workdir") and not os.listdir(run["cwd"])
    content = claude.entries("message")[0]["message"]["message"]["content"]
    assert content[0]["source"]["data"] == FRAME.b64() and content[1]["text"] == "Task: open a new tab"


@pytest.mark.parametrize("mode,match", [
    ("tools", "did not switch off its tools"), ("mcp", "did not switch off its tools"),
    ("no-init", "did not say which tools"), ("tool-use", "does not allow"),
    ("error", "not signed in"), ("dies", "no such model|closed its input"),
])
def test_anything_unexpected_stops_the_step(claude, mode, match):
    claude.mode(mode)
    with pytest.raises(ProviderError, match=match):
        collect(get_provider("claude-code:", claude.cfg))


def test_a_hung_turn_times_out(claude):
    claude.mode("hang")
    p = get_provider("claude-code:", claude.cfg)
    p.turn_timeout_s = 0.5
    with pytest.raises(ProviderError, match="longer than"):
        collect(p)


def test_the_next_turn_uses_the_process_already_started(claude):
    assert collect(get_provider("claude-code:", claude.cfg), turns=3) == ['press ctrl+t\ndone "ok"\n'] * 3
    assert len(claude.entries("message")) == 3 and len(claude.entries("argv")) <= 4
    for run in claude.entries("argv"):
        with pytest.raises(ProcessLookupError):  # nothing is left running
            os.kill(run["pid"], 0)


def test_another_model_never_gets_the_waiting_process(claude):
    async def go():
        try:
            for spec in ("claude-code:sonnet", "claude-code:opus"):
                async for _ in get_provider(spec, claude.cfg).stream(MSGS):
                    pass
        finally:
            await claude_code.close_all()

    asyncio.run(go())
    models = [r["argv"][r["argv"].index("--model") + 1] for r in claude.entries("argv")]
    assert "opus" in models and len(claude.entries("message")) == 2


def test_stopping_mid_turn_kills_the_process(claude):
    claude.mode("hang")

    async def go():
        async def consume():
            async for _ in get_provider("claude-code:", claude.cfg).stream(MSGS):
                pass

        task = asyncio.create_task(consume())
        while not claude.entries("message"):
            await asyncio.sleep(0.02)
        task.cancel()
        await asyncio.gather(task, return_exceptions=True)
        await claude_code.close_all()

    asyncio.run(go())
    for run in claude.entries("argv"):
        with pytest.raises(ProcessLookupError):
            os.kill(run["pid"], 0)


def test_doctor_reports_sign_in_without_account_details(claude):
    for mode, status, ok in (("lines", "claude-plan", True), ("api-key", "api-key", False),
                             ("signed-out", "signed-out", False)):
        claude.mode(mode)
        row = account("claude-code", claude.cfg)
        assert (row["status"], row["ok"]) == (status, ok) and "example.invalid" not in json.dumps(row)
    assert account("claude-code", Config(claude_bin="/nonexistent/claude"))["status"] == "missing"
