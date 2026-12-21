//! The supervisor thread: one loop owning every running server.

use super::*;
use std::collections::{BTreeMap, HashMap};
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use crossbeam_channel::{Receiver, Sender};
use ropey::Rope;
use serde_json::{json, Value};
use crate::state::action::Action;
use crate::state::document::Change;
use crate::syntax::Language;

/// Requests we are waiting on, shared with the reader thread — the one thing
/// the two sides both touch. Written by the supervisor when a query goes out,
/// read and removed by the reader when the answer comes back; a lock held for
/// one map operation, on neither the UI thread nor any hot path.
///
/// Ours, the kind, and the file it was about. The file is only read by one
/// answer — a formatter's, which is a list of edits with nothing in it saying
/// what they are edits *to* — but it is put here for all of them rather than
/// carried alongside, because a second map keyed by the same id is a second
/// map to keep in step.
pub(super) type Pending = Arc<Mutex<HashMap<i64, (u64, Ask, PathBuf)>>>;

pub(super) struct Server {
    child: Child,
    writer: Writer,
    /// The command that actually started, which is not always the first one we
    /// would have tried.
    command: String,
    initialized: bool,
    /// Notifications held back until `initialized` has been sent.
    queued: Vec<Value>,
    /// Edits held back the same way — as edits, not as the message they would
    /// become. What a `didChange` may say depends on what the server asked
    /// for, and it has not said yet: rendering one now would freeze it into
    /// the whole-file form for a server about to ask for the splices.
    held: HashMap<PathBuf, Batch>,
    /// Questions held back the same way, with what each of them is, so the one
    /// thing that can only be decided once the server has answered
    /// `initialize` — whether it answers this kind of question at all — is
    /// decided when they go rather than assumed when they were asked.
    queued_queries: Vec<(i64, Ask, Detail, Value)>,
    open: HashMap<PathBuf, u64>,
    /// The files in `open` that *we* opened to answer a question, oldest
    /// first, rather than because somebody is looking at them.
    ///
    /// A server answers about the files it has been told about and about no
    /// others: ask `typescript-language-server` what a type in `lib.dom.d.ts`
    /// is, and if nobody has that file open it answers null — which is
    /// indistinguishable from "there is nothing there", and is silent because
    /// it is the pointer that asked. So a question about a file the server has
    /// never heard of announces it first (`borrow`).
    ///
    /// Bounded, and closed again oldest-first: a session's worth of
    /// declarations followed one after another must not end with a hundred
    /// files held open in a server on this editor's behalf.
    borrowed: std::collections::VecDeque<PathBuf>,
    pending: Pending,
    /// What the server said it can do, from its `initialize` reply. Empty
    /// until then, which is why nothing that reads it happens before.
    caps: Value,
    /// Whether it takes a `didChange` as the splices or only as the whole
    /// file, which is the `textDocumentSync` it declared.
    incremental: bool,
    /// The last complaints it published about each open file, exactly as it
    /// wrote them.
    ///
    /// Kept as the server's own JSON because that is what a code action wants
    /// to be asked about: the protocol says the `context.diagnostics` of a
    /// `codeAction` request are the diagnostics the server itself published,
    /// and several servers carry a `data` blob in one that only they can read
    /// — parse it into our own shape and hand back a reconstruction and the
    /// fix it offers is a fix for something else. Bounded by the files that
    /// are open, and dropped with each of them.
    diagnostics: HashMap<PathBuf, Vec<Value>>,
    /// The last list of code actions this server offered, and the request it
    /// answered. Kept for the same reason the diagnostics are: what runs an
    /// offer is the offer itself, given back exactly as it arrived.
    ///
    /// One list, not a list per request: a person is looking at one list of
    /// offers, and the numbers in an older one mean something else.
    offered: Option<(u64, Vec<Value>)>,
    /// Questions sent and not yet answered, with when they stop being worth
    /// waiting for. Pushed in order, so it is sorted by deadline and the next
    /// one to expire is the front.
    waiting: std::collections::VecDeque<(Instant, i64)>,
    /// Questions in a row that were never answered. A server that has stopped
    /// answering is not a server that has crashed — nothing dies, nothing is
    /// reported, and the editor waits forever — so this is what turns one into
    /// the other.
    silent: u32,
    /// Protocol request ids. `1` is `initialize`, so queries start past it.
    next_id: i64,
}

/// Coalesce `didChange` so a fast typist does not generate 60 full-document
/// syncs a second. The newest text per path wins.
pub(super) const FLUSH_INTERVAL: Duration = Duration::from_millis(150);

/// How long a crash is remembered when counting how badly a server is doing.
/// One crash an hour is a server that hit something odd and should come back;
/// three inside ten minutes is a server that cannot survive what we hand it.
/// Minutes, not seconds: a type-checker running out of memory takes that long
/// to fill it, and a shorter window restarted it into the same wall forever.
pub(super) const CRASH_WINDOW: Duration = Duration::from_secs(10 * 60);
pub(super) const MAX_CRASHES: u32 = 3;

/// Questions in a row a server may leave unanswered before it is treated as
/// wedged and killed — which is a crash as far as everything else here is
/// concerned, so the files come back on its replacement.
pub(super) const MAX_SILENT: u32 = 3;

/// How much of a server's stderr is kept: enough to read what it said about
/// the last thing that went wrong, never a session's worth of chatter.
pub(super) const LOG_KEEP: usize = 64 * 1024;

/// The end of what a server wrote to stderr, as bytes.
pub(super) type Log = Arc<Mutex<Vec<u8>>>;

/// Add what a server wrote to its log, keeping about `keep` bytes of it.
///
/// Bytes, decoded when read: a character split across two reads is whole by
/// then. Trimmed only once it reaches twice `keep`, not shifted on every
/// read, and at a line's start, so what is kept reads from one.
pub(super) fn keep_tail(tail: &mut Vec<u8>, more: &[u8], keep: usize) {
    tail.extend_from_slice(more);
    if tail.len() > 2 * keep {
        let cut = tail.len() - keep;
        let cut = tail[cut..].iter().position(|b| *b == b'\n').map_or(cut, |at| cut + at + 1);
        tail.drain(..cut);
    }
}

/// A log as text.
pub(super) fn read_log(log: &Log) -> String {
    log.lock().map(|bytes| String::from_utf8_lossy(&bytes).into_owned()).unwrap_or_default()
}

/// The edits in hand for one file, waiting for the flush.
///
/// Both forms of the same thing: the splices, and the text they produce. Which
/// one is sent is the server's answer to `textDocumentSync`, and a batch may
/// be built before any server has answered anything — so it carries both and
/// the flush picks. `changes` is `None` once anything in the batch could not
/// be described as splices: from there the batch is the text, whatever else
/// arrives.
pub(super) struct Batch {
    key: Key,
    version: u64,
    text: Rope,
    changes: Option<Vec<Change>>,
}

/// What the worker's half of `lsp.json` comes to. Not the whole of it: the
/// hover delay is the widget's and the popup width is the formatter's.
#[derive(Clone)]
pub(super) struct Tuning {
    /// How long a question may go unanswered. `None` when the user turned the
    /// waiting off, and then nothing is ever given up on.
    timeout: Option<Duration>,
    /// What the user said about each server, by the name it is started under.
    /// Empty until the settings arrive, which is before any server does: the
    /// first thing the state does with `lsp.json` is send it here.
    servers: Arc<BTreeMap<String, crate::user::lsp::Server>>,
}

