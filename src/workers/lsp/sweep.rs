//! Looking through a whole project for problems, because somebody asked.
//!
//! The one place here whose work grows with the project, so nothing starts it
//! but the command, one file is out at a time, and it can be called off.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use crossbeam_channel::Sender;
use serde_json::{json, Value};

use super::supervisor::{ask, borrow, give_back, notify, pull_params, Server};
use super::*;
use crate::state::action::Action;
use crate::state::document::{Channel, Diagnostic};
use crate::state::progress::{self, Reporter, Work};

/// How a server can be had to say what is wrong with files nobody has open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Way {
    /// It answers for all of them at once (`workspace/diagnostic`).
    Workspace,
    /// It has a compiler do it, and publishes what that says.
    Compiler,
    /// The compiler behind `typescript-language-server`, which has the whole
    /// project read already and is asked about each file by name.
    TypeScript,
    /// It answers about a file it was told of, so each is lent to it in turn.
    Files,
}

const TSSERVER: &str = "typescript.tsserverRequest";

/// Whether it passes questions on to the TypeScript compiler behind it.
pub(super) fn relays_to_tsserver(caps: &Value) -> bool {
    let commands = caps.pointer("/executeCommandProvider/commands").and_then(Value::as_array);
    commands.into_iter().flatten().any(|name| name == TSSERVER)
}

/// A question of the compiler's own, about a file.
fn to_tsserver(name: &str, path: &Path, more: Value) -> Value {
    let mut about = json!({ "file": path });
    if let (Some(about), Value::Object(more)) = (about.as_object_mut(), more) {
        about.extend(more);
    }
    json!({ "command": TSSERVER, "arguments": [name, about] })
}

/// Which files the project of one has.
pub(super) fn names_of(path: &Path) -> Value {
    to_tsserver("projectInfo", path, json!({ "needFileNameList": true }))
}

/// Of those, the ones that came with the compiler.
pub(super) fn builtins_of(result: &Value) -> Vec<PathBuf> {
    let names = result.pointer("/body/fileNames").and_then(Value::as_array);
    let own = |path: &PathBuf| path.parent().is_some_and(|dir| dir.ends_with("typescript/lib")) && is_builtin(path);
    names.into_iter().flatten().filter_map(Value::as_str).map(PathBuf::from).filter(own).collect()
}

fn is_builtin(path: &Path) -> bool {
    path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with("lib.") && name.ends_with(".d.ts"))
}

/// The same of the native compiler, which is asked nothing: they are beside it.
/// The base of the language first, which the others only add to.
pub(super) fn builtins_beside(program: &Path) -> std::io::Result<Vec<PathBuf>> {
    let dir = program.parent().unwrap_or(program);
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        files.push(entry?.path());
    }
    files.retain(|path| is_builtin(path));
    files.sort_by_key(|path| (!path.ends_with("lib.es5.d.ts"), path.clone()));
    Ok(files)
}

pub(super) fn way(command: &str, caps: &Value) -> Option<Way> {
    if caps.pointer("/diagnosticProvider/workspaceDiagnostics") == Some(&Value::Bool(true)) {
        Some(Way::Workspace)
    } else if name_of(command) == "rust-analyzer" {
        Some(Way::Compiler)
    } else if relays_to_tsserver(caps) {
        Some(Way::TypeScript)
    } else {
        caps.get("diagnosticProvider").filter(|provider| provider.is_object()).map(|_| Way::Files)
    }
}

/// What one of the questions is after.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Workspace,
    /// The files the project is made of.
    Names,
    /// What does not parse in one of them, then what does not add up.
    Syntax,
    Meaning,
    File,
}

impl Step {
    pub(super) fn method(self) -> &'static str {
        match self {
            Step::Workspace => "workspace/diagnostic",
            Step::Names | Step::Syntax | Step::Meaning => "workspace/executeCommand",
            Step::File => "textDocument/diagnostic",
        }
    }
}

/// What came back.
pub enum Found {
    Names(Vec<PathBuf>),
    Whole(Vec<(PathBuf, Vec<Diagnostic>)>),
    Syntax(Vec<Diagnostic>),
    File(Vec<Diagnostic>),
    /// Why there was no answer.
    Nothing(String),
}

