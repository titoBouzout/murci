//! Language-server client.
//!
//! One subprocess per language, supervised on its own thread. Adding a server
//! is data (`SERVERS`), not code. Everything the UI thread does here is a
//! channel push; everything that comes back is an `Action`. A server that is
//! missing, slow, or wedged degrades the diagnostics layer and nothing else.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender};
use ropey::Rope;
use serde_json::{json, Value};

use crate::state::action::Action;
use crate::state::document::{Diagnostic, Severity};
use crate::syntax::Language;

/// The plugin registry: one row per language server.
pub struct ServerSpec {
    pub command: String,
    pub args: Vec<String>,
}

/// Registry lookup, overridable per language with e.g.
/// `TEXTEDITOR_LSP_RUST="/path/to/rust-analyzer --flag"`. An empty value
/// disables the server for that language.
pub fn spec_for(language: Language) -> Option<ServerSpec> {
    let key = format!("TEXTEDITOR_LSP_{}", language.lsp_id().to_uppercase());
    if let Ok(value) = std::env::var(&key) {
        let value = value.trim();
        if value.is_empty() {
            return None;
        }
        let mut parts = value.split_whitespace().map(str::to_string);
        let command = parts.next()?;
        return Some(ServerSpec {
            command,
            args: parts.collect(),
        });
    }

    let (command, args): (&str, &[&str]) = match language {
        Language::Rust => ("rust-analyzer", &[]),
        Language::Python => ("pyright-langserver", &["--stdio"]),
        Language::JavaScript => ("typescript-language-server", &["--stdio"]),
        Language::Json => ("vscode-json-language-server", &["--stdio"]),
        Language::Html => ("vscode-html-language-server", &["--stdio"]),
        Language::Css => ("vscode-css-language-server", &["--stdio"]),
        Language::Toml => ("taplo", &["lsp", "stdio"]),
        Language::Markdown | Language::PlainText => return None,
    };
    Some(ServerSpec {
        command: command.to_string(),
        args: args.iter().map(|a| a.to_string()).collect(),
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LspStatus {
    NotConfigured,
    NotInstalled(String),
    Starting(String),
    Running(String),
    Failed(String),
}

impl LspStatus {
    pub fn label(&self) -> String {
        match self {
            LspStatus::NotConfigured => "no server".into(),
            LspStatus::NotInstalled(c) => format!("{c} not found"),
            LspStatus::Starting(c) => format!("{c} starting…"),
            LspStatus::Running(c) => format!("{c}"),
            LspStatus::Failed(e) => format!("failed: {e}"),
        }
    }
}

pub enum LspMessage {
    SetWorkspace(PathBuf),
    DidOpen {
        path: PathBuf,
        language: Language,
        version: u64,
        text: Rope,
    },
    DidChange {
        path: PathBuf,
        language: Language,
        version: u64,
        text: Rope,
    },
    DidSave {
        path: PathBuf,
        language: Language,
    },
    DidClose {
        path: PathBuf,
        language: Language,
    },
    Shutdown,
    Internal(Internal),
}

pub enum Internal {
    Initialized(Language),
    Exited(Language, String),
}

#[derive(Clone)]
pub struct LspHandle {
    tx: Sender<LspMessage>,
}

impl LspHandle {
    pub fn set_workspace(&self, root: PathBuf) {
        let _ = self.tx.send(LspMessage::SetWorkspace(root));
    }
    pub fn did_open(&self, path: PathBuf, language: Language, version: u64, text: Rope) {
        let _ = self.tx.send(LspMessage::DidOpen {
            path,
            language,
            version,
            text,
        });
    }
    pub fn did_change(&self, path: PathBuf, language: Language, version: u64, text: Rope) {
        let _ = self.tx.send(LspMessage::DidChange {
            path,
            language,
            version,
            text,
        });
    }
    pub fn did_save(&self, path: PathBuf, language: Language) {
        let _ = self.tx.send(LspMessage::DidSave { path, language });
    }
    pub fn did_close(&self, path: PathBuf, language: Language) {
        let _ = self.tx.send(LspMessage::DidClose { path, language });
    }
    pub fn shutdown(&self) {
        let _ = self.tx.send(LspMessage::Shutdown);
    }
}

pub fn spawn(actions: Sender<Action>) -> LspHandle {
    let (tx, rx) = crossbeam_channel::unbounded();
    let self_tx = tx.clone();
    std::thread::Builder::new()
        .name("lsp-supervisor".into())
        .spawn(move || run(rx, self_tx, actions))
        .expect("spawn lsp supervisor");
    LspHandle { tx }
}

struct Server {
    child: Child,
    writer: Sender<Value>,
    initialized: bool,
    /// Notifications held back until `initialized` has been sent.
    queued: Vec<Value>,
    open: HashMap<PathBuf, u64>,
}

/// Coalesce `didChange` so a fast typist does not generate 60 full-document
/// syncs a second. The newest text per path wins.
const FLUSH_INTERVAL: Duration = Duration::from_millis(150);

fn run(rx: Receiver<LspMessage>, self_tx: Sender<LspMessage>, actions: Sender<Action>) {
    let mut servers: HashMap<Language, Server> = HashMap::new();
    let mut workspace: Option<PathBuf> = None;
    let mut pending: HashMap<PathBuf, (Language, u64, Rope)> = HashMap::new();
    let ticker = crossbeam_channel::tick(FLUSH_INTERVAL);

    loop {
        crossbeam_channel::select! {
            recv(rx) -> msg => {
                let Ok(msg) = msg else { break };
                match msg {
                    LspMessage::Shutdown => break,

                    LspMessage::SetWorkspace(root) => {
                        workspace = Some(root);
                        // Restart everything against the new root.
                        for (_, mut server) in servers.drain() {
                            let _ = server.child.kill();
                        }
                        pending.clear();
                    }

                    LspMessage::DidOpen { path, language, version, text } => {
                        let Some(server) = ensure(&mut servers, language, workspace.as_deref(), &self_tx, &actions) else { continue };
                        server.open.insert(path.clone(), version);
                        let params = json!({
                            "textDocument": {
                                "uri": file_uri(&path),
                                "languageId": language.lsp_id(),
                                "version": version,
                                "text": text.to_string(),
                            }
                        });
                        send_notification(server, "textDocument/didOpen", params);
                    }

                    LspMessage::DidChange { path, language, version, text } => {
                        pending.insert(path, (language, version, text));
                    }

                    LspMessage::DidSave { path, language } => {
                        flush_one(&mut servers, &mut pending, &path);
                        if let Some(server) = servers.get_mut(&language) {
                            send_notification(server, "textDocument/didSave", json!({
                                "textDocument": { "uri": file_uri(&path) }
                            }));
                        }
                    }

                    LspMessage::DidClose { path, language } => {
                        pending.remove(&path);
                        if let Some(server) = servers.get_mut(&language) {
                            server.open.remove(&path);
                            send_notification(server, "textDocument/didClose", json!({
                                "textDocument": { "uri": file_uri(&path) }
                            }));
                        }
                    }

                    LspMessage::Internal(Internal::Initialized(language)) => {
                        if let Some(server) = servers.get_mut(&language) {
                            server.initialized = true;
                            let _ = server.writer.send(json!({
                                "jsonrpc": "2.0",
                                "method": "initialized",
                                "params": {},
                            }));
                            for msg in std::mem::take(&mut server.queued) {
                                let _ = server.writer.send(msg);
                            }
                            let command = spec_for(language).map(|s| s.command).unwrap_or_default();
                            let _ = actions.send(Action::LspStatusChanged {
                                language,
                                status: LspStatus::Running(command),
                            });
                        }
                    }

                    LspMessage::Internal(Internal::Exited(language, why)) => {
                        servers.remove(&language);
                        let _ = actions.send(Action::LspStatusChanged {
                            language,
                            status: LspStatus::Failed(why),
                        });
                    }
                }
            }
            recv(ticker) -> _ => {
                if !pending.is_empty() {
                    let batch: Vec<_> = pending.drain().collect();
                    for (path, (language, version, text)) in batch {
                        let Some(server) = servers.get_mut(&language) else { continue };
                        if !server.open.contains_key(&path) { continue }
                        server.open.insert(path.clone(), version);
                        send_notification(server, "textDocument/didChange", json!({
                            "textDocument": { "uri": file_uri(&path), "version": version },
                            "contentChanges": [ { "text": text.to_string() } ],
                        }));
                    }
                }
            }
        }
    }

    for (_, mut server) in servers.drain() {
        let _ = server.writer.send(json!({
            "jsonrpc": "2.0", "id": 9999, "method": "shutdown", "params": null
        }));
        let _ = server
            .writer
            .send(json!({ "jsonrpc": "2.0", "method": "exit", "params": null }));
        std::thread::sleep(Duration::from_millis(50));
        let _ = server.child.kill();
    }
}

fn flush_one(
    servers: &mut HashMap<Language, Server>,
    pending: &mut HashMap<PathBuf, (Language, u64, Rope)>,
    path: &Path,
) {
    if let Some((language, version, text)) = pending.remove(path) {
        if let Some(server) = servers.get_mut(&language) {
            server.open.insert(path.to_path_buf(), version);
            send_notification(
                server,
                "textDocument/didChange",
                json!({
                    "textDocument": { "uri": file_uri(path), "version": version },
                    "contentChanges": [ { "text": text.to_string() } ],
                }),
            );
        }
    }
}

fn send_notification(server: &mut Server, method: &str, params: Value) {
    let msg = json!({ "jsonrpc": "2.0", "method": method, "params": params });
    if server.initialized {
        let _ = server.writer.send(msg);
    } else {
        server.queued.push(msg);
    }
}

fn ensure<'a>(
    servers: &'a mut HashMap<Language, Server>,
    language: Language,
    workspace: Option<&Path>,
    self_tx: &Sender<LspMessage>,
    actions: &Sender<Action>,
) -> Option<&'a mut Server> {
    if servers.contains_key(&language) {
        return servers.get_mut(&language);
    }
    let spec = match spec_for(language) {
        Some(s) => s,
        None => {
            let _ = actions.send(Action::LspStatusChanged {
                language,
                status: LspStatus::NotConfigured,
            });
            return None;
        }
    };

    let _ = actions.send(Action::LspStatusChanged {
        language,
        status: LspStatus::Starting(spec.command.clone()),
    });

    let mut command = Command::new(&spec.command);
    command
        .args(&spec.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(root) = workspace {
        command.current_dir(root);
    }

    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(e) => {
            let status = if e.kind() == std::io::ErrorKind::NotFound {
                LspStatus::NotInstalled(spec.command.clone())
            } else {
                LspStatus::Failed(e.to_string())
            };
            let _ = actions.send(Action::LspStatusChanged { language, status });
            return None;
        }
    };

    let stdin = child.stdin.take()?;
    let stdout = child.stdout.take()?;
    // Drain stderr so a chatty server can never fill its pipe and block, but
    // keep the tail: when a server dies on startup, that text is the only thing
    // that explains why.
    let stderr_tail: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    if let Some(stderr) = child.stderr.take() {
        let tail = Arc::clone(&stderr_tail);
        std::thread::spawn(move || {
            let mut sink = BufReader::new(stderr);
            let mut buf = [0u8; 4096];
            while let Ok(n) = sink.read(&mut buf) {
                if n == 0 {
                    break;
                }
                if let Ok(mut tail) = tail.lock() {
                    tail.push_str(&String::from_utf8_lossy(&buf[..n]));
                    let len = tail.chars().count();
                    if len > 600 {
                        *tail = tail.chars().skip(len - 600).collect();
                    }
                }
            }
        });
    }

    let writer = spawn_writer(stdin);
    let reader_tx = self_tx.clone();
    let reader_actions = actions.clone();
    let reader_writer = writer.clone();
    let reader_tail = Arc::clone(&stderr_tail);
    std::thread::Builder::new()
        .name(format!("lsp-reader-{}", language.name()))
        .spawn(move || {
            read_loop(
                stdout,
                language,
                reader_tx,
                reader_actions,
                reader_writer,
                reader_tail,
            )
        })
        .ok()?;

    let root_uri = workspace.map(dir_uri);
    let _ = writer.send(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "processId": std::process::id(),
            "clientInfo": { "name": "text-editor", "version": env!("CARGO_PKG_VERSION") },
            "rootUri": root_uri,
            "workspaceFolders": workspace.map(|w| json!([{
                "uri": dir_uri(w),
                "name": w.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            }])),
            "capabilities": {
                "textDocument": {
                    "synchronization": { "didSave": true, "dynamicRegistration": false },
                    "publishDiagnostics": { "relatedInformation": false },
                    "hover": { "contentFormat": ["plaintext"] },
                },
                "workspace": { "workspaceFolders": true, "configuration": true },
            },
        }
    }));

    servers.insert(
        language,
        Server {
            child,
            writer,
            initialized: false,
            queued: Vec::new(),
            open: HashMap::new(),
        },
    );
    servers.get_mut(&language)
}

