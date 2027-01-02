//! The supervisor thread: one loop owning every running server.

use super::*;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use crossbeam_channel::{Receiver, Sender};
use ropey::Rope;
use serde::{Serialize, Serializer};
use serde_json::value::RawValue;
use serde_json::{json, Value};
use crate::state::action::Action;
use crate::state::progress::{Ended, Reporter};
use crate::state::document::{Change, Channel};
use crate::syntax::Language;
use crate::workers::program::{quiet, Running};

/// Requests we are waiting on, shared with the reader thread — the one thing
/// the two sides both touch. Written by the supervisor when a query goes out,
/// read and removed by the reader when the answer comes back; a lock held for
/// one map operation, on neither the UI thread nor any hot path.
///
/// By the protocol's id. One map rather than a second keyed the same beside
/// it, which would be a second map to keep in step.
pub(super) type Pending = Arc<Mutex<HashMap<i64, Owed>>>;

/// A question a server owes an answer to.
pub(super) struct Owed {
    /// Ours, which the answer goes back under. Nobody's for a question of the
    /// worker's own ([`Ask::Pull`]).
    pub(super) request: u64,
    pub(super) kind: Ask,
    /// The file it was about, for the answers with nothing in them saying so.
    pub(super) about: PathBuf,
    /// The version of it the server had been told of.
    pub(super) version: u64,
    pub(super) detail: Detail,
    /// Its row, for as long as it is owed. None for a step of a look through
    /// the project, which has one of its own.
    pub(super) task: Option<Reporter>,
}

impl Owed {
    fn settle(self, how: Ended) {
        if let Some(task) = self.task {
            task.finish(how);
        }
    }

    /// Settle it off the list: what a server does not do is not work that went
    /// wrong.
    pub(super) fn withdraw(self) {
        if let Some(task) = self.task {
            task.withdraw();
        }
    }
}

/// What was asked of a server, to know it by should the server die of it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Asked {
    pub(super) kind: Ask,
    pub(super) about: PathBuf,
    /// Which question of its kind about that file. None for a kind asked again
    /// and again as the file is read and typed in: that one goes as a whole.
    exactly: Option<u64>,
}

impl Asked {
    pub(super) fn of(kind: Ask, about: &Path, version: u64, params: &str) -> Asked {
        let exactly = (!DRAWN.contains(&kind) && kind != Ask::Pull).then(|| {
            let mut hasher = rustc_hash::FxHasher::default();
            (version, params).hash(&mut hasher);
            hasher.finish()
        });
        Asked { kind, about: about.to_path_buf(), exactly }
    }

    fn is_all_of_its_kind(&self) -> bool {
        self.exactly.is_none()
    }
}

/// What a server was sent and has not answered, by the protocol's id. Called
/// off or given up on, a question stays: it may be what the server is stuck in.
/// The oldest is what it is taken to have died of.
#[derive(Clone, Default)]
pub(super) struct AtWork(Arc<Mutex<BTreeMap<i64, Asked>>>);

impl AtWork {
    /// More than a server has at once, but for one that never answers what was
    /// called off.
    const KEPT: usize = 64;

    pub(super) fn begin(&self, id: i64, asked: Asked) {
        if let Ok(mut asked_of) = self.0.lock() {
            asked_of.insert(id, asked);
            if asked_of.len() > Self::KEPT {
                asked_of.pop_first();
            }
        }
    }

    pub(super) fn answered(&self, id: i64) {
        if let Ok(mut asked_of) = self.0.lock() {
            asked_of.remove(&id);
        }
    }

    pub(super) fn oldest(&self) -> Option<Asked> {
        self.0.lock().ok()?.first_key_value().map(|(_, asked)| asked.clone())
    }
}

/// When a question stops being worth waiting for.
struct Waiting {
    at: Instant,
    id: i64,
    patience: Duration,
    /// Whether a server saying it is busy earns this one more time. Not where
    /// somebody asked for the wait to be short.
    extends: bool,
}

/// A question held for a server still starting, or for the file it is about to
/// be read: whether it is answered at all is only known once it has started.
struct HeldQuery {
    id: i64,
    asked: Asked,
    body: String,
}

/// A server on its way: what is for it waits, in the order it came.
#[derive(Default)]
struct Starting {
    attempt: u64,
    task: Option<Reporter>,
    held: Vec<(Instant, LspMessage)>,
}

impl Starting {
    /// When a held message stops being worth holding: a question's patience.
    fn due(at: Instant, message: &LspMessage, timeout: Option<Duration>) -> Option<Instant> {
        match message {
            LspMessage::Query { patience, .. } => patience.or(timeout).map(|wait| at + wait),
            _ => None,
        }
    }

    fn next_deadline(&self, timeout: Option<Duration>) -> Option<Instant> {
        self.held.iter().filter_map(|(at, message)| Starting::due(*at, message, timeout)).min()
    }
}

/// A process that has started, and what it was started as.
pub struct Started {
    child: Running,
    command: String,
    basis: Basis,
    tuning: Tuning,
    /// What it is told as it starts.
    options: Value,
}

/// Where asking about one file's diagnostics has got to.
#[derive(Default)]
struct Pull {
    inflight: bool,
    /// The file changed while a question was out: ask once more after it.
    dirty: bool,
    /// The last answer's name, so an unchanged one costs a word.
    last: Option<String>,
    /// When to ask again, after being turned away, and how often that was.
    again: Option<Instant>,
    refused: u32,
}

/// The complaints about one file as the server wrote them, which is what a
/// code action hands back: the protocol says its context is the diagnostics
/// the server itself gave, some with a `data` blob only it can read. Apart by
/// how they came, because a server may do both and each replaces its own.
#[derive(Default)]
pub(super) struct Complaints {
    published: Vec<Value>,
    pulled: Vec<Value>,
}

pub(super) struct Server {
    child: Running,
    writer: Writer,
    /// The command that actually started, which is not always the first one we
    /// would have tried.
    pub(super) command: String,
    /// What it was started on and with: anything else, and it is started again.
    basis: Basis,
    with: Tuning,
    /// Whether what it would be started on is being looked at, and whether that
    /// is to be done once more after.
    looking: Option<bool>,
    initialized: bool,
    /// Its row until it is.
    on_its_way: Option<Reporter>,
    /// Who waits for it to be gone, let go of when it is.
    awaited: Option<Sender<()>>,
    /// Where its questions are listed, and as whose.
    actions: Sender<Action>,
    key: Key,
    /// Notifications held back until `initialized` has been sent.
    queued: Vec<String>,
    /// Edits held back the same way — as edits, not as the message they would
    /// become. What a `didChange` may say depends on what the server asked
    /// for, and it has not said yet: rendering one now would freeze it into
    /// the whole-file form for a server about to ask for the splices.
    held: HashMap<PathBuf, Batch>,
    /// Questions held back the same way, with what each of them is, so the one
    /// thing that can only be decided once the server has answered
    /// `initialize` — whether it answers this kind of question at all — is
    /// decided when they go rather than assumed when they were asked.
    queued_queries: Vec<HeldQuery>,
    pub(super) open: HashMap<PathBuf, u64>,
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
    /// The files being read to be lent, by the number of the read.
    pub(super) reading: HashMap<PathBuf, u64>,
    pending: Pending,
    at_work: AtWork,
    /// What the processes before this one died of, which it is not asked.
    fatal: HashSet<Asked>,
    /// What the server said it can do, from its `initialize` reply. Empty
    /// until then, which is why nothing that reads it happens before.
    pub(super) caps: Value,
    /// What it has against each open file. Dropped with each of them.
    complaints: HashMap<PathBuf, Complaints>,
    pulls: HashMap<PathBuf, Pull>,
    /// The last list of code actions this server offered, and the request it
    /// answered. Kept for the same reason the diagnostics are: what runs an
    /// offer is the offer itself, given back exactly as it arrived.
    ///
    /// One list, not a list per request: a person is looking at one list of
    /// offers, and the numbers in an older one mean something else.
    offered: Option<(u64, Vec<Value>)>,
    /// The last completions it listed, as it wrote them, and the request they
    /// answered: resolving a row is giving the row back. One list, for the
    /// reason there is one of the offers.
    completed: Option<(u64, String)>,
    /// The lenses last asked for, until all of them have said what they run.
    lenses: Option<Lenses>,
    /// What the names in one whole file are, and the version of it: the last
    /// asked about, of a server that answers about no less.
    painted: Option<Arc<Painted>>,
    /// The look through its project somebody asked for, while it lasts.
    pub(super) sweep: Option<sweep::Sweep>,
    /// Whether files have been lent to it for one, so that what it takes back
    /// on being given one back is no news.
    pub(super) swept: bool,
    /// Questions not yet answered. A handful: the state calls off its older
    /// ones.
    waiting: Vec<Waiting>,
    /// When a server that has not answered `initialize` is given up on.
    starting: Option<Instant>,
    /// Waits in a row that ran out in silence, and when the last of them did:
    /// however many questions share one, it is one. A server that has stopped
    /// answering is not a server that has crashed — nothing dies, nothing is
    /// reported, and the editor waits forever — so this is what turns one into
    /// the other.
    silent: u32,
    silent_at: Option<Instant>,
    /// When it was last given something to do.
    pub(super) used: Instant,
    /// Whether it has said anything at all since a question last ran out.
    heard: Arc<AtomicBool>,
    /// Protocol request ids. `1` is `initialize`, so queries start past it.
    next_id: i64,
}

/// Coalesce `didChange` so a fast typist does not generate 60 full-document
/// syncs a second. The newest text per path wins.
pub(super) const FLUSH_INTERVAL: Duration = Duration::from_millis(150);

/// How long a crash is remembered when counting how badly a server is doing.
/// One crash an hour is a server that hit something odd and should come back;
/// one that goes on past [`MAX_CRASHES`] cannot survive what we hand it.
/// Minutes, not seconds: a type-checker running out of memory takes that long
/// to fill it, and a shorter window restarted it into the same wall forever.
pub(super) const CRASH_WINDOW: Duration = Duration::from_secs(10 * 60);
pub(super) const MAX_CRASHES: u32 = 3;

/// Waits in a row a server may let run out before it is treated as
/// wedged and killed — which is a crash as far as everything else here is
/// concerned, so the files come back on its replacement.
pub(super) const MAX_SILENT: u32 = 3;

/// How many times a question's patience a server has to answer `initialize`:
/// one that unpacks a runtime first takes far longer than a hover may.
const STARTING_PATIENCE: u32 = 4;

/// How long to leave a server that turned a pull away, and how often before
/// taking it at its word.
const PULL_AGAIN: Duration = Duration::from_millis(500);
const MAX_REFUSED: u32 = 10;

/// How long a server told to exit has to do it: enough to write out an index.
const LEAVING: Duration = Duration::from_millis(500);

/// How long the server of a project that is only *in* a folder on show is kept
/// with none of its files open. The folder itself keeps its server.
pub(super) const IDLE: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 10 * 60 });

/// How long what a server is started with has to stay as it is before that
/// server is started again: it is typed a letter at a time.
const SETTLED: Duration = Duration::from_millis(if cfg!(test) { 50 } else { 1_000 });

/// How long the packages of a project have to stay as they are for the same:
/// an install takes them away before it puts them back. And how often to look.
const INSTALLED: Duration = Duration::from_millis(if cfg!(test) { 50 } else { 2_000 });
const LOOKS: u32 = 30;

/// How many lines of what a server printed are written down when it dies.
const LAST_WORDS: usize = 20;

/// How much of a server's stderr is kept: enough to read what it said about
/// the last thing that went wrong, never a session's worth of chatter.
pub(super) const LOG_KEEP: usize = 64 * 1024;

/// The end of what a server wrote, as bytes.
pub(super) type Log = Arc<Mutex<Vec<u8>>>;

/// What there is to read of a server. Apart, because the last words on stderr
/// are why it died, and the last thing it noted is not.
#[derive(Clone, Default)]
pub(super) struct Logs {
    pub(super) stderr: Log,
    /// What it had to say in the protocol (`window/logMessage`).
    pub(super) noted: Log,
}

impl Logs {
    fn read(&self) -> String {
        let (stderr, noted) = (read_log(&self.stderr), read_log(&self.noted));
        match stderr.trim().is_empty() || noted.is_empty() {
            true => noted + &stderr,
            false => format!("{noted}\nOn stderr:\n{stderr}"),
        }
    }
}

pub(super) fn log_to(log: &Log, more: &[u8]) {
    if let Ok(mut tail) = log.lock() {
        keep_tail(&mut tail, more, LOG_KEEP);
    }
}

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
    version: u64,
    text: Rope,
    changes: Option<Vec<Change>>,
}

impl Batch {
    /// The edits after these. The splices are *appended* rather than replaced,
    /// and one lot arriving without them makes the batch textual for good: half
    /// a description of how a file got here is worse than none.
    fn take_in(&mut self, later: Batch) {
        self.version = later.version;
        self.text = later.text;
        match (self.changes.as_mut(), later.changes) {
            (Some(held), Some(more)) => held.extend(more),
            _ => self.changes = None,
        }
    }
}

/// What the worker's half of `lsp.json` comes to. Not the whole of it: the
/// hover delay is the widget's and the popup width is the formatter's.
#[derive(Clone, PartialEq)]
pub(super) struct Tuning {
    /// How long a question may go unanswered. `None` when the user turned the
    /// waiting off, and then nothing is ever given up on.
    timeout: Option<Duration>,
    /// How much of the machine's memory a server may use, and 0 for all of it.
    memory_percent: u8,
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
            memory_percent: crate::user::lsp::Lsp::default().server_memory_percent,
            servers: Arc::new(BTreeMap::new()),
        }
    }
}

impl From<&crate::user::lsp::Lsp> for Tuning {
    fn from(config: &crate::user::lsp::Lsp) -> Tuning {
        Tuning {
            timeout: (config.answer_timeout_ms > 0).then(|| Duration::from_millis(config.answer_timeout_ms)),
            memory_percent: config.server_memory_percent,
            servers: Arc::new(config.servers.clone()),
        }
    }
}

impl Tuning {
    /// What was said about a server, if anything.
    fn of(&self, name: &str) -> Option<&crate::user::lsp::Server> {
        self.servers.get(name)
    }

    /// Whether a server starts under this as it would under `other`.
    fn starts(&self, name: &str, other: &Tuning) -> bool {
        let said = |tuning: &Tuning| tuning.of(name).cloned().unwrap_or_default();
        self.memory_percent == other.memory_percent && said(self).starts_as(&said(other))
    }

    /// The settings to push at it, when any were written.
    fn settings_of(&self, name: &str) -> Option<&Value> {
        self.of(name).map(|said| &said.settings).filter(|settings| !settings.is_null())
    }
}

/// How a server has been dying, and under which settings.
pub(super) struct Crashes {
    last: Instant,
    strikes: u32,
    why: String,
    with: Tuning,
}

