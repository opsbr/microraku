//! Minimum mutator utilisation from a GC interval log (ADR 0015 D9).
//!
//! For a window `w` over the measured span `[0, T]`:
//! `MMU(w) = 1 - max over windows [t, t+w] ⊂ [0, T] of (GC time in the
//! window) / w`. The GC time in a window is piecewise linear in `t`, so its
//! maximum is reached with a window that starts at an interval's start or
//! ends at an interval's end; evaluating those `2n` candidates with prefix
//! sums is exact. `BMU(w)` (bounded MMU, [MC2] §6.4) is the minimum MMU
//! over the grid's windows `w' >= w`: an upper bound on the true BMU.
//!
//! Inputs are the lines a GC trace prints:
//!
//! * tier 1 (`ports/qemu/src/suite.rs`): `# gc-trace KEY span=T entries=N
//!   wrapped=0|1`, then `# gc-interval KEY START END KIND` per collection,
//!   in instructions of virtual time since the program started;
//! * a Raku program (`GC::trace-log`, on the host or a board): `#
//!   gc-interval START END KIND` lines in microseconds, without a key; their
//!   span runs from 0 to the last end unless a `# gc-trace span=T` line (no
//!   key) gives it.
//!
//! A trace whose ring wrapped is incomplete and has no MMU.

/// One GC trace: intervals of GC work in `[0, span]`.
#[derive(Clone, Debug, PartialEq)]
pub struct Trace {
    /// The program's key (`react-blink`, `gc-churn-v6m`), or `trace` for
    /// keyless lines.
    pub key: String,
    /// The measured span, if a `# gc-trace` line gave it.
    pub span: Option<f64>,
    /// The log lost entries (`wrapped=1`).
    pub wrapped: bool,
    /// `(start, end)` of every interval, in input order.
    pub intervals: Vec<(f64, f64)>,
    /// The kind of every interval (`alloc`, `idle`, `sweep`, ...; empty
    /// when the line had none), in input order.
    pub kinds: Vec<String>,
}

impl Trace {
    fn new(key: &str) -> Trace {
        Trace {
            key: key.to_string(),
            span: None,
            wrapped: false,
            intervals: Vec::new(),
            kinds: Vec::new(),
        }
    }

    /// Permille of the collections (every kind but `sweep`, a lazy
    /// sweep's chunks at idle) that ran at idle, rounded down; `None`
    /// without collections or when the trace wrapped.
    pub fn idle_share(&self) -> Option<f64> {
        if self.wrapped {
            return None;
        }
        let collections = self.kinds.iter().filter(|k| *k != "sweep").count();
        let idle = self.kinds.iter().filter(|k| *k == "idle").count();
        (collections > 0).then(|| (idle * 1000 / collections) as f64)
    }

    /// The span MMU is computed over: the given one, else the last end.
    pub fn span(&self) -> f64 {
        self.span
            .unwrap_or_else(|| self.intervals.iter().map(|&(_, e)| e).fold(0.0, f64::max))
    }

    /// GC time in total.
    pub fn gc_time(&self) -> f64 {
        merged(&self.intervals, self.span())
            .iter()
            .map(|&(s, e)| e - s)
            .sum()
    }

    /// `MMU(w)`, or `None` when the trace wrapped or `w` is not inside
    /// `(0, span]`.
    pub fn mmu(&self, w: f64) -> Option<f64> {
        if self.wrapped {
            return None;
        }
        mmu(&self.intervals, self.span(), w)
    }
}

