"""Key names a planner may write, normalized to the names the app understands."""
from __future__ import annotations

MODIFIERS = frozenset({"ctrl", "alt", "shift", "super"})
NAMED_KEYS = frozenset({
    "return", "tab", "space", "backspace", "delete", "escape", "insert", "home", "end", "pageup", "pagedown",
    "left", "right", "up", "down", "menu", "print", *(f"f{n}" for n in range(1, 13)),
})
PUNCTUATION = frozenset("=-[]';\\,/.`")
CHARACTERS = frozenset("abcdefghijklmnopqrstuvwxyz0123456789") | PUNCTUATION
KEYS = MODIFIERS | NAMED_KEYS | CHARACTERS

ALIASES: dict[str, str] = {
    "control": "ctrl", "ctl": "ctrl", "rightctrl": "ctrl", "rightcontrol": "ctrl",
    "option": "alt", "opt": "alt", "rightalt": "alt", "altgr": "alt", "rightshift": "shift",
    "cmd": "super", "command": "super", "meta": "super", "win": "super", "windows": "super",
    "enter": "return", "ret": "return", "esc": "escape", "bksp": "backspace", "del": "delete",
    "forwarddelete": "delete", "ins": "insert", "pgup": "pageup", "pgdn": "pagedown", "page_up": "pageup",
    "page_down": "pagedown", "printscreen": "print",
    "arrowleft": "left", "arrowright": "right", "arrowup": "up", "arrowdown": "down", "spacebar": "space",
    "minus": "-", "equal": "=", "equals": "=", "plus": "=", "+": "=", "comma": ",", "period": ".", "slash": "/",
    "backslash": "\\", "semicolon": ";", "quote": "'", "backtick": "`", "grave": "`",
}


def normalize_key(name: str) -> str | None:
    """The canonical key name, or None if unknown."""
    key = name.strip().lower()
    key = ALIASES.get(key, key)
    return key if key in KEYS else None


def parse_combo(combo: str) -> list[str] | None:
    """"ctrl+shift+t" -> ["ctrl", "shift", "t"]; None if any key is unknown."""
    text = combo.replace(" ", "")
    if text == "+":
        return None
    parts = text.split("+")
    if text.endswith("++"):
        parts = parts[:-2] + ["+"]
    keys = [normalize_key(p) if p else None for p in parts]
    return keys if keys and None not in keys else None