pub(super) fn run(
    rx: Receiver<LspMessage>,
    self_tx: Sender<LspMessage>,
    actions: Sender<Action>,
    mut registry: Arc<Registry>,
) {
    let mut servers: HashMap<Key, Server> = HashMap::new();
    let mut pending: HashMap<Key, HashMap<PathBuf, Batch>> = HashMap::new();
    let mut tuning = Tuning::default();
    // When each server last died, and how many times in a row it has been
    // dying. One entry per language/root that has ever crashed, which is
    // bounded by the servers there are, not by the crashes.
    let mut crashes: HashMap<Key, Crashes> = HashMap::new();
    // What each server that died had died of, until its replacement has it.
    let mut fatal: HashMap<Key, HashSet<Asked>> = HashMap::new();
    // The end of what each server wrote, about [`LOG_KEEP`] bytes of each kind.
    // Under the command that wrote it. Outlives the process, because a server that died is the one whose log
    // is worth reading; bounded by the servers there are, like `crashes`.
    let mut logs: HashMap<Key, (String, Logs)> = HashMap::new();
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
    // The servers on their way, and the numbers told apart by.
    let mut starting: HashMap<Key, Starting> = HashMap::new();
    // What Vue's server asked of TypeScript's while that was on its way.
    let mut for_typescript: Vec<LspMessage> = Vec::new();
    // And what was put to it, as whom: it may go before it answers.
    let mut asked_of_typescript: Vec<(Key, u32, Value)> = Vec::new();
    let mut numbers = 0u64..;
    // What was held for one that has started, ahead of what came since.
    let (again_tx, again) = crossbeam_channel::unbounded::<LspMessage>();
    // When `lsp.json` has settled, while it is changing.
    let mut settling: Option<Instant> = None;

    loop {
        let is_there = |key: &Key, pid: u32| servers.get(key).is_some_and(|server| server.pid() == pid);
        let unanswered: Vec<_> = asked_of_typescript.extract_if(.., |(key, pid, _)| !is_there(key, *pid)).collect();
        for (key, _, id) in unanswered {
            answer_vue(&mut servers, &key.1, &id, &Value::Null);
        }
        let incoming = if again.is_empty() { &rx } else { &again };
        let flush = match due {
            Some(at) => crossbeam_channel::at(at),
            None => crossbeam_channel::never(),
        };
        // The next thing to run out of patience, across every server: with
        // nothing in flight there is nothing to wake up for.
        let overdue = match servers.iter().flat_map(|((_, root), server)| server.next_deadline().into_iter().chain(server.idle_at(root, &on_show)))
            .chain(starting.values().filter_map(|waits| waits.next_deadline(tuning.timeout)))
            .chain(settling)
            .min()
        {
            Some(at) => crossbeam_channel::at(at),
            None => crossbeam_channel::never(),
        };
        crossbeam_channel::select! {
            recv(incoming) -> msg => {
                let Ok(msg) = msg else { break };
                // For a server on its way, or that is to be: held until it is
                // there. Finding one and running it both wait on the disk.
                if let Some(key) = msg.addressed().cloned() {
                    let starts = matches!(msg, LspMessage::DidOpen { .. } | LspMessage::Query { .. });
                    let specs = registry.specs(&key.0);
                    if let Some(first) = specs.first().filter(|_| starts && !starting.contains_key(&key) && !servers.contains_key(&key) && !given_up(&crashes, &key)) {
                        let attempt = numbers.next().unwrap_or_default();
                        report(&actions, &key, LspStatus::Starting(first.name.clone()));
                        let task = work(&first.name, "starting", &key).start(&actions);
                        starting.insert(key.clone(), Starting { attempt, task: Some(task), ..Default::default() });
                        begin(key.clone(), attempt, specs.to_vec(), on_show.clone(), tuning.clone(), &self_tx);
                    }
                    if let Some(waits) = starting.get_mut(&key) {
                        waits.held.push((Instant::now(), msg));
                        continue;
                    }
                }
                // There now, or not coming: either way there is an answer.
                if matches!(msg, LspMessage::Launched { .. }) {
                    for question in for_typescript.drain(..) {
                        let _ = self_tx.send(question);
                    }
                }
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
                        //
                        // One in a folder on show stays a while without files:
                        // see [`IDLE`].
                        let kept = |root: &Root| roots.contains(root) || root.as_deref().is_some_and(|root| on_sidebar(root, &on_show));
                        let dead: Vec<Key> = servers.keys().chain(starting.keys()).filter(|(_, root)| !kept(root)).cloned().collect();
                        // Given up on in a folder that has gone, it is tried
                        // again when the folder is back.
                        crashes.retain(|(_, root), _| kept(root));
                        fatal.retain(|(_, root), _| kept(root));
                        for key in dead {
                            let had_files = stop(&mut servers, &mut starting, &mut pending, &key, &actions);
                            logs.remove(&key);
                            let _ = actions.send(Action::LspRetired(key.clone()));
                            // A root nobody is in should have no files in it
                            // either, so this is a disagreement rather than a
                            // tidy-up: something is still open on a server
                            // being killed. Reported like a crash — the files
                            // are announced again, to the server whose project
                            // they are in now — because a document left
                            // pointing at a killed server is the same silence,
                            // whichever of us was wrong about the root.
                            if had_files {
                                lose(&actions, &key, true);
                            }
                        }
                    }

                    LspMessage::Server { op, to: key } => {
                        if op == ServerOp::Log {
                            let (server, log) = match logs.get(&key) {
                                Some((command, log)) => (command.clone(), Some(log.read())),
                                None => (registry.best(&key).to_string(), None),
                            };
                            let _ = actions.send(Action::LspLog { by: key, server, log });
                            continue;
                        }
                        let had_files = stop(&mut servers, &mut starting, &mut pending, &key, &actions);
                        // Asked for by name, so the strikes against it are
                        // forgiven: a restart is somebody trying again.
                        crashes.remove(&key);
                        fatal.remove(&key);
                        // A restart says nothing here: the files it hands back
                        // start the replacement, and that says `Starting`.
                        if op == ServerOp::Stop {
                            report(&actions, &key, LspStatus::Stopped);
                        }
                        // With files or without: one that had given up has files
                        // announced nowhere, waiting for exactly this.
                        if had_files || op == ServerOp::Restart {
                            lose(&actions, &key, op == ServerOp::Restart);
                        }
                    }

                    LspMessage::Release { servers: running, held } => {
                        for key in running {
                            if let Some(server) = servers.get_mut(&key) {
                                server.awaited = Some(held.clone());
                            }
                            let had_files = stop(&mut servers, &mut starting, &mut pending, &key, &actions);
                            report(&actions, &key, LspStatus::Stopped);
                            if had_files {
                                lose(&actions, &key, false);
                            }
                        }
                    }

                    LspMessage::Answer { asked, choice } => {
                        answer(&servers, asked, choice.map_or(Value::Null, |title| json!({ "title": title })));
                    }

                    LspMessage::Applied { asked, applied } => {
                        // What it does next, it does to the text as it is now.
                        flush_server(&mut servers, &mut pending, &(asked.server.clone(), asked.root.clone()), tuning.timeout);
                        answer(&servers, asked, json!({ "applied": applied }));
                    }

                    LspMessage::DidOpen { to: key, path, language, version, text } => {
                        // Whatever was in hand for this file described the
                        // conversation before this one: the server is about to
                        // be given the text itself.
                        pending.entry(key.clone()).or_default().remove(&path);
                        // One lent it has what was on disk, and is no longer
                        // the one asked about it.
                        for (_, other) in servers.iter_mut().filter(|(other, _)| **other != key) {
                            give_back(other, &path);
                        }
                        let Some(server) = servers.get_mut(&key) else {
                            // Said, or it would be taken for announced: the
                            // edits after it would go to whatever server comes
                            // next, on top of what the disk holds. And why,
                            // which may have been forgotten there since.
                            if let Some(crashes) = crashes.get(&key).filter(|_| given_up(&crashes, &key)) {
                                report(&actions, &key, LspStatus::Failed(crashes.why.clone()));
                            }
                            let _ = actions.send(Action::LspNotOpened { by: key, path });
                            continue;
                        };
                        // Closed first if it is open: held to answer a question,
                        // or announced on both sides of a restart. Two `didOpen`s
                        // for one file is a thing no server is promised.
                        server.used = Instant::now();
                        server.borrowed.retain(|held| *held != path);
                        server.reading.remove(&path);
                        close(server, &path);
                        server.open.insert(path.clone(), version);
                        announce(server, &path, open_id(language), version, &text);
                        release(server, &actions);
                        pull(server, &path, tuning.timeout);
                    }

                    LspMessage::DidChange { path, to, version, text, changes } => {
                        let batch = Batch { version, text, changes };
                        let pending = pending.entry(to).or_default();
                        match pending.get_mut(&path) {
                            Some(held) => held.take_in(batch),
                            None => drop(pending.insert(path, batch)),
                        }
                        // The first change of a batch decides when the batch
                        // goes; the ones after it ride along with it.
                        due.get_or_insert_with(|| Instant::now() + FLUSH_INTERVAL);
                    }

                    // The question is off. The reply is dropped by whoever
                    // asked either way; this is about the server, which is
                    // otherwise still working on it.
                    LspMessage::Cancel(request) => {
                        for waits in starting.values_mut() {
                            waits.held.retain(|(_, held)| !matches!(held, LspMessage::Query { request: r, .. } if *r == request));
                        }
                        // One may be several: a question put to every server
                        // concerned, a list whose rows are asked about.
                        for server in servers.values_mut() {
                            server.call_off(|owed| owed.request == request && !owed.kind.is_own());
                            server.lenses.take_if(|lenses| lenses.request == request);
                        }
                    }

                    LspMessage::Settings { config, registry: now } => {
                        // What serves a language has changed: the one that did
                        // goes, for the files announced after this.
                        let before = std::mem::replace(&mut registry, now);
                        let gone = |(id, _): &&Key| before.specs(id) != registry.specs(id);
                        let gone: HashSet<Key> = servers.keys().chain(starting.keys()).chain(crashes.keys()).chain(logs.keys()).filter(gone).cloned().collect();
                        for key in gone {
                            stop(&mut servers, &mut starting, &mut pending, &key, &actions);
                            crashes.remove(&key);
                            fatal.remove(&key);
                            logs.remove(&key);
                            let _ = actions.send(Action::LspRetired(key));
                        }
                        let before = std::mem::replace(&mut tuning, Tuning::from(&*config));
                        // The servers already running hear the half of it that
                        // can reach them: what they were told about their
                        // settings is a notification they take at any time. Told rather than made to ask — a server
                        // that pulls instead will pull, and gets the same
                        // answer from the same place. Only what changed: some
                        // servers load their project again to be told.
                        for server in servers.values_mut() {
                            let settings = tuning.settings_of(&server.command);
                            if settings == before.settings_of(&server.command) {
                                continue;
                            }
                            let settings = settings_for(&tuning, server);
                            // Taken back out of the file is said as nothing at
                            // all, which is not the same as not being said.
                            let settings = settings.map_or_else(|| json!({}), Cow::into_owned);
                            notify(server, "workspace/didChangeConfiguration", json!({ "settings": settings }));
                        }
                        // The half they are started with, once it stops changing.
                        if before != tuning {
                            settling = Some(Instant::now() + SETTLED);
                        }
                    }

                    LspMessage::Query { request, kind, path, to: key, line, character, detail, patience } => {
                        // Whatever is queued for this server goes first: an
                        // answer about text it has not been told about yet is
                        // an answer about the wrong file.
                        flush_server(&mut servers, &mut pending, &key, tuning.timeout);
                        let Some(server) = servers.get_mut(&key) else {
                            let why = match given_up(&crashes, &key) {
                                true => "it keeps failing: restart it to try again".to_string(),
                                false => format!("{} is not there", registry.best(&key)),
                            };
                            reply(&actions, request, LspReply::Failed(why));
                            continue;
                        };
                        server.used = Instant::now();
                        if let (Detail::Builtins, Some(program)) = (&detail, &server.basis.program) {
                            let found = sweep::builtins_beside(program);
                            reply(&actions, request, found.map_or_else(|why| LspReply::Failed(why.to_string()), LspReply::Builtins));
                            continue;
                        }
                        // A question it said it does not answer is a round trip
                        // to be told so. Only once it has said — before that
                        // the question waits with the rest.
                        let detail = match detail {
                            Detail::Run(run) if kind == Ask::Tokens && server.initialized && !provides(&server.caps, kind, &detail) => Detail::Within(run),
                            detail => detail,
                        };
                        // One file's are kept, of a server that answers about
                        // no less: scrolling through it is not another question.
                        let painted = server.painted.as_ref().filter(|painted| painted.path == path);
                        let detail = match (detail, painted) {
                            (Detail::Within(lines), Some(painted)) if server.open.get(&path) == Some(&painted.version) => {
                                reply(&actions, request, LspReply::Tokens(tokens_on(&painted.tokens, &lines)));
                                continue;
                            }
                            (Detail::Within(lines), Some(painted)) if painted.id.is_some() => {
                                let changed = Detail::Changed { lines, since: Arc::clone(painted) };
                                if provides(&server.caps, kind, &changed) { changed } else { Detail::Within(lines) }
                            }
                            (detail, _) => detail,
                        };
                        if server.initialized && !provides(&server.caps, kind, &detail) {
                            reply(&actions, request, server.unasked(kind, &detail));
                            continue;
                        }
                        // A question about a file it has never been told about
                        // is a question about nothing, and the nothing comes
                        // back as an empty answer: this is where a declaration
                        // in a `.d.ts` nobody has open stops being unanswerable.
                        // `workspace/symbol` is the exception — it names a file
                        // only to say which server to ask.
                        if (kind != Ask::Named || detail == Detail::Builtins) && !server.open.contains_key(&path) && !server.reading.contains_key(&path) {
                            borrow(server, &key, &path, numbers.next().unwrap_or_default(), &self_tx);
                        }
                        let complaints = server.complaints.get(&path);
                        let params = query_params(&path, kind, line, character, &detail, complaints);
                        ask(server, request, kind, &path, detail, &params, tuning.timeout, patience);
                    }

                    // The rest of a row just accepted. Nothing is flushed
                    // first, which is the point: the row is about the text
                    // before the name went in.
                    LspMessage::Resolve { request, kind, answer, index, path, to } => {
                        let server = servers.get_mut(&to);
                        let row = server.and_then(|server| {
                            let (_, raw) = server.completed.as_ref().filter(|(from, _)| *from == answer)?;
                            let row = completion_row(raw, index)?.to_owned();
                            Some((server, row))
                        });
                        let Some((server, row)) = row else {
                            reply(&actions, request, LspReply::Empty);
                            continue;
                        };
                        // Said with the list, there is nothing to ask for.
                        let whole: Option<Value> = (kind == Ask::Describe).then(|| serde_json::from_str(row.get()).ok()).flatten();
                        let resolves = provides(&server.caps, kind, &Detail::None);
                        match whole {
                            Some(whole) if !resolves || given(&whole, "documentation").is_some() => {
                                reply(&actions, request, parse_described(&whole).map_or(LspReply::Empty, LspReply::Described));
                            }
                            _ if resolves => {
                                ask(server, request, kind, &path, Detail::None, &row, tuning.timeout, None);
                            }
                            _ => reply(&actions, request, LspReply::Empty),
                        }
                    }

                    // One of the offers this server made, given back to it.
                    //
                    // An offer carries an edit, or a command, or both — and
                    // when it carries both the protocol is explicit about the
                    // order: the edit first, then the command. So the edit
                    // goes back alone, and the command is asked for (`edited`)
                    // once it is made and the server has been told of it.
                    LspMessage::Invoke { request, answer, index, edited, path, to: key, patience } => {
                        // Whatever is queued for this file goes first, for the
                        // reason a query does it: a command run against text
                        // the server has not been told about is a command run
                        // against the wrong file.
                        flush_server(&mut servers, &mut pending, &key, tuning.timeout);
                        // The list this number counts into is the one that is
                        // still on screen, or the number means something else.
                        let offer = servers.get_mut(&key).and_then(|server| {
                            let (_, items) = server.offered.as_ref().filter(|(from, _)| *from == answer)?;
                            let item = items.get(index)?.clone();
                            Some((server, item))
                        });
                        let Some((server, item)) = offer else {
                            reply(&actions, request, LspReply::Failed("that offer is no longer on the table".into()));
                            continue;
                        };
                        // One with no edit in it may only not have worked it
                        // out yet. A bare command has none to work out.
                        let bare = item.get("command").is_some_and(Value::is_string);
                        if !edited && !bare && given(&item, "edit").is_none() && provides(&server.caps, Ask::Unfold, &Detail::None) {
                            ask(server, request, Ask::Unfold, &path, Detail::Offer { answer, index }, &item, tuning.timeout, patience);
                            continue;
                        }
                        run_offer(server, request, &path, &item, edited, (tuning.timeout, patience), &actions);
                    }

                    LspMessage::Moving { request, files } => {
                        for key in servers.keys().cloned().collect::<Vec<_>>() {
                            let about: Vec<_> = files.iter().filter(|(from, _)| concerns(servers.get(&key), &key, "willRename", from)).cloned().collect();
                            let Some((first, _)) = about.first() else { continue };
                            flush_server(&mut servers, &mut pending, &key, tuning.timeout);
                            ask_ahead(servers.get_mut(&key), request, Ask::Moving, first, &moved_params(&about), tuning.timeout);
                        }
                    }

                    LspMessage::Deleting { request, paths } => {
                        for key in servers.keys().cloned().collect::<Vec<_>>() {
                            let about: Vec<&PathBuf> = paths.iter().filter(|path| concerns(servers.get(&key), &key, "willDelete", path)).collect();
                            let Some(first) = about.first() else { continue };
                            flush_server(&mut servers, &mut pending, &key, tuning.timeout);
                            ask_ahead(servers.get_mut(&key), request, Ask::Deleting, first, &named_params(&about), tuning.timeout);
                        }
                    }

                    LspMessage::Moved(files) => {
                        for (key, server) in servers.iter_mut() {
                            let about: Vec<_> = files.iter().filter(|(from, _)| concerns(Some(server), key, "didRename", from)).cloned().collect();
                            if !about.is_empty() {
                                notify(server, "workspace/didRenameFiles", moved_params(&about));
                            }
                        }
                    }

                    LspMessage::Created(paths) => tell_of(&mut servers, "didCreate", "workspace/didCreateFiles", &paths),
                    LspMessage::Deleted(paths) => tell_of(&mut servers, "didDelete", "workspace/didDeleteFiles", &paths),

                    LspMessage::WillSave { path, to } => {
                        flush_one(&mut servers, &mut pending, &to, &path, tuning.timeout);
                        if let Some(server) = servers.get_mut(&to).filter(|server| server.initialized) {
                            notify(server, "textDocument/willSave", json!({ "textDocument": { "uri": file_uri(&path) }, "reason": SAVED_BY_HAND }));
                        }
                    }

                    LspMessage::DidSave { path, to, text } => {
                        flush_one(&mut servers, &mut pending, &to, &path, tuning.timeout);
                        // One still starting has the edits to come, and reads
                        // the disk as it is when it does.
                        if let Some(server) = servers.get_mut(&to).filter(|server| server.initialized) {
                            if hears_of_saves(&server.caps) {
                                let wanted = server.caps.pointer("/textDocumentSync/save/includeText") == Some(&Value::Bool(true));
                                notify(server, "textDocument/didSave", Saved {
                                    text_document: Named { uri: file_uri(&path) },
                                    text: wanted.then_some(Text(&text)),
                                });
                            }
                            // What is on disk is what another file's
                            // diagnostics may be read from, where the server
                            // says they are.
                            if server.caps.pointer("/diagnosticProvider/interFileDependencies") == Some(&Value::Bool(true)) {
                                pull_all(server, tuning.timeout);
                            } else {
                                pull(server, &path, tuning.timeout);
                            }
                        }
                    }

                    LspMessage::DidClose { path, to } => {
                        if let Some(pending) = pending.get_mut(&to) {
                            pending.remove(&path);
                        }
                        if let Some(server) = servers.get_mut(&to) {
                            close(server, &path);
                            // Opened again, it is given another chance.
                            server.fatal.retain(|asked| asked.about != path);
                            server.used = Instant::now();
                        }
                    }

                    // Called off since, it is let go of again.
                    LspMessage::Launched { key, attempt, outcome } if starting.get(&key).is_none_or(|waits| waits.attempt != attempt) => {
                        if let Ok(started) = outcome {
                            reap(started.child, false, None);
                        }
                    }

                    LspMessage::Launched { key, outcome, .. } => {
                        let Starting { held, task, .. } = starting.remove(&key).unwrap_or_default();
                        let started = outcome.and_then(|started| {
                            // `lsp.json` changed meanwhile: looked at like any
                            // other change to it.
                            if started.tuning != tuning {
                                settling.get_or_insert_with(|| Instant::now() + SETTLED);
                            }
                            welcome(*started, &key, &mut logs, &registry, &self_tx, &actions, &tuning)
                        });
                        match started {
                            Ok(mut server) => {
                                server.on_its_way = task.map(|mut task| {
                                    task.rename(work(&server.command, "starting", &key));
                                    task
                                });
                                server.fatal = fatal.remove(&key).unwrap_or_default();
                                servers.insert(key, server);
                                for (_, message) in held {
                                    let _ = again_tx.send(message);
                                }
                            }
                            Err(status) => {
                                if let Some(task) = task {
                                    task.finish(Ended::Failed(match &status {
                                        LspStatus::Failed(why) => why.clone(),
                                        _ => "it is not installed".into(),
                                    }));
                                }
                                report(&actions, &key, status);
                                abandon(held, &actions, None);
                            }
                        }
                    }

                    // Somebody was elsewhere, where anything may have been
                    // done: the servers that watch the disk themselves know.
                    LspMessage::Returned => {
                        let keys: Vec<Key> = servers.keys().cloned().collect();
                        for key in keys {
                            catch_up(&mut servers, &key, &registry, &self_tx);
                        }
                    }

                    // Half a question, whose other half has nobody to go to.
                    LspMessage::Internal(key, pid, Said::Prepared { request, .. } | Said::Unfolded { request, .. } | Said::Lenses { request, .. })
                        if servers.get(&key).is_none_or(|server| server.pid() != pid) =>
                    {
                        reply(&actions, request, LspReply::Failed(STOPPED.into()));
                    }

                    // A process killed on purpose may still be talking: its
                    // replacement, if there is one, said none of it.
                    LspMessage::Internal(key, pid, _) if servers.get(&key).is_none_or(|server| server.pid() != pid) => {}

                    // It will say the same however often it is started, so it
                    // is given up on at once.
                    LspMessage::Internal(key, _, Said::Initialized(Err(why))) => {
                        if let Some(server) = servers.get(&key) {
                            crashes.insert(key.clone(), Crashes { last: Instant::now(), strikes: MAX_CRASHES + 1, why: why.clone(), with: server.with.clone() });
                        }
                        end(&mut servers, &mut pending, &key, &actions, &why, false);
                        report(&actions, &key, LspStatus::Failed(why));
                        lose(&actions, &key, false);
                    }

                    LspMessage::Internal(key, _, Said::Initialized(Ok(caps))) => {
                        if let Some(server) = servers.get_mut(&key) {
                            tell_abilities(&actions, &key, &server.command, &caps);
                            server.initialized = true;
                            server.starting = None;
                            server.on_its_way = None;
                            server.caps = caps;
                            notify(server, "initialized", json!({}));
                            // What `lsp.json` says this one is to be
                            // configured with, pushed at it now that it is
                            // listening. Servers are split about half and half
                            // on whether they take this or pull it, and the
                            // ones that pull get the same answer from the same
                            // place — so saying it is never wrong, and not
                            // saying it leaves the pushers on their defaults.
                            if let Some(settings) = settings_for(&tuning, server) {
                                notify(server, "workspace/didChangeConfiguration", json!({ "settings": settings }));
                            }
                            for msg in std::mem::take(&mut server.queued) {
                                server.writer.send_text(msg);
                            }
                            // Then the edits made while it was starting, in
                            // the form it has just asked for — after the
                            // `didOpen`s above, which are what they are edits
                            // to.
                            for (path, batch) in std::mem::take(&mut server.held) {
                                send_change(server, &path, batch);
                            }
                            // The questions asked while it was starting: their
                            // wait starts here, but for the ones that were only
                            // ever given a short one.
                            server.extend_waits();
                            release(server, &actions);
                            pull_all(server, tuning.timeout);
                            report(&actions, &key, LspStatus::Running(server.command.clone()));
                            // Asked nothing until now, or given up on.
                            let _ = actions.send(Action::LspDecorationsStale);
                        }
                    }

                    LspMessage::Internal(key, _, Said::Capable(caps)) => {
                        let Some(server) = servers.get_mut(&key) else { continue };
                        if server.caps == caps {
                            continue;
                        }
                        let pulls = |caps: &Value| provides(caps, Ask::Pull, &Detail::None);
                        let newly = !pulls(&server.caps) && pulls(&caps);
                        tell_abilities(&actions, &key, &server.command, &caps);
                        server.caps = caps;
                        server.painted = None;
                        let _ = actions.send(Action::LspDecorationsStale);
                        if newly {
                            pull_all(server, tuning.timeout);
                        }
                    }

                    LspMessage::Internal(key, _, Said::Painted(painted)) => {
                        if let Some(server) = servers.get_mut(&key) {
                            server.painted = Some(Arc::new(painted));
                        }
                    }

                    LspMessage::Internal(key, _, Said::Checked { run, about, found }) => {
                        if let Some(server) = servers.get_mut(&key) {
                            sweep::heard(server, run, &about, found, &mut numbers);
                        }
                    }

                    LspMessage::Check { path, to: key, skip } => {
                        // What it reads of the files being edited is what is on screen.
                        flush_server(&mut servers, &mut pending, &key, tuning.timeout);
                        if let Some(server) = servers.get_mut(&key).filter(|server| server.initialized) {
                            let languages = registry.languages(&key.0).collect();
                            let run = numbers.next().unwrap_or_default();
                            sweep::begin(server, &key, sweep::Wanted { run, path, skip, languages }, &self_tx, &actions);
                        }
                    }

                    LspMessage::Uncheck { to } => {
                        if let Some(server) = servers.get_mut(&to) {
                            sweep::stop(server);
                        }
                    }

                    // The server of Vue knows the templates, and has no TypeScript in
                    // it: it asks ours, by way of its client.
                    LspMessage::Internal(key, pid, Said::ForTypescript(asked))
                        if !servers.keys().any(|of| answers_vue(of, &key, &registry)) && starting.keys().any(|of| answers_vue(of, &key, &registry)) =>
                    {
                        for_typescript.push(LspMessage::Internal(key, pid, Said::ForTypescript(asked)));
                    }

                    LspMessage::Internal(key, _, Said::ForTypescript([id, command, with])) => {
                        match servers.iter_mut().find(|(of, server)| answers_vue(of, &key, &registry) && typescript::takes_vue(&server.command)) {
                            Some((of, server)) => {
                                let question = json!({
                                    "jsonrpc": "2.0",
                                    "id": format!("{}{id}", typescript::FOR_VUE),
                                    "method": "workspace/executeCommand",
                                    "params": { "command": "typescript.tsserverRequest", "arguments": [command, with] },
                                });
                                asked_of_typescript.push((of.clone(), server.pid(), id));
                                match server.initialized {
                                    true => server.writer.send(question),
                                    false => server.queued.push(question.to_string()),
                                }
                            }
                            None => answer_vue(&mut servers, &key.1, &id, &Value::Null),
                        }
                    }

                    LspMessage::Internal(key, _, Said::FromTypescript { id, answer }) => {
                        asked_of_typescript.retain(|(of, _, asked)| *of != key || *asked != id);
                        answer_vue(&mut servers, &key.1, &id, &answer);
                    }

                    LspMessage::Internal(key, _, Said::Repaint) => {
                        if let Some(server) = servers.get_mut(&key) {
                            server.painted = None;
                            let _ = actions.send(Action::LspDecorationsStale);
                        }
                    }

                    LspMessage::Internal(key, _, Said::Lenses { request, about, items }) => {
                        let Some(server) = servers.get_mut(&key) else { continue };
                        let bare: Vec<(usize, Value)> = match provides(&server.caps, Ask::Fill, &Detail::None) {
                            true => {
                                let bare = items.iter().enumerate().filter(|(_, lens)| given(lens, "command").is_none());
                                bare.take(MAX_FILLED).map(|(index, lens)| (index, lens.clone())).collect()
                            }
                            false => Vec::new(),
                        };
                        server.lenses = Some(Lenses { request, items, owed: bare.len() });
                        for (index, lens) in &bare {
                            let detail = Detail::Offer { answer: request, index: *index };
                            if !ask(server, request, Ask::Fill, &about, detail, lens, tuning.timeout, None) {
                                let filled = Said::Filled { request, index: *index, item: None };
                                let _ = self_tx.send(LspMessage::Internal(key.clone(), server.pid(), filled));
                            }
                        }
                        list_lenses(server, &actions);
                    }

                    LspMessage::Internal(key, _, Said::Filled { request, index, item }) => {
                        let Some(server) = servers.get_mut(&key) else { continue };
                        // Of a list asked for again since, it is nobody's.
                        let Some(lenses) = server.lenses.as_mut().filter(|lenses| lenses.request == request) else { continue };
                        lenses.owed = lenses.owed.saturating_sub(1);
                        if let (Some(item), Some(lens)) = (item, lenses.items.get_mut(index)) {
                            *lens = item;
                        }
                        list_lenses(server, &actions);
                    }

                    LspMessage::Internal(key, _, Said::Busy) => {
                        let Some(server) = servers.get_mut(&key) else { continue };
                        // A server that is talking is not a server that has
                        // stopped: every question in flight gets its wait back.
                        // Without this the timeout kills exactly the servers
                        // that are being honest about taking a while.
                        server.extend_waits();
                        server.silent = 0;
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
                            .map(|(path, touch)| {
                                let kind = match touch {
                                    Touch::Created => 1,
                                    Touch::Changed => 2,
                                    Touch::Deleted => 3,
                                };
                                (path, json!({ "uri": file_uri(path), "type": kind }))
                            })
                            .collect();
                        for ((id, root), server) in servers.iter_mut() {
                            // One of ours to answer a question from is what the
                            // disk said then: let go of, the next question
                            // reads it again.
                            for (path, _) in &paths {
                                give_back(server, path);
                                // And so is what is still being read.
                                if server.reading.contains_key(path) {
                                    borrow(server, &(id.clone(), root.clone()), path, numbers.next().unwrap_or_default(), &self_tx);
                                }
                            }
                            let changes: Vec<&Value> = events
                                .iter()
                                // Its own project, and whatever it has open
                                // outside it — a dependency it sent us to.
                                // And the code of the projects beside it, which
                                // it may use: not their manifests, which would
                                // have it load itself again.
                                .filter(|(path, _)| {
                                    watches(root.as_deref(), path)
                                        || server.open.contains_key(*path)
                                        || root.as_deref().is_some_and(|root| beside(root, path, &on_show))
                                            && registry.languages(id).any(|language| language == Language::from_path(path))
                                })
                                .map(|(_, event)| event)
                                .collect();
                            if changes.is_empty() {
                                continue;
                            }
                            server.painted = None;
                            notify(
                                server,
                                "workspace/didChangeWatchedFiles",
                                json!({ "changes": changes }),
                            );
                        }
                        // Packages installed are watched by nobody.
                        let installs: Vec<&Path> = paths
                            .iter()
                            .map(|(path, _)| path.as_path())
                            .filter(|path| path.file_name().and_then(|name| name.to_str()).is_some_and(|name| typescript::is_install(name) || python::is_environment(name)))
                            .collect();
                        // Those of the folders above a project are its too.
                        let has = |root: Option<&Path>, path: &Path| {
                            watches(root, path) || root.zip(path.parent()).is_some_and(|(root, dir)| root.starts_with(dir))
                        };
                        let keys: Vec<Key> = servers.keys().filter(|(_, root)| installs.iter().any(|path| has(root.as_deref(), path))).cloned().collect();
                        for key in keys {
                            catch_up(&mut servers, &key, &registry, &self_tx);
                        }
                    }

                    LspMessage::Internal(key, _, Said::Read { path, read, text }) => {
                        let Some(server) = servers.get_mut(&key).filter(|server| server.reading.get(&path) == Some(&read)) else { continue };
                        server.reading.remove(&path);
                        if let Some(text) = text {
                            lend(server, &path, &text);
                        }
                        // One that cannot be read is asked about all the same:
                        // the server may know it.
                        release(server, &actions);
                    }

                    LspMessage::Internal(key, _, Said::Looked(basis)) => {
                        let Some(server) = servers.get_mut(&key) else { continue };
                        let dirty = server.looking.take() == Some(true);
                        if basis != server.basis {
                            renew(&mut servers, &mut pending, &key, &actions);
                        } else if dirty {
                            look(server, &key, &registry, &self_tx);
                        }
                    }

                    LspMessage::Internal(key, _, Said::Offered(request, items)) => {
                        if let Some(server) = servers.get_mut(&key) {
                            server.offered = Some((request, items));
                        }
                    }

                    LspMessage::Internal(key, _, Said::Prepared { request, kind, about, item }) => {
                        let Some(server) = servers.get_mut(&key) else { continue };
                        let params = match kind {
                            Ask::Link => item,
                            _ => json!({ "item": item }),
                        };
                        ask(server, request, kind, &about, Detail::Prepared, &params, tuning.timeout, None);
                    }

                    LspMessage::Internal(key, _, Said::Unfolded { request, about, answer, index, item }) => {
                        let Some(server) = servers.get_mut(&key) else { continue };
                        // Kept whole: its command is asked for by the same number.
                        if let Some((_, items)) = server.offered.as_mut().filter(|(from, _)| *from == answer)
                            && let Some(kept) = items.get_mut(index)
                        {
                            *kept = item.clone();
                        }
                        run_offer(server, request, &about, &item, false, (tuning.timeout, None), &actions);
                    }

                    LspMessage::Internal(key, _, Said::Completed(request, raw)) => {
                        if let Some(server) = servers.get_mut(&key) {
                            server.completed = Some((request, raw));
                        }
                    }

                    // Its own words are kept only for a file it still has
                    // open: nothing asks about the others again. And nothing of
                    // one it was lent, which is another server's to speak of.
                    LspMessage::Internal(key, _, Said::Published { path, version, raw, items }) => {
                        let Some(server) = servers.get_mut(&key).filter(|s| !s.borrowed.contains(&path)) else { continue };
                        if !server.open.contains_key(&path) {
                            if server.swept && items.is_empty() {
                                continue;
                            }
                            let _ = actions.send(Action::Diagnostics { by: key, path, version: None, said: Channel::Pushed, items });
                            continue;
                        }
                        // One that does not say is about what it was last told.
                        let version = version.or(server.open.get(&path).copied());
                        server.complaints.entry(path.clone()).or_default().published = raw;
                        let _ = actions.send(Action::Diagnostics { by: key, path, version, said: Channel::Pushed, items });
                    }

                    LspMessage::Internal(key, _, Said::Pulled { path, version, outcome }) => {
                        let Some(server) = servers.get_mut(&key) else { continue };
                        let Some(state) = server.pulls.get_mut(&path) else { continue };
                        state.inflight = false;
                        match outcome {
                            Pulled::Full { id, raw, items } => {
                                state.last = id;
                                state.refused = 0;
                                server.complaints.entry(path.clone()).or_default().pulled = raw;
                                let _ = actions.send(Action::Diagnostics { by: key.clone(), path: path.clone(), version: Some(version), said: Channel::Pulled, items });
                            }
                            Pulled::Unchanged { id } => {
                                state.last = id.or(state.last.take());
                                state.refused = 0;
                                // As it was said: the marks on screen have moved
                                // with the typing, and not all of them back.
                                let held = server.complaints.get(&path).map(|said| diagnostics_of(&said.pulled)).unwrap_or_default();
                                let _ = actions.send(Action::Diagnostics { by: key.clone(), path: path.clone(), version: Some(version), said: Channel::Pulled, items: held });
                            }
                            Pulled::Refused { again } => {
                                state.refused += 1;
                                match again && state.refused <= MAX_REFUSED {
                                    true => state.again = Some(Instant::now() + PULL_AGAIN),
                                    // Left be until the next change, which
                                    // starts the count over.
                                    false => state.refused = 0,
                                }
                            }
                        }
                        if std::mem::take(&mut state.dirty) {
                            pull(server, &path, tuning.timeout);
                        }
                    }

                    LspMessage::Internal(key, _, Said::Repull) => {
                        if let Some(server) = servers.get_mut(&key) {
                            pull_all(server, tuning.timeout);
                        }
                    }

                    // Edits that do not say which text they are for are for
                    // what the server had last been told.
                    LspMessage::Internal(key, pid, Said::Apply(id, mut fixes)) => {
                        let Some(server) = servers.get(&key) else { continue };
                        for fix in &mut fixes {
                            if let Fix::Edit { path, version, .. } = fix
                                && !server.borrowed.contains(path)
                            {
                                *version = version.or(server.open.get(path).copied());
                            }
                        }
                        let command = server.command.clone();
                        let (server, root) = key;
                        let asked = ServerQuestion { server, command, root, pid, id };
                        let _ = actions.send(Action::LspApplyEdit { asked, fixes });
                    }

                    LspMessage::Internal(key, _, Said::Configure(id, sections)) => {
                        let Some(server) = servers.get(&key) else { continue };
                        let settings = settings_for(&tuning, server);
                        let answer: Vec<Value> = sections
                            .iter()
                            .map(|section| match (settings.as_deref(), section) {
                                (Some(settings), Some(section)) => match crate::user::lsp::section_of(settings, section) {
                                    Value::Null => unsaid(section),
                                    said => said,
                                },
                                // No section asked for is the whole of what we
                                // were told.
                                (Some(settings), None) => settings.clone(),
                                (None, Some(section)) => unsaid(section),
                                (None, None) => Value::Null,
                            })
                            .collect();
                        server.writer.answer(&id, Value::Array(answer));
                    }

                    LspMessage::Internal(key, _, Said::Exited { why, over }) => {
                        let Some(server) = servers.get_mut(&key) else { continue };
                        let (command, with) = (server.command.clone(), server.with.clone());
                        if let Some((_, logs)) = logs.get(&key) {
                            let printed = read_log(&logs.stderr);
                            let last: Vec<&str> = printed.trim().lines().rev().take(LAST_WORDS).collect();
                            // Why is said with its status.
                            if !last.is_empty() {
                                crate::logfile::note(format!("{command} ended by itself, after printing\n{}", last.into_iter().rev().collect::<Vec<_>>().join("\n")));
                            }
                        }
                        let mut deadly = std::mem::take(&mut server.fatal);
                        // What it died of is not put to the next one, so that
                        // everything else it answers goes on being answered.
                        let over = over.filter(|asked| deadly.insert(asked.clone()));
                        fatal.insert(key.clone(), deadly);
                        // A reader that gave up on a garbled stream leaves the
                        // process running, and nothing else would ever end it.
                        let had_files = end(&mut servers, &mut pending, &key, &actions, &why, false);
                        // A crash is not the end of the server, it is the end
                        // of *that* process: the files are still open in the
                        // editor and the user is still typing in them. Unless
                        // it is dying as fast as it starts — a file that makes
                        // tsserver run out of heap makes it run out again the
                        // moment we hand it back, and a respawn loop is worse
                        // than no server at all.
                        let now = Instant::now();
                        // No strike where a whole kind of question goes with
                        // it: there are only so many, and it may be cured.
                        let strike = u32::from(!over.as_ref().is_some_and(Asked::is_all_of_its_kind));
                        let strikes = match crashes.get(&key) {
                            Some(before) if now.duration_since(before.last) < CRASH_WINDOW => before.strikes + strike,
                            _ => strike,
                        };
                        crashes.insert(key.clone(), Crashes { last: now, strikes, why: why.clone(), with });
                        report(&actions, &key, LspStatus::Failed(why));
                        lose(&actions, &key, had_files && strikes <= MAX_CRASHES);
                        if let Some(asked) = over.filter(Asked::is_all_of_its_kind) {
                            let file = asked.about.file_name().unwrap_or_default().to_string_lossy();
                            let text = format!("{command} died working on the {} of {file}: they are off there until the file is opened again or the server restarted", asked.kind.label());
                            let _ = actions.send(Action::LspSaid { by: key, text });
                        }
                    }
                }
            }
            recv(flush) -> _ => {
                due = None;
                let keys: Vec<Key> = pending.keys().cloned().collect();
                for key in keys {
                    flush_server(&mut servers, &mut pending, &key, tuning.timeout);
                }
                pending.clear();
            }
            // Questions that have gone unanswered long enough to say so. A
            // server that answers nothing and dies of nothing is the one
            // failure the editor could not see: the popup never opened, the
            // status line said "hover…" for the rest of the afternoon.
            recv(overdue) -> _ => {
                let now = Instant::now();
                if settling.take_if(|at| *at <= now).is_some() {
                    resettle(&mut servers, &mut pending, &crashes, &registry, &tuning, &self_tx, &actions);
                }
                for (key, waits) in &mut starting {
                    let late = |(at, message): &mut (Instant, LspMessage)| Starting::due(*at, message, tuning.timeout).is_some_and(|due| due <= now);
                    let late: Vec<_> = waits.held.extract_if(.., late).collect();
                    abandon(late, &actions, Some(&format!("{} is still starting", registry.best(key))));
                }
                // No file is lost with one: it has none but what we lent it.
                let idle: Vec<Key> = servers
                    .iter()
                    .filter(|((_, root), server)| server.idle_at(root, &on_show).is_some_and(|at| at <= now))
                    .map(|(key, _)| key.clone())
                    .collect();
                for key in idle {
                    if let Some(server) = servers.remove(&key) {
                        retire(server, &actions, STOPPED, true);
                    }
                    logs.remove(&key);
                    let _ = actions.send(Action::LspRetired(key));
                }
                let mut wedged: Vec<Key> = Vec::new();
                for (key, server) in servers.iter_mut() {
                    // A question out of time is only a sign of a wedged server
                    // when it has said nothing else in the meantime either.
                    let talking = server.waiting.iter().any(|waiting| waiting.at <= now)
                        && server.heard.swap(false, Ordering::Relaxed);
                    if talking {
                        server.silent = 0;
                    }
                    let (late, waiting) = std::mem::take(&mut server.waiting).into_iter().partition(|waiting| waiting.at <= now);
                    server.waiting = waiting;
                    let late: Vec<Waiting> = late;
                    for Waiting { id, patience, extends, at } in late {
                        // Answered, and this is only the deadline outliving the
                        // reply: the reader takes it out of the map as it lands,
                        // which is the one place the two threads meet.
                        let Some(owed) = server.pending.lock().ok().and_then(|mut m| m.remove(&id)) else { continue };
                        // Nobody is waiting for it now, and it may be the work
                        // that is keeping the server from everything else.
                        let sent = server.call_back(id);
                        if owed.kind == Ask::Pull {
                            if let Some(state) = server.pulls.get_mut(&owed.about) {
                                state.inflight = false;
                                if std::mem::take(&mut state.dirty) {
                                    state.again = Some(now);
                                }
                            }
                            continue;
                        }
                        // A short wait somebody asked for says nothing about
                        // the server, nor does one the last silence was part of.
                        let asked = at.checked_sub(patience);
                        // Nor one nobody asked, which is put again by itself.
                        let is_drawn = DRAWN.contains(&owed.kind);
                        if sent && !talking && extends && !is_drawn && server.silent_at.is_none_or(|last| asked.is_some_and(|asked| asked >= last)) {
                            server.silent += 1;
                            server.silent_at = Some(now);
                        }
                        // One row of a list, which is listed without it.
                        if let (Ask::Fill, Detail::Offer { answer, index }) = (owed.kind, &owed.detail) {
                            let filled = Said::Filled { request: *answer, index: *index, item: None };
                            let _ = self_tx.send(LspMessage::Internal(key.clone(), server.pid(), filled));
                            continue;
                        }
                        let why = match sent {
                            true => format!("{} did not answer the {}", server.command, owed.kind.label()),
                            false if server.initialized => format!("{} is still being read", owed.about.display()),
                            false => format!("{} is still starting", server.command),
                        };
                        reply(&actions, owed.request, if is_drawn { LspReply::AskAgain } else { LspReply::Failed(why.clone()) });
                        owed.settle(Ended::Failed(why));
                    }
                    let again: Vec<PathBuf> = server
                        .pulls
                        .iter_mut()
                        .filter(|(_, state)| state.again.is_some_and(|at| at <= now))
                        .map(|(path, state)| {
                            state.again = None;
                            path.clone()
                        })
                        .collect();
                    for path in again {
                        pull(server, &path, tuning.timeout);
                    }
                    if server.starting.is_some_and(|at| at <= now) {
                        server.starting = None;
                        wedged.push(key.clone());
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
                        server.child.kill_all();
                    }
                }
            }
        }
    }

    // Asked all at once and waited for together, so a server that writes its
    // index on the way out gets to, and ten of them cost no more than one.
    let mut leaving: Vec<Server> = servers.drain().map(|(_, server)| server).collect();
    for server in &mut leaving {
        server.dismiss();
    }
    let until = Instant::now() + LEAVING;
    while Instant::now() < until && leaving.iter_mut().any(|server| matches!(server.child.try_wait(), Ok(None))) {
        std::thread::sleep(Duration::from_millis(5));
    }
    for server in &mut leaving {
        server.child.kill_all();
        let _ = server.child.wait();
    }
}

