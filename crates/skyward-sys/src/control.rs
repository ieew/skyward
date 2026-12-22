use anyhow::{bail, Context, Result};
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::time::{Duration, Instant};

/// Where init says which descriptor holds the socket it made for the
/// recovery service.
const SOCKET_ENV: &str = "ANDROID_SOCKET_recovery";

/// How long a program that connected has to send its byte.
const READ_TIMEOUT: Duration = Duration::from_secs(1);

/// What a program asks of the recovery over its socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    /// adbd, for `adb reboot fastboot`.
    Fastboot,
    /// fastbootd, for `fastboot reboot recovery`.
    Recovery,
}

impl Request {
    fn parse(byte: u8) -> Result<Request> {
        Ok(match byte {
            b'f' => Request::Fastboot,
            b'r' => Request::Recovery,
            _ => bail!("the recovery socket got {byte:#04x}, which asks for nothing"),
        })
    }
}

/// The socket init makes for the recovery service: adbd and fastbootd each
/// connect and write one byte, to have the recovery go over to fastboot or
/// come back from it.
pub struct Control {
    listener: UnixListener,
    pending: Vec<Pending>,
}

/// A program that connected for a request and has not sent its byte yet.
struct Pending {
    stream: UnixStream,
    since: Instant,
}

impl Control {
    /// The socket init handed this process, listening; none when the
    /// process was not started by init as the recovery service.
    pub fn open() -> Result<Option<Control>> {
        let Ok(var) = std::env::var(SOCKET_ENV) else { return Ok(None) };
        let fd: RawFd = var.parse().with_context(|| format!("{SOCKET_ENV} is {var:?}"))?;
        // init binds the socket and leaves the listening to the service; the
        // phone's own programs the recovery starts are not to inherit it.
        if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 || unsafe { libc::listen(fd, 4) } < 0 {
            return Err(io::Error::last_os_error()).context("listen on the recovery socket");
        }
        Control::over(unsafe { UnixListener::from_raw_fd(fd) }).map(Some)
    }

    fn over(listener: UnixListener) -> Result<Control> {
        listener.set_nonblocking(true).context("stop the recovery socket from blocking")?;
        Ok(Control { listener, pending: Vec::new() })
    }

    /// What to wait on for a program to connect.
    pub fn fd(&self) -> RawFd {
        self.listener.as_raw_fd()
    }

    /// What programs asked since this was last asked. A connection that
    /// has not sent its byte waits for a later turn instead of holding
    /// the caller; one that never asks is let go after the timeout.
    pub fn requests(&mut self) -> Result<Vec<Request>> {
        loop {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    stream
                        .set_nonblocking(true)
                        .context("stop the recovery socket's connection from blocking")?;
                    self.pending.push(Pending { stream, since: Instant::now() });
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e).context("accept on the recovery socket"),
            }
        }
        let mut out = Vec::new();
        let mut waiting = Vec::new();
        for mut pending in self.pending.drain(..) {
            let mut byte = [0u8; 1];
            match pending.stream.read(&mut byte) {
                Ok(1) => {
                    if let Ok(asked) = Request::parse(byte[0]) {
                        out.push(asked);
                    }
                }
                Ok(_) => {}
                Err(e)
                    if e.kind() == io::ErrorKind::WouldBlock || e.kind() == io::ErrorKind::Interrupted =>
                {
                    if pending.since.elapsed() < READ_TIMEOUT {
                        waiting.push(pending);
                    }
                }
                Err(_) => {}
            }
        }
        self.pending = waiting;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::unix::net::UnixStream;
    use std::path::PathBuf;

    fn socket(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("skyward-{name}-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        path
    }

    #[test]
    fn each_program_that_connects_asks_one_thing() {
        let path = socket("asks");
        let mut control = Control::over(UnixListener::bind(&path).unwrap()).unwrap();
        assert!(control.requests().unwrap().is_empty(), "no one has connected");
        for byte in *b"fr" {
            UnixStream::connect(&path).unwrap().write_all(&[byte]).unwrap();
        }
        assert_eq!(control.requests().unwrap(), vec![Request::Fastboot, Request::Recovery]);
        assert!(control.requests().unwrap().is_empty(), "each is taken once");
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_byte_that_asks_for_nothing_is_ignored() {
        let path = socket("nothing");
        let mut control = Control::over(UnixListener::bind(&path).unwrap()).unwrap();
        UnixStream::connect(&path).unwrap().write_all(b"x").unwrap();
        assert!(control.requests().unwrap().is_empty());
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_connection_that_has_not_asked_does_not_hold_the_caller() {
        let path = socket("silent");
        let mut control = Control::over(UnixListener::bind(&path).unwrap()).unwrap();
        let _quiet = UnixStream::connect(&path).unwrap();
        let started = Instant::now();
        assert!(control.requests().unwrap().is_empty());
        assert!(started.elapsed() < READ_TIMEOUT);
        std::fs::remove_file(&path).unwrap();
    }
}
