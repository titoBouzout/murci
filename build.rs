//! Compiles the syntax set into the binary, from Sublime Text's own
//! definitions.
//!
//! `syntect` ships a set, and `two-face` ships a wider one on top of it, but
//! both are snapshots: they are cut when a release of those crates is cut, and
//! the definitions themselves move far more often than that. Sublime's are
//! maintained at <https://github.com/sublimehq/Packages> and are the ones the
//! format is defined by, so those are the ones the editor should be colouring
//! with. This fetches them, flattens the constructs `syntect` cannot read
//! (see `src/syntax/desugar.rs`), links the set, and writes it out as a binary dump
//! that the binary carries — so the work of reading two hundred YAML files and
//! linking six thousand contexts happens here, once, and starting the editor
//! is a `bincode` read of a few milliseconds.
//!
//! `two-face`'s definitions go in the same dump, after Sublime's: Sublime ships
//! none for Zig, Nix, Kotlin, Swift, Terraform, Svelte or a hundred other
//! things, and those are the third-party ones `bat` curates. The ones Sublime
//! *does* ship are dropped on the way in — carrying two copies of JavaScript
//! is a megabyte of binary and a second answer to every lookup — so what comes
//! out is one set with one definition per language, Sublime's wherever there
//! is a choice.
//!
//! One set rather than two on purpose. Two meant two dumps read at startup,
//! two answers to keep in a precedence order, and a definition of the user's
//! that could only `include` from the one it was merged into. It also meant
//! `two-face`'s dump had to keep the shape an unmodified `syntect` wrote it
//! in, which is what blocked adding anything to a serialized type. Read here,
//! and the fork is free.
//!
//! ### The network
//!
//! A build that cannot reach GitHub is not a build that fails. The download is
//! cached in `.syntaxes/` beside this file, keyed by the commit it came from,
//! and a build with a cache and no network uses the cache. A build with
//! neither says so — one `cargo:warning` — and produces an empty upstream set,
//! which leaves `two-face` answering for everything, exactly as before this
//! existed. `TEXTEDITOR_SYNTAXES_OFFLINE=1` skips the check outright.
//!
//! Cargo only re-runs this when this file, `src/syntax/desugar.rs` or the stamp
//! changes, so an ordinary build never touches the network. `make syntaxes`
//! removes the stamp, which is what asks for a fresh look.

#[path = "src/syntax/desugar.rs"]
mod desugar;

use std::path::{Path, PathBuf};
use std::process::Command;

use syntect::parsing::{SyntaxDefinition, SyntaxSetBuilder};

/// Sublime Text's default packages. `codeload` is GitHub's plain-file
/// endpoint, so this is one download rather than a clone of the history.
const SOURCE: &str = "https://codeload.github.com/sublimehq/Packages/tar.gz/refs/heads/master";