pub(super) fn flush_one(servers: &mut HashMap<Key, Server>, pending: &mut HashMap<Key, HashMap<PathBuf, Batch>>, key: &Key, path: &Path, timeout: Option<Duration>) {
    let Some(batch) = pending.get_mut(key).and_then(|pending| pending.remove(path)) else { return };
    // Nothing for a file it was never given: a change that crossed the news of
    // a crash is for the server that went. Nor for one read off the disk to
    // answer a question, which is not the text the change was made to.
    if let Some(server) = servers.get_mut(key).filter(|server| server.is_edited(path)) {
        server.open.insert(path.to_path_buf(), batch.version);
        send_change(server, path, batch);
        // What another file's names are may have been said in this one.
        server.painted.take_if(|painted| painted.path != path);
        pull(server, path, timeout);
    }
}

/// The answer to a question somebody here asked.
fn reply(actions: &Sender<Action>, request: u64, reply: LspReply) {
    let _ = actions.send(Action::LspReply { request, reply });
}

/// What a server asked, answered: only to the process that did, since one
/// started since then is not waiting, and never sent that id.
fn answer(servers: &HashMap<Key, Server>, asked: ServerQuestion, result: Value) {
    let ServerQuestion { server, root, pid, id, .. } = asked;
    if let Some(server) = servers.get(&(server, root)).filter(|server| server.pid() == pid) {
        server.writer.answer(&id, result);
    }
}

