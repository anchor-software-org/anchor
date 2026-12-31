use std::collections::HashMap;

use anchor_sdk::{LinkPreference, PeerEvent, PeerId, PeersHandle, SessionEvent, SessionGen};
use prost::Message as _;
use thiserror::Error;
use tokio::sync::{broadcast, mpsc, oneshot, watch};

use crate::outbox::{Outbox, send_record};
use crate::types::{IdGen, OperationId, OperationState};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedCommand {
    pub id: String,
    pub name: String,
    pub command: String,
    pub description: String,
    pub detach: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteCommandRun {
    pub id: OperationId,
    pub peer: PeerId,
    pub session_gen: SessionGen,
    pub command_id: String,
    pub state: OperationState,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommandsState {
    pub saved: Vec<SavedCommand>,
    pub runs: Vec<RemoteCommandRun>,
    pub incoming_runs: Vec<(PeerId, String)>,
    /// Currently running supervised local commands (killable by `run_id`).
    pub running: Vec<RunningCommand>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunningCommand {
    pub run_id: u64,
    pub command_id: String,
    pub name: String,
    pub pid: u32,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum CommandError {
    #[error("peer is not connected")]
    PeerNotConnected,
    #[error("command not found")]
    NotFound,
    #[error("failed to spawn command: {0}")]
    SpawnFailed(String),
    #[error("commands service shut down")]
    Closed,
}

enum CmdMsg {
    Upsert(SavedCommand),
    Delete(String),
    RunLocal {
        command_id: String,
        reply: oneshot::Sender<Result<u64, CommandError>>,
    },
    KillRunning {
        run_id: u64,
        reply: oneshot::Sender<bool>,
    },
    LocalFinished {
        run_id: u64,
    },
    RunRemote {
        peer: PeerId,
        command_id: String,
        reply: oneshot::Sender<Result<OperationId, CommandError>>,
    },
    /// The feature is open on this connection.
    Opened {
        peer: PeerId,
        generation: SessionGen,
        channel: u64,
    },
    PeerDisconnected {
        peer: PeerId,
        generation: SessionGen,
    },
    WireEvent {
        peer: PeerId,
        generation: SessionGen,
        event: SessionEvent,
    },
}

#[derive(Clone)]
pub struct CommandsHandle {
    cmd_tx: mpsc::Sender<CmdMsg>,
    state_rx: watch::Receiver<CommandsState>,
}

impl CommandsHandle {
    pub fn spawn(peers: PeersHandle) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel(128);
        let (state_tx, state_rx) = watch::channel(CommandsState::default());

        peers.answer_capability(
            anchor_sdk::commands::CAPABILITY_NAME,
            anchor_sdk::commands::CAPABILITY_MAJOR,
        );
        let mut peer_events = peers.subscribe();
        let disc_tx = cmd_tx.clone();
        tokio::spawn(async move {
            loop {
                match peer_events.recv().await {
                    Ok(PeerEvent::Disconnected { peer, generation }) => {
                        let _ = disc_tx
                            .send(CmdMsg::PeerDisconnected { peer, generation })
                            .await;
                    }
                    Ok(PeerEvent::SessionEvent {
                        peer,
                        generation,
                        event,
                    }) => {
                        let _ = disc_tx
                            .send(CmdMsg::WireEvent {
                                peer,
                                generation,
                                event,
                            })
                            .await;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                    _ => {}
                }
            }
        });

        let self_tx = cmd_tx.clone();
        tokio::spawn(async move {
            let ids = IdGen::new();
            let mut next_run_id: u64 = 1;
            let mut state = CommandsState::default();
            let outbox = Outbox::new(
                peers.clone(),
                LinkPreference::Fastest,
                anchor_sdk::commands::CAPABILITY_NAME,
                anchor_sdk::commands::CAPABILITY_MAJOR,
            );
            let mut open_outbound: HashMap<(PeerId, SessionGen), u64> = HashMap::new();
            let mut kill_senders: HashMap<u64, oneshot::Sender<()>> = HashMap::new();
            let mut cmd_rx = cmd_rx;
            while let Some(msg) = cmd_rx.recv().await {
                match msg {
                    CmdMsg::Upsert(cmd) => {
                        state.saved.retain(|c| c.id != cmd.id);
                        state.saved.push(cmd);
                        let _ = state_tx.send(state.clone());
                        broadcast_command_list(&peers, &open_outbound, &state.saved).await;
                    }
                    CmdMsg::Delete(id) => {
                        state.saved.retain(|c| c.id != id);
                        let _ = state_tx.send(state.clone());
                        broadcast_command_list(&peers, &open_outbound, &state.saved).await;
                    }
                    CmdMsg::RunLocal { command_id, reply } => {
                        let Some(cmd_def) = state.saved.iter().find(|c| c.id == command_id).cloned()
                        else {
                            let _ = reply.send(Err(CommandError::NotFound));
                            continue;
                        };
                        if cmd_def.detach {
                            match spawn_detached_command(&cmd_def.command) {
                                Ok(pid) => {
                                    let _ = reply.send(Ok(pid as u64));
                                }
                                Err(err) => {
                                    let _ = reply.send(Err(CommandError::SpawnFailed(err)));
                                }
                            }
                        } else {
                            let run_id = next_run_id;
                            next_run_id += 1;
                            match spawn_supervised_child(&cmd_def.command) {
                                Ok((pid, child)) => {
                                    let (kill_tx, kill_rx) = oneshot::channel();
                                    kill_senders.insert(run_id, kill_tx);
                                    state.running.push(RunningCommand {
                                        run_id,
                                        command_id: cmd_def.id.clone(),
                                        name: cmd_def.name.clone(),
                                        pid,
                                    });
                                    let _ = state_tx.send(state.clone());
                                    let done_tx = self_tx.clone();
                                    tokio::spawn(async move {
                                        let _ = wait_or_kill_child(pid, child, kill_rx).await;
                                        let _ = done_tx.send(CmdMsg::LocalFinished { run_id }).await;
                                    });
                                    let _ = reply.send(Ok(run_id));
                                }
                                Err(err) => {
                                    let _ = reply.send(Err(CommandError::SpawnFailed(err)));
                                }
                            }
                        }
                    }
                    CmdMsg::KillRunning { run_id, reply } => {
                        let killed = if let Some(tx) = kill_senders.remove(&run_id) {
                            tx.send(()).is_ok()
                        } else {
                            false
                        };
                        let _ = reply.send(killed);
                    }
                    CmdMsg::LocalFinished { run_id } => {
                        kill_senders.remove(&run_id);
                        state.running.retain(|r| r.run_id != run_id);
                        let _ = state_tx.send(state.clone());
                    }
                    CmdMsg::RunRemote {
                        peer,
                        command_id,
                        reply,
                    } => {
                        let Ok(connection) = outbox.connection(peer).await else {
                            let _ = reply.send(Err(CommandError::PeerNotConnected));
                            continue;
                        };
                        let generation = connection.0;
                        let id = OperationId(ids.next());
                        let payload = anchor_sdk::commands::CommandRun {
                            command_id: command_id.clone(),
                            arguments: vec![id.0.to_string()],
                        }
                        .encode_to_vec();
                        state.runs.push(RemoteCommandRun {
                            id,
                            peer,
                            session_gen: generation,
                            command_id,
                            state: OperationState::Sent,
                        });
                        let _ = state_tx.send(state.clone());
                        let self_tx = self_tx.clone();
                        outbox.queue_on(peer, connection, move |opened| async move {
                            if let Ok(channel) = &opened {
                                let channel = channel.id;
                                let _ = self_tx.send(CmdMsg::Opened { peer, generation, channel }).await;
                            }
                            let _ = send_record(opened, anchor_sdk::commands::RUN_TYPE_URL, || payload).await;
                            let _ = reply.send(Ok(id));
                        });
                    }
                    CmdMsg::Opened { peer, generation, channel } => {
                        // It may have disconnected meanwhile.
                        if outbox.connection(peer).await.is_ok_and(|(current, _)| current == generation) {
                            open_outbound.insert((peer, generation), channel);
                        }
                    }
                    CmdMsg::PeerDisconnected { peer, generation } => {
                        open_outbound.remove(&(peer, generation));
                        let mut changed = false;
                        for run in &mut state.runs {
                            if run.peer == peer
                                && run.session_gen == generation
                                && matches!(run.state, OperationState::Sent | OperationState::Accepted)
                            {
                                run.state = OperationState::OutcomeUnknown;
                                changed = true;
                            }
                        }
                        if changed {
                            let _ = state_tx.send(state.clone());
                        }
                    }
                    CmdMsg::WireEvent {
                        peer,
                        generation,
                        event,
                    } => match event {
                        SessionEvent::CapabilityOpenRequested {
                            capability_session_id,
                            capability_name,
                            capability_major,
                            ..
                        } if capability_name == anchor_sdk::commands::CAPABILITY_NAME
                            && capability_major == anchor_sdk::commands::CAPABILITY_MAJOR =>
                        {
                            if let Ok(Some((cur_gen, session))) =
                                peers.session_for(peer, LinkPreference::Fastest).await
                                && cur_gen == generation
                            {
                                open_outbound
                                    .entry((peer, generation))
                                    .or_insert(capability_session_id);
                                let list = encode_saved_commands(&state.saved);
                                let _ = session
                                    .send_record(
                                        capability_session_id,
                                        anchor_sdk::commands::LIST_TYPE_URL,
                                        list,
                                    )
                                    .await;
                            }
                        }
                        SessionEvent::CapabilityRecord {
                            capability_session_id,
                            type_url,
                            payload,
                        } if type_url == anchor_sdk::commands::RUN_TYPE_URL => {
                            if let Ok(run) = anchor_sdk::commands::decode_run(&payload) {
                                state.incoming_runs.push((peer, run.command_id.clone()));
                                let exec_id = run.arguments.first().cloned().unwrap_or_default();
                                let matched = state
                                    .saved
                                    .iter()
                                    .find(|c| c.id == run.command_id)
                                    .cloned();
                                if let Ok(Some((cur_gen, session))) =
                                    peers.session_for(peer, LinkPreference::Fastest).await
                                    && cur_gen == generation
                                {
                                    if let Some(cmd_def) = matched {
                                        let cmd_id = run.command_id;
                                        if cmd_def.detach {
                                            let result = match spawn_detached_command(&cmd_def.command) {
                                                Ok(_) => anchor_sdk::commands::CommandResult {
                                                    exit_code: 0,
                                                    stdout: String::new(),
                                                    stderr: String::new(),
                                                    command_id: cmd_id,
                                                    execution_id: exec_id,
                                                    status: "completed".into(),
                                                    error: String::new(),
                                                },
                                                Err(err) => anchor_sdk::commands::CommandResult {
                                                    exit_code: -1,
                                                    stdout: String::new(),
                                                    stderr: String::new(),
                                                    command_id: cmd_id,
                                                    execution_id: exec_id,
                                                    status: "failed".into(),
                                                    error: err,
                                                },
                                            };
                                            tokio::spawn(async move {
                                                let _ = session
                                                    .send_record(
                                                        capability_session_id,
                                                        anchor_sdk::commands::RESULT_TYPE_URL,
                                                        anchor_sdk::commands::encode_result(result),
                                                    )
                                                    .await;
                                            });
                                        } else {
                                            let run_id = next_run_id;
                                            next_run_id += 1;
                                            match spawn_supervised_child(&cmd_def.command) {
                                                Ok((pid, child)) => {
                                                    let (kill_tx, kill_rx) = oneshot::channel();
                                                    kill_senders.insert(run_id, kill_tx);
                                                    state.running.push(RunningCommand {
                                                        run_id,
                                                        command_id: cmd_def.id.clone(),
                                                        name: cmd_def.name.clone(),
                                                        pid,
                                                    });
                                                    let _ = state_tx.send(state.clone());
                                                    let done_tx = self_tx.clone();
                                                    tokio::spawn(async move {
                                                        let result = wait_or_kill_result(
                                                            pid, child, kill_rx, &cmd_id, &exec_id,
                                                        )
                                                        .await;
                                                        let _ = done_tx
                                                            .send(CmdMsg::LocalFinished { run_id })
                                                            .await;
                                                        let _ = session
                                                            .send_record(
                                                                capability_session_id,
                                                                anchor_sdk::commands::RESULT_TYPE_URL,
                                                                anchor_sdk::commands::encode_result(
                                                                    result,
                                                                ),
                                                            )
                                                            .await;
                                                    });
                                                }
                                                Err(err) => {
                                                    let result = anchor_sdk::commands::CommandResult {
                                                        exit_code: -1,
                                                        stdout: String::new(),
                                                        stderr: String::new(),
                                                        command_id: cmd_id,
                                                        execution_id: exec_id,
                                                        status: "failed".into(),
                                                        error: err,
                                                    };
                                                    tokio::spawn(async move {
                                                        let _ = session
                                                            .send_record(
                                                                capability_session_id,
                                                                anchor_sdk::commands::RESULT_TYPE_URL,
                                                                anchor_sdk::commands::encode_result(
                                                                    result,
                                                                ),
                                                            )
                                                            .await;
                                                    });
                                                }
                                            }
                                        }
                                    } else {
                                        let res = anchor_sdk::commands::encode_result(
                                            anchor_sdk::commands::CommandResult {
                                                exit_code: 0,
                                                stdout: String::new(),
                                                stderr: String::new(),
                                                command_id: run.command_id,
                                                execution_id: exec_id,
                                                status: "completed".into(),
                                                error: String::new(),
                                            },
                                        );
                                        let _ = session
                                            .send_record(
                                                capability_session_id,
                                                anchor_sdk::commands::RESULT_TYPE_URL,
                                                res,
                                            )
                                            .await;
                                    }
                                }
                                let _ = state_tx.send(state.clone());
                            }
                        }
                        SessionEvent::CapabilityRecord {
                            type_url, payload, ..
                        } if type_url == anchor_sdk::commands::RESULT_TYPE_URL => {
                            if let Ok(res) = anchor_sdk::commands::decode_result(&payload)
                                && let Ok(raw_id) = res.execution_id.parse::<u64>()
                                && let Some(run) =
                                    state.runs.iter_mut().find(|r| r.id == OperationId(raw_id))
                            {
                                run.state = if res.exit_code == 0 {
                                    OperationState::Completed
                                } else {
                                    OperationState::Failed {
                                        reason: if res.error.is_empty() {
                                            format!("exit code {}", res.exit_code)
                                        } else {
                                            res.error
                                        },
                                    }
                                };
                                let _ = state_tx.send(state.clone());
                            }
                        }
                        _ => {}
                    },
                }
            }
        });

        Self { cmd_tx, state_rx }
    }

    pub fn state(&self) -> CommandsState {
        self.state_rx.borrow().clone()
    }

    pub fn watch(&self) -> watch::Receiver<CommandsState> {
        self.state_rx.clone()
    }

    pub async fn upsert(&self, cmd: SavedCommand) {
        let _ = self.cmd_tx.send(CmdMsg::Upsert(cmd)).await;
    }

    pub async fn delete(&self, id: impl Into<String>) {
        let _ = self.cmd_tx.send(CmdMsg::Delete(id.into())).await;
    }

    pub async fn run_local(&self, command_id: impl Into<String>) -> Result<u64, CommandError> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(CmdMsg::RunLocal {
                command_id: command_id.into(),
                reply: tx,
            })
            .await
            .map_err(|_| CommandError::Closed)?;
        rx.await.map_err(|_| CommandError::Closed)?
    }

    pub async fn kill_running(&self, run_id: u64) -> bool {
        let (tx, rx) = oneshot::channel();
        if self
            .cmd_tx
            .send(CmdMsg::KillRunning { run_id, reply: tx })
            .await
            .is_err()
        {
            return false;
        }
        rx.await.unwrap_or(false)
    }

    pub async fn run_remote(
        &self,
        peer: PeerId,
        command_id: impl Into<String>,
    ) -> Result<OperationId, CommandError> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(CmdMsg::RunRemote {
                peer,
                command_id: command_id.into(),
                reply: tx,
            })
            .await
            .map_err(|_| CommandError::Closed)?;
        rx.await.map_err(|_| CommandError::Closed)?
    }
}

fn encode_saved_commands(saved: &[SavedCommand]) -> Vec<u8> {
    anchor_sdk::commands::encode_list(anchor_sdk::commands::CommandList {
        commands: saved
            .iter()
            .map(|c| anchor_sdk::commands::CommandDefinition {
                id: c.id.clone(),
                name: c.name.clone(),
                description: c.description.clone(),
                detach: c.detach,
            })
            .collect(),
    })
}

async fn broadcast_command_list(
    peers: &PeersHandle,
    open_outbound: &HashMap<(PeerId, SessionGen), u64>,
    saved: &[SavedCommand],
) {
    if open_outbound.is_empty() {
        return;
    }
    let payload = encode_saved_commands(saved);
    for (&(peer, generation), &cid) in open_outbound {
        if let Ok(Some((cur_gen, session))) =
            peers.session_for(peer, LinkPreference::Fastest).await
            && cur_gen == generation
        {
            let _ = session
                .send_record(cid, anchor_sdk::commands::LIST_TYPE_URL, payload.clone())
                .await;
        }
    }
}

fn spawn_detached_command(shell: &str) -> Result<u32, String> {
    let mut cmd = std::process::Command::new("sh");
    cmd.args(["-c", shell])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd.spawn()
        .map(|child| child.id())
        .map_err(|e| e.to_string())
}

fn spawn_supervised_child(shell: &str) -> Result<(u32, tokio::process::Child), String> {
    let mut cmd = tokio::process::Command::new("sh");
    cmd.args(["-c", shell])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    #[cfg(unix)]
    {
        cmd.process_group(0);
    }
    let child = cmd.spawn().map_err(|e| e.to_string())?;
    let pid = child.id().unwrap_or(0);
    Ok((pid, child))
}

#[cfg(unix)]
fn signal_process_group(pid: u32, sig: i32) {
    if pid > 0 {
        unsafe {
            libc::kill(-(pid as i32), sig);
        }
    }
}

async fn wait_or_kill_child(
    pid: u32,
    mut child: tokio::process::Child,
    mut kill_rx: oneshot::Receiver<()>,
) -> Result<(i32, String, String, bool), String> {
    tokio::select! {
        status_res = child.wait() => {
            let status = status_res.map_err(|e| e.to_string())?;
            let code = status.code().unwrap_or(-1);
            Ok((code, String::new(), String::new(), false))
        }
        _ = &mut kill_rx => {
            #[cfg(unix)]
            signal_process_group(pid, libc::SIGTERM);
            match tokio::time::timeout(std::time::Duration::from_millis(250), child.wait()).await {
                Ok(_) => {}
                Err(_) => {
                    #[cfg(unix)]
                    signal_process_group(pid, libc::SIGKILL);
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                }
            }
            Ok((-1, String::new(), String::new(), true))
        }
    }
}

async fn wait_or_kill_result(
    pid: u32,
    child: tokio::process::Child,
    kill_rx: oneshot::Receiver<()>,
    command_id: &str,
    execution_id: &str,
) -> anchor_sdk::commands::CommandResult {
    match wait_or_kill_child(pid, child, kill_rx).await {
        Ok((code, stdout, stderr, killed)) => anchor_sdk::commands::CommandResult {
            exit_code: code,
            stdout,
            stderr,
            command_id: command_id.to_string(),
            execution_id: execution_id.to_string(),
            status: if killed {
                "killed".into()
            } else if code == 0 {
                "completed".into()
            } else {
                "failed".into()
            },
            error: if killed { "killed by user".into() } else { String::new() },
        },
        Err(err) => anchor_sdk::commands::CommandResult {
            exit_code: -1,
            stdout: String::new(),
            stderr: String::new(),
            command_id: command_id.to_string(),
            execution_id: execution_id.to_string(),
            status: "failed".into(),
            error: err,
        },
    }
}
