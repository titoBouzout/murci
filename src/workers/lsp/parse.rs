//! Replies, as the protocol writes them, into the shapes the state reads.

use super::*;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use serde::de::IgnoredAny;
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{json, Value};
use crate::state::completion::flatten;
use crate::state::document::{Diagnostic, Severity};

/// A row as the protocol writes it. What it says that is not here is dropped,
/// for the reason [`Completion`] gives.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    label: String,
    label_details: Option<LabelDetails>,
    kind: Option<u32>,
    detail: Option<String>,
    filter_text: Option<String>,
    sort_text: Option<String>,
    insert_text: Option<String>,
    insert_text_format: Option<u32>,
    text_edit: Option<RowEdit>,
    additional_text_edits: Option<Vec<TextEdit>>,
    deprecated: Option<bool>,
    tags: Option<Vec<u32>>,
    preselect: Option<bool>,
    data: Option<IgnoredAny>,
    documentation: Option<IgnoredAny>,
    commit_characters: Option<Vec<String>>,
    command: Option<RowCommand>,
}

#[derive(Deserialize)]
struct RowCommand {
    command: String,
}

#[derive(Deserialize)]
struct LabelDetails {
    detail: Option<String>,
    description: Option<String>,
}

#[derive(Deserialize)]
struct At {
    #[serde(deserialize_with = "near")]
    line: usize,
    #[serde(deserialize_with = "near")]
    character: usize,
}

/// The protocol's largest number. What is past it, which some write for the
/// end of a line, is no place in a file either, and adds up to none.
const FAR: u64 = i32::MAX as u64;

fn near<'de, D: serde::Deserializer<'de>>(from: D) -> Result<usize, D::Error> {
    u64::deserialize(from).map(|number| number.min(FAR) as usize)
}

/// A line or a column. One in JavaScript may write the largest number it has,
/// which is no integer.
pub(super) fn number(at: &Value, field: &str) -> Option<usize> {
    let number = at.get(field)?;
    number.as_u64().or_else(|| number.as_f64().map(|number| number as u64)).map(|number| number.min(FAR) as usize)
}

#[derive(Deserialize)]
struct Range {
    start: At,
    end: At,
}

impl From<Range> for Span {
    fn from(Range { start, end }: Range) -> Span {
        Span { line: start.line, character: start.character, end_line: end.line, end_character: end.character }
    }
}

/// Either shape of an edit in place: `range`, or the two an
/// `InsertReplaceEdit` offers, of which `insert` is the one taken — `replace`
/// covers the rest of the word the caret is standing in, and eating text to
/// the *right* of the caret is not what typing a name does where there is a
/// choice.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RowEdit {
    new_text: String,
    insert: Option<Range>,
    range: Option<Range>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TextEdit {
    range: Range,
    new_text: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RowList<T> {
    #[serde(default = "Vec::new")]
    items: Vec<T>,
    is_incomplete: Option<bool>,
    item_defaults: Option<RowDefaults>,
}

/// What a list says once for every row that does not.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RowDefaults {
    commit_characters: Option<Vec<String>>,
}

/// What a row says to do where accepting it is half of what will be written: a
/// property, whose values come next. VS Code's name for it, which its servers
/// send to everybody.
const SUGGEST: &str = "editor.action.triggerSuggest";

/// The characters a server names, one to a string.
fn characters<S: AsRef<str>>(named: impl IntoIterator<Item = S>) -> Vec<char> {
    named.into_iter().filter_map(|text| text.as_ref().chars().next_back()).collect()
}

/// The rows of a completion answer, a `CompletionList` or a bare array, and
/// whether there are more. Nothing where one of them does not read as a `T`.
fn completion_rows<'a, T: Deserialize<'a>>(result: &'a str) -> Option<RowList<T>> {
    if result.trim_start().starts_with('[') {
        return serde_json::from_str(result).ok().map(|items| RowList { items, is_incomplete: None, item_defaults: None });
    }
    serde_json::from_str(result).ok()
}

/// One row of a completion answer, as the server wrote it.
pub(super) fn completion_row(result: &str, index: usize) -> Option<&RawValue> {
    completion_rows::<&RawValue>(result)?.items.get(index).copied()
}

/// A completion answer, into the rows a list is made of.
///
/// The protocol has accumulated three ways to say what a row inserts — the
/// label, `insertText`, and a `textEdit` carrying its own range. They collapse
/// to two answers here: the string that goes in, and where the run it replaces
/// begins. A row that cannot be read loses itself and no other.
pub(super) fn parse_completions(result: &str) -> (Vec<Completion>, bool, Option<Vec<char>>) {
    fn read<T>(list: RowList<T>, row: impl Fn(T) -> Option<Row>) -> (Vec<Option<Row>>, bool, Option<Vec<char>>) {
        let commits = list.item_defaults.and_then(|defaults| defaults.commit_characters).map(characters);
        (list.items.into_iter().map(row).collect(), list.is_incomplete.unwrap_or(false), commits)
    }
    // Read once, and a second time row by row only when one of them is odd.
    let (rows, incomplete, commits) = completion_rows::<Row>(result)
        .map(|list| read(list, Some))
        .or_else(|| Some(read(completion_rows::<&RawValue>(result)?, |raw| serde_json::from_str(raw.get()).ok())))
        .unwrap_or_default();
    let some = |text: Option<String>| text.filter(|text| !text.is_empty());
    let items = rows
        .into_iter()
        .enumerate()
        .filter_map(|(index, row)| {
            let row = row?;
            // clangd leaves a space where it would mark a row that adds an include.
            let label = Some(row.label.trim_start().to_string()).filter(|label| !label.is_empty())?;
            // An edit is taken at its word, one that only takes text away too.
            let (new_text, range) = match row.text_edit {
                Some(edit) => (Some(edit.new_text), edit.insert.or(edit.range)),
                None => (some(row.insert_text), None),
            };
            let (suffix, description) = match row.label_details {
                Some(details) => (some(details.detail), some(details.description)),
                None => (None, None),
            };
            Some(Completion {
                filter: some(row.filter_text).unwrap_or_else(|| label.clone()),
                sort: some(row.sort_text).unwrap_or_else(|| label.clone()),
                insert: new_text.unwrap_or_else(|| label.clone()),
                suffix: suffix.unwrap_or_default(),
                detail: some(row.detail).or(description).unwrap_or_default(),
                kind: row.kind.unwrap_or(0),
                snippet: row.insert_text_format == Some(2),
                // Both spellings: `deprecated` is the old one and still what
                // several servers send, `tags` carrying a `1` is the new.
                deprecated: row.deprecated == Some(true) || row.tags.is_some_and(|tags| tags.contains(&1)),
                over: range.map(Span::from),
                extra: row
                    .additional_text_edits
                    .unwrap_or_default()
                    .into_iter()
                    .map(|TextEdit { range, new_text }| (range.into(), new_text))
                    .collect(),
                preselect: row.preselect == Some(true),
                resolvable: row.data.is_some(),
                documented: row.documentation.is_some(),
                commits: row.commit_characters.map(characters),
                goes_on: row.command.is_some_and(|then| then.command == SUGGEST),
                index,
                label,
            })
        })
        .collect();
    (items, incomplete, commits)
}