/// Every change one server has not been told of: a question may be about any
/// file it has, a rename most of all.
fn flush_server(servers: &mut HashMap<Key, Server>, pending: &mut HashMap<Key, HashMap<PathBuf, Batch>>, key: &Key, timeout: Option<Duration>) {
    let paths: Vec<PathBuf> = pending.get(key).into_iter().flat_map(HashMap::keys).cloned().collect();
    for path in paths {
        flush_one(servers, pending, key, &path, timeout);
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
            Some(held) => held.take_in(batch),
            None => {
                server.held.insert(path.to_path_buf(), batch);
            }
        }
        return;
    }
    let text = &batch.text;
    let changes = match (sync_kind(&server.caps) == 2, &batch.changes) {
        (true, Some(changes)) => changes
            .iter()
            .map(|c| Changed {
                range: Some(ChangedRange {
                    start: Place { line: c.line, character: c.start_u16 },
                    end: Place { line: c.end_line, character: c.end_u16 },
                }),
                text: Content::Splice(&c.text),
            })
            .collect::<Vec<_>>(),
        _ => vec![Changed { range: None, text: Content::Whole(Text(text)) }],
    };
    notify(server, "textDocument/didChange", Changes {
        text_document: Versioned { uri: file_uri(path), version: batch.version },
        content_changes: changes,
    });
}

