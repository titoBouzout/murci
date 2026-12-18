//! The wire: a writer thread per server, and the reader that turns its stdout into messages.

use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::ChildStdin;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use crossbeam_channel::Sender;
use serde_json::{json, Value};
use crate::state::action::Action;

/// The way to a server's stdin, which its own thread writes.
///
/// A message waits as the text it will be written as, not as a `Value`: a
/// tree costs many times its text, and a server too busy to read (indexing)
/// leaves a `didChange` and a question per keystroke waiting here.
#[derive(Clone)]
pub(super) struct Writer(pub(super) Sender<String>);

impl Writer {
    pub(super) fn send(&self, msg: Value) -> Result<(), crossbeam_channel::SendError<String>> {
        self.0.send(msg.to_string())
    }
}

/// A dedicated writer thread: a server that stops reading its stdin must never
/// block the supervisor.
pub(super) fn spawn_writer(mut stdin: ChildStdin) -> Writer {
    let (tx, rx) = crossbeam_channel::unbounded::<String>();
    std::thread::spawn(move || {
        while let Ok(body) = rx.recv() {
            if write!(stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body).is_err() {
                break;
            }
            if stdin.flush().is_err() {
                break;
            }
        }
    });
    Writer(tx)
}

/// The largest message this will read from a server, in bytes.
///
/// A `Content-Length` is a number written by another program, and the buffer
/// for it used to be allocated on that word alone. Every question asked here
/// is about one file or one project's symbol names; anything past this is a
/// server that has lost its place in its own stream, and the answer to that is
/// to stop reading it rather than to make room.
pub(super) const MAX_MESSAGE: usize = 64 * 1024 * 1024;

/// How large a message buffer is worth keeping between messages. Past this the
/// buffer is let go rather than held for the rest of the session.
pub(super) const KEEP_BUFFER: usize = 1024 * 1024;

