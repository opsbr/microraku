//! A port of roast's `fudge` preprocessor, plus the `roast-fudges.txt` side
//! file that injects directives into upstream test files.
//!
//! [`fudge`] reproduces the Perl script `roast/fudge` line for line, quirks
//! included, so that a directive behaves exactly as it does for Rakudo (the
//! test counts roast authors rely on depend on those quirks). The supported
//! verbs and their effect:
//!
//! - `#?impl [N] skip 'reason'`: comment out the next N test statements or
//!   column-0 `{ ... }` blocks and emit `skip('reason', count)` so the plan
//!   still adds up. The count of a block is the number of test-function calls
//!   in it (or the `#?DOES` count).
//! - `#?impl [N] todo 'reason'`: prefix the next N test calls with
//!   `todo('reason');` (a column-0 block counts as one, and every test call in
//!   it is marked).
//! - `#?impl [N] try 'reason'`, `#?impl [N] eval 'reason'`: wrap in `try` /
//!   `EVAL` (kept for completeness; `EVAL` is outside the Pico profile).
//! - `#?impl emit code`: emit `code` in place of the directive.
//! - `#?DOES N`: the next statement or block counts as N tests; before a
//!   `sub`, it registers the sub as a test function counting N.
//! - `#?v6.d+ [N] [verb] ['reason']`: language-version gating.
//! - `#!impl ...`: negated implementation match; `#?ENVVAR ...`: applies when
//!   the environment variable is true.
//!
//! The implementation name matches by component prefix: `#?microraku`
//! applies to `microraku` and `microraku.host`.

/// Options for [`fudge`].
#[derive(Clone, Debug)]
pub struct Options {
    /// Implementation name (`microraku`).
    pub implementation: String,
    /// Raku language version used for `#?v6...` directives (`v6.d`).
    pub version: String,
    /// When false, a fudged file ends with `exit(1);` like the Perl script's
    /// default; when true (our default), the exit code is left alone.
    pub keep_exit_code: bool,
    /// Lookup for `#?UPPERCASE` environment directives.
    pub env: fn(&str) -> Option<String>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            implementation: "microraku".to_string(),
            version: "v6.d".to_string(),
            keep_exit_code: true,
            env: |k| std::env::var(k).ok(),
        }
    }
}

/// Result of fudging one file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fudged {
    /// The output text (equal to the input when nothing applied).
    pub text: String,
    /// True if at least one directive applied.
    pub fudged: bool,
    /// Warnings (unknown verbs), like the Perl script's `warn`.
    pub warnings: Vec<String>,
}

/// Test functions recognised as "one test" (the `$IS` list in `fudge`).
const TEST_FUNCTIONS: &[&str] = &[
    // Test
    "cmp_ok",
    "cmp-ok",
    "dies_ok",
    "dies-ok",
    "does-ok",
    "eval_dies_ok",
    "eval-dies-ok",
    "eval_lives_ok",
    "eval-lives-ok",
    "flunk",
    "is",
    "is-approx",
    "is_deeply",
    "is-deeply",
    "isa_ok",
    "isa-ok",
    "isnt",
    "like",
    "lives_ok",
    "lives-ok",
    "nok",
    "ok",
    "pass",
    "throws_like",
    "throws-like",
    "unlike",
    "use_ok",
    "use-ok",
    // Test::Util
    "is_run",
    "is-run",
    "doesn't-hang",
    "doesn't-warn",
    "warns-like",
    "fails-like",
    "is-eqv",
    "is-path",
    "is-deeply-junction",
    "test-iter-opt",
    "throws-like-any",
    "run-with-tty",
    "no-fatal-throws-like",
    // Test::Tap
    "tap-ok",
    // Test::Compile
    "loads_ok",
    "loads-ok",
    "precomp_loads_ok",
    "precomp-loads-ok",
    "loads_is",
    "loads-is",
    "precomp_loads_is",
    "precomp-loads-is",
    // Test::Idempotency
    "is-perl-idempotent",
    // Test::Assuming
    "is-primed-sig",
    "is-primed-call",
    "priming-fails-bind-ok",
];

/// Fudges `input` for `opts.implementation`.
pub fn fudge(input: &str, opts: &Options) -> Fudged {
    let mut f = Fudger {
        lines: LineReader { rest: input },
        opts,
        out: String::with_capacity(input.len() + 256),
        really_fudged: false,
        pending: 0,
        args: String::new(),
        verb: String::new(),
        does: String::new(),
        does_subs: Vec::new(),
        warnings: Vec::new(),
    };
    f.block();
    if f.really_fudged {
        let exit = if opts.keep_exit_code { "" } else { "exit(1);" };
        f.out.push_str(&format!("\nsay \"# FUDGED!\";\n{exit}\n"));
        Fudged {
            text: f.out,
            fudged: true,
            warnings: f.warnings,
        }
    } else {
        Fudged {
            text: input.to_string(),
            fudged: false,
            warnings: f.warnings,
        }
    }
}

/// Reads lines including their `\n`, like Perl's `<>`.
struct LineReader<'a> {
    rest: &'a str,
}

impl<'a> LineReader<'a> {
    fn next_line(&mut self) -> Option<&'a str> {
        if self.rest.is_empty() {
            return None;
        }
        let end = self.rest.find('\n').map_or(self.rest.len(), |i| i + 1);
        let (line, rest) = self.rest.split_at(end);
        self.rest = rest;
        Some(line)
    }
}