/// A rope, written out as it is walked: a file on its way to a server is in
/// memory once more as the message, and not as a string and a tree besides.
struct Text<'a>(&'a Rope);

impl Serialize for Text<'_> {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.collect_str(self.0)
    }
}

#[derive(Serialize)]
#[serde(untagged)]
enum Content<'a> {
    Splice(&'a str),
    Whole(Text<'a>),
}

#[derive(Serialize)]
struct Place {
    line: usize,
    character: usize,
}

#[derive(Serialize)]
struct ChangedRange {
    start: Place,
    end: Place,
}

#[derive(Serialize)]
struct Changed<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    range: Option<ChangedRange>,
    text: Content<'a>,
}

#[derive(Serialize)]
struct Named {
    uri: String,
}

#[derive(Serialize)]
struct Versioned {
    uri: String,
    version: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Changes<'a> {
    text_document: Versioned,
    content_changes: Vec<Changed<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Saved<'a> {
    text_document: Named,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<Text<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Opened<'a> {
    text_document: OpenedText<'a>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OpenedText<'a> {
    uri: String,
    language_id: &'a str,
    version: u64,
    text: Text<'a>,
}

fn announce(server: &mut Server, path: &Path, language_id: &str, version: u64, text: &Rope) {
    let text_document = OpenedText { uri: file_uri(path), language_id, version, text: Text(text) };
    notify(server, "textDocument/didOpen", Opened { text_document });
}

/// A file closed on a server, and everything kept about it here.
fn close(server: &mut Server, path: &Path) {
    let known = server.open.remove(path).is_some();
    server.held.remove(path);
    server.complaints.remove(path);
    server.pulls.remove(path);
    // Another's too, whose names may have been said in this one.
    server.painted = None;
    if known {
        notify(server, "textDocument/didClose", json!({ "textDocument": { "uri": file_uri(path) } }));
    }
}

/// The answer for a section nobody has said anything about. A whole subject is
/// an empty object, which is what an editor that knows its settings answers
/// and what some servers read fields off without looking; one setting within
/// it has no value to give.
fn unsaid(section: &str) -> Value {
    match section.contains('.') {
        true => Value::Null,
        false => json!({}),
    }
}

/// Put a question to a server, or hold it for one still starting. `false` for
/// one it has died of, which fails here, but for whoever waits in the worker.
#[expect(clippy::too_many_arguments, reason = "each is a thing of its own that the caller has in hand")]
pub(super) fn ask(
    server: &mut Server,
    request: u64,
    kind: Ask,
    about: &Path,
    detail: Detail,
    params: &impl Serialize,
    timeout: Option<Duration>,
    patience: Option<Duration>,
) -> bool {
    let id = server.next_id;
    server.next_id += 1;
    let Some(params) = written(params).and_then(|params| RawValue::from_string(params).ok()) else { return true };
    let version = server.open.get(about).copied().unwrap_or(0);
    let asked = Asked::of(kind, about, version, params.get());
    if server.fatal.contains(&asked) {
        if !kind.is_own() && kind != Ask::Fill {
            let why = format!("{} died of this question: restart it to ask again", server.command);
            reply(&server.actions, request, LspReply::Failed(why));
        }
        return false;
    }
    let message = Question { jsonrpc: "2.0", id, method: kind.method(&detail), params };
    let Some(body) = written(&message) else { return true };
    let task = (kind != Ask::Check).then(|| {
        let mut work = work(&server.command, kind.label(), &server.key);
        if !kind.is_own() {
            let calls_off = server.actions.clone();
            work = work.stopped_by(move || {
                // Nobody left to tell: the editor is going.
                let _ = calls_off.send(Action::CallOff { request });
            });
        }
        work.start(&server.actions)
    });
    if let Ok(mut map) = server.pending.lock() {
        map.insert(id, Owed { request, kind, about: about.to_path_buf(), version, detail, task });
    }
    if let Some(wait) = patience.or(timeout) {
        server.waiting.push(Waiting { at: Instant::now() + wait, id, patience: wait, extends: patience.is_none() });
    }
    let query = HeldQuery { id, asked, body };
    match server.initialized && !server.reading.contains_key(about) {
        true => server.put(query),
        false => server.queued_queries.push(query),
    }
    true
}

/// Do what an offer says: its edit goes back to be made, else its command is
/// run. A command is the server doing it on its own side, and what it changes
/// arrives as a `workspace/applyEdit` of its own.
fn run_offer(server: &mut Server, request: u64, path: &Path, item: &Value, edited: bool, (timeout, patience): (Option<Duration>, Option<Duration>), actions: &Sender<Action>) {
    let reply = |said| reply(actions, request, said);
    let edit = given(item, "edit").filter(|_| !edited).map(parse_workspace_edit).unwrap_or_default();
    let command = command_of(item).filter(|command| can_run(command, &server.caps));
    if !edit.is_empty() {
        return reply(match command.is_some() {
            true => LspReply::EditsThen(edit),
            false => match parse_stop(item) {
                Some(stop) => LspReply::EditsTo(edit, stop),
                None => LspReply::Edits(edit),
            },
        });
    }
    let Some(command) = command else {
        return reply(match given(item, "edit") {
            Some(_) => LspReply::Done,
            None => LspReply::Failed("that offer does nothing".into()),
        });
    };
    // An editor's to do, not the server's.
    if let Some(places) = places_shown(command) {
        return reply(some(places, LspReply::Locations));
    }
    let params = json!({
        "command": command.get("command").cloned().unwrap_or(Value::Null),
        "arguments": command.get("arguments").cloned().unwrap_or(json!([])),
    });
    ask(server, request, Ask::Execute, path, Detail::None, &params, timeout, patience);
}

/// What rust-analyzer would have done next about a name it made up.
pub(super) const NAME_IT: &str = "rust-analyzer.rename";

/// How many lenses that came without a command are asked about. A list is read
/// from the top, and a server works each of these out by itself.
const MAX_FILLED: usize = 100;

/// The lenses of a file, some of them still being asked about.
struct Lenses {
    request: u64,
    items: Vec<Value>,
    owed: usize,
}

/// List the lenses, once nothing more is owed about them.
fn list_lenses(server: &mut Server, actions: &Sender<Action>) {
    let Some(lenses) = server.lenses.take_if(|lenses| lenses.owed == 0) else { return };
    let (rows, raw) = parse_lenses(&lenses.items, &server.caps);
    server.offered = Some((lenses.request, raw));
    reply(actions, lenses.request, some(rows, LspReply::Actions));
}

fn tell_abilities(actions: &Sender<Action>, key: &Key, command: &str, caps: &Value) {
    let able = Abilities { check: sweep::way(command, caps).is_some(), ..abilities_of(caps) };
    let _ = actions.send(Action::LspAble { by: key.clone(), able: Arc::new(able) });
}

/// What a server is doing now.
fn report(actions: &Sender<Action>, key: &Key, status: LspStatus) {
    let _ = actions.send(Action::LspStatusChanged { by: key.clone(), status });
}

/// A server is gone: `reopen` has its files announced again.
fn lose(actions: &Sender<Action>, key: &Key, reopen: bool) {
    let _ = actions.send(Action::LspServerLost { by: key.clone(), reopen });
}

/// `TextDocumentSaveReason.Manual`.
const SAVED_BY_HAND: u8 = 1;

/// Whether a server hears about a file made, moved or deleted: its own
/// project's, and of the ones it asked for.
fn concerns(server: Option<&Server>, key: &Key, operation: &str, path: &Path) -> bool {
    watches(key.1.as_deref(), path) && server.is_some_and(|server| hears_of(&server.caps, operation, path))
}

/// Ask a server what else has to change, before anything has. It has been told
/// the text on screen by now, which is what it answers about.
fn ask_ahead(server: Option<&mut Server>, request: u64, kind: Ask, first: &Path, params: &Value, timeout: Option<Duration>) {
    if let Some(server) = server.filter(|server| provides(&server.caps, kind, &Detail::None)) {
        ask(server, request, kind, first, Detail::None, params, timeout, None);
    }
}

/// Tell each server that wants to know of the files of its own among these.
fn tell_of(servers: &mut HashMap<Key, Server>, operation: &str, method: &str, paths: &[PathBuf]) {
    for (key, server) in servers.iter_mut() {
        let about: Vec<&PathBuf> = paths.iter().filter(|path| concerns(Some(server), key, operation, path)).collect();
        if !about.is_empty() {
            notify(server, method, named_params(&about));
        }
    }
}

fn named_params(paths: &[&PathBuf]) -> Value {
    let files: Vec<Value> = paths.iter().map(|path| json!({ "uri": file_uri(path) })).collect();
    json!({ "files": files })
}

fn moved_params(files: &[(PathBuf, PathBuf)]) -> Value {
    let files: Vec<Value> = files.iter().map(|(from, to)| json!({ "oldUri": file_uri(from), "newUri": file_uri(to) })).collect();
    json!({ "files": files })
}

/// Send the questions there is nothing left to hold for, but those it turns out
/// not to answer.
fn release(server: &mut Server, actions: &Sender<Action>) {
    if !server.initialized {
        return;
    }
    for held in std::mem::take(&mut server.queued_queries) {
        if server.reading.contains_key(&held.asked.about) {
            server.queued_queries.push(held);
            continue;
        }
        let refused = match server.pending.lock().as_deref_mut() {
            Ok(owed) => match owed.get(&held.id).is_some_and(|asked| !provides(&server.caps, asked.kind, &asked.detail)) {
                true => owed.remove(&held.id),
                false => None,
            },
            Err(_) => None,
        };
        let Some(owed) = refused else {
            server.put(held);
            continue;
        };
        server.waiting.retain(|waiting| waiting.id != held.id);
        reply(actions, owed.request, server.unasked(owed.kind, &owed.detail));
        owed.withdraw();
    }
}

pub(super) fn pull_params(caps: &Value, path: &Path) -> Value {
    let mut params = json!({ "textDocument": { "uri": file_uri(path) } });
    if let Some(id) = caps.pointer("/diagnosticProvider/identifier") {
        params["identifier"] = id.clone();
    }
    params
}

/// Ask what is wrong with a file, of a server that waits to be asked. One
/// question out per file; what changes meanwhile is asked about after it.
fn pull(server: &mut Server, path: &Path, timeout: Option<Duration>) {
    if !provides(&server.caps, Ask::Pull, &Detail::None) {
        return;
    }
    // Nobody is looking at one opened only to answer a question from.
    if !server.initialized || !server.is_edited(path) {
        return;
    }
    let state = server.pulls.entry(path.to_path_buf()).or_default();
    if state.inflight {
        state.dirty = true;
        return;
    }
    state.inflight = true;
    state.again = None;
    let mut params = pull_params(&server.caps, path);
    if let Some(last) = &state.last {
        params["previousResultId"] = json!(last);
    }
    if !ask(server, 0, Ask::Pull, path, Detail::None, &params, timeout, None)
        && let Some(state) = server.pulls.get_mut(path)
    {
        state.inflight = false;
    }
}

/// Bounded by the files this server has open.
fn pull_all(server: &mut Server, timeout: Option<Duration>) {
    let open: Vec<PathBuf> = server.open.keys().cloned().collect();
    for path in open {
        pull(server, &path, timeout);
    }
}

impl Server {
    /// When it is let go of for want of files, one that `root` does not keep.
    fn idle_at(&self, root: &Root, on_show: &[PathBuf]) -> Option<Instant> {
        let kept = root.as_ref().is_none_or(|root| on_show.contains(root));
        (!kept && self.open.len() == self.borrowed.len()).then(|| self.used + IDLE)
    }

    fn next_deadline(&self) -> Option<Instant> {
        let again = self.pulls.values().filter_map(|state| state.again);
        self.waiting.iter().map(|waiting| waiting.at).chain(self.starting).chain(again).min()
    }

    fn extend_waits(&mut self) {
        let now = Instant::now();
        // The answered ones go here, or a server that keeps talking keeps them.
        if let Ok(pending) = self.pending.lock() {
            self.waiting.retain(|waiting| pending.contains_key(&waiting.id));
        }
        for waiting in self.waiting.iter_mut().filter(|waiting| waiting.extends) {
            waiting.at = now + waiting.patience;
        }
    }

    fn put(&self, query: HeldQuery) {
        self.at_work.begin(query.id, query.asked);
        self.writer.send_text(query.body);
    }

    /// Nobody is waiting for this one any more. Still held here, it never goes;
    /// else the server is told, and this says so.
    fn call_back(&mut self, id: i64) -> bool {
        self.waiting.retain(|waiting| waiting.id != id);
        let held = self.queued_queries.len();
        self.queued_queries.retain(|query| query.id != id);
        let sent = self.queued_queries.len() == held;
        if sent {
            self.writer.send(json!({ "jsonrpc": "2.0", "method": "$/cancelRequest", "params": { "id": id } }));
        }
        sent
    }

    pub(super) fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Whether it has a file because somebody has it open here.
    pub(super) fn is_edited(&self, path: &Path) -> bool {
        self.open.contains_key(path) && !self.borrowed.iter().any(|held| held == path)
    }

    /// Take back every question like this.
    pub(super) fn call_off(&mut self, like: impl Fn(&Owed) -> bool) {
        let off: Vec<(i64, Owed)> = match self.pending.lock() {
            Ok(mut owed) => owed.extract_if(|_, owed| like(owed)).collect(),
            Err(_) => return,
        };
        for (id, owed) in off {
            owed.settle(Ended::Stopped);
            self.call_back(id);
        }
    }