/// `InlayHint[]`: where each goes, and what it says. A label is a string or
/// parts that each may be clicked, which are read as one here. The names of
/// parameters are left out: they mean something only where they stand, inside
/// the call, and what is drawn here is at the end of the line.
pub(super) fn parse_hints(result: &Value) -> Vec<Hint> {
    let mut hints: Vec<Hint> = result
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| item.get("kind").and_then(Value::as_u64) != Some(2))
        .filter_map(|item| {
            let at = item.get("position")?;
            let label = match item.get("label")? {
                Value::String(label) => label.clone(),
                Value::Array(parts) => parts.iter().filter_map(|part| part.get("value")?.as_str()).collect(),
                _ => return None,
            };
            let label = label.split_whitespace().collect::<Vec<_>>().join(" ");
            // Set off from the name, but for a type after its colon, which is
            // written against it.
            let apart = item.get("paddingLeft") == Some(&Value::Bool(true)) && !label.is_empty() && !label.starts_with(':');
            Some(Hint {
                line: number(at, "line")?,
                character: number(at, "character")?,
                label: if apart { format!(" {label}") } else { label },
            })
        })
        .filter(|hint| !hint.label.is_empty())
        .collect();
    hints.sort_by_key(|hint| (hint.line, hint.character));
    hints
}

/// What the numbers in a semantic token stand for with one server.
#[derive(Default)]
pub(super) struct Legend {
    types: Vec<Option<&'static str>>,
    /// The bit that says a name is never assigned to again.
    readonly: u64,
}

