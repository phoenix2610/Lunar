//! Bound the time and captured output of external media tools so a bad file
//! cannot occupy a worker indefinitely.
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

const POLL_INTERVAL: Duration = Duration::from_millis(20);

pub fn quiet(cmd: &mut Command, timeout: Duration) -> bool {
    run(cmd, timeout, None).is_ok()
}

pub fn capture(cmd: &mut Command, timeout: Duration, limit: usize) -> io::Result<Vec<u8>> {
    run(cmd, timeout, Some(limit))
}

fn run(cmd: &mut Command, timeout: Duration, limit: Option<usize>) -> io::Result<Vec<u8>> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(if limit.is_some() { Stdio::piped() } else { Stdio::null() })
        .spawn()?;
    let result = collect(&mut child, timeout, limit);
    if result.is_err() {
        // Do not leave a timed-out tool running or a zombie behind.
        if !matches!(child.try_wait(), Ok(Some(_))) {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    result
}

fn nonblocking(fd: std::os::fd::RawFd) -> io::Result<()> {
    // Only the parent's read end of the pipe is affected.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags == -1 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn collect(child: &mut Child, timeout: Duration, limit: Option<usize>) -> io::Result<Vec<u8>> {
    let mut stdout = child.stdout.take();
    if let Some(pipe) = &stdout {
        nonblocking(pipe.as_raw_fd())?;
    }
    let mut output = Vec::new();
    let mut buf = [0; 8192];
    let start = Instant::now();
    let mut status: Option<ExitStatus> = None;
    loop {
        let remaining = timeout.checked_sub(start.elapsed())
            .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "media tool timed out"))?;
        let mut progress = false;
        if let Some(pipe) = stdout.as_mut() {
            match pipe.read(&mut buf) {
                Ok(0) => stdout = None,
                Ok(n) => {
                    if n > limit.unwrap_or(0).saturating_sub(output.len()) {
                        return Err(io::Error::new(io::ErrorKind::InvalidData, "media tool output exceeds limit"));
                    }
                    output.extend_from_slice(&buf[..n]);
                    progress = true;
                }
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => {}
                Err(e) => return Err(e),
            }
        }
        if status.is_none() {
            status = child.try_wait()?;
        }
        if let Some(exit) = status {
            if !exit.success() {
                return Err(io::Error::other(format!("media tool failed: {exit}")));
            }
            // Drain output even when try_wait() already collected the child.
            if stdout.is_none() {
                return Ok(output);
            }
        }
        if !progress {
            std::thread::sleep(POLL_INTERVAL.min(remaining));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captures_output_up_to_limit() {
        let out = capture(Command::new("printf").arg("hello"), Duration::from_secs(2), 5).unwrap();
        assert_eq!(out, b"hello");
        let empty = capture(&mut Command::new("true"), Duration::from_secs(2), 0).unwrap();
        assert!(empty.is_empty());
    }

    #[test]
    fn rejects_unsuccessful_exit_even_with_output() {
        let err = capture(Command::new("sh").args(["-c", "printf '{}'; exit 1"]), Duration::from_secs(2), 1024).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Other);
        assert!(!quiet(&mut Command::new("false"), Duration::from_secs(2)));
        assert!(quiet(&mut Command::new("true"), Duration::from_secs(2)));
    }

    #[test]
    fn stops_unresponsive_processes() {
        let start = Instant::now();
        let err = capture(Command::new("sleep").arg("30"), Duration::from_millis(100), 1024).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(2));
        assert!(!quiet(Command::new("sleep").arg("30"), Duration::from_millis(100)));
    }

    #[test]
    fn stops_excessive_output() {
        let err = capture(&mut Command::new("yes"), Duration::from_secs(2), 16 * 1024).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn drains_output_larger_than_a_pipe_buffer() {
        let out = capture(Command::new("head").args(["-c", "262144", "/dev/zero"]), Duration::from_secs(3), 262144).unwrap();
        assert_eq!(out.len(), 262144);
        assert!(out.iter().all(|b| *b == 0));
    }
}
