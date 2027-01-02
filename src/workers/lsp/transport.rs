//! The wire: a writer thread per server, and the reader that turns its stdout into messages.

use super::*;
use std::borrow::Cow;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::ChildStdin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use crossbeam_channel::{Receiver, Sender};
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{json, Value};
use crate::state::action::Action;
use crate::state::progress::{Ended, Reporter, Work};

/// The way to a server's stdin, which its own thread writes.
///
/// A message waits as the text it will be written as, not as a `Value`: a
/// tree costs many times its text, and a server too busy to read (indexing)
/// leaves a `didChange` and a question per keystroke waiting here.
#[derive(Clone)]
pub(super) struct Writer(pub(super) Sender<String>);

impl Writer {
    pub(super) fn send(&self, msg: Value) {
        self.send_text(msg.to_string());
    }

    /// The answer to something the server asked.
    pub(super) fn answer(&self, id: &Value, result: Value) {
        self.send(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    }

    /// A message already written out. The channel closes only when the writer
    /// thread has, which is the process gone, and its reader is what says so.
    pub(super) fn send_text(&self, body: String) {
        let _ = self.0.send(body);
    }
}

/// Whether a server answers `hello` with what it can do. Some ask something
/// first, and wait to be answered.
#[cfg(test)]
pub fn greets(stdin: ChildStdin, stdout: std::process::ChildStdout, hello: Value) -> bool {
    let (writer, mut stdout, mut body) = (spawn_writer(stdin, || ()), std::io::BufReader::new(stdout), Vec::new());
    writer.send(hello);
    while let Ok(is_whole) = read_message(&mut stdout, &mut body) {
        let Some(said) = is_whole.then(|| serde_json::from_slice::<Value>(&body).ok()).flatten() else { continue };
        match (said.get("method"), said.get("id")) {
            (Some(_), Some(id)) => writer.answer(id, Value::Null),
            (None, Some(_)) => return said.pointer("/result/capabilities").is_some(),
            _ => {}
        }
    }
    false
}

/// A dedicated writer thread: a server that stops reading its stdin must never
/// block the supervisor. `before` runs first and holds the first word back.
pub(super) fn spawn_writer(mut stdin: ChildStdin, before: impl FnOnce() + Send + 'static) -> Writer {
    let (tx, rx) = crossbeam_channel::unbounded::<String>();
    crate::workers::start("transport", move || {
        before();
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

/// The longest header line worth reading, for the same reason.
pub(super) const MAX_HEADER: u64 = 64 * 1024;

/// How large a message buffer is worth keeping between messages. Past this the
/// buffer is let go rather than held for the rest of the session.
pub(super) const KEEP_BUFFER: usize = 1024 * 1024;

/// How often a server's progress reaches the supervisor: one indexing a
/// project reports far faster than anybody reads.
pub(super) const PROGRESS_EVERY: Duration = Duration::from_millis(100);

/// What the reader of one server is given.
pub(super) struct Ears {
    pub(super) key: Key,
    /// What is running, by the name it was started under.
    pub(super) command: String,
    /// The process this reads, so nothing it says is taken for a
    /// replacement's.
    pub(super) pid: u32,
    pub(super) supervisor: Sender<LspMessage>,
    pub(super) actions: Sender<Action>,
    pub(super) writer: Writer,
    pub(super) logs: Logs,
    pub(super) pending: Pending,
    pub(super) at_work: AtWork,
    /// Set by every message: a server that says anything is not wedged.
    pub(super) heard: Arc<AtomicBool>,
    /// Told once where the server runs is settled, and nothing where it is
    /// not held to any memory.
    pub(super) starved: Receiver<Starved>,
}

impl Ears {
    fn work(&self, what: &str) -> Work {
        work(&self.command, what, &self.key)
    }
}

/// What a server is at, as its row says it.
pub(super) fn work(command: &str, what: &str, key: &Key) -> Work {
    Work::new(format!("{command}: {what}")).passing().of_server(key.clone())
}

/// Whether a server that is gone was ended for want of memory. Waits.
pub(super) type Starved = Box<dyn FnOnce() -> bool + Send>;

/// A message, with what it is about left as text until it is known what to
/// read it as.
#[derive(Deserialize)]
struct Envelope<'a> {
    id: Option<Value>,
    #[serde(borrow)]
    method: Option<Cow<'a, str>>,
    #[serde(borrow)]
    params: Option<&'a RawValue>,
    #[serde(borrow)]
    result: Option<&'a RawValue>,
    error: Option<Value>,
}

/// Text left unread, as a tree. Null for nothing, which is what the protocol
/// means by it.
fn tree(raw: Option<&RawValue>) -> Value {
    let Some(raw) = raw.map(RawValue::get) else { return Value::Null };
    serde_json::from_str(raw).or_else(|_| serde_json::from_str(&mended(raw))).unwrap_or_else(|why| {
        crate::logfile::note(format!("part of what a language server said cannot be read: {why}"));
        Value::Null
    })
}

/// With a character that was cut in half, as JavaScript cuts them and writes
/// them out, as one that says so. The rest of a message is none the worse.
fn mended(json: &str) -> String {
    let half = |at: usize| json.get(at..at + 6).and_then(|escape| u16::from_str_radix(escape.strip_prefix("\\u")?, 16).ok());
    let mut out = String::with_capacity(json.len());
    let (mut at, mut kept) = (0, 0);
    while let Some(found) = json[at..].find('\\') {
        let escape = at + found;
        at = match half(escape) {
            Some(0xD800..0xDC00) if matches!(half(escape + 6), Some(0xDC00..0xE000)) => escape + 12,
            Some(0xD800..0xE000) => {
                out.push_str(&json[kept..escape]);
                out.push(char::REPLACEMENT_CHARACTER);
                kept = escape + 6;
                kept
            }
            Some(_) => escape + 6,
            // What is escaped may be a backslash, which begins nothing.
            None => escape + 1 + json[escape + 1..].chars().next().map_or(0, char::len_utf8),
        };
    }
    out.push_str(&json[kept..]);
    out
}

struct Job {
    token: Value,
    /// Each as it was last said: a report leaves out what has not changed.
    message: String,
    percent: Option<u64>,
    /// Closes its row when the job ends, or the server does.
    task: Reporter,
}

impl Job {
    fn report(&mut self, value: &Value) {
        if let Some(message) = value.get("message").and_then(Value::as_str) {
            self.message = message.trim().to_string();
        }
        self.percent = value.get("percentage").and_then(Value::as_u64).or(self.percent);
        let total = if self.percent.is_some() { 100 } else { 0 };
        self.task.reach(self.percent.unwrap_or(0), total, || self.message.clone());
    }
}

/// The jobs a server says it is in the middle of (`$/progress`): several run
/// at once, and the end of one is not the end of all.
#[derive(Default)]
pub(super) struct Progress {
    running: Vec<Job>,
    said: Option<Instant>,
}

impl Progress {
    /// Take one report in, listing a job that begins as `open` says to: by its
    /// title, and whether it can be stopped. Answers whether to pass on that
    /// the server is busy.
    pub(super) fn take(&mut self, params: &Value, open: impl FnOnce(&str, bool) -> Reporter) -> bool {
        let (Some(token), Some(value)) = (params.get("token"), params.get("value")) else { return false };
        let at = self.running.iter().position(|job| job.token == *token);
        match (value.get("kind").and_then(Value::as_str), at) {
            (Some("begin"), _) => {
                self.running.retain(|job| job.token != *token);
                let title = value.get("title").and_then(Value::as_str).unwrap_or_default().trim();
                let cancellable = value.get("cancellable") == Some(&Value::Bool(true));
                let task = open(title, cancellable);
                let mut job = Job { token: token.clone(), message: String::new(), percent: None, task };
                job.report(value);
                self.running.push(job);
            }
            (Some("report"), Some(at)) => {
                self.running[at].report(value);
                if self.said.is_some_and(|at| at.elapsed() < PROGRESS_EVERY) {
                    return false;
                }
            }
            (Some("end"), Some(at)) => {
                self.running.remove(at);
            }
            _ => return false,
        }
        self.said = Some(Instant::now());
        true
    }
}

/// Read a server until its stdout ends, or stops making sense.
// Any reader, so the loop can be tested with a pipe of bytes.
pub(super) fn read_loop(stdout: impl Read, ears: Ears) {
    let mut stdout = BufReader::new(stdout);
    let mut listener = Listener { ears, said: Value::Null, since: Vec::new(), legend: Legend::default(), progress: Progress::default(), hollow: None };
    // One buffer for every message this server ever sends, rather than one
    // allocation per message: a server publishing diagnostics as a project
    // builds sends thousands of them.
    let mut body: Vec<u8> = Vec::new();
    let why = loop {
        match read_message(&mut stdout, &mut body) {
            Ok(true) => {
                listener.hear(&body);
                // Nothing it says from here on is an answer.
                if let Some(why) = listener.hollow.take() {
                    break Lost::Hollow(why);
                }
            }
            Ok(false) => {}
            Err(why) => break why,
        }
        // A reply that was once enormous must not leave its buffer that way
        // for the rest of the session; anything ordinary is kept and reused.
        if body.capacity() > KEEP_BUFFER {
            body = Vec::new();
        }
    };
    let why = match why {
        Lost::Garbled(why) | Lost::Hollow(why) => why,
        // Its own last words say more than ours, once the stderr drain has
        // had a moment to catch them.
        Lost::Ended(_) if listener.ears.starved.recv().is_ok_and(|starved| starved()) => {
            format!("{} was ended for running out of memory (server_memory_percent in lsp.json)", listener.ears.command)
        }
        Lost::Ended(why) => {
            std::thread::sleep(Duration::from_millis(120));
            let tail = read_log(&listener.ears.logs.stderr);
            tail.lines().rev().map(str::trim).find(|line| !line.is_empty()).map_or(why, str::to_string)
        }
    };
    let over = listener.ears.at_work.oldest();
    listener.tell(Said::Exited { why, over });
}

enum Lost {
    Ended(String),
    Garbled(String),
    /// It runs on without the process that did its work.
    Hollow(String),
}

/// One message into `body`. `false` for headers that promise none.
fn read_message(stdout: &mut impl BufRead, body: &mut Vec<u8>) -> Result<bool, Lost> {
    let mut length: Option<usize> = None;
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = stdout.by_ref().take(MAX_HEADER).read_until(b'\n', &mut line);
        match read {
            Ok(0) => return Err(Lost::Ended("server closed stdout".into())),
            Ok(n) if n as u64 == MAX_HEADER && !line.ends_with(b"\n") => {
                return Err(Lost::Garbled("a header longer than any there is".into()))
            }
            Ok(_) => {}
            Err(e) => return Err(Lost::Ended(e.to_string())),
        }
        let header = String::from_utf8_lossy(&line);
        let header = header.trim();
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().ok();
        }
    }
    let Some(length) = length else { return Ok(false) };
    if length > MAX_MESSAGE {
        return Err(Lost::Garbled(format!("message of {length} bytes, past what this reads")));
    }
    body.clear();
    body.resize(length, 0);
    stdout.read_exact(body).map_err(|_| Lost::Ended("truncated message".into()))?;
    Ok(true)
}

struct Listener {
    ears: Ears,
    /// What it said it can do when it started, and has announced since.
    said: Value,
    since: Vec<Registration>,
    /// What the numbers of a semantic token mean, out of the two.
    legend: Legend,
    progress: Progress,
    /// Why it is no use any more, once it has said so.
    hollow: Option<String>,
}

impl Listener {
    fn tell(&self, said: Said) {
        let _ = self.ears.supervisor.send(LspMessage::Internal(self.ears.key.clone(), self.ears.pid, said));
    }