/// A dedicated writer thread: a server that stops reading its stdin must never
/// block the supervisor.
fn spawn_writer(mut stdin: ChildStdin) -> Sender<Value> {
    let (tx, rx) = crossbeam_channel::unbounded::<Value>();
    std::thread::spawn(move || {
        while let Ok(msg) = rx.recv() {
            let body = msg.to_string();
            if write!(stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body).is_err() {
                break;
            }
            if stdin.flush().is_err() {
                break;
            }
        }
    });
    tx
}

fn read_loop(
    stdout: std::process::ChildStdout,
    language: Language,
    supervisor: Sender<LspMessage>,
    actions: Sender<Action>,
    writer: Sender<Value>,
    stderr_tail: Arc<Mutex<String>>,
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
    loop {
        // Headers.
        let mut length: Option<usize> = None;
        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) => {
                    let _ = supervisor.send(LspMessage::Internal(Internal::Exited(
                        language,
                        why("server closed stdout"),
                    )));
                    return;
                }
                Ok(_) => {}
                Err(e) => {
                    let _ = supervisor
                        .send(LspMessage::Internal(Internal::Exited(language, why(&e.to_string()))));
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
        let mut body = vec![0u8; len];
        if reader.read_exact(&mut body).is_err() {
            let _ = supervisor.send(LspMessage::Internal(Internal::Exited(
                language,
                why("truncated message"),
            )));
            return;
        }
        let Ok(msg) = serde_json::from_slice::<Value>(&body) else {
            continue;
        };

        let method = msg.get("method").and_then(|m| m.as_str());
        let id = msg.get("id").cloned();

        match (method, &id) {
            // Response to our `initialize`.
            (None, Some(id)) if id == &json!(1) => {
                let _ = supervisor.send(LspMessage::Internal(Internal::Initialized(language)));
            }
            (Some("textDocument/publishDiagnostics"), _) => {
                if let Some(params) = msg.get("params") {
                    if let Some((path, items)) = parse_diagnostics(params) {
                        let _ = actions.send(Action::Diagnostics { path, items });
                    }
                }
            }
            // Server-to-client request: it will wait forever if we stay silent.
            (Some(m), Some(id)) => {
                let result = match m {
                    "workspace/configuration" => {
                        let n = msg
                            .get("params")
                            .and_then(|p| p.get("items"))
                            .and_then(|i| i.as_array())
                            .map(|a| a.len())
                            .unwrap_or(1);
                        Value::Array(vec![Value::Null; n])
                    }
                    "workspace/workspaceFolders" => Value::Null,
                    _ => Value::Null,
                };
                let _ = writer.send(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
            }
            _ => {}
        }
    }
}

fn parse_diagnostics(params: &Value) -> Option<(PathBuf, Vec<Diagnostic>)> {
    let uri = params.get("uri")?.as_str()?;
    let path = uri_to_path(uri)?;
    let items = params.get("diagnostics")?.as_array()?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let range = item.get("range")?;
        let start = range.get("start")?;
        let end = range.get("end")?;
        out.push(Diagnostic {
            line: start.get("line")?.as_u64().unwrap_or(0) as usize,
            start_u16: start.get("character")?.as_u64().unwrap_or(0) as usize,
            end_line: end.get("line")?.as_u64().unwrap_or(0) as usize,
            end_u16: end.get("character")?.as_u64().unwrap_or(0) as usize,
            severity: match item.get("severity").and_then(|s| s.as_u64()).unwrap_or(1) {
                1 => Severity::Error,
                2 => Severity::Warning,
                3 => Severity::Info,
                _ => Severity::Hint,
            },
            message: item
                .get("message")
                .and_then(|m| m.as_str())
                .unwrap_or_default()
                .to_string(),
            source: item
                .get("source")
                .and_then(|s| s.as_str())
                .map(|s| s.to_string()),
        });
    }
    Some((path, out))
}

fn encode_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let mut out = String::with_capacity(raw.len() + 8);
    // Windows paths need a leading slash: file:///C:/…
    if !raw.starts_with('/') {
        out.push('/');
    }
    for byte in raw.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' | b':' => {
                out.push(byte as char)
            }
            b'\\' => out.push('/'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

pub fn file_uri(path: &Path) -> String {
    format!("file://{}", encode_path(path))
}

fn dir_uri(path: &Path) -> String {
    file_uri(path)
}

fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            if let Ok(byte) = u8::from_str_radix(hex, 16) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    let decoded = String::from_utf8(out).ok()?;
    // file:///C:/… on Windows.
    #[cfg(windows)]
    let decoded = decoded.trim_start_matches('/').to_string();
    Some(PathBuf::from(decoded))
}
