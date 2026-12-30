//! The prose checker: spelling, grammar and style, from a LanguageTool server.
//!
//! One thread, one request at a time, and never a request the user is still
//! typing into: a check is a round trip to a service, so it waits for the
//! typing to stop (`delay_ms`) and the newest text for a document replaces
//! whatever was waiting. Nothing here is ever proportional to the document —
//! what arrives is the window the colourer just coloured, and what goes out is
//! the *prose* inside it, with everything else held apart as markup so the
//! offsets that come back still mean something.
//!
//! The server is the one installed here ([`server`]), unless `language-tool.json`
//! names another: a container, a jar, a public instance. When there is none
//! the status line offers to install it, and one that cannot be reached is
//! said once: it costs the squiggles and nothing else.

pub mod install;
mod server;

use std::collections::HashMap;
use std::io::Write;
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
use serde_json::{json, Value};

use crate::state::action::Action;
use crate::state::codec::url_encode;
use crate::state::document::{Correction, DocId};
use crate::user::language_tool::LanguageTool;

/// A run of the text being checked, and whether the server is to read it.
///
/// Every character of the window is in exactly one piece, in order, so an
/// offset the server reports is an offset into the window — which is the whole
/// reason the markup goes along rather than being cut out.
#[derive(Clone, Debug)]
pub struct Piece {
    pub text: String,
    /// Whether the server is to read it, or it is only here to hold the
    /// offsets apart: the code around the prose, and the markers inside it.
    pub prose: bool,
}

pub struct Check {
    pub doc: DocId,
    pub version: u64,
    /// The line the window's text starts at, so a match at "line 3 of what I
    /// sent" comes back as a line of the document.
    pub first_line: usize,
    pub pieces: Vec<Piece>,
    pub config: std::sync::Arc<LanguageTool>,
}

enum Message {
    Check(Vec<Check>),
    Drop(DocId),
    /// End the server that was started here, until another text needs it.
    Stop,
    /// The same, and start none until the other end of `until` is dropped.
    Release { stopped: Sender<()>, until: Receiver<()> },
    Uninstall,
}

#[derive(Clone)]
pub struct ProseHandle {
    tx: Sender<Message>,
    /// How many of these messages ask for the server to end and are not read
    /// yet: one that is starting gives up for them.
    enders: Arc<AtomicUsize>,
}

impl ProseHandle {
    /// Ask about the stretches of one document that are on screen.
    pub fn check(&self, checks: Vec<Check>) {
        let _ = self.tx.send(Message::Check(checks));
    }

    /// A document closed: forget anything waiting for it.
    pub fn drop_doc(&self, doc: DocId) {
        let _ = self.tx.send(Message::Drop(doc));
    }

    pub fn stop(&self) {
        self.end(Message::Stop);
    }

    fn end(&self, message: Message) {
        self.enders.fetch_add(1, Ordering::Relaxed);
        let _ = self.tx.send(message);
    }

    /// Wait for the server started here to end. None is started until what
    /// this returns is dropped.
    pub fn release(&self) -> Sender<()> {
        let (stopped, gone) = crossbeam_channel::bounded(1);
        let (held, until) = crossbeam_channel::bounded(1);
        self.end(Message::Release { stopped, until });
        // Nothing is ever sent: it ends when the worker lets go of its end.
        let _ = gone.recv();
        held
    }

    /// Delete what was installed.
    pub fn uninstall(&self) {
        self.end(Message::Uninstall);
    }
}

pub fn spawn(actions: Sender<Action>) -> ProseHandle {
    let (tx, rx) = crossbeam_channel::unbounded();
    let enders = Arc::<AtomicUsize>::default();
    let asked = enders.clone();
    crate::workers::start("languagetool", move || run(rx, actions, asked));
    ProseHandle { tx, enders }
}

