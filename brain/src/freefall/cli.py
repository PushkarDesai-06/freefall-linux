"""`freefall-brain`: the server the app starts, and a check of the model accounts."""
from __future__ import annotations

import argparse
import asyncio
import json
import os
import sys
from typing import Any

from . import __version__
from .config import DEFAULT_BASE_URLS, Config, ConfigError, load_config, split_spec
from .redact import redact


def cmd_serve(args, cfg: Config) -> int:
    from .server import serve

    def ready(port: int) -> None:
        # The app reads this line to learn the port, then connects with the token.
        print(json.dumps({"ready": True, "port": port, "provider": cfg.provider}), flush=True)

    token = os.environ.pop("FREEFALL_BRAIN_TOKEN", None)
    if not token and not args.no_token:
        print("set FREEFALL_BRAIN_TOKEN, or pass --no-token for a test server", file=sys.stderr)
        return 2
    try:
        asyncio.run(serve(cfg, args.port, token=token, exit_with_app=args.exit_with_app, ready=ready))
    except KeyboardInterrupt:
        return 0
    except OSError as exc:
        print(f"cannot listen on 127.0.0.1:{args.port}: {exc.strerror or exc}", file=sys.stderr)
        return 1
    return 0


def account(vendor: str, cfg: Config) -> dict[str, Any]:
    """Is this subscription usable: the CLI's path and how it is signed in."""
    from .providers import claude_code, codex

    if vendor == "codex":
        path, good, hints = codex.find_codex(cfg), "chatgpt", (codex.INSTALL_HINT, codex.SIGN_IN_HINT)
        status = codex.login_status(path) if path else "missing"
    else:
        path, good, hints = claude_code.find_claude(cfg), "claude-plan", (claude_code.INSTALL_HINT, claude_code.SIGN_IN_HINT)
        status = claude_code.login_status(path) if path else "missing"
    ok = status == good
    return {"name": vendor, "ok": ok, "path": path, "status": status,
            "hint": "" if ok else hints[0] if path is None else hints[1]}


async def try_model(spec: str, cfg: Config) -> dict[str, Any]:
    """One real turn on a drawn picture: does the model see it and answer in commands?"""
    from io import BytesIO

    from PIL import Image, ImageDraw

    from .brain.prompt import build_context, system_prompt
    from .commands import Command, parse_all
    from .providers import close_all, get_provider
    from .providers.base import Message
    from .types import Frame

    image = Image.new("RGB", (1280, 800), "#e8e8ee")
    draw = ImageDraw.Draw(image)
    draw.rectangle((420, 300, 860, 520), fill="white", outline="#888888")
    draw.text((450, 330), "Save changes to notes.txt?", fill="black", font_size=24)
    save = (460, 450, 600, 495)
    draw.rectangle(save, fill="#3b82f6")
    draw.text((505, 460), "Save", fill="white", font_size=22)
    draw.rectangle((680, 450, 820, 495), fill="#dddddd", outline="#888888")
    draw.text((710, 460), "Discard", fill="black", font_size=22)
    data = BytesIO()
    image.save(data, "JPEG", quality=75)
    frame = Frame(data.getvalue(), 1280, 800, 0.0)
    context = build_context(task="Click the Save button, nothing else", frame=frame, turn=1, max_turns=1,
                            held="none", confirmed=[], feedback=[])
    provider = get_provider(spec, cfg)
    try:
        text = "".join([chunk async for chunk in provider.stream(
            [Message("system", system_prompt()), Message("user", context)], images=[frame])])
    except Exception as exc:
        return {"ok": False, "provider": provider.name, "error": redact(str(exc))[:300]}
    finally:
        await close_all()
    commands = [c for c in parse_all(text, width=1280, height=800) if isinstance(c, Command)]
    hit = any(c.verb == "click" and save[0] <= c.args["x"] <= save[2] and save[1] <= c.args["y"] <= save[3]
              for c in commands)
    t = provider.timing
    first = round((t.first_token_at - t.request_start) * 1000) if t.first_token_at else None
    return {"ok": hit, "provider": provider.name, "lines": [c.raw for c in commands][:6], "first_token_ms": first,
            "total_ms": round((t.done_at - t.request_start) * 1000) if t.done_at else None,
            **({} if hit else {"error": "the reply did not click the Save button"})}


