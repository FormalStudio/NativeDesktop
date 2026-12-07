//! Hardware key events (`<android/keycodes.h>`, `<android/input.h>`) as GPUI keystrokes.

use gpui::{Keystroke, Modifiers, PlatformKeyboardLayout};

const AMETA_SHIFT_ON: u32 = 0x01;
const AMETA_ALT_ON: u32 = 0x02;
const AMETA_FUNCTION_ON: u32 = 0x08;
const AMETA_CTRL_ON: u32 = 0x1000;
const AMETA_META_ON: u32 = 0x10000;
const AMETA_CAPS_LOCK_ON: u32 = 0x100000;

pub(crate) const AKEYCODE_BACK: u32 = 4;

pub(crate) fn modifiers(meta_state: u32) -> Modifiers {
    Modifiers {
        control: meta_state & AMETA_CTRL_ON != 0,
        alt: meta_state & AMETA_ALT_ON != 0,
        shift: meta_state & AMETA_SHIFT_ON != 0,
        platform: meta_state & AMETA_META_ON != 0,
        function: meta_state & AMETA_FUNCTION_ON != 0,
    }
}

pub(crate) fn caps_lock(meta_state: u32) -> bool {
    meta_state & AMETA_CAPS_LOCK_ON != 0
}

/// GPUI's name for a key code, `None` for modifiers, volume and other keys GPUI does not see.
fn key_name(key_code: u32) -> Option<&'static str> {
    const LETTERS: [&str; 26] = [
        "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q", "r", "s", "t", "u", "v",
        "w", "x", "y", "z",
    ];
    const DIGITS: [&str; 10] = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];
    const F_KEYS: [&str; 12] = ["f1", "f2", "f3", "f4", "f5", "f6", "f7", "f8", "f9", "f10", "f11", "f12"];
    Some(match key_code {
        7..=16 => DIGITS[(key_code - 7) as usize],
        29..=54 => LETTERS[(key_code - 29) as usize],
        144..=153 => DIGITS[(key_code - 144) as usize],
        131..=142 => F_KEYS[(key_code - 131) as usize],
        17 | 155 => "*",
        18 => "#",
        19 => "up",
        20 => "down",
        21 => "left",
        22 => "right",
        23 | 66 | 160 => "enter",
        55 => ",",
        56 | 158 => ".",
        61 => "tab",
        62 => "space",
        67 => "backspace",
        68 => "`",
        69 | 156 => "-",
        70 => "=",
        71 => "[",
        72 => "]",
        73 => "\\",
        74 => ";",
        75 => "'",
        76 | 154 => "/",
        77 => "@",
        157 => "+",
        82 => "menu",
        92 => "pageup",
        93 => "pagedown",
        AKEYCODE_BACK | 111 => "escape",
        112 => "delete",
        122 => "home",
        123 => "end",
        124 => "insert",
        _ => return None,
    })
}

/// `unicode` is what the key types under `meta_state` (`KeyEvent.getUnicodeChar`), 0 for none.
pub(crate) fn keystroke(key_code: u32, meta_state: u32, unicode: u32) -> Option<Keystroke> {
    let key = key_name(key_code)?;
    let modifiers = modifiers(meta_state);
    let key_char = match char::from_u32(unicode).filter(|_| unicode != 0) {
        Some(c) => Some(c.to_string()),
        None if key == "space" => Some(" ".into()),
        None if key.chars().count() == 1 => {
            Some(if modifiers.shift { key.to_ascii_uppercase() } else { key.to_owned() })
        }
        None => None,
    };
    Some(Keystroke { modifiers, key: key.into(), key_char })
}

pub(crate) struct AndroidKeyboardLayout(pub(crate) String);

impl PlatformKeyboardLayout for AndroidKeyboardLayout {
    fn id(&self) -> &str {
        &self.0
    }

    fn name(&self) -> &str {
        &self.0
    }
}
