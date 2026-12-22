//! Code a language server says about something: a declaration with no body, a
//! field without its struct, a call with a word in brackets before it. How it
//! is broken to a width, and what a grammar has to be told to read it as what
//! it is.

use super::Language;

/// The narrowest code is broken to, whatever was asked.
const MIN_WIDTH: usize = 16;
/// How far what is inside a broken bracket is moved in.
const STEP: usize = 4;

/// Break one line of code to `width` columns.
///
/// At its brackets, the way a formatter would: the widest group is opened, what
/// it holds goes a line each, and whatever is still too wide is opened in turn.
/// Where there is no bracket to open, after the last space or comma that fits.
pub fn broken(line: &str, width: usize, language: Language) -> Vec<String> {
    let width = width.max(MIN_WIDTH);
    if line.chars().count() <= width {
        return vec![line.trim_end().to_string()];
    }
    let chars: Vec<char> = line.trim_end().chars().collect();
    let indent = chars.iter().take_while(|c| c.is_whitespace()).count();
    let leader = comment_leader(language);
    let rest: String = chars[indent..].iter().collect();
    // A comment is prose: the box breaks it, and it stays a comment.
    if leader.is_some_and(|leader| rest.starts_with(leader)) {
        return vec![line.trim_end().to_string()];
    }
    let mut out = Vec::new();
    // One at the end of a line of code goes above it.
    if let Some(leader) = leader
        && let Some(at) = comment_at(&chars[indent..], leader, language)
    {
        out.push(put(indent, &chars[indent + at..]));
        open(trimmed(&chars[indent..indent + at]), indent, width, language, &mut out);
        return out;
    }
    open(&chars[indent..], indent, width, language, &mut out);
    out
}

fn comment_leader(language: Language) -> Option<&'static str> {
    match language {
        Language::Python | Language::Bash | Language::Ruby | Language::Yaml | Language::Toml => Some("#"),
        Language::Lua => Some("--"),
        Language::Markdown | Language::Html | Language::Css | Language::Json | Language::PlainText => None,
        _ => Some("//"),
    }
}

/// Where a comment after the code of a line starts: outside any string, with
/// a space before it.
fn comment_at(code: &[char], leader: &str, language: Language) -> Option<usize> {
    let leader: Vec<char> = leader.chars().collect();
    let mut at = 0;
    while at < code.len() {
        if at > 0 && code[at - 1] == ' ' && code[at..].starts_with(&leader) {
            return Some(at);
        }
        at = past_string(code, at, language).unwrap_or(at + 1);
    }
    None
}

/// Where the string opening at `at` ends, `None` when none does.
fn past_string(code: &[char], at: usize, language: Language) -> Option<usize> {
    let quote = code[at];
    // `'a` is a lifetime.
    if !matches!(quote, '"' | '\'' | '`') || (quote == '\'' && language == Language::Rust) {
        return None;
    }
    let mut end = at + 1;
    while end < code.len() {
        match code[end] {
            '\\' => end += 1,
            c if c == quote => return Some(end + 1),
            _ => {}
        }
        end += 1;
    }
    None
}

/// The pairs of brackets no other pair is around, by where each opens and closes.
/// One with no partner is not a bracket: `a < b`, or the half a break left.
fn groups(code: &[char], language: Language) -> Vec<(usize, usize)> {
    let mut opened: Vec<usize> = Vec::new();
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    let mut at = 0;
    while at < code.len() {
        if let Some(end) = past_string(code, at, language) {
            at = end;
            continue;
        }
        let before = at.checked_sub(1).map(|i| code[i]);
        match code[at] {
            '(' | '[' | '{' => opened.push(at),
            // One that hugs a name holds types; any other compares.
            '<' if before.is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | ':' | '$'))
                && code.get(at + 1).is_some_and(|c| !c.is_whitespace() && *c != '=') =>
            {
                opened.push(at)
            }
            '>' if !matches!(before, Some('-' | '=')) && opened.last().is_some_and(|&o| code[o] == '<') => {
                pairs.extend(opened.pop().map(|open| (open, at)));
            }
            close @ (')' | ']' | '}') => {
                let open = match close {
                    ')' => '(',
                    ']' => '[',
                    _ => '{',
                };
                if let Some(from) = opened.iter().rposition(|&o| code[o] == open) {
                    pairs.push((opened[from], at));
                    opened.truncate(from);
                }
            }
            _ => {}
        }
        at += 1;
    }
    pairs.sort_unstable();
    let mut end = 0;
    pairs.retain(|&(from, to)| {
        let outer = from >= end;
        if outer {
            end = to;
        }
        outer
    });
    pairs
}

