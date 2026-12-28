//! Single-instance desktop activation via a Unix domain socket.
//!
//! Primary instance binds `$XDG_RUNTIME_DIR/anchor-v2.sock` (falling back to the
//! system temp directory if `XDG_RUNTIME_DIR` is unset). Launching a second
//! instance connects to that socket, sends a `"show\n"` activation command,
//! waits for `"ok\n"`, and exits cleanly without re-binding UDP 5027.
//!
//! If a stale socket file is left behind after a crash, connecting fails with
//! `ConnectionRefused`, the stale file is removed, and the new instance takes
//! ownership cleanly.

use std::{
    fs,
    io::{self, BufRead, BufReader, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::{Path, PathBuf},
    time::Duration,
};

/// Sent by a second launch to show the running window.
pub const ACTIVATE: &str = "show";
const SOCKET_FILENAME: &str = "anchor-v2.sock";
const IO_TIMEOUT: Duration = Duration::from_secs(2);

/// Resolve the default Unix domain socket path for single-instance activation.
pub fn default_socket_path() -> PathBuf {
    if let Some(custom) = std::env::var_os("ANCHOR_SOCKET_PATH")
        && !custom.is_empty()
    {
        return PathBuf::from(custom);
    }
    if let Some(runtime_dir) = std::env::var_os("XDG_RUNTIME_DIR")
        && !runtime_dir.is_empty()
    {
        return PathBuf::from(runtime_dir).join(SOCKET_FILENAME);
    }
    std::env::temp_dir().join(SOCKET_FILENAME)
}

/// Result of attempting to acquire the single-instance socket.
pub enum SingleInstanceOutcome {
    /// This process is the primary instance and owns the socket.
    Primary(SingleInstanceGuard),
    /// Another instance is already running and has been asked to show/focus.
    ActivatedExisting,
}

/// Owns the bound Unix domain socket and removes it cleanly on drop.
pub struct SingleInstanceGuard {
    path: PathBuf,
    listener: Option<UnixListener>,
}

impl SingleInstanceGuard {
    /// The socket, for `control::server` to answer on.
    pub fn take_listener(&mut self) -> Option<UnixListener> {
        self.listener.take()
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Try to activate an existing instance at `path`; if none is running, clean up
/// any stale socket file and bind as the primary instance.
pub fn acquire_or_activate(path: PathBuf) -> io::Result<SingleInstanceOutcome> {
    for attempt in 0..2 {
        if activate(&path)? {
            return Ok(SingleInstanceOutcome::ActivatedExisting);
        }

        // Remove stale socket file if present.
        if path.exists() {
            let _ = fs::remove_file(&path);
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }

        match UnixListener::bind(&path) {
            Ok(listener) => {
                return Ok(SingleInstanceOutcome::Primary(SingleInstanceGuard {
                    path,
                    listener: Some(listener),
                }));
            }
            Err(err) if err.kind() == io::ErrorKind::AddrInUse && attempt == 0 => {
                // Another instance won the bind race; retry activating it.
                continue;
            }
            Err(err) => return Err(err),
        }
    }

    Err(io::Error::new(
        io::ErrorKind::AddrInUse,
        "failed to acquire or activate single-instance socket",
    ))
}

/// Ask the instance at `path` to show its window. `Ok(false)` if none is running.
fn activate(path: &Path) -> io::Result<bool> {
    let mut stream = match UnixStream::connect(path) {
        Ok(s) => s,
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::NotFound
                    | io::ErrorKind::ConnectionRefused
                    | io::ErrorKind::ConnectionReset
            ) =>
        {
            return Ok(false);
        }
        Err(err) => return Err(err),
    };

    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));

    writeln!(stream, "{ACTIVATE}")?;
    stream.flush()?;

    let mut reader = BufReader::new(stream);
    let mut response = String::new();
    let _ = reader.read_line(&mut response);
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn primary(path: &Path) -> SingleInstanceGuard {
        match acquire_or_activate(path.into()).unwrap() {
            SingleInstanceOutcome::Primary(guard) => guard,
            SingleInstanceOutcome::ActivatedExisting => panic!("nothing else is running"),
        }
    }

    #[test]
    fn a_second_launch_activates_the_first() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sock");
        let mut first = primary(&path);
        let listener = first.take_listener().unwrap();
        let answer = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).unwrap();
            stream.write_all(b"ok\n").unwrap();
            line
        });

        let second = acquire_or_activate(path.clone()).unwrap();
        assert!(matches!(second, SingleInstanceOutcome::ActivatedExisting));
        assert_eq!(answer.join().unwrap().trim(), ACTIVATE);
        drop(first);
        assert!(!path.exists());
    }

    #[test]
    fn a_socket_left_by_a_crash_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sock");
        drop(UnixListener::bind(&path).unwrap());
        assert!(path.exists());

        drop(primary(&path));
        assert!(!path.exists());
    }
}
