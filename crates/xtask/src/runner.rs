//! Running child processes with a timeout and captured output.

use std::io::{self, Read};
use std::process::{Child, Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// Captured output is truncated beyond this many bytes per stream (the rest is
/// read and discarded so the child never blocks on a full pipe).
pub const MAX_CAPTURE: usize = 4 << 20;

/// Result of running a process.
#[derive(Clone, Debug, Default)]
pub struct Output {
    /// Exit code; `None` if killed by a signal, timed out or failed to spawn.
    pub status: Option<i32>,
    /// Stdout (or the merged stream when run with [`run_merged`]).
    pub stdout: String,
    /// Stderr (empty when merged).
    pub stderr: String,
    /// The process was killed after the timeout.
    pub timed_out: bool,
    /// Wall-clock run time.
    pub duration: Duration,
    /// The process could not be started.
    pub spawn_error: Option<String>,
}

impl Output {
    /// True if the process exited with status 0.
    pub fn success(&self) -> bool {
        self.status == Some(0)
    }

    /// Short human description of how the process ended, for failure lines.
    pub fn describe_exit(&self) -> String {
        if let Some(e) = &self.spawn_error {
            format!("could not run: {e}")
        } else if self.timed_out {
            format!("timed out after {:.0}s", self.duration.as_secs_f64())
        } else {
            match self.status {
                Some(c) => format!("exit {c}"),
                None => "killed by signal".to_string(),
            }
        }
    }
}

/// Runs `cmd` with stdout and stderr merged into one stream (interleaved in
/// the order written), stdin from `/dev/null`, killing it after `timeout`.
pub fn run_merged(mut cmd: Command, timeout: Duration) -> Output {
    let start = Instant::now();
    let (reader, writer) = match io::pipe() {
        Ok(p) => p,
        Err(e) => return spawn_failed(e, start),
    };
    let writer2 = match writer.try_clone() {
        Ok(w) => w,
        Err(e) => return spawn_failed(e, start),
    };
    cmd.stdin(Stdio::null()).stdout(writer).stderr(writer2);
    let spawned = spawn_retrying(&mut cmd);
    // The Command owns the parent's copies of the pipe's write end; drop it
    // so the reader sees EOF when the child exits.
    drop(cmd);
    let child = match spawned {
        Ok(c) => c,
        Err(e) => return spawn_failed(e, start),
    };
    let (tx, rx) = mpsc::channel();
    let buf = Capture::default();
    spawn_reader(reader, buf.clone(), tx);
    let (status, timed_out) = wait_or_kill(child, &rx, 1, timeout);
    Output {
        status,
        stdout: buf.take(),
        stderr: String::new(),
        timed_out,
        duration: start.elapsed(),
        spawn_error: None,
    }
}

/// Runs `cmd` capturing stdout and stderr separately, stdin from
/// `/dev/null`, killing it after `timeout`.
pub fn run_split(mut cmd: Command, timeout: Duration) -> Output {
    let start = Instant::now();
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match spawn_retrying(&mut cmd) {
        Ok(c) => c,
        Err(e) => return spawn_failed(e, start),
    };
    let out_pipe = child.stdout.take().expect("piped stdout");
    let err_pipe = child.stderr.take().expect("piped stderr");
    let (tx, rx) = mpsc::channel();
    let (out_buf, err_buf) = (Capture::default(), Capture::default());
    spawn_reader(out_pipe, out_buf.clone(), tx.clone());
    spawn_reader(err_pipe, err_buf.clone(), tx);
    let (status, timed_out) = wait_or_kill(child, &rx, 2, timeout);
    Output {
        status,
        stdout: out_buf.take(),
        stderr: err_buf.take(),
        timed_out,
        duration: start.elapsed(),
        spawn_error: None,
    }
}

/// Output shared between a reader thread and the caller, so partial output
/// survives a timeout even if a grandchild keeps the pipe open.
#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);

impl Capture {
    fn take(&self) -> String {
        let buf = std::mem::take(&mut *self.0.lock().unwrap_or_else(|e| e.into_inner()));
        String::from_utf8_lossy(&buf).into_owned()
    }
}

fn spawn_reader(mut r: impl Read + Send + 'static, buf: Capture, done: mpsc::Sender<()>) {
    thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        loop {
            match r.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    let mut b = buf.0.lock().unwrap_or_else(|e| e.into_inner());
                    let room = MAX_CAPTURE.saturating_sub(b.len());
                    b.extend_from_slice(&chunk[..n.min(room)]);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        let _ = done.send(());
    });
}