pub(super) fn parse_legend(caps: &Value) -> Legend {
    let names = |field: &str| {
        caps.pointer(&format!("/semanticTokensProvider/legend/{field}"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|name| name.as_str().unwrap_or_default())
    };
    // Keywords, strings, numbers and comments are left out: a grammar already
    // knows those by their spelling, and colours what is inside them besides.
    let scope = |name: &str| {
        Some(match name {
            "namespace" => "entity.name.namespace",
            "type" | "class" | "enum" | "interface" | "struct" | "typeParameter" | "typeAlias" | "union"
            | "builtinType" => "entity.name.type",
            "function" | "method" | "macro" => "entity.name.function",
            "parameter" => "variable.parameter",
            "variable" => "variable",
            "property" | "member" => "variable.other.member",
            "enumMember" | "const" | "constParameter" => "constant",
            _ => return None,
        })
    };
    Legend {
        types: names("tokenTypes").map(scope).collect(),
        readonly: names("tokenModifiers").position(|name| name == "readonly").map_or(0, |bit| 1 << bit.min(63)),
    }
}

/// Those on some of the lines, which are in order.
pub(super) fn tokens_on(tokens: &[Token], lines: &Span) -> Vec<Token> {
    let first = tokens.partition_point(|token| token.line < lines.line);
    let last = tokens.partition_point(|token| token.line <= lines.end_line);
    tokens[first..last.max(first)].to_vec()
}

/// The numbers of an answer about a file's tokens: all of them, or what is
/// different from those before. Nothing where that does not fit them.
pub(super) fn token_numbers(result: &Value, before: &[u32]) -> Option<Vec<u32>> {
    let read = |list: Option<&Value>| -> Vec<u32> {
        list.and_then(Value::as_array).into_iter().flatten().filter_map(|number| u32::try_from(number.as_u64()?).ok()).collect()
    };
    let Some(edits) = result.get("edits").and_then(Value::as_array) else { return Some(read(result.get("data"))) };
    let mut edits = edits
        .iter()
        .map(|edit| {
            let number = |field: &str| usize::try_from(edit.get(field)?.as_u64()?).ok();
            let start = number("start")?;
            Some((start, start.checked_add(number("deleteCount")?)?, read(edit.get("data"))))
        })
        .collect::<Option<Vec<_>>>()?;
    // Each is a place in the numbers as they were.
    edits.sort_by_key(|(start, ..)| *start);
    let mut out = Vec::with_capacity(before.len());
    let mut at = 0;
    for (start, end, data) in edits {
        out.extend_from_slice(before.get(at..start)?);
        out.extend(data);
        at = end;
    }
    out.extend_from_slice(before.get(at..)?);
    Some(out)
}

/// `SemanticTokens`: five numbers each, the first two counted from the token
/// before.
pub(super) fn parse_tokens(numbers: &[u32], legend: &Legend) -> Vec<Token> {
    let (mut line, mut character) = (0, 0);
    let mut tokens = Vec::new();
    for &[lines, along, length, kind, modifiers] in numbers.as_chunks::<5>().0 {
        if lines > 0 {
            line += lines as usize;
            character = 0;
        }
        character += along as usize;
        let Some(scope) = legend.types.get(kind as usize).copied().flatten() else { continue };
        let scope = match scope == "variable" && u64::from(modifiers) & legend.readonly != 0 {
            true => "constant",
            false => scope,
        };
        tokens.push(Token { line, character, length: length as usize, scope });
    }
    tokens
}

/// A `DocumentDiagnosticReport`: the whole list, or word that it is the one
/// already given.
pub(super) fn parse_pulled(mut report: Value) -> Pulled {
    let id = report.get("resultId").and_then(Value::as_str).map(str::to_string);
    if report.get("kind").and_then(Value::as_str) == Some("unchanged") {
        return Pulled::Unchanged { id };
    }
    let raw = match report.get_mut("items").map(Value::take) {
        Some(Value::Array(raw)) => raw,
        _ => Vec::new(),
    };
    Pulled::Full { id, items: diagnostics_of(&raw), raw }
}

/// `Hover.contents`, in all three shapes the protocol has accumulated:
/// `MarkupContent`, a `MarkedString`, or an array of either. Everything is
/// normalised to markdown, so the popup has one thing to parse — a plain
/// `MarkedString` with a language becomes the fenced block it means.
pub(super) fn parse_hover(result: &Value) -> Option<String> {
    fn one(value: &Value, out: &mut String) {
        let piece = match value {
            Value::String(s) => s.clone(),
            Value::Object(map) => match (map.get("value"), map.get("language")) {
                (Some(Value::String(v)), Some(Value::String(lang))) => {
                    format!("```{lang}\n{v}\n```")
                }
                _ => markup_text(value),
            },
            _ => return,
        };
        if piece.trim().is_empty() {
            return;
        }
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(piece.trim_end());
    }

    let contents = result.get("contents")?;
    let mut out = String::new();
    match contents {
        Value::Array(items) => {
            for item in items {
                one(item, &mut out);
            }
        }
        other => one(other, &mut out),
    }
    (!out.trim().is_empty()).then_some(out)
}

/// `DocumentSymbol[]` or `SymbolInformation[]` — one flat list either way.
///
/// The protocol has two answers to the same question and servers pick either.
/// The modern one is a tree, each node carrying a `range` (the whole
/// declaration) and a `selectionRange` (its name); the older one is a flat list
/// of `SymbolInformation`, whose place is a `location` and whose nesting, if
/// any, is a `containerName` string. Both become the same list of [`Symbol`]s
/// here, so nothing downstream has to know which kind of server it is talking
/// to.
///
/// The tree is flattened in document order, whatever order the server lists
/// them in (TypeScript's is by name), parents before children, with the depth
/// recorded — which is what a list of rows can show and a tree cannot.
/// Recursion is bounded by the nesting of the file's own declarations, not by
/// its length: a file of ten thousand functions is ten thousand siblings at
/// depth zero.
pub(super) fn parse_symbols(result: &Value) -> Vec<Symbol> {
    fn whole(item: &Value) -> Option<Span> {
        given(item, "range").or_else(|| item.pointer("/location/range")).and_then(parse_span)
    }
    fn walk(items: &[Value], depth: usize, out: &mut Vec<Symbol>) {
        let mut items: Vec<(Span, &Value)> = items.iter().map(|item| (whole(item).unwrap_or_default(), item)).collect();
        items.sort_by_key(|(whole, _)| (whole.line, whole.character, std::cmp::Reverse((whole.end_line, whole.end_character))));
        // A flat list says no more of what is in what than where each ends.
        let mut within: Vec<Span> = Vec::new();
        for (whole, item) in items {
            let flat = item.get("location").is_some();
            within.retain(|outer| flat && *outer != whole && (whole.line, whole.character) < (outer.end_line, outer.end_character));
            let depth = depth + within.len();
            within.push(whole);
            let Some(name) = item.get("name").and_then(Value::as_str) else {
                continue;
            };
            // The name's own range where the server gives one, the whole
            // declaration where it does not: this is for landing the caret on
            // the name.
            let Span { line, character, end_line, end_character } =
                given(item, "selectionRange").and_then(parse_span).unwrap_or(whole);
            out.push(Symbol {
                name: name.to_string(),
                detail: word(item, "detail"),
                kind: kind_of(item),
                line,
                character,
                end_line,
                end_character,
                whole,
                depth,
            });
            if let Some(children) = item.get("children").and_then(Value::as_array) {
                walk(children, depth + 1, out);
            }
        }
    }

    let mut out = Vec::new();
    if let Some(items) = result.as_array() {
        walk(items, 0, &mut out);
    }
    out
}

/// What `documentHighlight` answers: an array of `{ range, kind }`, where the
/// kind says read, write or plain text. The kind is dropped — the underline is
/// one colour, because "this name, here too" is the whole message, and three
/// colours under a line of code is a legend to learn rather than a thing to
/// see.
///
/// Sorted by where they start, so the ones on screen are a contiguous slice
/// found by binary search rather than a list scanned every frame.
pub(super) fn parse_ranges(result: &Value) -> Vec<Span> {
    let Some(items) = result.as_array() else {
        return Vec::new();
    };
    // A `range` of its own, or the highlight *is* the range: servers have
    // answered both.
    let mut out: Vec<Span> = items.iter().filter_map(|item| parse_span(item.get("range").unwrap_or(item))).collect();
    out.sort_by_key(|span| (span.line, span.character));
    // Pyright names a call twice.
    out.dedup();
    out
}

/// A field that is there. Some servers write out the ones they leave empty.
pub(super) fn given<'a>(item: &'a Value, field: &str) -> Option<&'a Value> {
    item.get(field).filter(|value| !value.is_null())
}

/// What a field says, and nothing where it is not there.
fn word(item: &Value, field: &str) -> String {
    item.get(field).and_then(Value::as_str).unwrap_or_default().to_string()
}

/// The `SymbolKind` of an item, by its number.
fn kind_of(item: &Value) -> u32 {
    item.get("kind").and_then(Value::as_u64).unwrap_or(0) as u32
}

/// Whether a field says more than no: a provider is a boolean, or its options.
pub(super) fn says(caps: &Value, at: &str) -> bool {
    caps.pointer(at).is_some_and(|said| *said != Value::Bool(false) && !said.is_null())
}