/// Asked what `master` currently is, so a build that already has that commit
/// does not download eight megabytes to find out it has it.
const REF: &str = "https://api.github.com/repos/sublimehq/Packages/commits/master";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/syntax/desugar.rs");
    println!("cargo:rerun-if-changed=.syntaxes/stamp");
    println!("cargo:rerun-if-env-changed=TEXTEDITOR_SYNTAXES_OFFLINE");
    println!("cargo:rerun-if-env-changed=TEXTEDITOR_SYNTAXES_SOURCE");

    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let cache = manifest.join(".syntaxes");
    let packages = cache.join("Packages");

    let fetched = fetch(&cache, &packages, &out);
    let mut report = vec![fetched];

    // Flattened and validated into `OUT_DIR`, one file at a time, because
    // `add_from_folder` gives up on the whole folder at the first definition
    // it cannot read — and one definition upstream (`ActionScript`) uses a
    // scope with more atoms than `syntect` can hold. Staging the ones that do
    // load keeps the other 197.
    let staged = out.join("packages");
    let _ = std::fs::remove_dir_all(&staged);
    let (loaded, skipped, mut ours) = stage(&packages, &staged.join("Packages"), &mut report);

    let mut builder = SyntaxSetBuilder::new();
    // Sublime keeps plain text in the older `.tmLanguage` format, so it is not
    // among the files above — and a set without it has nothing to fall back to
    // when nothing else matches, which `find_syntax_plain_text` panics over.
    builder.add_plain_text_syntax();
    ours.insert("Plain Text".to_string());
    ours.insert("text.plain".to_string());
    // Everything up to here came out of `syntect` itself rather than out of a
    // definition anybody wrote: today that is Plain Text and nothing else. The
    // status bar names the source of every syntax it offers, and "syntect" is
    // one of the four answers, so where its own end is written down beside
    // where Sublime's begin rather than guessed at as "index zero".
    let syntect_upto = builder.syntaxes().len();

    // `two-face`'s go in *first*, and Sublime's on top of them, because that
    // is the order `syntect` resolves a `scope:` reference in: `find_id` takes
    // the last syntax that answers, so that a definition added later can stand
    // in for one added earlier. Put this way round, `embed: scope:source.js`
    // inside Sublime's HTML reaches Sublime's JavaScript; the other way round
    // it reached `two-face`'s older copy, and C++ asking `source.c` for a
    // context that copy does not have came out unlinked.
    //
    // Which is also why the ones Sublime already answers for are dropped here,
    // by name and by scope, rather than left to lose a lookup.
    let before = two_face::syntax::extra_newlines().syntaxes().len();
    let duplicates = two_face::syntax::extra_newlines()
        .syntaxes()
        .iter()
        .filter(|s| ours.contains(&s.name) || ours.contains(&s.scope.build_string()))
        .count();
    let extra = builder.append_linked(two_face::syntax::extra_newlines(), |name, scope| {
        ours.contains(name) || ours.contains(&scope.build_string())
    });
    report.push(format!(
        "two-face: {before} definitions, {duplicates} of them Sublime also has, \
         {} dropped and {} kept because something else needs them",
        before - extra,
        duplicates - (before - extra),
    ));
    let sublime_from = builder.syntaxes().len();
    if loaded > 0
        && let Err(e) = builder.add_from_folder(&staged, true)
    {
        println!("cargo:warning=syntaxes: {e}");
    }

    let set = builder.build();

    // A context reference that resolved to nothing: a definition we skipped
    // that another one includes. Not fatal — that context simply matches
    // nothing — but it is the shape of a set quietly getting worse, so it is
    // counted where a person will see it.
    let unlinked = set.find_unlinked_contexts();
    for one in &unlinked {
        report.push(format!("unlinked: {one}"));
    }
    let unlinked = unlinked.len();
    let summary = format!(
        "{loaded} definitions, {skipped} skipped, {extra} from two-face, \
         {unlinked} unlinked contexts"
    );
    if skipped > 0 || unlinked > 0 {
        println!("cargo:warning=syntaxes: {summary}");
    }
    report.push(summary);
    // The same numbers again, in the one shape that is not prose. The tests
    // read this line and the person reading the report reads the one above it,
    // so rewording a sentence cannot break a test and a test cannot hold a
    // sentence still. It also says, to anything that asks, whether upstream
    // arrived at all: a machine with no network and no cache builds a set out
    // of `two-face` alone, and `definitions=0` is how the tests that are about
    // Sublime's definitions know there are none to be about.
    report.push(format!(
        "counts: definitions={loaded} skipped={skipped} from-two-face={extra} \
         unlinked={unlinked}"
    ));

    syntect::dumps::dump_to_uncompressed_file(&set, out.join("sublimehq.packdump"))
        .expect("writing the syntax dump");
    // Where Sublime's own definitions start in the set, so the editor can
    // prefer them by name without having to ask each one where it came from.
    //
    // And the `version:` each of them declared, in set order. It travels
    // beside the dump rather than in it: a dump is `bincode`, so a field added
    // to `SyntaxReference` cannot be read out of one written before it — and
    // `two-face`'s dump, read a few lines above, is exactly such a dump. Both
    // are written as source rather than as data because they are constants the
    // editor should not have to parse anything to know.
    std::fs::write(
        out.join("boundary.rs"),
        format!(
            "pub const SYNTECT_UPTO: usize = {syntect_upto};\n\
             pub const SUBLIME_FROM: usize = {sublime_from};\n\
             pub const VERSIONS: &[u8] = &{:?};\n",
            set.versions()
        ),
    )
    .expect("writing the syntax boundary");
    std::fs::write(out.join("sublimehq.report"), report.join("\n") + "\n")
        .expect("writing the syntax report");
}

