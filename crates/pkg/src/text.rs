//! Text from the registry and from archives, made safe for a terminal.
//!
//! Index fields (`description`, `dist`, tags), an archive's META6.json and
//! the stderr of tar and curl are written by whoever published a
//! distribution (a fez account is all it takes). Printed raw, their escape
//! sequences could rewrite what the user sees (turn "(untrusted)" into
//! "(official)", write the clipboard with OSC 52, hide text). Everything
//! `pkg` prints goes through [`clean`]; free-form registry fields also go
//! through [`one_line`].

/// True for characters that steer a terminal or reorder text: C0 controls
/// (except `\n`, which [`clean`] keeps), DEL, C1 controls and the Unicode
/// bidirectional controls.
fn steers(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
        )
}

/// `s` with every terminal control (but newlines) replaced by `?`. Tabs
/// become spaces.
pub fn clean(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '\n' => '\n',
            '\t' => ' ',
            c if steers(c) => '?',
            c => c,
        })
        .collect()
}

/// A free-form field on one line: controls (newlines too) replaced, cut to
/// `max` characters with `...`.
pub fn one_line(s: &str, max: usize) -> String {
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i == max {
            out.push_str("...");
            break;
        }
        out.push(if c == '\t' {
            ' '
        } else if steers(c) {
            '?'
        } else {
            c
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controls_never_pass() {
        let evil = "nice \u{1b}]52;c;cm0gLXJmIH4K\u{7}\u{1b}[2K\rfake\u{9b}31m\u{7f}\u{202e}txt";
        for out in [clean(evil), one_line(evil, 1000)] {
            assert!(!out.chars().any(steers), "{out:?}");
        }
        assert_eq!(clean("a\nb\tc\u{1b}"), "a\nb c?");
        assert_eq!(one_line("a\nb", 10), "a?b");
        assert_eq!(one_line("abcdef", 3), "abc...");
    }
}
