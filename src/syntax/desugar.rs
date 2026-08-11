//! The parts of a `.sublime-syntax` `syntect` cannot read, rewritten into the
//! parts it can, before it ever sees the file.
//!
//! Two constructs, both structural rather than per-line: syntax inheritance
//! (`extends`, `meta_prepend`, `meta_append`) and an `embed` that also pops. Each is a *transform of the document*, not of the parser — the
//! rewritten file means what the original meant — so each is done here, at
//! build time, and what lands in the binary is already something `syntect`
//! reads correctly. The parser is untouched, there is nothing to keep in sync
//! at runtime, and a definition that cannot be rewritten is one the build says
//! so about rather than a file that quietly colours as plain text.
//!
//! ### Inheritance
//!
//! Sublime Text 4 lets one definition inherit another — `HTML` is
//! `HTML (Plain)` with a few contexts prepended, `Diff` is `Diff (Basic)` with
//! two. `syntect` 5.3 does not implement any of it: it reads neither `extends`
//! nor the `meta_prepend`/`meta_append` markers, so a child comes out either
//! as `MainMissing` (it has no contexts of its own) or as
//! `MissingMandatoryKey("match")` (the marker is a context entry with no
//! `match` in it). Of the 198 definitions upstream ships, 120 fail to load for
//! one of those two reasons — which is why pointing `syntect` straight at
//! <https://github.com/sublimehq/Packages> gets you *less* than the set it
//! already had.
//!
//! A child plus its parents is one definition that means exactly what the two
//! of them meant, so it is flattened into that.
//!
//! ### `pop` on an `embed`
//!
//! `syntect` reads the first of `pop`, `push`, `set` and `embed` it finds, in
//! that order, and ignores the rest. Sublime allows `pop` *and* `embed` on one
//! rule — pop the context that was watching for the embed, then enter the
//! embedded syntax — and writes it 106 times, in HTML, JavaScript, TypeScript,
//! Markdown and PHP among others. `syntect` sees the `pop`, never reaches the
//! `embed`, and the `<script>` body of every HTML file comes out as plain
//! text. It is not an error and nothing reports it.
//!
//! Popping and pushing in one step is exactly what `set` is, and `embed`
//! itself is only a `push` of two references — the escape hatch, then the
//! syntax — so the rule is rewritten as the `set` of those two that `syntect`
//! would have built. See [`unpop_embeds`].
//!
//! ### `version: 2` and `embed_scope`
//!
//! Most of what `version: 2` changes is scope stacking, which lives in the
//! parser — `vendor/syntect` implements it, and `SyntaxReference::version` is
//! how it knows. One of the six belongs here as well: in version 2 an
//! `embed_scope` *replaces* the embedded syntax's own scope instead of
//! stacking with it, which is done by entering that syntax at `__main` rather
//! than `main`. `syntect` does that for an `embed` it reads, and cannot for
//! one this module has rewritten into a `set` — so [`unpop_embed`] writes the
//! sub-context into the reference itself. That is the case that matters most:
//! HTML's `<script>` is a pop+embed, and HTML declares version 2.
//!
//! `branch`/`fail` used to be a third, taken as far as a rewrite could take
//! it — the first reading, with the `fail` rules dropped. It is not here any
//! more: it is backtracking, it needs a parser that can save and restore its
//! own state, and `vendor/syntect` now is one. See `MatchOperation::Branch`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use yaml_rust::{Yaml, YamlEmitter, YamlLoader};

/// The folder of definitions, and the flattening of the ones that inherit.
pub struct Tree {
    root: PathBuf,
    /// Every `.sublime-syntax` under `root`, as slash-joined paths so a
    /// definition written on one platform names the same file on another.
    files: Vec<(PathBuf, String)>,
    /// Flattened documents, by path. A parent is merged once however many
    /// children name it — `HTML (Plain)` has eleven.
    done: HashMap<PathBuf, Yaml>,
}

