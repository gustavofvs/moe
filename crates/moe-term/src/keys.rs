//! GPUI key names to the bytes a terminal expects.

/// Like [`key_bytes_mode`] with normal cursor keys.
pub fn key_bytes(key: &str, ctrl: bool, alt: bool, shift: bool) -> Vec<u8> {
    key_bytes_mode(key, ctrl, alt, shift, false)
}

/// `app_cursor`: the program enabled application cursor keys (see `Term::app_cursor`).
/// Unknown keys give an empty vec.
pub fn key_bytes_mode(key: &str, ctrl: bool, alt: bool, shift: bool, app_cursor: bool) -> Vec<u8> {
    // xterm modifier parameter: 1 + shift + 2*alt + 4*ctrl
    let m = 1 + u8::from(shift) + 2 * u8::from(alt) + 4 * u8::from(ctrl);
    let csi = |final_byte: char| -> Vec<u8> {
        if m > 1 {
            format!("\x1b[1;{m}{final_byte}").into_bytes()
        } else if app_cursor {
            format!("\x1bO{final_byte}").into_bytes()
        } else {
            format!("\x1b[{final_byte}").into_bytes()
        }
    };
    let tilde = |n: u8| -> Vec<u8> {
        if m > 1 { format!("\x1b[{n};{m}~") } else { format!("\x1b[{n}~") }.into_bytes()
    };
    let esc = |mut b: Vec<u8>| {
        if alt {
            b.insert(0, 0x1b);
        }
        b
    };
    match key {
        "enter" => esc(vec![b'\r']),
        "backspace" => esc(vec![if ctrl { 0x08 } else { 0x7f }]),
        "tab" if shift => b"\x1b[Z".to_vec(),
        "tab" => esc(vec![b'\t']),
        "escape" => vec![0x1b],
        "space" => esc(vec![if ctrl { 0 } else { b' ' }]),
        "up" => csi('A'),
        "down" => csi('B'),
        "right" => csi('C'),
        "left" => csi('D'),
        "home" => csi('H'),
        "end" => csi('F'),
        "pageup" => tilde(5),
        "pagedown" => tilde(6),
        "delete" => tilde(3),
        "insert" => tilde(2),
        _ => {
            if let Some(n) = key.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()) {
                return match n {
                    1..=4 if m > 1 => format!("\x1b[1;{m}{}", (b'P' + n - 1) as char).into_bytes(),
                    1..=4 => vec![0x1b, b'O', b'P' + n - 1],
                    5..=12 => tilde([15, 17, 18, 19, 20, 21, 23, 24][n as usize - 5]),
                    _ => vec![],
                };
            }
            let mut chars = key.chars();
            let (Some(c), None) = (chars.next(), chars.next()) else { return vec![] };
            let c = if shift && c.is_ascii_lowercase() { c.to_ascii_uppercase() } else { c };
            if ctrl {
                return match c.to_ascii_lowercase() {
                    l @ 'a'..='z' => esc(vec![l as u8 - b'a' + 1]),
                    '@' | '2' | ' ' => esc(vec![0]),
                    '[' => esc(vec![0x1b]),
                    '\\' => esc(vec![0x1c]),
                    ']' => esc(vec![0x1d]),
                    '/' | '_' => esc(vec![0x1f]),
                    _ => vec![],
                };
            }
            esc(c.to_string().into_bytes())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table() {
        let k = |key, c, a, s| key_bytes(key, c, a, s);
        assert_eq!(k("enter", false, false, false), b"\r");
        assert_eq!(k("backspace", false, false, false), [0x7f]);
        assert_eq!(k("tab", false, false, true), b"\x1b[Z");
        assert_eq!(k("up", false, false, false), b"\x1b[A");
        assert_eq!(k("left", true, false, false), b"\x1b[1;5D");
        assert_eq!(k("delete", false, false, false), b"\x1b[3~");
        assert_eq!(k("pageup", false, false, false), b"\x1b[5~");
        assert_eq!(k("f1", false, false, false), b"\x1bOP");
        assert_eq!(k("f5", false, false, false), b"\x1b[15~");
        assert_eq!(k("f12", false, false, false), b"\x1b[24~");
        assert_eq!(k("c", true, false, false), [3]);
        assert_eq!(k("a", false, true, false), b"\x1ba");
        assert_eq!(k("a", false, false, true), b"A");
        assert_eq!(k("é", false, false, false), "é".as_bytes());
        assert_eq!(k("nope", false, false, false), b"");
        assert_eq!(key_bytes_mode("up", false, false, false, true), b"\x1bOA");
    }
}
