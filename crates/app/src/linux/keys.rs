//! Key names to key codes, and characters to keys on the user's layout.

use std::collections::HashMap;

use xkbcommon::xkb;

/// Evdev key codes on a US keyboard. XKB key codes are 8 higher.
const CODES: [(&str, u32); 82] = [
    ("escape", 1),
    ("1", 2),
    ("2", 3),
    ("3", 4),
    ("4", 5),
    ("5", 6),
    ("6", 7),
    ("7", 8),
    ("8", 9),
    ("9", 10),
    ("0", 11),
    ("-", 12),
    ("=", 13),
    ("backspace", 14),
    ("tab", 15),
    ("q", 16),
    ("w", 17),
    ("e", 18),
    ("r", 19),
    ("t", 20),
    ("y", 21),
    ("u", 22),
    ("i", 23),
    ("o", 24),
    ("p", 25),
    ("[", 26),
    ("]", 27),
    ("return", 28),
    ("ctrl", 29),
    ("a", 30),
    ("s", 31),
    ("d", 32),
    ("f", 33),
    ("g", 34),
    ("h", 35),
    ("j", 36),
    ("k", 37),
    ("l", 38),
    (";", 39),
    ("'", 40),
    ("`", 41),
    ("shift", 42),
    ("\\", 43),
    ("z", 44),
    ("x", 45),
    ("c", 46),
    ("v", 47),
    ("b", 48),
    ("n", 49),
    ("m", 50),
    (",", 51),
    (".", 52),
    ("/", 53),
    ("alt", 56),
    ("space", 57),
    ("f1", 59),
    ("f2", 60),
    ("f3", 61),
    ("f4", 62),
    ("f5", 63),
    ("f6", 64),
    ("f7", 65),
    ("f8", 66),
    ("f9", 67),
    ("f10", 68),
    ("f11", 87),
    ("f12", 88),
    ("print", 99),
    ("home", 102),
    ("up", 103),
    ("pageup", 104),
    ("left", 105),
    ("right", 106),
    ("end", 107),
    ("down", 108),
    ("pagedown", 109),
    ("insert", 110),
    ("delete", 111),
    ("super", 125),
    ("menu", 127),
    ("ro", 89),
    ("102nd", 86),
];

const SHIFTED: &str = "~!@#$%^&*()_+{}|:\"<>?";
const UNSHIFTED: &str = r"`1234567890-=[]\;',./";

pub fn evdev(key: &str) -> Option<u32> {
    CODES
        .iter()
        .find(|(name, _)| *name == key)
        .map(|(_, code)| *code)
}

/// The US key for an ASCII character, and whether it needs Shift.
pub fn us_key(c: char) -> Option<(u32, bool)> {
    let named = match c {
        '\n' => "return",
        '\t' => "tab",
        ' ' => "space",
        _ => "",
    };
    if !named.is_empty() {
        return evdev(named).map(|code| (code, false));
    }
    if let Some(i) = SHIFTED.find(c) {
        return evdev(&UNSHIFTED[i..i + 1]).map(|code| (code, true));
    }
    let lower = c.to_ascii_lowercase();
    (c.is_ascii() && !c.is_ascii_control())
        .then(|| evdev(lower.encode_utf8(&mut [0; 4])))?
        .map(|code| (code, lower != c))
}

pub const SHIFT: u32 = 1;
pub const CTRL: u32 = 4;
pub const ALT: u32 = 8;
pub const SUPER: u32 = 64;
const ALTGR: u32 = 128;

pub fn modifier(key: &str) -> Option<u32> {
    match key {
        "shift" => Some(SHIFT),
        "ctrl" => Some(CTRL),
        "alt" => Some(ALT),
        "super" => Some(SUPER),
        _ => None,
    }
}

pub fn modifier_names(mask: u32) -> String {
    [
        (SHIFT, "SHIFT"),
        (CTRL, "CTRL"),
        (ALT, "ALT"),
        (SUPER, "SUPER"),
        (ALTGR, "MOD5"),
    ]
    .iter()
    .filter(|(bit, _)| mask & bit != 0)
    .map(|(_, name)| *name)
    .collect::<Vec<_>>()
    .join(" ")
}

/// Which key types which character on the layout in use.
#[derive(Default)]
pub struct Layout {
    chars: HashMap<char, (u32, u32)>,
}

impl Layout {
    pub fn us() -> Layout {
        let printable = (' '..='~').chain(['\n', '\t']);
        let chars = printable.filter_map(|c| {
            let (code, shift) = us_key(c)?;
            Some((c, (code + 8, if shift { SHIFT } else { 0 })))
        });
        Layout {
            chars: chars.collect(),
        }
    }

    pub fn from_keymap(text: &str, group: u32) -> Option<Layout> {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let keymap = xkb::Keymap::new_from_string(
            &context,
            text.to_string(),
            xkb::KEYMAP_FORMAT_TEXT_V1,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )?;
        let mut chars = HashMap::new();
        for mods in [0, SHIFT, ALTGR, SHIFT | ALTGR] {
            let mut state = xkb::State::new(&keymap);
            state.update_mask(mods, 0, 0, 0, 0, group);
            for code in keymap.min_keycode().raw()..=keymap.max_keycode().raw().min(255) {
                if let Some(c) =
                    char::from_u32(state.key_get_utf32(code.into())).filter(|c| !c.is_control())
                {
                    chars.entry(c).or_insert((code, mods));
                }
            }
        }
        chars.insert('\n', (evdev("return")? + 8, 0));
        chars.insert('\t', (evdev("tab")? + 8, 0));
        Some(Layout { chars })
    }