struct Fudger<'a, 'o> {
    lines: LineReader<'a>,
    opts: &'o Options,
    out: String,
    really_fudged: bool,
    /// `$PENDING`: statements/blocks still to fudge.
    pending: i64,
    /// `$ARGS`: the directive's arguments after the count and verb.
    args: String,
    /// `$FUDGE`: the verb.
    verb: String,
    /// `$DOES`: pending `#?DOES` count (Perl string; "" is false).
    does: String,
    /// `%DOES`: subs registered as test functions, with their counts.
    does_subs: Vec<(String, String)>,
    warnings: Vec<String>,
}

/// What the loop body decided, mirroring Perl's `next` vs falling through.
enum Flow {
    /// `next`: skip the rest of the body, run the `continue` block.
    Next,
    /// Reached the end of the body (resets `$DOES`).
    End,
}

impl Fudger<'_, '_> {
    /// `sub fudgeblock`.
    fn block(&mut self) {
        while let Some(line) = self.lines.next_line() {
            let mut cur = line.to_string();
            if let Flow::End = self.body(&mut cur) {
                self.does.clear();
            }
            // continue { ... }
            self.out.push_str(&cur);
            if cur.starts_with('}') {
                self.does.clear();
                if self.pending > 0 {
                    return;
                }
            }
        }
    }

    fn body(&mut self, cur: &mut String) -> Flow {
        // #?DOES N
        if let Some(n) = does_directive(cur) {
            self.does = n.to_string();
            return Flow::Next;
        }
        if self.pending == 0 {
            if let Some(d) = parse_directive(cur) {
                if let Some(flow) = self.directive(cur, d) {
                    return flow;
                }
            }
        }
        let trimmed = cur.trim_start();
        if trimmed.starts_with('#') || trimmed.is_empty() {
            return Flow::Next;
        }
        if truthy(&self.does) && starts_with_word_any(trimmed, &["sub", "multi", "proto"]) {
            let mut tmp = cur.as_str();
            for kw in ["proto", "multi", "sub"] {
                tmp = strip_keyword(tmp, kw);
            }
            let name_len = tmp.len() - tmp.trim_start_matches(is_word).len();
            if name_len > 0 {
                let name = tmp[..name_len].to_string();
                let does = std::mem::take(&mut self.does);
                match self.does_subs.iter_mut().find(|(k, _)| *k == name) {
                    Some(e) => e.1 = does,
                    None => self.does_subs.push((name, does)),
                }
            }
            self.does.clear();
            return Flow::Next;
        }
        if self.pending <= 0 {
            return Flow::Next;
        }
        if cur.starts_with('{') {
            self.pending -= 1;
            if self.verb == "todo" {
                let saved = self.pending;
                self.pending = 999_999; // do all in block as one action
                self.out.push_str(cur);
                self.does.clear();
                self.block();
                self.pending = saved;
                cur.clear();
            } else {
                while let Some(more) = self.lines.next_line() {
                    cur.push_str(more);
                    if more.starts_with('}') {
                        break;
                    }
                }
                let numtests = if truthy(&self.does) {
                    self.does.clone()
                } else {
                    self.count_block(cur).to_string()
                };
                let args = self.args.clone();
                match self.verb.as_str() {
                    "skip" => *cur = format!("skip({args}, {numtests});{}", comment_out(cur)),
                    "try" => *cur = format!("(try {}) // flunk({args});\n", chomp(cur)),
                    "eval" => *cur = wrap_eval(chomp(cur), &args, &numtests),
                    v => self
                        .warnings
                        .push(format!("Don't know how to mark block for {v}!")),
                }
            }
        } else if self.verb == "todo" {
            self.does.clear();
            let indent = cur.len() - cur.trim_start().len();
            if self.match_test_call(&cur[indent..], true).is_some() {
                cur.insert_str(indent, &format!("todo({}); ", self.args));
                self.pending -= 1;
            }
        } else {
            // Read up to the end of the statement.
            while !ends_statement(cur) {
                match self.lines.next_line() {
                    Some(more) => cur.push_str(more),
                    None => break,
                }
            }
            let numtests = if truthy(&self.does) {
                self.does.clone()
            } else {
                let start = cur.trim_start();
                match self.match_test_call(start, false) {
                    Some(name) => self
                        .does_subs
                        .iter()
                        .find(|(k, _)| *k == name)
                        .map_or_else(|| "1".to_string(), |(_, v)| v.clone()),
                    None => return Flow::Next,
                }
            };
            self.pending -= 1;
            let stmt = format!("{{ {cur} }}");
            let args = self.args.clone();
            match self.verb.as_str() {
                "skip" => *cur = format!("skip({args}, {numtests}); {}\n", comment_out(&stmt)),
                "try" => *cur = format!("(try {stmt}) // flunk({args});\n"),
                "eval" => *cur = wrap_eval(&stmt, &args, &numtests),
                v => {
                    *cur = stmt;
                    self.warnings
                        .push(format!("Don't know how to mark statement for {v}!"));
                }
            }
        }
        Flow::End
    }