fn run(rx: Receiver<Message>, actions: Sender<Action>, enders: Arc<AtomicUsize>) {
    // One entry per document, newest text wins: work that arrives while a
    // check is waiting replaces it rather than queueing behind it.
    let mut waiting: HashMap<DocId, (Instant, Vec<Check>)> = HashMap::new();
    // What the server last failed with, so a server that is not running is
    // reported once rather than every time the user scrolls.
    let mut reported: Option<String> = None;
    let mut local = server::Local::at(server::folder(), enders.clone());
    // Said when it changes: the status line offers to install it.
    let mut missing = false;
    let mut look = |local: &server::Local| {
        let found = !local.is_installed();
        if std::mem::replace(&mut missing, found) != found {
            let _ = actions.send(Action::LanguageToolMissing(found));
        }
        found
    };

    loop {
        // Until the soonest check comes due, and no longer than a tick so a
        // delay is honoured about as closely as it was before. Nothing due
        // means nothing to wake up for.
        let until = waiting
            .values()
            .map(|(due, _)| *due)
            .min()
            .map(|due| due.saturating_duration_since(Instant::now()));
        let next = match until {
            Some(left) => rx.recv_timeout(left),
            None => rx.recv().map_err(|_| crossbeam_channel::RecvTimeoutError::Disconnected),
        };
        if matches!(next, Ok(Message::Stop | Message::Release { .. } | Message::Uninstall)) {
            enders.fetch_sub(1, Ordering::Relaxed);
        }
        match next {
            Ok(Message::Check(checks)) => {
                if let Some(first) = checks.first() {
                    let due = Instant::now() + Duration::from_millis(first.config.delay_ms);
                    waiting.insert(first.doc, (due, checks));
                }
            }
            Ok(Message::Drop(doc)) => {
                waiting.remove(&doc);
            }
            Ok(Message::Stop) => {
                // Or what waits would start it again.
                waiting.clear();
                local.stop();
                look(&local);
                reported = None;
            }
            Ok(Message::Release { stopped, until }) => {
                local.stop();
                drop(stopped);
                let _ = until.recv();
            }
            Ok(Message::Uninstall) => {
                let mut task = crate::state::progress::Work::new("Removing LanguageTool").start(&actions);
                match local.uninstall() {
                    Ok(()) => {
                        let _ = actions.send(Action::Status("removed LanguageTool".into()));
                    }
                    Err(why) => task.fail(why),
                }
                look(&local);
            }
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => return,
        }

        // Bounded by the documents on screen, which is bounded by the windows
        // there are: nothing here walks anything.
        let now = Instant::now();
        let ready: Vec<DocId> = waiting
            .iter()
            .filter(|(_, (due, _))| *due <= now)
            .map(|(doc, _)| *doc)
            .collect();
        for doc in ready {
            let Some((_, checks)) = waiting.remove(&doc) else {
                continue;
            };
            let Some(check) = checks.first() else { continue };
            let version = check.version;
            let server = check.config.server.as_str();
            if server.is_empty() && look(&local) {
                continue;
            }
            let mut task = crate::state::progress::Work::new("Checking spelling and grammar").passing().start(&actions);
            let answer = match server.is_empty() {
                true => local.ask(&actions, |server, wait| ask_all(&checks, server, wait)),
                false => ask_all(&checks, server, Duration::from_millis(check.config.timeout_ms)),
            };
            if let Err(why) = &answer {
                task.failed(why.clone());
            }
            drop(task);
            match answer {
                Ok(items) => {
                    if reported.take().is_some() {
                        let _ = actions.send(Action::Status("language tool: back".into()));
                    }
                    if actions
                        .send(Action::Corrections {
                            doc,
                            version,
                            items,
                        })
                        .is_err()
                    {
                        return;
                    }
                }
                Err(err) => {
                    // Said once. A server that is not running would otherwise
                    // put a line in the status bar on every scroll.
                    if reported.as_deref() != Some(err.as_str()) {
                        reported = Some(err.clone());
                        if actions
                            .send(Action::Status(format!("language tool: {err}")))
                            .is_err()
                        {
                            return;
                        }
                    }
                }
            }
        }
    }
}

/// What is wrong in all of these, in the order of the text and once where they
/// overlap.
fn ask_all(checks: &[Check], server: &str, wait: Duration) -> Result<Vec<Correction>, String> {
    let mut items = Vec::new();
    for check in checks {
        items.extend(ask(check, server, wait)?);
    }
    items.sort_by_key(|item| (item.line, item.start_u16));
    items.dedup_by(|a, b| (a.line, a.start_u16, a.end_line, a.end_u16, &a.rule) == (b.line, b.start_u16, b.end_line, b.end_u16, &b.rule));
    Ok(items)
}