/// Reads every definition under `from`, resolves what it inherits, and writes
/// the ones `syntect` can read into `to`.
///
/// The folder written is the folder linked, so the layout matters: a
/// definition names another one by a path like
/// `Packages/HTML/HTML.sublime-syntax`, and `syntect` resolves that by
/// matching the end of the path a file was loaded from. `to` therefore ends in
/// `Packages/`, and everything keeps the place it had upstream.
type Staged = (usize, usize, std::collections::HashSet<String>);

fn stage(from: &Path, to: &Path, report: &mut Vec<String>) -> Staged {
    if !from.is_dir() {
        return (0, 0, std::collections::HashSet::new());
    }
    let mut tree = desugar::Tree::read(from);
    let (mut loaded, mut skipped) = (0, 0);
    // What Sublime turns out to answer for, by name and by scope, so that the
    // set underneath can be asked to leave those out.
    let mut ours = std::collections::HashSet::new();
    for file in tree.files() {
        let Ok(rel) = file.strip_prefix(from) else {
            continue;
        };
        let flattened = match tree.compile(&file) {
            Ok(text) => text,
            Err(e) => {
                report.push(format!("skipped {}: {e}", rel.display()));
                skipped += 1;
                continue;
            }
        };
        let text = match flattened {
            Some(text) => text,
            None => match std::fs::read_to_string(&file) {
                Ok(text) => text,
                Err(e) => {
                    report.push(format!("skipped {}: {e}", rel.display()));
                    skipped += 1;
                    continue;
                }
            },
        };
        // Parsed here and thrown away: this is the question "will the set
        // still build with this in it", asked before the answer can take the
        // other 197 definitions down with it.
        match SyntaxDefinition::load_from_str(&text, true, file.to_str()) {
            Ok(definition) => {
                ours.insert(definition.name);
                ours.insert(definition.scope.build_string());
            }
            Err(e) => {
                report.push(format!("skipped {}: {e:?}", rel.display()));
                skipped += 1;
                continue;
            }
        }
        let target = to.join(rel);
        if let Some(dir) = target.parent() {
            std::fs::create_dir_all(dir).expect("staging a syntax folder");
        }
        std::fs::write(&target, text).expect("staging a syntax");
        loaded += 1;
    }
    (loaded, skipped, ours)
}