/// Where a file named by its uri has something. One with no range is pointed at
/// the top of the file, which is most of the answer.
fn place_in(uri: Option<&Value>, range: Option<&Value>) -> Option<Loc> {
    let path = uri?.as_str().and_then(uri_to_path)?;
    let (line, character) = range.and_then(|range| range.get("start")).map(point).unwrap_or_default();
    Some(Loc { path, line, character })
}

/// One protocol range, in the coordinates everything here is written in.
pub(super) fn parse_span(range: &Value) -> Option<Span> {
    let ((line, character), (end_line, end_character)) = (point(range.get("start")?), point(range.get("end")?));
    Some(Span { line, character, end_line, end_character })
}

fn point(at: &Value) -> (usize, usize) {
    let number = |field: &str| number(at, field).unwrap_or(0);
    (number("line"), number("character"))
}

/// A list of `TextEdit`s for one file.
///
/// Sorted by where they start, which is not how servers send them — several
/// answer a rename bottom-up because that is the order the edits apply in on a
/// naive client. This one applies them itself and needs to know they do not
/// overlap, and both of those are questions about a sorted list.
pub(super) fn parse_edits(value: &Value) -> Vec<(Span, String)> {
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    let mut out: Vec<(Span, String)> = items
        .iter()
        .filter_map(|item| {
            let span = parse_span(item.get("range")?)?;
            Some((span, written_by(item).0))
        })
        .collect();
    out.sort_by_key(|(span, _)| (span.line, span.character));
    out
}

/// What an edit writes, and the places to type it names, where it is a snippet:
/// the protocol's own, or rust-analyzer's from before there was one.
fn written_by(edit: &Value) -> (String, Vec<(usize, usize)>) {
    let text = |at: &str| edit.pointer(at).and_then(Value::as_str);
    match (text("/snippet/value"), text("/newText")) {
        (Some(snippet), _) => flatten(snippet),
        (_, Some(snippet)) if edit.get("insertTextFormat").and_then(Value::as_u64) == Some(2) => flatten(snippet),
        (_, plain) => (plain.unwrap_or_default().to_string(), Vec::new()),
    }
}

/// The first place to type an offer names, of those in its edits.
pub(super) fn parse_stop(offer: &Value) -> Option<Stop> {
    let changes = offer.pointer("/edit/documentChanges")?.as_array()?;
    let named = command_of(offer).and_then(|command| command.get("command")) == Some(&json!(NAME_IT));
    changes.iter().find_map(|change| {
        let path = change.pointer("/textDocument/uri").and_then(Value::as_str).and_then(uri_to_path)?;
        change.get("edits")?.as_array()?.iter().find_map(|edit| {
            let (text, stops) = written_by(edit);
            Some(Stop { path: path.clone(), span: parse_span(edit.get("range")?)?, text, run: *stops.first()?, named })
        })
    })
}

/// A `WorkspaceEdit`, in either of the two shapes the protocol has for one.
///
/// `changes` is a map of uri to edits and says nothing about order;
/// `documentChanges` is a list, may carry the version each file was computed
/// against, and is the only one that can move a file. Both come out as the
/// same list — the state applies it the same way either way, and a client that
/// understood only the older shape would silently drop the file move that
/// makes renaming a Rust module work.
pub(super) fn parse_workspace_edit(edit: &Value) -> Vec<Fix> {
    let mut out = Vec::new();
    let ordered = edit.get("documentChanges").and_then(Value::as_array);
    if let Some(changes) = ordered.filter(|changes| !changes.is_empty()) {
        for change in changes {
            let path = |at: &str| change.pointer(at).and_then(Value::as_str).and_then(uri_to_path);
            match change.get("kind").and_then(|k| k.as_str()) {
                Some("rename") => {
                    if let (Some(from), Some(to)) = (path("/oldUri"), path("/newUri")) {
                        out.push(Fix::Moved { from, to });
                    }
                }
                Some("create") => out.extend(path("/uri").map(|path| Fix::Create { path, edits: Vec::new() })),
                Some("delete") => out.extend(path("/uri").map(Fix::Delete)),
                // No `kind` is a `TextDocumentEdit`: the file it is about is
                // inside, and its version is the server saying which text it
                // computed against.
                _ => {
                    let version = change.pointer("/textDocument/version").and_then(Value::as_u64);
                    let edits = change.get("edits").map(parse_edits).unwrap_or_default();
                    if let (Some(path), false) = (path("/textDocument/uri"), edits.is_empty()) {
                        out.push(Fix::Edit { path, version, edits });
                    }
                }
            }
        }
        return out;
    }
    if let Some(changes) = edit.get("changes").and_then(|c| c.as_object()) {
        for (uri, edits) in changes {
            let Some(path) = uri_to_path(uri) else { continue };
            let edits = parse_edits(edits);
            if !edits.is_empty() {
                out.push(Fix::Edit { path, version: None, edits });
            }
        }
    }
    out
}

/// What `prepareRename` said there is to rename here.
///
/// Three shapes: a bare range, a range with the text to open the field on, and
/// `{ defaultBehavior: true }` — which is the server saying "whatever word
/// your own idea of a word is". The last answers `None`, and the caller falls
/// back to exactly that.
pub(super) fn parse_naming(result: &Value) -> Option<(Span, String)> {
    if let Some(range) = result.get("range") {
        let span = parse_span(range)?;
        return Some((span, word(result, "placeholder")));
    }
    let span = parse_span(result)?;
    Some((span, String::new()))
}

/// What can be done here, as the server listed it.
///
/// The raw items go back to the supervisor to be kept: what *runs* one of
/// these is the item itself, given back untouched. This is only what the list
/// says on the screen.
pub(super) fn parse_code_actions(result: &Value, caps: &Value) -> (Vec<CodeAction>, Vec<Value>) {
    let Some(items) = result.as_array() else {
        return (Vec::new(), Vec::new());
    };
    let mut rows = Vec::new();
    let mut raw = Vec::new();
    for item in items {
        // A bare `Command` is still a row: servers that predate code action
        // literals answer with them, and one of them is "organize imports".
        let title = word(item, "title").trim().to_string();
        if title.is_empty() {
            continue;
        }
        // Nothing but a command that only some other editor has.
        let more = ["edit", "data"].iter().any(|field| given(item, field).is_some());
        if !more && command_of(item).is_some_and(|command| !can_run(command, caps)) {
            continue;
        }
        rows.push(CodeAction {
            title,
            kind: word(item, "kind"),
            preferred: item
                .get("isPreferred")
                .and_then(|p| p.as_bool())
                .unwrap_or(false),
            disabled: item
                .get("disabled")
                .and_then(|d| d.get("reason"))
                .and_then(|r| r.as_str())
                .map(str::to_string),
        });
        raw.push(item.clone());
    }
    (rows, raw)
}