    /// Handles a `#?name ...` / `#!name ...` line. Returns `Some(flow)` when
    /// the body must stop here.
    fn directive(&mut self, cur: &mut String, d: Directive) -> Option<Flow> {
        // Guard against a false match with a shebang line.
        if d.negated && !contains_word_any(cur, &["DOES", "skip", "emit", "todo", "eval", "try"]) {
            return Some(Flow::Next);
        }
        let mut args = d.args;
        let mut cmd = d.cmd;
        let mut applies;
        if d.name.len() >= 2 && d.name.starts_with('v') && d.name.as_bytes()[1].is_ascii_digit() {
            // Raku language version.
            let num = take_first_number(&mut args).unwrap_or_else(|| "1".to_string());
            cmd = "skip".to_string();
            applies = !version_matches(&self.opts.version, &d.name);
            for verb in ["skip", "emit", "todo", "eval", "try"] {
                if let Some(rest) = strip_word(&args, verb) {
                    applies = true;
                    cmd = verb.to_string();
                    args = rest.trim_start().to_string();
                    break;
                }
            }
            if applies {
                let reason = if !truthy(&args) {
                    format!("'Version {} required'", d.name)
                } else {
                    args
                };
                args = format!("{num} {cmd} {reason}");
            }
        } else if d.name.as_str() > "a" {
            // Lowercase: compiler name, matched by component prefix.
            let me = format!("{}.", self.opts.implementation);
            let name = format!("{}.", d.name);
            applies = me.starts_with(&name);
        } else {
            // Uppercase: environment variable.
            applies = (self.opts.env)(&d.name).is_some_and(|v| truthy(&v));
        }
        if d.negated {
            applies = !applies;
        }
        if applies {
            self.really_fudged = true;
            if let Some(code) = args.strip_prefix("emit") {
                *cur = code.trim_start().to_string();
                return Some(Flow::Next);
            }
            let digits = args.len() - args.trim_start_matches(|c: char| c.is_ascii_digit()).len();
            if digits > 0 {
                self.pending = args[..digits].parse().unwrap_or(1);
                args = args[digits..].trim_start().to_string();
            } else {
                self.pending = 1;
            }
            let word = args.len() - args.trim_start_matches(is_word).len();
            self.verb = args[..word].to_string();
            self.args = args[word..].trim_start().to_string();
        } else if cmd == "emit" {
            cur.clear();
            return Some(Flow::Next);
        }
        None
    }

    /// Counts the tests in a skipped block (the `$numtests` computation).
    fn count_block(&self, block: &str) -> i64 {
        let mut lines: Vec<String> = block.lines().map(str::to_string).collect();
        let mut nt = 0;
        // `#?DOES N` at column 0 counts N for itself and the next line.
        let mut i = 0;
        while i < lines.len() {
            if let Some(n) = lines[i].strip_prefix("#?DOES").and_then(leading_count) {
                if i + 1 < lines.len() {
                    nt += n;
                    lines.drain(i..i + 2);
                    continue;
                }
            }
            i += 1;
        }
        // Calls to subs registered with #?DOES.
        if !self.does_subs.is_empty() {
            for line in lines.iter_mut() {
                loop {
                    let t = line.trim_start();
                    let Some((name, count)) = self.match_does_sub(t, true) else {
                        break;
                    };
                    nt += perl_num(&count);
                    *line = t[name.len()..].to_string();
                }
            }
        }
        // Calls to test functions.
        nt += lines
            .iter()
            .filter(|l| match_test_function(l.trim_start(), false).is_some())
            .count() as i64;
        nt
    }

    /// Matches `(?:$IS|$does)` at the start of `s`, with a trailing word
    /// boundary when `boundary`. Returns the matched name.
    fn match_test_call(&self, s: &str, boundary: bool) -> Option<String> {
        match_test_function(s, boundary)
            .map(str::to_string)
            .or_else(|| self.match_does_sub(s, boundary).map(|(n, _)| n))
    }

    fn match_does_sub(&self, s: &str, boundary: bool) -> Option<(String, String)> {
        // Longest name first, for a deterministic alternation.
        let mut best: Option<&(String, String)> = None;
        for e in &self.does_subs {
            if s.starts_with(e.0.as_str())
                && (!boundary || at_word_boundary(s, e.0.len()))
                && best.is_none_or(|b| e.0.len() > b.0.len())
            {
                best = Some(e);
            }
        }
        best.cloned()
    }
}

/// A parsed `#?name args` / `#!name args` line.
struct Directive {
    negated: bool,
    name: String,
    args: String,
    cmd: String,
}

/// Matches `^\s*\#([?!])(\S+?)[:\s]\s*((\S*).*)`.
fn parse_directive(line: &str) -> Option<Directive> {
    let rest = line.trim_start().strip_prefix('#')?;
    let negated = match rest.chars().next()? {
        '?' => false,
        '!' => true,
        _ => return None,
    };
    let rest = &rest[1..];
    // Shortest non-empty run of non-space chars followed by ':' or space.
    let mut end = None;
    for (i, c) in rest.char_indices() {
        if c.is_whitespace() || (c == ':' && i > 0) {
            if i > 0 {
                end = Some(i);
            }
            break;
        }
    }
    let end = end?;
    let name = rest[..end].to_string();
    let after = &rest[end..];
    let after = &after[after.chars().next().map_or(0, char::len_utf8)..];
    let args = after.trim_start().trim_end_matches('\n');
    let args = args.split('\n').next().unwrap_or("").to_string();
    let cmd = args
        .split(char::is_whitespace)
        .next()
        .unwrap_or("")
        .to_string();
    Some(Directive {
        negated,
        name,
        args,
        cmd,
    })
}