/// One round trip to the LanguageTool at `server`. The language and the rules
/// came out of `language-tool.json`; nothing is decided here.
fn ask(check: &Check, server: &str, wait: Duration) -> Result<Vec<Correction>, String> {
    let config = &check.config;
    let text: String = check.pieces.iter().map(|p| p.text.as_str()).collect();
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }

    let data = serde_json::to_string(&json!({ "annotation": annotation(&check.pieces) }))
        .map_err(|e| e.to_string())?;

    let list = |items: &[String]| items.join(",");
    let mut form: Vec<(String, String)> = vec![
        ("data".to_string(), data),
        ("language".to_string(), config.language.clone()),
        (
            "level".to_string(),
            if config.picky { "picky" } else { "default" }.to_string(),
        ),
    ];
    // Only what was actually asked for: the server rejects an empty
    // `preferredVariants`, and rejects one at all unless the language is
    // `auto`.
    if config.language.eq_ignore_ascii_case("auto") && !config.preferred_variants.is_empty() {
        form.push(("preferredVariants".into(), list(&config.preferred_variants)));
    }
    for (name, value) in [
        ("motherTongue", config.mother_tongue.clone()),
        ("disabledRules", list(&config.disabled_rules)),
        ("enabledRules", list(&config.enabled_rules)),
        ("disabledCategories", list(&config.disabled_categories)),
        ("enabledCategories", list(&config.enabled_categories)),
        ("username", config.username.clone()),
        ("apiKey", config.api_key.clone()),
    ] {
        if !value.is_empty() {
            form.push((name.to_string(), value));
        }
    }
    if config.enabled_only {
        form.push(("enabledOnly".into(), "true".into()));
    }

    let body: String = form
        .iter()
        .map(|(name, value)| format!("{name}={}", url_encode(value)))
        .collect::<Vec<_>>()
        .join("&");
    let answer = post(&format!("{server}/v2/check"), &body, wait)?;
    let body: Value = serde_json::from_slice(&answer).map_err(|e| e.to_string())?;

    Ok(convert(check, &text, &body))
}

/// A form POST through `curl`, which every desktop ships, rather than an HTTP
/// stack and a TLS library linked in for one request. The body goes on stdin,
/// so the text being checked never appears in an argument list.
fn post(url: &str, body: &str, wait: Duration) -> Result<Vec<u8>, String> {
    // A proxy is never the way to this machine itself.
    let here = ["http://127.0.0.1", "http://localhost"].iter().any(|here| url.starts_with(here));
    let mut child = crate::workers::program::quiet("curl")
        .args(["--disable", "--silent", "--show-error", "--fail"])
        .args(["--max-time", &format!("{:.3}", wait.as_secs_f64())])
        .args(if here { &["--noproxy", "*"][..] } else { &[] })
        .args(["--header", "Accept: application/json", "--data-binary", "@-"])
        .args(["--url", url])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| match err.kind() {
            std::io::ErrorKind::NotFound => "curl not found".to_string(),
            _ => err.to_string(),
        })?;
    // curl reads all of `@-` before it sends, so writing it whole first cannot
    // deadlock against the answer filling stdout.
    let written = child
        .stdin
        .take()
        .map_or(Ok(()), |mut stdin| stdin.write_all(body.as_bytes()));
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    if !output.status.success() {
        let said = String::from_utf8_lossy(&output.stderr);
        let said = said.trim();
        // "curl: (7) Failed to connect…" is the part worth a status line.
        let said = said
            .strip_prefix("curl: ")
            .and_then(|rest| rest.split_once(") "))
            .map_or(said, |(_, message)| message);
        return Err(short_error(said));
    }
    written.map_err(|e| e.to_string())?;
    Ok(output.stdout)
}

/// The window as the server is given it: the prose it reads, and the markup
/// between it, which is what holds the offsets in the answer lined up with the
/// text on screen. What the markup *reads as* is said as well, or the server
/// would read straight through it and join two lines into one sentence.
fn annotation(pieces: &[Piece]) -> Vec<Value> {
    pieces
        .iter()
        .map(|piece| match piece.prose {
            true => json!({ "text": piece.text }),
            false => match interpret_as(&piece.text) {
                Some(as_text) => json!({ "markup": piece.text, "interpretAs": as_text }),
                None => json!({ "markup": piece.text }),
            },
        })
        .collect()
}

/// What a run of markup reads as to the server, or `None` for nothing at all.
///
/// Markup with no `interpretAs` is read as zero characters wide, which is right
/// for a marker inside a sentence — the backticks around `foo`, the `//` before
/// a comment — and wrong the moment the markup spans the end of a line. A
/// bulleted list is the case that gives it away:
///
/// ```text
/// - emojis
/// - identity
/// ```
///
/// where the bullets are markup, the two words are prose, and the server is
/// handed `emojisidentity` and offers `emojis-identity` as the correction. So
/// the line structure the markup was hiding is handed over with it:
///
/// - **Nothing inside a word.** Markup that is only what a word is wrapped in —
///   a backtick, a quote, a `<b>` around the middle of one — stands zero
///   characters wide, which is what keeps `wo<b>rd</b>` one word.
/// - **A space between two words** (`separates_words`), which is the same
///   mistake one line down. A JSON line is the case that gives *that* away:
///
///   ```text
///   { "caption": "Fold", "command": "fold" },
///   ```
///
///   where the two values are prose and everything between them is markup, so
///   the server was handed `Foldfold` and squiggled the lot as one misspelling.
/// - **A single newline and only whitespace around it** is a wrapped line:
///   the server joins it back up, which is what a paragraph broken across two
///   lines wants, and it is what a plain `\n` in the text would have done.
/// - **Anything else is a paragraph break** (`\n\n`): a blank line, a bullet, a
///   heading marker, or the code between two comments. Whatever it was, the
///   prose on either side of it was not one sentence.
fn interpret_as(markup: &str) -> Option<&'static str> {
    let breaks = markup.bytes().filter(|b| *b == b'\n').count();
    match breaks {
        0 if separates_words(markup) => Some(" "),
        0 => None,
        1 if markup.chars().all(char::is_whitespace) => Some("\n"),
        _ => Some("\n\n"),
    }
}

