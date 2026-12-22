//! Code a language server says about something: a declaration with no body, a
//! field without its struct, a call with a word in brackets before it. How it
//! is broken to a width, and what a grammar has to be told to read it as what
//! it is.

use pretty::RcDoc;

use super::Language;

/// The narrowest code is broken to, whatever was asked.
const MIN_WIDTH: usize = 16;
/// How far what is inside a broken bracket is moved in.
const STEP: isize = 4;
/// How many things in a list are many.
const MANY: usize = 3;
/// How long brackets around one thing are before opening them gains anything.
const SMALL: usize = 12;
/// How many names one of a choice may be before they stop being a line each.
const NAMES: usize = 12;

/// Break one line of code to `width` columns.
///
/// At its brackets, the way a formatter would, by a reader that asks for no
/// more than brackets and separators: a server elides (`... 20 more ...`) and
/// leaves bodies off, and no formatter parses that. In a `signature` a list of
/// several things that each say something goes a line each even where it fits.
pub fn broken(line: &str, width: usize, language: Language, signature: bool) -> Vec<String> {
    let width = width.max(MIN_WIDTH);
    let line = line.trim_end();
    let as_it_is = || vec![line.to_string()];
    let fits = line.chars().count() <= width;
    if fits && !signature {
        return as_it_is();
    }
    let chars: Vec<char> = line.chars().collect();
    let indent = chars.iter().take_while(|c| c.is_whitespace()).count();
    let mut code = &chars[indent..];
    let mut out = Vec::new();
    if let Some(leader) = comment_leader(language) {
        // A comment is prose: the box breaks it, and it stays a comment.
        if code.starts_with(&leader.chars().collect::<Vec<_>>()) {
            return as_it_is();
        }
        // One at the end of a line of code goes above it.
        if let Some(at) = comment_at(code, leader, language).filter(|_| !fits) {
            out.push(format!("{}{}", " ".repeat(indent), code[at..].iter().collect::<String>()));
            code = &code[..at];
        }
    }
    let reader = Reader { code, partner: partners(code, language), language, signature };
    let nodes = reader.nodes(0, code.len());
    if fits && !nodes.iter().any(Node::opened) {
        return as_it_is();
    }
    let page = RcDoc::text(" ".repeat(indent)).append(reader.sequence(&nodes).nest(indent as isize));
    out.extend(page.pretty(width).to_string().lines().map(|line| line.trim_end().to_string()));
    out
}

type Doc = RcDoc<'static, ()>;

/// A piece of a line of code.
enum Node {
    /// Characters with no space among them, or a string, whole.
    Word(String),
    Space(String),
    Group(Group),
}

struct Group {
    /// Where in the code it opens.
    from: usize,
    open: char,
    close: char,
    /// Each with the separator after it and whether a space follows that.
    items: Vec<(Vec<Node>, Option<char>, bool)>,
    /// Written `{ a }` rather than `{a}`.
    padded: bool,
    /// A line each, whether or not it fits.
    opened: bool,
    len: usize,
}

impl Node {
    fn opened(&self) -> bool {
        matches!(self, Node::Group(group) if group.opened)
    }

    fn len(&self) -> usize {
        match self {
            Node::Word(text) | Node::Space(text) => text.chars().count(),
            Node::Group(group) => group.len,
        }
    }

    fn is(&self, word: &str) -> bool {
        matches!(self, Node::Word(text) if text == word)
    }
}

struct Reader<'c> {
    code: &'c [char],
    partner: Vec<Option<usize>>,
    language: Language,
    signature: bool,
}

