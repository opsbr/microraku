//! A compact line diff for failure excerpts.

/// One line of a diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line<'a> {
    /// Present in both.
    Same(&'a str),
    /// Only in the expected text.
    Removed(&'a str),
    /// Only in the actual text.
    Added(&'a str),
}

/// Above this many lines per side, the diff falls back to comparing line by
/// line by position (the LCS table would grow too large).
const LCS_LIMIT: usize = 2000;

/// Computes a line diff from `expected` to `actual`.
pub fn diff_lines<'a>(expected: &'a str, actual: &'a str) -> Vec<Line<'a>> {
    let a: Vec<&str> = expected.lines().collect();
    let b: Vec<&str> = actual.lines().collect();
    if a.len() > LCS_LIMIT || b.len() > LCS_LIMIT {
        return positional(&a, &b);
    }
    // lcs[i][j] = LCS length of a[i..] and b[j..].
    let (n, m) = (a.len(), b.len());
    let mut lcs = vec![0u32; (n + 1) * (m + 1)];
    let idx = |i: usize, j: usize| i * (m + 1) + j;
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[idx(i, j)] = if a[i] == b[j] {
                lcs[idx(i + 1, j + 1)] + 1
            } else {
                lcs[idx(i + 1, j)].max(lcs[idx(i, j + 1)])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut out = Vec::new();
    while i < n || j < m {
        if i < n && j < m && a[i] == b[j] {
            out.push(Line::Same(a[i]));
            i += 1;
            j += 1;
        } else if i < n && (j == m || lcs[idx(i + 1, j)] >= lcs[idx(i, j + 1)]) {
            out.push(Line::Removed(a[i]));
            i += 1;
        } else {
            out.push(Line::Added(b[j]));
            j += 1;
        }
    }
    out
}

fn positional<'a>(a: &[&'a str], b: &[&'a str]) -> Vec<Line<'a>> {
    let mut out = Vec::new();
    for k in 0..a.len().max(b.len()) {
        match (a.get(k), b.get(k)) {
            (Some(x), Some(y)) if x == y => out.push(Line::Same(x)),
            (x, y) => {
                if let Some(x) = x {
                    out.push(Line::Removed(x));
                }
                if let Some(y) = y {
                    out.push(Line::Added(y));
                }
            }
        }
    }
    out
}

/// Renders a short excerpt of the diff: changed lines prefixed with `-`
/// (expected) and `+` (actual), one line of context before each hunk
/// prefixed with a space, at most `max_lines` lines plus an ellipsis line.
pub fn excerpt(expected: &str, actual: &str, max_lines: usize) -> Vec<String> {
    let lines = diff_lines(expected, actual);
    let mut out = Vec::new();
    let mut total_changes = 0;
    for (k, line) in lines.iter().enumerate() {
        let (prefix, text) = match line {
            Line::Same(_) => continue,
            Line::Removed(t) => ('-', *t),
            Line::Added(t) => ('+', *t),
        };
        total_changes += 1;
        if out.len() >= max_lines {
            continue;
        }
        if k > 0 {
            if let Line::Same(ctx) = lines[k - 1] {
                if out.len() + 1 < max_lines {
                    out.push(format!(" {}", crate::util::truncate(ctx, 160)));
                }
            }
        }
        out.push(format!("{prefix}{}", crate::util::truncate(text, 160)));
    }
    let shown = out.iter().filter(|l| !l.starts_with(' ')).count();
    if total_changes > shown {
        out.push(format!("... {} more changed lines", total_changes - shown));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical() {
        assert!(excerpt("a\nb\n", "a\nb\n", 10).is_empty());
    }

    #[test]
    fn change_in_middle() {
        let d = diff_lines("a\nb\nc\n", "a\nx\nc\n");
        assert_eq!(
            d,
            [
                Line::Same("a"),
                Line::Removed("b"),
                Line::Added("x"),
                Line::Same("c")
            ]
        );
        assert_eq!(excerpt("a\nb\nc\n", "a\nx\nc\n", 10), [" a", "-b", "+x"]);
    }

    #[test]
    fn insertion_and_deletion() {
        assert_eq!(excerpt("a\nc\n", "a\nb\nc\n", 10), [" a", "+b"]);
        assert_eq!(excerpt("a\nb\n", "a\n", 10), [" a", "-b"]);
        assert_eq!(excerpt("", "x\n", 10), ["+x"]);
    }

    #[test]
    fn excerpt_is_capped() {
        let exp: String = (0..20).map(|i| format!("{i}\n")).collect();
        let ex = excerpt(&exp, "", 5);
        assert_eq!(ex.len(), 6);
        assert_eq!(ex[5], "... 15 more changed lines");
    }

    #[test]
    fn positional_fallback() {
        let a = ["x", "y"];
        let b = ["x", "z", "w"];
        assert_eq!(
            positional(&a, &b),
            [
                Line::Same("x"),
                Line::Removed("y"),
                Line::Added("z"),
                Line::Added("w")
            ]
        );
    }
}