/// Did this run of markup stand between two words rather than inside one?
///
/// What decides it is whether the markup holds a character that *ends* a word:
/// a space, the punctuation that closes a clause, a bracket, or a backslash —
/// the escape in `"one\ntwo"` being two words in the file and one to a server
/// that reads the markup as nothing. A run with none of those is the quoting a
/// word is wrapped in, and reads as nothing so the word survives it.
///
/// The cost is the escape that really is inside a word: `'don\'t'` goes over as
/// `don t`. That is one apostrophe in one flavour of string literal against
/// every comma-separated pair of strings in every JSON file, which is what the
/// bug this exists for actually looked like.
fn separates_words(markup: &str) -> bool {
    markup.chars().any(|c| c.is_whitespace() || ",;:.!?()[]{}\\".contains(c))
}

/// A connection error as one line a status bar can hold.
/// Is this match a name rather than a word?
///
/// Two shapes, and both of them are how code spells things and no natural
/// language spells anything:
///
/// - **An underscore.** `hello_there`, `MAX_CHARS`, `__init__` — it is how code
///   spells a space.
/// - **A word that starts small and then has a capital in it.** `onClick`,
///   `readFile`, `isEmpty` — no natural language writes a word that way, so
///   every symbol a comment mentions came back as a misspelling.
///
/// Where it *starts* is the whole of the second one. A word that starts with a
/// capital is a word a person might have meant: `JavaScript`, `GitHub` and
/// `HashMap` are proper nouns as far as a checker is concerned, and it knows
/// the ones that are real — which is exactly why `JavaScripttss` has to come
/// back as the typo it is. Reading a capital anywhere as "this is code" would
/// silence every misspelling of every name in the file, and those are the
/// misspellings hardest to see by eye.
///
/// Word by word, so a match wider than one word is judged by what is in it: a
/// grammar complaint about "the onClick handler" is a complaint about a name.
/// The letters decide, so `(onClick)` and `onClick,` are the same word.
fn is_identifier(matched: &str) -> bool {
    matched.contains('_') || matched.split_whitespace().any(is_camel_case)
}

/// In letters: `.properties`. A longer one is a word whose sentence had no
/// blank before it.
const LONGEST_ENDING: usize = 10;

/// Is this match what comes after the dot of a file's name, or of an ending
/// written by itself: `.png`, `photo.jpeg`? A dot that ends a sentence has a
/// blank after it, or a capital where the blank was forgotten.
fn is_file_ending(text: &str, from: usize, to: usize) -> bool {
    let Some(matched) = text.get(from..to).filter(|matched| !matched.contains(char::is_whitespace)) else { return false };
    let ending = match matched.rsplit_once('.') {
        Some((_, ending)) => ending,
        None if text[..from].ends_with('.') => matched,
        None => return false,
    };
    let is_ending = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    let is_one = (1..=LONGEST_ENDING).contains(&ending.len()) && (ending.chars().all(is_ending) || ending.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()));
    // `...and`, which is a pause.
    is_one && !text[..to - ending.len()].ends_with("..")
}

/// Starts with a small letter and has a capital after it, ignoring anything
/// that is not a letter at all.
fn is_camel_case(word: &str) -> bool {
    let mut letters = word.chars().filter(|c| c.is_alphabetic());
    letters.next().is_some_and(char::is_lowercase) && letters.any(char::is_uppercase)
}

/// Is this match inside a `code span`?
///
/// Two ways, because a span can be quoted around one word or around several:
///
/// - The characters either side of the match are backticks, which is the whole
///   of `` `onClick` `` being complained about.
/// - Or there is an odd number of backticks between the start of the line and
///   the match, which puts it inside a span that has not closed yet — the
///   `comit` in `` `git comit -m` ``. Counted from the line rather than from
///   the window, so a stray backtick costs the rest of one line and no more,
///   and two spans on a line ("use `a` and `b`") leave the prose between them
///   alone: the count there is even.
fn in_code_span(text: &str, from: usize, to: usize) -> bool {
    if text[..from].ends_with('`') && text[to..].starts_with('`') {
        return true;
    }
    let line = text[..from].rfind('\n').map_or(0, |at| at + 1);
    text[line..from].bytes().filter(|b| *b == b'`').count() % 2 == 1
}