/// Waits until `readers` reader threads saw EOF (the child closed its
/// output) or the timeout passes; on timeout kills the child. Returns the
/// exit code (`None` on timeout or signal) and whether it timed out.
fn wait_or_kill(
    mut child: Child,
    rx: &mpsc::Receiver<()>,
    readers: usize,
    timeout: Duration,
) -> (Option<i32>, bool) {
    let deadline = Instant::now() + timeout;
    let mut done = 0;
    while done < readers {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(()) => done += 1,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let _ = child.kill();
                let _ = child.wait();
                // Give the readers a moment to drain what is left; a
                // grandchild holding the pipe open must not hang us.
                let grace = Instant::now() + Duration::from_millis(500);
                while done < readers {
                    let left = grace.saturating_duration_since(Instant::now());
                    if rx.recv_timeout(left).is_err() {
                        break;
                    }
                    done += 1;
                }
                return (None, true);
            }
        }
    }
    (child.wait().ok().and_then(|s| s.code()), false)
}

/// Spawns, retrying briefly on ETXTBSY ("text file busy"): an executable that
/// was just written (a fresh build, a test script) can still be open for
/// writing in a child forked concurrently by another thread.
fn spawn_retrying(cmd: &mut Command) -> io::Result<Child> {
    const ETXTBSY: i32 = 26;
    let mut attempts = 0;
    loop {
        match cmd.spawn() {
            Err(e) if e.raw_os_error() == Some(ETXTBSY) && attempts < 20 => {
                attempts += 1;
                thread::sleep(Duration::from_millis(10 * attempts));
            }
            r => return r,
        }
    }
}

fn spawn_failed(e: io::Error, start: Instant) -> Output {
    Output {
        spawn_error: Some(e.to_string()),
        duration: start.elapsed(),
        ..Output::default()
    }
}

/// Runs up to `jobs` worker threads over `items`, calling `f` on each;
/// results come back in input order.
pub fn parallel_map<T: Sync, R: Send>(
    items: &[T],
    jobs: usize,
    f: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<Option<R>>> = Mutex::new((0..items.len()).map(|_| None).collect());
    thread::scope(|s| {
        for _ in 0..jobs.max(1).min(items.len().max(1)) {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= items.len() {
                    break;
                }
                let r = f(&items[i]);
                results.lock().unwrap()[i] = Some(r);
            });
        }
    });
    results
        .into_inner()
        .unwrap()
        .into_iter()
        .map(|r| r.expect("every item processed"))
        .collect()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn sh(script: &str) -> Command {
        let mut c = Command::new("sh");
        c.arg("-c").arg(script);
        c
    }

    #[test]
    fn merged_preserves_order() {
        let out = run_merged(
            sh("echo a; echo b >&2; echo c; exit 3"),
            Duration::from_secs(10),
        );
        assert_eq!(out.stdout, "a\nb\nc\n");
        assert_eq!(out.status, Some(3));
        assert!(!out.timed_out);
        assert_eq!(out.describe_exit(), "exit 3");
    }

    #[test]
    fn split_streams() {
        let out = run_split(sh("echo out; echo err >&2"), Duration::from_secs(10));
        assert_eq!(out.stdout, "out\n");
        assert_eq!(out.stderr, "err\n");
        assert!(out.success());
    }

    #[test]
    fn timeout_kills() {
        let out = run_merged(sh("echo start; exec sleep 30"), Duration::from_millis(300));
        assert!(out.timed_out);
        assert_eq!(out.stdout, "start\n");
        assert!(out.duration < Duration::from_secs(10));
        let out = run_split(sh("exec sleep 30"), Duration::from_millis(300));
        assert!(out.timed_out);
        assert!(out.describe_exit().starts_with("timed out"));
    }

    #[test]
    fn timeout_with_grandchild_holding_pipe() {
        // The shell is killed but `sleep` keeps the pipe open.
        let out = run_merged(sh("echo start; sleep 30; true"), Duration::from_millis(300));
        assert!(out.timed_out);
        assert_eq!(out.stdout, "start\n");
        assert!(out.duration < Duration::from_secs(10));
    }

    #[test]
    fn spawn_error() {
        let out = run_merged(
            Command::new("/nonexistent/xtask-binary"),
            Duration::from_secs(1),
        );
        assert!(out.spawn_error.is_some());
        assert!(!out.success());
    }

    #[test]
    fn parallel_map_keeps_order() {
        let items: Vec<u32> = (0..50).collect();
        let out = parallel_map(&items, 4, |x| x * 2);
        assert_eq!(out, items.iter().map(|x| x * 2).collect::<Vec<_>>());
        assert!(parallel_map(&Vec::<u32>::new(), 4, |x| *x).is_empty());
    }
}