/// Parses every GC trace in `text` (see the module documentation), in the
/// order their keys first appear.
pub fn parse(text: &str) -> Vec<Trace> {
    let mut out: Vec<Trace> = Vec::new();
    fn get<'a>(out: &'a mut Vec<Trace>, key: &str) -> &'a mut Trace {
        if let Some(i) = out.iter().position(|t| t.key == key) {
            return &mut out[i];
        }
        out.push(Trace::new(key));
        out.last_mut().expect("pushed")
    }
    for line in text.lines() {
        let Some(rest) = line.trim_start().strip_prefix('#') else {
            continue;
        };
        let mut it = rest.split_whitespace().peekable();
        match it.next() {
            Some("gc-trace") => {
                let key = match it.peek() {
                    Some(k) if !k.contains('=') => it.next().unwrap_or("trace"),
                    _ => "trace",
                };
                let t = get(&mut out, key);
                for kv in it {
                    match kv.split_once('=') {
                        Some(("span", v)) => t.span = v.parse().ok(),
                        Some(("wrapped", v)) => t.wrapped = v != "0",
                        _ => {}
                    }
                }
            }
            Some("gc-interval") => {
                let fields: Vec<&str> = it.collect();
                let (key, nums) = match fields.first() {
                    Some(f) if f.parse::<f64>().is_err() => (*f, &fields[1..]),
                    _ => ("trace", &fields[..]),
                };
                let (Some(s), Some(e)) = (
                    nums.first().and_then(|v| v.parse::<f64>().ok()),
                    nums.get(1).and_then(|v| v.parse::<f64>().ok()),
                ) else {
                    continue;
                };
                let t = get(&mut out, key);
                t.intervals.push((s, e.max(s)));
                t.kinds
                    .push(nums.get(2).map_or(String::new(), |k| k.to_string()));
            }
            _ => {}
        }
    }
    out
}

/// The intervals clipped to `[0, span]`, sorted and with overlaps merged.
fn merged(intervals: &[(f64, f64)], span: f64) -> Vec<(f64, f64)> {
    let mut v: Vec<(f64, f64)> = intervals
        .iter()
        .map(|&(s, e)| (s.clamp(0.0, span), e.clamp(0.0, span)))
        .filter(|&(s, e)| e > s)
        .collect();
    v.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: Vec<(f64, f64)> = Vec::with_capacity(v.len());
    for (s, e) in v {
        match out.last_mut() {
            Some(last) if s <= last.1 => last.1 = last.1.max(e),
            _ => out.push((s, e)),
        }
    }
    out
}

/// `MMU(w)` of `intervals` over `[0, span]` (see the module
/// documentation); `None` unless `0 < w <= span`.
pub fn mmu(intervals: &[(f64, f64)], span: f64, w: f64) -> Option<f64> {
    if !(w > 0.0 && w <= span) {
        return None;
    }
    let iv = merged(intervals, span);
    // prefix[i]: GC time of the first i intervals.
    let mut prefix = vec![0.0];
    for &(s, e) in &iv {
        prefix.push(prefix.last().copied().unwrap_or(0.0) + (e - s));
    }
    // GC time in [0, x].
    let upto = |x: f64| -> f64 {
        // Intervals starting at or before x.
        let k = iv.partition_point(|&(s, _)| s <= x);
        if k == 0 {
            return 0.0;
        }
        let (s, e) = iv[k - 1];
        prefix[k - 1] + (x.min(e) - s)
    };
    let mut worst: f64 = 0.0;
    for &(s, e) in &iv {
        for t in [s, e - w] {
            let t = t.clamp(0.0, span - w);
            worst = worst.max(upto(t + w) - upto(t));
        }
    }
    Some((1.0 - worst / w).clamp(0.0, 1.0))
}

/// The windows `xtask mmu` prints: 1, 2 and 5 times the powers of ten from
/// 10 up to the span.
pub fn grid(span: f64) -> Vec<f64> {
    let mut out = Vec::new();
    let mut p = 10.0;
    while p <= span {
        for m in [1.0, 2.0, 5.0] {
            let w = p * m;
            if w <= span {
                out.push(w);
            }
        }
        p *= 10.0;
    }
    out
}

