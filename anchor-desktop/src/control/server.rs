use std::{io, os::unix::net::UnixListener as StdListener, time::Duration};

use anchor_core::{AnchorCore, CliAccess};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    runtime::Handle,
    sync::mpsc::UnboundedSender,
};

use super::{
    Request, WaitingDevices,
    handler::{Reply, handle},
};
use crate::platform::{AppCommand, single_instance::ACTIVATE};

const MAX_REQUEST_BYTES: u64 = 1024 * 1024;
const READ_TIMEOUT: Duration = Duration::from_secs(2);
const CLI_OFF: &str = "The anchor command is off. Turn on \"Command line\" in Anchor's settings.";

/// Answer requests on the single-instance socket, each in its own task.
///
/// `waiting` is given when there is no window. Commands are then the only way to
/// control Anchor, so they are always on and can also pair devices.
pub fn spawn(
    listener: StdListener,
    core: AnchorCore,
    app: UnboundedSender<AppCommand>,
    rt: &Handle,
    waiting: Option<WaitingDevices>,
) -> io::Result<()> {
    listener.set_nonblocking(true)?;
    let _guard = rt.enter();
    let listener = UnixListener::from_std(listener)?;
    rt.spawn(async move {
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    let (core, app, waiting) = (core.clone(), app.clone(), waiting.clone());
                    tokio::spawn(async move {
                        if let Err(e) = serve(stream, &core, &app, waiting.as_ref()).await {
                            log::warn!("Command line request failed: {e}");
                        }
                    });
                }
                Err(e) => {
                    log::warn!("Command line socket: {e}");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
        }
    });
    Ok(())
}

async fn serve(
    stream: UnixStream,
    core: &AnchorCore,
    app: &UnboundedSender<AppCommand>,
    waiting: Option<&WaitingDevices>,
) -> io::Result<()> {
    // SAFETY: getuid has no preconditions and cannot fail.
    if stream.peer_cred()?.uid() != unsafe { libc::getuid() } {
        return Ok(());
    }
    let (read, mut write) = stream.into_split();
    let mut line = String::new();
    let mut read = BufReader::new(read.take(MAX_REQUEST_BYTES));
    tokio::time::timeout(READ_TIMEOUT, read.read_line(&mut line)).await??;

    // Opening Anchor again brings up its window, whatever the setting is.
    if line.trim() == ACTIVATE {
        let _ = app.send(AppCommand::Show);
        return write.write_all(b"ok\n").await;
    }

    let result = answer(core, &line, waiting).await;
    let mut response = serde_json::to_vec(&result)?;
    response.push(b'\n');
    let sent = write.write_all(&response).await;
    if let Ok(Reply { then: Some(command), .. }) = result {
        let _ = app.send(command);
    }
    sent
}

async fn answer(core: &AnchorCore, line: &str, waiting: Option<&WaitingDevices>) -> Result<Reply, String> {
    let access = if waiting.is_some() {
        CliAccess::Basic
    } else {
        core.system.state().settings.cli_access
    };
    if access == CliAccess::Off {
        return Err(CLI_OFF.into());
    }
    let request: Request = serde_json::from_str(line)
        .map_err(|_| "The running Anchor doesn't know this command. Restart Anchor.")?;
    if request.access() > access {
        return Err(CLI_OFF.into());
    }
    handle(core, request, waiting).await
}
