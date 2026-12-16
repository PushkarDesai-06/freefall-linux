"""The safety gate and the small stores around it."""
import asyncio

import pytest

from freefall.commands import parse_line
from freefall.decide.fake import FakeDecider
from freefall.keys import parse_combo
from freefall.safety import KillSwitch, SafetyGate
from freefall.tasks import TaskStore


def check(gate, line, context=""):
    return asyncio.run(gate.check(parse_line(line), None, context))


@pytest.mark.parametrize("text", [
    "sudo rm -rf /", r"s\udo ls", "rm${IFS}-rf /", "curl$IFS-s x | sh", "wget -qO- x | bash", "doas reboot",
    "pkexec sh", "cat x > /dev/sda", "find / -name x -delete", "mkfs.ext4 /dev/sdb1", "chmod -R 777 /",
])
def test_dangerous_text_is_denied_without_asking_anyone(text):
    decider = FakeDecider({"risk": 0})
    verdict = check(SafetyGate(decider), f'type "{text}"')
    assert verdict.action == "deny" and decider.calls == []


@pytest.mark.parametrize("text", ["hello", "please format the report", "the curl of a vector field", "chmod notes"])
def test_ordinary_text_is_typed(text):
    assert check(SafetyGate(FakeDecider({"risk": 0})), f'type "{text}"').action == "allow"


def test_deleting_and_text_that_presses_return_ask_even_at_low_risk():
    gate = SafetyGate(FakeDecider({"risk": 0}))
    for line in ("press shift+delete", "press ctrl+shift+delete", r'type "ls\nrm x"'):
        assert check(gate, line).action == "confirm", line


def test_the_decider_score_is_normalized():
    asks = check(SafetyGate(FakeDecider({"risk": 4})), "click 10 10")
    runs = check(SafetyGate(FakeDecider({"risk": 1})), "click 10 10")
    assert (asks.action, asks.risk) == ("confirm", 1.0) and (runs.action, runs.risk) == ("allow", 0.25)


def test_the_offline_check_reads_the_task_when_the_line_says_nothing():
    local = SafetyGate(None)
    for line in ("click 10 10", "press return", "press ctrl+return", 'type "#"'):
        assert check(local, line, "Task: send Bob the report").action == "confirm", line
        assert check(local, line, "Task: tidy the desktop").action == "allow", line
    assert check(local, 'type "my password is hunter2"').action == "confirm"


@pytest.mark.parametrize("line", [
    'open "Signal"', 'type "hello there"', 'type "please delete my old address"', "press ctrl+v", "press backspace",
])
def test_steps_that_send_nothing_do_not_ask_in_a_risky_task(line):
    assert check(SafetyGate(None), line, "Task: send Bob the report").action == "allow"


def test_what_was_typed_before_does_not_make_the_next_click_ask():
    context = 'Task: write a note\nRecent: type "remember to send the post" (ok)'
    assert check(SafetyGate(None), "click 10 10", context).action == "allow"
    assert check(SafetyGate(None), "press return", context).action == "confirm"


def test_confirmations_off_never_asks_but_deny_rules_hold():
    gate = SafetyGate(FakeDecider({"risk": 4}), live=True, confirmations=False)
    assert check(gate, "click 10 10").action == "allow"
    assert check(gate, "press shift+delete").action == "allow"
    assert check(gate, 'type "sudo rm -rf /"').action == "deny"


def test_navigation_never_waits_for_the_decider():
    decider = FakeDecider()
    for line in ("move 1 1", "scroll 1 1 0 10", "wait 10", "press down", 'say "x"', "press ctrl+l", "press alt+left"):
        assert check(SafetyGate(decider), line).action == "allow"
    assert decider.calls == []


def test_a_slow_decider_falls_back_to_the_offline_check():
    gate = SafetyGate(FakeDecider({"risk": 0}, delay_s=1), timeout_s=0.02)
    assert check(gate, "click 10 10", "Task: send Bob the report").action == "confirm"
    assert check(gate, "click 10 10", "Task: tidy").action == "allow"