/// Brings `.syntaxes/Packages` up to date with upstream, and says what it did.
///
/// Never fatal: everything here is a best effort over a network that may not
/// be there, and the cache — or, failing that, `two-face` alone — is always a
/// working answer.
fn fetch(cache: &Path, packages: &Path, out: &Path) -> String {
    let stamp = cache.join("stamp");
    let have = std::fs::read_to_string(&stamp).unwrap_or_default();
    let have = have.trim().to_string();
    let source = std::env::var("TEXTEDITOR_SYNTAXES_SOURCE").unwrap_or_else(|_| SOURCE.into());
    let pinned = source != SOURCE;

    if std::env::var_os("TEXTEDITOR_SYNTAXES_OFFLINE").is_some() {
        return match packages.is_dir() {
            true => format!("offline, cached {have}"),
            false => "offline with no cache: two-face only".into(),
        };
    }

    // What upstream's `master` is now, as forty characters and nothing else.
    // Cheaper than the tarball by three orders of magnitude, which is what
    // makes "when it has moved" affordable to ask.
    let want = match pinned {
        true => String::new(),
        false => run(Command::new("curl").args([
            "-fsSL",
            "--max-time",
            "30",
            "-H",
            "Accept: application/vnd.github.sha",
            REF,
        ]))
        .unwrap_or_default()
        .trim()
        .to_string(),
    };
    // The corpus counts as part of being up to date: a cache from before it
    // was fetched has the definitions and none of the tests, and the download
    // is what puts them there.
    if !want.is_empty() && want == have && packages.is_dir() && cache.join("Tests").is_dir() {
        return format!("up to date at {}", &want[..want.len().min(12)]);
    }

    let archive = out.join("packages.tar.gz");
    let unpacked = out.join("unpacked");
    let _ = std::fs::remove_dir_all(&unpacked);
    if std::fs::create_dir_all(&unpacked).is_err() {
        return "could not unpack: cache kept".into();
    }
    let downloaded = run(Command::new("curl").args([
        "-fsSL",
        "--max-time",
        "300",
        "-o",
        &archive.to_string_lossy(),
        &source,
    ]))
    .and_then(|_| {
        run(Command::new("tar").args([
            "-xzf",
            &archive.to_string_lossy(),
            "-C",
            &unpacked.to_string_lossy(),
            "--strip-components=1",
        ]))
    });
    if let Err(e) = downloaded {
        let _ = std::fs::remove_dir_all(&unpacked);
        return match packages.is_dir() {
            true => format!("fetch failed ({e}), cached {have}"),
            false => {
                println!("cargo:warning=syntaxes: {e}; building with two-face's set alone");
                format!("fetch failed ({e}), no cache")
            }
        };
    }

    // The definitions, and only after the download succeeded: the cache is
    // replaced when there is something to replace it with, never emptied first
    // and then found to be unfillable. The rest of the archive is snippets,
    // themes and completions.
    let mut files = Vec::new();
    collect(&unpacked, &mut files);
    let _ = std::fs::remove_dir_all(packages);
    for file in &files {
        let Ok(rel) = file.strip_prefix(&unpacked) else {
            continue;
        };
        let target = packages.join(rel);
        if let Some(dir) = target.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::copy(file, &target);
    }

    // And upstream's own tests, which are the only oracle there is for what
    // these definitions are *supposed* to colour things. They are not compiled
    // into anything — 8 MB of sample code in a couple of hundred languages —
    // and nothing reads them at runtime; `make conformance` parses the lot,
    // which is how a prefilter that skips a search it should not get caught.
    // See `the_parser_agrees_with_the_engine_over_upstreams_own_tests`.
    let tests_at = cache.join("Tests");
    let mut tests = Vec::new();
    collect_tests(&unpacked, &mut tests);
    let _ = std::fs::remove_dir_all(&tests_at);
    for file in &tests {
        let Ok(rel) = file.strip_prefix(&unpacked) else {
            continue;
        };
        let target = tests_at.join(rel);
        if let Some(dir) = target.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::copy(file, &target);
    }
    let _ = std::fs::remove_dir_all(&unpacked);
    let _ = std::fs::remove_file(&archive);
    let _ = std::fs::write(&stamp, format!("{want}\n"));
    match want.is_empty() {
        true => format!("fetched {} definitions from {source}", files.len()),
        false => format!(
            "fetched {} definitions at {}",
            files.len(),
            &want[..want.len().min(12)]
        ),
    }
}

/// Upstream's syntax tests: a file of sample code per language, with the
/// scopes it should come out with written in the comments.
fn collect_tests(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            collect_tests(&path, out);
        } else if path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with("syntax_test"))
        {
            out.push(path);
        }
    }
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            collect(&path, out);
        } else if path.extension().is_some_and(|e| e == "sublime-syntax") {
            out.push(path);
        }
    }
}

/// A subprocess, as its standard output or a sentence about why not.
///
/// `curl` and `tar` rather than crates of our own: both ship with every
/// platform the editor builds on, the Makefile already fetches the icon font
/// with one of them, and neither belongs in the dependency tree of a text
/// editor for the sake of one build-time download.
fn run(command: &mut Command) -> Result<String, String> {
    let name = command.get_program().to_string_lossy().into_owned();
    let output = command
        .output()
        .map_err(|e| format!("{name}: {e}"))?;
    if !output.status.success() {
        let why = String::from_utf8_lossy(&output.stderr);
        let why = why.trim();
        return Err(match why.is_empty() {
            true => format!("{name}: {}", output.status),
            false => format!("{name}: {why}"),
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