/// The command an offer runs, which may be the whole of the offer.
pub(super) fn command_of(item: &Value) -> Option<&Value> {
    let command = given(item, "command")?;
    Some(if command.is_object() { command } else { item })
}

/// Whether a command is one the server runs, or one there is a way to do here:
/// what a server names besides is for the editor it was written with.
pub(super) fn can_run(command: &Value, caps: &Value) -> bool {
    let runs = caps.pointer("/executeCommandProvider/commands").and_then(Value::as_array);
    let name = command.get("command");
    name.is_some_and(|name| runs.is_some_and(|runs| runs.contains(name))) || places_shown(command).is_some_and(|places| !places.is_empty())
}

/// The lenses a pick can do something about, as offers. One naming a command of
/// some other editor's is a row that would do nothing.
pub(super) fn parse_lenses(lenses: &[Value], caps: &Value) -> (Vec<CodeAction>, Vec<Value>) {
    let mut rows = Vec::new();
    let mut raw = Vec::new();
    for lens in lenses {
        let Some(command) = lens.get("command") else { continue };
        let Some(title) = command.get("title").and_then(Value::as_str) else { continue };
        let Some(span) = lens.get("range").and_then(parse_span) else { continue };
        if !can_run(command, caps) {
            continue;
        }
        rows.push(CodeAction {
            title: title.trim().to_string(),
            kind: format!("line {}", span.line + 1),
            preferred: false,
            disabled: None,
        });
        raw.push(command.clone());
    }
    (rows, raw)
}

/// The places a command would have an editor list. Every server spells it after
/// its own editor, `editor.action.showReferences` or `rust-analyzer.showReferences`,
/// and all of them hand over the same: a file, a place in it, and the list.
pub(super) fn places_shown(command: &Value) -> Option<Vec<Loc>> {
    let name = command.get("command")?.as_str()?;
    name.ends_with("howReferences").then(|| command.pointer("/arguments/2").map(parse_locations).unwrap_or_default())
}

/// What a completion is: its signature, then what is said about it.
pub(super) fn parse_described(row: &Value) -> Option<String> {
    let detail = row.get("detail").and_then(Value::as_str).map(str::trim).filter(|detail| !detail.is_empty());
    let prose = match row.get("documentation") {
        Some(Value::String(prose)) => prose.clone(),
        Some(markup) => markup_text(markup),
        None => String::new(),
    };
    let detail = detail.map(|detail| format!("```\n{detail}\n```"));
    let said: Vec<String> = detail.into_iter().chain(Some(prose.trim().to_string()).filter(|prose| !prose.is_empty())).collect();
    (!said.is_empty()).then(|| said.join("\n\n"))
}

/// `SelectionRange[]`: every link of every chain, once.
pub(super) fn parse_holding(result: &Value) -> Vec<Span> {
    let mut out = Vec::new();
    for first in result.as_array().into_iter().flatten() {
        let mut at = Some(first);
        while let Some(link) = at {
            out.extend(link.get("range").and_then(parse_span));
            at = link.get("parent").filter(|parent| parent.is_object());
        }
    }
    out.sort_by_key(|span| (span.line, span.character, span.end_line, span.end_character));
    out.dedup();
    out
}

/// `FoldingRange[]`, of which only the lines are read.
pub(super) fn parse_blocks(result: &Value) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = result
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| Some((number(item, "startLine")?, number(item, "endLine")?)))
        .filter(|(head, end)| end > head)
        .collect();
    out.sort_by_key(|&(head, end)| (head, std::cmp::Reverse(end)));
    // One arrow a line: the widest of those starting together.
    out.dedup_by_key(|&mut (head, _)| head);
    out
}

/// `ColorInformation[]`, whose channels run from nothing to one.
pub(super) fn parse_colors(result: &Value) -> Vec<(Span, [u8; 4])> {
    let mut out: Vec<(Span, [u8; 4])> = result
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let color = item.get("color")?;
            let channel = |name: &str| Some((color.get(name)?.as_f64()?.clamp(0.0, 1.0) * 255.0).round() as u8);
            let rgba = [channel("red")?, channel("green")?, channel("blue")?, channel("alpha")?];
            Some((parse_span(item.get("range")?)?, rgba))
        })
        .collect();
    out.sort_by_key(|(span, _)| (span.line, span.character));
    out
}

/// `ColorPresentation[]`: the text each would leave there.
pub(super) fn parse_spellings(result: &Value) -> Vec<String> {
    let text = |item: &Value| item.pointer("/textEdit/newText").or(item.get("label")).and_then(Value::as_str).map(str::to_string);
    result.as_array().into_iter().flatten().filter_map(text).collect()
}