pub(super) fn parse(step: Step, result: &Value) -> Found {
    let listed = |at: &str| result.pointer(at).and_then(Value::as_array).cloned();
    match step {
        Step::Workspace => {
            let reports = listed("/items").unwrap_or_default();
            let file = |report: &Value| {
                let path = uri_to_path(report.get("uri")?.as_str()?)?;
                Some((path, diagnostics_of(report.get("items")?.as_array()?)))
            };
            Found::Whole(reports.iter().filter_map(file).collect())
        }
        Step::Names => match listed("/body/fileNames") {
            Some(names) => Found::Names(names.iter().filter_map(Value::as_str).map(PathBuf::from).collect()),
            None => Found::Nothing("it did not say which files the project has".into()),
        },
        Step::Syntax | Step::Meaning => match listed("/body") {
            Some(items) => {
                let items = diagnostics_of(&items.iter().filter_map(of_tsserver).collect::<Vec<_>>());
                if step == Step::Syntax { Found::Syntax(items) } else { Found::File(items) }
            }
            None => Found::Nothing("it could not read a file".into()),
        },
        Step::File => match parse_pulled(result.clone()) {
            Pulled::Full { items, .. } => Found::File(items),
            _ => Found::Nothing("it did not answer about a file".into()),
        },
    }
}

/// A complaint of the compiler's own protocol, whose places count from one, as
/// the language server would have written it.
fn of_tsserver(item: &Value) -> Option<Value> {
    let place = |at: &str| {
        let number = |field: &str| item.get(at)?.get(field)?.as_u64()?.checked_sub(1);
        Some(json!({ "line": number("line")?, "character": number("offset")? }))
    };
    let severity = match item.get("category").and_then(Value::as_str) {
        Some("error") => 1,
        Some("warning") => 2,
        Some("suggestion") => 4,
        _ => 3,
    };
    let tag = |field: &str, tag: u8| (item.get(field) == Some(&Value::Bool(true))).then_some(tag);
    let tags: Vec<u8> = tag("reportsUnnecessary", 1).into_iter().chain(tag("reportsDeprecated", 2)).collect();
    Some(json!({
        "range": { "start": place("start")?, "end": place("end")? },
        "severity": severity,
        "code": item.get("code"),
        "source": "typescript",
        "message": item.get("text")?,
        "tags": tags,
    }))
}

/// One look through a project. Its end is told wherever it is dropped, a server
/// that dies included.
pub(super) struct Sweep {
    /// Which one, for an answer to an earlier one to be told apart.
    run: u64,
    key: Key,
    languages: Vec<Language>,
    way: Way,
    left: VecDeque<PathBuf>,
    /// Whether the file being asked about was lent for it.
    lent: bool,
    /// What is known of that file so far.
    held: Vec<Diagnostic>,
    missed: usize,
    ended: Ended,
    reporter: Option<Reporter>,
    /// How many files there are to look at, once that is known.
    files: Option<usize>,
    supervisor: Sender<LspMessage>,
    actions: Sender<Action>,
    /// Set when it is over, for the walk that lists its files.
    is_over: Arc<AtomicBool>,
}

impl Drop for Sweep {
    fn drop(&mut self) {
        self.is_over.store(true, Ordering::Relaxed);
        let ended = std::mem::replace(&mut self.ended, Ended::Stopped);
        if let Some(reporter) = self.reporter.take() {
            reporter.finish(match &ended {
                Ended::Whole { .. } => progress::Ended::Done,
                Ended::Stopped => progress::Ended::Stopped,
                Ended::Failed(why) => progress::Ended::Failed(why.clone()),
            });
        }
        let _ = self.actions.send(Action::ProjectChecked { by: self.key.clone(), checking: Checking::Over(ended) });
    }
}

/// What to look through, and from which file.
pub(super) struct Wanted {
    pub(super) run: u64,
    pub(super) path: PathBuf,
    /// What no search goes into either.
    pub(super) skip: Vec<String>,
    pub(super) languages: Vec<Language>,
}