    /// The answer to a question it does not take. One that renames, but cannot
    /// be asked what the name is, leaves that to the editor.
    fn unasked(&self, kind: Ask, detail: &Detail) -> LspReply {
        match kind == Ask::Naming && says(&self.caps, "/renameProvider") {
            true => LspReply::Empty,
            false => LspReply::Failed(refusal(&self.command, &self.caps, kind, detail)),
        }
    }

    /// Ask it to go, the way the protocol does it: `exit` follows its answer
    /// (`Listener::hear`).
    fn dismiss(&self) {
        self.writer.send(json!({ "jsonrpc": "2.0", "id": SHUTDOWN, "method": "shutdown" }));
    }
}

pub(super) fn refusal(command: &str, caps: &Value, kind: Ask, detail: &Detail) -> String {
    match (kind, detail) {
        (Ask::Format, Detail::Layout { width, spaces, final_newline, run: Some(_) })
            if provides(caps, kind, &Detail::Layout { width: *width, spaces: *spaces, final_newline: *final_newline, run: None }) =>
        {
            format!("{command} lays out whole files, not a selection")
        }
        // Asked where there was no definition, which it was not refused.
        (Ask::Link, _) => format!("{command} does not answer links"),
        _ => format!("{command} does not answer {}", kind.label()),
    }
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

/// Whether a server wants to hear that a file was saved, by the same two
/// spellings. Saying which text it takes and nothing of this is a no.
pub(super) fn hears_of_saves(caps: &Value) -> bool {
    !matches!(caps.get("textDocumentSync"), Some(Value::Object(_))) || says(caps, "/textDocumentSync/save")
}

/// The `params` of one question.
///
/// Every one of them names the file; most add the position, and the ones that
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
    complaints: Option<&Complaints>,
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
        (Ask::Symbols | Ask::Link | Ask::Lenses | Ask::Blocks | Ask::Colors, _) | (Ask::Tokens, Detail::Within(_)) => json!({ "textDocument": uri }),
        (Ask::Tokens, Detail::Changed { since, .. }) => json!({ "textDocument": uri, "previousResultId": since.id }),
        // About a word rather than a file at all: the only question here that
        // names neither.
        (Ask::Named, Detail::Name(query)) => json!({ "query": query }),
        (Ask::Named, Detail::Builtins) => sweep::names_of(path),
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
        // The run, and what the server already said about it. `only` is for
        // the questions about one kind: a list of what can be done here is of
        // every kind, and narrowing it to quick fixes would hide the refactor
        // that is the reason somebody selected three lines.
        (Ask::Actions | Ask::OrganizeImports | Ask::AddImports | Ask::FixAll, Detail::Run(run)) => {
            // Only the complaints that overlap what was asked about. A file
            // with two hundred squiggles would otherwise send all of them to
            // ask about one line.
            let touching: Vec<Value> = complaints
                .into_iter()
                .flat_map(|said| said.published.iter().chain(&said.pulled))
                .filter(|item| item.get("range").is_some_and(|r| overlaps(r, run)))
                .cloned()
                .collect();
            let mut context = json!({ "diagnostics": touching });
            if let Some(only) = kind.only() {
                context["only"] = json!([only]);
            }
            json!({ "textDocument": uri, "range": span(run), "context": context })
        }
        (Ask::Format, Detail::Layout { width, spaces, final_newline, run }) => {
            let options = json!({
                "tabSize": width,
                "insertSpaces": spaces,
                // Said out loud so the ones that ask do not have to guess:
                // neither trailing spaces nor blank lines at the end are
                // anybody's intent.
                "trimTrailingWhitespace": true,
                "insertFinalNewline": final_newline,
                "trimFinalNewlines": true,
            });
            match run {
                Some(run) => json!({ "textDocument": uri, "range": span(run), "options": options }),
                None => json!({ "textDocument": uri, "options": options }),
            }
        }
        (Ask::BeforeSave, _) => json!({ "textDocument": uri, "reason": SAVED_BY_HAND }),
        (Ask::Typed, Detail::Typed { text, width, spaces }) => json!({
            "textDocument": uri,
            "position": at,
            "ch": text,
            "options": { "tabSize": width, "insertSpaces": spaces },
        }),
        (Ask::Spell, Detail::Color { rgba, span: over }) => {
            let [red, green, blue, alpha] = rgba.map(|channel| f64::from(channel) / 255.0);
            json!({
                "textDocument": uri,
                "color": { "red": red, "green": green, "blue": blue, "alpha": alpha },
                "range": span(over),
            })
        }
        (Ask::Widen, Detail::Places(places)) => {
            let places: Vec<Value> = places.iter().map(|(line, character)| json!({ "line": line, "character": character })).collect();
            json!({ "textDocument": uri, "positions": places })
        }
        (Ask::Hints | Ask::Tokens, Detail::Run(run)) => json!({ "textDocument": uri, "range": span(run) }),
        _ => json!({ "textDocument": uri, "position": at }),
    }
}

/// Whether a protocol range overlaps a span of ours. Line and column, in the
/// coordinates both are already written in.
pub(super) fn overlaps(range: &Value, span: &Span) -> bool {
    let Some(range) = parse_span(range) else { return false };
    let asked = ((span.line, span.character), (span.end_line, span.end_character));
    // Touching at a point counts: the caret sitting at the first character of
    // a squiggle is the caret on the squiggle.
    (range.line, range.character) <= asked.1 && asked.0 <= (range.end_line, range.end_character)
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
pub(super) fn provides(caps: &Value, kind: Ask, detail: &Detail) -> bool {
    let says = |at: &str| says(caps, at);
    let field = match kind {
        Ask::Hover => "hoverProvider",
        Ask::Definition => "definitionProvider",
        Ask::TypeDefinition => "typeDefinitionProvider",
        Ask::Implementation => "implementationProvider",
        Ask::Declaration => "declarationProvider",
        Ask::References => "referencesProvider",
        Ask::Symbols => "documentSymbolProvider",
        Ask::Named if *detail == Detail::Builtins => return sweep::relays_to_tsserver(caps),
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
        Ask::Actions | Ask::OrganizeImports | Ask::AddImports | Ask::FixAll => "codeActionProvider",
        Ask::Format => match detail {
            // Many lay out a file and leave out that they do no less.
            Detail::Layout { run: Some(_), .. } => return says("/documentRangeFormattingProvider"),
            _ => "documentFormattingProvider",
        },
        Ask::Execute => "executeCommandProvider",
        // Asked for by nobody, so only of a server that says it has them.
        Ask::Resolve | Ask::Describe => return caps.pointer("/completionProvider/resolveProvider") == Some(&Value::Bool(true)),
        Ask::Hints => return says("/inlayHintProvider"),
        Ask::Tokens => {
            return says(match detail {
                Detail::Within(_) => "/semanticTokensProvider/full",
                Detail::Changed { .. } => "/semanticTokensProvider/full/delta",
                _ => "/semanticTokensProvider/range",
            })
        }
        // Too few answer these for silence to be worth a question.
        Ask::Callers | Ask::Callees => return says("/callHierarchyProvider"),
        Ask::Supertypes | Ask::Subtypes => return says("/typeHierarchyProvider"),
        Ask::Link => return says("/documentLinkProvider"),
        Ask::Lenses => return says("/codeLensProvider"),
        Ask::Unfold => return says("/codeActionProvider/resolveProvider"),
        Ask::Moving => return says("/workspace/fileOperations/willRename"),
        Ask::Deleting => return says("/workspace/fileOperations/willDelete"),
        Ask::Typed => return says("/documentOnTypeFormattingProvider"),
        Ask::BeforeSave => return says("/textDocumentSync/willSaveWaitUntil"),
        Ask::Widen => return says("/selectionRangeProvider"),
        Ask::Blocks => return says("/foldingRangeProvider"),
        Ask::Colors | Ask::Spell => return says("/colorProvider"),
        Ask::Fill => return says("/codeLensProvider/resolveProvider"),
        Ask::Pull => return caps.get("diagnosticProvider").is_some_and(Value::is_object),
        // `sweep::way` has settled it.
        Ask::Check => return true,
    };
    !matches!(caps.get(field), Some(Value::Bool(false)))
}

/// How many files a server may be holding open on our account.
pub(super) const BORROWED: usize = 8;

/// And how big one of them may be. A declaration file is a few hundred
/// kilobytes; anything past this is not a file a question was meant to be
/// answered from, and reading it would cost more than the answer is worth.
pub(super) const MAX_BORROW: u64 = 8 * 1024 * 1024;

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
///
/// Read on a thread of its own, the questions about it held meanwhile: a disk
/// that does not answer must not hold every server with it.
pub(super) fn borrow(server: &mut Server, key: &Key, path: &Path, read: u64, supervisor: &Sender<LspMessage>) {
    server.reading.insert(path.to_path_buf(), read);
    let (key, pid, tx) = (key.clone(), server.pid(), supervisor.clone());
    let at = path.to_path_buf();
    let told = move |path, text| LspMessage::Internal(key, pid, Said::Read { path, read, text });
    let unread = told.clone()(at.clone(), None);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let task = work(&server.command, &format!("reading {name}"), &server.key).start(&server.actions);
    let reader = std::thread::Builder::new().name("lsp-lend".into()).spawn(move || {
        let _task = task;
        // A plain file, and its size first: what a name leads to may be a disk
        // image or a pipe.
        let fits = std::fs::metadata(&at).is_ok_and(|file| file.is_file() && file.len() <= MAX_BORROW);
        let text = fits.then(|| std::fs::read_to_string(&at).ok()).flatten().map(|text| Rope::from_str(&text));
        let _ = tx.send(told(at, text));
    });
    if reader.is_err() {
        let _ = supervisor.send(unread);
    }
}

fn lend(server: &mut Server, path: &Path, text: &Rope) {
    announce(server, path, open_id(Language::from_path(path)), 0, text);
    server.open.insert(path.to_path_buf(), 0);
    server.borrowed.push_back(path.to_path_buf());
    while server.borrowed.len() > BORROWED {
        let Some(old) = server.borrowed.pop_front() else { break };
        close(server, &old);
    }
}

/// Give one back, because what it says is no longer what the server was told:
/// changed on disk, or opened here and being edited.
pub(super) fn give_back(server: &mut Server, path: &Path) {
    let Some(at) = server.borrowed.iter().position(|held| held == path) else {
        return;
    };
    server.borrowed.remove(at);
    close(server, path);
}

#[derive(Serialize)]
struct Notice<'a, P> {
    jsonrpc: &'a str,
    method: &'a str,
    params: P,
}

#[derive(Serialize)]
struct Question<'a, P> {
    jsonrpc: &'a str,
    id: i64,
    method: &'a str,
    params: P,
}

/// A message as text. Everything sent is plain data, so failing is a mistake
/// here, and one worth saying rather than sending half of.
fn written(message: &impl Serialize) -> Option<String> {
    serde_json::to_string(message).inspect_err(|why| complain!("language server message: {why}")).ok()
}

pub(super) fn notify(server: &mut Server, method: &str, params: impl Serialize) {
    let Some(body) = written(&Notice { jsonrpc: "2.0", method, params }) else { return };
    match server.initialized {
        true => server.writer.send_text(body),
        false => server.queued.push(body),
    }
}

/// Whether a server died more often than `MAX_CRASHES` inside the window,
/// and is not to be started again before that has passed, but by name.
pub(super) fn given_up(crashes: &HashMap<Key, Crashes>, key: &Key) -> bool {
    crashes.get(key).is_some_and(|crashes| crashes.strikes > MAX_CRASHES && crashes.last.elapsed() < CRASH_WINDOW)
}

/// End a server taken out of the map, and settle what it leaves open: every
/// question it still owes an answer to fails — nothing else would answer them,
/// and a save may be waiting behind one — and the questions it asked the user
/// go too. Whether it had files open, which then need a server again.
///
/// Told to go first when `polite`, which is a server with nothing wrong with
/// it: gone or killed within [`LEAVING`]. Reaped on a thread of its own: a
/// process never waited for stays in the process table until the editor exits,
/// one per restart, and a wait must not hold up the supervisor.
pub(super) fn retire(mut server: Server, actions: &Sender<Action>, why: &str, polite: bool) -> bool {
    if polite {
        server.dismiss();
    }
    let owed = server.pending.lock().map(|mut owed| std::mem::take(&mut *owed)).unwrap_or_default();
    let how = || match polite {
        true => Ended::Stopped,
        false => Ended::Failed(why.to_string()),
    };
    if let Some(task) = server.on_its_way.take() {
        task.finish(how());
    }
    for owed in owed.into_values() {
        if !owed.kind.is_own() {
            reply(actions, owed.request, LspReply::Failed(why.to_string()));
        }
        owed.settle(how());
    }
    let _ = actions.send(Action::LspProcessEnded(server.pid()));
    let had_files = !server.open.is_empty();
    reap(server.child, polite, server.awaited);
    had_files
}

/// Wait for a process that has been told to go, or kill it.
fn reap(mut child: Running, polite: bool, awaited: Option<Sender<()>>) {
    if !polite {
        child.kill_all();
    }
    // A thread that cannot start costs one zombie, and nothing else is lost.
    let _ = std::thread::Builder::new()
        .name("lsp-reaper".into())
        .spawn(move || {
            let until = Instant::now() + LEAVING;
            while Instant::now() < until && matches!(child.try_wait(), Ok(None)) {
                std::thread::sleep(Duration::from_millis(10));
            }
            child.kill_all();
            let _ = child.wait();
            drop(awaited);
        });
}

const STOPPED: &str = "the language server was stopped";

/// End a server, or call one off that is on its way, and drop the edits it was
/// not told of. Whether files were open on it, or were to be.
fn stop(
    servers: &mut HashMap<Key, Server>,
    starting: &mut HashMap<Key, Starting>,
    pending: &mut HashMap<Key, HashMap<PathBuf, Batch>>,
    key: &Key,
    actions: &Sender<Action>,
) -> bool {
    let waiting = starting.remove(key).is_some_and(|waits| {
        let files = waits.held.iter().any(|(_, message)| matches!(message, LspMessage::DidOpen { .. }));
        abandon(waits.held, actions, Some(STOPPED));
        if let Some(task) = waits.task {
            task.finish(Ended::Stopped);
        }
        files
    });
    end(servers, pending, key, actions, STOPPED, true) || waiting
}

/// Retire a server, and drop the edits that were on their way to it.
fn end(servers: &mut HashMap<Key, Server>, pending: &mut HashMap<Key, HashMap<PathBuf, Batch>>, key: &Key, actions: &Sender<Action>, why: &str, polite: bool) -> bool {
    pending.remove(key);
    servers.remove(key).is_some_and(|server| retire(server, actions, why, polite))
}