fn trimmed(code: &[char]) -> &[char] {
    let from = code.iter().take_while(|c| c.is_whitespace()).count();
    let to = code.len() - code[from..].iter().rev().take_while(|c| c.is_whitespace()).count();
    &code[from..to]
}

/// Put `code` down at `indent`, opening its widest bracket when it does not fit.
fn open(code: &[char], indent: usize, width: usize, language: Language, out: &mut Vec<String>) {
    let code = trimmed(code);
    if code.is_empty() {
        return;
    }
    if indent + code.len() <= width {
        out.push(put(indent, code));
        return;
    }
    let widest = groups(code, language)
        .into_iter()
        .filter(|&(from, to)| !trimmed(&code[from + 1..to]).is_empty() && !(from == 0 && is_tag(&code[..=to])))
        // The first of two as wide: the arguments, before what they return.
        .max_by_key(|&(from, to)| (to - from, std::cmp::Reverse(from)));
    let Some((from, to)) = widest.filter(|(from, to)| to - from > STEP) else {
        flow(code, indent, width, out);
        return;
    };
    open(&code[..=from], indent, width, language, out);
    let inside = &code[from + 1..to];
    let nested = groups(inside, language);
    let mut start = 0;
    let mut at = 0;
    while at < inside.len() {
        if let Some(&(_, end)) = nested.iter().find(|(from, _)| *from == at) {
            at = end + 1;
            continue;
        }
        if let Some(end) = past_string(inside, at, language) {
            at = end;
            continue;
        }
        if inside[at] == ',' || (inside[at] == ';' && code[from] == '{') {
            open(&inside[start..=at], indent + STEP, width, language, out);
            start = at + 1;
        }
        at += 1;
    }
    open(&inside[start..], indent + STEP, width, language, out);
    open(&code[to..], indent, width, language, out);
}

/// Code put down a line after another, broken after the last space or comma
/// that fits. A word wider than the line is cut.
fn flow(code: &[char], indent: usize, width: usize, out: &mut Vec<String>) {
    let mut rest = code;
    let mut lead = indent;
    while !rest.is_empty() {
        let room = width.saturating_sub(lead).max(8);
        let cut = match rest.len() <= room {
            true => rest.len(),
            false => (1..=room).rev().find(|k| matches!(rest[k - 1], ' ' | ',')).unwrap_or(room),
        };
        out.push(put(lead, &rest[..cut]));
        rest = trimmed(&rest[cut..]);
        lead = indent + STEP;
    }
}

fn put(indent: usize, code: &[char]) -> String {
    let mut out = " ".repeat(indent);
    out.extend(code);
    out.truncate(out.trim_end().len());
    out
}

/// `…: void (+1 overload)` -> the declaration, and the note a server put after
/// it. `None` for anything else that happens to end in a bracket: only a group
/// opened by `(+` and closed at the very end, with no brackets of its own
/// inside, is one of these.
pub fn split_note(code: &str) -> (&str, Option<&str>) {
    let trimmed = code.trim_end();
    let Some(open) = trimmed.rfind("(+") else {
        return (code, None);
    };
    let note = &trimmed[open..];
    if !note.ends_with(')') || note[1..note.len() - 1].contains(['(', ')']) {
        return (code, None);
    }
    let before = trimmed[..open].trim_end();
    if before.is_empty() {
        return (code, None);
    }
    (before, Some(note))
}

/// Whether `line` starts a declaration of its own under `above`: a server names
/// the trait or the impl on a line before the method, and opens neither.
pub fn starts_over(above: &str, line: &str, language: Language) -> bool {
    let header = above.strip_prefix("pub ").unwrap_or(above);
    language == Language::Rust
        && !above.ends_with(['{', ',', '('])
        && ["impl", "trait ", "unsafe trait "].iter().any(|word| header.starts_with(word))
        && ["pub", "fn ", "const ", "unsafe ", "async ", "type "].iter().any(|word| line.starts_with(word))
}

/// `(method)`, `(local var)`: what a server writes before a declaration to say
/// what kind it is. A word or two, never an expression.
fn is_tag(code: &[char]) -> bool {
    code.len() > 2 && code[1..code.len() - 1].iter().all(|c| c.is_alphabetic() || *c == ' ')
}

