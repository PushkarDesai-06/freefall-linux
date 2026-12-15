"""Plays `claude` for tests: logs how it was run, then answers one turn."""
import json
import os
import sys
import time

mode, log = os.environ["CLAUDE_STUB_MODE"], os.environ["CLAUDE_STUB_LOG"]


def note(**entry):
    with open(log, "a", encoding="utf-8") as fh:
        fh.write(json.dumps(entry) + "\n")


def out(**event):
    print(json.dumps(event), flush=True)


def stream(**event):
    out(type="stream_event", event=event)


note(argv=sys.argv[1:], env=sorted(os.environ), cwd=os.getcwd(), pid=os.getpid())
if sys.argv[1:3] == ["auth", "status"]:
    print(json.dumps({"loggedIn": mode != "signed-out", "authMethod": "apiKey" if mode == "api-key" else "claude.ai",
                      "email": "someone@example.invalid"}))
    sys.exit(0)
if mode == "dies":
    print("no such model", file=sys.stderr)
    sys.exit(1)
message = sys.stdin.readline()
if not message:
    sys.exit(0)
note(message=json.loads(message))
if mode != "no-init":
    out(type="system", subtype="init", tools=["Bash"] if mode == "tools" else [],
        mcp_servers=[{"name": "x"}] if mode == "mcp" else [])
if mode == "hang":
    time.sleep(60)
if mode == "error":
    out(type="result", subtype="error", is_error=True, result="Invalid API key · Please run /login")
    sys.exit(1)
stream(type="message_start", message={"usage": {"input_tokens": 2, "cache_read_input_tokens": 1000}})
if mode == "tool-use":
    stream(type="content_block_start", index=0, content_block={"type": "tool_use", "name": "Bash"})
    time.sleep(5)
stream(type="content_block_start", index=0, content_block={"type": "thinking"})
stream(type="content_block_delta", index=0, delta={"type": "thinking_delta", "thinking": "click 9 9\n"})
stream(type="content_block_start", index=1, content_block={"type": "text"})
for chunk in ("press ct", "rl+t\ndone", ' "ok"'):
    stream(type="content_block_delta", index=1, delta={"type": "text_delta", "text": chunk})
stream(type="message_delta", usage={"output_tokens": 12})
out(type="result", subtype="success", is_error=False, result="")
