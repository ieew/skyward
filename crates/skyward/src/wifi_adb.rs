//! Never put the recovery's unauthenticated root adbd directly on the LAN.
//! It serves USB and a private Unix socket. Only an approved connection
//! goes through to that socket, and dropping the switch closes both ends.
use anyhow::{Context, Result, ensure};
use std::collections::VecDeque;
use std::io::{self, ErrorKind};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

const SOCKET: &str = "/skyward/run/adb-private/daemon";
const LIMIT: Duration = Duration::from_secs(15);

#[cfg(target_os = "android")]
pub fn prepare() {
    use std::os::unix::fs::DirBuilderExt;
    let setup = || -> Result<()> {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create("/skyward/run/adb-private")?;
        skyward_sys::set_prop("service.adb.listen_addrs", &format!("localfilesystem:{SOCKET}"))
    };
    if let Err(e) = setup() {
        let _ = skyward_sys::kmsg(&format!("Wi-Fi ADB unavailable: {e:#}"));
    }
}

struct Pending {
    id: u64,
    since: Instant,
    client: TcpStream,
    peer: String,
}

struct Session(TcpStream, UnixStream);

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.0.shutdown(Shutdown::Both);
        let _ = self.1.shutdown(Shutdown::Both);
    }
}

impl Session {
    fn start(client: TcpStream, backend: UnixStream) -> Result<Self> {
        client.set_nonblocking(false)?;
        client.set_nodelay(true)?;
        let session = Self(client, backend);
        let mut tcp = session.0.try_clone()?;
        let mut unix = session.1.try_clone()?;
        thread::Builder::new().name("adb-in".into()).spawn(move || {
            let _ = io::copy(&mut tcp, &mut unix);
            drop(Session(tcp, unix));
        })?;
        let mut tcp = session.0.try_clone()?;
        let mut unix = session.1.try_clone()?;
        thread::Builder::new().name("adb-out".into()).spawn(move || {
            let _ = io::copy(&mut unix, &mut tcp);
            drop(Session(tcp, unix));
        })?;
        Ok(session)
    }
}

/// How many connections may wait while the user answers one.
const WAITING: usize = 8;

pub struct Bridge {
    listener: TcpListener,
    pending: Option<Pending>,
    waiting: VecDeque<Pending>,
    active: Option<Session>,
}

impl Bridge {
    pub fn open(ip: Ipv4Addr) -> Result<Self> {
        ensure!(!ip.is_unspecified() && !ip.is_loopback() && !ip.is_multicast() && !ip.is_broadcast(), "invalid WLAN address");
        ensure!(Path::new(SOCKET).exists(), "adbd has no private listener");
        Self::bind(TcpListener::bind((ip, 5555))?)
    }

    fn bind(listener: TcpListener) -> Result<Self> {
        listener.set_nonblocking(true)?;
        Ok(Self { listener, pending: None, waiting: VecDeque::new(), active: None })
    }

    pub fn fd(&self) -> RawFd {
        self.listener.as_raw_fd()
    }

    pub fn pending(&self) -> Option<u64> {
        self.pending.as_ref().map(|p| p.id)
    }

    pub fn expired(&self) -> bool {
        self.pending.as_ref().is_some_and(|p| p.since.elapsed() >= LIMIT)
    }