def cmd_doctor(args, cfg: Config) -> int:
    report: dict[str, Any] = {"version": __version__, "provider": cfg.provider, "decider": cfg.decider,
                              "accounts": [account("codex", cfg), account("claude-code", cfg)]}
    if args.try_model:
        report["trial"] = asyncio.run(try_model(args.try_model, cfg))
    vendor = {"chatgpt": "codex"}.get(split_spec(cfg.provider)[0], split_spec(cfg.provider)[0])
    ready = [a["ok"] for a in report["accounts"] if a["name"] == vendor] or [True]
    ok = ready[0] and report.get("trial", {"ok": True})["ok"]
    if args.json:
        print(json.dumps(report, indent=2))
        return 0 if ok else 1
    for a in report["accounts"]:
        print(f"{'ok  ' if a['ok'] else 'no  '}{a['name']:<12} {a['status']:<12} {a['path'] or ''}")
        if a["hint"]:
            print(f"    {a['hint']}")
    if trial := report.get("trial"):
        detail = trial.get("error") or f"{'; '.join(trial['lines'])} ({trial['total_ms']} ms)"
        print(f"{'ok  ' if trial['ok'] else 'no  '}{trial['provider']}: {detail}")
    return 0 if ok else 1


async def codex_models(cfg: Config) -> dict[str, Any]:
    from .providers import close_all, get_provider

    try:
        return await get_provider("codex:", cfg).models()
    finally:
        await close_all()


def cmd_models(args, cfg: Config) -> int:
    """The Codex models this account can use, for the app's model menu."""
    from .providers import ProviderError

    try:
        print(json.dumps(asyncio.run(codex_models(cfg))))
    except ProviderError as exc:
        print(redact(str(exc))[:300], file=sys.stderr)
        return 1
    return 0


def cmd_recipient(args, cfg: Config) -> int:
    """Where pictures go with this provider, for the app to ask the user."""
    vendor = split_spec(cfg.provider)[0]
    vendor = {"claude": "anthropic", "google": "gemini", "openai-responses": "openai"}.get(vendor, vendor)
    url = cfg.base_url(vendor)
    print(json.dumps({"url": url, "usual": url == DEFAULT_BASE_URLS.get(vendor)}))
    return 0


def main(argv: list[str] | None = None) -> int:
    common = argparse.ArgumentParser(add_help=False)
    common.add_argument("--config", help="config file (default ~/.config/freefall/config.toml)")
    common.add_argument("--provider", help="planner model, e.g. codex:, claude-code:sonnet, openai:<model>")
    common.add_argument("--decider", help="risk and done checks: local, or e.g. openai:<model>")
    p = argparse.ArgumentParser(prog="freefall-brain", description=__doc__)
    p.add_argument("--version", action="version", version=__version__)
    sub = p.add_subparsers(dest="cmd", required=True)
    s = sub.add_parser("serve", parents=[common], help="run the brain (the app does this for you)")
    s.add_argument("--port", type=int, default=0, help="0 picks a free port and prints it")
    s.add_argument("--exit-with-app", action="store_true", help="stop when stdin closes")
    s.add_argument("--no-token", action="store_true", help="accept any local connection (tests only)")
    d = sub.add_parser("doctor", parents=[common], help="check the Codex and Claude Code sign-ins")
    d.add_argument("--json", action="store_true")
    d.add_argument("--try", dest="try_model", metavar="SPEC", help="also run one real turn on a drawn picture")
    sub.add_parser("recipient", parents=[common], help="print where --provider sends pictures")
    sub.add_parser("models", parents=[common], help="list the Codex models of this account")
    args = p.parse_args(argv)
    try:
        cfg = load_config(args.config, {"provider": args.provider, "decider": args.decider})
        run = {"serve": cmd_serve, "doctor": cmd_doctor, "recipient": cmd_recipient, "models": cmd_models}[args.cmd]
        return run(args, cfg)
    except (ConfigError, ValueError) as exc:
        print(str(exc), file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