/// What a grammar is given to read a server's code as the thing it is.
#[derive(Default, Debug, PartialEq)]
pub struct Reading {
    /// The first line as the grammar should have it, column for column: a tag
    /// it would take for an expression is the keyword it stands for.
    pub shadow: Option<String>,
    /// A line read before the first one, for what is only itself inside
    /// something: a field, a variant.
    pub prelude: Option<&'static str>,
    /// What the shadow covered, by columns and what each is.
    pub covered: Vec<(usize, usize, &'static str)>,
}

/// How to read a block whose first line is `first`.
pub fn reading(first: &str, language: Language) -> Reading {
    match language {
        Language::TypeScript | Language::Tsx | Language::JavaScript => script(first),
        Language::Python => python(first),
        Language::Rust => Reading { prelude: rust(first), ..Reading::default() },
        _ => Reading::default(),
    }
}

/// The tag a line opens with, and the column after it and its space.
fn tag_of(chars: &[char]) -> Option<(String, usize)> {
    let close = chars.iter().position(|c| *c == ')')?;
    (chars[0] == '(' && is_tag(&chars[..=close])).then(|| {
        let spaces = chars[close + 1..].iter().take_while(|c| **c == ' ').count();
        (chars[1..close].iter().collect(), close + 1 + spaces)
    })
}

/// What a server's own words among the code are.
pub const TAG: &str = "comment";
const QUALIFIER: &str = "support.class";

fn covered_with(word: &str, chars: &[char], until: usize) -> String {
    let mut out = format!("{word:until$}");
    out.extend(&chars[until..]);
    out
}

fn script(first: &str) -> Reading {
    let mut chars: Vec<char> = first.chars().collect();
    let (tag, from) = match tag_of(&chars) {
        Some(found) => found,
        None if first.starts_with("constructor ") => ("constructor".to_string(), "constructor ".len()),
        None => return Reading::default(),
    };
    let word = match tag.as_str() {
        "method" | "constructor" => "function",
        "property" | "getter" | "setter" | "accessor" | "parameter" | "enum member" => "let",
        _ => "",
    };
    let mut covered = vec![(0, from.saturating_sub(1), if tag == "constructor" { "storage.type" } else { TAG })];
    let mut until = from;
    if !word.is_empty() {
        // The name is what follows the last dot before its type or arguments.
        let mut depth = 0usize;
        for (at, c) in chars.iter().enumerate().skip(from) {
            match c {
                '(' | ':' if depth == 0 => break,
                '<' | '{' | '[' | '(' => depth += 1,
                '>' | '}' | ']' | ')' => depth = depth.saturating_sub(1),
                '.' if depth == 0 => until = at + 1,
                _ => {}
            }
        }
        if until > from {
            covered.push((from, until - 1, QUALIFIER));
        }
        let name = until + chars[until..].iter().take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '$')).count();
        if name == until {
            return Reading { covered, ..Reading::default() };
        }
        // An optional one: a binding has no `?`.
        if chars.get(name) == Some(&'?') {
            chars[name] = ' ';
        }
    }
    Reading { shadow: Some(covered_with(word, &chars, until)), prelude: None, covered }
}

fn python(first: &str) -> Reading {
    let chars: Vec<char> = first.chars().collect();
    let Some((tag, from)) = tag_of(&chars) else {
        return Reading::default();
    };
    let word = match tag.as_str() {
        "class" => "class",
        "module" => "import",
        _ => "",
    };
    Reading {
        shadow: Some(covered_with(word, &chars, from)),
        prelude: None,
        covered: vec![(0, from.saturating_sub(1), TAG)],
    }
}

fn rust(first: &str) -> Option<&'static str> {
    let bare = first.strip_prefix("pub ").unwrap_or(first);
    let name = bare.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(bare.len());
    let rest = bare[name..].trim_start();
    if name == 0 {
        return None;
    }
    if rest.starts_with(':') && !rest.starts_with("::") {
        return Some("struct S {\n");
    }
    let variant = bare.starts_with(char::is_uppercase) && (rest.is_empty() || rest.starts_with(['(', '{', '=']));
    variant.then_some("enum E {\n")
}