/// Settle what was held for a server that is not coming: every question is
/// answered, and no file is taken for announced.
fn abandon(held: Vec<(Instant, LspMessage)>, actions: &Sender<Action>, why: Option<&str>) {
    // One closed since is no longer this server's to speak of.
    let mut open: HashSet<PathBuf> = HashSet::new();
    for (_, message) in &held {
        match message {
            LspMessage::DidOpen { path, .. } => drop(open.insert(path.clone())),
            LspMessage::DidClose { path, .. } => drop(open.remove(path)),
            _ => {}
        }
    }
    for (_, message) in held {
        let _ = actions.send(match message {
            LspMessage::Query { request, to, .. } => {
                let why = why.map_or_else(|| format!("{} is not there", to.0), str::to_string);
                Action::LspReply { request, reply: LspReply::Failed(why) }
            }
            LspMessage::DidOpen { to, path, .. } if open.remove(&path) => Action::LspNotOpened { by: to, path },
            _ => continue,
        });
    }
}

/// Start a server again, for its files to be announced to.
fn renew(servers: &mut HashMap<Key, Server>, pending: &mut HashMap<Key, HashMap<PathBuf, Batch>>, key: &Key, actions: &Sender<Action>) {
    end(servers, pending, key, actions, "the language server was started again", true);
    lose(actions, key, true);
}

/// Have a server take in what may have changed on disk where nobody watched,
/// where it is one that does not look for itself. And see whether it is still
/// the one its project wants.
fn catch_up(servers: &mut HashMap<Key, Server>, key: &Key, registry: &Registry, self_tx: &Sender<LspMessage>) {
    let Some(server) = servers.get_mut(key) else { return };
    look(server, key, registry, self_tx);
    // It reads nothing again until told, and takes a folder said to be new for
    // everything under it.
    if let Some(root) = key.1.as_deref().filter(|_| server.basis.program.is_some()) {
        let news = json!({ "changes": [{ "uri": file_uri(root), "type": 1 }] });
        notify(server, "workspace/didChangeWatchedFiles", news);
    }
}

/// See what would be started for a project now, where that depends on what is
/// installed in it. Off this thread: it asks the disk.
fn look(server: &mut Server, key: &Key, registry: &Registry, self_tx: &Sender<LspMessage>) {
    let specs = registry.specs(&key.0);
    if !is_of_its_project(specs) {
        return;
    }
    if let Some(again) = &mut server.looking {
        *again = true;
        return;
    }
    let (specs, key, pid, tx, known) = (specs.to_vec(), key.clone(), server.pid(), self_tx.clone(), server.basis.clone());
    let task = work(&server.command, "looking at what the project has installed", &server.key).start(&server.actions);
    let looked = std::thread::Builder::new().name("lsp-look".into()).spawn(move || {
        let _task = task;
        let now = || basis(&specs, key.1.as_deref(), crate::user::servers_dir().as_deref());
        let mut found = now();
        // Until it holds still: an install half done is no answer, nor is one
        // that never ends.
        if found != known {
            let settled = (0..LOOKS).any(|_| {
                std::thread::sleep(INSTALLED);
                let next = now();
                let same = next == found;
                found = next;
                same
            });
            if !settled {
                found = known;
            }
        }
        let _ = tx.send(LspMessage::Internal(key, pid, Said::Looked(found)));
    });
    server.looking = looked.is_ok().then_some(false);
}

/// `lsp.json` has settled: start again the servers it now starts another way.
/// The ones given up on are tried again where something was changed about them.
fn resettle(
    servers: &mut HashMap<Key, Server>,
    pending: &mut HashMap<Key, HashMap<PathBuf, Batch>>,
    crashes: &HashMap<Key, Crashes>,
    registry: &Registry,
    tuning: &Tuning,
    self_tx: &Sender<LspMessage>,
    actions: &Sender<Action>,
) {
    let starts = |with: &Tuning, name: &str| with.starts(name, tuning);
    let changed: Vec<Key> = servers.iter().filter(|(_, server)| !starts(&server.with, &server.command)).map(|(key, _)| key.clone()).collect();
    for key in changed {
        renew(servers, pending, &key, actions);
    }
    let tried = crashes
        .iter()
        .filter(|(key, _)| !servers.contains_key(*key))
        .filter(|(key, crashes)| registry.specs(&key.0).iter().any(|spec| !starts(&crashes.with, &spec.name)));
    for (key, _) in tried {
        let _ = self_tx.send(LspMessage::Server { op: ServerOp::Restart, to: key.clone() });
    }
}

/// Whether a server rooted here hears about a change at `path`: only inside
/// its own project. One rooted nowhere serves loose files and hears of all.
pub(super) fn watches(root: Option<&Path>, path: &Path) -> bool {
    root.is_none_or(|root| path.starts_with(root))
}

/// Whether a folder on show holds both a project and a path outside it.
pub(super) fn beside(root: &Path, path: &Path, on_show: &[PathBuf]) -> bool {
    on_show.iter().any(|folder| root.starts_with(folder) && path.starts_with(folder))
}

/// Where a server is *run*, which is not the same question as what it is
/// rooted at.
///
/// The root says where to look for a manifest, and it may be a guess: a file
/// under no folder on the sidebar is rooted at its own directory, so that a
/// server has somewhere to look at all. The working directory is where
/// everything the server shells out to runs — a build script, a formatter, a
/// linter reading a relative config — and a guess is not good enough for that.
/// So a root on a sidebar, or of a project there, is used, and anything else
/// runs in a folder of ours under the system's temp directory.
///
/// This is the whole reason `Window::workspace` went: a file opened from home
/// used to root a server at home, and everything that server ran, ran there.
pub(super) fn working_dir(root: Option<&Path>, on_show: &[PathBuf]) -> Option<PathBuf> {
    match root.filter(|root| on_sidebar(root, on_show)) {
        Some(root) => Some(root.to_path_buf()),
        None => crate::user::subprocess_dir(),
    }
}

impl LspMessage {
    /// Which server a message waits for, where it is for the one of a file.
    /// What an earlier process listed is nothing one on its way can act on.
    fn addressed(&self) -> Option<&Key> {
        match self {
            LspMessage::DidOpen { to, .. }
            | LspMessage::DidChange { to, .. }
            | LspMessage::WillSave { to, .. }
            | LspMessage::DidSave { to, .. }
            | LspMessage::DidClose { to, .. }
            | LspMessage::Query { to, .. } => Some(to),
            _ => None,
        }
    }
}

/// Start a server on a thread of its own, which says what came of it.
fn begin(key: Key, attempt: u64, specs: Vec<ServerSpec>, on_show: Vec<PathBuf>, tuning: Tuning, supervisor: &Sender<LspMessage>) {
    let (tx, unstarted) = (supervisor.clone(), key.clone());
    let starter = std::thread::Builder::new().name("lsp-start".into()).spawn(move || {
        let outcome = launch(&specs, key.1.as_deref(), &on_show, tuning).map(Box::new);
        // Nobody left to have it: the editor is going.
        if let Err(crossbeam_channel::SendError(LspMessage::Launched { outcome: Ok(mut started), .. })) =
            tx.send(LspMessage::Launched { key, attempt, outcome })
        {
            started.child.kill_all();
        }
    });
    if let Err(why) = starter {
        let _ = supervisor.send(LspMessage::Launched { key: unstarted, attempt, outcome: Err(LspStatus::Failed(why.to_string())) });
    }
}

/// Which of these to offer to install: the first whose installer is `there`,
/// or the first that can be at all, whose failure then says what it needs.
fn offer(specs: &[ServerSpec], there: impl Fn(&str) -> bool) -> Option<String> {
    let mut can = specs.iter().filter_map(|spec| Some((spec, spec.installer?)));
    let first = can.clone().next();
    can.find(|(_, installer)| there(installer)).or(first).map(|(spec, _)| spec.name.clone())
}

/// The folder a server keeps what it knows of a project in: beside the servers,
/// and another for every project, whatever its folder is called.
fn workspace_of(servers: Option<&Path>, server: &str, root: Option<&Path>) -> PathBuf {
    let mut hasher = rustc_hash::FxHasher::default();
    root.hash(&mut hasher);
    let name = root.and_then(Path::file_name).unwrap_or_default().to_string_lossy();
    let base = servers.map_or_else(std::env::temp_dir, Path::to_path_buf);
    base.join("workspaces").join(server).join(format!("{name}-{:016x}", hasher.finish()))
}

/// Find a project's server and run it. Asks the disk throughout, and running
/// one waits for its folder: never on the supervisor's thread.
fn launch(specs: &[ServerSpec], root: Option<&Path>, on_show: &[PathBuf], tuning: Tuning) -> Result<Started, LspStatus> {
    let servers_dir = crate::user::servers_dir();
    let basis = basis(specs, root, servers_dir.as_deref());
    let launches = launches(specs, root, servers_dir.as_deref());
    let not_installed = || LspStatus::NotInstalled {
        tried: specs.iter().map(|spec| spec.name.as_str()).collect::<Vec<_>>().join(", "),
        offer: offer(specs, |program| crate::workers::program::on_path(&crate::workers::program::installer(program)).is_some()),
    };

    // Down the list until one of them is installed. Only "not found" moves on:
    // a server that exists and failed for its own reasons is the answer, and
    // silently falling through to a different one would hide that.
    for Launch { spec, program } in &launches {
        // A test talks to the stand-in it named, never to a server that
        // happens to be on the machine and would index a project for it.
        if cfg!(test) && spec.found == Found::Named {
            continue;
        }
        // What `lsp.json` says about this one, if anything: the arguments it
        // is to be started with instead of ours, and the environment it wants
        // on top of the environment it needs. Both are read here rather than
        // in `specs_for`, which answers about the registry and knows nothing
        // about the user's file.
        let said = tuning.of(&spec.name);
        let args: Vec<String> = match said.map(|s| &s.args) {
            Some(args) if !args.is_empty() => args.clone(),
            _ => spec.args.clone(),
        };
        // One that is in another program is there while that runs, and is
        // looked for again the next time one of its files is shown.
        if let (Found::Listening, Some(address)) = (spec.found, args.last())
            && let Err(why) = std::net::TcpStream::connect(address)
        {
            return Err(LspStatus::Failed(format!("nothing answers at {address}, so {} is not running: {why}", spec.name)));
        }
        let workspace = workspace_of(servers_dir.as_deref(), &spec.name, root);
        let args = args.iter().map(|arg| arg.replace("{workspace}", &workspace.to_string_lossy()));
        // Where it was found, or what we installed for ourselves, else what
        // `PATH` has.
        let program = program.clone().unwrap_or_else(|| resolve(&spec.command).into());
        // Where what was installed with ours is, which one from elsewhere would
        // look for its own in and not find.
        let ours = servers_dir.as_ref().is_some_and(|dir| program.starts_with(dir));
        let mut command = quiet(&program);
        command
            .args(args)
            .envs(spec.env.iter().filter(|_| ours).map(|(k, v)| (k.as_str(), v.as_str())))
            .envs(home_of(spec.installer).filter(|_| ours))
            .envs(basis.python.iter().map(|environment| ("VIRTUAL_ENV", environment)))
            .envs(said.into_iter().flat_map(|s| s.env.iter()).map(|(k, v)| (k.as_str(), v.as_str())))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Our own bin directories come before the child's PATH, so a server
        // that shells out to a sibling finds the one installed beside it. Then
        // what `lsp.json` says it is, else the editor's own.
        let theirs = said.and_then(|said| said.env.get("PATH")).map(std::ffi::OsString::from);
        let path = theirs.unwrap_or_else(crate::workers::program::search_path);
        let environment = basis.python.as_deref();
        if let Ok(joined) = std::env::join_paths(python::path_with(environment, crate::user::server_bin_dirs(), &path)) {
            command.env("PATH", joined);
        }
        if let Some(dir) = working_dir(root, on_show) {
            command.current_dir(dir);
        }
        match Running::start_owned(&mut command) {
            Ok(child) => {
                let command = spec.name.clone();
                let options = said.map(|said| said.initialization_options.clone()).unwrap_or_default();
                let options = typescript::placed(options, &command, root, servers_dir.as_deref(), basis.vue.as_deref());
                return Ok(Started { child, command, basis, tuning, options });
            }
            // Name every server that was tried, not just the first: "install
            // this one" is bad advice when any of three would have done.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // It is what the system says of a script too, when what the
                // script is written for is missing. Another install mends nothing.
                let there = match program.parent().is_some_and(|dir| !dir.as_os_str().is_empty()) {
                    true => program.is_file().then_some(program),
                    false => crate::workers::program::on_path(&spec.command),
                };
                if let Found::Run { by, .. } = spec.found {
                    return Err(LspStatus::Failed(format!("{} needs {by}, which was not found", spec.name)));
                }
                if let Some(there) = there {
                    return Err(LspStatus::Failed(format!("{} is there, but what runs it was not found", there.display())));
                }
            }
            Err(e) => return Err(LspStatus::Failed(e.to_string())),
        }
    }
    Err(not_installed())
}

/// The first thing a server is told. `options` is what this one wants said at
/// startup, different for each: it is what `lsp.json` says under its name.
pub fn initialize(root: Option<&Path>, options: Value) -> Value {
    let mut message = json!({
        "jsonrpc": "2.0",
        "id": INITIALIZE,
        "method": "initialize",
        "params": {
            "processId": std::process::id(),
            "clientInfo": { "name": "murci", "version": env!("CARGO_PKG_VERSION") },
            "rootUri": root.map(file_uri),
            "workspaceFolders": root.map(workspace_folders),
            "capabilities": client_capabilities(),
        }
    });
    // Left out and not null where there is nothing to say: some read into it.
    if !options.is_null() {
        message["params"]["initializationOptions"] = options;
    }
    message
}