impl Tree {
    /// Walks `root` for definitions. Sorted, so a build is the same build
    /// twice: the order files are added in is the order `syntect` resolves
    /// ambiguous lookups in.
    pub fn read(root: &Path) -> Tree {
        let mut files = Vec::new();
        walk(root, &mut files);
        files.sort();
        let files = files
            .into_iter()
            .map(|path| {
                let slashed = path
                    .iter()
                    .map(|part| part.to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                (path, slashed)
            })
            .collect();
        Tree {
            root: root.to_path_buf(),
            files,
            done: HashMap::new(),
        }
    }

    /// Only `build.rs` walks the whole tree; the worker that refreshes the
    /// user's folder is handed one package at a time and finds its own files,
    /// so this is dead code in the binary and the entry point in the build.
    #[allow(dead_code)]
    pub fn files(&self) -> Vec<PathBuf> {
        self.files.iter().map(|(path, _)| path.clone()).collect()
    }

    /// The definition at `path`, rewritten, as YAML.
    ///
    /// `None` when it holds none of the three constructs — then the caller
    /// copies the file across untouched, which is both faster and one less
    /// definition whose meaning depends on this module being right. The test
    /// is on the text rather than the parsed document because it is asked of
    /// every file and answers "nothing to do" for a third of them without
    /// parsing anything.
    pub fn compile(&mut self, path: &Path) -> Result<Option<String>, String> {
        let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        let plain = ["extends", "meta_prepend", "meta_append", "embed"]
            .iter()
            .all(|key| !text.contains(key));
        if plain {
            return Ok(None);
        }
        let mut doc = self.resolved(path, &mut Vec::new())?;
        // A marker survives resolution whenever there was nothing to splice
        // into: a context only the child has, or a definition that carries a
        // marker and extends nothing at all. It has still said all it had to
        // say, and left in the list it is an entry with no `match` in it —
        // which is the error 120 of these files used to come out as.
        strip_markers(&mut doc);
        unpop_embeds(&mut doc);

        let mut out = String::new();
        YamlEmitter::new(&mut out)
            .dump(&doc)
            .map_err(|e| format!("emitting: {e:?}"))?;
        round_trip(&out, &doc)?;
        Ok(Some(out))
    }

    /// The document at `path`, with every ancestor merged in underneath it.
    ///
    /// `stack` is the chain of files currently being resolved, so a definition
    /// that extends itself — directly or round a loop — is an error naming the
    /// loop rather than a build that never finishes.
    fn resolved(&mut self, path: &Path, stack: &mut Vec<PathBuf>) -> Result<Yaml, String> {
        if let Some(done) = self.done.get(path) {
            return Ok(done.clone());
        }
        if stack.iter().any(|seen| seen == path) {
            return Err(format!("extends loops back to {}", path.display()));
        }
        let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        let mut doc = YamlLoader::load_from_str(&text)
            .map_err(|e| format!("{e}"))?
            .into_iter()
            .next()
            .ok_or_else(|| "empty file".to_string())?;

        // The parents, in the order they are written: "processing occurs
        // sequentially top-to-bottom", so each one is merged over what the
        // ones before it came to, and the child is merged over all of them.
        let parents = extends_of(&doc);
        if !parents.is_empty() {
            let mut base = Yaml::Hash(Default::default());
            stack.push(path.to_path_buf());
            for spec in parents {
                let parent = self
                    .locate(path, &spec)
                    .ok_or_else(|| format!("extends {spec:?}, which is not in the folder"))?;
                let parent = self.resolved(&parent, stack)?;
                base = merge(base, parent);
            }
            stack.pop();
            drop_key(&mut doc, "extends");
            doc = merge(base, doc);
        }
        self.done.insert(path.to_path_buf(), doc.clone());
        Ok(doc)
    }

    /// The file an `extends` value names.
    ///
    /// Upstream writes it both ways — `Diff (Basic).sublime-syntax`, which is
    /// a sibling, and `Packages/Diff/Diff.sublime-syntax`, which is a packages
    /// path from the root. A sibling is tried first because it is the more
    /// specific of the two, then the packages path, then any file whose path
    /// ends the same way, which is how `syntect` itself resolves an `include`.
    fn locate(&self, from: &Path, spec: &str) -> Option<PathBuf> {
        let spec = spec.replace('\\', "/");
        if let Some(dir) = from.parent() {
            let sibling = dir.join(&spec);
            if sibling.is_file() {
                return Some(sibling);
            }
        }
        let bare = spec.strip_prefix("Packages/").unwrap_or(&spec);
        let rooted = self.root.join(bare);
        if rooted.is_file() {
            return Some(rooted);
        }
        let tail = format!("/{bare}");
        self.files
            .iter()
            .find(|(_, slashed)| slashed.ends_with(&tail))
            .map(|(path, _)| path.clone())
    }
}

/// That the emitted text still says what the document said.
///
/// Everything else here is checked by parsing the result: the rewritten file
/// loads, so 197 of 198 definitions arrive instead of 78. What parsing cannot
/// tell us is whether it arrived meaning the same thing. This module hands a
/// `Yaml` document to an *emitter*, and an emitter makes choices — what to
/// quote, how to fold a long scalar, when a `#` starts a comment — and a regex
/// re-quoted a little differently is a pattern that matches something else,
/// through a file that parses and loads and colours a language nobody happened
/// to open that week. So the emitted text is read back and compared to what it
/// was emitted from: `Yaml` is `PartialEq`, and equal is the whole claim.
///
/// A definition that does not round trip is an error, which the build reports
/// and skips. Skipping costs that one language its own definition — the third-party
/// copy or plain text — and that is the cheap side of this trade: the
/// expensive side is a definition that is subtly not the one upstream wrote,
/// and nothing anywhere saying so.
fn round_trip(out: &str, doc: &Yaml) -> Result<(), String> {
    let read = YamlLoader::load_from_str(out)
        .map_err(|e| format!("what was emitted does not parse: {e}"))?
        .into_iter()
        .next()
        .ok_or_else(|| "what was emitted is empty".to_string())?;
    if read == *doc {
        return Ok(());
    }
    Err(format!(
        "the emitted document differs from the one emitted{}",
        match difference(doc, &read, String::new()) {
            Some(where_) => format!(" at {where_}"),
            None => String::new(),
        }
    ))
}

/// Where two documents first disagree, as a path a person can go and look at.
///
/// "They differ" is true and useless in a 4000-line definition; "they differ at
/// contexts.main[3].match" is a line to open. Depth-first and first-difference
/// only — the second one is found by fixing the first.
fn difference(want: &Yaml, got: &Yaml, at: String) -> Option<String> {
    let here = || {
        Some(match at.is_empty() {
            true => "the document itself".to_string(),
            false => at.clone(),
        })
    };
    match (want, got) {
        (Yaml::Hash(want), Yaml::Hash(got)) => {
            for (key, value) in want {
                let name = key.as_str().unwrap_or("?");
                let Some(other) = got.get(key) else {
                    return Some(format!("{at}.{name} (missing)"));
                };
                if let Some(deeper) = difference(value, other, format!("{at}.{name}")) {
                    return Some(deeper);
                }
            }
            match got.len() == want.len() {
                true => None,
                false => here(),
            }
        }
        (Yaml::Array(want), Yaml::Array(got)) => {
            for (index, value) in want.iter().enumerate() {
                let Some(other) = got.get(index) else {
                    return Some(format!("{at}[{index}] (missing)"));
                };
                if let Some(deeper) = difference(value, other, format!("{at}[{index}]")) {
                    return Some(deeper);
                }
            }
            match got.len() == want.len() {
                true => None,
                false => here(),
            }
        }
        _ if want == got => None,
        _ => here(),
    }
}

/// Takes every `meta_prepend` / `meta_append` entry out of every context.
///
/// Run once over the finished document, after everything that reads a marker
/// has read it. `splice` removes the ones it acts on; this is for the ones
/// there was no parent context to act against.
fn strip_markers(doc: &mut Yaml) {
    let Yaml::Hash(hash) = doc else { return };
    let Some(Yaml::Hash(contexts)) = hash.get_mut(&Yaml::String("contexts".into())) else {
        return;
    };
    for (_, context) in contexts.iter_mut() {
        if let Yaml::Array(items) = context {
            items.retain(|item| !is_marker(item));
        }
    }
}

fn is_marker(item: &Yaml) -> bool {
    matches!(&item["meta_prepend"], Yaml::Boolean(true))
        || matches!(&item["meta_append"], Yaml::Boolean(true))
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        // `file_type` on the entry describes the link rather than what it
        // points at, so a folder symlinked at its own parent cannot loop.
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            walk(&path, out);
        } else if path.extension().is_some_and(|e| e == "sublime-syntax") {
            out.push(path);
        }
    }
}

