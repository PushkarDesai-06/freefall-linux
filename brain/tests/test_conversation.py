"""Follow-ups: what came before reaches the model and the safety check."""
import asyncio

import pytest

from freefall.config import Config
from freefall.conversation import MAX_EXCHANGES, Exchange, meaning, parse, prompt
from freefall.providers.fake import FakeProvider

from support import ack, client, next_command, send, until


def said(user, answer="Done.", ok=True, did="", **more):
    return dict(user=user, did=did, answer=answer, ok=ok, **more)


def past(*pairs):
    return [Exchange(user, "", answer, True) for user, answer in pairs]


@pytest.mark.parametrize("raw", ["x", {}, ["x"], [{"user": 1}], [{"user": "a", "did": None}], [{"user": "a", "noted": ["b"]}]])
def test_nonsense_is_refused(raw):
    with pytest.raises(ValueError):
        parse(raw)


def test_only_so_much_is_kept():
    kept = parse([said(f"{i} " + "x" * 5000) for i in range(30)])
    assert len(kept) == MAX_EXCHANGES and kept[-1].user.startswith("29 ") and len(kept[0].user) < 1000


def test_the_model_reads_what_was_asked_done_and_answered():
    text = prompt(parse([said("add Ada", "Added\nAda.", did='click "Add"'), said("and Bob", "Stopped", ok=False)]))
    assert '- User: "add Ada"' in text and r'You did: "click \"Add\""' in text and r'You answered: "Added\nAda."' in text
    assert 'It did not finish: "Stopped"' in text


def test_the_model_reads_its_notes_of_a_stopped_request():
    stopped = said("book the hotel from the mail", "Stopped", ok=False, noted="hotel: Lindenhof | from 3 to 5 May")
    assert 'You noted: "hotel: Lindenhof | from 3 to 5 May"' in prompt(parse([stopped]))
    assert "You noted" not in prompt(parse([said("add Ada")]))
    assert parse([said("x", noted="a" * 5000 + "newest")])[0].noted.endswith("newest")


def test_notes_never_reach_the_safety_check():
    assert "Lindenhof" not in meaning("continue", parse([said("book the hotel", noted="Lindenhof")]))


def test_a_yes_means_what_it_answers():
    asked = past(("send Bob the report", "Shall I attach the old one too?"))
    assert "send Bob" in meaning("yes", asked) and "attach" in meaning("yes", asked)
    assert "send Bob" in meaning("now do the same for Ann", past(("send Bob the report", "Sent.")))
    chain = past(("delete the first mail", "Deleted."), ("and the next one", "Deleted."))
    assert "delete" in meaning("again", chain)
    for new in ("open calculator", "now scroll down", "what time now"):
        assert meaning(new, chain) == new
    assert "delete" in meaning("now Ann", chain) and "delete" in meaning("open it", chain)
    assert meaning("open the calculator and add two numbers", asked) == "open the calculator and add two numbers"


def test_a_follow_up_reaches_the_planner_and_a_new_chat_does_not(monkeypatch):
    planner = FakeProvider(script=['done "ok"', 'done "ok"'])
    monkeypatch.setattr("freefall.server.session.get_provider", lambda *_: planner)

    async def run():
        async with client() as (ws, s):
            await send(ws, "input.text.append", text="and Bob", conversation=[said("add Ada", "Added Ada.", noted="Bob: bob@example.com")])
            await ack(ws, await next_command(ws))
            await until(ws, "task.updated", state="done")
            await until(ws, "computer.label.updated", label="Listening")
            assert "add Ada" in planner.calls[0]["messages"][1].content
            assert "bob@example.com" in planner.calls[0]["messages"][1].content
            await send(ws, "input.text.append", text="add Cleo please now")
            await ack(ws, await next_command(ws))
            await until(ws, "task.updated", state="done", title="add Cleo please now")
            assert "Conversation so far" not in planner.calls[-1]["messages"][1].content

    asyncio.run(run())


def test_a_yes_to_sending_is_checked_as_sending(monkeypatch):
    planner = FakeProvider(script=["click 4 6\n", 'done "ok"'])
    monkeypatch.setattr("freefall.server.session.get_provider", lambda *_: planner)

    async def run():
        async with client("background", Config(provider="ollama:x", decider="local")) as (ws, s):
            await send(ws, "input.text.append", text="yes", conversation=[said("send Bob the report", "Shall I?")])
            await until(ws, "confirm.request")

    asyncio.run(run())