    /// A connection to ask the user about, and where it came from.
    /// Connections which arrive while one is being agreed to wait their
    /// turn; the oldest goes once the one before it is answered.
    pub fn accept(&mut self) -> Result<Option<(u64, String)>> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        loop {
            match self.listener.accept() {
                Ok((client, peer)) => {
                    if self.waiting.len() < WAITING {
                        let id = NEXT.fetch_add(1, Ordering::Relaxed);
                        self.waiting.push_back(Pending {
                            id,
                            since: Instant::now(),
                            client,
                            peer: peer.ip().to_string(),
                        });
                    }
                    // Beyond what can wait, the newest connection is let
                    // go rather than one the user is still shown.
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.into()),
            }
        }
        if self.pending.is_some() {
            return Ok(None);
        }
        let Some(mut next) = self.waiting.pop_front() else { return Ok(None) };
        // The time to answer runs from when the user is asked.
        next.since = Instant::now();
        let asked = (next.id, next.peer.clone());
        self.pending = Some(next);
        Ok(Some(asked))
    }

    pub fn answer(&mut self, id: u64, allow: bool) -> Result<()> {
        self.answer_at(id, allow, Path::new(SOCKET))
    }

    fn answer_at(&mut self, id: u64, allow: bool, path: &Path) -> Result<()> {
        if self.pending() == Some(id) {
            let pending = self.pending.take().unwrap();
            if allow && pending.since.elapsed() < LIMIT {
                let backend = UnixStream::connect(path).context("connect to adbd")?;
                self.active = Some(Session::start(pending.client, backend)?);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::unix::net::UnixListener;

    #[test]
    fn only_the_approved_connection_reaches_adbd_and_off_closes_it() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("adbd");
        let daemon = UnixListener::bind(&path)?;
        daemon.set_nonblocking(true)?;
        let mut bridge = Bridge::bind(TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?)?;
        let mut pc = TcpStream::connect(bridge.listener.local_addr()?)?;
        pc.set_read_timeout(Some(Duration::from_secs(2)))?;
        let (id, ip) = bridge.accept()?.unwrap();
        assert_eq!(ip, "127.0.0.1");
        pc.write_all(b"CNXN")?;
        bridge.answer_at(id + 1, true, &path)?;
        assert_eq!(daemon.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
        bridge.answer_at(id, true, &path)?;
        let (mut phone, _) = daemon.accept()?;
        phone.set_read_timeout(Some(Duration::from_secs(2)))?;
        let mut data = [0; 4];
        phone.read_exact(&mut data)?;
        assert_eq!(&data, b"CNXN");
        phone.write_all(b"OKAY")?;
        pc.read_exact(&mut data)?;
        assert_eq!(&data, b"OKAY");
        drop(bridge);
        assert_eq!(pc.read(&mut data)?, 0);
        assert_eq!(phone.read(&mut data)?, 0);
        Ok(())
    }

    #[test]
    fn reject_or_timeout_never_opens_a_backend() -> Result<()> {
        assert!(Bridge::open(Ipv4Addr::UNSPECIFIED).is_err());
        let mut bridge = Bridge::bind(TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?)?;
        assert!(bridge.fd() >= 0);
        for expired in [false, true] {
            let mut pc = TcpStream::connect(bridge.listener.local_addr()?)?;
            pc.set_read_timeout(Some(Duration::from_secs(2)))?;
            let (id, _) = bridge.accept()?.unwrap();
            if expired {
                bridge.pending.as_mut().unwrap().since -= LIMIT;
            }
            assert_eq!(bridge.expired(), expired);
            bridge.answer(id, expired)?;
            assert_eq!(pc.read(&mut [0])?, 0);
        }
        Ok(())
    }

    #[test]
    fn connections_which_arrive_while_one_is_asked_wait_their_turn() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("adbd");
        let daemon = UnixListener::bind(&path)?;
        let mut bridge = Bridge::bind(TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?)?;
        let mut first = TcpStream::connect(bridge.listener.local_addr()?)?;
        let mut second = TcpStream::connect(bridge.listener.local_addr()?)?;
        first.set_read_timeout(Some(Duration::from_secs(2)))?;
        second.set_read_timeout(Some(Duration::from_secs(2)))?;
        let (one, _) = bridge.accept()?.unwrap();
        assert!(bridge.accept()?.is_none(), "the second connection waits its turn");
        bridge.answer_at(one, false, &path)?;
        let (two, _) = bridge.accept()?.unwrap();
        assert_ne!(one, two);
        assert_eq!(first.read(&mut [0; 1])?, 0, "the refused connection is closed");
        bridge.answer_at(two, true, &path)?;
        let (mut phone, _) = daemon.accept()?;
        second.write_all(b"CNXN")?;
        let mut data = [0; 4];
        phone.read_exact(&mut data)?;
        assert_eq!(&data, b"CNXN");
        Ok(())
    }
}