/// The `extends` value as a list: it is a string, or a list of them for a
/// definition derived from two others.
fn extends_of(doc: &Yaml) -> Vec<String> {
    match &doc["extends"] {
        Yaml::String(one) => vec![one.clone()],
        Yaml::Array(many) => many
            .iter()
            .filter_map(|item| item.as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    }
}

fn drop_key(doc: &mut Yaml, key: &str) {
    if let Yaml::Hash(hash) = doc {
        hash.remove(&Yaml::String(key.to_string()));
    }
}

/// `child` over `base`.
///
/// Only `variables` and `contexts` are inherited: "all other top-level keys,
/// such as `file_extensions` and `scope` will *not* be inherited", so the
/// child's are the definition's and a key it leaves out is simply absent —
/// which is why `name` and `scope` are taken from the child alone even when
/// the base has them.
fn merge(base: Yaml, child: Yaml) -> Yaml {
    let (Yaml::Hash(base), Yaml::Hash(child)) = (base, child) else {
        return Yaml::Hash(Default::default());
    };
    let mut out = child.clone();
    let variables = Yaml::String("variables".into());
    let contexts = Yaml::String("contexts".into());

    // "the `variables` key is merged with the parent syntax. Variables with
    // the same name will override previous values."
    if let Some(Yaml::Hash(inherited)) = base.get(&variables) {
        let mut merged = inherited.clone();
        if let Some(Yaml::Hash(own)) = child.get(&variables) {
            for (name, value) in own {
                merged.insert(name.clone(), value.clone());
            }
        }
        out.insert(variables, Yaml::Hash(merged));
    }

    // "The contexts in an extending syntax will be a combination of the
    // contexts from the parent syntax, and all those defined under the
    // `contexts` key." A name in both is the child's, unless it asks to be
    // spliced into the parent's instead.
    if let Some(Yaml::Hash(inherited)) = base.get(&contexts) {
        let mut merged = inherited.clone();
        if let Some(Yaml::Hash(own)) = child.get(&contexts) {
            for (name, value) in own {
                let combined = match (inherited.get(name), value) {
                    (Some(Yaml::Array(parent)), Yaml::Array(own)) => {
                        Yaml::Array(splice(parent, own))
                    }
                    (_, Yaml::Array(own)) => Yaml::Array(splice(&[], own)),
                    _ => value.clone(),
                };
                merged.insert(name.clone(), combined);
            }
        }
        out.insert(contexts, Yaml::Hash(merged));
    }
    Yaml::Hash(out)
}

/// One context of the child against the same context of the parent.
///
/// `meta_prepend` puts the child's patterns before the parent's and
/// `meta_append` after; with neither, the child's context replaces the
/// parent's outright. The markers are entries in the list rather than keys on
/// it, and they are dropped here — they have said everything they had to say,
/// and `syntect` would reject an entry with no `match` in it.
///
/// The two are not exclusive upstream: a context may prepend some rules and
/// append others in one list. There is no way to tell from the YAML which of
/// its rules were meant for which end, so a list asking for both is prepended,
/// which is the marker Sublime's own documentation puts first.
fn splice(parent: &[Yaml], child: &[Yaml]) -> Vec<Yaml> {
    let marked = |key: &str| {
        child
            .iter()
            .any(|item| matches!(&item[key], Yaml::Boolean(true)))
    };
    let prepend = marked("meta_prepend");
    let append = marked("meta_append");
    if !prepend && !append {
        return child.to_vec();
    }
    let rules: Vec<Yaml> = child.iter().filter(|item| !is_marker(item)).cloned().collect();
    let mut out = Vec::with_capacity(parent.len() + rules.len());
    if prepend {
        out.extend(rules);
        out.extend(parent.iter().cloned());
    } else {
        out.extend(parent.iter().cloned());
        out.extend(rules);
    }
    out
}

/// Rewrites every rule that both pops and embeds into the `set` that means the
/// same thing.
///
/// `syntect` builds an `embed` as
/// `Push([<the escape context>, <the embedded syntax>])`, so the rule this
/// leaves behind is the `Set` of those same two references — pop, then push,
/// which is what the original asked for. The escape context is written out
/// here exactly as `syntect` synthesises it: prototype off, the `embed_scope`
/// as its content scope, and one rule that pops on the escape pattern.
///
/// `escape` itself is deliberately left on the rule. `syntect` reads it a
/// second time, outside the `embed` branch, to build the `with_prototype` that
/// lets the escape pattern win from inside the embedded syntax — and a rule
/// with `set` still goes through that. Taking it off would leave nothing able
/// to end the embed.
///
/// The one thing lost is `with_escape` on the reference, which only decides
/// what an *unresolvable* embed target falls back to. The build counts
/// unresolved references and says so, which is a better answer than a silent
/// fallback to plain text.
fn unpop_embeds(doc: &mut Yaml) {
    // Which reading of `embed_scope` the definition was written for. `syntect`
    // asks this itself for an `embed` it handles, and cannot for one that has
    // been rewritten out from under it — see [`unpop_embed`].
    let version = match doc["version"].as_i64() {
        Some(2) => 2,
        _ => 1,
    };
    let Yaml::Hash(hash) = doc else { return };
    let Some(Yaml::Hash(contexts)) = hash.get_mut(&Yaml::String("contexts".into())) else {
        return;
    };
    for (_, context) in contexts.iter_mut() {
        let Yaml::Array(items) = context else { continue };
        for item in items.iter_mut() {
            unpop_embed(item, version);
        }
    }
}

fn unpop_embed(item: &mut Yaml, version: u8) {
    let Yaml::Hash(rule) = item else { return };
    let key = |name: &str| Yaml::String(name.to_string());
    // Only a rule that does both, and only one that says how to get back out:
    // an `embed` with no `escape` is an error `syntect` reports on its own,
    // and rewriting it would turn that into a syntax that cannot be left.
    let both = rule.contains_key(&key("pop"))
        && rule.contains_key(&key("embed"))
        && rule.contains_key(&key("escape"));
    if !both {
        return;
    }
    let Some(embed) = rule.get(&key("embed")).cloned() else {
        return;
    };
    // Version 2 has `embed_scope` *replace* the embedded syntax's own scope
    // rather than stack with it, and the way that is done is to enter the
    // other syntax one context further in — at `__main`, which is its `main`
    // without the file scope on it. `syntect` does this itself for an `embed`
    // it reads; this rule is about to stop being one, so it is done here
    // instead, and by writing the sub-context into the reference, which is
    // ordinary `.sublime-syntax` — `scope:source.js#name` — and not a special
    // case anywhere downstream.
    let embed = match (version, rule.contains_key(&key("embed_scope")), embed.as_str()) {
        (2, true, Some(target)) if !target.contains('#') => {
            Yaml::String(format!("{target}#__main"))
        }
        _ => embed,
    };
    let escape = rule.get(&key("escape")).cloned().unwrap_or(Yaml::BadValue);

    let mut escape_context: Vec<Yaml> = Vec::with_capacity(3);
    let mut off = yaml_rust::yaml::Hash::new();
    off.insert(key("meta_include_prototype"), Yaml::Boolean(false));
    escape_context.push(Yaml::Hash(off));
    if let Some(scope) = rule.get(&key("embed_scope")) {
        let mut content = yaml_rust::yaml::Hash::new();
        content.insert(key("meta_content_scope"), scope.clone());
        escape_context.push(Yaml::Hash(content));
    }
    let mut out = yaml_rust::yaml::Hash::new();
    out.insert(key("match"), escape);
    if let Some(captures) = rule.get(&key("escape_captures")) {
        out.insert(key("captures"), captures.clone());
    }
    out.insert(key("pop"), Yaml::Boolean(true));
    escape_context.push(Yaml::Hash(out));

    rule.remove(&key("pop"));
    rule.remove(&key("embed"));
    rule.remove(&key("embed_scope"));
    rule.remove(&key("escape_captures"));
    rule.insert(
        key("set"),
        Yaml::Array(vec![Yaml::Array(escape_context), embed]),
    );
}

/// What this module does to a document, on documents written for the purpose.
///
/// These are unit tests and deliberately not part of the syntax *set* tests in
/// `sublime.rs`: nothing here fetches, links or parses a real definition, so
/// none of them care what upstream shipped this week or whether the machine
/// has a network. Every one is a small YAML string in, a `Yaml` value out.
///
/// They exist because everything this module does is silent when it is wrong.
/// A merge that takes the wrong parent, a splice at the wrong end, a rule
/// rewritten into one that means nearly the same thing: the build succeeds,
/// the definition loads, the count in the report does not move, and one
/// language comes out coloured slightly wrong. "197 of 198 load" is the only
/// thing that used to be checked here, and a subtly wrong merge passes it.
#[cfg(test)]
mod tests {
    use super::*;

    /// A folder of definitions written for one test, removed when it ends.
    struct Folder {
        root: PathBuf,
    }

    impl Folder {
        fn new(tag: &str) -> Folder {
            let root = std::env::temp_dir().join(format!(
                "text-editor-desugar-{tag}-{}",
                std::process::id()
            ));
            // Through the filter like everything else that deletes — the
            // module is compiled by `build.rs` too, but only ever without
            // `cfg(test)`, so nothing here is asked of the build script.
            let _ = crate::workers::delete::dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            Folder { root }
        }

        fn file(&self, name: &str, text: &str) -> PathBuf {
            let path = self.root.join(name);
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).unwrap();
            }
            std::fs::write(&path, text).unwrap();
            path
        }

        fn compile(&self, name: &str) -> Result<Option<String>, String> {
            Tree::read(&self.root).compile(&self.root.join(name))
        }

        /// The compiled definition, parsed back — every assertion here is on
        /// what the document came to, never on which function ran.
        fn document(&self, name: &str) -> Yaml {
            let out = self
                .compile(name)
                .unwrap_or_else(|e| panic!("{name}: {e}"))
                .unwrap_or_else(|| panic!("{name} was copied untouched"));
            YamlLoader::load_from_str(&out)
                .unwrap_or_else(|e| panic!("{name}: {e}"))
                .remove(0)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = crate::workers::delete::dir_all(&self.root);
        }
    }

    /// The patterns an emitter is most likely to change the meaning of survive
    /// the trip through it — quoted, escaped, empty, or looking like something
    /// other than a string.
    ///
    /// This is the check the module could not make before: the file parses and
    /// loads either way, so the only way to know a regex arrived intact is to
    /// compare it with the one that went in.
    #[test]
    fn a_rewritten_definition_still_says_what_it_said() {
        let folder = Folder::new("round-trip");
        folder.file(
            "Base.sublime-syntax",
            "%YAML 1.2\n---\nname: Base\nscope: source.base\ncontexts:\n  main:\n    - match: '\\bbase\\b'\n      scope: keyword.base\n",
        );
        let awkward = [
            r"#",                    // a comment character, alone
            r"\bon\b|\byes\b",       // words a YAML reader may take for booleans
            r"\s*:\s*",              // a colon, which is what a mapping is
            r"",                     // empty
            r"(?=\{)",               // a brace, which is what a flow mapping is
            r#""[^"\\]*(\\.[^"\\]*)*""#, // quotes and backslashes together
            r"1.20",                 // a number
            r"- ",                   // what a list entry starts with
        ];
        let rules: String = awkward
            .iter()
            .enumerate()
            .map(|(n, pattern)| {
                format!("    - match: {}\n      scope: keyword.n{n}\n", quoted(pattern))
            })
            .collect();
        folder.file(
            "Child.sublime-syntax",
            &format!(
                "%YAML 1.2\n---\nname: Child\nscope: source.child\nextends: Base.sublime-syntax\ncontexts:\n  main:\n    - meta_prepend: true\n{rules}"
            ),
        );

        let doc = folder.document("Child.sublime-syntax");
        let main = doc["contexts"]["main"].as_vec().expect("a main context");
        for (n, pattern) in awkward.iter().enumerate() {
            assert_eq!(
                main[n]["match"].as_str(),
                Some(*pattern),
                "pattern {n} came back changed"
            );
        }
    }

    /// A definition that does not survive the emitter is refused, not staged.
    ///
    /// `'true'` is a string and `true` is a boolean; a rule whose pattern
    /// changed type on the way out is exactly the failure this exists for, and
    /// the error says where to look rather than "they differ".
    #[test]
    fn a_document_the_emitter_changed_is_an_error_naming_the_place() {
        let doc = YamlLoader::load_from_str("contexts:\n  main:\n    - match: 'true'\n")
            .unwrap()
            .remove(0);
        let mangled = "contexts:\n  main:\n    - match: true\n";
        let why = round_trip(mangled, &doc).expect_err("a boolean is not that string");
        assert!(why.contains("contexts.main[0].match"), "{why}");

        // And the check does not cry wolf: the same document, emitted the way
        // this module emits it, is equal to itself.
        let mut out = String::new();
        YamlEmitter::new(&mut out).dump(&doc).unwrap();
        assert_eq!(round_trip(&out, &doc), Ok(()));
    }

    /// A pattern as a single-quoted YAML scalar: `''` is the only escape, so
    /// nothing a regex holds can be read as anything but itself.
    fn quoted(pattern: &str) -> String {
        format!("'{}'", pattern.replace('\'', "''"))
    }

    /// The scopes of a context's rules, in order — which is the whole of what
    /// a splice decides, and the one thing a reader of the definition sees.
    fn scopes(doc: &Yaml, context: &str) -> Vec<String> {
        doc["contexts"][context]
            .as_vec()
            .unwrap_or_else(|| panic!("no context {context}"))
            .iter()
            .map(|rule| rule["scope"].as_str().unwrap_or("?").to_string())
            .collect()
    }

    /// A parent with two contexts and a variable, for the inheritance tests to
    /// extend. Its `main` is two rules, so a splice has an order to get wrong.
    fn base(folder: &Folder) {
        folder.file(
            "Base.sublime-syntax",
            "%YAML 1.2\n---\nname: Base\nscope: source.base\nfile_extensions: [base]\n\
             variables:\n  word: '[a-z]+'\n  kept: 'from-the-parent'\n\
             contexts:\n  main:\n    - match: 'a'\n      scope: base.one\n    - match: 'b'\n      scope: base.two\n  only_the_parent_has_this:\n    - match: 'c'\n      scope: base.three\n",
        );
    }

    /// A child's context replaces the parent's, a context only the parent has
    /// is inherited, and the keys the docs say are not inherited are not.
    ///
    /// The last part is the one worth stating: `name`, `scope` and
    /// `file_extensions` coming through from a parent would give two
    /// definitions the same scope, and the set resolves a `scope:` reference to
    /// the *last* syntax that answers — so an inherited scope is a definition
    /// standing in for its own parent, silently.
    #[test]
    fn extends_merges_the_parent_underneath_the_child() {
        let folder = Folder::new("extends");
        base(&folder);
        folder.file(
            "Child.sublime-syntax",
            "%YAML 1.2\n---\nname: Child\nscope: source.child\nfile_extensions: [child]\n\
             extends: Base.sublime-syntax\n\
             variables:\n  word: 'mine'\n\
             contexts:\n  main:\n    - match: 'x'\n      scope: child.one\n",
        );
        let doc = folder.document("Child.sublime-syntax");

        assert_eq!(scopes(&doc, "main"), ["child.one"], "the child's context wins outright");
        assert_eq!(
            scopes(&doc, "only_the_parent_has_this"),
            ["base.three"],
            "a context the child never mentions is inherited"
        );
        assert_eq!(doc["name"].as_str(), Some("Child"));
        assert_eq!(doc["scope"].as_str(), Some("source.child"));
        assert_eq!(
            doc["file_extensions"].as_vec().map(Vec::len),
            Some(1),
            "file_extensions is not inherited"
        );
        assert!(doc["extends"].is_badvalue(), "the key itself is spent");
        assert_eq!(
            doc["variables"]["word"].as_str(),
            Some("mine"),
            "a variable of the same name is the child's"
        );
        assert_eq!(
            doc["variables"]["kept"].as_str(),
            Some("from-the-parent"),
            "and the rest of the parent's are still there"
        );
    }

    /// `meta_prepend` puts the child's rules in front of the parent's, and
    /// `meta_append` behind — which is what the marker is for, and the reason
    /// a child can add a rule to a context without restating it.
    #[test]
    fn a_marker_says_which_end_the_childs_rules_go_on() {
        let folder = Folder::new("splice");
        base(&folder);
        for (marker, name) in [("meta_prepend", "Front"), ("meta_append", "Back")] {
            folder.file(
                &format!("{name}.sublime-syntax"),
                &format!(
                    "%YAML 1.2\n---\nname: {name}\nscope: source.{name}\n\
                     extends: Base.sublime-syntax\n\
                     contexts:\n  main:\n    - {marker}: true\n    - match: 'x'\n      scope: child.one\n"
                ),
            );
        }
        assert_eq!(
            scopes(&folder.document("Front.sublime-syntax"), "main"),
            ["child.one", "base.one", "base.two"]
        );
        assert_eq!(
            scopes(&folder.document("Back.sublime-syntax"), "main"),
            ["base.one", "base.two", "child.one"]
        );
    }

    /// Both markers in one context list is treated as *prepend*.
    ///
    /// An approximation, pinned so that changing it is a decision: the markers
    /// are entries in the list rather than keys on a rule, so there is no way
    /// to tell from the YAML which of the child's rules were meant for which
    /// end. Sublime's documentation lists `meta_prepend` first, and that is the
    /// whole of the argument for this side of it.
    #[test]
    fn both_markers_in_one_context_are_treated_as_prepend() {
        let folder = Folder::new("both-markers");
        base(&folder);
        folder.file(
            "Both.sublime-syntax",
            "%YAML 1.2\n---\nname: Both\nscope: source.both\nextends: Base.sublime-syntax\n\
             contexts:\n  main:\n    - meta_prepend: true\n    - match: 'x'\n      scope: child.one\n    - meta_append: true\n    - match: 'y'\n      scope: child.two\n",
        );
        assert_eq!(
            scopes(&folder.document("Both.sublime-syntax"), "main"),
            ["child.one", "child.two", "base.one", "base.two"]
        );
    }

    /// `extends: [a, b]` merges `a`, then `b` over it, then the child over
    /// both — "processing occurs sequentially top-to-bottom".
    ///
    /// Also an interpretation, and pinned for the same reason: upstream's docs
    /// do not say which parent wins a clash. What this asserts is that the
    /// *later* parent does, and that a context only the first parent has is
    /// still there — a merge that took the first parent's side would pass a
    /// count of loaded definitions and fail this.
    #[test]
    fn multiple_inheritance_merges_parents_left_to_right() {
        let folder = Folder::new("multiple");
        folder.file(
            "First.sublime-syntax",
            "%YAML 1.2\n---\nname: First\nscope: source.first\n\
             contexts:\n  main:\n    - match: 'a'\n      scope: first.main\n  first_only:\n    - match: 'b'\n      scope: first.only\n",
        );
        folder.file(
            "Second.sublime-syntax",
            "%YAML 1.2\n---\nname: Second\nscope: source.second\n\
             contexts:\n  main:\n    - match: 'c'\n      scope: second.main\n",
        );
        folder.file(
            "Child.sublime-syntax",
            "%YAML 1.2\n---\nname: Child\nscope: source.child\n\
             extends:\n  - First.sublime-syntax\n  - Second.sublime-syntax\n\
             contexts:\n  main:\n    - meta_append: true\n    - match: 'd'\n      scope: child.main\n",
        );
        let doc = folder.document("Child.sublime-syntax");
        assert_eq!(
            scopes(&doc, "main"),
            ["second.main", "child.main"],
            "the later parent's context won, and the child appended to it"
        );
        assert_eq!(
            scopes(&doc, "first_only"),
            ["first.only"],
            "what only the first parent had is still inherited"
        );
    }

    /// A definition that extends itself, directly or round a loop, is an error
    /// naming the file — not a build that never finishes.
    #[test]
    fn extends_that_loops_is_an_error_and_not_a_hang() {
        let folder = Folder::new("loop");
        folder.file(
            "Itself.sublime-syntax",
            "%YAML 1.2\n---\nname: Itself\nscope: source.itself\nextends: Itself.sublime-syntax\n\
             contexts:\n  main:\n    - match: 'a'\n      scope: a\n",
        );
        folder.file(
            "Ping.sublime-syntax",
            "%YAML 1.2\n---\nname: Ping\nscope: source.ping\nextends: Pong.sublime-syntax\n\
             contexts:\n  main:\n    - match: 'a'\n      scope: a\n",
        );
        folder.file(
            "Pong.sublime-syntax",
            "%YAML 1.2\n---\nname: Pong\nscope: source.pong\nextends: Ping.sublime-syntax\n\
             contexts:\n  main:\n    - match: 'b'\n      scope: b\n",
        );
        for name in ["Itself.sublime-syntax", "Ping.sublime-syntax"] {
            let why = folder.compile(name).expect_err("a loop is an error");
            assert!(why.contains("loops back to"), "{name}: {why}");
        }
    }

    /// A marker with no parent context to splice into has still said all it
    /// had to say, and is taken out of the list.
    ///
    /// Left in, it is an entry with no `match` in it, which is
    /// `MissingMandatoryKey("match")` — one of the two errors that used to
    /// account for 120 of the 198 definitions.
    #[test]
    fn a_marker_with_nothing_to_splice_into_is_stripped() {
        let folder = Folder::new("stripped");
        base(&folder);
        folder.file(
            "Child.sublime-syntax",
            "%YAML 1.2\n---\nname: Child\nscope: source.child\nextends: Base.sublime-syntax\n\
             contexts:\n  the_parent_never_heard_of_this:\n    - meta_append: true\n    - match: 'x'\n      scope: child.one\n",
        );
        let doc = folder.document("Child.sublime-syntax");
        assert_eq!(scopes(&doc, "the_parent_never_heard_of_this"), ["child.one"]);
        assert!(
            doc["contexts"]["the_parent_never_heard_of_this"][0]["meta_append"].is_badvalue(),
            "the marker is gone, not carried into the set as a rule with no match"
        );
    }

    /// A rule that both pops and embeds becomes the `set` that means the same
    /// thing — pop, then push the escape context and the embedded syntax.
    ///
    /// `syntect` reads the first of pop/push/set/embed and ignores the rest, so
    /// before this the `pop` won and the `<script>` body of every HTML file
    /// came out as plain text. Nothing reported it: it is not an error.
    #[test]
    fn pop_and_embed_become_the_set_that_means_the_same_thing() {
        let folder = Folder::new("unpop");
        folder.file(
            "Host.sublime-syntax",
            "%YAML 1.2\n---\nname: Host\nscope: source.host\n\
             contexts:\n  main:\n    - match: '<%'\n      pop: true\n      embed: 'scope:source.js'\n      embed_scope: 'source.js.embedded'\n      escape: '%>'\n      escape_captures:\n        1: punctuation.section.end\n",
        );
        let doc = folder.document("Host.sublime-syntax");
        let rule = &doc["contexts"]["main"][0];

        assert!(rule["pop"].is_badvalue(), "the pop is spent");
        assert!(rule["embed"].is_badvalue(), "and so is the embed");
        assert!(rule["embed_scope"].is_badvalue());
        assert!(rule["escape_captures"].is_badvalue());
        assert_eq!(
            rule["escape"].as_str(),
            Some("%>"),
            "escape stays: syntect reads it a second time to build the \
             with_prototype, and without it the embed could never be left"
        );

        let set = rule["set"].as_vec().expect("a set of two references");
        assert_eq!(set.len(), 2);
        assert_eq!(set[1].as_str(), Some("scope:source.js"), "the syntax is pushed last");
        let escape = set[0].as_vec().expect("the escape context, written inline");
        assert_eq!(escape[0]["meta_include_prototype"].as_bool(), Some(false));
        assert_eq!(escape[1]["meta_content_scope"].as_str(), Some("source.js.embedded"));
        assert_eq!(escape[2]["match"].as_str(), Some("%>"));
        assert_eq!(escape[2]["pop"].as_bool(), Some(true));
        assert_eq!(
            escape[2]["captures"][1].as_str(),
            Some("punctuation.section.end"),
            "escape_captures becomes the captures of the rule that pops"
        );
    }

    /// A version 2 definition's pop+embed enters the other syntax one context
    /// further in, so its `embed_scope` replaces that syntax's own scope
    /// instead of stacking with it.
    ///
    /// `syntect` does this for an `embed` it reads. This rule is about to stop
    /// being one — it becomes a `set` — so the same thing is done here, by
    /// naming the sub-context in the reference. That matters for exactly the
    /// definitions this rewrite exists for: HTML's `<script>` is a pop+embed,
    /// and HTML declares version 2.
    #[test]
    fn a_version_two_pop_embed_enters_past_the_other_syntaxs_own_scope() {
        let folder = Folder::new("embed-version");
        let host = |version: &str| {
            format!(
                "%YAML 1.2\n---\n{version}name: Host\nscope: source.host\ncontexts:\n  main:\n    - match: '<%'\n      pop: true\n      embed: 'scope:source.js'\n      embed_scope: 'source.js.embedded'\n      escape: '%>'\n"
            )
        };
        folder.file("One.sublime-syntax", &host(""));
        folder.file("Two.sublime-syntax", &host("version: 2\n"));

        let target = |name: &str| -> String {
            folder.document(name)["contexts"]["main"][0]["set"][1]
                .as_str()
                .expect("the syntax is pushed last")
                .to_string()
        };
        assert_eq!(target("One.sublime-syntax"), "scope:source.js");
        assert_eq!(target("Two.sublime-syntax"), "scope:source.js#__main");
    }

    /// An `embed` with no `escape` is left exactly as it was.
    ///
    /// It is an error `syntect` reports on its own, and rewriting it would turn
    /// a definition the build says something about into a syntax that cannot be
    /// left — every line after the embed coloured as the embedded language.
    #[test]
    fn an_embed_with_no_way_out_is_not_rewritten() {
        let folder = Folder::new("no-escape");
        folder.file(
            "Host.sublime-syntax",
            "%YAML 1.2\n---\nname: Host\nscope: source.host\n\
             contexts:\n  main:\n    - match: '<%'\n      pop: true\n      embed: 'scope:source.js'\n",
        );
        let rule = &folder.document("Host.sublime-syntax")["contexts"]["main"][0];
        assert_eq!(rule["pop"].as_bool(), Some(true));
        assert_eq!(rule["embed"].as_str(), Some("scope:source.js"));
        assert!(rule["set"].is_badvalue());
    }

    /// A definition holding none of the constructs is copied across untouched.
    ///
    /// `None` rather than a re-emitted document, and it is the answer for about
    /// a third of upstream's files: the fewer definitions whose meaning depends
    /// on this module being right, the better.
    #[test]
    fn a_definition_with_none_of_the_constructs_is_copied_untouched() {
        let folder = Folder::new("untouched");
        base(&folder);
        assert_eq!(folder.compile("Base.sublime-syntax"), Ok(None));
    }
}