/// Matches `^\s*\#\?DOES[:\s]\s*(.*)` and returns the captured text.
fn does_directive(line: &str) -> Option<&str> {
    let rest = line.trim_start().strip_prefix("#?DOES")?;
    let c = rest.chars().next()?;
    if c != ':' && !c.is_whitespace() {
        return None;
    }
    let rest = rest[c.len_utf8()..].trim_start();
    Some(rest.split('\n').next().unwrap_or(""))
}

/// `[:\s]\s*(\d+)` after `#?DOES`: the count, if any.
fn leading_count(rest: &str) -> Option<i64> {
    let c = rest.chars().next()?;
    if c != ':' && !c.is_whitespace() {
        return None;
    }
    let rest = rest[c.len_utf8()..].trim_start();
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    (digits > 0).then(|| rest[..digits].parse().unwrap_or(0))
}

/// Matches `\b(?:$IS)(?:\b|_)` at the start of `s` (plus `\b` after it when
/// `boundary`), trying alternatives in list order like Perl. Returns the
/// matched text (including a trailing `_`).
fn match_test_function(s: &str, boundary: bool) -> Option<&str> {
    for name in TEST_FUNCTIONS {
        if !s.starts_with(name) {
            continue;
        }
        let q = name.len();
        // (?:\b|_) — every name ends in a word char.
        if at_word_boundary(s, q) {
            return Some(&s[..q]);
        }
        if s[q..].starts_with('_') && (!boundary || at_word_boundary(s, q + 1)) {
            return Some(&s[..q + 1]);
        }
    }
    None
}

/// True if position `i` of `s` (just after a word char) is a word boundary.
fn at_word_boundary(s: &str, i: usize) -> bool {
    !s[i..].chars().next().is_some_and(is_word)
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Perl truthiness of a string: false for "" and "0".
fn truthy(s: &str) -> bool {
    !s.is_empty() && s != "0"
}

/// Perl numification: leading integer, or 0.
fn perl_num(s: &str) -> i64 {
    let s = s.trim_start();
    let digits = s.len() - s.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    s[..digits].parse().unwrap_or(0)
}

/// `^\s*(sub|multi|proto)\b`.
fn starts_with_word_any(s: &str, words: &[&str]) -> bool {
    words
        .iter()
        .any(|w| s.starts_with(w) && at_word_boundary(s, w.len()))
}

/// `s/^\s*kw\s+//`.
fn strip_keyword<'s>(s: &'s str, kw: &str) -> &'s str {
    let t = s.trim_start();
    if let Some(rest) = t.strip_prefix(kw) {
        if rest.starts_with(char::is_whitespace) {
            return rest.trim_start();
        }
    }
    s
}

/// `^word\b` at the start of `s`: the rest.
fn strip_word<'s>(s: &'s str, word: &str) -> Option<&'s str> {
    s.strip_prefix(word)
        .filter(|rest| !rest.starts_with(is_word))
}

/// `m/\b(w1|w2|...)\b/` anywhere in `s`.
fn contains_word_any(s: &str, words: &[&str]) -> bool {
    words.iter().any(|w| {
        s.match_indices(w).any(|(i, _)| {
            let before_ok = !s[..i].chars().next_back().is_some_and(is_word);
            before_ok && at_word_boundary(s, i + w.len())
        })
    })
}

/// `$args =~ s/(\d+)\s*//`: removes the first digit run (anywhere) and the
/// whitespace after it.
fn take_first_number(args: &mut String) -> Option<String> {
    let start = args.find(|c: char| c.is_ascii_digit())?;
    let len = args[start..].len()
        - args[start..]
            .trim_start_matches(|c: char| c.is_ascii_digit())
            .len();
    let num = args[start..start + len].to_string();
    let after = &args[start + len..];
    let ws = after.len() - after.trim_start().len();
    args.replace_range(start..start + len + ws, "");
    Some(num)
}

/// `/;[ \t]*(#.*)?$/`: the text ends a statement.
fn ends_statement(s: &str) -> bool {
    let body = s.strip_suffix('\n').unwrap_or(s);
    let last = body.rsplit('\n').next().unwrap_or(body);
    last.match_indices(';').any(|(i, _)| {
        let rest = last[i + 1..].trim_start_matches([' ', '\t']);
        rest.is_empty() || rest.starts_with('#')
    })
}

/// `s/^/# /mg`: Perl's `^` under `/m` does not match after a final newline.
fn comment_out(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 64);
    out.push_str("# ");
    for (i, c) in s.char_indices() {
        out.push(c);
        if c == '\n' && i + 1 < s.len() {
            out.push_str("# ");
        }
    }
    out
}

fn chomp(s: &str) -> &str {
    s.strip_suffix('\n').unwrap_or(s)
}

