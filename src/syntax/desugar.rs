//! The parts of a `.sublime-syntax` `syntect` cannot read, rewritten into the
//! parts it can, before it ever sees the file.
//!
//! Three constructs, all of them structural rather than per-line: syntax
//! inheritance (`extends`, `meta_prepend`, `meta_append`) and an `embed` that
//! also pops. Each is a *transform of the document*, not of the parser — the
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
//! ### What is left
//!
//! What none of this fixes is the five behaviour changes `version: 2` makes
//! to `embed_scope`, `set` and `clear_scopes`. Those live in the parser, and
//! `syntect` implements the version 1 reading of all five. They are subtle
//! (a scope that stacks where it should replace) rather than structural, and
//! the set is far better off with them than without the definitions.
//!
//! Nor `branch`/`fail`, which twenty definitions use to try one reading of a
//! line and take another when it does not work out. There is no rewriting
//! that: it is backtracking, and it needs a parser that can save and restore
//! its own state. `syntect` ignores those rules, so the text they cover is
//! scoped by whatever else matches.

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
    /// How many branch points have been taken the only way they can be.
    pub branches: usize,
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
            branches: 0,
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
        self.branches += debranch(&mut doc);
        let mut out = String::new();
        YamlEmitter::new(&mut out)
            .dump(&doc)
            .map_err(|e| format!("emitting: {e:?}"))?;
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
    let Yaml::Hash(hash) = doc else { return };
    let Some(Yaml::Hash(contexts)) = hash.get_mut(&Yaml::String("contexts".into())) else {
        return;
    };
    for (_, context) in contexts.iter_mut() {
        let Yaml::Array(items) = context else { continue };
        for item in items.iter_mut() {
            unpop_embed(item);
        }
    }
}

fn unpop_embed(item: &mut Yaml) {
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

/// Turns every branch point into the first branch, and drops the rules that
/// would have backtracked to the second.
///
/// This one is an approximation, and the only one here that is. `branch_point`
/// names a place a definition may come back to: `branch` lists readings to try
/// in order, and a `fail` anywhere inside the one being tried abandons it and
/// starts the next. That is backtracking, and it needs a parser that can save
/// and restore its own state — `syntect` cannot, and there is no rewriting a
/// document into one that does not need it.
///
/// So the first branch is taken and the `fail` rules are dropped, which is the
/// reading a definition lists first because it is the common one. `CSS` writes
/// `property-or-selector` and lists the property first; inside a block, a
/// property is what it almost always is. Where the second reading was the
/// right one the text is scoped by whatever else matches, which is what
/// ignoring the branch entirely gives for *every* line — and ignoring it is
/// what `syntect` does unaided, which is why `color: red` came out
/// `invalid.illegal.unexpected-token` before this.
///
/// The alternative is to leave the twenty definitions that branch out of the
/// set. It is not on offer: `HTML` embeds `source.css` and `source.js` by
/// scope, and a scope reference only resolves inside its own set, so dropping
/// CSS and JavaScript takes `<style>` and `<script>` with them.
fn debranch(doc: &mut Yaml) -> usize {
    let Yaml::Hash(hash) = doc else { return 0 };
    let Some(Yaml::Hash(contexts)) = hash.get_mut(&Yaml::String("contexts".into())) else {
        return 0;
    };
    let key = |name: &str| Yaml::String(name.to_string());
    let mut taken = 0;
    for (_, context) in contexts.iter_mut() {
        let Yaml::Array(items) = context else { continue };
        items.retain(|item| !matches!(item, Yaml::Hash(rule) if rule.contains_key(&key("fail"))));
        for item in items.iter_mut() {
            let Yaml::Hash(rule) = item else { continue };
            let Some(Yaml::Array(branches)) = rule.get(&key("branch")).cloned() else {
                continue;
            };
            rule.remove(&key("branch"));
            rule.remove(&key("branch_point"));
            if let Some(first) = branches.into_iter().next() {
                rule.insert(key("push"), first);
                taken += 1;
            }
        }
    }
    taken
}