/// The `xtask mmu` report of one trace: its span, GC share, and MMU and BMU
/// on the grid.
pub fn report(t: &Trace) -> String {
    let span = t.span();
    let mut out = format!(
        "# {}: span {} gc {} ({:.1}%) intervals {}{}\n",
        t.key,
        span,
        t.gc_time(),
        if span > 0.0 {
            100.0 * t.gc_time() / span
        } else {
            0.0
        },
        t.intervals.len(),
        if t.wrapped {
            " WRAPPED: incomplete, no MMU"
        } else {
            ""
        }
    );
    if t.wrapped {
        return out;
    }
    let g = grid(span);
    let m: Vec<f64> = g.iter().map(|&w| t.mmu(w).unwrap_or(0.0)).collect();
    out.push_str(&format!("{:>14} {:>8} {:>8}\n", "window", "mmu", "bmu"));
    for (i, w) in g.iter().enumerate() {
        let bmu = m[i..].iter().copied().fold(1.0, f64::min);
        out.push_str(&format!("{:>14} {:>8.3} {:>8.3}\n", w, m[i], bmu));
    }
    out
}

/// The tier-1 programs whose MMU is a budget (ADR 0015 D9): the GC loads.
/// The others' traces (`gc-boot`: one collection) are printed, not
/// budgeted.
pub const MMU_PROGRAMS: &[&str] = &["react-blink", "gc-churn"];

/// The tier-1 program whose share of collections made at idle is budgeted
/// (`qemu.gc-idle-idle-share[-v6m]_min`).
pub const IDLE_PROGRAM: &str = "gc-idle";