    fn act(&self, action: Action) {
        let _ = self.ears.actions.send(action);
    }

    fn answer(&self, id: &Value, result: Value) {
        self.ears.writer.answer(id, result);
    }

    fn asked(&self, id: &Value) -> ServerQuestion {
        let (server, root) = self.ears.key.clone();
        ServerQuestion { server, command: self.ears.command.clone(), root, pid: self.ears.pid, id: id.clone() }
    }

    fn hear(&mut self, body: &[u8]) {
        let message = match serde_json::from_slice::<Envelope>(body) {
            Ok(message) => message,
            Err(why) => return crate::logfile::note(format!("{} said what cannot be read: {why}", self.ears.command)),
        };
        self.ears.heard.store(true, Ordering::Relaxed);
        match (message.method.as_deref(), &message.id) {
            (None, Some(id)) if id == &json!(INITIALIZE) => self.initialized(&message),
            (None, Some(id)) if id == &json!(SHUTDOWN) => self.ears.writer.send(json!({ "jsonrpc": "2.0", "method": "exit" })),
            (None, Some(Value::String(id))) if id.starts_with(typescript::FOR_VUE) => {
                let id = serde_json::from_str(&id[typescript::FOR_VUE.len()..]).unwrap_or(Value::Null);
                // All of what `tsserver` answered, where its body is asked for.
                let answer = tree(message.result).get_mut("body").map(Value::take).unwrap_or(Value::Null);
                self.tell(Said::FromTypescript { id, answer });
            }
            (None, Some(id)) => self.replied(id, &message),
            (Some(method), Some(id)) => self.requested(method, id, message.params),
            (Some(method), None) => self.notified(method, message.params),
            (None, None) => {}
        }
    }

