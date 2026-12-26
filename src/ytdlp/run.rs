//! One way to run yt-dlp (and the other programs Simmer only asks for their version): no shell,
//! stdin closed, its own process group, stdout and stderr read with a cap, inside one time limit.
//!
//! * The program leads a process group of its own (`process_group(0)`), and the whole group is
//!   killed when the run ends: after a normal exit (a child it left running could hold the pipes
//!   open), on the time limit, and when the caller gives up the run (the future is dropped). So a
//!   program that starts helpers (yt-dlp starts its JavaScript runtime) leaves nothing behind.
//! * Both pipes are read while the program runs, so a full pipe never blocks it; at most `cap`
//!   bytes of each are kept and the rest is read and thrown away.
//! * The caller sets the program, its arguments and its environment ([`super::program_env`]).

use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};

/// After the program has exited, how long its output is still read (whatever it left running is
/// killed first, so this is a safety net only).
const PIPE_GRACE: Duration = Duration::from_secs(2);

/// How a run ended within its time limit.
#[derive(Debug)]
pub struct Finished {
    pub status: std::io::Result<ExitStatus>,
    /// At most the cap of the run.
    pub stdout: Vec<u8>,
    /// At most the cap of the run.
    pub stderr: Vec<u8>,
}

/// Why a run gave no [`Finished`].
#[derive(Debug)]
pub enum RunError {
    /// The program could not be started.
    Spawn(std::io::Error),
    /// It did not end within the time limit; its whole group was killed.
    TimedOut,
}

/// Read all of `r` into `kept`, keeping at most `cap` bytes (the rest is drained so the child never
/// blocks); what was read so far survives when the read is abandoned.
async fn read_capped_into<R: AsyncRead + Unpin>(mut r: R, cap: usize, kept: &mut Vec<u8>) {
    let mut buf = [0u8; 16 * 1024];
    loop {
        match r.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let room = cap.saturating_sub(kept.len());
                kept.extend_from_slice(&buf[..n.min(room)]);
            }
        }
    }
}

/// Kills the program's whole process group (the program and every program it started) when
/// dropped, or before with [`GroupKill::kill`].
struct GroupKill(Option<i32>);

impl GroupKill {
    fn kill(&mut self) {
        #[cfg(unix)]
        if let Some(pgid) = self.0.take().filter(|p| *p > 1) {
            // SAFETY: killpg only sends a signal; the group is the one the program was started
            // in (`process_group(0)`: its ID is the program's PID). A group that is already gone
            // gives ESRCH, which is ignored.
            unsafe {
                libc::killpg(pgid, libc::SIGKILL);
            }
        }
        #[cfg(not(unix))]
        {
            self.0 = None;
        }
    }
}

impl Drop for GroupKill {
    fn drop(&mut self) {
        self.kill();
    }
}

async fn spawn(cmd: &mut tokio::process::Command) -> std::io::Result<tokio::process::Child> {
    // ETXTBSY: the program file was just written and another thread's fork still holds it
    // open; this clears within milliseconds.
    let mut tries = 0;
    loop {
        match cmd.spawn() {
            Err(e) if e.raw_os_error() == Some(libc::ETXTBSY) && tries < 5 => {
                tries += 1;
                tokio::time::sleep(Duration::from_millis(20 * tries)).await;
            }
            r => return r,
        }
    }
}