/// `KEY-mmu-1m_min` in `[qemu]` for the complete tier-1 traces of
/// [`MMU_PROGRAMS`]: MMU at 1M instructions in permille, rounded down (a
/// minimum; ADR 0015 D9). A `-v6m` key keeps the lane suffix last before
/// `_min`: `react-blink-mmu-1m-v6m_min`.
pub fn budget_measurements(text: &str) -> Vec<crate::budgets::Measurement> {
    let mut out = Vec::new();
    for t in parse(text) {
        let (base, lane) = match t.key.strip_suffix("-v6m") {
            Some(b) => (b, "-v6m"),
            None => (t.key.as_str(), ""),
        };
        if base == IDLE_PROGRAM {
            // ADR 0015 D9: the share of t/qemu/gc-idle.raku's collections
            // made at idle, a minimum.
            let key = format!("qemu.{base}-idle-share{lane}_min");
            match t.idle_share() {
                Some(p) => out.push(crate::budgets::Measurement::value(&key, p, "")),
                None => out.push(crate::budgets::Measurement::missing(
                    &key,
                    "no collections, or the GC trace wrapped",
                )),
            }
        }
        if t.span.is_none() || !MMU_PROGRAMS.contains(&base) {
            continue;
        }
        let key = format!("qemu.{base}-mmu-1m{lane}_min");
        match t.mmu(1e6) {
            Some(m) => out.push(crate::budgets::Measurement::value(
                &key,
                (m * 1000.0).floor(),
                "",
            )),
            None if t.wrapped => out.push(crate::budgets::Measurement::missing(
                &key,
                "the GC trace wrapped",
            )),
            None => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn mmu_of_one_pause() {
        // One 2-unit pause in a span of 10.
        let iv = [(4.0, 6.0)];
        assert!(close(mmu(&iv, 10.0, 2.0).unwrap(), 0.0));
        assert!(close(mmu(&iv, 10.0, 1.0).unwrap(), 0.0));
        assert!(close(mmu(&iv, 10.0, 4.0).unwrap(), 0.5));
        assert!(close(mmu(&iv, 10.0, 10.0).unwrap(), 0.8));
        assert_eq!(mmu(&iv, 10.0, 11.0), None);
        assert_eq!(mmu(&iv, 10.0, 0.0), None);
        // No GC: full utilisation.
        assert!(close(mmu(&[], 10.0, 5.0).unwrap(), 1.0));
    }

    #[test]
    fn mmu_windows_at_the_edges_and_merged_overlaps() {
        // Pauses at both ends: a window may not leave [0, span].
        let iv = [(0.0, 1.0), (9.0, 10.0)];
        assert!(close(mmu(&iv, 10.0, 2.0).unwrap(), 0.5));
        assert!(close(mmu(&iv, 10.0, 10.0).unwrap(), 0.8));
        // Two close pauses: the best window holds both.
        let iv = [(2.0, 3.0), (4.0, 5.0)];
        assert!(close(mmu(&iv, 10.0, 3.0).unwrap(), 1.0 / 3.0));
        // Overlapping intervals count once.
        let iv = [(2.0, 4.0), (3.0, 5.0)];
        assert!(close(mmu(&iv, 10.0, 10.0).unwrap(), 0.7));
    }

    #[test]
    fn mmu_matches_brute_force() {
        let iv = [
            (3.0, 3.5),
            (7.0, 9.0),
            (12.0, 12.25),
            (13.0, 16.0),
            (30.0, 31.0),
        ];
        let span = 40.0;
        for w in [0.5, 1.0, 2.5, 4.0, 7.0, 10.0, 25.0, 40.0] {
            let mut worst: f64 = 0.0;
            let mut t = 0.0;
            while t + w <= span + 1e-12 {
                let gc: f64 = iv
                    .iter()
                    .map(|&(s, e): &(f64, f64)| (e.min(t + w) - s.max(t)).max(0.0))
                    .sum();
                worst = worst.max(gc);
                t += 0.125;
            }
            let want = 1.0 - worst / w;
            assert!(close(mmu(&iv, span, w).unwrap(), want), "w={w}");
        }
    }

    #[test]
    fn parses_tier1_and_keyless_lines() {
        let text = "ok 8 - t/qemu/gc-churn.raku\n\
                    # gc-trace gc-churn span=4000000 entries=2 wrapped=0\n\
                    # gc-interval gc-churn 1000000 1500000 alloc\n\
                    # gc-interval gc-churn 3000000 3100000 alloc\n\
                    # gc-trace react-blink-v6m span=100 entries=9 wrapped=1\n\
                    # gc-trace gc-boot span=2000000 entries=0 wrapped=0\n\
                    # gc-interval 10 20 explicit\n\
                    # gc-interval 50 60 alloc\n";
        let t = parse(text);
        assert_eq!(t.len(), 4);
        assert_eq!(t[0].key, "gc-churn");
        assert_eq!(t[0].span, Some(4e6));
        assert_eq!(t[0].intervals, vec![(1e6, 1.5e6), (3e6, 3.1e6)]);
        assert!(close(t[0].mmu(1e6).unwrap(), 0.5));
        assert!(t[1].wrapped && t[1].mmu(10.0).is_none());
        assert_eq!(t[3].key, "trace");
        assert_eq!(t[3].span(), 60.0);
        assert!(close(t[3].mmu(20.0).unwrap(), 0.5));
        let m = budget_measurements(text);
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].key, "qemu.gc-churn-mmu-1m_min");
        assert_eq!(m[0].value, Some(500.0));
        assert_eq!(m[1].key, "qemu.react-blink-mmu-1m-v6m_min");
        assert_eq!(m[1].value, None);
        assert!(report(&t[0]).contains("window"));
        assert_eq!(grid(250.0), vec![10.0, 20.0, 50.0, 100.0, 200.0]);
    }

    #[test]
    fn idle_share_of_gc_idle() {
        // Sweep intervals are not collections; 2 of 3 collections at idle.
        let text = "# gc-trace gc-idle span=9000 entries=5 wrapped=0\n\
                    # gc-interval gc-idle 100 200 alloc\n\
                    # gc-interval gc-idle 1000 1100 idle\n\
                    # gc-interval gc-idle 1100 1150 sweep\n\
                    # gc-interval gc-idle 5000 5100 idle\n\
                    # gc-interval gc-idle 5100 5150 sweep\n\
                    # gc-trace gc-idle-v6m span=9000 entries=0 wrapped=0\n";
        let t = parse(text);
        assert_eq!(t[0].kinds[1], "idle");
        assert_eq!(t[0].idle_share(), Some(666.0));
        let m = budget_measurements(text);
        assert_eq!(m[0].key, "qemu.gc-idle-idle-share_min");
        assert_eq!(m[0].value, Some(666.0));
        assert_eq!(m[1].key, "qemu.gc-idle-idle-share-v6m_min");
        assert_eq!(m[1].value, None);
    }
}