impl Default for Tuning {
    /// What holds between the worker starting and the settings arriving,
    /// which is a moment: nothing said about any server, and the same wait
    /// `lsp.json` ships with, so a question asked in that moment cannot hang
    /// forever.
    fn default() -> Tuning {
        Tuning {
            timeout: Some(Duration::from_secs(30)),
            servers: Arc::new(BTreeMap::new()),
        }
    }
}

impl Tuning {
    /// What was said about the server started as `command`, if anything.
    ///
    /// By the name in the registry — `rust-analyzer`, `pylsp` — which is what
    /// a person writing the file knows it as, and not the absolute path it may
    /// have resolved to on this machine.
    fn of(&self, command: &str) -> Option<&crate::user::lsp::Server> {
        self.servers.get(command)
    }
}

pub(super) fn run(
    rx: Receiver<LspMessage>,
    self_tx: Sender<LspMessage>,
    actions: Sender<Action>,
    registry: Registry,
) {
    let mut servers: HashMap<Key, Server> = HashMap::new();
    let mut pending: HashMap<PathBuf, Batch> = HashMap::new();
    let mut tuning = Tuning::default();
    // When each server last died, and how many times in a row it has been
    // dying. One entry per language/root that has ever crashed, which is
    // bounded by the servers there are, not by the crashes.
    let mut crashes: HashMap<Key, (Instant, u32)> = HashMap::new();
    // The end of what each server wrote to stderr, at most [`LOG_KEEP`] bytes.
    // Outlives the process, because a server that died is the one whose log
    // is worth reading; bounded by the servers there are, like `crashes`.
    let mut logs: HashMap<Key, Log> = HashMap::new();
    // The roots that are folders on a sidebar, from the last `Roots`. Only
    // these are ever a server's working directory — see [`working_dir`]. Empty
    // until the first one arrives, which errs the safe way: a server started
    // before the state has said anything runs in a folder of ours.
    let mut on_show: Vec<PathBuf> = Vec::new();
    // When the edits in hand are due at the server. Set by the first change of
    // a batch and cleared when the batch goes, rather than a ticker that runs
    // for the life of the process: with nothing to send there is nothing to
    // wake up for, and an editor sitting idle should let its threads sit too.
    // A deadline rather than a timer restarted per message, or a fast typist
    // would push the flush ahead of themselves and the server would hear
    // nothing until they stopped.
    let mut due: Option<Instant> = None;

    loop {
        let flush = match due {
            Some(at) => crossbeam_channel::at(at),
            None => crossbeam_channel::never(),
        };
        // The next question to run out of patience, across every server. One
        // timer for all of them rather than one per request: they are pushed
        // in the order they were sent and every one of them waits the same
        // time, so the front of each queue is the only candidate, and with
        // nothing in flight there is nothing to wake up for.
        let overdue = match servers.values().filter_map(|s| s.waiting.front()).map(|(at, _)| *at).min() {
            Some(at) => crossbeam_channel::at(at),
            None => crossbeam_channel::never(),
        };
        crossbeam_channel::select! {
            recv(rx) -> msg => {
                let Ok(msg) = msg else { break };
                match msg {
                    LspMessage::Shutdown => break,

                    LspMessage::Roots { roots, on_show: shown } => {
                        // Kept for as long as the worker runs: a server is
                        // started lazily, long after the roots were declared,
                        // and this is what says whether its root is a folder
                        // somebody is looking at.
                        on_show = shown;
                        // A server whose project nobody is looking at any more
                        // is a subprocess holding an index of a folder nothing
                        // refers to. Declared rather than diffed, so no call
                        // site can leak one by forgetting to pair a close with
                        // an open.
                        let dead: Vec<Key> = servers
                            .keys()
                            .filter(|(_, root)| !roots.contains(root))
                            .cloned()
                            .collect();
                        for key in dead {
                            let had_files = servers
                                .remove(&key)
                                .is_some_and(|server| retire(server, &actions, "the language server was stopped"));
                            pending.retain(|_, batch| batch.key != key);
                            logs.remove(&key);
                            // A root nobody is in should have no files in it
                            // either, so this is a disagreement rather than a
                            // tidy-up: something is still open on a server
                            // being killed. Reported like a crash — the files
                            // are announced again, to the server whose project
                            // they are in now — because a document left
                            // pointing at a killed server is the same silence,
                            // whichever of us was wrong about the root.
                            if had_files {
                                for language in registry.languages(&key.0) {
                                    let _ = actions.send(Action::LspServerLost {
                                        language,
                                        root: key.1.clone(),
                                        reopen: true,
                                    });
                                }
                            }
                        }
                    }

                    LspMessage::Server { op, language, root } => {
                        let Some(key) = registry.key(language, root) else { continue };
                        if op == ServerOp::Log {
                            let log = logs.get(&key).map(read_log);
                            let _ = actions.send(Action::LspLog { server: label_of(&key.0).to_string(), language, root: key.1.clone(), log });
                            continue;
                        }
                        let had_files = servers
                            .remove(&key)
                            .is_some_and(|server| retire(server, &actions, "the language server was stopped"));
                        pending.retain(|_, batch| batch.key != key);
                        // Asked for by name, so the strikes against it are
                        // forgiven: a restart is somebody trying again.
                        crashes.remove(&key);
                        // A restart says nothing here: the files it hands back
                        // start the replacement, and that says `Starting`.
                        if op == ServerOp::Stop {
                            registry.announce(&actions, &key, LspStatus::Stopped);
                        }
                        // A restart hands back every language it answers for,
                        // with files or without: one whose server had given up
                        // has files announced nowhere, waiting for exactly this.
                        if had_files || op == ServerOp::Restart {
                            for language in registry.languages(&key.0) {
                                let _ = actions.send(Action::LspServerLost {
                                    language,
                                    root: key.1.clone(),
                                    reopen: op == ServerOp::Restart,
                                });
                            }
                        }
                    }

                    LspMessage::Answer { asked, choice } => {
                        // Only to the process that asked: a server restarted
                        // since then is not waiting, and never sent that id.
                        let server = servers
                            .get(&(asked.server, asked.root))
                            .filter(|server| server.child.id() == asked.pid);
                        if let Some(server) = server {
                            let result = choice.map_or(Value::Null, |title| json!({ "title": title }));
                            let _ = server.writer.send(json!({ "jsonrpc": "2.0", "id": asked.id, "result": result }));
                        }
                    }

                    LspMessage::DidOpen { path, language, root, version, text } => {
                        // Whatever was in hand for this file described the
                        // conversation before this one: the server is about to
                        // be given the text itself.
                        pending.remove(&path);
                        let Some(server) = ensure(&mut servers, &mut logs, &crashes, &registry, language, root, &on_show, &self_tx, &actions, &tuning) else { continue };
                        // If we were holding it open to answer a question, give
                        // it back first: what follows is the same file with a
                        // rope behind it, and two `didOpen`s for one file is a
                        // thing no server is promised.
                        give_back(server, &path);
                        // Including any held back for it: this is the file,
                        // and edits to the version before it are not.
                        server.held.remove(&path);
                        server.open.insert(path.clone(), version);
                        let params = json!({
                            "textDocument": {
                                "uri": file_uri(&path),
                                "languageId": open_id(language),
                                "version": version,
                                "text": text.to_string(),
                            }
                        });
                        send_notification(server, "textDocument/didOpen", params);
                    }

                    LspMessage::DidChange { path, language, root, version, text, changes } => {
                        // Coalesced, but the splices are *appended* rather than
                        // replaced: the newest text is the whole answer only if
                        // the whole batch is going as text. One of them arriving
                        // without splices makes the batch textual for good —
                        // half a description of how a file got here is worse
                        // than none.
                        let Some(key) = registry.key(language, root) else { continue };
                        match pending.get_mut(&path) {
                            Some(batch) if batch.key == key => {
                                batch.version = version;
                                batch.text = text;
                                match (batch.changes.as_mut(), changes) {
                                    (Some(held), Some(more)) => held.extend(more),
                                    _ => batch.changes = None,
                                }
                            }
                            _ => {
                                pending.insert(path, Batch { key, version, text, changes });
                            }
                        }
                        // The first change of a batch decides when the batch
                        // goes; the ones after it ride along with it.
                        due.get_or_insert_with(|| Instant::now() + FLUSH_INTERVAL);
                    }

                    // The question is off. The reply is dropped by whoever
                    // asked either way; this is about the server, which is
                    // otherwise still working on it.
                    LspMessage::Cancel(request) => {
                        for server in servers.values_mut() {
                            let found = server.pending.lock().ok().and_then(|mut map| {
                                let id = map.iter().find(|(_, (r, ..))| *r == request).map(|(id, _)| *id)?;
                                map.remove(&id);
                                Some(id)
                            });
                            if let Some(id) = found {
                                server.waiting.retain(|(_, waiting)| *waiting != id);
                                // Still held for a server that is starting: it never
                                // goes, so there is nothing to call off there.
                                let held = server.queued_queries.len();
                                server.queued_queries.retain(|(queued, ..)| *queued != id);
                                if server.queued_queries.len() < held {
                                    break;
                                }
                                let _ = server.writer.send(json!({
                                    "jsonrpc": "2.0",
                                    "method": "$/cancelRequest",
                                    "params": { "id": id },
                                }));
                                break;
                            }
                        }
                    }

                    LspMessage::Settings { answer_timeout_ms, servers: configured } => {
                        tuning = Tuning {
                            timeout: (answer_timeout_ms > 0)
                                .then(|| Duration::from_millis(answer_timeout_ms)),
                            servers: configured,
                        };
                        // The servers already running hear the half of it that
                        // can reach them: what they were *started* with is
                        // what they were started with, but what they were told
                        // about their settings is a notification they take at
                        // any time. Told rather than made to ask — a server
                        // that pulls instead will pull, and gets the same
                        // answer from the same place.
                        for server in servers.values_mut() {
                            let settings = tuning
                                .of(&server.command)
                                .map(|s| s.settings.clone())
                                .unwrap_or(Value::Null);
                            if settings.is_null() {
                                continue;
                            }
                            send_notification(
                                server,
                                "workspace/didChangeConfiguration",
                                json!({ "settings": settings }),
                            );
                        }
                    }

                    LspMessage::Query { request, kind, path, language, root, line, character, detail } => {
                        // Whatever is queued for this file goes first: an
                        // answer about text the server has not been told about
                        // yet is an answer about the wrong file.
                        flush_one(&mut servers, &mut pending, &path);
                        let given_up = registry.key(language, root.clone()).is_some_and(|key| given_up(&crashes, &key));
                        let Some(server) = ensure(&mut servers, &mut logs, &crashes, &registry, language, root, &on_show, &self_tx, &actions, &tuning) else {
                            let why = match given_up {
                                true => "it kept crashing: restart it to try again".to_string(),
                                false => format!("no server for {}", language.name()),
                            };
                            let _ = actions.send(Action::LspReply { request, reply: LspReply::Failed(why) });
                            continue;
                        };
                        // A question about a file it has never been told about
                        // is a question about nothing, and the nothing comes
                        // back as an empty answer: this is where a declaration
                        // in a `.d.ts` nobody has open stops being unanswerable.
                        // `workspace/symbol` is the exception — it names a file
                        // only to say which server to ask.
                        if kind != Ask::Named && !server.open.contains_key(&path) {
                            borrow(server, &path);
                        }
                        // A question it said it does not answer is a round trip
                        // to be told so. Only once it has said — before that
                        // the question waits with the rest.
                        if server.initialized && !provides(&server.caps, kind, &detail) {
                            let _ = actions.send(Action::LspReply {
                                request,
                                reply: LspReply::Failed(format!(
                                    "{} does not answer {}",
                                    server.command,
                                    kind.label()
                                )),
                            });
                            continue;
                        }
                        let id = server.next_id;
                        server.next_id += 1;
                        if let Ok(mut map) = server.pending.lock() {
                            map.insert(id, (request, kind, path.clone()));
                        }
                        let complaints = server.diagnostics.get(&path).cloned().unwrap_or_default();
                        let params = query_params(&path, kind, line, character, &detail, complaints);
                        let msg = json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "method": kind.method(&detail),
                            "params": params,
                        });
                        if server.initialized {
                            if let Some(timeout) = tuning.timeout {
                                server.waiting.push_back((Instant::now() + timeout, id));
                            }
                            let _ = server.writer.send(msg);
                        } else {
                            server.queued_queries.push((id, kind, detail, msg));
                        }
                    }

                    // One of the offers this server made, given back to it.
                    //
                    // An offer carries an edit, or a command, or both — and
                    // when it carries both the protocol is explicit about the
                    // order: the edit first, then the command. So the edit
                    // goes back as this question's answer and the command
                    // becomes a question of its own, which is the only reason
                    // one message can turn into two.
                    LspMessage::Invoke { request, answer, index, path, language, root } => {
                        let reply = |reply| {
                            let _ = actions.send(Action::LspReply { request, reply });
                        };
                        // Whatever is queued for this file goes first, for the
                        // reason a query does it: a command run against text
                        // the server has not been told about is a command run
                        // against the wrong file.
                        flush_one(&mut servers, &mut pending, &path);
                        let server = registry.key(language, root).and_then(|key| servers.get_mut(&key));
                        let Some(server) = server else {
                            reply(LspReply::Failed(format!("no server for {}", language.name())));
                            continue;
                        };
                        // The list this number counts into is the one that is
                        // still on screen, or the number means something else.
                        let item = match &server.offered {
                            Some((from, items)) if *from == answer => items.get(index).cloned(),
                            _ => None,
                        };
                        let Some(item) = item else {
                            reply(LspReply::Failed("that offer is no longer on the table".into()));
                            continue;
                        };
                        let edit = item.get("edit").map(parse_workspace_edit).unwrap_or_default();
                        if !edit.is_empty() {
                            reply(LspReply::Edits(edit));
                        }
                        // A command is the server doing it on its own side,
                        // and what comes back from one is nothing: the changes
                        // it makes arrive as a `workspace/applyEdit` of its
                        // own, which is a request to us and is answered where
                        // the rest of them are.
                        let Some(command) = item.get("command") else {
                            if item.get("edit").is_none() {
                                reply(LspReply::Failed("that offer does nothing".into()));
                            }
                            continue;
                        };
                        // A `Command` may itself be the whole item — some
                        // servers answer `codeAction` with bare commands — in
                        // which case its `command` field is the name.
                        let command = match command.get("command") {
                            Some(_) => command.clone(),
                            None => item.clone(),
                        };
                        let id = server.next_id;
                        server.next_id += 1;
                        if let Ok(mut map) = server.pending.lock() {
                            map.insert(id, (request, Ask::Execute, path.clone()));
                        }
                        let msg = json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "method": "workspace/executeCommand",
                            "params": {
                                "command": command.get("command").cloned().unwrap_or(Value::Null),
                                "arguments": command.get("arguments").cloned().unwrap_or(json!([])),
                            },
                        });
                        if server.initialized {
                            if let Some(timeout) = tuning.timeout {
                                server.waiting.push_back((Instant::now() + timeout, id));
                            }
                            let _ = server.writer.send(msg);
                        } else {
                            server.queued_queries.push((id, Ask::Execute, Detail::None, msg));
                        }
                    }

                    LspMessage::DidSave { path, language, root } => {
                        flush_one(&mut servers, &mut pending, &path);
                        if let Some(server) = registry.key(language, root).and_then(|key| servers.get_mut(&key)) {
                            send_notification(server, "textDocument/didSave", json!({
                                "textDocument": { "uri": file_uri(&path) }
                            }));
                        }
                    }

                    LspMessage::DidClose { path, language, root } => {
                        pending.remove(&path);
                        if let Some(server) = registry.key(language, root).and_then(|key| servers.get_mut(&key)) {
                            server.open.remove(&path);
                            server.held.remove(&path);
                            server.diagnostics.remove(&path);
                            send_notification(server, "textDocument/didClose", json!({
                                "textDocument": { "uri": file_uri(&path) }
                            }));
                        }
                    }

                    LspMessage::Internal(Internal::Initialized(key, caps)) => {
                        // Every language this one answers for: the trigger
                        // characters and the status below are the server's, and
                        // the editor files both of them per language.
                        let languages: Vec<Language> = registry.languages(&key.0).collect();
                        // The characters this server wants to be asked at:
                        // `.` for nearly everything, `::` for rust-analyzer,
                        // a quote for the servers that complete a path inside
                        // a string. Said once, when the server says what it
                        // can do, and read by the editor to decide whether a
                        // keystroke is worth a round trip — a list that only
                        // ever opened on a letter would never open after the
                        // dot, which is where completion earns its keep.
                        //
                        // Per language and project, like the status beside
                        // it: two projects can run two versions of a server.
                        let triggers: Vec<char> = caps
                            .get("completionProvider")
                            .and_then(|c| c.get("triggerCharacters"))
                            .and_then(|t| t.as_array())
                            .map(|list| {
                                list.iter()
                                    .filter_map(|c| c.as_str())
                                    .filter_map(|c| c.chars().next_back())
                                    .collect()
                            })
                            .unwrap_or_default();
                        if !triggers.is_empty() {
                            for language in &languages {
                                let _ = actions.send(Action::LspTriggers {
                                    language: *language,
                                    root: key.1.clone(),
                                    chars: triggers.clone(),
                                });
                            }
                        }
                        if let Some(server) = servers.get_mut(&key) {
                            server.initialized = true;
                            server.incremental = sync_kind(&caps) == 2;
                            server.caps = caps;
                            let _ = server.writer.send(json!({
                                "jsonrpc": "2.0",
                                "method": "initialized",
                                "params": {},
                            }));
                            // What `lsp.json` says this one is to be
                            // configured with, pushed at it now that it is
                            // listening. Servers are split about half and half
                            // on whether they take this or pull it, and the
                            // ones that pull get the same answer from the same
                            // place — so saying it is never wrong, and not
                            // saying it leaves the pushers on their defaults.
                            let settings = tuning
                                .of(&server.command)
                                .map(|s| s.settings.clone())
                                .unwrap_or(Value::Null);
                            if !settings.is_null() {
                                let _ = server.writer.send(json!({
                                    "jsonrpc": "2.0",
                                    "method": "workspace/didChangeConfiguration",
                                    "params": { "settings": settings },
                                }));
                            }
                            for msg in std::mem::take(&mut server.queued) {
                                let _ = server.writer.send(msg);
                            }
                            // Then the edits made while it was starting, in
                            // the form it has just asked for — after the
                            // `didOpen`s above, which are what they are edits
                            // to.
                            for (path, batch) in std::mem::take(&mut server.held) {
                                send_change(server, &path, batch);
                            }
                            // The questions asked while it was starting, now
                            // that there is an answer to whether it takes them.
                            for (id, kind, detail, msg) in std::mem::take(&mut server.queued_queries) {
                                if provides(&server.caps, kind, &detail) {
                                    if let Some(timeout) = tuning.timeout {
                                        server.waiting.push_back((Instant::now() + timeout, id));
                                    }
                                    let _ = server.writer.send(msg);
                                    continue;
                                }
                                let asked = server.pending.lock().ok().and_then(|mut m| m.remove(&id));
                                if let Some((request, kind, _)) = asked {
                                    let _ = actions.send(Action::LspReply {
                                        request,
                                        reply: LspReply::Failed(format!(
                                            "{} does not answer {}",
                                            server.command,
                                            kind.label()
                                        )),
                                    });
                                }
                            }
                            registry.announce(&actions, &key, LspStatus::Running(server.command.clone()));
                        }
                    }

                    LspMessage::Internal(Internal::Working(key, what)) => {
                        let Some(server) = servers.get_mut(&key) else { continue };
                        // A server that is talking is not a server that has
                        // stopped: every question in flight gets its wait back,
                        // and the tally of unanswered ones is cleared. Without
                        // this the timeout kills exactly the servers that are
                        // being honest about taking a while.
                        if let Some(timeout) = tuning.timeout {
                            let deadline = Instant::now() + timeout;
                            for (at, _) in server.waiting.iter_mut() {
                                *at = deadline;
                            }
                        }
                        server.silent = 0;
                        let status = match what {
                            Some(what) => LspStatus::Working(what),
                            None => LspStatus::Running(server.command.clone()),
                        };
                        registry.announce(&actions, &key, status);
                    }

                    // What changed on disk, for the servers that care: a branch
                    // switched under the editor, a dependency installed. Only
                    // the files the tree is already watching, which is what
                    // there is — nothing here starts watching anything, and a
                    // server that wants to know about a whole tree has to watch
                    // it itself.
                    LspMessage::Watched(paths) => {
                        if servers.is_empty() {
                            continue;
                        }
                        let events: Vec<(&PathBuf, Value)> = paths
                            .iter()
                            .map(|path| {
                                // 1 created, 2 changed, 3 deleted. The stat is
                                // here rather than at the caller because here
                                // is off the UI thread, and it is one per
                                // change actually reported.
                                let kind = if path.exists() { 2 } else { 3 };
                                (path, json!({ "uri": file_uri(path), "type": kind }))
                            })
                            .collect();
                        for ((_, root), server) in servers.iter_mut() {
                            let changes: Vec<&Value> = events
                                .iter()
                                // Its own project, and whatever it has open
                                // outside it — a dependency it sent us to.
                                .filter(|(path, _)| watches(root.as_deref(), path) || server.open.contains_key(*path))
                                .map(|(_, event)| event)
                                .collect();
                            if changes.is_empty() {
                                continue;
                            }
                            send_notification(
                                server,
                                "workspace/didChangeWatchedFiles",
                                json!({ "changes": changes }),
                            );
                        }
                    }

                    // The complaints as the server wrote them, kept for the
                    // code action that will be asked about them. Only for a
                    // file it still has open: a publish that crosses a close
                    // would otherwise leave a file's worth of JSON behind
                    // nothing ever asks about again.
                    LspMessage::Internal(Internal::Offered(key, request, items)) => {
                        if let Some(server) = servers.get_mut(&key) {
                            server.offered = Some((request, items));
                        }
                    }

                    LspMessage::Internal(Internal::Published(key, path, items)) => {
                        if let Some(server) =
                            servers.get_mut(&key).filter(|s| s.open.contains_key(&path))
                        {
                            server.diagnostics.insert(path, items);
                        }
                    }

                    LspMessage::Internal(Internal::Configure(key, id, sections)) => {
                        let Some(server) = servers.get(&key) else { continue };
                        let settings = tuning.of(&server.command).map(|s| &s.settings);
                        let answer: Vec<Value> = sections
                            .iter()
                            .map(|section| match (settings, section) {
                                (Some(settings), Some(section)) => crate::user::lsp::section_of(settings, section),
                                // No section asked for is the whole of what we
                                // were told; nothing configured is the honest
                                // null, which every server reads as "use your
                                // own defaults".
                                (Some(settings), None) => settings.clone(),
                                (None, _) => Value::Null,
                            })
                            .collect();
                        let _ = server.writer.send(json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": Value::Array(answer),
                        }));
                    }

                    LspMessage::Internal(Internal::Exited(key, pid, why)) => {
                        // A process killed on purpose saying so late: its
                        // replacement, if there is one, is not the one that ended.
                        if servers.get(&key).is_none_or(|server| server.child.id() != pid) {
                            continue;
                        }
                        // A reader that gave up on a garbled stream leaves the
                        // process running, and nothing else would ever end it.
                        let had_files = servers.remove(&key).is_some_and(|server| retire(server, &actions, &why));
                        // A crash is not the end of the server, it is the end
                        // of *that* process: the files are still open in the
                        // editor and the user is still typing in them. Unless
                        // it is dying as fast as it starts — a file that makes
                        // tsserver run out of heap makes it run out again the
                        // moment we hand it back, and a respawn loop is worse
                        // than no server at all.
                        let now = Instant::now();
                        let strikes = match crashes.get(&key) {
                            Some((at, n)) if now.duration_since(*at) < CRASH_WINDOW => n + 1,
                            _ => 1,
                        };
                        crashes.insert(key.clone(), (now, strikes));
                        registry.announce(&actions, &key, LspStatus::Failed(why));
                        for language in registry.languages(&key.0) {
                            let _ = actions.send(Action::LspServerLost {
                                language,
                                root: key.1.clone(),
                                reopen: had_files && strikes <= MAX_CRASHES,
                            });
                        }
                    }
                }
            }
            recv(flush) -> _ => {
                due = None;
                if !pending.is_empty() {
                    let batch: Vec<_> = pending.drain().collect();
                    for (path, batch) in batch {
                        let Some(server) = servers.get_mut(&batch.key) else { continue };
                        if !server.open.contains_key(&path) { continue }
                        server.open.insert(path.clone(), batch.version);
                        send_change(server, &path, batch);
                    }
                }
            }
            // Questions that have gone unanswered long enough to say so. A
            // server that answers nothing and dies of nothing is the one
            // failure the editor could not see: the popup never opened, the
            // status line said "hover…" for the rest of the afternoon.
            recv(overdue) -> _ => {
                let now = Instant::now();
                let mut wedged: Vec<Key> = Vec::new();
                for (key, server) in servers.iter_mut() {
                    while server.waiting.front().is_some_and(|(at, _)| *at <= now) {
                        let (_, id) = server.waiting.pop_front().expect("just looked at it");
                        // Answered, and this is only the deadline outliving the
                        // reply: the reader takes it out of the map as it lands,
                        // which is the one place the two threads meet.
                        let Some((request, kind, _)) = server.pending.lock().ok().and_then(|mut m| m.remove(&id))
                        else {
                            server.silent = 0;
                            continue;
                        };
                        server.silent += 1;
                        let _ = actions.send(Action::LspReply {
                            request,
                            reply: LspReply::Failed(format!(
                                "{} did not answer the {}",
                                server.command,
                                kind.label()
                            )),
                        });
                    }
                    if server.silent >= MAX_SILENT {
                        wedged.push(key.clone());
                    }
                }
                // Killed, which the reader sees as the end of stdout and
                // reports as a crash — so the files come back on its
                // replacement by the one path that does that.
                for key in wedged {
                    if let Some(server) = servers.get_mut(&key) {
                        let _ = server.child.kill();
                    }
                }
            }
        }
    }

    // Asked all at once and waited for together, so a server that writes its
    // index on the way out gets to, and ten of them cost no more than one.
    let mut leaving: Vec<Server> = servers.drain().map(|(_, server)| server).collect();
    for server in &mut leaving {
        let _ = server.writer.send(json!({
            "jsonrpc": "2.0", "id": 9999, "method": "shutdown", "params": null
        }));
        let _ = server
            .writer
            .send(json!({ "jsonrpc": "2.0", "method": "exit", "params": null }));
    }
    let until = Instant::now() + Duration::from_millis(500);
    while Instant::now() < until && leaving.iter_mut().any(|server| matches!(server.child.try_wait(), Ok(None))) {
        std::thread::sleep(Duration::from_millis(5));
    }
    for server in &mut leaving {
        let _ = server.child.kill();
        let _ = server.child.wait();
    }
}

