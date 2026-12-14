//! Run a child process with stdout and stderr merged into one ordered stream.

use anyhow::{Context, Result};
use std::io::Read;
use std::process::{Command, Stdio};
use std::time::Instant;

pub struct RunResult {
    pub output: Vec<u8>,
    pub exit: i32,
    pub millis: u64,
}

/// Keep the first and last halves of `cap` bytes when output exceeds it.
struct Capture {
    cap: usize,
    head: Vec<u8>,
    tail: Vec<u8>,
    dropped: u64,
}

impl Capture {
    fn new(cap: usize) -> Self {
        Self {
            cap,
            head: Vec::new(),
            tail: Vec::new(),
            dropped: 0,
        }
    }

    fn push(&mut self, chunk: &[u8]) {
        let half = self.cap / 2;
        let mut chunk = chunk;
        if self.head.len() < half {
            let take = (half - self.head.len()).min(chunk.len());
            self.head.extend_from_slice(&chunk[..take]);
            chunk = &chunk[take..];
        }
        if chunk.is_empty() {
            return;
        }
        self.tail.extend_from_slice(chunk);
        if self.tail.len() > half * 2 {
            let excess = self.tail.len() - half;
            self.tail.drain(..excess);
            self.dropped += excess as u64;
        }
    }

    fn finish(mut self) -> (Vec<u8>, u64) {
        let half = self.cap / 2;
        if self.tail.len() > half {
            let excess = self.tail.len() - half;
            self.tail.drain(..excess);
            self.dropped += excess as u64;
        }
        let mut out = self.head;
        if self.dropped > 0 {
            out.extend_from_slice(
                format!("\n... [{} bytes not captured] ...\n", self.dropped).as_bytes(),
            );
        }
        out.extend_from_slice(&self.tail);
        (out, self.dropped)
    }
}

#[cfg(unix)]
fn exit_code(status: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status
        .code()
        .or_else(|| status.signal().map(|s| 128 + s))
        .unwrap_or(1)
}

#[cfg(not(unix))]
fn exit_code(status: std::process::ExitStatus) -> i32 {
    status.code().unwrap_or(1)
}

fn base_command(argv: &[String]) -> Command {
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]);
    // Make tools emit plain text unless the user already chose otherwise.
    for (k, v) in [("NO_COLOR", "1"), ("CARGO_TERM_COLOR", "never")] {
        if std::env::var_os(k).is_none() {
            cmd.env(k, v);
        }
    }
    cmd.env("TURNWISE_ACTIVE", "1");
    cmd
}

/// Map a spawn failure to a shell-style exit code and message.
pub fn spawn_error(argv0: &str, e: &std::io::Error) -> (i32, String) {
    match e.kind() {
        std::io::ErrorKind::NotFound => (127, format!("turnwise: command not found: {argv0}")),
        std::io::ErrorKind::PermissionDenied => {
            (126, format!("turnwise: permission denied: {argv0}"))
        }
        _ => (126, format!("turnwise: cannot run {argv0}: {e}")),
    }
}

/// Run `argv` capturing merged output (up to `cap_bytes`).
pub fn run_captured(
    argv: &[String],
    cap_bytes: usize,
) -> Result<std::result::Result<RunResult, (i32, String)>> {
    let start = Instant::now();
    let (mut reader, writer) = os_pipe::pipe().context("creating pipe")?;
    let writer2 = writer.try_clone().context("cloning pipe")?;

    let mut cmd = base_command(argv);
    cmd.stdin(Stdio::inherit()).stdout(writer).stderr(writer2);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return Ok(Err(spawn_error(&argv[0], &e))),
    };
    // The parent must drop its copies of the write end or the read never ends.
    drop(cmd);

    let mut cap = Capture::new(cap_bytes.max(1024));
    let mut buf = [0u8; 64 * 1024];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => cap.push(&buf[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    let status = child.wait().context("waiting for child")?;
    let (output, _) = cap.finish();
    Ok(Ok(RunResult {
        output,
        exit: exit_code(status),
        millis: start.elapsed().as_millis() as u64,
    }))
}

/// Run with inherited stdio (raw mode and nested invocations).
pub fn run_inherited(argv: &[String]) -> Result<i32> {
    let mut cmd = base_command(argv);
    match cmd.status() {
        Ok(s) => Ok(exit_code(s)),
        Err(e) => {
            let (code, msg) = spawn_error(&argv[0], &e);
            eprintln!("{msg}");
            Ok(code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn sh(script: &str) -> Vec<String> {
        vec!["sh".into(), "-c".into(), script.into()]
    }

    #[cfg(unix)]
    #[test]
    fn merges_streams_in_order_and_returns_exit_code() {
        let r = run_captured(&sh("echo out1; echo err1 >&2; echo out2; exit 3"), 1 << 20)
            .unwrap()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&r.output), "out1\nerr1\nout2\n");
        assert_eq!(r.exit, 3);
    }

    #[cfg(unix)]
    #[test]
    fn caps_huge_output_keeping_head_and_tail() {
        let r = run_captured(&sh("seq 1 200000"), 64 * 1024)
            .unwrap()
            .unwrap();
        let s = String::from_utf8_lossy(&r.output);
        assert!(s.starts_with("1\n2\n"));
        assert!(s.trim_end().ends_with("200000"));
        assert!(s.contains("bytes not captured"));
        assert!(r.output.len() < 80 * 1024);
    }

    #[test]
    fn missing_command_maps_to_127() {
        let r = run_captured(&["definitely-not-a-real-command-xyz".into()], 1024).unwrap();
        let (code, msg) = r.err().unwrap();
        assert_eq!(code, 127);
        assert!(msg.contains("command not found"));
    }

    #[cfg(unix)]
    #[test]
    fn signal_exit_is_128_plus_signal() {
        let r = run_captured(&sh("kill -TERM $$"), 1024).unwrap().unwrap();
        assert_eq!(r.exit, 128 + 15);
    }
}
