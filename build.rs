//! Compiles the syntax set into the binary, from Sublime Text's own
//! definitions.
//!
//! `syntect` ships a set, and `two-face` shipped a wider one on top of it, but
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
//! Sublime ships none for Zig, Nix, Kotlin, Swift, Terraform, Svelte or a
//! hundred other things, so a second set goes in the same dump underneath
//! theirs: the third-party definitions `bat` curates, fetched from `bat` the
//! same way Sublime's are fetched from `sublimehq`. The ones Sublime *does*
//! ship are dropped on the way in — carrying two copies of JavaScript is a
//! megabyte of binary and a second answer to every lookup — so what comes out
//! is one set with one definition per language, Sublime's wherever there is a
//! choice.
//!
//! **From their YAML, never from a dump.** `two-face` publishes that same
//! curation as a `bincode` dump built by an unmodified `syntect`, which is
//! where these used to come from, and it was a rope tying the parser's
//! serialized types to whatever shape that crate's `syntect` wrote them in: a
//! field added to `Context` or a variant inserted into `MatchOperation` made
//! the dump unreadable, which is what stood between this editor and every
//! correction upstream has made since 5.3.0. Read as YAML there is nothing to
//! be compatible with, and the parser underneath is free to change.
//!
//! One set rather than two, and one dump rather than two: two meant two reads
//! at startup, two answers to keep in a precedence order, and a definition of
//! the user's that could only `include` from the one it was merged into.
//!
//! ### The network
//!
//! A build that cannot reach GitHub is not a build that fails. Both downloads
//! are cached in `.syntaxes/` beside this file, each keyed by the commit it
//! came from, and a build with a cache and no network uses the cache. A build
//! with neither says so — one `cargo:warning` — and produces a set with Plain
//! Text in it and nothing else, which is a working editor that colours
//! nothing. `TEXTEDITOR_SYNTAXES_OFFLINE=1` skips both checks outright.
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

