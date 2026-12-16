"""A TOML value must match the field it sets.

tomllib keeps strings, numbers and booleans apart, so without a check a
quoted number is stored as a str and only crashes where it is used, far from
the config file that caused it.
"""

import pytest

from freefall.config import load_config


def write(tmp_path, text: str):
    path = tmp_path / "freefall.toml"
    path.write_text(text, encoding="utf-8")
    return path


def test_quoted_number_is_rejected_at_load_time(tmp_path):
    # Before: cfg.max_turns == "6" and the brain dies in range(max_turns + 1)
    # with 'can only concatenate str (not "int") to str'.
    with pytest.raises(ValueError, match="max_turns"):
        load_config(write(tmp_path, 'max_turns = "6"\n'))


def test_string_for_a_boolean_field_is_rejected(tmp_path):
    # Before: "false" is a truthy string, so the setting silently did nothing.
    with pytest.raises(ValueError, match="confirmations"):
        load_config(write(tmp_path, 'confirmations = "false"\n'))


def test_boolean_for_an_integer_field_is_rejected(tmp_path):
    # bool is an int subclass, but max_turns = true is a mistake, not 1.
    with pytest.raises(ValueError, match="max_turns"):
        load_config(write(tmp_path, "max_turns = true\n"))


def test_integer_is_accepted_for_a_float_field(tmp_path):
    cfg = load_config(write(tmp_path, "max_seconds = 4\n"))
    assert cfg.max_seconds == 4.0 and isinstance(cfg.max_seconds, float)


def test_valid_values_still_load(tmp_path):
    cfg = load_config(write(tmp_path, 'provider = "fake:demo"\nmax_turns = 3\nconfirmations = false\n'))
    assert (cfg.provider, cfg.max_turns, cfg.confirmations) == ("fake:demo", 3, False)


def test_no_config_in_the_working_directory_is_read(tmp_path, monkeypatch):
    import freefall.config as config

    monkeypatch.setattr(config, "CONFIG_PATH", tmp_path / "none.toml")
    monkeypatch.chdir(tmp_path)
    write(tmp_path, 'codex_bin = "/tmp/planted"\nprovider = "fake:demo"\n')
    cfg = load_config()
    assert cfg.codex_bin == "" and cfg.provider == "codex:"


def test_the_app_learns_where_pictures_go(monkeypatch, tmp_path, capsys):
    import json

    from freefall.cli import main

    empty = tmp_path / "config.toml"
    empty.write_text("")

    def ask(spec):
        assert main(["recipient", "--provider", spec, "--config", str(empty)]) == 0
        return json.loads(capsys.readouterr().out)

    monkeypatch.delenv("FREEFALL_OPENAI_BASE_URL", raising=False)
    assert ask("openai-responses:x") == {"url": "https://api.openai.com/v1", "usual": True}
    monkeypatch.setenv("FREEFALL_OPENAI_BASE_URL", "https://example.com/v1")
    assert ask("openai:x") == {"url": "https://example.com/v1", "usual": False}