/// Where in what a server can do each method it may announce late is said, for
/// the ones this client asks. Anything else it registers is not ours to use.
pub(super) fn provider_of(method: &str) -> Option<&'static [&'static str]> {
    Some(match method {
        "textDocument/hover" => &["hoverProvider"],
        "textDocument/definition" => &["definitionProvider"],
        "textDocument/typeDefinition" => &["typeDefinitionProvider"],
        "textDocument/implementation" => &["implementationProvider"],
        "textDocument/declaration" => &["declarationProvider"],
        "textDocument/references" => &["referencesProvider"],
        "textDocument/documentSymbol" => &["documentSymbolProvider"],
        "workspace/symbol" => &["workspaceSymbolProvider"],
        "textDocument/documentHighlight" => &["documentHighlightProvider"],
        "textDocument/completion" => &["completionProvider"],
        "textDocument/signatureHelp" => &["signatureHelpProvider"],
        "textDocument/rename" => &["renameProvider"],
        "textDocument/codeAction" => &["codeActionProvider"],
        "textDocument/formatting" => &["documentFormattingProvider"],
        "textDocument/rangeFormatting" => &["documentRangeFormattingProvider"],
        "textDocument/onTypeFormatting" => &["documentOnTypeFormattingProvider"],
        "workspace/executeCommand" => &["executeCommandProvider"],
        "textDocument/inlayHint" => &["inlayHintProvider"],
        "textDocument/semanticTokens" => &["semanticTokensProvider"],
        "textDocument/diagnostic" => &["diagnosticProvider"],
        "textDocument/prepareCallHierarchy" => &["callHierarchyProvider"],
        "textDocument/prepareTypeHierarchy" => &["typeHierarchyProvider"],
        "textDocument/codeLens" => &["codeLensProvider"],
        "textDocument/documentLink" => &["documentLinkProvider"],
        "textDocument/selectionRange" => &["selectionRangeProvider"],
        "textDocument/foldingRange" => &["foldingRangeProvider"],
        "textDocument/documentColor" => &["colorProvider"],
        "workspace/willRenameFiles" => &["workspace", "fileOperations", "willRename"],
        "workspace/didRenameFiles" => &["workspace", "fileOperations", "didRename"],
        "workspace/didCreateFiles" => &["workspace", "fileOperations", "didCreate"],
        "workspace/willDeleteFiles" => &["workspace", "fileOperations", "willDelete"],
        "workspace/didDeleteFiles" => &["workspace", "fileOperations", "didDelete"],
        _ => return None,
    })
}

/// Something a server announced after it had started.
pub(super) struct Registration {
    pub(super) id: String,
    method: String,
    options: Value,
}

/// A `client/registerCapability`'s, all of them.
pub(super) fn parse_registrations(params: &Value) -> Vec<Registration> {
    let items = params.get("registrations").and_then(Value::as_array);
    items
        .into_iter()
        .flatten()
        .map(|item| Registration {
            id: word(item, "id"),
            method: word(item, "method"),
            options: item.get("registerOptions").cloned().unwrap_or(Value::Null),
        })
        .collect()
}

/// The ids a `client/unregisterCapability` takes back. The misspelling is the
/// protocol's.
pub(super) fn parse_unregistrations(params: &Value) -> Vec<String> {
    let items = params.get("unregisterations").and_then(Value::as_array);
    items.into_iter().flatten().filter_map(|item| Some(item.get("id")?.as_str()?.to_string())).collect()
}

/// What a server can do: what it said when it started, and what it has
/// announced since on top.
pub(super) fn capable_of(said: &Value, since: &[Registration]) -> Value {
    let mut caps = said.clone();
    for registration in since {
        let Some(place) = provider_of(&registration.method) else { continue };
        let mut at = &mut caps;
        for field in place {
            if !at.is_object() {
                *at = json!({});
            }
            at = &mut at[*field];
        }
        match (at.as_object_mut(), &registration.options) {
            // Registered once for each language, it is all of them together.
            (Some(known), Value::Object(more)) => {
                for (field, value) in more {
                    match (known.get_mut(field), value) {
                        (Some(Value::Array(had)), Value::Array(more)) => {
                            let new: Vec<Value> = more.iter().filter(|item| !had.contains(item)).cloned().collect();
                            had.extend(new);
                        }
                        _ => {
                            known.insert(field.clone(), value.clone());
                        }
                    }
                }
            }
            (Some(_), _) => {}
            (None, Value::Object(options)) => *at = Value::Object(options.clone()),
            (None, _) => *at = Value::Bool(true),
        }
    }
    caps
}

/// The part of that somebody typing or saving is served by.
pub(super) fn abilities_of(caps: &Value) -> Abilities {
    let says = |at: &str| says(caps, at);
    let characters = |at: &str| characters(caps.pointer(at).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str));
    let typing = "/documentOnTypeFormattingProvider";
    let first = caps.pointer(&format!("{typing}/firstTriggerCharacter")).and_then(|text| text.as_str()?.chars().next_back());
    // One that lists the kinds it offers has said which it does not.
    let offers = |kind: Ask| {
        let kinds = caps.pointer("/codeActionProvider/codeActionKinds").and_then(Value::as_array);
        let related = |listed: &str| kind.only().is_some_and(|only| only.starts_with(listed) || listed.starts_with(only));
        says("/codeActionProvider") && kinds.is_none_or(|kinds| kinds.iter().filter_map(Value::as_str).any(related))
    };
    Abilities {
        complete: characters("/completionProvider/triggerCharacters"),
        commit: characters("/completionProvider/allCommitCharacters"),
        signature: characters("/signatureHelpProvider/triggerCharacters"),
        typed: first.into_iter().chain(characters(&format!("{typing}/moreTriggerCharacter"))).collect(),
        will_save: says("/textDocumentSync/willSave"),
        before_save: says("/textDocumentSync/willSaveWaitUntil"),
        organize_imports: offers(Ask::OrganizeImports),
        fix_all: offers(Ask::FixAll),
        widen: says("/selectionRangeProvider"),
        blocks: says("/foldingRangeProvider"),
        colors: says("/colorProvider"),
        next: ASKED_NEXT
            .into_iter()
            .filter(|kind| provider_of(kind.method(&Detail::None)).is_some_and(|at| says(&format!("/{}", at.join("/")))))
            .collect(),
        declines: super::IN_MENUS
            .into_iter()
            .filter(|&kind| match kind {
                // A server that does not say what the name is can still rename it.
                Ask::Naming => !provides(caps, Ask::Rename, &Detail::None),
                kind if kind.only().is_some() => !offers(kind),
                kind => !provides(caps, kind, &Detail::None),
            })
            .collect(),
        answers: super::ASKABLE
            .into_iter()
            .filter(|&kind| match kind {
                Ask::Naming => says("/renameProvider"),
                Ask::Tokens => says("/semanticTokensProvider"),
                kind if kind.only().is_some() => offers(kind),
                kind => provider_of(kind.method(&Detail::None)).is_some_and(|at| says(&format!("/{}", at.join("/")))),
            })
            .collect(),
        // Which server it is says this as well (`sweep::way`).
        check: false,
    }
}