/// The third-party definitions, where they are curated.
///
/// `bat` is the project that keeps this list — around eighty `.sublime-syntax`
/// definitions for the languages Sublime ships none of — and it keeps it as
/// submodules pinned to a commit each, plus a few dozen files of its own.
/// Cloning it is how those pins are honoured without asking GitHub about each
/// of eighty repositories in turn.
///
/// `bat`'s own patches under `assets/patches/` are applied over the *schemes*
/// and not over the definitions — see [`fetch_extra`], which says why the two
/// are different.
const EXTRA: &str = "https://github.com/sharkdp/bat";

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
    let extra_at = cache.join("extra");
    let mut report = vec![fetched];
    let extra_fetched = fetch_extra(&cache, &extra_at, &out, &mut report);
    report.push(extra_fetched);

    // Flattened and validated into `OUT_DIR`, one file at a time, because
    // `add_from_folder` gives up on the whole folder at the first definition
    // it cannot read — and one definition upstream (`ActionScript`) uses a
    // scope with more atoms than `syntect` can hold. Staging the ones that do
    // load keeps the other 197.
    //
    // Sublime's are staged *first*, though they are added to the set second,
    // because staging is what says which languages Sublime answers for and the
    // third-party ones are then staged without those. Order of staging is
    // about knowing; order of adding is about who wins.
    let staged = out.join("packages");
    let _ = std::fs::remove_dir_all(&staged);
    let (loaded, skipped, mut ours) =
        stage(&packages, &staged.join("Packages"), &mut report, &|_, _| false);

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

    // The third-party ones go in *first*, and Sublime's on top of them, because
    // that is the order `syntect` resolves a `scope:` reference in: `find_id`
    // takes the last syntax that answers, so that a definition added later can
    // stand in for one added earlier. Put this way round, `embed: scope:source.js`
    // inside Sublime's HTML reaches Sublime's JavaScript; the other way round
    // it reached the third-party copy, and C++ asking `source.c` for a context
    // that copy does not have came out unlinked.
    //
    // Which is also why the ones Sublime already answers for never reach the
    // staging folder at all, by name and by scope, rather than being left to
    // lose a lookup.
    let extra_staged = out.join("extra");
    let _ = std::fs::remove_dir_all(&extra_staged);
    let (extra, extra_skipped, _) = stage(
        &extra_at,
        &extra_staged.join("Packages"),
        &mut report,
        &|name, scope| ours.contains(name) || ours.contains(scope),
    );
    if extra > 0
        && let Err(e) = builder.add_from_folder(&extra_staged, true)
    {
        println!("cargo:warning=syntaxes: third-party: {e}");
    }
    report.push(format!(
        "third-party: {extra} definitions, {extra_skipped} skipped or already Sublime's"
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
        "{loaded} definitions, {skipped} skipped, {extra} third-party, \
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
    // of the third-party set alone, and `definitions=0` is how the tests that
    // are about Sublime's definitions know there are none to be about.
    report.push(format!(
        "counts: definitions={loaded} skipped={skipped} third-party={extra} \
         unlinked={unlinked}"
    ));

    syntect::dumps::dump_to_uncompressed_file(&set, out.join("sublimehq.packdump"))
        .expect("writing the syntax dump");
    // Where `syntect`'s own definitions end and Sublime's begin, so the editor
    // can prefer a tier by name without having to ask each definition where it
    // came from. Written as source rather than as data because they are
    // constants the editor should not have to parse anything to know.
    //
    // The `version:` each definition declared used to travel here too, because
    // `SyntaxReference::version` had to be `#[serde(skip)]` for a dump written
    // by an unmodified `syntect` to stay readable. Nothing reads such a dump
    // any more, and upstream serializes the field, so it rides in the dump
    // like everything else.
    std::fs::write(
        out.join("boundary.rs"),
        format!(
            "pub const SYNTECT_UPTO: usize = {syntect_upto};\n\
             pub const SUBLIME_FROM: usize = {sublime_from};\n"
        ),
    )
    .expect("writing the syntax boundary");
    schemes(&cache.join("extra-themes"), &out, &mut report);
    licences(&cache.join("extra-licences"), &out, &mut report);

    std::fs::write(out.join("sublimehq.report"), report.join("\n") + "\n")
        .expect("writing the syntax report");
}

/// The colour schemes, compiled in as one dump.
///
/// A `.tmTheme` is a plist, and reading thirty of them is the sort of work
/// that has no business happening while somebody waits for a window. So they
/// are read here and written as a `ThemeSet` dump — `flate2` over `bincode`,
/// the same shape the syntax set is carried in — and the editor decompresses
/// it once, the first time somebody opens the scheme switcher.
///
/// A folder with none in it is not an error: `syntect`'s own bundled schemes
/// are still there, so a build with no network has something to colour code
/// with.
fn schemes(from: &Path, out: &Path, report: &mut Vec<String>) {
    let mut set = syntect::highlighting::ThemeSet::new();
    if from.is_dir()
        && let Err(e) = set.add_from_folder(from)
    {
        println!("cargo:warning=schemes: {e}");
    }
    report.push(format!("schemes: {} compiled in", set.themes.len()));
    syntect::dumps::dump_to_file(&set, out.join("schemes.themedump"))
        .expect("writing the scheme dump");
}

/// The licences those schemes and definitions travel under, as one document.
///
/// Read once, by somebody who asked to read it, so it is compressed and left
/// that way: half a megabyte of licence text in the binary that is never
/// decompressed on any path but that one.
fn licences(from: &Path, out: &Path, report: &mut Vec<String>) {
    use std::io::Write;
    let mut text = String::new();
    let mut count = 0;
    for (what, under) in [("Syntax definitions", "syntaxes"), ("Colour schemes", "themes")] {
        text.push_str(&format!("## {what}\n\n"));
        let mut files = Vec::new();
        collect(&from.join(under), &mut files, &|_| true);
        files.sort();
        for file in &files {
            let Ok(rel) = file.strip_prefix(from) else {
                continue;
            };
            let Ok(licence) = std::fs::read_to_string(file) else {
                continue;
            };
            text.push_str(&format!(
                "### {}\n\n```text\n{}\n```\n\n",
                rel.display(),
                licence.trim_end()
            ));
            count += 1;
        }
    }
    report.push(format!("licences: {count} compiled in"));
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    gz.write_all(text.as_bytes()).expect("compressing the licences");
    std::fs::write(
        out.join("licences.gz"),
        gz.finish().expect("compressing the licences"),
    )
    .expect("writing the licences");
}

/// Reads every definition under `from`, resolves what it inherits, and writes
/// the ones `syntect` can read into `to`.
///
/// The folder written is the folder linked, so the layout matters: a
/// definition names another one by a path like
/// `Packages/HTML/HTML.sublime-syntax`, and `syntect` resolves that by
/// matching the end of the path a file was loaded from. `to` therefore ends in
/// `Packages/`, and everything keeps the place it had upstream.
///
/// `drop_if` is asked about each definition by name and by scope, and the ones
/// it claims are never written: that is how the third-party set is staged
/// without the languages Sublime already answers for. It is asked *after* the
/// definition has been read, because a name is not knowable from a file name —
/// `cfml.sublime-syntax` is `ColdFusion`.
type Staged = (usize, usize, std::collections::HashSet<String>);

fn stage(
    from: &Path,
    to: &Path,
    report: &mut Vec<String>,
    drop_if: &dyn Fn(&str, &str) -> bool,
) -> Staged {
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
                if drop_if(&definition.name, &definition.scope.build_string()) {
                    skipped += 1;
                    continue;
                }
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
/// be there, and the cache — or, failing that, the third-party set alone — is
/// always a working answer.
fn fetch(cache: &Path, packages: &Path, out: &Path) -> String {
    let stamp = cache.join("stamp");
    let have = std::fs::read_to_string(&stamp).unwrap_or_default();
    let have = have.trim().to_string();
    let source = std::env::var("TEXTEDITOR_SYNTAXES_SOURCE").unwrap_or_else(|_| SOURCE.into());
    let pinned = source != SOURCE;

    if std::env::var_os("TEXTEDITOR_SYNTAXES_OFFLINE").is_some() {
        return match packages.is_dir() {
            true => format!("offline, cached {have}"),
            false => "offline with no cache: the third-party set only".into(),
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
                println!("cargo:warning=syntaxes: {e}; building with the third-party set alone");
                format!("fetch failed ({e}), no cache")
            }
        };
    }

    // The definitions, and only after the download succeeded: the cache is
    // replaced when there is something to replace it with, never emptied first
    // and then found to be unfillable. The rest of the archive is snippets,
    // themes and completions.
    let mut files = Vec::new();
    collect(&unpacked, &mut files, &|path| {
        path.extension().is_some_and(|e| e == "sublime-syntax")
    });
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

/// Brings `.syntaxes/extra` up to date with `bat`'s curation, and says what it
/// did.
///
/// Eighty-odd definitions for the languages Sublime ships none of, each
/// maintained in a repository of its own and pinned by `bat` to a commit. That
/// pinning is the reason this is a `git clone` and not eighty downloads: one
/// command honours eighty pins, and asking GitHub about eighty repositories one
/// at a time is both slower and rate-limited. `01_Packages` is left
/// uninitialised — it is Sublime's own, which [`fetch`] already has, and it is
/// the largest submodule of the lot.
///
/// What is kept is the YAML and nothing else: the clone is a few hundred
/// megabytes of repositories carrying documentation, screenshots and tests,
/// and what this build needs out of it is around eighty files of a few
/// kilobytes each. So the clone goes in `OUT_DIR` and is deleted, and the cache
/// holds the definitions alone.
///
/// Never fatal, like [`fetch`]: no network and no cache means a set without
/// these languages in it, which is an editor that colours a `.zig` file as
/// plain text — not a build that fails.
fn fetch_extra(cache: &Path, extra: &Path, out: &Path, report: &mut Vec<String>) -> String {
    let themes = cache.join("extra-themes");
    let licences = cache.join("extra-licences");
    let stamp = cache.join("extra-stamp");
    let have = std::fs::read_to_string(&stamp).unwrap_or_default();
    let have = have.trim().to_string();
    let short = |sha: &str| sha[..sha.len().min(12)].to_string();

    if std::env::var_os("TEXTEDITOR_SYNTAXES_OFFLINE").is_some() {
        return match extra.is_dir() {
            true => format!("third-party: offline, cached {}", short(&have)),
            false => "third-party: offline with no cache, none of them".into(),
        };
    }

    // Forty characters rather than the clone, for the same reason `fetch` asks
    // for a commit before it asks for a tarball.
    let want = run(Command::new("git").args(["ls-remote", EXTRA, "HEAD"]))
        .unwrap_or_default()
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_string();
    if !want.is_empty() && want == have && extra.is_dir() {
        return format!("third-party: up to date at {}", short(&want));
    }

    let work = out.join("bat");
    let _ = std::fs::remove_dir_all(&work);
    let at = work.to_string_lossy().into_owned();
    let cloned = run(Command::new("git").args([
        "clone",
        "--quiet",
        "--depth=1",
        EXTRA,
        &at,
    ]))
    .and_then(|_| {
        run(Command::new("git").args([
            "-C",
            &at,
            "submodule",
            "update",
            "--init",
            "--quiet",
            "--depth=1",
            "--jobs=8",
            "--",
            "assets/syntaxes/02_Extra",
            "assets/themes",
        ]))
    });
    if let Err(e) = cloned {
        let _ = std::fs::remove_dir_all(&work);
        return match extra.is_dir() {
            true => format!("third-party: fetch failed ({e}), cached {}", short(&have)),
            false => {
                println!("cargo:warning=syntaxes: {e}; building without the third-party set");
                format!("third-party: fetch failed ({e}), no cache")
            }
        };
    }

    // Only the YAML, and only after the clone succeeded: the cache is replaced
    // when there is something to replace it with. `.tmLanguage` files are left
    // where they are — `add_from_folder` reads `.sublime-syntax` and nothing
    // else, which is also what `bat` builds from.
    let syntaxes_at = work.join("assets/syntaxes/02_Extra");
    let themes_at = work.join("assets/themes");

    // `bat`'s patches, and only the ones over a `.tmTheme`.
    //
    // Its patches over *definitions* are not wanted here — half of them work
    // around bugs in `syntect`, one saying so in a comment and naming the
    // issue this editor's fork exists to fix, and the rest are about how `bat`
    // renders a file. Its patches over *schemes* are a different thing: they
    // teach a scheme the scope names modern Sublime definitions actually
    // produce. `TwoDark` is the one that matters here, because it is what this
    // editor comes up in — unpatched, its Classes rule never mentions
    // `entity.name`, and every type name in every file goes uncoloured.
    let mut patched = 0;
    let mut patches = Vec::new();
    collect(&work.join("assets/patches"), &mut patches, &|path| {
        path.to_string_lossy().ends_with(".tmTheme.patch")
    });
    patches.sort();
    for patch in &patches {
        // `patch`, not `git apply`, and this is worth writing down: the schemes
        // live in submodules, and `git apply` *silently skips* a hunk whose
        // path is inside one. It exits 0, says nothing, and changes no file —
        // which is how this shipped once with "4 of 4 patched" in the report
        // and four unpatched schemes in the dump. `--strip=0` because the
        // paths in them are already relative to `assets/`.
        match run(Command::new("patch").current_dir(work.join("assets")).args([
            "--strip=0",
            "--silent",
            "-i",
            &patch.to_string_lossy(),
        ])) {
            Ok(_) => patched += 1,
            // A patch upstream has since taken into the scheme itself no
            // longer applies, and that is the good outcome, not a build
            // failure. It is worth one line in the report either way.
            Err(e) => report.push(format!(
                "scheme patch {} did not apply: {e}",
                patch.file_name().unwrap_or_default().to_string_lossy()
            )),
        }
    }
    let mut files = Vec::new();
    collect(&syntaxes_at, &mut files, &|path| {
        path.extension().is_some_and(|e| e == "sublime-syntax")
    });
    harvest(&syntaxes_at, extra, &files);

    // The colour schemes, out of the same clone: around thirty `.tmTheme`
    // files, which is the format every scheme on the internet is written in
    // and the one the editor already reads out of the user's folder.
    let mut found = Vec::new();
    collect(&themes_at, &mut found, &|path| {
        path.extension().is_some_and(|e| e == "tmTheme")
    });
    harvest(&themes_at, &themes, &found);

    // And the licences. These are other people's work, and most of the
    // licences they are under ask to travel with it — so the file that says so
    // is fetched beside the definition it is about, and compiled in with it.
    // `Code -> Acknowledgements` is where it comes out.
    let mut notices = Vec::new();
    for (root, into) in [(&syntaxes_at, "syntaxes"), (&themes_at, "themes")] {
        let mut of = Vec::new();
        collect(root, &mut of, &|path| {
            let name = path.file_name().unwrap_or_default().to_string_lossy().to_uppercase();
            name.starts_with("LICENSE") || name.starts_with("LICENCE") || name.starts_with("COPYING")
        });
        harvest(root, &licences.join(into), &of);
        notices.extend(of);
    }

    let _ = std::fs::remove_dir_all(&work);
    let _ = std::fs::write(&stamp, format!("{want}\n"));
    format!(
        "third-party: fetched {} definitions, {} schemes ({patched} of {} \
         patched) and {} licences at {}",
        files.len(),
        found.len(),
        patches.len(),
        notices.len(),
        short(&want)
    )
}

/// Copies `files` — all of them under `from` — into `into`, keeping the shape
/// they had, and replaces whatever was there.
///
/// The replacement happens here rather than before the download, so a cache is
/// only ever emptied once there is something to fill it with.
fn harvest(from: &Path, into: &Path, files: &[PathBuf]) {
    let _ = std::fs::remove_dir_all(into);
    for file in files {
        let Ok(rel) = file.strip_prefix(from) else {
            continue;
        };
        let target = into.join(rel);
        if let Some(dir) = target.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::copy(file, &target);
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

/// Every file under `dir` that `wanted` claims, depth first.
fn collect(dir: &Path, out: &mut Vec<PathBuf>, wanted: &dyn Fn(&Path) -> bool) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            collect(&path, out, wanted);
        } else if wanted(&path) {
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