    /// What it can do is the difference between asking it what it answers and
    /// finding out by being refused.
    fn initialized(&mut self, message: &Envelope) {
        if let Some(error) = &message.error {
            return self.tell(Said::Initialized(Err(error_text(error))));
        }
        self.said = tree(message.result).get_mut("capabilities").map(Value::take).unwrap_or(Value::Null);
        let caps = self.capable();
        self.tell(Said::Initialized(Ok(caps)));
    }

    /// What it can do now, with everything here that is read off that.
    fn capable(&mut self) -> Value {
        let caps = capable_of(&self.said, &self.since);
        self.legend = parse_legend(&caps);
        caps
    }

    /// A response to a query of ours. Anything we did not ask for is not ours
    /// to answer, and the map is what tells the two apart.
    fn replied(&mut self, id: &Value, message: &Envelope) {
        let Some(id) = id.as_i64() else { return };
        self.ears.at_work.answered(id);
        let owed = self.ears.pending.lock().ok().and_then(|mut pending| pending.remove(&id));
        let Some(owed) = owed else { return };
        // Those that are told of are a task that fails; these are left out.
        if let Some(error) = message.error.as_ref().filter(|error| matches!(owed.kind, Ask::Pull | Ask::Fill) && !worth_asking_again(error)) {
            crate::logfile::note(format!("{} refused the {} of {}: {}", self.ears.command, owed.kind.label(), owed.about.display(), error_text(error)));
        }
        let unheard_of = message.error.as_ref().is_some_and(|error| error.get("code").and_then(Value::as_i64) == Some(METHOD_NOT_FOUND));
        // Asked because it never said it does not. The others have an answer of
        // their own for it below.
        let answered_below = owed.kind.is_own() || owed.kind == Ask::Fill || matches!(owed.detail, Detail::Changed { .. });
        if unheard_of && !answered_below {
            self.does_not(owed.kind.method(&owed.detail));
            let reply = LspReply::Failed(refusal(&self.ears.command, &self.said, owed.kind, &owed.detail));
            self.act(Action::LspReply { request: owed.request, reply });
            return owed.withdraw();
        }
        let Owed { request, kind, about, version, detail, task } = owed;
        if kind == Ask::Pull {
            let outcome = match &message.error {
                Some(error) => Pulled::Refused { again: worth_asking_again(error) },
                None => parse_pulled(tree(message.result)),
            };
            return self.tell(Said::Pulled { path: about, version, outcome });
        }
        if let (Ask::Check, Detail::Check(step)) = (kind, &detail) {
            let found = match &message.error {
                Some(error) => sweep::Found::Nothing(error_text(error)),
                None => sweep::parse(*step, &tree(message.result)),
            };
            return self.tell(Said::Checked { run: request, about, found });
        }
        // One lens that will not say what it is for is a lens left out.
        if let (Ask::Fill, Detail::Offer { answer, index }) = (kind, &detail) {
            let item = message.error.is_none().then(|| tree(message.result));
            return self.tell(Said::Filled { request: *answer, index: *index, item });
        }
        let reply = match &message.error {
            // Dropped because the server has moved on, and it is drawn rather
            // than read: the view asks again once it has rested.
            Some(error) if DRAWN.contains(&kind) && worth_asking_again(error) => LspReply::AskAgain,
            // It has forgotten what it said before: asked for all of it.
            Some(_) if matches!(detail, Detail::Changed { .. }) => self.repaint(),
            Some(error) if DRAWN.contains(&kind) && is_passing(error) => LspReply::AskAgain,
            Some(error) => LspReply::Failed(error_text(error)),
            None => match self.read_reply(request, kind, about, version, detail, message.result) {
                Some(reply) => reply,
                None => return,
            },
        };
        if let (Some(task), LspReply::Failed(why)) = (task, &reply) {
            task.finish(Ended::Failed(why.clone()));
        }
        self.act(Action::LspReply { request, reply });
    }