#[allow(clippy::too_many_arguments)]
pub(super) fn read_loop(
    // Any reader, so the loop can be tested with a pipe of bytes rather than
    // only with a server on the end of it: what it does with a header nobody
    // should send is exactly what a test wants to pin.
    stdout: impl std::io::Read,
    key: Key,
    // The process this reads, so its end is never taken for a replacement's.
    pid: u32,
    supervisor: Sender<LspMessage>,
    actions: Sender<Action>,
    writer: Writer,
    stderr_tail: Arc<Mutex<String>>,
    pending: Pending,
) {
    // Give the stderr drain a moment to catch a startup failure message.
    let why = |fallback: &str| -> String {
        std::thread::sleep(Duration::from_millis(120));
        let tail = stderr_tail
            .lock()
            .map(|t| t.trim().to_string())
            .unwrap_or_default();
        let last = tail.lines().rev().find(|l| !l.trim().is_empty());
        match last {
            Some(line) => line.trim().to_string(),
            None => fallback.to_string(),
        }
    };
    let mut reader = BufReader::new(stdout);
    // One buffer for every message this server ever sends, rather than one
    // allocation per message: a server publishing diagnostics as a project
    // builds sends thousands of them.
    let mut body: Vec<u8> = Vec::new();
    loop {
        // Headers.
        let mut length: Option<usize> = None;
        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) => {
                    let _ = supervisor.send(LspMessage::Internal(Internal::Exited(
                        key,
                        pid,
                        why("server closed stdout"),
                    )));
                    return;
                }
                Ok(_) => {}
                Err(e) => {
                    let _ = supervisor
                        .send(LspMessage::Internal(Internal::Exited(key, pid, why(&e.to_string()))));
                    return;
                }
            }
            let trimmed = line.trim_end();
            if trimmed.is_empty() {
                break;
            }
            if let Some(rest) = trimmed
                .strip_prefix("Content-Length:")
                .or_else(|| trimmed.strip_prefix("content-length:"))
            {
                length = rest.trim().parse().ok();
            }
        }

        let Some(len) = length else { continue };
        // The length is the *server's* word for how much to allocate, and
        // until this it was believed: a header saying a terabyte was a
        // terabyte asked for, and `panic = "abort"` means the editor goes with
        // it. Nothing this side of it asks a question whose answer is anywhere
        // near [`MAX_MESSAGE`] — the largest is a workspace symbol list — so a
        // header past that is a server this cannot talk to rather than a
        // message to make room for.
        if len > MAX_MESSAGE {
            let _ = supervisor.send(LspMessage::Internal(Internal::Exited(
                key,
                pid,
                format!("message of {len} bytes, past what this reads"),
            )));
            return;
        }
        body.clear();
        body.resize(len, 0);
        if reader.read_exact(&mut body).is_err() {
            let _ = supervisor.send(LspMessage::Internal(Internal::Exited(
                key,
                pid,
                why("truncated message"),
            )));
            return;
        }
        let parsed = serde_json::from_slice::<Value>(&body);
        // A reply that was once enormous must not leave its buffer that way
        // for the rest of the session; anything ordinary is kept and reused.
        if body.capacity() > KEEP_BUFFER {
            body = Vec::new();
        }
        let Ok(msg) = parsed else {
            continue;
        };

        let method = msg.get("method").and_then(|m| m.as_str());
        let id = msg.get("id").cloned();

        match (method, &id) {
            // Response to our `initialize`. What it can do comes with it, and
            // is the difference between asking it what it answers and finding
            // out by being refused.
            (None, Some(id)) if id == &json!(1) => {
                let caps = msg
                    .get("result")
                    .and_then(|r| r.get("capabilities"))
                    .cloned()
                    .unwrap_or(Value::Null);
                let _ = supervisor.send(LspMessage::Internal(Internal::Initialized(
                    key.clone(),
                    caps,
                )));
            }
            // A response to a query of ours. Anything we did not ask for is
            // not ours to answer, and the map is what tells the two apart.
            (None, Some(id)) => {
                let Some(id) = id.as_i64() else { continue };
                let Some((request, kind, about)) = pending.lock().ok().and_then(|mut m| m.remove(&id))
                else {
                    continue;
                };
                let reply = match msg.get("error") {
                    Some(error) => LspReply::Failed(
                        error
                            .get("message")
                            .and_then(|m| m.as_str())
                            .unwrap_or("request failed")
                            .to_string(),
                    ),
                    None => {
                        let result = msg.get("result").unwrap_or(&Value::Null);
                        match kind {
                            Ask::Hover => match parse_hover(result) {
                                Some(text) => LspReply::Hover(text),
                                None => LspReply::Empty,
                            },
                            Ask::Named => {
                                let named = parse_named(result);
                                match named.is_empty() {
                                    true => LspReply::Empty,
                                    false => LspReply::Named(named),
                                }
                            }
                            Ask::Symbols => {
                                let symbols = parse_symbols(result);
                                match symbols.is_empty() {
                                    true => LspReply::Empty,
                                    false => LspReply::Symbols(symbols),
                                }
                            }
                            Ask::Occurrences => {
                                let ranges = parse_ranges(result);
                                match ranges.is_empty() {
                                    true => LspReply::Empty,
                                    false => LspReply::Ranges(ranges),
                                }
                            }
                            Ask::Complete => {
                                let (items, incomplete) = parse_completions(result);
                                match items.is_empty() {
                                    true => LspReply::Empty,
                                    false => LspReply::Completions { items, incomplete },
                                }
                            }
                            Ask::Signature => match parse_signature(result) {
                                Some(signature) => LspReply::Signature(signature),
                                None => LspReply::Empty,
                            },
                            Ask::Naming => match parse_naming(result) {
                                Some((span, placeholder)) => {
                                    LspReply::Naming { span, placeholder }
                                }
                                None => LspReply::Empty,
                            },
                            // A rename and a code action carrying an edit are
                            // the same answer: a `WorkspaceEdit`.
                            Ask::Rename => {
                                let fixes = parse_workspace_edit(result);
                                match fixes.is_empty() {
                                    true => LspReply::Empty,
                                    false => LspReply::Edits(fixes),
                                }
                            }
                            Ask::Actions => {
                                let (rows, raw) = parse_code_actions(result);
                                // The offers themselves stay with the worker:
                                // running one is handing it back untouched.
                                let _ = supervisor.send(LspMessage::Internal(Internal::Offered(
                                    key.clone(),
                                    request,
                                    raw,
                                )));
                                match rows.is_empty() {
                                    true => LspReply::Empty,
                                    false => LspReply::Actions(rows),
                                }
                            }
                            Ask::Format => {
                                let edits = parse_edits(result);
                                match edits.is_empty() {
                                    true => LspReply::Empty,
                                    false => LspReply::Edits(vec![Fix::Edit {
                                        path: about.clone(),
                                        edits,
                                    }]),
                                }
                            }
                            // A command run on the server's side answers with
                            // nothing worth showing; what it *changed* arrives
                            // separately, as a request to apply an edit.
                            Ask::Execute => LspReply::Done,
                            _ => {
                                let locations = parse_locations(result);
                                if locations.is_empty() {
                                    LspReply::Empty
                                } else {
                                    LspReply::Locations(locations)
                                }
                            }
                        }
                    }
                };
                let _ = actions.send(Action::LspReply { request, reply });
            }
            (Some("textDocument/publishDiagnostics"), _) => {
                if let Some(params) = msg.get("params") {
                    // The server's own words, kept for the code action that
                    // will be asked about them, before ours are made out of
                    // them. Both from the one message: a second copy asked for
                    // later would be a copy of something else.
                    if let Some(path) = params
                        .get("uri")
                        .and_then(|u| u.as_str())
                        .and_then(uri_to_path)
                    {
                        let raw = params
                            .get("diagnostics")
                            .and_then(|d| d.as_array())
                            .cloned()
                            .unwrap_or_default();
                        let _ = supervisor.send(LspMessage::Internal(Internal::Published(
                            key.clone(),
                            path,
                            raw,
                        )));
                    }
                    if let Some((path, version, items)) = parse_diagnostics(params) {
                        let _ = actions.send(Action::Diagnostics { path, version, items });
                    }
                }
            }
            // What it is busy with. `begin` and `report` carry a title and a
            // message between them — "Indexing", "38/912" — and `end` says it
            // is over; anything else in the value is for a progress bar this
            // editor does not have.
            (Some("$/progress"), _) => {
                let value = msg.get("params").and_then(|p| p.get("value"));
                let kind = value.and_then(|v| v.get("kind")).and_then(|k| k.as_str());
                let word = |field: &str| {
                    value
                        .and_then(|v| v.get(field))
                        .and_then(|t| t.as_str())
                        .map(str::to_string)
                        .filter(|t| !t.trim().is_empty())
                };
                let what = match kind {
                    Some("end") => None,
                    _ => Some(match (word("title"), word("message")) {
                        (Some(title), Some(message)) => format!("{title}: {message}"),
                        (Some(one), None) | (None, Some(one)) => one,
                        (None, None) => "working".to_string(),
                    }),
                };
                let _ = supervisor.send(LspMessage::Internal(Internal::Working(key.clone(), what)));
            }
            // A server with something to say to the user. Errors and warnings
            // are the user's business — a project that will not load, a
            // toolchain that is missing; `info` and `log` are the server
            // talking to its own developers, and go nowhere.
            (Some("window/showMessage"), _) => {
                let params = msg.get("params");
                let level = params.and_then(|p| p.get("type")).and_then(|t| t.as_u64());
                let text = params
                    .and_then(|p| p.get("message"))
                    .and_then(|m| m.as_str())
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                if matches!(level, Some(1) | Some(2)) && !text.is_empty() {
                    let _ = actions.send(Action::Error(format!("{}: {text}", label_of(&key.0))));
                }
            }
            // The server changing the user's files, which is what a code
            // action that runs a command comes to: it does the work on its
            // side and sends back the edits it wants made.
            //
            // Answered `applied` before it has been: what applies it is the UI
            // thread, several channel hops away, and the alternative is
            // holding a language server's request open across a frame. What
            // the answer is *for* is a server deciding whether to try
            // something else, and there is nothing else for it to try — the
            // edits are on their way to the one place that can apply them.
            (Some("workspace/applyEdit"), Some(id)) => {
                let fixes = msg
                    .get("params")
                    .and_then(|p| p.get("edit"))
                    .map(parse_workspace_edit)
                    .unwrap_or_default();
                let _ = writer.send(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": { "applied": !fixes.is_empty() },
                }));
                if !fixes.is_empty() {
                    let _ = actions.send(Action::LspApplyEdit { fixes });
                }
            }
            // A question for the user, with the answers it offers: a project
            // to reload, a toolchain to fetch. Asked through the state, which
            // owns the dialogs; the answer comes back as `LspMessage::Answer`.
            (Some("window/showMessageRequest"), Some(id)) => {
                let params = msg.get("params");
                let message = params
                    .and_then(|p| p.get("message"))
                    .and_then(|m| m.as_str())
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                let choices: Vec<String> = params
                    .and_then(|p| p.get("actions"))
                    .and_then(|a| a.as_array())
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(|item| item.get("title")?.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let _ = actions.send(Action::LspQuestion {
                    server: key.0.clone(),
                    root: key.1.clone(),
                    id: id.clone(),
                    message,
                    choices,
                });
            }
            // What it was configured with. Answered by the supervisor, which
            // is where what the user said lives — see [`Internal::Configure`].
            (Some("workspace/configuration"), Some(id)) => {
                let sections: Vec<Option<String>> = msg
                    .get("params")
                    .and_then(|p| p.get("items"))
                    .and_then(|i| i.as_array())
                    .map(|items| {
                        items
                            .iter()
                            .map(|item| {
                                item.get("section")
                                    .and_then(|s| s.as_str())
                                    .map(str::to_string)
                            })
                            .collect()
                    })
                    .unwrap_or_else(|| vec![None]);
                let _ = supervisor.send(LspMessage::Internal(Internal::Configure(
                    key.clone(),
                    id.clone(),
                    sections,
                )));
            }
            // Server-to-client request: it will wait forever if we stay silent.
            (Some(m), Some(id)) => {
                let result = match m {
                    // The folder this server was started for. Null here is
                    // "the client has no folders", which is a thing we told it
                    // otherwise in `initialize`: a server asking again should
                    // hear the same answer, not a different one.
                    "workspace/workspaceFolders" => match &key.1 {
                        Some(root) => json!([{
                            "uri": dir_uri(root),
                            "name": root
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default(),
                        }]),
                        None => Value::Null,
                    },
                    _ => Value::Null,
                };
                let _ = writer.send(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
            }
            _ => {}
        }
    }
}