impl Reader<'_> {
    fn nodes(&self, from: usize, to: usize) -> Vec<Node> {
        let mut out = Vec::new();
        let mut word = String::new();
        let mut at = from;
        let flush = |word: &mut String, out: &mut Vec<Node>| {
            if !word.is_empty() {
                out.push(Node::Word(std::mem::take(word)));
            }
        };
        while at < to {
            if let Some(close) = self.partner[at].filter(|close| *close < to) {
                let inside = &self.code[at + 1..close];
                // `()`, and the tag a server opens with, hold nothing to open.
                if trimmed(inside).is_empty() || (at == 0 && is_tag(&self.code[..=close])) {
                    word.extend(&self.code[at..=close]);
                } else {
                    flush(&mut word, &mut out);
                    out.push(Node::Group(self.group(at, close)));
                }
                at = close + 1;
            } else if self.code[at].is_whitespace() {
                flush(&mut word, &mut out);
                let end = (at..to).find(|k| !self.code[*k].is_whitespace()).unwrap_or(to);
                out.push(Node::Space(self.code[at..end].iter().collect()));
                at = end;
            } else {
                let end = past_string(self.code, at, self.language).map_or(at + 1, |end| end.min(to));
                word.extend(&self.code[at..end]);
                at = end;
            }
        }
        flush(&mut word, &mut out);
        out
    }

    /// Where each thing between the brackets at `from` and `to` is, and the
    /// separator after it.
    fn items(&self, from: usize, to: usize) -> Vec<(usize, usize, Option<char>)> {
        let mut items = Vec::new();
        let mut item = |start: usize, end: usize, separator: Option<char>| {
            let lead = self.code[start..end].iter().take_while(|c| c.is_whitespace()).count();
            let len = trimmed(&self.code[start..end]).len();
            if len > 0 {
                items.push((start + lead, start + lead + len, separator));
            }
        };
        let (mut start, mut at) = (from + 1, from + 1);
        while at < to {
            if let Some(end) = self.partner[at].map(|close| close + 1).or_else(|| past_string(self.code, at, self.language)) {
                at = end;
                continue;
            }
            let c = self.code[at];
            if c == ',' || (c == ';' && self.code[from] == '{') {
                item(start, at, Some(c));
                start = at + 1;
            }
            at += 1;
        }
        item(start, to, None);
        items
    }

    fn group(&self, from: usize, to: usize) -> Group {
        let open = self.code[from];
        let items: Vec<_> = self
            .items(from, to)
            .into_iter()
            .map(|(start, end, separator)| {
                let after = self.code[end..to].iter().skip_while(|c| Some(**c) != separator).nth(1);
                (self.nodes(start, end), separator, after.is_some_and(|c| c.is_whitespace()))
            })
            .collect();
        // `A, B, C` reads at a glance; `a: A, b: B, c: C` does not.
        let says = |nodes: &[Node]| nodes.iter().any(|node| !matches!(node, Node::Word(_)));
        let many = self.signature
            && open != '['
            && items.len() >= MANY
            && items.iter().filter(|(nodes, ..)| says(nodes)).count() >= MANY - 1;
        Group {
            from,
            open,
            close: self.code[to],
            padded: self.code[from + 1].is_whitespace(),
            opened: many || items.iter().any(|(nodes, ..)| nodes.iter().any(Node::opened)),
            len: to + 1 - from,
            items,
        }
    }

    /// Code laid out as one group: broken, it opens where the most is held, and
    /// everything else in it only if that was not enough.
    fn sequence(&self, nodes: &[Node]) -> Doc {
        let brackets = |nodes: &[Node]| nodes.iter().filter(|n| matches!(n, Node::Group(_))).map(Node::len).max();
        if let Some((from, doc)) = self.chain(nodes)
            && brackets(&nodes[..from]).is_none_or(|widest| nodes[from..].iter().map(Node::len).sum::<usize>() > widest)
        {
            return self.plain(&nodes[..from], None).append(doc).group();
        }
        let Some(widest) = brackets(nodes) else { return words(nodes) };
        // The first of two as wide: the arguments, before what they return.
        let main = nodes.iter().position(|n| matches!(n, Node::Group(_)) && n.len() == widest);
        self.plain(nodes, main).group()
    }

    /// Nodes one after another, the group at `main` opening with whatever holds
    /// them and the others on their own.
    fn plain(&self, nodes: &[Node], main: Option<usize>) -> Doc {
        RcDoc::concat(nodes.iter().enumerate().map(|(at, node)| match node {
            Node::Word(text) | Node::Space(text) => RcDoc::text(text.clone()),
            Node::Group(group) if main == Some(at) => self.bracketed(group),
            Node::Group(group) => self.bracketed(group).group(),
        }))
    }

    fn bracketed(&self, group: &Group) -> Doc {
        if group.items.len() == 1 && group.len <= SMALL && !group.opened {
            return RcDoc::text(self.code[group.from..group.from + group.len].iter().collect::<String>());
        }
        let (open, close) = (RcDoc::text(group.open.to_string()), RcDoc::text(group.close.to_string()));
        // One thing in brackets of its own needs no second set of lines: `({`.
        if let [(nodes, None, _)] = group.items.as_slice()
            && let [Node::Group(inner)] = nodes.as_slice()
        {
            return open.append(self.bracketed(inner)).append(close);
        }
        let edge = || match (group.opened, group.padded) {
            (true, _) => RcDoc::hardline(),
            (false, true) => RcDoc::line(),
            (false, false) => RcDoc::line_(),
        };
        let mut inside = edge();
        for (at, (nodes, separator, spaced)) in group.items.iter().enumerate() {
            inside = inside.append(self.sequence(nodes)).append(separator.map_or(RcDoc::nil(), |c| RcDoc::text(c.to_string())));
            if at + 1 < group.items.len() {
                inside = inside.append(match (group.opened, spaced) {
                    (true, _) => RcDoc::hardline(),
                    (false, true) => RcDoc::line(),
                    (false, false) => RcDoc::line_(),
                });
            }
        }
        open.append(inside.nest(STEP)).append(edge()).append(close)
    }

    /// A TypeScript type that is a choice, `A | B` or `T extends U ? A : B`,
    /// from the node it starts at.
    fn chain(&self, nodes: &[Node]) -> Option<(usize, Doc)> {
        if !matches!(self.language, Language::TypeScript | Language::Tsx) {
            return None;
        }
        let is_op = |at: usize, op: &str| at > 0 && nodes[at].is(op) && matches!(nodes[at - 1], Node::Space(_));
        // What a type comes after: its name, or what takes one.
        let starts = |before: usize| {
            nodes[..before]
                .iter()
                .rposition(|n| matches!(n, Node::Word(w) if w.ends_with(':') || matches!(w.as_str(), "=" | "=>" | "extends")))
                .map_or(0, |at| (at + 2).min(before))
        };
        if let Some(then) = (1..nodes.len()).find(|&at| is_op(at, "?")) {
            let mut depth = 0usize;
            let other = (then + 1..nodes.len()).find(|&at| {
                depth += usize::from(is_op(at, "?"));
                let ends = is_op(at, ":") && depth == 0;
                depth -= usize::from(is_op(at, ":") && depth > 0);
                ends
            });
            let test = nodes[..then].iter().rposition(|n| n.is("extends")).unwrap_or(0);
            let from = starts(test);
            let branch = |op: &str, nodes: &[Node]| {
                RcDoc::line().append(RcDoc::text(format!("{op} "))).append(self.sequence(spaceless(nodes)))
            };
            let mut doc = self.plain(spaceless(&nodes[from..then]), None);
            doc = doc.append(branch("?", &nodes[then + 1..other.unwrap_or(nodes.len())]).nest(STEP));
            if let Some(other) = other {
                doc = doc.append(branch(":", &nodes[other + 1..]).nest(STEP));
            }
            return Some((from, doc));
        }
        let op = ["|", "&"].into_iter().find(|op| (1..nodes.len()).any(|at| is_op(at, op)))?;
        let first = (1..nodes.len()).find(|&at| is_op(at, op))?;
        let from = starts(first);
        let mut parts: Vec<&[Node]> = Vec::new();
        let mut start = from;
        for at in (first..nodes.len()).filter(|&at| is_op(at, op)).chain([nodes.len()]) {
            parts.push(spaceless(&nodes[start..at]));
            start = (at + 1).min(nodes.len());
        }
        // Names by the dozen are a paragraph, not a list.
        let names = parts.len() > NAMES && parts.iter().all(|part| matches!(part, [Node::Word(_)]));
        let mut doc = match from {
            0 => RcDoc::nil(),
            _ => RcDoc::line_(),
        };
        doc = doc.append(RcDoc::text(format!("{op} ")).flat_alt(RcDoc::nil()));
        for (at, part) in parts.into_iter().enumerate() {
            if at > 0 {
                let gap = if names { RcDoc::softline() } else { RcDoc::line() };
                doc = doc.append(gap).append(RcDoc::text(format!("{op} ")));
            }
            doc = doc.append(self.sequence(part));
        }
        Some((from, if from == 0 { doc } else { doc.nest(STEP) }))
    }
}