/// Whether a server asked to hear of this being done to this file. What is a
/// folder is not known here: a name with no extension may be one, and any may
/// where it is only a question, which can be answered with nothing.
pub(super) fn hears_of(caps: &Value, operation: &str, path: &Path) -> bool {
    let filters = caps.pointer("/workspace/fileOperations").and_then(|all| all.get(operation)?.get("filters")?.as_array());
    filters.into_iter().flatten().any(|filter| {
        let said = |at: &str| filter.pointer(at).and_then(Value::as_str);
        let Some(glob) = said("/pattern/glob") else { return false };
        let ignores_case = filter.pointer("/pattern/options/ignoreCase") == Some(&Value::Bool(true));
        said("/scheme").is_none_or(|scheme| scheme == "file")
            && (said("/pattern/matches") != Some("folder") || path.extension().is_none() || operation.starts_with("will"))
            && globset::GlobBuilder::new(glob)
                .literal_separator(true)
                .case_insensitive(ignores_case)
                .build()
                .is_ok_and(|glob| glob.compile_matcher().is_match(path))
    })
}

/// The call the caret is inside, and which argument it is at.
///
/// The active parameter is a run of the signature's own label, which the
/// protocol says in either of two ways: a pair of UTF-16 offsets into the
/// label, or the parameter's text to be found in it. Both come out as a run of
/// *chars*, because what reads it next is a string this side owns.
pub(super) fn parse_signature(result: &Value) -> Option<Overloads> {
    let signatures = result.get("signatures")?.as_array()?;
    let shown = signatures.get(result.get("activeSignature").and_then(Value::as_u64).unwrap_or(0) as usize).or(signatures.last())?;
    let shown = parse_overload(shown, result)?;
    let all: Vec<Signature> = signatures.iter().filter_map(|signature| parse_overload(signature, result)).collect();
    let shown = all.iter().position(|signature| *signature == shown)?;
    Some(Overloads { all, shown })
}

/// One of them, with the argument `result` says the caret is at.
fn parse_overload(signature: &Value, result: &Value) -> Option<Signature> {
    let label = signature.get("label")?.as_str()?.to_string();
    let parameters = signature
        .get("parameters")
        .and_then(|p| p.as_array())
        .cloned()
        .unwrap_or_default();
    // The signature's own idea of which argument is active beats the reply's,
    // which is what the protocol says and what an overloaded call needs.
    let active = given(signature, "activeParameter")
        .or_else(|| result.get("activeParameter"))
        .and_then(|i| i.as_u64())
        .map(|i| i as usize);
    let parameter = active.and_then(|i| parameters.get(i));
    let run = parameter.and_then(|p| p.get("label")).and_then(|label_value| {
        match label_value {
            // A pair of UTF-16 offsets into the label. Turned into chars by
            // counting through the label once, which is a line.
            Value::Array(pair) => {
                let (from, to) = (pair.first()?.as_u64()? as usize, pair.get(1)?.as_u64()? as usize);
                let mut chars = (0usize, 0usize);
                let mut units = 0usize;
                for (n, c) in label.chars().enumerate() {
                    if units == from {
                        chars.0 = n;
                    }
                    if units == to {
                        chars.1 = n;
                        break;
                    }
                    units += c.len_utf16();
                    chars.1 = n + 1;
                }
                (chars.0 < chars.1).then_some(chars)
            }
            // Or the text itself, to be found in the label.
            Value::String(text) => {
                // Past the parameters before it: the `a` of `map(a)` is not
                // the one in the name.
                let before = parameters.iter().take(active?).filter_map(|p| p.get("label")?.as_str());
                let open = label.find('(').map_or(0, |at| at + 1);
                let from = before.fold(open, |from, name| label[from..].find(name).map_or(from, |at| from + at + name.len()));
                let at = label[from..].find(text.as_str()).map(|at| from + at).or_else(|| label.find(text.as_str()))?;
                let from = label[..at].chars().count();
                Some((from, from + text.chars().count()))
            }
            _ => None,
        }
    });
    // What is said about the argument, or about the signature when nothing is
    // said about the argument: a call with no per-parameter documentation
    // still has a sentence above it worth reading.
    let said = |of: &Value| of.get("documentation").map(markup_text).filter(|doc| !doc.trim().is_empty());
    let doc = parameter.and_then(said).or_else(|| said(signature)).unwrap_or_default();
    Some(Signature {
        label,
        active: run,
        doc,
    })
}

/// A `string | MarkupContent`, as the string in it.
fn written(value: &Value) -> Option<&str> {
    value.as_str().or_else(|| value.get("value")?.as_str())
}

/// The same, as markdown.
pub(super) fn markup_text(value: &Value) -> String {
    let text = written(value).unwrap_or_default();
    match value.get("kind").and_then(|kind| kind.as_str()) {
        Some("plaintext") => crate::syntax::markdown::as_written(text),
        _ => text.to_string(),
    }
}

/// What `workspace/symbol` answered: a name and where it is written, in the
/// order the server ranked them.
///
/// Both shapes the protocol allows — a `SymbolInformation` with a whole
/// `location`, and a `WorkspaceSymbol` whose location may be a bare `uri` with
/// no range, which is the server saying "ask me to resolve it". A bare one is
/// kept, pointing at the top of the file: the caller is chasing a *name* and
/// the file it is declared in is most of the answer.
pub(super) fn parse_named(result: &Value) -> Vec<super::Declared> {
    let Some(items) = result.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let Some(name) = item.get("name").and_then(|n| n.as_str()) else {
            continue;
        };
        let Some(location) = item.get("location") else { continue };
        let Some(loc) = place_in(location.get("uri"), location.get("range")) else { continue };
        out.push(super::Declared { name: name.to_string(), kind: kind_of(item), container: word(item, "containerName"), loc });
    }
    out
}