    /// XKB key code and modifier mask.
    pub fn char(&self, c: char) -> Option<(u32, u32)> {
        self.chars.get(&c).copied()
    }

    /// A shortcut as one stroke: its last plain key with everything else held.
    pub fn combo(&self, keys: &[String]) -> Option<(u32, u32)> {
        let (key, held) = match keys.iter().rposition(|k| modifier(k).is_none()) {
            Some(i) => (
                &keys[i],
                keys.iter()
                    .enumerate()
                    .filter(|(j, _)| *j != i)
                    .map(|(_, k)| k)
                    .collect::<Vec<_>>(),
            ),
            None => (keys.last()?, keys.iter().take(keys.len() - 1).collect()),
        };
        let mask = held
            .iter()
            .map(|k| modifier(k))
            .try_fold(0, |mask, m| m.map(|m| mask | m))?;
        let on_layout = key
            .chars()
            .next()
            .filter(|_| key.chars().count() == 1)
            .and_then(|c| self.char(c));
        match on_layout {
            Some((code, extra)) => Some((code, mask | extra)),
            None => evdev(key).map(|code| (code + 8, mask)),
        }
    }
}

/// Does a Hyprland bind (`SUPER`, `Page_Up`, `code:36`...) name this key?
pub fn same_key(bind: &str, bind_code: u32, key: &str) -> bool {
    if bind_code != 0 {
        return evdev(key).is_some_and(|code| code + 8 == bind_code);
    }
    let bind = bind.to_lowercase();
    let name = match bind.as_str() {
        "prior" | "page_up" => "pageup",
        "next" | "page_down" => "pagedown",
        "kp_enter" => "return",
        "minus" => "-",
        "equal" | "plus" => "=",
        "comma" => ",",
        "period" => ".",
        "slash" => "/",
        "backslash" => "\\",
        "semicolon" => ";",
        "apostrophe" => "'",
        "grave" => "`",
        "bracketleft" => "[",
        "bracketright" => "]",
        "super_l" | "super_r" => "super",
        "alt_l" | "alt_r" => "alt",
        "control_l" | "control_r" => "ctrl",
        "shift_l" | "shift_r" => "shift",
        other => other,
    };
    name == key
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(combo: &str) -> Vec<String> {
        combo.split('+').map(str::to_string).collect()
    }

    #[test]
    fn every_key_the_brain_can_send_has_a_code() {
        let mut names: Vec<String> = "abcdefghijklmnopqrstuvwxyz0123456789=-[]';\\,/.`"
            .chars()
            .map(String::from)
            .collect();
        names.extend(freefall_core::lines::MODIFIERS.map(String::from));
        for name in [
            "return",
            "tab",
            "space",
            "backspace",
            "delete",
            "escape",
            "insert",
            "home",
            "end",
            "pageup",
            "pagedown",
            "left",
            "right",
            "up",
            "down",
            "menu",
            "print",
            "f1",
            "f12",
        ] {
            names.push(name.into());
        }
        for name in names {
            assert!(evdev(&name).is_some(), "{name}");
        }
    }

    #[test]
    fn us_layout() {
        let us = Layout::us();
        assert_eq!(us.char('a'), Some((38, 0)));
        assert_eq!(us.char('A'), Some((38, SHIFT)));
        assert_eq!(us.char('?'), Some((61, SHIFT)));
        assert_eq!(us.char('é'), None);
        assert_eq!(us.combo(&keys("ctrl+shift+t")), Some((28, CTRL | SHIFT)));
        assert_eq!(us.combo(&keys("pagedown")), Some((117, 0)));
        assert_eq!(us.combo(&keys("alt")), Some((64, 0)));
        assert!((' '..='~').all(|c| us.char(c).is_some()));
        assert_eq!(modifier_names(CTRL | SHIFT), "SHIFT CTRL");
    }

    #[test]
    fn other_layouts_find_their_own_keys() {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let keymap = xkb::Keymap::new_from_names(
            &context,
            "",
            "",
            "de",
            "",
            None,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
        .unwrap();
        let de = Layout::from_keymap(&keymap.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1), 0).unwrap();
        assert_eq!(de.char('z'), Some((evdev("y").unwrap() + 8, 0)));
        assert_eq!(de.char('ö'), Some((evdev(";").unwrap() + 8, 0)));
        assert_eq!(de.char('@'), Some((evdev("q").unwrap() + 8, ALTGR)));
        assert_eq!(
            de.combo(&keys("ctrl+z")),
            Some((evdev("y").unwrap() + 8, CTRL))
        );
    }

    #[test]
    fn bind_names() {
        assert!(same_key("Page_Up", 0, "pageup"));
        assert!(same_key("Return", 0, "return"));
        assert!(same_key("", 36, "return"));
        assert!(!same_key("T", 0, "r"));
    }
}