pub(super) fn begin(server: &mut Server, key: &Key, wanted: Wanted, supervisor: &Sender<LspMessage>, actions: &Sender<Action>) {
    let Wanted { run, path, skip, languages } = wanted;
    stop(server);
    let say = |checking| {
        let _ = actions.send(Action::ProjectChecked { by: key.clone(), checking });
    };
    let (Some(way), Some(root)) = (way(&server.command, &server.caps), key.1.clone()) else { return };
    if way == Way::Compiler {
        notify(server, "rust-analyzer/runFlycheck", json!({ "textDocument": null }));
        return say(Checking::Handed);
    }
    say(Checking::Began);
    let mut work = Work::new(format!("Checking all of {}", root.file_name().unwrap_or_default().to_string_lossy()));
    if let Some(&language) = languages.first() {
        let (supervisor, root) = (supervisor.clone(), key.1.clone());
        work = work.stopped_by(move || {
            // Nobody left to tell: the editor is going.
            let _ = supervisor.send(LspMessage::Uncheck { language, root: root.clone() });
        });
    }
    let is_over = Arc::new(AtomicBool::new(false));
    server.sweep = Some(Sweep {
        run,
        key: key.clone(),
        languages: languages.clone(),
        way,
        left: VecDeque::new(),
        lent: false,
        held: Vec::new(),
        missed: 0,
        ended: Ended::Stopped,
        reporter: Some(work.start(actions)),
        files: None,
        supervisor: supervisor.clone(),
        actions: actions.clone(),
        is_over: is_over.clone(),
    });
    match way {
        Way::Workspace => put(server, run, Step::Workspace, &path),
        Way::TypeScript => put(server, run, Step::Names, &path),
        Way::Compiler | Way::Files => {
            let (key, pid, tx) = (key.clone(), server.pid(), supervisor.clone());
            let lister = std::thread::Builder::new().name("lsp-sweep".into()).spawn(move || {
                let ours = |path: &PathBuf| languages.contains(&Language::from_path(path));
                let names = crate::workers::fs::files_under(&root, &skip).take_while(|_| !is_over.load(Ordering::Relaxed)).filter(ours).collect();
                let _ = tx.send(LspMessage::Internal(key, pid, Said::Checked { run, about: root, found: Found::Names(names) }));
            });
            if let Err(error) = lister {
                end(server, Ended::Failed(error.to_string()));
            }
        }
    }
}

pub(super) fn stop(server: &mut Server) {
    if server.sweep.is_none() {
        return;
    }
    server.call_off(|owed| owed.kind == Ask::Check);
    end(server, Ended::Stopped);
}

fn end(server: &mut Server, how: Ended) {
    if let Some(mut sweep) = server.sweep.take() {
        sweep.ended = how;
    }
}

/// An answer, and the question after it.
pub(super) fn heard(server: &mut Server, run: u64, about: &Path, found: Found, numbers: &mut impl Iterator<Item = u64>) {
    server.used = Instant::now();
    let Some(sweep) = server.sweep.as_mut().filter(|sweep| sweep.run == run) else { return };
    let whole = sweep.files.is_none();
    match found {
        Found::Whole(files) => {
            for (path, items) in files {
                report(server, &path, items);
            }
            return end(server, Ended::Whole { missed: 0 });
        }
        Found::Names(names) => {
            let root = sweep.key.1.clone().unwrap_or_default();
            let installed = |path: &Path| path.components().any(|part| part.as_os_str() == "node_modules");
            let ours = |path: &PathBuf| {
                path.starts_with(&root) && !installed(path) && sweep.languages.contains(&Language::from_path(path))
            };
            sweep.left = names.into_iter().filter(ours).collect();
            sweep.files = Some(sweep.left.len());
            if let Some(reporter) = &mut sweep.reporter {
                reporter.resize(sweep.left.len() as u64);
            }
        }
        Found::Nothing(why) if whole => return end(server, Ended::Failed(why)),
        Found::Syntax(items) => {
            sweep.held = items;
            return put(server, run, Step::Meaning, about);
        }
        Found::File(items) => {
            let items = std::mem::take(&mut sweep.held).into_iter().chain(items).collect();
            report(server, about, items);
            done_with(server, about);
        }
        Found::Nothing(_) => {
            // What it said of the file before it gave up on it still stands.
            let held = std::mem::take(&mut sweep.held);
            sweep.missed += 1;
            report(server, about, held);
            done_with(server, about);
        }
    }
    next(server, run, numbers);
}

/// Told as what a server says of a file it has not open. Of one it has it says
/// so itself, and knows better.
fn report(server: &Server, path: &Path, items: Vec<Diagnostic>) {
    let Some(sweep) = server.sweep.as_ref().filter(|_| !items.is_empty() && !server.is_edited(path)) else { return };
    let (by, path) = (sweep.key.clone(), path.to_path_buf());
    let _ = sweep.actions.send(Action::Diagnostics { by, path, version: None, said: Channel::Pushed, items });
}

fn done_with(server: &mut Server, path: &Path) {
    let Some(sweep) = server.sweep.as_mut() else { return };
    if let Some(reporter) = &mut sweep.reporter {
        reporter.advance(1, || path.file_name().unwrap_or_default().to_string_lossy().into_owned());
    }
    if std::mem::take(&mut sweep.lent) {
        give_back(server, path);
    }
}