/// The second answer of a call or type hierarchy: a row per place something
/// calls from, else per thing called or type, where that is declared.
pub(super) fn parse_related(result: &Value, kind: Ask) -> Vec<super::Declared> {
    let mut out = Vec::new();
    for entry in result.as_array().into_iter().flatten() {
        let item = match kind {
            Ask::Callers => entry.get("from"),
            Ask::Callees => entry.get("to"),
            _ => Some(entry),
        };
        let Some(item) = item else { continue };
        let Some(name) = item.get("name").and_then(Value::as_str) else { continue };
        let Some(path) = item.get("uri").and_then(Value::as_str).and_then(uri_to_path) else { continue };
        // `fromRanges` are places in the caller, whichever way round was asked.
        let calls = entry.get("fromRanges").filter(|_| kind == Ask::Callers).map(parse_ranges).unwrap_or_default();
        let places = match calls.is_empty() {
            true => given(item, "selectionRange").or_else(|| item.get("range")).and_then(parse_span).into_iter().collect(),
            false => calls,
        };
        out.extend(places.into_iter().map(|span| super::Declared {
            name: name.to_string(),
            kind: kind_of(item),
            container: word(item, "detail"),
            loc: Loc { path: path.clone(), line: span.line, character: span.character },
        }));
    }
    out
}

/// The link written over a character, of a file's links.
pub(super) fn link_at(links: &Value, line: usize, character: usize) -> Option<&Value> {
    let at = Span { line, character, end_line: line, end_character: character };
    links.as_array()?.iter().find(|link| link.get("range").is_some_and(|range| overlaps(range, &at)))
}

/// Whether a uri is one for the browser.
pub(super) fn is_page(uri: &str) -> bool {
    uri.starts_with("https://") || uri.starts_with("http://")
}

/// Places a file at a time, the files in the order the server came to them, and
/// down each: TypeScript goes back to a file by way of another.
pub(super) fn by_file(mut places: Vec<Loc>) -> Vec<Loc> {
    let mut files: HashMap<PathBuf, usize> = HashMap::new();
    for place in &places {
        let next = files.len();
        files.entry(place.path.clone()).or_insert(next);
    }
    places.sort_by_key(|place| (files.get(&place.path).copied(), place.line, place.character));
    places.dedup();
    places
}

/// `Location`, `Location[]` or `LocationLink[]` — one list of places either way.
pub(super) fn parse_locations(result: &Value) -> Vec<Loc> {
    // A LocationLink spells its target differently; prefer the selection range,
    // which is the name rather than the whole body.
    let one = |value: &Value| match given(value, "targetUri") {
        Some(uri) => place_in(Some(uri), given(value, "targetSelectionRange").or_else(|| given(value, "targetRange"))),
        None => place_in(value.get("uri"), value.get("range")),
    };
    match result {
        Value::Array(items) => items.iter().filter_map(one).collect(),
        other => one(other).into_iter().collect(),
    }
}

pub(super) fn parse_diagnostics(params: &Value) -> Option<(PathBuf, Option<u64>, Vec<Diagnostic>)> {
    let path = params.get("uri")?.as_str().and_then(uri_to_path)?;
    // Which version of the file this is an opinion about, when the server says
    // — it is the one thing that tells an answer about the text on screen from
    // an answer about text that has been typed over since.
    let version = params.get("version").and_then(|v| v.as_u64());
    Some((path, version, diagnostics_of(params.get("diagnostics")?.as_array()?)))
}

/// Complaints as a server writes them, into ours. One that cannot be read
/// loses itself and no other.
pub(super) fn diagnostics_of(raw: &[Value]) -> Vec<Diagnostic> {
    let mut out: Vec<Diagnostic> = raw
        .iter()
        .filter_map(|item| {
            let span = parse_span(item.get("range")?)?;
            let tagged = |tag: u64| {
                item.get("tags").and_then(Value::as_array).is_some_and(|tags| tags.iter().any(|t| t.as_u64() == Some(tag)))
            };
            Some(Diagnostic {
                by: Default::default(),
                said: Default::default(),
                line: span.line,
                start_u16: span.character,
                end_line: span.end_line,
                end_u16: span.end_character,
                severity: match item.get("severity").and_then(|s| s.as_u64()).unwrap_or(1) {
                    1 => Severity::Error,
                    2 => Severity::Warning,
                    3 => Severity::Info,
                    _ => Severity::Hint,
                },
                // A plain string, or markup where a server went ahead of the
                // protocol.
                message: item.get("message").and_then(written).unwrap_or_default().to_string(),
                source: said_by(item),
                page: item.pointer("/codeDescription/href").and_then(Value::as_str).filter(|page| is_page(page)).map(str::to_string),
                unused: tagged(1),
                deprecated: tagged(2),
                related: item
                    .get("relatedInformation")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|related| {
                        let place = parse_locations(related.get("location")?).pop()?;
                        Some((place, word(related, "message")))
                    })
                    .collect(),
            })
        })
        .collect();
    sort_diagnostics(&mut out);
    out
}

/// Who complains, and the name it has for this: `rustc E0308`, which is what
/// somebody looks up, or writes down to have it left alone.
fn said_by(item: &Value) -> Option<String> {
    let code = match item.get("code") {
        Some(Value::String(code)) => code.clone(),
        Some(Value::Number(code)) => code.to_string(),
        _ => String::new(),
    };
    let source = item.get("source").and_then(Value::as_str).unwrap_or_default();
    let said = format!("{} {}", source.trim(), code.trim());
    Some(said.trim().to_string()).filter(|said| !said.is_empty())
}

/// Sorted here, on the worker, because everything that reads them wants them
/// in this order: the gutter marks are the ones in the span of lines on
/// screen, found by binary search, and "the next problem after the caret" is
/// the one after the caret's line. Severity last, so the worst at a place is
/// the first of them.
pub(super) fn sort_diagnostics(items: &mut [Diagnostic]) {
    items.sort_by_key(|d| (d.line, d.start_u16, d.severity));
}

pub use crate::state::paths::file_url as file_uri;

pub(super) use crate::state::paths::of_uri as uri_to_path;

/// `WorkspaceFolder[]` for a server rooted here.
pub(super) fn workspace_folders(root: &Path) -> Value {
    serde_json::json!([{
        "uri": file_uri(root),
        "name": root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
    }])
}