fn short_error(err: &str) -> String {
    match err.split_once(':') {
        Some((head, _)) if err.len() > 60 => head.to_string(),
        _ => err.to_string(),
    }
}

/// Where every line of the checked text starts, so an offset in the answer
/// becomes a line and a column without walking the text again per match.
struct Index {
    /// UTF-16 offset of the start of each line, from the start of the text.
    u16: Vec<usize>,
    /// Byte offset of the same, for lifting the matched text back out.
    byte: Vec<usize>,
}

impl Index {
    fn of(text: &str) -> Index {
        let mut index = Index {
            u16: vec![0],
            byte: vec![0],
        };
        let mut at = 0usize;
        for (offset, c) in text.char_indices() {
            at += c.len_utf16();
            if c == '\n' {
                index.u16.push(at);
                index.byte.push(offset + c.len_utf8());
            }
        }
        index
    }

    /// The line holding a UTF-16 offset, and the offset within it.
    fn locate(&self, at: usize) -> (usize, usize) {
        let line = match self.u16.binary_search(&at) {
            Ok(line) => line,
            Err(next) => next - 1,
        };
        (line, at - self.u16[line])
    }

    /// The byte index of a UTF-16 offset. Walks within one line only.
    fn byte_of(&self, text: &str, at: usize) -> usize {
        let (line, mut remaining) = self.locate(at);
        let mut byte = self.byte[line];
        for c in text[byte..].chars() {
            if remaining == 0 {
                break;
            }
            remaining = remaining.saturating_sub(c.len_utf16());
            byte += c.len_utf8();
        }
        byte
    }
}