fn wrap_eval(code: &str, args: &str, numtests: &str) -> String {
    let mut escaped = String::with_capacity(code.len());
    for c in code.chars() {
        if c == '\'' || c == '\\' {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    format!(
        "todo({args}, {numtests});\ntry {{ EVAL('{escaped}') }} // (flunk \"non-compiling test\" for ^{numtests});\n"
    )
}

/// `version_matches` from `fudge`: does language version `lhs` satisfy the
/// spec `rhs` (`v6.d`, `v6.d+`, `v6.c..v6.d`, `*`)?
pub fn version_matches(lhs: &str, rhs: &str) -> bool {
    let (rhs, plus) = match rhs.strip_suffix('+') {
        Some(r) => (r, true),
        None => (rhs, false),
    };
    match version_cmp(lhs, rhs) {
        None => false,
        Some(c) => c == 0 || (plus && c > 0),
    }
}

/// `version_cmp`: `None` means "out of range" (`-42` in the Perl code).
fn version_cmp(lhs: &str, rhs: &str) -> Option<i32> {
    if let Some((lo, hi)) = rhs.split_once("..") {
        let ok = version_cmp(lhs, lo).is_some_and(|c| c >= 0)
            && version_cmp(lhs, hi).is_some_and(|c| c <= 0);
        return if ok { Some(0) } else { None };
    }
    if rhs == "*" {
        return Some(0);
    }
    // Perl's `split /[\.\b]/` splits on '.' and backspace.
    let l: Vec<&str> = lhs.split(['.', '\u{8}']).collect();
    let r: Vec<&str> = rhs.split(['.', '\u{8}']).collect();
    for k in 0..l.len().max(r.len()) {
        let v = r.get(k).copied().unwrap_or("0");
        let o = l.get(k).copied().unwrap_or("0");
        if v == "*" || o == "*" {
            continue;
        }
        match o.cmp(v) {
            std::cmp::Ordering::Less => return Some(-1),
            std::cmp::Ordering::Greater => return Some(1),
            std::cmp::Ordering::Equal => {}
        }
    }
    Some(0)
}

// ---------------------------------------------------------------------------
// roast-fudges.txt

/// Where a side-file directive goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Anchor {
    /// Before this 1-based line.
    Line(usize),
    /// Before the first line containing the text (every such line when
    /// `all`).
    Text {
        /// Literal text to search for (not a regex).
        needle: String,
        /// Apply before every matching line (`/text/g`).
        all: bool,
    },
}

/// One entry of `roast-fudges.txt`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SideDirective {
    /// Roast file, relative to the roast root.
    pub file: String,
    /// Where to inject.
    pub anchor: Anchor,
    /// `skip` or `todo`.
    pub verb: String,
    /// Statement/block count (`None` = 1).
    pub count: Option<u32>,
    /// The reason, including its quotes.
    pub reason: String,
    /// 1-based line in the side file, for error messages.
    pub source_line: usize,
}

/// Parses `roast-fudges.txt`.
///
/// Format, one directive per line (`#` starts a comment line):
///
/// ```text
/// <file> <anchor> skip|todo [count] "reason"
/// S02-types/array.t 42 skip 2 "needs Rat"
/// S02-types/array.t /is-deeply @a.sort/ todo "sort is unstable"
/// S02-types/array.t /.Str/g skip "no .Str on Array yet"
/// ```
pub fn parse_side_file(text: &str) -> Result<Vec<SideDirective>, String> {
    let mut out = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let err = |m: &str| format!("roast-fudges.txt:{}: {m}", i + 1);
        let (file, rest) = split_token(line).ok_or_else(|| err("missing file"))?;
        let rest = rest.trim_start();
        let (anchor, rest) = if let Some(r) = rest.strip_prefix('/') {
            // `/text/` or `/text/g`, ending at a `/` followed by space or `g `.
            let mut found = None;
            for (k, _) in r.match_indices('/') {
                let tail = &r[k + 1..];
                if tail.starts_with(char::is_whitespace) {
                    found = Some((k, false, tail));
                    break;
                }
                if let Some(t) = tail.strip_prefix('g') {
                    if t.starts_with(char::is_whitespace) {
                        found = Some((k, true, t));
                        break;
                    }
                }
            }
            let (k, all, tail) = found.ok_or_else(|| err("unterminated /text/ anchor"))?;
            if k == 0 {
                return Err(err("empty /text/ anchor"));
            }
            (
                Anchor::Text {
                    needle: r[..k].to_string(),
                    all,
                },
                tail,
            )
        } else {
            let (tok, tail) = split_token(rest).ok_or_else(|| err("missing anchor"))?;
            let n: usize = tok
                .parse()
                .map_err(|_| err("anchor must be a line number or /text/"))?;
            if n == 0 {
                return Err(err("line numbers start at 1"));
            }
            (Anchor::Line(n), tail)
        };
        let (verb, rest) = split_token(rest.trim_start()).ok_or_else(|| err("missing verb"))?;
        if verb != "skip" && verb != "todo" {
            return Err(err("verb must be skip or todo"));
        }
        let rest = rest.trim_start();
        let (count, rest) = match split_token(rest) {
            Some((tok, tail)) if tok.chars().all(|c| c.is_ascii_digit()) => (
                Some(tok.parse().map_err(|_| err("bad count"))?),
                tail.trim_start(),
            ),
            _ => (None, rest),
        };
        let reason = rest.trim();
        let quoted = reason.len() >= 2
            && ((reason.starts_with('"') && reason.ends_with('"'))
                || (reason.starts_with('\'') && reason.ends_with('\'')));
        if !quoted {
            return Err(err("reason must be a quoted string"));
        }
        out.push(SideDirective {
            file: crate::util::normalize_rel(file),
            anchor,
            verb: verb.to_string(),
            count,
            reason: reason.to_string(),
            source_line: i + 1,
        });
    }
    Ok(out)
}