pub(super) fn flush_one(servers: &mut HashMap<Key, Server>, pending: &mut HashMap<PathBuf, Batch>, path: &Path) {
    if let Some(batch) = pending.remove(path)
        && let Some(server) = servers.get_mut(&batch.key) {
            server.open.insert(path.to_path_buf(), batch.version);
            send_change(server, path, batch);
        }
}

/// One `didChange`, said the way this server asked to be told.
///
/// The splices when it takes them, and the whole text when it does not — or
/// when what is in hand does not account for how the file got here, which is
/// what a reload looks like from this side. A server that has not answered
/// `initialize` yet has not said which it wants, so the batch waits as a
/// batch: rendering it now would send the whole file to a server that was
/// about to ask for the splices, which is every server's first edit.
pub(super) fn send_change(server: &mut Server, path: &Path, batch: Batch) {
    if !server.initialized {
        match server.held.get_mut(path) {
            Some(held) => {
                held.version = batch.version;
                held.text = batch.text;
                match (held.changes.as_mut(), batch.changes) {
                    (Some(ours), Some(more)) => ours.extend(more),
                    _ => held.changes = None,
                }
            }
            None => {
                server.held.insert(path.to_path_buf(), batch);
            }
        }
        return;
    }
    let changes = match (server.incremental, &batch.changes) {
        (true, Some(changes)) => changes
            .iter()
            .map(|c| {
                json!({
                    "range": {
                        "start": { "line": c.line, "character": c.start_u16 },
                        "end": { "line": c.end_line, "character": c.end_u16 },
                    },
                    "text": c.text,
                })
            })
            .collect::<Vec<_>>(),
        _ => vec![json!({ "text": batch.text.to_string() })],
    };
    send_notification(
        server,
        "textDocument/didChange",
        json!({
            "textDocument": { "uri": file_uri(path), "version": batch.version },
            "contentChanges": changes,
        }),
    );
}

