from freefall.commands import Command, LineParser, Rejected, parse_all, parse_line


def cmd(line, **kw):
    p = parse_line(line, **kw)
    assert isinstance(p, Command), p
    return p


def test_numeric_bounds():
    for prefix in ("wait ", "click 0 0 x", "task activate ", "scroll 0 0 0 "):
        assert isinstance(parse_line(prefix + "9" * 5000), Rejected)
    assert cmd("move 2.5 3.5").args == {"x": 2, "y": 4}


def test_cut_off_quoted_text_is_rejected():
    for line in ('type "rm -rf ~/Doc', 'say "half', "type 'x", 'type "', 'done "all good', 'task add "x'):
        p = parse_line(line)
        assert isinstance(p, Rejected) and "unterminated" in p.reason, line
    assert cmd(r'type "say \"hi\""').args == {"text": 'say "hi"'}
    assert cmd("say 'it's fine'").args == {"text": "it's fine"}
    assert cmd("say don't stop").args == {"text": "don't stop"}


def test_basic_verbs():
    assert cmd("move 10 20").args == {"x": 10, "y": 20}
    assert cmd("click 5 6").args == {"x": 5, "y": 6, "button": "left", "count": 1}
    assert cmd("click 5 6 right x2").args == {"x": 5, "y": 6, "button": "right", "count": 2}
    assert cmd("double 1 2").verb == "double"
    assert cmd("drag 1 2 3 4").args == {"x1": 1, "y1": 2, "x2": 3, "y2": 4}
    assert cmd("scroll 100 200 0 300").args == {"x": 100, "y": 200, "dx": 0, "dy": 300}
    assert cmd('type "hello world"').args == {"text": "hello world"}
    assert cmd("press ctrl+shift+t").args == {"keys": ["ctrl", "shift", "t"]}
    assert cmd("press Enter").args == {"keys": ["return"]}
    assert cmd("hold shift").args == {"key": "shift", "modifier": True}
    assert cmd("release shift").args["key"] == "shift"
    assert cmd("wait 250").args == {"ms": 250}
    assert cmd("inspect 1 2 30 40").args == {"x": 1, "y": 2, "w": 30, "h": 40}
    assert cmd('say "on it"').args == {"text": "on it"}
    assert cmd('done "searched"').args == {"text": "searched"}
    assert cmd('note "remember"').args == {"text": "remember"}
    assert cmd('task add "buy milk"').args == {"op": "add", "text": "buy milk"}
    assert cmd("task activate 3").args == {"op": "activate", "id": 3}
    assert cmd("task done 3").args == {"op": "done", "id": 3}


def test_lenient_forms():
    assert cmd("- click 10, 20").args["x"] == 10
    assert cmd("1. click(10, 20)").args["y"] == 20
    assert cmd("`press ctrl+l`").args["keys"] == ["ctrl", "l"]
    assert cmd("click 10.6 20.2").args == {"x": 11, "y": 20, "button": "left", "count": 1}
    assert cmd("type “smart quotes”").args["text"] == "smart quotes"
    assert cmd('type "line\\nbreak \\"q\\""').args["text"] == 'line\nbreak "q"'
    assert cmd("press ctrl + l").args["keys"] == ["ctrl", "l"]
    assert cmd("hotkey ctrl+t").verb == "press"
    assert cmd("doubleclick 3 4").verb == "double"


def test_prose_is_ignored():
    assert parse_line("I will open the browser now.") is None
    assert parse_line("Move the mouse to the search box") is None
    assert parse_line("Type the query into the box") is None
    assert parse_line("") is None
    assert parse_line("# comment") is None


def test_rejections():
    assert isinstance(parse_line("click 10"), Rejected)
    assert isinstance(parse_line("press ctrl+notakey"), Rejected)
    assert isinstance(parse_line("wait 999999"), Rejected)
    assert isinstance(parse_line("click 2000 10", width=1280, height=800), Rejected)
    assert isinstance(parse_line("click 1 2 sideways"), Rejected)
    assert isinstance(parse_line("task activate abc"), Rejected)
    assert isinstance(parse_line('type ""'), Rejected)


def test_incremental_parser_emits_only_complete_lines():
    p = LineParser(width=1280, height=800)
    assert p.feed("click 1") == []
    assert p.feed("0 20\npre") and p.buffer == "pre"
    out = p.feed('ss return\ntype "a')
    assert [c.verb for c in out] == ["press"]
    out = p.feed('b"\n')
    assert out[0].args["text"] == "ab"
    assert p.flush() == []


def test_code_fences_and_flush():
    text = "```\nclick 1 2\npress return\n```\ndone \"ok\""
    out = parse_all(text)
    assert [c.verb for c in out] == ["click", "press", "done"]
    assert [c.index for c in out] == [0, 1, 2]


def test_every_command_has_one_strict_spelling():
    from freefall.commands import format_command

    table = type("T", (), {"table": "t1", "get": lambda self, n: {"role": "button", "title": "Go", "x": 1, "y": 1, "w": 2, "h": 2}})()
    for loose, strict in {
        "click(10, 20)": "click 10 20 left",
        "rightclick 10 20": "click 10 20 right",
        "DoubleClick 3,4": "double 3 4",
        "click 1.6 2 x2": "click 2 2 left x2",
        "say hello there": 'say "hello there"',
        "type 'a\"b'": 'type "a\\"b"',
        "key Cmd+Shift+Enter": "press super+shift+return",
        "hold mouse": "hold mouse left",
        "release mouse right": "release mouse right",
        "release ALL": "release all",
        "hold Control": "hold ctrl",
        "ink circle 5 6 7": "circle 5 6 7",
        "point 5 6: 'Here'": 'point 5 6 "Here"',
        "click #3": "press #3",
        'type #3: "x"': 'type #3 "x"',
        "sleep 250": "wait 250",
        'task add "b"': 'task add "b"',
        "task done 4": "task done 4",
        "clear": "clear",
        "open 'Text Editor'": 'open "Text Editor"',
        "workspace 3": "workspace 3",
        "Workspace EMPTY": "workspace empty",
        "move_to_workspace 2": "movetoworkspace 2",
        "movetoworkspacesilent empty": "movetoworkspace empty",
    }.items():
        assert format_command(parse_line(loose, width=100, height=100, elements=table)) == strict, loose


def test_only_modifiers_can_be_held():
    assert isinstance(parse_line("hold delete"), Rejected)
    assert isinstance(parse_line("release delete"), Command)


def test_workspace_lines_take_a_number_or_empty():
    for bad in ["workspace", "workspace 0", "workspace 101", "workspace -1", "workspace special:music",
                "movetoworkspace next", "movetoworkspace 2 3", "workspace ²", "workspace ٣",
                "workspace " + "9" * 5000]:
        assert isinstance(parse_line(bad), Rejected), bad
    assert parse_line("Workspace switching is slow here.") is None