    /// It has never heard of `method`, and said nothing of it before: a no from
    /// now on, or it would be asked at every move of the caret.
    fn does_not(&mut self, method: &str) {
        let Some([provider]) = provider_of(method) else { return };
        if capable_of(&self.said, &self.since).get(*provider).is_some_and(|said| !said.is_null()) {
            return;
        }
        match self.said.as_object_mut() {
            Some(said) => drop(said.insert(provider.to_string(), Value::Bool(false))),
            None => self.said = json!({ *provider: false }),
        }
        let caps = self.capable();
        self.tell(Said::Capable(caps));
    }

    /// What it said of the names in a file is no base for more.
    fn repaint(&self) -> LspReply {
        self.tell(Said::Repaint);
        LspReply::AskAgain
    }

    /// Nothing where it is half of one, whose other half is still to be asked.
    fn read_reply(&self, request: u64, kind: Ask, about: PathBuf, version: u64, detail: Detail, raw: Option<&RawValue>) -> Option<LspReply> {
        // The one answer with thousands of things in it, read without a tree.
        if kind == Ask::Complete {
            let Some(raw) = raw else { return Some(LspReply::Empty) };
            let (items, incomplete, commits) = parse_completions(raw.get());
            if items.iter().any(|item| item.resolvable || item.documented) {
                self.tell(Said::Completed(request, raw.get().to_string()));
            }
            return Some(some(items, |items| LspReply::Completions { items, incomplete, commits }));
        }
        let result = &tree(raw);
        let prepared = |item: &Value| {
            self.tell(Said::Prepared { request, kind, about: about.clone(), item: item.clone() });
        };
        Some(match kind {
            Ask::Hover => parse_hover(result).map_or(LspReply::Empty, LspReply::Hover),
            Ask::Named if detail == Detail::Builtins => LspReply::Builtins(sweep::builtins_of(result)),
            Ask::Named => some(parse_named(result), LspReply::Named),
            Ask::Symbols => some(parse_symbols(result), LspReply::Symbols),
            Ask::Occurrences => some(parse_ranges(result), LspReply::Ranges),
            Ask::Signature => parse_signature(result).map_or(LspReply::Empty, LspReply::Signature),
            Ask::Naming => match parse_naming(result) {
                Some((span, placeholder)) => LspReply::Naming { span, placeholder },
                // Whatever the editor takes for a word.
                None if result.get("defaultBehavior") == Some(&Value::Bool(true)) => LspReply::Empty,
                None => LspReply::Failed("there is nothing to rename here".into()),
            },
            // A rename and a code action carrying an edit are the same
            // answer: a `WorkspaceEdit`.
            Ask::Rename | Ask::Moving | Ask::Deleting => some(parse_workspace_edit(result), LspReply::Edits),
            // A name with several things under it is asked about by the first,
            // which is the one the server thinks is meant.
            Ask::Callers | Ask::Callees | Ask::Supertypes | Ask::Subtypes if detail != Detail::Prepared => {
                let Some(item) = result.get(0) else { return Some(LspReply::Empty) };
                prepared(item);
                return None;
            }
            Ask::Callers | Ask::Callees | Ask::Supertypes | Ask::Subtypes => some(parse_related(result, kind), LspReply::Related),
            Ask::Link => {
                let link = match detail {
                    Detail::At { line, character } => link_at(result, line, character),
                    _ => Some(result),
                };
                match link.map(|link| (link, link.get("target").and_then(Value::as_str))) {
                    Some((_, Some(target))) => LspReply::Link(target.to_string()),
                    Some((link, None)) if detail != Detail::Prepared => {
                        prepared(link);
                        return None;
                    }
                    _ => LspReply::Empty,
                }
            }
            Ask::Unfold => {
                let Detail::Offer { answer, index } = detail else { return Some(LspReply::Empty) };
                self.tell(Said::Unfolded { request, about, answer, index, item: result.clone() });
                return None;
            }
            Ask::Actions | Ask::OrganizeImports | Ask::AddImports | Ask::FixAll => {
                let (rows, raw) = parse_code_actions(result, &capable_of(&self.said, &self.since));
                // The offers themselves stay with the worker: running one is
                // handing it back untouched.
                self.tell(Said::Offered(request, raw));
                some(rows, LspReply::Actions)
            }
            Ask::Lenses => {
                self.tell(Said::Lenses { request, about, items: result.as_array().cloned().unwrap_or_default() });
                return None;
            }
            Ask::Describe => parse_described(result).map_or(LspReply::Empty, LspReply::Described),
            Ask::Widen => some(parse_holding(result), LspReply::Holding),
            Ask::Spell => some(parse_spellings(result), LspReply::Spelled),
            Ask::Blocks => LspReply::Blocks(parse_blocks(result)),
            Ask::Colors => LspReply::Colors(parse_colors(result)),
            Ask::Format | Ask::Typed | Ask::BeforeSave => some(parse_edits(result), |edits| {
                LspReply::Edits(vec![Fix::Edit { path: about, version: None, edits }])
            }),
            // What else a completion turned out to need.
            Ask::Resolve => some(
                result.get("additionalTextEdits").map(parse_edits).unwrap_or_default(),
                LspReply::Resolved,
            ),
            Ask::Hints => LspReply::Hints(parse_hints(result)),
            Ask::Tokens => {
                let before = match &detail {
                    Detail::Changed { since, .. } => &since.numbers[..],
                    _ => &[],
                };
                let Some(numbers) = token_numbers(result, before) else { return Some(self.repaint()) };
                let tokens = parse_tokens(&numbers, &self.legend);
                match detail {
                    Detail::Within(lines) | Detail::Changed { lines, .. } => {
                        let shown = tokens_on(&tokens, &lines);
                        let id = result.get("resultId").and_then(Value::as_str).map(str::to_string);
                        let numbers = if id.is_some() { numbers } else { Vec::new() };
                        self.tell(Said::Painted(Painted { path: about, version, tokens, id, numbers }));
                        LspReply::Tokens(shown)
                    }
                    _ => LspReply::Tokens(tokens),
                }
            }
            // A command run on the server's side answers with nothing worth
            // showing; what it *changed* arrives separately, as a request to
            // apply an edit.
            Ask::Execute => LspReply::Done,
            Ask::Complete | Ask::Pull | Ask::Check | Ask::Fill => LspReply::Empty,
            Ask::References => some(by_file(parse_locations(result)), LspReply::Locations),
            Ask::Definition | Ask::TypeDefinition | Ask::Implementation | Ask::Declaration => {
                some(parse_locations(result), LspReply::Locations)
            }
        })
    }