/// Where the characters `from..to` of `label` are in `lines`, which are the
/// label laid out again: the same characters but for the space between them and
/// the punctuation a formatter adds. A run for each line they reach.
pub fn followed(label: &str, (from, to): (usize, usize), lines: &[String]) -> Vec<(usize, usize, usize)> {
    let laid = lines.iter().enumerate().flat_map(|(line, text)| text.chars().enumerate().map(move |(at, c)| (line, at, c)));
    let mut laid = laid.filter(|(_, _, c)| !c.is_whitespace()).peekable();
    let mut runs: Vec<(usize, usize, usize)> = Vec::new();
    for (index, wanted) in label.chars().enumerate().filter(|(_, c)| !c.is_whitespace()) {
        if index >= to {
            break;
        }
        while laid.next_if(|&(_, _, c)| c != wanted && matches!(c, ',' | ';' | '|')).is_some() {}
        let Some((line, at, _)) = laid.next_if(|&(_, _, c)| c == wanted) else {
            // One the formatter dropped, or not the same text at all.
            if matches!(wanted, ',' | ';') {
                continue;
            }
            return Vec::new();
        };
        if index < from {
            continue;
        }
        match runs.last_mut() {
            Some(run) if run.0 == line => run.2 = at + 1,
            _ => runs.push((line, at, at + 1)),
        }
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_signature_is_opened_at_its_brackets() {
        let line = "pub fn add<T>(left: T, names: &HashMap<String, Vec<Option<String>>>) -> Result<u64, Error>";
        assert_eq!(
            broken(line, 48, Language::Rust),
            [
                "pub fn add<T>(",
                "    left: T,",
                "    names: &HashMap<String, Vec<Option<String>>>",
                ") -> Result<u64, Error>",
            ]
        );
        // What is still too wide is opened in turn, and nothing is lost.
        let narrow = broken(line, 30, Language::Rust);
        assert!(narrow.iter().all(|l| l.chars().count() <= 30), "{narrow:#?}");
        let bare = |text: &str| text.split_whitespace().collect::<String>();
        assert_eq!(bare(&narrow.concat()), bare(line));
    }

    #[test]
    fn an_object_type_is_a_member_a_line() {
        assert_eq!(
            broken("(property) A.b: { first: string; second: Array<number> }", 40, Language::TypeScript),
            ["(property) A.b: {", "    first: string;", "    second: Array<number>", "}"]
        );
    }

    #[test]
    fn what_has_no_brackets_is_broken_at_its_spaces() {
        assert_eq!(broken("type T = aaaaaaaa | bbbbbbbb | cccccc", 24, Language::TypeScript), ["type T = aaaaaaaa |", "    bbbbbbbb | cccccc"]);
        // A comparison and a string hold nothing to open.
        assert!(groups(&"a < b && c > d".chars().collect::<Vec<_>>(), Language::Rust).is_empty());
        assert!(groups(&r#"x = "(a, b)""#.chars().collect::<Vec<_>>(), Language::Rust).is_empty());
    }

    #[test]
    fn an_argument_is_found_in_the_signature_laid_out() {
        let label = "fn f(a: A, b: Vec<B>) -> C";
        let from = label.find("b:").unwrap();
        let run = (from, from + "b: Vec<B>".len());
        let laid: Vec<String> = ["fn f(", "    a: A,", "    b: Vec<B>,", ") -> C"].map(String::from).into();
        assert_eq!(followed(label, run, &laid), [(2, 4, 13)]);
        assert_eq!(followed(label, run, &[label.to_string()]), [(0, run.0, run.1)]);
        assert!(followed(label, run, &["something else".to_string()]).is_empty());
    }

    #[test]
    fn a_comment_stays_a_comment() {
        assert_eq!(broken("    // one two three four", 18, Language::Rust), ["    // one two three four"]);
        assert_eq!(broken("let a = 1; // needs a word", 20, Language::Rust), ["// needs a word", "let a = 1;"]);
        assert_eq!(broken("a = 1  # needs a word", 18, Language::Python), ["# needs a word", "a = 1"]);
    }

    #[test]
    fn a_tag_is_read_as_the_keyword_it_stands_for() {
        let read = |line: &str| reading(line, Language::TypeScript);
        let method = read("(method) Array<number>.map(f: F): T");
        assert_eq!(method.shadow.as_deref(), Some("function               map(f: F): T"));
        assert_eq!(method.covered, [(0, 8, TAG), (9, 22, QUALIFIER)]);
        assert_eq!(read("(property) O.cb?: () => void").shadow.as_deref(), Some("let          cb : () => void"));
        assert_eq!(read("(alias) function f(): void").shadow.as_deref(), Some("        function f(): void"));
        assert_eq!(read("const a: B"), Reading::default());
        // Column for column, whatever the line.
        for line in ["(parameter) a: B", "constructor Foo(a: A): Foo", "(getter) Foo.bar: X", "(local var) x: Y"] {
            assert_eq!(read(line).shadow.map(|s| s.chars().count()), Some(line.chars().count()), "{line}");
        }
        assert_eq!(reading("(class) A", Language::Python).shadow.as_deref(), Some("class   A"));
    }

    #[test]
    fn a_field_and_a_variant_are_read_inside_something() {
        assert_eq!(rust("pub x: f32"), Some("struct S {\n"));
        assert_eq!(rust("Circle { radius: f32, }"), Some("enum E {\n"));
        for whole in ["std::collections::hash", "fn f()", "let a: B", "struct Point {", "impl<T> Option<T>"] {
            assert_eq!(rust(whole), None, "{whole}");
        }
    }
}