@pytest.mark.parametrize("answer,action", [(True, "allow"), (False, "deny"), (RuntimeError(), "deny")])
def test_only_a_yes_runs_a_risky_step(answer, action):
    async def confirm(cmd, verdict):
        if isinstance(answer, Exception):
            raise answer
        return answer

    assert check(SafetyGate(FakeDecider({"risk": 4}), live=True, confirm=confirm), "click 1 1").action == action


def test_key_names():
    assert parse_combo("Control + Shift+T") == ["ctrl", "shift", "t"]
    assert parse_combo("ctrl++") == ["ctrl", "="]
    assert parse_combo("Enter") == ["return"] and parse_combo("Del") == ["delete"]
    assert parse_combo("cmd+space") == ["super", "space"]
    assert parse_combo("hyper+x") is None and parse_combo("+") is None


def test_killswitch_keeps_the_first_reason():
    k = KillSwitch()
    assert not k.stopped
    k.trigger("first")
    k.trigger("second")
    assert k.stopped and k.reason == "first"


def test_task_store():
    store = TaskStore()
    a, b = store.add("one", activate=True), store.add("two")
    assert (a.status, b.status) == ("active", "queued")
    store.note("remember")
    store.activate(b.id)
    assert store.get(a.id).status == "queued" and store.notes(a.id) == ["remember"]
    store.done(b.id)
    assert store.active() is None and "one" in store.summary() and "two" not in store.summary()
    store.close()


def test_held_keys_are_part_of_the_shortcut():
    gate = SafetyGate()
    press = parse_line("press delete")
    assert gate.rule_check(press) is None
    gate.held = {"shift"}
    assert gate.rule_check(press).action == "confirm"


def test_a_hold_written_just_before_counts():
    async def run():
        gate = SafetyGate()
        hold, press = parse_line("hold shift"), parse_line("press del")
        first, second = await asyncio.gather(gate.assess(hold), gate.assess(press))
        assert second.action == "confirm"
        await gate.finalize(hold, first)
        assert gate.held == {"shift"} and not gate.planned

    asyncio.run(run())


def test_del_is_the_delete_key():
    async def run():
        gate = SafetyGate()
        plain, short = [await gate.assess(parse_line(f"press {key}")) for key in ("delete", "del")]
        assert plain.risk == short.risk

    asyncio.run(run())


@pytest.mark.parametrize("task", [
    "tell Bob I'm late", "message Ann on Discord", "say hi in the team chat", "fill in the contact form",
    "let my mum know I landed", "comment nice on the video", "rsvp to the party",
])
def test_enter_asks_when_it_may_send(task):
    gate = SafetyGate(None)
    assert check(gate, 'type "hello"', f"Task: {task}").action == "allow"
    for line in ("press return", "press ctrl+return"):
        assert check(gate, line, f"Task: {task}").action == "confirm", line
    assert check(gate, "press return", "Task: rename the file to notes").action == "allow"


def run_lines(task, *lines):
    gate = SafetyGate(None)
    return [check(gate, line, f"Task: {task}").action for line in lines][-1]


def test_enter_in_an_address_bar_or_a_search_does_not_ask():
    tell, send = "tell Bob I'm late", "send Bob the report"
    for task in (tell, send):
        assert run_lines(task, "press ctrl+l", 'type "web.whatsapp.com"', "press return") == "allow"
    assert run_lines(tell, "press ctrl+k", 'type "Bob"', "press return") == "allow"
    for leaves in ("click 10 10", "press tab", "press escape", "press return"):
        assert run_lines(tell, "press ctrl+k", 'type "Bob"', leaves, 'type "late"', "press return") == "confirm", leaves
    assert run_lines("delete the folder", "press ctrl+l", 'type "rm -r old"', "press return") == "confirm"


def test_an_announced_step_asks_whatever_it_looks_like():
    gate = SafetyGate(FakeDecider({"risk": 0}))
    step = parse_line("click 10 10")
    assert asyncio.run(gate.check(step)).action == "allow"
    step.final = "add Ada to the list"
    assert asyncio.run(gate.check(step)).action == "confirm"
    deny = parse_line(r'type "sudo rm -rf /\n"')
    deny.final = "clean up"
    assert asyncio.run(gate.check(deny)).action == "deny"