/// Run `cmd` (program, arguments, environment and directory set by the caller) under the rules
/// of this module: stdin closed, its own process group killed when the run ends, at most `cap`
/// bytes of stdout and of stderr kept, everything inside `timeout`.
pub async fn run_capped(cmd: &mut tokio::process::Command, timeout: Duration, cap: usize) -> Result<Finished, RunError> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = spawn(cmd).await.map_err(RunError::Spawn)?;
    let mut group = GroupKill(child.id().and_then(|p| i32::try_from(p).ok()));
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let mut out_buf: Vec<u8> = vec![];
    let mut err_buf: Vec<u8> = vec![];
    let res = {
        let out = async {
            if let Some(o) = stdout {
                read_capped_into(o, cap, &mut out_buf).await;
            }
        };
        let err = async {
            if let Some(e) = stderr {
                read_capped_into(e, cap, &mut err_buf).await;
            }
        };
        tokio::pin!(out, err);
        let (mut out_done, mut err_done) = (false, false);
        let run = async {
            // read both pipes while waiting, so a full pipe never blocks the program
            let status = loop {
                tokio::select! {
                    st = child.wait() => break st,
                    _ = &mut out, if !out_done => out_done = true,
                    _ = &mut err, if !err_done => err_done = true,
                }
            };
            // it has exited: end whatever it left running (it could hold the pipes open), then
            // take the rest of the output, but never wait long for it
            group.kill();
            let _ = tokio::time::timeout(PIPE_GRACE, async {
                if !out_done {
                    (&mut out).await;
                }
                if !err_done {
                    (&mut err).await;
                }
            })
            .await;
            status
        };
        tokio::time::timeout(timeout, run).await
    };
    match res {
        Ok(status) => Ok(Finished { status, stdout: out_buf, stderr: err_buf }),
        Err(_) => {
            group.kill();
            let _ = child.start_kill();
            let _ = child.wait().await;
            Err(RunError::TimedOut)
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::path::Path;

    fn sh(script: &str) -> tokio::process::Command {
        let mut c = tokio::process::Command::new("/bin/sh");
        c.arg("-c").arg(script);
        c
    }

    /// Is the process gone (or a zombie nobody reaped)?
    fn dead(pid: &str) -> bool {
        match std::fs::read_to_string(format!("/proc/{}/stat", pid.trim())) {
            Err(_) => true,
            Ok(stat) => stat.rsplit(')').next().unwrap_or("").trim_start().starts_with(['Z', 'X']),
        }
    }

    /// Up to 50 looks, 50 ms apart: the kill is asynchronous, the count of looks is what matters.
    async fn wait_dead(pid: &str) -> bool {
        for _ in 0..50 {
            if dead(pid) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }

    fn read_pid(p: &Path) -> String {
        std::fs::read_to_string(p).unwrap().trim().to_string()
    }

    #[tokio::test]
    async fn a_hanging_program_and_the_child_it_started_are_both_killed() {
        let dir = tempfile::tempdir().unwrap();
        let pids = dir.path().join("pids");
        let mut cmd = sh(&format!("sleep 300 & echo $! > '{p}.child'; echo $$ > '{p}.self'; sleep 300", p = pids.display()));
        let r = run_capped(&mut cmd, Duration::from_secs(1), 1024).await;
        assert!(matches!(r, Err(RunError::TimedOut)), "{r:?}");
        let child = read_pid(&dir.path().join("pids.child"));
        let me = read_pid(&dir.path().join("pids.self"));
        assert!(wait_dead(&me).await, "the program {me} is still running");
        assert!(wait_dead(&child).await, "the child {child} it started is still running");
    }

    #[tokio::test]
    async fn a_child_left_running_after_a_normal_exit_is_killed() {
        let dir = tempfile::tempdir().unwrap();
        let pid = dir.path().join("pid");
        let mut cmd = sh(&format!("sleep 300 & echo $! > '{}'; echo done", pid.display()));
        let r = run_capped(&mut cmd, Duration::from_secs(60), 1024).await.unwrap();
        assert!(r.status.unwrap().success());
        assert_eq!(r.stdout, b"done\n");
        let child = read_pid(&pid);
        assert!(wait_dead(&child).await, "the left-over child {child} is still running");
    }

    #[tokio::test]
    async fn output_is_cut_at_the_cap_and_the_rest_is_drained() {
        // 1 MiB on each pipe, far more than a pipe holds: the program is never blocked
        let mut cmd = sh("head -c 1048576 /dev/zero; head -c 1048576 /dev/zero >&2; echo end >&2");
        let r = run_capped(&mut cmd, Duration::from_secs(60), 1000).await.unwrap();
        assert!(r.status.unwrap().success());
        assert_eq!((r.stdout.len(), r.stderr.len()), (1000, 1000));
        let small = run_capped(&mut sh("printf 12345"), Duration::from_secs(60), 1000).await.unwrap();
        assert_eq!(small.stdout, b"12345");
    }

    #[tokio::test]
    async fn a_missing_program_is_a_spawn_error() {
        let mut cmd = tokio::process::Command::new("/nonexistent/program");
        assert!(matches!(run_capped(&mut cmd, Duration::from_secs(5), 10).await, Err(RunError::Spawn(_))));
    }
}