/// The server's answer as corrections in the document's own coordinates.
fn convert(check: &Check, text: &str, body: &Value) -> Vec<Correction> {
    let index = Index::of(text);
    // Where each piece starts, in UTF-16, so a match can be told which scope
    // it was found in. Bounded by the pieces of one window.
    let mut piece_starts: Vec<(usize, bool)> = Vec::new();
    let mut at = 0usize;
    for piece in &check.pieces {
        piece_starts.push((at, piece.prose));
        at += piece.text.chars().map(char::len_utf16).sum::<usize>();
    }
    let prose_at = |offset: usize| -> bool {
        let index = match piece_starts.binary_search_by_key(&offset, |(start, _)| *start) {
            Ok(index) => index,
            Err(0) => return false,
            Err(next) => next - 1,
        };
        piece_starts.get(index).is_some_and(|(_, prose)| *prose)
    };

    // What the server made of the text: the language it detected when it was
    // asked to detect one, and the language it was told to use otherwise.
    let language = body
        .get("language")
        .map(|l| {
            l.get("detectedLanguage")
                .and_then(|d| d.get("code"))
                .or_else(|| l.get("code"))
                .and_then(Value::as_str)
                .unwrap_or_default()
        })
        .unwrap_or_default()
        .to_string();

    let Some(matches) = body.get("matches").and_then(|m| m.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(matches.len());
    for item in matches {
        let offset = item.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
        let length = item.get("length").and_then(Value::as_u64).unwrap_or(0) as usize;
        // A match the server found inside the markup is a match about text
        // nobody wrote as prose: the code between two comments is not a
        // sentence, however it reads. Which scope called it prose is not kept:
        // "Disable Scope" asks the colourer what the text at that character
        // actually is, and `scopes` is by then three clauses wide — `text` is
        // every prose file there is, and is no answer to "text like this".
        if !prose_at(offset) {
            continue;
        }
        let (line, start_u16) = index.locate(offset);
        let (end_line, end_u16) = index.locate(offset + length);
        let from = index.byte_of(text, offset);
        let to = index.byte_of(text, offset + length);
        let matched = text.get(from..to).unwrap_or_default().to_string();

        let rule = item.get("rule");
        let rule_id = rule
            .and_then(|r| r.get("id"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let category = rule
            .and_then(|r| r.get("category"))
            .and_then(|c| c.get("id"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let issue = rule
            .and_then(|r| r.get("issueType"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let misspelling = issue == "misspelling" || category == "TYPOS";

        // A word the user said to leave alone is left alone here rather than
        // by the server: the free API has no per-request dictionary, and this
        // is one string comparison per match on a list the user typed.
        //
        // Whatever the rule was. "Ignore" is an answer about the *word*, not
        // about the one rule that happened to complain first — a name added to
        // the list because the spell checker did not know it would come straight
        // back as `PROPER_NOUNS` wanting it capitalised, and the button the user
        // pressed would read as broken. So the match's own source text is what
        // decides, spelling or grammar alike.
        if check.config.ignores_word(matched.trim()) {
            continue;
        }
        // Nor is the ending of a file's name.
        if is_file_ending(text, from, to) {
            continue;
        }
        // An identifier is not a word. The alternative is a squiggle under
        // every symbol a comment mentions, and a dictionary that fills up with
        // the project's own vocabulary one "ignore word" at a time.
        if is_identifier(&matched) {
            continue;
        }
        // Neither is anything in backticks, whatever it is: a backtick means
        // "read this as typed" wherever the writer put it.
        //
        // Textual rather than a scope, because in a comment there *is* no
        // scope: `// a \`onClick\` word` parses as one flat
        // `comment.line.double-slash.rust` and the syntax has nothing to say
        // about what is inside it. (In markdown there is one —
        // `markup.raw.inline` — and `skip_scopes` already keeps it out, so
        // this never sees it.)
        if in_code_span(text, from, to) {
            continue;
        }
        if check.config.disabled_rules.contains(&rule_id) {
            continue;
        }

        let replacements: Vec<String> = item
            .get("replacements")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(|r| r.get("value").and_then(Value::as_str))
                    .take(MAX_REPLACEMENTS)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();

        out.push(Correction {
            line: check.first_line + line,
            start_u16,
            end_line: check.first_line + end_line,
            end_u16,
            message: item
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            short: item
                .get("shortMessage")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            replacements,
            rule: rule_id,
            category,
            misspelling,
            text: matched,
            language: language.clone(),
        });
    }
    out
}

/// How many alternatives are kept. LanguageTool answers a misspelling with
/// forty of them, of which the tail is noise nobody will pick, and the whole
/// list would travel with every squiggle on screen.
const MAX_REPLACEMENTS: usize = 8;

#[cfg(test)]
mod tests {
    use super::*;

    fn check(pieces: Vec<Piece>) -> Check {
        Check {
            doc: DocId::default(),
            version: 1,
            first_line: 10,
            pieces,
            config: std::sync::Arc::new(LanguageTool::default()),
        }
    }

    fn prose(text: &str) -> Piece {
        Piece { text: text.to_string(), prose: true }
    }

    fn markup(text: &str) -> Piece {
        Piece { text: text.to_string(), prose: false }
    }

    /// An offset the server reports is an offset into everything we sent,
    /// markup included — which is the only reason the markup is sent at all.
    /// It has to come back as a line of the document and a column in it.
    #[test]
    fn offsets_land_where_the_text_actually_is() {
        let check = check(vec![markup("// "), prose("teh word\nand more")]);
        let text: String = check.pieces.iter().map(|p| p.text.as_str()).collect();
        let body = json!({
            "matches": [{
                "offset": 3, "length": 3,
                "message": "Possible spelling mistake found.",
                "replacements": [{ "value": "the" }],
                "rule": { "id": "MORFOLOGIK_RULE_EN_US", "issueType": "misspelling",
                          "category": { "id": "TYPOS" } }
            }]
        });
        let out = convert(&check, &text, &body);
        assert_eq!(out.len(), 1);
        // First line of the window is line 10 of the document.
        assert_eq!(out[0].line, 10);
        assert_eq!((out[0].start_u16, out[0].end_u16), (3, 6));
        assert_eq!(out[0].text, "teh");
        assert_eq!(out[0].replacements, vec!["the"]);
        assert!(out[0].misspelling);
    }

    /// A second line of the window is a second line of the document, and the
    /// column starts again from the left.
    #[test]
    fn a_match_on_the_second_line_keeps_its_own_column() {
        let check = check(vec![prose("first line\nsecond lyne here")]);
        let text: String = check.pieces.iter().map(|p| p.text.as_str()).collect();
        let body = json!({
            "matches": [{ "offset": 18, "length": 4, "rule": { "id": "R" } }]
        });
        let out = convert(&check, &text, &body);
        assert_eq!((out[0].line, out[0].start_u16), (11, 7));
        assert_eq!(out[0].text, "lyne");
    }

    /// Text outside every prose piece is not prose, whatever the server made
    /// of it: the code between two comments is not a sentence.
    #[test]
    fn a_match_inside_markup_is_dropped() {
        let check = check(vec![markup("let x = 1;\n"), prose("// a comment")]);
        let text: String = check.pieces.iter().map(|p| p.text.as_str()).collect();
        let body = json!({ "matches": [{ "offset": 0, "length": 3, "rule": { "id": "R" } }] });
        assert!(convert(&check, &text, &body).is_empty());
    }

    /// A word on the ignore list is a word the user has already answered
    /// about, and the free server has nowhere to be told that.
    #[test]
    fn an_ignored_word_never_reaches_the_screen() {
        let mut config = LanguageTool::default();
        config.ignored_words.push("Teh".to_string());
        let mut check = check(vec![prose("teh word")]);
        check.config = std::sync::Arc::new(config);
        let text: String = check.pieces.iter().map(|p| p.text.as_str()).collect();
        let body = json!({
            "matches": [{ "offset": 0, "length": 3,
                          "rule": { "id": "M", "issueType": "misspelling",
                                    "category": { "id": "TYPOS" } } }]
        });
        assert!(convert(&check, &text, &body).is_empty());
    }

    /// And whatever rule complains about it. An ignored word that comes back
    /// as a grammar match — `PROPER_NOUNS` asking for a capital on a name the
    /// user just accepted — is the same word being asked about twice, and the
    /// second time the button that answered it looks broken.
    #[test]
    fn an_ignored_word_is_ignored_whatever_the_rule_was() {
        let mut config = LanguageTool::default();
        config.ignored_words.push("egui".to_string());
        let mut check = check(vec![prose("egui draws it")]);
        check.config = std::sync::Arc::new(config);
        let text: String = check.pieces.iter().map(|p| p.text.as_str()).collect();
        let body = json!({
            "matches": [{ "offset": 0, "length": 4,
                          "rule": { "id": "PROPER_NOUNS", "issueType": "grammar",
                                    "category": { "id": "CASING" } } }]
        });
        assert!(convert(&check, &text, &body).is_empty());
    }

    /// A name is not a word: an underscore is how code spells a space, and a
    /// word that starts small and then has a capital in it is how it spells
    /// one too.
    #[test]
    fn a_name_is_read_as_a_name() {
        assert!(is_identifier("hello_there"));
        assert!(is_identifier("MAX_CHARS"));
        assert!(is_identifier("onClick"));
        assert!(is_identifier("the onClick handler"));
        assert!(is_identifier("(onClick)"), "the letters decide, not the brackets");
        // A word that starts with a capital is a word somebody may have meant,
        // and the checker knows which of those names are real. Reading the
        // capital as "this is code" would silence the typo in it, which is the
        // typo hardest to see by eye.
        assert!(!is_identifier("JavaScripttss"));
        assert!(!is_identifier("JavaScript"));
        assert!(!is_identifier("HashMap"));
        assert!(!is_identifier("A Sentence Like This"));
        assert!(!is_identifier("teh"));
        assert!(!is_identifier("HTML"));
    }

    /// What a file's name ends in is no word, by itself or in a name.
    #[test]
    fn a_file_ending_is_not_a_word() {
        for (text, matched, is_one) in [
            ("a .png file", "png", true),
            ("a .png file", ".png", true),
            ("open photo.jpeg now", "photo.jpeg", true),
            ("open photo.jpeg now", "jpeg", true),
            ("IMG.JPG", "JPG", true),
            ("clip.mp4", "mp4", true),
            ("One.Teh other", "Teh", false),
            ("Wait...teh end", "teh", false),
            ("teh .png", "teh", false),
            ("see teh notes.txt", "teh notes.txt", false),
            ("done.internationalization", "internationalization", false),
            ("teh.", "teh", false),
            ("teh.", "teh.", false),
        ] {
            let from = text.rfind(matched).unwrap();
            assert_eq!(is_file_ending(text, from, from + matched.len()), is_one, "{matched:?} in {text:?}");
        }
    }

    /// A backtick means \"read this as typed\" — around one word, or around
    /// several. The prose between two spans on a line is still prose.
    #[test]
    fn a_code_span_is_read_as_typed() {
        let text = "use `a` and `bb` here, and `git comit -m` too\n";
        let at = |needle: &str| {
            let from = text.find(needle).unwrap();
            (from, from + needle.len())
        };
        let (from, _) = at("a`");
        assert!(in_code_span(text, from, from + 1), "the word in the span");
        let (from, to) = at("and");
        assert!(!in_code_span(text, from, to), "prose between two spans");
        let (from, to) = at("comit");
        assert!(in_code_span(text, from, to), "a word inside a longer span");
        let (from, to) = at("here");
        assert!(!in_code_span(text, from, to), "prose after two spans");
    }

    /// A name is not a word, and an underscore is how code spells a space.
    #[test]
    fn an_identifier_is_never_a_misspelling() {
        let check = check(vec![prose("the hello_there value")]);
        let text: String = check.pieces.iter().map(|p| p.text.as_str()).collect();
        let body = json!({
            "matches": [{ "offset": 4, "length": 11,
                          "rule": { "id": "M", "issueType": "misspelling",
                                    "category": { "id": "TYPOS" } } }]
        });
        assert!(convert(&check, &text, &body).is_empty());
    }

    /// A word in backticks is code, and the server is never told so: the
    /// comment it sits in is one scope from end to end. The word either side
    /// of it is still prose, and still checked.
    #[test]
    fn a_word_in_backticks_is_code() {
        let check = check(vec![prose("the `quack` methdo here")]);
        let text: String = check.pieces.iter().map(|p| p.text.as_str()).collect();
        let spelling = |offset: usize, length: usize| {
            json!({ "offset": offset, "length": length,
                    "rule": { "id": "M", "issueType": "misspelling",
                              "category": { "id": "TYPOS" } } })
        };
        let body = json!({ "matches": [spelling(5, 5), spelling(12, 6)] });
        let out = convert(&check, &text, &body);
        assert_eq!(out.len(), 1, "only the word outside the backticks");
        assert_eq!(out[0].text, "methdo");
    }

    /// Markup is invisible to the server, so what it hides has to be said:
    /// two list items are two lines, not one word with a hyphen missing, and
    /// two strings on a line are two words, not one misspelling.
    #[test]
    fn markup_says_what_it_hid() {
        // Inside a word: still nothing, or the word would be cut in two by its
        // own quoting.
        assert_eq!(interpret_as("`"), None);
        assert_eq!(interpret_as("<b>"), None);
        // Between two words on one line: a space, or the two are read as one.
        // The JSON pair is the case this is for.
        assert_eq!(interpret_as("// "), Some(" "));
        assert_eq!(interpret_as("\", \"command\": \""), Some(" "));
        assert_eq!(interpret_as("\\n"), Some(" "));
        // A wrapped paragraph is one sentence: the server joins it back.
        assert_eq!(interpret_as("\n"), Some("\n"));
        assert_eq!(interpret_as("\n   "), Some("\n"));
        // A bullet, a blank line, or the code between two comments is not.
        assert_eq!(interpret_as("\n- "), Some("\n\n"));
        assert_eq!(interpret_as("\n\n"), Some("\n\n"));
        assert_eq!(interpret_as("\nlet b = 2; "), Some("\n\n"));

        // And it travels: the list above goes to the server as two paragraphs.
        let check = check(vec![prose("emojis"), markup("\n- "), prose("identity")]);
        let sent = annotation(&check.pieces);
        assert_eq!(sent[1]["interpretAs"], json!("\n\n"));
        assert_eq!(sent[1]["markup"], json!("\n- "));
    }

    /// What a LanguageTool that answers makes of a comment.
    pub(super) fn assert_it_finds_the_mistakes(ask: impl FnOnce(&Check) -> Result<Vec<Correction>, String>) {
        let check = check(vec![markup("// "), prose("This is a a test of teh anotated  text.")]);
        let out = ask(&check).expect("the server answered");
        let messages: Vec<&str> = out.iter().map(|c| c.message.as_str()).collect();
        assert!(!out.is_empty(), "nothing came back");
        // The misspelling, in the document's coordinates: the comment marker
        // was markup, so "teh" is where the text says it is.
        let teh = out.iter().find(|c| c.text == "teh").unwrap_or_else(|| panic!("{messages:?}"));
        assert_eq!(teh.line, 10);
        assert_eq!(teh.start_u16, 23);
        assert!(teh.replacements.iter().any(|r| r == "the"));
        assert!(teh.misspelling);
        // And the repeated word, which is grammar rather than spelling.
        assert!(
            out.iter().any(|c| c.text.trim() == "a a"),
            "no repeated word: {messages:?}"
        );
        // The two spaces are not reported: `WHITESPACE_RULE` and
        // `CONSECUTIVE_SPACES` ship off, because two spaces in a file of code
        // are a column somebody aligned.
        assert!(
            !out.iter().any(|c| c.text.trim().is_empty()),
            "whitespace was reported: {messages:?}"
        );
    }

    /// Characters outside the BMP count as two in a Java string and one here,
    /// and a column that ignores the difference puts the squiggle under the
    /// wrong word.
    #[test]
    fn utf16_offsets_survive_an_emoji() {
        let check = check(vec![prose("🙂 teh")]);
        let text: String = check.pieces.iter().map(|p| p.text.as_str()).collect();
        let body = json!({ "matches": [{ "offset": 3, "length": 3, "rule": { "id": "R" } }] });
        let out = convert(&check, &text, &body);
        assert_eq!(out[0].text, "teh");
        assert_eq!(out[0].start_u16, 3);
    }
}