/// What a server said it does with a `didChange`: `2` is the splices, anything
/// else is the whole file. Both spellings the protocol allows — a number, or
/// an object with the number in it — and the careful answer when it said
/// nothing, since a server that never mentions it is a server that has not
/// promised to understand a range.
pub(super) fn sync_kind(caps: &Value) -> u64 {
    match caps.get("textDocumentSync") {
        Some(Value::Number(n)) => n.as_u64().unwrap_or(1),
        Some(Value::Object(o)) => o.get("change").and_then(|c| c.as_u64()).unwrap_or(1),
        _ => 1,
    }
}

/// Whether a server answers this kind of question at all, by what it said in
/// its `initialize` reply. A provider is a boolean or the options it takes.
///
/// Only an explicit *no* is a no. Absent is not "it cannot": a server may
/// register a capability later (`client/registerCapability`), and several
/// under-declare what they will happily answer — so silence here is silence,
/// and the question goes anyway. The round trip that costs is the one to a
/// server that has said it does not do this, and that is the one this skips;
/// anything else comes back empty or as an error, which is answered already.
/// The `params` of one question.
///
/// Every one of them names the file; most add the position, and the four that
/// need more read it out of the [`Detail`] they were given. `complaints` are
/// the server's own last words about this file, which only a code action asks
/// for — the protocol says the context of one is the diagnostics *it*
/// published, and this is where they are handed back.
pub(super) fn query_params(
    path: &Path,
    kind: Ask,
    line: usize,
    character: usize,
    detail: &Detail,
    complaints: Vec<Value>,
) -> Value {
    let uri = json!({ "uri": file_uri(path) });
    let at = json!({ "line": line, "character": character });
    let span = |span: &Span| {
        json!({
            "start": { "line": span.line, "character": span.character },
            "end": { "line": span.end_line, "character": span.end_character },
        })
    };
    match (kind, detail) {
        // About the file rather than a position: a `position` here would be a
        // field the protocol does not define.
        (Ask::Symbols, _) => json!({ "textDocument": uri }),
        // About a word rather than a file at all: the only question here that
        // names neither.
        (Ask::Named, Detail::Name(query)) => json!({ "query": query }),
        (Ask::References, _) => json!({
            "textDocument": uri,
            "position": at,
            "context": { "includeDeclaration": true },
        }),
        (Ask::Rename, Detail::Name(name)) => json!({
            "textDocument": uri,
            "position": at,
            "newName": name,
        }),
        // The run, and what the server already said about it. `only` is left
        // out on purpose: a list of every kind of thing that can be done here
        // is the question, and narrowing it to quick fixes would hide the
        // refactor that is the reason somebody selected three lines.
        (Ask::Actions, Detail::Run(run)) => {
            // Only the complaints that overlap what was asked about. A file
            // with two hundred squiggles would otherwise send all of them to
            // ask about one line.
            let touching: Vec<Value> = complaints
                .into_iter()
                .filter(|item| item.get("range").is_some_and(|r| overlaps(r, run)))
                .collect();
            json!({
                "textDocument": uri,
                "range": span(run),
                "context": { "diagnostics": touching },
            })
        }
        (Ask::Format, Detail::Layout { width, spaces, run }) => {
            let options = json!({
                "tabSize": width,
                "insertSpaces": spaces,
                // What every formatter does anyway, said out loud so the ones
                // that ask do not have to guess: a file this editor wrote ends
                // its last line, and neither trailing spaces nor blank lines
                // at the end are anybody's intent.
                "trimTrailingWhitespace": true,
                "insertFinalNewline": true,
                "trimFinalNewlines": true,
            });
            match run {
                Some(run) => json!({ "textDocument": uri, "range": span(run), "options": options }),
                None => json!({ "textDocument": uri, "options": options }),
            }
        }
        _ => json!({ "textDocument": uri, "position": at }),
    }
}

