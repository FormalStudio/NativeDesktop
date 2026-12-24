use serde::{Deserialize, Serialize};

use crate::highlight::{self, Line, highlight};

/// A text file, or its start.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TextFile {
    pub lines: Vec<Line>,
    /// The file goes on past the lines.
    pub cut: bool,
}

/// Bytes read of a text file: a long source file whole, a log's first pages.
pub(crate) const MAX_BYTES: usize = 512 * 1024;
const MAX_LINES: usize = 10_000;
/// A line longer than this is cut; no one reads it, and shaping it holds up a frame.
const MAX_LINE: usize = 2000;

impl TextFile {
    pub(crate) fn new(text: &str, name: &str, cut: bool) -> Self {
        let mut clipped = String::with_capacity(text.len());
        for line in text.lines().take(MAX_LINES) {
            let end = line.char_indices().nth(MAX_LINE).map_or(line.len(), |(i, _)| i);
            clipped.push_str(&line[..end].replace('\t', "    "));
            clipped.push('\n');
        }
        let more = text.lines().nth(MAX_LINES).is_some();
        Self { lines: highlight(&clipped, name), cut: cut || more }
    }

    /// As it came from a helper: `None` for more than [`TextFile::new`] makes.
    pub(crate) fn checked(self) -> Option<Self> {
        // A tab is four letters by now.
        (self.lines.len() <= MAX_LINES && highlight::fits(&self.lines, MAX_LINE * 4)).then_some(self)
    }
}

/// UTF-8, UTF-16 with a byte order mark, or Latin-1 where the bytes look like text; `None` for
/// anything binary. `cut` says the bytes stop where a read did, so half a character at the end
/// is no error.
pub(crate) fn decode(bytes: &[u8], cut: bool) -> Option<String> {
    for (mark, unit) in [(b"\xff\xfe", u16::from_le_bytes as fn([u8; 2]) -> u16), (b"\xfe\xff", u16::from_be_bytes)] {
        if let Some(rest) = bytes.strip_prefix(mark) {
            let units: Vec<u16> = rest.as_chunks::<2>().0.iter().map(|b| unit(*b)).collect();
            return Some(String::from_utf16_lossy(&units));
        }
    }
    if bytes[..bytes.len().min(8192)].contains(&0) {
        return None;
    }
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(text) => Some(text.to_owned()),
        Err(e) if cut && e.error_len().is_none() => {
            Some(String::from_utf8_lossy(&bytes[..e.valid_up_to()]).into_owned())
        }
        Err(_) => {
            let text = |b: &u8| matches!(b, b'\t' | b'\n' | b'\r' | 0x0c | 0x1b | 0x20..=0x7e | 0xa0..);
            bytes.iter().all(text).then(|| bytes.iter().map(|b| char::from(*b)).collect())
        }
    }
}

/// JSON written on one line, or few, with its structure laid out over lines. Every value stays
/// as it was written. `None` for JSON that already has lines.
pub(crate) fn reindent_json(text: &str) -> Option<String> {
    let long = text.lines().map(str::len).max().unwrap_or(0);
    if long < 160 || text.lines().take(20).count() == 20 {
        return None;
    }
    let mut out = String::with_capacity(text.len() * 2);
    let (mut depth, mut quoted, mut escaped) = (0usize, false, false);
    let mut chars = text.chars().filter(|c| *c != '\r').peekable();
    let line = |out: &mut String, depth: usize| {
        out.push('\n');
        out.extend(std::iter::repeat_n("  ", depth.min(40)));
    };
    while let Some(c) = chars.next() {
        if quoted {
            out.push(c);
            (quoted, escaped) = (escaped || c != '"', !escaped && c == '\\');
            continue;
        }
        match c {
            '"' => {
                quoted = true;
                out.push(c);
            }
            '{' | '[' => {
                out.push(c);
                while chars.next_if(|c| c.is_whitespace()).is_some() {}
                if let Some(end) = chars.next_if(|n| matches!((c, n), ('{', '}') | ('[', ']'))) {
                    out.push(end);
                } else {
                    depth += 1;
                    line(&mut out, depth);
                }
            }
            '}' | ']' => {
                depth = depth.saturating_sub(1);
                line(&mut out, depth);
                out.push(c);
            }
            ',' => {
                out.push(c);
                line(&mut out, depth);
            }
            ':' => out.push_str(": "),
            c if c.is_whitespace() => {}
            c => out.push(c),
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_told_from_binary() {
        assert_eq!(decode("caf\u{e9}".as_bytes(), false).as_deref(), Some("caf\u{e9}"));
        assert_eq!(decode(b"caf\xe9\n", false).as_deref(), Some("caf\u{e9}\n"));
        assert_eq!(decode(b"a\xc3", true).as_deref(), Some("a"));
        assert_eq!(decode(b"\xff\xfeh\0i\0", false).as_deref(), Some("hi"));
        assert_eq!(decode(b"\xef\xbb\xbfhi", false).as_deref(), Some("hi"));
        assert!(decode(b"abc\0def", false).is_none());
        assert!(decode(b"abc\x01\xff", false).is_none());
    }

    #[test]
    fn minified_json_gets_lines_and_keeps_its_values() {
        let text = format!(r#"{{"b":1.50,"a":[],"s":"x, \"y\": {{","l":[1,2],"pad":"{}"}}"#, "p".repeat(200));
        let out = reindent_json(&text).unwrap();
        assert!(
            out.starts_with("{\n  \"b\": 1.50,\n  \"a\": [],\n  \"s\": \"x, \\\"y\\\": {\",\n  \"l\": [\n    1,\n")
        );
        assert!(out.ends_with("\n}"));
        assert!(reindent_json("{\n  \"a\": 1\n}").is_none());
    }

    #[test]
    fn a_long_file_is_cut_and_says_so() {
        let file = TextFile::new(&"x\n".repeat(MAX_LINES + 5), "a.txt", false);
        assert_eq!((file.lines.len(), file.cut), (MAX_LINES, true));
        assert!(!TextFile::new("a\nb", "a.txt", false).cut);
    }
}