fn split_token(s: &str) -> Option<(&str, &str)> {
    let s = s.trim_start();
    if s.is_empty() {
        return None;
    }
    let end = s.find(char::is_whitespace).unwrap_or(s.len());
    Some((&s[..end], &s[end..]))
}

/// Injects `#?<implementation> [count] verb reason` lines into `source`
/// before the anchored lines. Line numbers refer to the original file. An
/// anchor that matches nothing is an error, so stale entries are noticed
/// when roast is updated.
pub fn inject(
    source: &str,
    directives: &[&SideDirective],
    implementation: &str,
) -> Result<String, String> {
    let lines: Vec<&str> = source.split_inclusive('\n').collect();
    let mut before: Vec<Vec<String>> = vec![Vec::new(); lines.len()];
    for d in directives {
        let targets: Vec<usize> = match &d.anchor {
            Anchor::Line(n) => {
                if *n > lines.len() {
                    return Err(format!(
                        "roast-fudges.txt:{}: {} has only {} lines",
                        d.source_line,
                        d.file,
                        lines.len()
                    ));
                }
                vec![n - 1]
            }
            Anchor::Text { needle, all } => {
                let mut hits = lines
                    .iter()
                    .enumerate()
                    .filter(|(_, l)| l.contains(needle.as_str()))
                    .map(|(i, _)| i);
                if *all {
                    hits.collect()
                } else {
                    hits.next().into_iter().collect()
                }
            }
        };
        if targets.is_empty() {
            return Err(format!(
                "roast-fudges.txt:{}: anchor not found in {}",
                d.source_line, d.file
            ));
        }
        for t in targets {
            let indent: String = lines[t]
                .chars()
                .take_while(|c| *c == ' ' || *c == '\t')
                .collect();
            let count = d.count.map(|c| format!("{c} ")).unwrap_or_default();
            before[t].push(format!(
                "{indent}#?{implementation} {count}{} {}\n",
                d.verb, d.reason
            ));
        }
    }
    let mut out = String::with_capacity(source.len() + 64 * directives.len());
    for (i, line) in lines.iter().enumerate() {
        for d in &before[i] {
            out.push_str(d);
        }
        out.push_str(line);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(name: &str) -> Options {
        Options {
            implementation: name.to_string(),
            env: |_| None,
            ..Options::default()
        }
    }

    fn run(input: &str) -> String {
        fudge(input, &opts("microraku")).text
    }

    // Expected outputs below were written by hand from the Perl `fudge`
    // script's source (the Perl script was not run). Faithfulness to it is
    // checked against roast's own golden files by
    // `tests/fudge_fixtures.rs::roast_upstream_golden_tests`. They correspond
    // to `fudge --keep-exit-code microraku in.t out.t`.

    #[test]
    fn untouched_without_directives() {
        let src = "use Test;\nplan 1;\nok 1, 'a';\n";
        let f = fudge(src, &opts("microraku"));
        assert!(!f.fudged);
        assert_eq!(f.text, src);
        // Other implementations' directives do not apply.
        assert!(!fudge("#?rakudo skip 'x'\nok 1;\n", &opts("microraku")).fudged);
    }

    #[test]
    fn skip_statement() {
        let src = "plan 2;\n#?microraku skip 'no frobs'\nis frob(1), 2, 'frob';\nok 1;\n";
        assert_eq!(
            run(src),
            "plan 2;\n#?microraku skip 'no frobs'\nskip('no frobs', 1); # { is frob(1), 2, 'frob';\n#  }\nok 1;\n\nsay \"# FUDGED!\";\n\n"
        );
    }

    #[test]
    fn skip_multiline_statement() {
        let src = "#?microraku skip 'x'\nis-deeply\n  [1,2],\n  [1,2], 'deep';\nok 1;\n";
        assert_eq!(
            run(src),
            "#?microraku skip 'x'\nskip('x', 1); # { is-deeply\n#   [1,2],\n#   [1,2], 'deep';\n#  }\nok 1;\n\nsay \"# FUDGED!\";\n\n"
        );
    }

    #[test]
    fn skip_count_ignores_non_tests() {
        let src = "#?microraku 2 skip 'x'\nmy $a = 1;\nok $a;\n# comment\n\nis $a, 1;\nok 2;\n";
        let out = run(src);
        assert!(out.contains("my $a = 1;\nskip('x', 1); # { ok $a;\n#  }\n# comment\n\nskip('x', 1); # { is $a, 1;\n#  }\nok 2;\n"), "{out}");
    }

    #[test]
    fn skip_block_counts_tests() {
        let src = "#?microraku skip 'blocks'\n{\n    ok 1;\n    is 2, 2;\n    my $x = 3;\n    nok 0;\n}\nok 4;\n";
        assert_eq!(
            run(src),
            "#?microraku skip 'blocks'\nskip('blocks', 3);# {\n#     ok 1;\n#     is 2, 2;\n#     my $x = 3;\n#     nok 0;\n# }\nok 4;\n\nsay \"# FUDGED!\";\n\n"
        );
    }

    #[test]
    fn todo_statement_and_block() {
        let src = "#?microraku todo 'later'\nis 1, 2, 'x';\n#?microraku todo 'blk'\n{\n    ok 1;\n    is 1, 1;\n}\nok 3;\n";
        assert_eq!(
            run(src),
            "#?microraku todo 'later'\ntodo('later'); is 1, 2, 'x';\n#?microraku todo 'blk'\n{\n    todo('blk'); ok 1;\n    todo('blk'); is 1, 1;\n}\nok 3;\n\nsay \"# FUDGED!\";\n\n"
        );
    }

    #[test]
    fn todo_count() {
        let src = "#?microraku 2 todo 'r'\nmy $x;\nok 1;\nis 2, 2;\nok 3;\n";
        assert_eq!(run(src), "#?microraku 2 todo 'r'\nmy $x;\ntodo('r'); ok 1;\ntodo('r'); is 2, 2;\nok 3;\n\nsay \"# FUDGED!\";\n\n");
    }

    #[test]
    fn does_counts() {
        let src = "#?DOES 3\nsub check($x) { ok $x; ok $x; ok $x }\n#?microraku skip 'helper'\ncheck(1);\n#?microraku skip 'blk'\n{\n    check(2);\n    ok 1;\n}\n#?microraku skip 'next'\n#?DOES 4\nfoo();\n";
        let out = run(src);
        assert!(
            out.contains("skip('helper', 3); # { check(1);\n#  }\n"),
            "{out}"
        );
        assert!(
            out.contains("skip('blk', 4);# {\n#     check(2);\n#     ok 1;\n# }\n"),
            "{out}"
        );
        // #?DOES before a non-test statement makes it count.
        assert!(out.contains("skip('next', 4); # { foo();\n#  }\n"), "{out}");
    }

    #[test]
    fn does_inside_block() {
        let src = "#?microraku skip 'b'\n{\n#?DOES 5\n    thing();\n    ok 1;\n}\n";
        assert!(run(src).contains("skip('b', 6);"));
    }

    #[test]
    fn emit_applies_and_strips() {
        let src = "#?microraku emit plan 3;\n#?rakudo emit plan 9;\nok 1;\n";
        // The emitted code has no newline (a quirk of the Perl script), and a
        // non-applying emit line is dropped.
        assert_eq!(run(src), "plan 3;ok 1;\n\nsay \"# FUDGED!\";\n\n");
    }

    #[test]
    fn negated_and_prefix_names() {
        let src = "#!rakudo skip 'not rakudo'\nok 1;\n";
        assert!(run(src).contains("skip('not rakudo', 1);"));
        // `#?rakudo` matches `rakudo.moar`, `#?rakudo.jvm` does not.
        let f = fudge(
            "#?rakudo.jvm skip 'jvm'\nok 1;\n#?rakudo skip 'all'\nok 2;\n",
            &opts("rakudo.moar"),
        );
        assert!(!f.text.contains("skip('jvm'"));
        assert!(f.text.contains("skip('all', 1);"));
        // A shebang-like `#!` line without a verb is left alone.
        assert!(!fudge("#!/usr/bin/env raku\nok 1;\n", &opts("microraku")).fudged);
    }

    #[test]
    fn env_directive() {
        let mut o = opts("microraku");
        o.env = |k| (k == "FROB").then(|| "1".to_string());
        assert!(fudge("#?FROB skip 'env'\nok 1;\n", &o)
            .text
            .contains("skip('env', 1)"));
        assert!(!fudge("#?OTHER skip 'env'\nok 1;\n", &o).fudged);
    }

    #[test]
    fn version_directives() {
        assert!(version_matches("v6.d", "v6.d"));
        assert!(version_matches("v6.d", "v6.c+"));
        assert!(!version_matches("v6.d", "v6.e"));
        assert!(!version_matches("v6.d", "v6.e+"));
        assert!(version_matches("v6.d", "v6.c..v6.e"));
        assert!(!version_matches("v6.c", "v6.d..v6.e"));
        assert!(version_matches("v6.d", "v6.0.0+"));
        let out = run("#?v6.e+ 2 'needs 6.e'\nok 1;\nok 2;\nok 3;\n");
        assert!(out.contains("skip('needs 6.e', 1); # { ok 1;"), "{out}");
        assert!(out.contains("skip('needs 6.e', 1); # { ok 2;"), "{out}");
        assert!(out.contains("\nok 3;\n"));
        let out = run("#?v6.d+ todo 'x'\nok 1;\n");
        assert!(out.contains("todo('x'); ok 1;"), "{out}");
        let out = run("#?v6.e+\nok 1;\n");
        assert!(out.contains("skip('Version v6.e+ required', 1)"), "{out}");
        assert!(!fudge("#?v6.c+\nok 1;\n", &opts("microraku")).fudged);
    }

    #[test]
    fn try_and_eval() {
        let out = run("#?microraku try 'dies'\nok f();\n");
        assert!(
            out.contains("(try { ok f();\n }) // flunk('dies');\n"),
            "{out}"
        );
        let out = run("#?microraku eval 'parse'\nis 'a', 'a';\n");
        assert!(out.contains("todo('parse', 1);\ntry { EVAL('{ is \\'a\\', \\'a\\';\n }') } // (flunk \"non-compiling test\" for ^1);\n"), "{out}");
    }

    #[test]
    fn exit_code_option() {
        let mut o = opts("microraku");
        o.keep_exit_code = false;
        assert!(fudge("#?microraku skip 'x'\nok 1;\n", &o)
            .text
            .ends_with("say \"# FUDGED!\";\nexit(1);\n"));
    }

    #[test]
    fn statement_end_detection() {
        assert!(ends_statement("ok 1;\n"));
        assert!(ends_statement("ok 1; # done\n"));
        assert!(ends_statement("a\nok 1;\t\n"));
        assert!(!ends_statement("ok 1, 'a;b'\n"));
        assert!(!ends_statement("ok 1;\nfoo(\n"));
    }

    #[test]
    fn test_function_matching() {
        assert_eq!(match_test_function("is-deeply(1)", true), Some("is"));
        assert_eq!(match_test_function("isnt 1, 2", true), Some("isnt"));
        assert_eq!(match_test_function("is_deeply 1", true), Some("is_deeply"));
        assert_eq!(match_test_function("is_x", false), Some("is_"));
        assert_eq!(match_test_function("is_x", true), None);
        assert_eq!(match_test_function("island", true), None);
        assert_eq!(
            match_test_function("doesn't-hang {}", true),
            Some("doesn't-hang")
        );
        assert_eq!(match_test_function("okay", true), None);
    }

    #[test]
    fn stray_closing_brace_stops_processing() {
        // Faithful to the Perl script: a column-0 `}` while a directive is
        // pending returns from the top level and drops the rest of the file.
        let src = "#?microraku skip 'x'\nmy $a;\n}\nok 1;\nok 2;\n";
        assert_eq!(
            run(src),
            "#?microraku skip 'x'\nmy $a;\n}\nok 1;\n\nsay \"# FUDGED!\";\n\n"
        );
    }

    #[test]
    fn side_file_parse() {
        let text = "# comment\nS02-types/array.t 42 skip 2 \"needs Rat\"\nS02-types/array.t /is-deeply @a.sort/ todo 'unstable'\nS03/x.t /.Str/g skip \"no Str\"\n";
        let d = parse_side_file(text).unwrap();
        assert_eq!(d.len(), 3);
        assert_eq!(d[0].anchor, Anchor::Line(42));
        assert_eq!(d[0].count, Some(2));
        assert_eq!(d[0].reason, "\"needs Rat\"");
        assert_eq!(
            d[1].anchor,
            Anchor::Text {
                needle: "is-deeply @a.sort".into(),
                all: false
            }
        );
        assert_eq!(d[1].verb, "todo");
        assert_eq!(d[1].count, None);
        assert_eq!(
            d[2].anchor,
            Anchor::Text {
                needle: ".Str".into(),
                all: true
            }
        );
        assert_eq!(d[2].source_line, 4);
    }

    #[test]
    fn side_file_errors() {
        assert!(parse_side_file("f.t 3 frob \"x\"\n")
            .unwrap_err()
            .contains(":1:"));
        assert!(parse_side_file("f.t 3 skip reason\n").is_err());
        assert!(parse_side_file("f.t /open skip \"x\"\n").is_err());
        assert!(parse_side_file("f.t 0 skip \"x\"\n").is_err());
        assert!(parse_side_file("f.t\n").is_err());
    }

    #[test]
    fn inject_then_fudge() {
        let src =
            "use Test;\nplan 3;\nok 1, 'one';\n  is 2, 3, 'two';\nok 3, 'three';\nok 3, 'three';\n";
        let d = parse_side_file(
            "a.t 3 skip \"no one\"\na.t /is 2, 3/ todo \"two is wrong\"\na.t /'three'/g skip 'x'\n",
        )
        .unwrap();
        let refs: Vec<&SideDirective> = d.iter().collect();
        let injected = inject(src, &refs, "microraku").unwrap();
        assert_eq!(
            injected,
            "use Test;\nplan 3;\n#?microraku skip \"no one\"\nok 1, 'one';\n  #?microraku todo \"two is wrong\"\n  is 2, 3, 'two';\n#?microraku skip 'x'\nok 3, 'three';\n#?microraku skip 'x'\nok 3, 'three';\n"
        );
        let out = run(&injected);
        assert!(out.contains("skip(\"no one\", 1); # { ok 1, 'one';"));
        assert!(out.contains("  todo(\"two is wrong\"); is 2, 3, 'two';"));
        assert_eq!(out.matches("skip('x', 1);").count(), 2);
    }

    #[test]
    fn inject_errors() {
        let d = parse_side_file("a.t 10 skip \"x\"\na.t /nothing/ skip \"x\"\n").unwrap();
        assert!(inject("ok 1;\n", &[&d[0]], "microraku")
            .unwrap_err()
            .contains("only 1 lines"));
        assert!(inject("ok 1;\n", &[&d[1]], "microraku")
            .unwrap_err()
            .contains("anchor not found"));
    }
}
