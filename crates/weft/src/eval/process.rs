//! Running harness CLIs and case scripts with a timeout, as execa did with
//! `reject: false`: a failure is an exit code, never an error.

use std::io::Read;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

pub struct Finished {
    /// None when the process was killed (timeout or signal).
    pub code: Option<i32>,
    pub stdout: String,
}

/// Run `cmd` to completion, killing it after `timeout`, and capture its stdout.
pub fn run(cmd: &mut Command, timeout: Duration) -> std::io::Result<Finished> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.spawn()?;
    // Read concurrently, so a chatty process can't block on a full pipe.
    let pipe = child.stdout.take();
    let stdout = thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        String::from_utf8_lossy(&bytes).into_owned()
    });
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if start.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        thread::sleep(Duration::from_millis(5));
    };
    Ok(Finished {
        code: status.and_then(|s| s.code()),
        stdout: stdout.join().unwrap_or_default(),
    })
}

/// Run a case's `setup`/`verify`/`cleanup` script with `bash -lc` in `cwd`; its exit
/// code, or 1 when it couldn't run or was killed.
pub fn sh(script: &str, cwd: &str, timeout: Duration) -> i32 {
    run(
        Command::new("bash").args(["-lc", script]).current_dir(cwd),
        timeout,
    )
    .ok()
    .and_then(|f| f.code)
    .unwrap_or(1)
}