/// Whether a protocol range overlaps a span of ours. Line and column, in the
/// coordinates both are already written in.
pub(super) fn overlaps(range: &Value, span: &Span) -> bool {
    let point = |field: &str| -> Option<(usize, usize)> {
        let at = range.get(field)?;
        Some((
            at.get("line")?.as_u64()? as usize,
            at.get("character")?.as_u64()? as usize,
        ))
    };
    let (Some(start), Some(end)) = (point("start"), point("end")) else {
        return false;
    };
    let asked = ((span.line, span.character), (span.end_line, span.end_character));
    // Touching at a point counts: the caret sitting at the first character of
    // a squiggle is the caret on the squiggle.
    start <= asked.1 && asked.0 <= end
}

pub(super) fn provides(caps: &Value, kind: Ask, detail: &Detail) -> bool {
    let field = match kind {
        Ask::Hover => "hoverProvider",
        Ask::Definition => "definitionProvider",
        Ask::TypeDefinition => "typeDefinitionProvider",
        Ask::Implementation => "implementationProvider",
        Ask::Declaration => "declarationProvider",
        Ask::References => "referencesProvider",
        Ask::Symbols => "documentSymbolProvider",
        Ask::Named => "workspaceSymbolProvider",
        Ask::Occurrences => "documentHighlightProvider",
        Ask::Complete => "completionProvider",
        Ask::Signature => "signatureHelpProvider",
        // `prepareRename` is not a provider of its own: it is a flag on the
        // rename one, and a server that does not set it is a server that
        // answers `rename` and not the question before it.
        Ask::Naming => {
            return caps
                .get("renameProvider")
                .and_then(|r| r.get("prepareProvider"))
                .and_then(|p| p.as_bool())
                .unwrap_or(false)
        }
        Ask::Rename => "renameProvider",
        Ask::Actions => "codeActionProvider",
        Ask::Format => match detail {
            Detail::Layout { run: Some(_), .. } => "documentRangeFormattingProvider",
            _ => "documentFormattingProvider",
        },
        Ask::Execute => "executeCommandProvider",
    };
    !matches!(caps.get(field), Some(Value::Bool(false)))
}