/// What this client understands, as every server is told it.
fn client_capabilities() -> Value {
    // Every kind there is: unsaid, a server keeps to the first it ever had.
    let symbol_kinds: Vec<u32> = (1..=26).collect();
    let completion_kinds: Vec<u32> = (1..=25).collect();
    let text_document = json!({
                    // Not dynamic: which files a server is told of is settled
                    // by the time it could say otherwise.
                    "synchronization": {
                        "didSave": true, "willSave": true, "willSaveWaitUntil": true, "dynamicRegistration": false,
                    },
                    "publishDiagnostics": {
                        "relatedInformation": true,
                        "versionSupport": true,
                        "codeDescriptionSupport": true,
                        "dataSupport": true,
                        "tagSupport": { "valueSet": [1, 2] },
                    },
                    // Some servers publish nothing to a client that can ask.
                    "diagnostic": { "dynamicRegistration": true, "relatedDocumentSupport": false },
                    "inlayHint": { "dynamicRegistration": true },
                    "semanticTokens": {
                        "dynamicRegistration": true,
                        // The whole file is asked for only where a range is
                        // not answered.
                        "requests": { "range": true, "full": { "delta": true } },
                        "tokenTypes": [
                            "namespace", "type", "class", "enum", "interface", "struct", "typeParameter",
                            "parameter", "variable", "property", "enumMember", "function", "method", "macro",
                        ],
                        "tokenModifiers": ["readonly"],
                        "formats": ["relative"],
                        "overlappingTokenSupport": false,
                        "multilineTokenSupport": false,
                        "augmentsSyntaxTokens": true,
                    },
                    // Markdown, because the popup parses it: a signature in a
                    // fenced block is what gets syntax highlighting.
                    "hover": { "dynamicRegistration": true, "contentFormat": ["markdown", "plaintext"] },
                    // `linkSupport` off: a plain `Location` is all the popup
                    // needs, and it is the one shape every server can produce.
                    "definition": { "dynamicRegistration": true, "linkSupport": false },
                    "typeDefinition": { "dynamicRegistration": true, "linkSupport": false },
                    "implementation": { "dynamicRegistration": true, "linkSupport": false },
                    "declaration": { "dynamicRegistration": true, "linkSupport": false },
                    "references": { "dynamicRegistration": true },
                    // What could be typed here. `snippetSupport` is on because
                    // several servers offer a bare name without it and the
                    // call with its arguments with it, and the arguments are
                    // most of the answer — `state::completion` flattens the
                    // tab stops it cannot honour and selects the first of
                    // them, which is what makes the placeholder something to
                    // type over.
                    "completion": {
                        "dynamicRegistration": true,
                        "completionItemKind": { "valueSet": completion_kinds },
                        // No `contextSupport`, so no `context` is sent with
                        // the request. It would say which character set the
                        // list off, and every server treats a request without
                        // one as the user having asked for it outright — which
                        // is the answer that is never wrong. What the trigger
                        // characters are actually *for* here is deciding
                        // whether to ask at all, and that is this side's
                        // question: see `Abilities`.
                        "contextSupport": false,
                        "completionList": { "itemDefaults": ["commitCharacters"] },
                        "completionItem": {
                            "snippetSupport": true,
                            "deprecatedSupport": true,
                            "preselectSupport": true,
                            // The two ranges of an `InsertReplaceEdit`, of
                            // which this client takes the insert half: see
                            // `parse_completions`.
                            "insertReplaceSupport": true,
                            "commitCharactersSupport": true,
                            "labelDetailsSupport": true,
                            "tagSupport": { "valueSet": [1] },
                            // What is worth a second question: the import of
                            // the row accepted, without which rust-analyzer
                            // offers nothing that needs one, and what is said
                            // about the row rested on. Both are left out of the
                            // list for it.
                            "documentationFormat": ["markdown", "plaintext"],
                            "resolveSupport": { "properties": ["additionalTextEdits", "documentation"] },
                        },
                    },
                    // The call you are typing inside. Markdown for the same
                    // reason the hover asks for it: what is said about an
                    // argument arrives fenced as often as not.
                    "signatureHelp": {
                        "dynamicRegistration": true,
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
                    "rename": { "dynamicRegistration": true, "prepareSupport": true, "prepareSupportDefaultBehavior": 1 },
                    // A tree, or what a name is inside of is lost.
                    "documentSymbol": {
                        "dynamicRegistration": true,
                        "hierarchicalDocumentSymbolSupport": true,
                        "symbolKind": { "valueSet": symbol_kinds },
                    },
                    "documentHighlight": { "dynamicRegistration": true },
                    // What can be done here. The literal support is what turns
                    // the answer from a list of opaque commands into a list of
                    // titles with kinds — which is what makes it a list worth
                    // reading. The edit may come later, for the one picked:
                    // some servers offer nothing they would have to work out
                    // for a client that cannot ask again.
                    "codeAction": {
                        "dynamicRegistration": true,
                        "isPreferredSupport": true,
                        "disabledSupport": true,
                        "dataSupport": true,
                        "resolveSupport": { "properties": ["edit", "command"] },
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
                    "formatting": { "dynamicRegistration": true },
                    "rangeFormatting": { "dynamicRegistration": true },
                    "callHierarchy": { "dynamicRegistration": true },
                    "typeHierarchy": { "dynamicRegistration": true },
                    "codeLens": { "dynamicRegistration": true },
                    "documentLink": { "dynamicRegistration": true, "tooltipSupport": false },
                    "onTypeFormatting": { "dynamicRegistration": true },
                    "selectionRange": { "dynamicRegistration": true },
                    // Bounded, because all of it is kept.
                    "foldingRange": { "dynamicRegistration": true, "lineFoldingOnly": true, "rangeLimit": 5000 },
                    "colorProvider": { "dynamicRegistration": true },
                });
    json!({
                "textDocument": text_document,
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
                        "resourceOperations": ["create", "rename"],
                        "snippetEditSupport": true,
                        // What to do when part of an edit cannot be applied.
                        // `abort` is the honest answer here: this client
                        // applies what it can to the buffers it holds and says
                        // what it did not do, and claiming transactional
                        // undo it does not have would be worse.
                        "failureHandling": "abort",
                    },
                    "executeCommand": { "dynamicRegistration": true },
                    "symbol": { "dynamicRegistration": true, "symbolKind": { "valueSet": symbol_kinds } },
                    "didChangeConfiguration": { "dynamicRegistration": false },
                    // We tell servers what the watcher already saw. Not
                    // dynamic: what is watched is what is on screen (the
                    // sidebar's open folders), which is not a thing a server
                    // gets to ask for — it would be asking for a recursive
                    // watch on the project, and there is not one to give.
                    "didChangeWatchedFiles": { "dynamicRegistration": false },
                    "fileOperations": { "dynamicRegistration": true, "willRename": true, "didRename": true, "didCreate": true, "willDelete": true, "didDelete": true },
                    "diagnostics": { "refreshSupport": true },
                    "inlayHint": { "refreshSupport": true },
                    "foldingRange": { "refreshSupport": true },
                    "semanticTokens": { "refreshSupport": true },
                },
                // Without it a server says nothing of being busy, and one
                // indexing a project looks exactly like one that is wedged.
                "window": { "workDoneProgress": true, "showDocument": { "support": true } },
                // Every position in every message here — a caret, a splice, a
                // squiggle — is counted in UTF-16 code units, because that is
                // what the protocol counted before it offered a choice. Saying
                // so is the whole point: a 3.17 server that would rather use
                // UTF-8 now knows not to, instead of assuming.
                "general": {
                    "positionEncodings": ["utf-16"],
                    "staleRequestSupport": {
                        "cancel": true,
                        "retryOnContentModified": DRAWN.map(|kind| kind.method(&Detail::None)),
                    },
                },
                // rust-analyzer lists only the lenses its client can open, and
                // says where the caret goes only to one that asked.
                "experimental": { "snippetTextEdit": true, "commands": { "commands": ["rust-analyzer.showReferences", NAME_IT] } },
            })
}

/// Whether a server is the one of TypeScript that has the files of Vue's in the
/// same project.
fn answers_vue(of: &Key, vue: &Key, registry: &Registry) -> bool {
    of.1 == vue.1 && registry.languages(&of.0).any(|language| language == Language::Vue) && registry.specs(&of.0).iter().any(|spec| typescript::takes_vue(&spec.name))
}

/// What a server is configured with, if anything.
fn settings_for<'a>(tuning: &'a Tuning, server: &Server) -> Option<Cow<'a, Value>> {
    typescript::settings(tuning.settings_of(&server.command), &server.command, server.basis.vue.as_deref())
}

/// Hand what TypeScript's server said to the one of Vue that asked.
fn answer_vue(servers: &mut HashMap<Key, Server>, root: &Root, id: &Value, answer: &Value) {
    for (_, server) in servers.iter_mut().filter(|(key, server)| key.1 == *root && server.command == typescript::VUE) {
        notify(server, "tsserver/response", json!([[id, answer]]));
    }
}

/// Take on a process that has started: listen to it, and introduce ourselves.
fn welcome(
    started: Started,
    key: &Key,
    logs: &mut HashMap<Key, (String, Logs)>,
    registry: &Registry,
    self_tx: &Sender<LspMessage>,
    actions: &Sender<Action>,
    tuning: &Tuning,
) -> Result<Server, LspStatus> {
    let Started { mut child, command: spec_command, basis, tuning: with, options } = started;
    let root = key.1.as_deref();
    // Said when it was asked for, by the name of the first to be tried.
    if registry.best(key) != spec_command {
        report(actions, key, LspStatus::Starting(spec_command.clone()));
    }
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        reap(child, false, None);
        return Err(LspStatus::Failed(format!("{spec_command} has no pipes")));
    };
    // Drain stderr so a chatty server can never fill its pipe and block, but
    // keep the tail: when a server dies on startup, that text is the only thing
    // that explains why, and it is the log a person asks to see.
    let written = Logs::default();
    logs.insert(key.clone(), (spec_command.clone(), written.clone()));
    if let Some(stderr) = child.stderr.take() {
        let tail = Arc::clone(&written.stderr);
        crate::workers::start("supervisor", move || {
            let mut sink = BufReader::new(stderr);
            let mut buf = [0u8; 4096];
            while let Ok(n) = sink.read(&mut buf) {
                if n == 0 {
                    break;
                }
                log_to(&tail, &buf[..n]);
            }
        });
    }

    let pid = child.id();
    // Before a word is said to it, so nothing it forks is left in our unit.
    // Failing that, it runs where it is. On the writer's thread, because it
    // waits on systemd.
    let what = spec_command.clone();
    let memory = with.memory_percent;
    let (settled, starved) = crossbeam_channel::bounded::<Starved>(1);
    let writer = spawn_writer(stdin, move || {
        #[cfg(target_os = "linux")]
        match crate::workers::scope::adopt(pid, &what, memory) {
            Ok(scope) => {
                let _ = settled.send(Box::new(move || scope.ran_out_of_memory()));
            }
            Err(why) => complain!("{what}: not in a scope of its own: {why}"),
        }
        #[cfg(target_os = "macos")]
        match crate::workers::ceiling::over(pid, memory) {
            Ok(ran_out) => {
                let _ = settled.send(Box::new(ran_out));
            }
            Err(why) => complain!("{what}: nothing limits its memory: {why}"),
        }
        #[cfg(windows)]
        drop((what, memory, settled));
    });
    let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
    let at_work = AtWork::default();
    let heard = Arc::new(AtomicBool::new(false));
    let ears = Ears {
        key: key.clone(),
        command: spec_command.clone(),
        pid,
        supervisor: self_tx.clone(),
        actions: actions.clone(),
        writer: writer.clone(),
        logs: written,
        pending: Arc::clone(&pending),
        at_work: at_work.clone(),
        heard: Arc::clone(&heard),
        starved,
    };
    let reader = std::thread::Builder::new().name(format!("lsp-reader-{spec_command}")).spawn(move || read_loop(stdout, ears));
    if let Err(why) = reader {
        reap(child, false, None);
        return Err(LspStatus::Failed(why.to_string()));
    }

    writer.send(initialize(root, options));

    Ok(Server {
            child,
            writer,
            command: spec_command,
            basis,
            with,
            looking: None,
            initialized: false,
            on_its_way: None,
            awaited: None,
            actions: actions.clone(),
            key: key.clone(),
            queued: Vec::new(),
            held: HashMap::new(),
            queued_queries: Vec::new(),
            used: Instant::now(),
            open: HashMap::new(),
            borrowed: std::collections::VecDeque::new(),
            reading: HashMap::new(),
            pending,
            at_work,
            fatal: HashSet::new(),
            caps: Value::Null,
            complaints: HashMap::new(),
            pulls: HashMap::new(),
            offered: None,
            lenses: None,
            painted: None,
            sweep: None,
            swept: false,
            completed: None,
            waiting: Vec::new(),
            starting: tuning.timeout.map(|timeout| Instant::now() + timeout * STARTING_PATIENCE),
            silent: 0,
            silent_at: None,
            heard,
            next_id: 100,
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// Some servers read into the options without looking whether there are any.
    #[test]
    fn a_server_with_nothing_to_be_told_is_told_nothing() {
        let said = |options| initialize(None, options)["params"].get("initializationOptions").cloned();
        assert_eq!(said(Value::Null), None);
        assert_eq!(said(json!({})), Some(json!({})));
    }

    fn told(command: &str, args: &[&str]) -> Vec<ServerSpec> {
        let args = args.iter().map(|arg| arg.to_string()).collect();
        vec![ServerSpec { name: command.rsplit('/').next().unwrap_or(command).into(), command: command.into(), args, env: Vec::new(), found: Found::Told, python: false, installer: None, first_with: &[] }]
    }

    /// The `PATH` somebody wrote for a server is the one it has.
    #[test]
    fn a_server_runs_with_the_path_it_was_given() {
        let env = [("PATH".to_string(), "/murci-somewhere:/usr/bin:/bin".to_string())].into();
        let servers = Arc::new([("sh".to_string(), crate::user::lsp::Server { env, ..Default::default() })].into());
        let tuning = Tuning { servers, ..Default::default() };
        let mut started = launch(&told("sh", &["-c", "echo $PATH"]), None, &[], tuning).expect("runs");
        let mut said = String::new();
        started.child.stdout.take().expect("piped").read_to_string(&mut said).expect("text");
        started.child.wait().expect("ends");
        let (_, after) = said.trim().split_once("/murci-somewhere:/usr/bin:/bin").expect("the one written");
        assert!(after.split(':').skip(1).all(|dir| dir.contains("venv")), "{said}");

        // One that is not ours is not sent to our gems for its own.
        let mut specs = told("sh", &["-c", "echo gems=$OUR_GEMS"]);
        specs[0].env = vec![("OUR_GEMS".into(), "ours".into())];
        let out = launch(&specs, None, &[], Tuning::default()).expect("runs").child.wait_with_output().expect("ends");
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "gems=");
    }

    #[test]
    fn projects_whose_folders_share_a_name_share_no_workspace() {
        let of = |root: &str| workspace_of(Some(Path::new("/servers")), "jdtls", Some(Path::new(root)));
        assert_ne!(of("/one/app"), of("/two/app"));
        assert_eq!(of("/one/app"), of("/one/app"));

        let out = launch(&told("sh", &["-c", "echo $0", "{workspace}"]), Some(Path::new("/one/app")), &[], Tuning::default());
        let out = out.expect("runs").child.wait_with_output().expect("ends");
        assert!(String::from_utf8_lossy(&out.stdout).contains("/workspaces/sh/app-"), "{out:?}");
    }

    /// A script whose interpreter is missing is installed all the same.
    #[test]
    fn a_server_that_is_there_is_not_said_to_be_missing() {
        use std::os::unix::fs::PermissionsExt;
        let script = crate::testing::temp_root().join("murci-no-interpreter");
        std::fs::write(&script, "#!/murci/no/such/node\n").expect("write");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("executable");
        // One in another program is there only while something answers.
        let port = std::net::TcpListener::bind("127.0.0.1:0").and_then(|closed| closed.local_addr()).expect("a port").to_string();
        let mut elsewhere = told("godot", &[super::RELAY, &port]);
        elsewhere[0].found = Found::Listening;
        assert!(matches!(launch(&elsewhere, None, &[], Tuning::default()), Err(LspStatus::Failed(why)) if why.contains(&port)));
        let outcome = |command: &str| launch(&told(command, &[]), None, &[], Tuning::default()).err();
        let why = outcome(&script.to_string_lossy());
        assert!(matches!(&why, Some(LspStatus::Failed(why)) if why.contains("is there")), "{why:?}");
        assert!(matches!(outcome("/murci/no/such/server"), Some(LspStatus::NotInstalled { offer: None, .. })));
    }

    /// What is offered is what this machine can install, and with nothing to
    /// install it with, the best there is.
    #[test]
    fn the_server_offered_is_one_this_machine_can_install() {
        let registry = Registry::default();
        let python = registry.specs(&registry.key(crate::syntax::Language::Python, None).expect("a server").0);
        let with = |tools: &[&str]| offer(python, |program| tools.contains(&program));
        assert_eq!(with(&["npm", "python3"]).as_deref(), Some("pyright-langserver"));
        assert_eq!(with(&["python3"]).as_deref(), Some("basedpyright-langserver"));
        assert_eq!(with(&[]).as_deref(), Some("pyright-langserver"));
        assert_eq!(offer(&told("anything", &[]), |_| true), None);
    }
}
