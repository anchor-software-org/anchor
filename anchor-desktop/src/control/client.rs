use std::{
    io::{self, BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    path::Path,
    process::ExitCode,
};

use serde_json::json;

use super::{Request, handler::Reply, request::ThemeAction};

/// Run `request` in the Anchor listening at `socket` and print the result.
pub fn run(socket: &Path, request: Request, json: bool) -> ExitCode {
    match ask(socket, request) {
        Ok(reply) => {
            if json {
                println!("{}", reply.data);
            } else if !reply.text.is_empty() {
                println!("{}", reply.text);
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            if json {
                println!("{}", json!({ "error": error }));
            } else {
                eprintln!("{error}");
            }
            ExitCode::FAILURE
        }
    }
}

pub(super) fn ask(socket: &Path, mut request: Request) -> Result<Reply, String> {
    // Anchor runs in another folder, so relative paths must be resolved here.
    let files = match &mut request {
        Request::Send { files, .. } => files.as_mut_slice(),
        Request::Theme { action: Some(ThemeAction::Import { file }) } => std::slice::from_mut(file),
        _ => &mut [],
    };
    for file in files {
        *file = std::path::absolute(&*file).map_err(|e| e.to_string())?;
    }
    let line = serde_json::to_string(&request).map_err(|e| e.to_string())?;
    let stream = UnixStream::connect(socket).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => {
            "Anchor isn't running".to_string()
        }
        _ => format!("Couldn't reach Anchor: {e}"),
    })?;
    let mut response = String::new();
    writeln!(&stream, "{line}")
        .and_then(|()| BufReader::new(&stream).read_line(&mut response))
        .map_err(|e| format!("Lost contact with Anchor: {e}"))?;
    if response.is_empty() {
        return Err("Anchor closed before answering".into());
    }
    serde_json::from_str::<Result<Reply, String>>(&response)
        .map_err(|_| "The running Anchor is too old for this command. Restart Anchor.")?
}
