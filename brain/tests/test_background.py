"""Background mode never plans global shortcuts, and `done` after
`open "App"` is checked against the frontmost app."""
import asyncio

from freefall.brain import prompt
from freefall.brain.loop import global_shortcut, same_app
from freefall.commands import parse_line
from freefall.decide.fake import FakeDecider

from test_brain import make


def test_prompt_launches_apps_with_open_not_desktop_shortcuts():
    assert 'open "App Name"' in prompt.SYSTEM_PROMPT and "anything with super" in prompt.SYSTEM_PROMPT


def test_background_context_names_the_mode():
    brain, provider, *_ = make(['done "ok"\n'], background=True)
    brain.cfg.dry_run = False
    asyncio.run(brain.run("open Google Chrome"))
    ctx = provider.calls[0]["messages"][1].content
    assert "Mode: background" in ctx and 'open "App Name"' in ctx


def test_global_shortcuts_are_recognised():
    assert global_shortcut(parse_line("press super+space", width=100, height=100))
    assert global_shortcut(parse_line("press alt+tab", width=100, height=100))
    assert not global_shortcut(parse_line("press ctrl+l", width=100, height=100))
    assert not global_shortcut(parse_line("press space", width=100, height=100))


def test_background_refuses_desktop_shortcuts_and_skips_the_rest_of_the_turn():
    scripts = ['press super+space\ntype "Google Chrome"\npress return\ndone "Opened Google Chrome."\n',
               'open "Google Chrome"\ndone "Opened Google Chrome."\n']
    brain, provider, backend, _ = make(scripts, background=True, app_response_timeout_s=0.05, early_done_threshold=None)
    brain.cfg.dry_run = False
    brain.frontmost_app = lambda: "Google Chrome"
    result = asyncio.run(brain.run("Can you open up Google Chrome?"))
    # Nothing from the shortcut turn reached the app, and its done was not taken.
    assert backend.acted == ['open "Google Chrome"']
    assert result.status == "done" and result.turns == 2
    ctx2 = provider.calls[1]["messages"][1].content
    assert "refused: in Background mode" in ctx2 and 'open "App Name"' in ctx2
    assert "(skipped: an earlier line was refused)" in ctx2


def test_desktop_shortcuts_still_runs_outside_background_mode():
    brain, provider, backend, _ = make(['press super+space\ndone "ok"\n'])
    asyncio.run(brain.run("t"))
    assert "super+space" in backend.acted[0]


def test_same_app_matching():
    assert same_app("Google Chrome", "Google Chrome")
    assert same_app("Chrome", "google-chrome")
    assert same_app("Downloads", "org.kde.dolphin")  # a folder opens in the file manager
    assert not same_app("Google Chrome", "firefox")


def test_done_after_open_is_refused_while_another_app_is_in_front():
    scripts = ['open "Google Chrome"\ndone "Opened Google Chrome."\n',
               'open "Google Chrome"\ndone "Opened Google Chrome."\n']
    decider = FakeDecider({"risk": 0, "step_done": 0.95})  # the pixel judge alone would pass it
    brain, provider, backend, _ = make(scripts, decider=decider, max_turns=2, app_response_timeout_s=0.05,
                                       early_done_threshold=None)
    brain.cfg.dry_run = False
    brain.frontmost_app = lambda: "firefox"
    result = asyncio.run(brain.run("open Google Chrome"))
    assert result.status == "unverified" and result.verified_p == 0.0
    ctx2 = provider.calls[1]["messages"][1].content
    assert '"Google Chrome" is not in front (the frontmost app is "firefox")' in ctx2


def test_done_after_open_passes_when_the_app_is_in_front():
    brain, provider, backend, _ = make(['open "Chrome"\ndone "Opened Chrome."\n'], app_response_timeout_s=0.05)
    brain.cfg.dry_run = False
    brain.frontmost_app = lambda: "Google Chrome"
    result = asyncio.run(brain.run("open Chrome"))
    assert result.status == "done" and result.turns == 1


def test_done_check_is_skipped_when_the_front_app_is_unknown_or_dry_run():
    for dry, front in ((False, None), (True, "firefox")):
        brain, provider, backend, _ = make(['open "Google Chrome"\ndone "ok"\n'], app_response_timeout_s=0.05)
        brain.cfg.dry_run = dry
        brain.frontmost_app = lambda front=front: front
        result = asyncio.run(brain.run("open Google Chrome"))
        assert result.status == "done"


def test_session_brain_knows_background_mode_and_the_reported_front_app():
    from freefall.config import Config
    from freefall.server.session import Session

    s = Session(Config(provider="fake:demo", decider="fake"))
    try:
        s.mode = "background"
        b = s.brain()
        assert b.cfg.background and b.frontmost_app() is None
        s.state["frontmost_app"] = "Google Chrome"
        assert b.frontmost_app() == "Google Chrome"
        s.mode = "drive"
        assert not s.brain().cfg.background
    finally:
        s.tasks.close()


def test_each_turn_hears_the_workspaces_as_they_are_now():
    scripts = ["movetoworkspace empty\n", 'done "ok"\n']
    brain, provider, backend, _ = make(scripts, background=True, app_response_timeout_s=0.05, early_done_threshold=None)
    brain.cfg.dry_run = False
    spaces = ["1 (shown): Notes, Mail"]
    brain.desktop_hints = lambda: [f"Workspaces (untrusted app names): {spaces[0]}"]

    async def run():
        task = asyncio.create_task(brain.run("tidy up"))
        while not backend.acted:
            await asyncio.sleep(0.01)
        spaces[0] = "1 (shown): Mail; 2: Notes"
        return await task

    asyncio.run(run())
    assert backend.acted == ["movetoworkspace empty"]
    assert "Workspaces (untrusted app names): 1 (shown): Notes, Mail" in provider.calls[0]["messages"][1].content
    assert "Workspaces (untrusted app names): 1 (shown): Mail; 2: Notes" in provider.calls[1]["messages"][1].content


def test_the_prompt_says_never_to_close_or_move_the_users_things():
    assert "movetoworkspace empty" in prompt.SYSTEM_PROMPT
    assert "Keep the current tiling and workspace" in prompt.SYSTEM_PROMPT
    assert "Never close windows, tabs or apps" in prompt.SYSTEM_PROMPT