    fn notified(&mut self, method: &str, params: Option<&RawValue>) {
        match method {
            "textDocument/publishDiagnostics" => {
                let mut params = tree(params);
                if let Some((path, version, items)) = parse_diagnostics(&params) {
                    // The server's own words, kept for the code action that
                    // will be asked about them.
                    let raw = params.get_mut("diagnostics").map(Value::take);
                    let raw = match raw {
                        Some(Value::Array(raw)) => raw,
                        _ => Vec::new(),
                    };
                    self.tell(Said::Published { path, version, raw, items });
                }
            }
            "tsserver/request" => {
                // One question, or several.
                let params = tree(params);
                let several = params.as_array().into_iter().flatten().filter(|one| one.is_array());
                let mut asked: Vec<&Value> = several.collect();
                if asked.is_empty() {
                    asked.push(&params);
                }
                for question in asked {
                    self.tell(Said::ForTypescript([0, 1, 2].map(|at| question.get(at).cloned().unwrap_or(Value::Null))));
                }
            }
            "$/progress" => {
                let params = tree(params);
                let ears = &self.ears;
                let busy = self.progress.take(&params, |title, cancellable| {
                    let mut work = ears.work(if title.is_empty() { "working" } else { title });
                    if cancellable {
                        let (writer, token) = (ears.writer.clone(), params.get("token").cloned());
                        work = work.stopped_by(move || {
                            writer.send(json!({ "jsonrpc": "2.0", "method": "window/workDoneProgress/cancel", "params": { "token": token } }));
                        });
                    }
                    work.start(&ears.actions)
                });
                if busy {
                    self.tell(Said::Busy);
                }
            }
            // Errors and warnings are the user's business — a project that
            // will not load, a toolchain that is missing; `info` and `log` are
            // the server talking to its own developers, and go in its log.
            "window/showMessage" => self.shown(&tree(params)),
            "window/logMessage" => {
                let params = tree(params);
                self.noted(&params);
                // What is shown is in `murci.log` by that.
                if let (Some(1), Some(text)) = (params.get("type").and_then(Value::as_u64), params.get("message").and_then(Value::as_str)) {
                    crate::logfile::note(format!("{} says: {text}", self.ears.command));
                }
                let text = params.get("message").and_then(Value::as_str).unwrap_or_default();
                if typescript::lost_its_compiler(&self.ears.command, text) {
                    self.hollow = Some(typescript::why_lost(&read_log(&self.ears.logs.noted)));
                }
            }
            _ => {}
        }
    }