fn spaceless(nodes: &[Node]) -> &[Node] {
    let from = nodes.iter().take_while(|n| matches!(n, Node::Space(_))).count();
    let to = nodes.len() - nodes[from..].iter().rev().take_while(|n| matches!(n, Node::Space(_))).count();
    &nodes[from..to]
}

/// Code with no brackets to open, broken after the last space that fits.
fn words(nodes: &[Node]) -> Doc {
    let mut out = RcDoc::nil();
    let mut nodes = nodes.iter().peekable();
    while let Some(node) = nodes.next() {
        let (Node::Word(text) | Node::Space(text)) = node else { continue };
        out = out.append(match (node, nodes.next_if(|next| matches!(next, Node::Word(_)))) {
            // Moved in with the word after the break, which is what is indented.
            (Node::Space(_), Some(Node::Word(word))) => {
                RcDoc::line().flat_alt(RcDoc::text(text.clone())).group().append(RcDoc::text(word.clone())).nest(STEP)
            }
            (_, Some(Node::Word(word))) => RcDoc::text(format!("{text}{word}")),
            _ => RcDoc::text(text.clone()),
        });
    }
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

/// Where the bracket opening at each place closes. One with no partner is not a
/// bracket: `a < b`, or the half a break left.
fn partners(code: &[char], language: Language) -> Vec<Option<usize>> {
    let mut opened: Vec<usize> = Vec::new();
    let mut partner = vec![None; code.len()];
    let mut at = 0;
    while at < code.len() {
        if let Some(end) = past_string(code, at, language) {
            at = end;
            continue;
        }
        let before = at.checked_sub(1).map(|i| code[i]);
        match code[at] {
            '(' | '[' | '{' => opened.push(at),
            // One that hugs what follows holds types; any other compares.
            '<' if before != Some('<') && code.get(at + 1).is_some_and(|c| !c.is_whitespace() && !matches!(c, '=' | '<')) => {
                opened.push(at)
            }
            '>' if !matches!(before, Some('-' | '=')) && opened.last().is_some_and(|&o| code[o] == '<') => {
                if let Some(open) = opened.pop() {
                    partner[open] = Some(at);
                }
            }
            close @ (')' | ']' | '}') => {
                let open = match close {
                    ')' => '(',
                    ']' => '[',
                    _ => '{',
                };
                if let Some(from) = opened.iter().rposition(|&o| code[o] == open) {
                    partner[opened[from]] = Some(at);
                    opened.truncate(from);
                }
            }
            _ => {}
        }
        at += 1;
    }
    partner
}

fn trimmed(code: &[char]) -> &[char] {
    let from = code.iter().take_while(|c| c.is_whitespace()).count();
    let to = code.len() - code[from..].iter().rev().take_while(|c| c.is_whitespace()).count();
    &code[from..to]
}

/// What a TypeScript signature says of its arguments and its answer.
#[derive(Default, Debug, PartialEq)]
pub struct Declared {
    /// The name, whether it may be left out, and its type.
    pub arguments: Vec<(String, bool, String)>,
    pub returns: Option<String>,
}

/// Read the first call signature in what a server says a name is.
pub fn declared(code: &str) -> Declared {
    // The line under it says where the name was imported from.
    let lines = code.lines().map(str::trim).take_while(|line| !line.starts_with("import ") && !line.starts_with("export "));
    let line = lines.collect::<Vec<_>>().join(" ");
    let code: Vec<char> = split_note(&line).0.trim_end().chars().collect();
    let language = Language::TypeScript;
    let reader = Reader { code: &code, partner: partners(&code, language), language, signature: false };
    let mut at = tag_of(&code).map_or(0, |(_, after)| after);
    let found = loop {
        match (code.get(at), reader.partner.get(at).copied().flatten()) {
            (None, _) => break None,
            (Some('('), Some(close)) => break Some((at, close)),
            (_, close) => at = close.unwrap_or(at) + 1,
        }
    };
    let Some((open, close)) = found else { return Declared::default() };
    let text = |from: usize, to: usize| trimmed(&code[from..to]).iter().collect::<String>();
    let arguments = reader
        .items(open, close)
        .into_iter()
        .filter_map(|(from, to, _)| {
            let name = from + code[from..to].iter().take_while(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '$')).count();
            let optional = code[name] == '?';
            let colon = name + usize::from(optional);
            (name > from && colon < to && code[colon] == ':')
                .then(|| (text(from, name).trim_start_matches("...").to_string(), optional, text(colon + 1, to)))
        })
        .collect();
    let rest = text(close + 1, code.len());
    let returns = rest.strip_prefix(':').or_else(|| rest.strip_prefix("=>")).map(|returns| returns.trim().to_string());
    Declared { arguments, returns }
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
pub fn reading(first: &str, language: Language, signature: bool) -> Reading {
    match language {
        // How signature help writes one: a call with types in it.
        Language::TypeScript | Language::Tsx if signature && is_bare_call(first) => {
            Reading { prelude: Some("function\n"), ..Reading::default() }
        }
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

fn is_bare_call(first: &str) -> bool {
    let name = first.find(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '$')).unwrap_or(first.len());
    name > 0 && first[name..].starts_with(['(', '<'])
}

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
/// the bar put before the first of a choice. A run for each line they reach.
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
            // Not the same text at all, unless it is only a separator.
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

    /// Laid out as a signature, as one text.
    fn laid(line: &str, width: usize, language: Language) -> String {
        broken(line, width, language, true).join("\n")
    }

    const TS: Language = Language::TypeScript;

    #[test]
    fn a_signature_is_opened_at_its_brackets() {
        let line = "pub fn add<T>(left: T, names: &HashMap<String, Vec<Option<String>>>) -> Result<u64, Error>";
        assert_eq!(
            laid(line, 48, Language::Rust),
            "pub fn add<T>(\n    left: T,\n    names: &HashMap<String, Vec<Option<String>>>\n) -> Result<u64, Error>"
        );
        // What is still too wide is opened in turn, and nothing is lost.
        let narrow = broken(line, 30, Language::Rust, true);
        assert!(narrow.iter().all(|l| l.chars().count() <= 30), "{narrow:#?}");
        let bare = |text: &str| text.split_whitespace().collect::<String>();
        assert_eq!(bare(&narrow.concat()), bare(line));
    }

    /// Many arguments are a line each though they fit, in a signature only.
    #[test]
    fn many_that_say_something_are_a_line_each() {
        let many = "f<A, B, C>(a: A, b: B, c: C): void";
        assert_eq!(laid(many, 90, TS), "f<A, B, C>(\n    a: A,\n    b: B,\n    c: C\n): void");
        assert_eq!(broken(many, 90, TS, false), [many]);
        for few in ["f(a: A, b: B): void", "(alias) f(a, b, c)", "x: Map<K, V, S>", "x: [a: A, b: B, c: C]", "f(): void"] {
            assert_eq!(laid(few, 90, TS), few);
        }
        // Whatever holds them opens too, but for brackets around nothing else.
        assert_eq!(
            laid("on(cb: (a: A, b: B, c: C) => void): X", 90, TS),
            "on(\n    cb: (\n        a: A,\n        b: B,\n        c: C\n    ) => void\n): X"
        );
        assert_eq!(
            laid("f(): Promise<{ a: A; b: B; c: C }>", 90, TS),
            "f(): Promise<{\n    a: A;\n    b: B;\n    c: C\n}>"
        );
        assert_eq!(
            laid("    <A extends X, B extends Y, C>(f: A): B;", 90, TS),
            "    <\n        A extends X,\n        B extends Y,\n        C\n    >(f: A): B;"
        );
    }

    #[test]
    fn a_choice_is_a_line_each() {
        assert_eq!(laid("const a: first | second", 90, TS), "const a: first | second");
        assert_eq!(
            laid("const a: first | Record<string, number>", 32, TS),
            "const a: \n    | first\n    | Record<string, number>".replace(": \n", ":\n")
        );
        assert_eq!(
            laid("type T<U> = U extends string ? Aaaaaaaa : U extends X ? B : C", 30, TS),
            "type T<U> = U extends string\n    ? Aaaaaaaa\n    : U extends X ? B : C"
        );
        // What was left out is not a reason to give up on the rest.
        assert_eq!(laid("f(a: A): A extends B ? ...", 16, TS), "f(a: A): A extends B\n    ? ...");
        let names: Vec<String> = (0..20).map(|n| format!("\"n{n}\"")).collect();
        assert!(broken(&format!("type T = {}", names.join(" | ")), 40, TS, true).len() < 8);
    }

    #[test]
    fn an_object_type_is_a_member_a_line() {
        assert_eq!(
            laid("(property) A.b: { first: string; second: Array<number> }", 40, TS),
            "(property) A.b: {\n    first: string;\n    second: Array<number>\n}"
        );
    }

    #[test]
    fn what_has_no_brackets_is_broken_at_its_spaces() {
        assert_eq!(laid("static const unsigned long value = 1", 24, Language::C), "static const unsigned\n    long value = 1");
        // A comparison and a string hold nothing to open.
        let none = |code: &str| partners(&code.chars().collect::<Vec<_>>(), Language::Rust).iter().all(Option::is_none);
        assert!(none("a < b && c > d") && none(r#"x = "(a, b)""#) && none("1 << 2 >> 3"));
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
        assert_eq!(broken("    // one two three four", 18, Language::Rust, true), ["    // one two three four"]);
        assert_eq!(broken("let a = 1; // needs a word", 20, Language::Rust, true), ["// needs a word", "let a = 1;"]);
        assert_eq!(broken("a = 1  # needs a word", 18, Language::Python, true), ["# needs a word", "a = 1"]);
    }

    #[test]
    fn a_tag_is_read_as_the_keyword_it_stands_for() {
        let read = |line: &str| reading(line, TS, true);
        let method = read("(method) Array<number>.map(f: F): T");
        assert_eq!(method.shadow.as_deref(), Some("function               map(f: F): T"));
        assert_eq!(method.covered, [(0, 8, TAG), (9, 22, QUALIFIER)]);
        assert_eq!(read("(property) O.cb?: () => void").shadow.as_deref(), Some("let          cb : () => void"));
        assert_eq!(read("(alias) function f(): void").shadow.as_deref(), Some("        function f(): void"));
        assert_eq!(read("const a: B"), Reading::default());
        assert_eq!(read("map<T>(a: A): B").prelude, Some("function\n"));
        assert_eq!(reading("map(a, b)", TS, false), Reading::default());
        // Column for column, whatever the line.
        for line in ["(parameter) a: B", "constructor Foo(a: A): Foo", "(getter) Foo.bar: X", "(local var) x: Y"] {
            assert_eq!(read(line).shadow.map(|s| s.chars().count()), Some(line.chars().count()), "{line}");
        }
        assert_eq!(reading("(class) A", Language::Python, true).shadow.as_deref(), Some("class   A"));
    }

    #[test]
    fn a_field_and_a_variant_are_read_inside_something() {
        assert_eq!(rust("pub x: f32"), Some("struct S {\n"));
        assert_eq!(rust("Circle { radius: f32, }"), Some("enum E {\n"));
        for whole in ["std::collections::hash", "fn f()", "let a: B", "struct Point {", "impl<T> Option<T>"] {
            assert_eq!(rust(whole), None, "{whole}");
        }
    }

    #[test]
    fn a_signature_says_what_its_arguments_are() {
        let said = declared("(alias) function f<T extends {\n    a: A;\n}[]>(one: T, two?: Map<K, V>, ...rest: X[]): Signal<T> (+1 overload)\nimport f");
        let argument = |name: &str, optional, is: &str| (name.to_string(), optional, is.to_string());
        assert_eq!(said.arguments, [argument("one", false, "T"), argument("two", true, "Map<K, V>"), argument("rest", false, "X[]")]);
        assert_eq!(said.returns.as_deref(), Some("Signal<T>"));
        assert_eq!(declared("const f: <T>(a: () => T) => B").returns.as_deref(), Some("B"));
        assert_eq!(declared("const x: { a: A }"), Declared::default());
        assert_eq!(declared("(property) a: ({ b }: P) => void").arguments, []);
    }
}