fn next(server: &mut Server, run: u64, numbers: &mut impl Iterator<Item = u64>) {
    loop {
        let Some(sweep) = server.sweep.as_mut() else { return };
        let Some(path) = sweep.left.pop_front() else {
            let missed = sweep.missed;
            return end(server, Ended::Whole { missed });
        };
        let (way, key, supervisor) = (sweep.way, sweep.key.clone(), sweep.supervisor.clone());
        if server.is_edited(&path) {
            done_with(server, &path);
            continue;
        }
        if way == Way::TypeScript {
            return put(server, run, Step::Syntax, &path);
        }
        if !server.open.contains_key(&path) && !server.reading.contains_key(&path) {
            server.swept = true;
            borrow(server, &key, &path, numbers.next().unwrap_or_default(), &supervisor);
            if let Some(sweep) = server.sweep.as_mut() {
                sweep.lent = true;
            }
        }
        return put(server, run, Step::File, &path);
    }
}

/// Without a deadline: the first file may wait for all of them to be read, and
/// whoever tires of it can call it off.
fn put(server: &mut Server, run: u64, step: Step, path: &Path) {
    let params = match step {
        Step::Workspace => json!({ "previousResultIds": [] }),
        Step::Names => names_of(path),
        Step::Syntax => to_tsserver("syntacticDiagnosticsSync", path, json!({})),
        Step::Meaning => to_tsserver("semanticDiagnosticsSync", path, json!({})),
        Step::File => pull_params(&server.caps, path),
    };
    if !ask(server, run, Ask::Check, path, Detail::Check(step), &params, None, None)
        && let Some(sweep) = &server.sweep
    {
        let found = Found::Nothing(format!("{} died of it before", server.command));
        let said = Said::Checked { run, about: path.to_path_buf(), found };
        let _ = sweep.supervisor.send(LspMessage::Internal(sweep.key.clone(), server.pid(), said));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_is_asked_the_way_it_answers() {
        let caps = |provider: Value| json!({ "diagnosticProvider": provider });
        assert_eq!(way("x", &caps(json!({ "workspaceDiagnostics": true }))), Some(Way::Workspace));
        assert_eq!(way("x", &caps(json!({ "workspaceDiagnostics": false }))), Some(Way::Files));
        assert_eq!(way("/usr/bin/rust-analyzer", &caps(json!({}))), Some(Way::Compiler));
        assert_eq!(way("x", &json!({ "executeCommandProvider": { "commands": [TSSERVER] } })), Some(Way::TypeScript));
        assert_eq!(way("x", &json!({})), None, "one that only speaks of what it was told of");
    }

    #[test]
    fn the_compilers_own_places_count_from_one() {
        let said = json!({ "body": [{ "start": { "line": 1, "offset": 14 }, "end": { "line": 1, "offset": 15 },
            "text": "no", "code": 2322, "category": "error" }] });
        let Found::File(items) = parse(Step::Meaning, &said) else { panic!("nothing") };
        assert_eq!((items[0].line, items[0].start_u16, items[0].end_u16, items[0].message.as_str()), (0, 13, 14, "no"));
        assert!(matches!(parse(Step::Meaning, &json!({ "success": false })), Found::Nothing(_)));
    }

    #[test]
    fn the_languages_own_files_are_told_from_the_projects() {
        let names = json!({ "body": { "fileNames": [
            "/s/node_modules/typescript/lib/lib.es5.d.ts", "/s/node_modules/typescript/lib/typescript.d.ts", "/p/lib/lib.mine.d.ts", "/p/a.js",
        ] } });
        assert_eq!(builtins_of(&names), [PathBuf::from("/s/node_modules/typescript/lib/lib.es5.d.ts")]);
        assert!(builtins_of(&Value::Null).is_empty());
    }

    #[test]
    fn the_native_compilers_own_files_are_beside_it() {
        let dir = crate::testing::temp_path("native-lib");
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["lib.es5.d.ts", "lib.dom.d.ts", "tsc", "notes.d.ts"] {
            std::fs::write(dir.join(name), "").unwrap();
        }
        assert_eq!(builtins_beside(&dir.join("tsc")).unwrap(), [dir.join("lib.es5.d.ts"), dir.join("lib.dom.d.ts")]);
        assert!(builtins_beside(&dir.join("gone").join("tsc")).is_err());
    }
}