    fn noted(&self, params: &Value) {
        let text = params.get("message").and_then(Value::as_str).unwrap_or_default().trim_end();
        let level = match params.get("type").and_then(Value::as_u64) {
            Some(1) => "error: ",
            Some(2) => "warning: ",
            _ => "",
        };
        if !text.is_empty() {
            log_to(&self.ears.logs.noted, format!("{level}{text}\n").as_bytes());
        }
    }

    fn shown(&self, params: &Value) {
        self.noted(params);
        let level = params.get("type").and_then(Value::as_u64);
        let text = params.get("message").and_then(Value::as_str).unwrap_or_default().trim();
        if matches!(level, Some(1 | 2)) && !text.is_empty() {
            self.act(Action::LspSaid { by: self.ears.key.clone(), text: format!("{}: {text}", self.ears.command) });
        }
    }

    /// A server-to-client request: it will wait forever if we stay silent.
    fn requested(&mut self, method: &str, id: &Value, params: Option<&RawValue>) {
        match method {
            // The server changing the user's files, which is what a code
            // action that runs a command comes to. Answered by the state,
            // which is what knows whether the edits still fit.
            "workspace/applyEdit" => {
                // One that changes nothing is made already.
                match given(&tree(params), "edit").map(parse_workspace_edit) {
                    Some(fixes) if !fixes.is_empty() => self.tell(Said::Apply(id.clone(), fixes)),
                    edit => self.answer(id, json!({ "applied": edit.is_some() })),
                }
            }
            // A question for the user, with the answers it offers: a project
            // to reload, a toolchain to fetch. Asked through the state, which
            // owns the dialogs; the answer comes back as `LspMessage::Answer`.
            "window/showMessageRequest" => {
                let params = tree(params);
                let message = params.get("message").and_then(Value::as_str).unwrap_or_default().trim().to_string();
                let choices: Vec<String> = params
                    .get("actions")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|item| item.get("title")?.as_str().map(str::to_string))
                    .collect();
                // With nothing to choose it is only something said.
                if choices.is_empty() {
                    self.answer(id, Value::Null);
                    return self.shown(&params);
                }
                self.act(Action::LspQuestion { asked: self.asked(id), message, choices });
            }
            // Answered by the supervisor, which is where what the user said
            // lives.
            "workspace/configuration" => {
                let params = tree(params);
                let sections = params.get("items").and_then(Value::as_array).map(|items| {
                    items
                        .iter()
                        .map(|item| item.get("section").and_then(Value::as_str).map(str::to_string))
                        .collect()
                });
                self.tell(Said::Configure(id.clone(), sections.unwrap_or_else(|| vec![None])));
            }
            // The folder this server was started for: what `initialize` said.
            "workspace/workspaceFolders" => {
                let folders = self.ears.key.1.as_deref().map_or(Value::Null, workspace_folders);
                self.answer(id, folders);
            }
            // A file is gone to and a page is the browser's. Nothing else: what
            // another program is started on is not a server's to say.
            "window/showDocument" => {
                let params = tree(params);
                let uri = params.get("uri").and_then(Value::as_str).unwrap_or_default();
                let start = params.pointer("/selection/start");
                let number = |field: &str| start.and_then(|at| number(at, field)).unwrap_or(0);
                let external = params.get("external") == Some(&Value::Bool(true));
                let shown = match uri_to_path(uri).filter(|_| !external) {
                    Some(path) if start.is_none() => Some(Action::OpenPath(path)),
                    Some(path) => Some(Action::RevealLocation {
                        path,
                        line: number("line"),
                        col: number("character"),
                        utf16: true,
                        from: self.ears.key.1.clone(),
                    }),
                    None => is_page(uri).then(|| Action::OsOpenUrl(uri.to_string())),
                };
                self.answer(id, json!({ "success": shown.is_some() }));
                if let Some(shown) = shown {
                    self.act(shown);
                }
            }
            // What was just extracted has a name nobody chose.
            "_typescript.rename" => {
                self.answer(id, Value::Null);
                let params = tree(params);
                let path = params.pointer("/textDocument/uri").and_then(Value::as_str).and_then(uri_to_path);
                let number = |field: &str| params.pointer("/position").and_then(|at| number(at, field));
                if let (Some(path), Some(line), Some(character)) = (path, number("line"), number("character")) {
                    self.act(Action::LspRenameAt { path, line, character });
                }
            }
            "workspace/diagnostic/refresh" => {
                self.answer(id, Value::Null);
                self.tell(Said::Repull);
            }
            "workspace/inlayHint/refresh" | "workspace/semanticTokens/refresh" | "workspace/foldingRange/refresh" => {
                self.answer(id, Value::Null);
                self.tell(Said::Repaint);
            }
            "client/registerCapability" | "client/unregisterCapability" => {
                self.answer(id, Value::Null);
                let params = tree(params);
                let (new, gone) = (parse_registrations(&params), parse_unregistrations(&params));
                self.since.retain(|had| !gone.contains(&had.id) && !new.iter().any(|new| new.id == had.id));
                self.since.extend(new);
                let caps = self.capable();
                self.tell(Said::Capable(caps));
            }
            "window/workDoneProgress/create" => self.answer(id, Value::Null),
            _ => self.ears.writer.send(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": METHOD_NOT_FOUND, "message": format!("{method} is not answered here") },
            })),
        }
    }
}

