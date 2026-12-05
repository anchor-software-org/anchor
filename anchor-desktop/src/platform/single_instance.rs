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
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use tokio::sync::mpsc::UnboundedSender;

use super::AppCommand;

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
    shutdown: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl SingleInstanceGuard {
    /// Path to the bound Unix domain socket.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Spawn a background thread that accepts activation commands and forwards
    /// them to the GPUI main loop.
    pub fn start_listener(&mut self, tx: UnboundedSender<AppCommand>) {
        let Some(listener) = self.listener.take() else {
            return;
        };
        let shutdown = self.shutdown.clone();
        let handle = thread::Builder::new()
            .name("anchor-single-instance".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    if shutdown.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(stream) = stream else {
                        if shutdown.load(Ordering::SeqCst) {
                            break;
                        }
                        continue;
                    };
                    handle_client(stream, &tx);
                }
            })
            .expect("spawn single-instance listener thread");
        self.worker = Some(handle);
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        // Wake the blocking `accept()` loop if a worker thread is running.
        if self.worker.is_some() {
            let _ = UnixStream::connect(&self.path);
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
        let _ = fs::remove_file(&self.path);
    }
}

/// Try to activate an existing instance at `path`; if none is running, clean up
/// any stale socket file and bind as the primary instance.
pub fn acquire_or_activate(path: PathBuf) -> io::Result<SingleInstanceOutcome> {
    for attempt in 0..2 {
        if try_send_command(&path, "show")? {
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
                    shutdown: Arc::new(AtomicBool::new(false)),
                    worker: None,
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

/// Send a single-line command to an existing instance at `path`.
/// Returns `Ok(true)` if an existing instance accepted the command, or
/// `Ok(false)` if no live instance is listening (not found or connection refused).
pub fn try_send_command(path: &Path, command: &str) -> io::Result<bool> {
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

    writeln!(stream, "{command}")?;
    stream.flush()?;

    let mut reader = BufReader::new(stream);
    let mut response = String::new();
    let _ = reader.read_line(&mut response);
    Ok(true)
}

fn handle_client(mut stream: UnixStream, tx: &UnboundedSender<AppCommand>) {
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));

    let mut line = String::new();
    let read_res = {
        let mut reader = BufReader::new(&stream);
        reader.read_line(&mut line)
    };
    if read_res.is_err() {
        return;
    }

    let cmd = match line.trim() {
        "" | "show" | "activate" => Some(AppCommand::Show),
        "hide" => Some(AppCommand::Hide),
        "toggle" => Some(AppCommand::ToggleVisibility),
        "quit" => Some(AppCommand::Quit),
        _ => None,
    };

    match cmd {
        Some(app_cmd) => {
            let _ = tx.send(app_cmd);
            let _ = stream.write_all(b"ok\n");
            let _ = stream.flush();
        }
        None => {
            let _ = stream.write_all(b"err\n");
            let _ = stream.flush();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_test_socket(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "anchor-test-{label}-{}-{nanos}.sock",
            std::process::id()
        ))
    }

    #[test]
    fn second_instance_activates_primary_and_exits_cleanly() {
        let path = unique_test_socket("handoff");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();

        let mut primary = match acquire_or_activate(path.clone()).expect("acquire primary") {
            SingleInstanceOutcome::Primary(guard) => guard,
            SingleInstanceOutcome::ActivatedExisting => {
                panic!("expected first instance to be primary")
            }
        };
        primary.start_listener(tx);

        // Second launch should activate the running instance instead of binding.
        let second = acquire_or_activate(path.clone()).expect("activate existing");
        assert!(matches!(second, SingleInstanceOutcome::ActivatedExisting));

        let received = rx.blocking_recv().expect("primary should receive Show");
        assert_eq!(received, AppCommand::Show);

        // Additional commands (toggle / quit) also work over the socket.
        assert!(try_send_command(&path, "toggle").expect("send toggle"));
        assert_eq!(rx.blocking_recv(), Some(AppCommand::ToggleVisibility));

        assert!(try_send_command(&path, "quit").expect("send quit"));
        assert_eq!(rx.blocking_recv(), Some(AppCommand::Quit));

        drop(primary);
        assert!(
            !path.exists(),
            "socket file should be removed when primary guard drops"
        );
    }

    #[test]
    fn stale_socket_is_cleaned_up_and_recovered() {
        let path = unique_test_socket("stale");

        // Simulate a crashed process by binding a UnixListener and dropping it
        // without removing the socket file on disk.
        {
            let _dead_listener = UnixListener::bind(&path).expect("bind dead listener");
        }
        assert!(path.exists(), "stale socket file should still exist on disk");

        // A new instance should detect the dead socket, remove it, and bind cleanly.
        let mut primary = match acquire_or_activate(path.clone()).expect("recover stale socket") {
            SingleInstanceOutcome::Primary(guard) => guard,
            SingleInstanceOutcome::ActivatedExisting => {
                panic!("stale socket must not be treated as a live instance")
            }
        };

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        primary.start_listener(tx);

        // Verify a subsequent instance activates the recovered primary.
        let second = acquire_or_activate(path.clone()).expect("activate recovered primary");
        assert!(matches!(second, SingleInstanceOutcome::ActivatedExisting));
        assert_eq!(rx.blocking_recv(), Some(AppCommand::Show));

        drop(primary);
        assert!(!path.exists());
    }
}