/// How many files a server may be holding open on our account.
pub(super) const BORROWED: usize = 8;

/// And how big one of them may be. A declaration file is a few hundred
/// kilobytes; anything past this is not a file a question was meant to be
/// answered from, and reading it would cost more than the answer is worth.
pub(super) const MAX_BORROW: usize = 8 * 1024 * 1024;

/// Tell the server about a file nobody here has open, so that it can answer a
/// question about it.
///
/// This is what makes "where is this type declared" answerable at all: the
/// declaration is in a `.d.ts` in `node_modules`, nobody is looking at it, and
/// a server answers about the files it has been told about and no others.
///
/// The file's own `languageId`, not the asking language's — a `.d.ts` reached
/// from a JavaScript file is TypeScript, whichever server the question goes
/// to. Version zero: it is what is on disk, and nobody here is editing it.
pub(super) fn borrow(server: &mut Server, path: &Path) {
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    if text.len() > MAX_BORROW {
        return;
    }
    let params = json!({
        "textDocument": {
            "uri": file_uri(path),
            "languageId": open_id(Language::from_path(path)),
            "version": 0,
            "text": text,
        }
    });
    send_notification(server, "textDocument/didOpen", params);
    server.open.insert(path.to_path_buf(), 0);
    server.borrowed.push_back(path.to_path_buf());
    while server.borrowed.len() > BORROWED {
        let Some(old) = server.borrowed.pop_front() else { break };
        server.open.remove(&old);
        server.diagnostics.remove(&old);
        send_notification(server, "textDocument/didClose", json!({
            "textDocument": { "uri": file_uri(&old) }
        }));
    }
}

/// Give one back, because the editor is about to open it properly. Two
/// `didOpen`s for one file is a thing no server is promised, and the second
/// one carries a rope somebody is editing rather than what is on disk.
pub(super) fn give_back(server: &mut Server, path: &Path) {
    let Some(at) = server.borrowed.iter().position(|held| held == path) else {
        return;
    };
    server.borrowed.remove(at);
    server.open.remove(path);
    send_notification(server, "textDocument/didClose", json!({
        "textDocument": { "uri": file_uri(path) }
    }));
}

