use alacritty_terminal::term::TermMode;
use godot::global::Key;
use godot::obj::EngineEnum;

/// A key press as the terminal sees it.
pub struct KeyInput {
    pub key: Key,
    pub unicode: u32,
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub meta: bool,
}

impl KeyInput {
    // xterm's modifier parameter: 1 plus a bit per modifier.
    fn modifier_param(&self) -> u8 {
        1 + self.shift as u8 + 2 * self.alt as u8 + 4 * self.ctrl as u8 + 8 * self.meta as u8
    }

    fn has_modifiers(&self) -> bool {
        self.shift || self.ctrl || self.alt || self.meta
    }
}

/// The bytes a key sends to the program, `None` if it sends nothing.
pub fn to_bytes(input: &KeyInput, mode: TermMode) -> Option<Vec<u8>> {
    if let Some(bytes) = special_key(input, mode) {
        return Some(bytes);
    }

    let mut bytes = if input.ctrl {
        vec![control_byte(input)?]
    } else {
        let c = text_char(input)?;
        let mut buf = [0u8; 4];
        c.encode_utf8(&mut buf).as_bytes().to_vec()
    };
    if input.alt {
        bytes.insert(0, 0x1b);
    }
    Some(bytes)
}

// Keys with escape sequences of their own, and keys with fixed bytes.
fn special_key(input: &KeyInput, mode: TermMode) -> Option<Vec<u8>> {
    let m = input.modifier_param();
    let alt_prefix = |bytes: &[u8]| -> Vec<u8> {
        let mut out = Vec::with_capacity(bytes.len() + 1);
        if input.alt {
            out.push(0x1b);
        }
        out.extend_from_slice(bytes);
        out
    };

    let cursor_letter = match input.key {
        Key::UP => Some(b'A'),
        Key::DOWN => Some(b'B'),
        Key::RIGHT => Some(b'C'),
        Key::LEFT => Some(b'D'),
        Key::HOME => Some(b'H'),
        Key::END => Some(b'F'),
        _ => None,
    };
    if let Some(letter) = cursor_letter {
        return Some(if input.has_modifiers() {
            format!("\x1b[1;{m}{}", letter as char).into_bytes()
        } else if mode.contains(TermMode::APP_CURSOR) {
            vec![0x1b, b'O', letter]
        } else {
            vec![0x1b, b'[', letter]
        });
    }

    let tilde_number = match input.key {
        Key::INSERT => Some(2),
        Key::DELETE => Some(3),
        Key::PAGEUP => Some(5),
        Key::PAGEDOWN => Some(6),
        Key::F5 => Some(15),
        Key::F6 => Some(17),
        Key::F7 => Some(18),
        Key::F8 => Some(19),
        Key::F9 => Some(20),
        Key::F10 => Some(21),
        Key::F11 => Some(23),
        Key::F12 => Some(24),
        _ => None,
    };
    if let Some(number) = tilde_number {
        return Some(if input.has_modifiers() {
            format!("\x1b[{number};{m}~").into_bytes()
        } else {
            format!("\x1b[{number}~").into_bytes()
        });
    }

    let ss3_letter = match input.key {
        Key::F1 => Some(b'P'),
        Key::F2 => Some(b'Q'),
        Key::F3 => Some(b'R'),
        Key::F4 => Some(b'S'),
        _ => None,
    };
    if let Some(letter) = ss3_letter {
        return Some(if input.has_modifiers() {
            format!("\x1b[1;{m}{}", letter as char).into_bytes()
        } else {
            vec![0x1b, b'O', letter]
        });
    }

    match input.key {
        Key::ENTER | Key::KP_ENTER => Some(alt_prefix(b"\r")),
        Key::BACKSPACE if input.ctrl => Some(alt_prefix(b"\x08")),
        Key::BACKSPACE => Some(alt_prefix(b"\x7f")),
        Key::TAB | Key::BACKTAB if input.shift || input.key == Key::BACKTAB => {
            Some(b"\x1b[Z".to_vec())
        }
        Key::TAB => Some(alt_prefix(b"\t")),
        Key::ESCAPE => Some(alt_prefix(b"\x1b")),
        _ => None,
    }
}

// Ctrl combinations: letters map to 0x01-0x1a, a few symbols to the remaining C0 codes.
fn control_byte(input: &KeyInput) -> Option<u8> {
    let ord = input.key.ord();
    if (Key::A.ord()..=Key::Z.ord()).contains(&ord) {
        return Some((ord - Key::A.ord() + 1) as u8);
    }
    match input.key {
        Key::SPACE | Key::AT | Key::KEY_2 => Some(0x00),
        Key::BRACKETLEFT | Key::KEY_3 => Some(0x1b),
        Key::BACKSLASH | Key::KEY_4 => Some(0x1c),
        Key::BRACKETRIGHT | Key::KEY_5 => Some(0x1d),
        Key::ASCIICIRCUM | Key::KEY_6 => Some(0x1e),
        Key::UNDERSCORE | Key::MINUS | Key::SLASH | Key::KEY_7 => Some(0x1f),
        Key::QUESTION | Key::KEY_8 => Some(0x7f),
        _ => None,
    }
}

// The typed character. Godot leaves `unicode` empty for Alt combinations of some keyboards and
// of the on-screen keyboard, so printable ASCII keys fall back to their keycode.
fn text_char(input: &KeyInput) -> Option<char> {
    if input.unicode != 0 {
        return char::from_u32(input.unicode);
    }
    if !input.alt {
        return None;
    }
    let ord = input.key.ord();
    if !(0x20..0x7f).contains(&ord) {
        return None;
    }
    let c = ord as u8 as char;
    Some(if input.shift {
        c.to_ascii_uppercase()
    } else {
        c.to_ascii_lowercase()
    })
}