/// A list as an answer, which is no answer when it is empty.
pub(super) fn some<T>(items: Vec<T>, reply: impl FnOnce(Vec<T>) -> LspReply) -> LspReply {
    match items.is_empty() {
        true => LspReply::Empty,
        false => reply(items),
    }
}

/// What is drawn rather than read: turned away because the text changed, it is
/// asked again once that has rested.
pub const DRAWN: [Ask; 4] = [Ask::Hints, Ask::Tokens, Ask::Blocks, Ask::Colors];

/// The protocol id of `initialize`, the one question that is not a query.
pub(super) const INITIALIZE: i64 = 1;
/// And of `shutdown`, the last.
pub(super) const SHUTDOWN: i64 = 0;

const METHOD_NOT_FOUND: i64 = -32601;

fn error_text(error: &Value) -> String {
    error.get("message").and_then(Value::as_str).unwrap_or("request failed").to_string()
}

/// Whether an error is a server dropping a question because something changed
/// under it, rather than refusing it: `RequestCancelled`, `ContentModified`
/// and `ServerCancelled`, the last of which may say not to.
fn worth_asking_again(error: &Value) -> bool {
    let retrigger = error.pointer("/data/retriggerRequest").and_then(Value::as_bool);
    matches!(error.get("code").and_then(Value::as_i64), Some(-32802..=-32800)) && retrigger != Some(false)
}

/// Whether an error is of a server that could not just now, its project still
/// being read maybe, and not one of a question it does not take.
fn is_passing(error: &Value) -> bool {
    !matches!(error.get("code").and_then(Value::as_i64), Some(-32700 | -32602..=-32600 | -32802..=-32800))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Half a character costs itself and not the message it is in.
    #[test]
    fn a_character_cut_in_half_loses_only_itself() {
        for (json, read) in [
            (r#"["a\ud83d","b"]"#, json!(["a\u{fffd}", "b"])),
            (r#"["\udc00é\\n"]"#, json!(["\u{fffd}é\\n"])),
            (r#"["\ud83d\ud83d\ude00"]"#, json!(["\u{fffd}😀"])),
            (r#"["\\ud83d\ud83d"]"#, json!(["\\ud83d\u{fffd}"])),
        ] {
            let raw: &RawValue = serde_json::from_str(json).expect("a value");
            assert_eq!(tree(Some(raw)), read, "{json}");
        }
        assert_eq!(tree(None), Value::Null);
    }
}