pub(super) fn send_notification(server: &mut Server, method: &str, params: Value) {
    let msg = json!({ "jsonrpc": "2.0", "method": method, "params": params });
    if server.initialized {
        let _ = server.writer.send(msg);
    } else {
        server.queued.push(msg);
    }
}

/// Whether a server died more often than `MAX_CRASHES` inside the window,
/// and is not to be started again until it is restarted by name.
pub(super) fn given_up(crashes: &HashMap<Key, (Instant, u32)>, key: &Key) -> bool {
    crashes.get(key).is_some_and(|(at, strikes)| *strikes > MAX_CRASHES && at.elapsed() < CRASH_WINDOW)
}

/// End a server taken out of the map, and settle what it leaves open: every
/// question it still owes an answer to fails — nothing else would answer them,
/// and a save may be waiting behind one — and the questions it asked the user
/// go too. Whether it had files open, which then need a server again.
///
/// Killed, which a process that already ended shrugs off, and reaped on a
/// thread of its own: a process never waited for stays in the process table
/// until the editor exits, one per restart, and a wait must not hold up the
/// supervisor.
pub(super) fn retire(mut server: Server, actions: &Sender<Action>, why: &str) -> bool {
    let _ = server.child.kill();
    let owed = server.pending.lock().map(|mut owed| std::mem::take(&mut *owed)).unwrap_or_default();
    for (request, _, _) in owed.into_values() {
        let _ = actions.send(Action::LspReply { request, reply: LspReply::Failed(why.to_string()) });
    }
    let _ = actions.send(Action::LspProcessEnded(server.child.id()));
    let had_files = !server.open.is_empty();
    let mut child = server.child;
    // A thread that cannot start costs one zombie, and nothing else is lost.
    let _ = std::thread::Builder::new()
        .name("lsp-reaper".into())
        .spawn(move || {
            let _ = child.wait();
        });
    had_files
}

/// Whether a server rooted here hears about a change at `path`: only inside
/// its own project. One rooted nowhere serves loose files and hears of all.
pub(super) fn watches(root: Option<&Path>, path: &Path) -> bool {
    root.is_none_or(|root| path.starts_with(root))
}

/// Where a server is *run*, which is not the same question as what it is
/// rooted at.
///
/// The root says where to look for a manifest, and it may be a guess: a file
/// under no folder on the sidebar is rooted at its own directory, so that a
/// server has somewhere to look at all. The working directory is where
/// everything the server shells out to runs — a build script, a formatter, a
/// linter reading a relative config — and a guess is not good enough for that.
/// So a root the user actually put on a sidebar is used, and anything else
/// runs in a folder of ours under the system's temp directory.
///
/// This is the whole reason `Window::workspace` went: a file opened from home
/// used to root a server at home, and everything that server ran, ran there.
pub(super) fn working_dir(root: Option<&Path>, on_show: &[PathBuf]) -> Option<PathBuf> {
    match root.filter(|root| on_show.iter().any(|shown| shown == *root)) {
        Some(root) => Some(root.to_path_buf()),
        None => crate::user::subprocess_dir(),
    }
}

/// The server for this language in this project, started if it is not running.
///
/// The language is what says *which* server and how to start it; the server
/// itself is shared with every other language that resolves to the same argv,
/// which is what [`Key`] is keyed by.
#[allow(clippy::too_many_arguments)]
pub(super) fn ensure<'a>(
    servers: &'a mut HashMap<Key, Server>,
    logs: &mut HashMap<Key, Log>,
    crashes: &HashMap<Key, (Instant, u32)>,
    registry: &Registry,
    language: Language,
    root: Root,
    on_show: &[PathBuf],
    self_tx: &Sender<LspMessage>,
    actions: &Sender<Action>,
    tuning: &Tuning,
) -> Option<&'a mut Server> {
    let Some(key) = registry.key(language, root.clone()) else {
        // No server known for the language at all, so nothing to say about it
        // to anybody else: this one is about the language, not a server.
        let _ = actions.send(Action::LspStatusChanged {
            language,
            root,
            status: LspStatus::NotConfigured,
        });
        return None;
    };
    if servers.contains_key(&key) {
        return servers.get_mut(&key);
    }
    // Given up on: it died more often than `MAX_CRASHES` inside the window,
    // and starting it for the next file that asks is the respawn loop the
    // count is there to stop. Its status already says it failed; a restart
    // by name forgives it.
    if given_up(crashes, &key) {
        return None;
    }
    let root = key.1.clone();
    let root = root.as_deref();
    // Never empty: a language has a key only when it has candidates.
    let specs = registry.specs(language);

    registry.announce(actions, &key, LspStatus::Starting(specs[0].command.clone()));

    // Down the list until one of them is installed. Only "not found" moves on:
    // a server that exists and failed for its own reasons is the answer, and
    // silently falling through to a different one would hide that.
    let mut child = None;
    let mut spec_command = specs[0].command.clone();
    let mut last_error: Option<LspStatus> = None;
    for spec in specs {
        // What `lsp.json` says about this one, if anything: the arguments it
        // is to be started with instead of ours, and the environment it wants
        // on top of the environment it needs. Both are read here rather than
        // in `specs_for`, which answers about the registry and knows nothing
        // about the user's file.
        let said = tuning.of(&spec.command);
        let args: Vec<String> = match said.map(|s| &s.args) {
            Some(args) if !args.is_empty() => args.clone(),
            _ => spec.args.clone(),
        };
        // What we installed for ourselves, else what `PATH` has.
        let mut command = Command::new(resolve(&spec.command));
        command
            .args(&args)
            .envs(spec.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .envs(said.into_iter().flat_map(|s| s.env.iter()).map(|(k, v)| (k.as_str(), v.as_str())))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Our own bin directories come first on the child's PATH, so a server
        // that shells out to a sibling finds the one installed beside it.
        let path = std::env::var_os("PATH").unwrap_or_default();
        let dirs = crate::user::server_bin_dirs();
        if let Ok(joined) = std::env::join_paths(dirs.into_iter().chain(std::env::split_paths(&path)))
        {
            command.env("PATH", joined);
        }
        if let Some(dir) = working_dir(root, on_show) {
            command.current_dir(dir);
        }
        match command.spawn() {
            Ok(c) => {
                // Before a word is said to it, so nothing it forks is left in
                // our unit. Failing that, it runs where it is, as it always did.
                #[cfg(target_os = "linux")]
                if let Err(why) = crate::workers::scope::adopt(c.id(), &spec.command) {
                    eprintln!("{}: not in a scope of its own: {why}", spec.command);
                }
                spec_command = spec.command.clone();
                child = Some(c);
                break;
            }
            // Name every server that was tried, not just the first: "install
            // this one" is bad advice when any of three would have done.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                last_error = Some(LspStatus::NotInstalled(
                    specs
                        .iter()
                        .map(|s| s.command.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                ));
            }
            Err(e) => {
                last_error = Some(LspStatus::Failed(e.to_string()));
                break;
            }
        }
    }
    let Some(mut child) = child else {
        let status = last_error.unwrap_or_else(|| {
            LspStatus::NotInstalled(
                specs
                    .iter()
                    .map(|s| s.command.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
            )
        });
        registry.announce(actions, &key, status);
        return None;
    };

    let stdin = child.stdin.take()?;
    let stdout = child.stdout.take()?;
    // Drain stderr so a chatty server can never fill its pipe and block, but
    // keep the tail: when a server dies on startup, that text is the only thing
    // that explains why, and it is the log a person asks to see.
    let stderr_tail: Log = Arc::new(Mutex::new(Vec::new()));
    logs.insert(key.clone(), Arc::clone(&stderr_tail));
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
                    keep_tail(&mut tail, &buf[..n], LOG_KEEP);
                }
            }
        });
    }

    let writer = spawn_writer(stdin);
    let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
    let reader_tx = self_tx.clone();
    let reader_actions = actions.clone();
    let reader_writer = writer.clone();
    let reader_tail = Arc::clone(&stderr_tail);
    let reader_pending = Arc::clone(&pending);
    let reader_key = key.clone();
    let pid = child.id();
    std::thread::Builder::new()
        .name(format!("lsp-reader-{}", label_of(&key.0)))
        .spawn(move || {
            read_loop(
                stdout,
                reader_key,
                pid,
                reader_tx,
                reader_actions,
                reader_writer,
                reader_tail,
                reader_pending,
            )
        })
        .ok()?;

    let root_uri = root.map(dir_uri);
    // What this server wants said at startup, which is different for every one
    // of them and is therefore not the editor's to know: it is what
    // `lsp.json` says under this server's name. The template ships the one
    // this editor has actually been bitten by — tsserver decides how much
    // memory it may use from what it is told here, and left to itself on a big
    // enough project it decides to use all of it and node aborts.
    let options = tuning
        .of(&spec_command)
        .map(|s| s.initialization_options.clone())
        .unwrap_or(Value::Null);
    let _ = writer.send(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "processId": std::process::id(),
            "clientInfo": { "name": "murci", "version": env!("CARGO_PKG_VERSION") },
            "initializationOptions": options,
            "rootUri": root_uri,
            "workspaceFolders": root.map(|w| json!([{
                "uri": dir_uri(w),
                "name": w.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            }])),
            "capabilities": {
                "textDocument": {
                    "synchronization": { "didSave": true, "dynamicRegistration": false },
                    "publishDiagnostics": { "relatedInformation": false },
                    // Markdown, because the popup parses it: a signature in a
                    // fenced block is what gets syntax highlighting.
                    "hover": { "contentFormat": ["markdown", "plaintext"] },
                    // `linkSupport` off: a plain `Location` is all the popup
                    // needs, and it is the one shape every server can produce.
                    "definition": { "linkSupport": false },
                    "typeDefinition": { "linkSupport": false },
                    "implementation": { "linkSupport": false },
                    "declaration": { "linkSupport": false },
                    "references": { "dynamicRegistration": false },
                    // What could be typed here. `snippetSupport` is on because
                    // several servers offer a bare name without it and the
                    // call with its arguments with it, and the arguments are
                    // most of the answer — `state::completion` flattens the
                    // tab stops it cannot honour and selects the first of
                    // them, which is what makes the placeholder something to
                    // type over. No `documentationFormat`: a list of rows is
                    // not where a paragraph is read, and the hover is one
                    // keystroke away.
                    "completion": {
                        "dynamicRegistration": false,
                        // No `contextSupport`, so no `context` is sent with
                        // the request. It would say which character set the
                        // list off, and every server treats a request without
                        // one as the user having asked for it outright — which
                        // is the answer that is never wrong. What the trigger
                        // characters are actually *for* here is deciding
                        // whether to ask at all, and that is this side's
                        // question: see `Action::LspTriggers`.
                        "contextSupport": false,
                        "completionItem": {
                            "snippetSupport": true,
                            "deprecatedSupport": true,
                            "preselectSupport": true,
                            // The two ranges of an `InsertReplaceEdit`, of
                            // which this client takes the insert half: see
                            // `parse_completions`.
                            "insertReplaceSupport": true,
                        },
                    },
                    // The call you are typing inside. Markdown for the same
                    // reason the hover asks for it: what is said about an
                    // argument arrives fenced as often as not.
                    "signatureHelp": {
                        "dynamicRegistration": false,
                        "signatureInformation": {
                            "documentationFormat": ["markdown", "plaintext"],
                            // Which argument is active is a property of the
                            // signature, not of the reply, whenever an
                            // overloaded call is involved — and only a client
                            // that says this gets told.
                            "parameterInformation": { "labelOffsetSupport": true },
                            "activeParameterSupport": true,
                        },
                    },
                    // `prepareSupport` is the question asked before the field
                    // opens: what, exactly, is the name here. Without it the
                    // field would open on this editor's idea of a word, which
                    // is right for `foo` and wrong for every language where a
                    // name is not one.
                    "rename": { "dynamicRegistration": false, "prepareSupport": true },
                    // What can be done here. The literal support is what turns
                    // the answer from a list of opaque commands into a list of
                    // titles with kinds — which is what makes it a list worth
                    // reading. No `resolveSupport`: a client that does not ask
                    // for lazy resolution is one every server answers
                    // completely the first time, and the alternative is a
                    // round trip between picking a fix and it happening.
                    "codeAction": {
                        "dynamicRegistration": false,
                        "isPreferredSupport": true,
                        "disabledSupport": true,
                        "codeActionLiteralSupport": {
                            "codeActionKind": {
                                "valueSet": [
                                    "", "quickfix", "refactor", "refactor.extract",
                                    "refactor.inline", "refactor.rewrite", "source",
                                    "source.organizeImports", "source.fixAll",
                                ],
                            },
                        },
                    },
                    "formatting": { "dynamicRegistration": false },
                    "rangeFormatting": { "dynamicRegistration": false },
                },
                "workspace": {
                    "workspaceFolders": true,
                    "configuration": true,
                    // The server changing the user's files: what a code action
                    // that runs a command comes back as. Saying so is what
                    // makes those actions work at all — a server told the
                    // client cannot apply edits will offer the fix and then
                    // have nowhere to put it.
                    "applyEdit": true,
                    "workspaceEdit": {
                        // The ordered shape, which is the only one that can
                        // move a file — and renaming a Rust module moves one.
                        "documentChanges": true,
                        "resourceOperations": ["create", "rename", "delete"],
                        // What to do when part of an edit cannot be applied.
                        // `abort` is the honest answer here: this client
                        // applies what it can to the buffers it holds and says
                        // what it did not do, and claiming transactional
                        // undo it does not have would be worse.
                        "failureHandling": "abort",
                    },
                    "executeCommand": { "dynamicRegistration": false },
                    "didChangeConfiguration": { "dynamicRegistration": false },
                    // We tell servers what the watcher already saw. Not
                    // dynamic: what is watched is what is on screen (the
                    // sidebar's open folders), which is not a thing a server
                    // gets to ask for — it would be asking for a recursive
                    // watch on the project, and there is not one to give.
                    "didChangeWatchedFiles": { "dynamicRegistration": false },
                },
                // Every position in every message here — a caret, a splice, a
                // squiggle — is counted in UTF-16 code units, because that is
                // what the protocol counted before it offered a choice. Saying
                // so is the whole point: a 3.17 server that would rather use
                // UTF-8 now knows not to, instead of assuming.
                "general": { "positionEncodings": ["utf-16"] },
            },
        }
    }));

    servers.insert(
        key.clone(),
        Server {
            child,
            writer,
            command: spec_command,
            initialized: false,
            queued: Vec::new(),
            held: HashMap::new(),
            queued_queries: Vec::new(),
            open: HashMap::new(),
            borrowed: std::collections::VecDeque::new(),
            pending,
            caps: Value::Null,
            incremental: false,
            diagnostics: HashMap::new(),
            offered: None,
            waiting: std::collections::VecDeque::new(),
            silent: 0,
            next_id: 100,
        },
    );
    servers.get_mut(&key)
}
