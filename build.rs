//! Compiles the syntax set into the binary, from Sublime Text's own
//! definitions.
//!
//! `syntect` ships a set, and `two-face` shipped a wider one on top of it, but
//! both are snapshots: they are cut when a release of those crates is cut, and
//! the definitions themselves move far more often than that. Sublime's are
//! maintained at <https://github.com/sublimehq/Packages> and are the ones the
//! format is defined by, so those are the ones the editor should be colouring
//! with. This fetches them, links the set, and writes it out as a binary dump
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
//! And under those, what neither has: the languages whose definitions have a
//! repository of their own, each a row of `src/syntax/sources.json` with the
//! licence it is under. One that is gone, or is under another licence than its
//! row says, leaves the copy there is, and the build says so.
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
//! A build that cannot reach GitHub is not a build that fails. The downloads
//! are cached in `.syntaxes/` beside this file, each keyed by the commit it
//! came from, and a build with a cache and no network uses the cache. A build
//! with neither says so — one `cargo:warning` — and produces a set with Plain
//! Text in it and nothing else, which is a working editor that colours
//! nothing.
//!
//! And no build asks unless it was told to: `.syntaxes/` is committed, so the
//! same source builds the same set. `make syntaxes` is the one that asks, by
//! setting `MURCI_SYNTAXES_FETCH`, and what it brings is a diff to read.

use std::path::{Path, PathBuf};
use std::process::Command;

use syntect::parsing::{SyntaxDefinition, SyntaxSetBuilder};

/// The patterns rewritten on the way in because a backtracking engine cannot
/// answer them in time; shared with the test that checks each row still applies.
#[path = "src/syntax/untangle.rs"]
mod untangle;
#[path = "src/syntax/harvest.rs"]
mod harvest;
#[path = "src/syntax/sources.rs"]
mod sources;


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

/// The licences of the crates, gathered by `make licences`.
const CRATES: &str = "assets/licences/crates.md";

/// What a cache of `bat`'s curation holds, beyond the commit it came from.
/// Changed when this build starts keeping something it used to throw away, so
/// that a cache filled by the build before it is refetched exactly once.
const STAMP_SHAPE: &str = "+metadata";

/// The layout of a Find in Files tab, which no package ships in a form the set
/// can read.
const OURS_FIND_RESULTS: &str = include_str!("src/syntax/Find Results.sublime-syntax");

/// The repositories of what neither Sublime nor `bat` has.
const SOURCES: &str = include_str!("src/syntax/sources.json");

/// What Explorer shows of the program, and what it asks of Windows. Only where
/// it is built on Windows, whose tools make them.
#[cfg(windows)]
fn windows_resources() {
    println!("cargo:rerun-if-changed=assets/desktop/murci.ico");
    println!("cargo:rerun-if-changed=assets/desktop/murci.manifest");
    let mut resources = winresource::WindowsResource::new();
    resources
        .set_icon("assets/desktop/murci.ico")
        .set_manifest_file("assets/desktop/murci.manifest")
        .set("ProductName", "Murci")
        .set("FileDescription", "Murci")
        .set("LegalCopyright", "Copyright (C) Tito Bouzout");
    if let Err(why) = resources.compile() {
        println!("cargo:warning=murci.exe has no icon and no version: {why}");
    }
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // The files and not only the stamps: one may be put in or taken out by hand.
    for folder in ["Packages", "extra", "extra-licences", "extra-themes", "sources"] {
        println!("cargo:rerun-if-changed=.syntaxes/{folder}");
    }
    println!("cargo:rerun-if-changed={CRATES}");
    println!("cargo:rerun-if-changed=src/syntax/untangle.rs");
    println!("cargo:rerun-if-changed=src/syntax/harvest.rs");
    println!("cargo:rerun-if-changed=src/syntax/sources.rs");
    println!("cargo:rerun-if-changed=src/syntax/sources.json");
    println!("cargo:rerun-if-changed=src/syntax/Find Results.sublime-syntax");
    println!("cargo:rerun-if-env-changed=MURCI_SYNTAXES_FETCH");
    println!("cargo:rerun-if-env-changed=MURCI_SYNTAXES_SOURCE");

    #[cfg(windows)]
    windows_resources();

    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let cache = manifest.join(".syntaxes");
    let packages = cache.join("Packages");

    let fetched = fetch(&cache, &packages, &out);
    let extra_at = cache.join("extra");
    let mut report = vec![fetched];
    let extra_fetched = fetch_extra(&cache, &extra_at, &out, &mut report);
    report.push(extra_fetched);
    let sources = sources::read(SOURCES).expect("reading src/syntax/sources.json");
    fetch_sources(&cache, &sources, &out, &mut report);

    // Flattened and validated into `OUT_DIR`, one file at a time, because
    // `add_from_folder` gives up on the whole folder at the first definition
    // it cannot read. Staging the ones that do load keeps the rest.
    //
    // Sublime's are staged *first*, though they are added to the set second,
    // because staging is what says which languages Sublime answers for and the
    // third-party ones are then staged without those. Order of staging is
    // about knowing; order of adding is about who wins.
    let staged = out.join("packages");
    let _ = std::fs::remove_dir_all(&staged);
    let sublime = stage(&packages, &staged.join("Packages"), "", &mut report, &as_is, &|_, _| false);
    let (loaded, skipped) = (sublime.loaded, sublime.skipped);
    let mut ours = sublime.ours;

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
    let third_party = stage(
        &extra_at,
        &extra_staged.join("Packages"),
        "",
        &mut report,
        &as_is,
        &|name, scope| ours.contains(name) || ours.contains(scope),
    );
    let (mut extra, mut extra_skipped, mut extra_metadata) = (third_party.loaded, third_party.skipped, third_party.metadata);
    ours.extend(third_party.ours);
    let mut untangled = sublime.untangled + third_party.untangled;
    if (extra > 0 || third_party.metadata > 0)
        && let Err(e) = builder.add_from_folder(&extra_staged)
    {
        println!("cargo:warning=syntaxes: third-party: {e}");
    }
    // Then a repository at a time, each without what is there already.
    let sources_staged = out.join("sources");
    let _ = std::fs::remove_dir_all(&sources_staged);
    for source in &sources {
        let at = sources_staged.join(&source.package);
        let written = |text: &str| sources::rewritten(text, &source.written);
        let drop_if = |name: &str, scope: &str| ours.contains(name) || ours.contains(scope);
        let from = cache.join("sources").join(&source.package);
        let one = stage(&from, &at.join("Packages").join(&source.package), &source.package, &mut report, &written, &drop_if);
        if one.loaded > 0
            && let Err(e) = builder.add_from_folder(&at)
        {
            println!("cargo:warning=syntaxes: {}: {e}", source.repository);
        }
        (extra, extra_skipped, extra_metadata) = (extra + one.loaded, extra_skipped + one.skipped, extra_metadata + one.metadata);
        ours.extend(one.ours);
        untangled += one.untangled;
    }
    // Upstream rewrote a pattern a row was written for: the row is dead, and
    // whether its replacement is still slow is a question for the probe again.
    let untangle_rows = untangle::UNTANGLE.len();
    if loaded > 0 && extra > 0 && untangled != untangle_rows {
        println!(
            "cargo:warning=syntaxes: {} of {untangle_rows} untangle rows no longer match upstream",
            untangle_rows - untangled
        );
    }
    report.push(format!(
        "untangled: {untangled} of {untangle_rows} patterns rewritten"
    ));
    report.push(format!(
        "third-party: {extra} definitions, {extra_skipped} skipped or already Sublime's"
    ));
    let sublime_from = builder.syntaxes().len();
    if loaded > 0
        && let Err(e) = builder.add_from_folder(&staged)
    {
        println!("cargo:warning=syntaxes: {e}");
    }

    // The editor's own, last so nothing it names is taken for one of theirs.
    match SyntaxDefinition::load_from_str(OURS_FIND_RESULTS, Some("Find Results")) {
        Ok(definition) => builder.add(definition),
        Err(e) => println!("cargo:warning=syntaxes: Find Results: {e:?}"),
    }
    let set = builder.build();
    // What every language calls a comment and how it indents, out of the
    // `.tmPreferences` staged beside the definitions. `build` merged them
    // last-writer-wins by scope selector over paths sorted as strings, and
    // `extra/` sorts before `packages/`, so where the two disagree the answer
    // is Sublime's — the same order the definitions themselves win in.
    let mut metadata = set.metadata().clone();
    // An entry with no scope selector matches *every* language, at a weaker
    // power than any of their own — so one of them is enough to answer for all
    // three hundred, and what it answers is nothing.
    //
    // `plist` reading CDATA is why that count is zero today, and
    // this is why it is still counted. `ActionScript/ActionScript.tmPreferences`
    // used to produce one: its scope is written `<![CDATA[source.as]]>`, the
    // plist reader dropped the section, the scope came out `""`, and CSS's comment token came out `""`
    // along with every other language's — because CSS has no line comment of
    // its own and that thing matched. A file upstream could arrive with a
    // genuinely empty scope tomorrow, and the report saying `0 dropped` is what
    // makes the day it stops being zero visible.
    let scopeless = metadata
        .scoped_metadata
        .iter()
        .filter(|m| m.selector_string.trim().is_empty())
        .count();
    metadata
        .scoped_metadata
        .retain(|m| !m.selector_string.trim().is_empty());
    let scoped = metadata.scoped_metadata.len();
    let comments = metadata
        .scoped_metadata
        .iter()
        .filter(|m| m.items.line_comment.is_some() || m.items.block_comment.is_some())
        .count();

    // A context reference that resolved to nothing: a definition we skipped
    // that another one includes. Not fatal — that context simply matches
    // nothing — but it is the shape of a set quietly getting worse, so it is
    // counted where a person will see it.
    //
    // **And named, not just counted**, and never resolved by a name that is
    // like it: guessing wrong embeds one language inside another with nothing
    // to say it happened. One that was renamed gets a row in `untangle.rs`.
    let unlinked = set.find_unlinked_contexts();
    for one in &unlinked {
        report.push(format!("unlinked: {one}"));
    }
    // The scope and the sub-context, without `syntect`'s `Debug` around them:
    // a warning is one line and `ByScope { scope: <source.json>, sub_context:
    // Some("array"), with_escape: false }` is not.
    let named: Vec<String> = unlinked
        .iter()
        .map(|one| {
            let mut said = String::new();
            for (from, until, before) in [
                ("Syntax '", "'", ""),
                ("scope: ", ",", " -> "),
                ("sub_context: Some(", ")", "/"),
            ] {
                if let Some(at) = one.find(from) {
                    let rest = &one[at + from.len()..];
                    let end = rest.find(until).unwrap_or(rest.len());
                    said.push_str(before);
                    said.push_str(rest[..end].trim_matches(['"', '<', '>']));
                }
            }
            match said.is_empty() {
                true => one.clone(),
                false => said,
            }
        })
        .collect();
    let unlinked = unlinked.len();
    let summary = format!(
        "{loaded} definitions, {skipped} skipped, {extra} third-party, \
         {unlinked} unlinked contexts"
    );
    report.push(format!(
        "metadata: {} + {} files -> {scoped} scopes, \
         {comments} of them with a comment token, {scopeless} dropped for \
         having no scope",
        sublime.metadata,
        extra_metadata,
    ));
    if skipped > 0 || unlinked > 0 {
        println!("cargo:warning=syntaxes: {summary}");
    }
    if unlinked > 0 {
        // The report has the whole reference; this is the name of it.
        println!("cargo:warning=syntaxes: unresolved: {}", named.join(", "));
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
         unlinked={unlinked} scoped-metadata={scoped} comment-tokens={comments}"
    ));

    syntect::dumps::dump_to_uncompressed_file(&set, out.join("sublimehq.packdump"))
        .expect("writing the syntax dump");
    // A dump of its own, because a `SyntaxSet` does not carry its metadata
    // through serialization — `SyntaxSet::metadata` is `#[serde(skip)]`
    // upstream, and upstream's own advice is to write it separately. Read at
    // the same moment the set is, and put back on it there.
    syntect::dumps::dump_to_uncompressed_file(&metadata, out.join("sublimehq.metadump"))
        .expect("writing the metadata dump");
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
    licences(&cache, &out, &mut report);

    std::fs::write(out.join("sublimehq.report"), report.join("\n") + "\n")
        .expect("writing the syntax report");
}

/// The colour schemes, compiled in one dump each.
///
/// A `.tmTheme` is a plist, and reading thirty of them is the sort of work
/// that has no business happening while somebody waits for a window. So they
/// are read here, each written as its own `Theme` dump — `flate2` over
/// `bincode` — and listed in `schemes.rs` by name. The editor decodes only the
/// one it is colouring with; decoding all of them was most of what it did
/// before its first frame.
///
/// `syntect`'s own bundled schemes go in underneath, which is where
/// `base16-ocean`, `base16-mocha`, `base16-eighties` and `InspiredGitHub` come
/// from; where a name is in both, the fetched one is the copy somebody is still
/// maintaining. Schemes whose colours are ANSI palette indices (`ansi`,
/// `base16`, `base16-256`) are left out: written for a terminal's own sixteen
/// colours, here they come out as text with no alpha, which nobody can see.
/// They say so with an alpha of 0 (an index) or 1 (the terminal's default) —
/// not any alpha short of opaque, which also caught gruvbox's half-faded
/// foreground and hid both of its schemes.
///
/// A folder with none in it is not an error: the bundled ones are still there,
/// so a build with no network has something to colour code with.
fn schemes(from: &Path, out: &Path, report: &mut Vec<String>) {
    let mut set = syntect::highlighting::ThemeSet::load_defaults();
    let mut fetched = syntect::highlighting::ThemeSet::new();
    if from.is_dir()
        && let Err(e) = fetched.add_from_folder(from)
    {
        println!("cargo:warning=schemes: {e}");
    }
    set.themes.extend(fetched.themes);
    let mut themes: Vec<(String, syntect::highlighting::Theme)> = set
        .themes
        .into_iter()
        .filter(|(_, theme)| theme.settings.foreground.is_none_or(|c| c.a > 1))
        .collect();
    // In the order the switcher lists them, so listing is reading this table.
    themes.sort_by_key(|(name, _)| name.to_lowercase());
    report.push(format!("schemes: {} compiled in", themes.len()));

    let dir = out.join("schemes");
    std::fs::create_dir_all(&dir).expect("making the scheme folder");
    let mut table = String::from("pub static SCHEMES: &[(&str, &[u8])] = &[\n");
    for (at, (name, theme)) in themes.iter().enumerate() {
        syntect::dumps::dump_to_file(theme, dir.join(format!("{at}.themedump")))
            .expect("writing a scheme dump");
        table.push_str(&format!(
            "    ({name:?}, include_bytes!(concat!(env!(\"OUT_DIR\"), \"/schemes/{at}.themedump\"))),\n"
        ));
    }
    table.push_str("];\n");
    std::fs::write(out.join("schemes.rs"), table).expect("writing the scheme table");
}

/// The licences those schemes and definitions travel under, as one document.
///
/// Read once, by somebody who asked to read it, so it is compressed and left
/// that way: half a megabyte of licence text in the binary that is never
/// decompressed on any path but that one.
///
/// **Sublime's own is the first section and is not optional.** It covers the
/// definitions that answer for most files the editor opens, and for a long
/// time it was the one licence here that did not travel: `fetch` stages only
/// `.sublime-syntax` and `.tmPreferences` out of the archive and empties
/// `Packages/` before it writes them, so `Packages/LICENSE` was deleted by
/// every refresh and never put back. It survived in the repository only
/// because nobody had refreshed since it was committed.
fn licences(cache: &Path, out: &Path, report: &mut Vec<String>) {
    use std::io::Write;
    let extra = cache.join("extra-licences");
    let mut text = String::new();
    let mut count = 0;
    // Sublime's is read straight out of the staged package tree rather than
    // harvested into a folder of its own: it is one file beside the
    // definitions it covers, already committed with them, and a copy of it
    // somewhere else is a second place for it to go missing from. Hence the
    // predicate per section — everything under the two `extra-licences`
    // folders is a licence already, and `Packages/` is a thousand definitions
    // with one.
    let anything: &dyn Fn(&Path) -> bool = &|_| true;
    let licence: &dyn Fn(&Path) -> bool = &is_licence;
    for (what, from, wanted) in [
        ("Syntax definitions (Sublime Text)", cache.join("Packages"), licence),
        ("Syntax definitions", extra.join("syntaxes"), anything),
        ("Syntax definitions, each from its own repository", extra.join("sources"), anything),
        ("Colour schemes", extra.join("themes"), anything),
        ("The collection those two are from (bat)", extra.join("bat"), anything),
    ] {
        text.push_str(&format!("## {what}\n\n"));
        let mut files = Vec::new();
        collect(&from, &mut files, wanted);
        files.sort();
        for file in &files {
            let Ok(rel) = file.strip_prefix(&from) else {
                continue;
            };
            // Some are older than UTF-8.
            let licence = match std::fs::read(file) {
                Ok(licence) => String::from_utf8_lossy(&licence).into_owned(),
                Err(why) => {
                    println!("cargo:warning=licences: {} could not be read: {why}", file.display());
                    continue;
                }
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
    text.push_str("## Crates\n\n");
    text.push_str(&std::fs::read_to_string(CRATES).expect("reading the licences of the crates"));
    for (what, here, noticed) in [("definitions", "extra", "syntaxes"), ("schemes", "extra-themes", "themes")] {
        let folders = std::fs::read_dir(cache.join(here)).into_iter().flatten().flatten();
        let mut without: Vec<String> = folders
            .filter(|entry| entry.path().is_dir() && !extra.join(noticed).join(entry.file_name()).is_dir())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        without.sort();
        report.push(format!("licences: {what} that came with none: {}", without.join(", ")));
    }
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
/// `package` is the folder they are in there, where `from` is that folder.
/// `drop_if` is asked about each definition by name and by scope, and the ones
/// it claims are never written: that is how the third-party set is staged
/// without the languages Sublime already answers for. It is asked *after* the
/// definition has been read, because a name is not knowable from a file name —
/// `cfml.sublime-syntax` is `ColdFusion`.
struct Staged {
    loaded: usize,
    skipped: usize,
    /// `.tmPreferences` copied across. Not filtered by `drop_if`: they are
    /// keyed by scope *selector* and merged last-writer-wins, and staging is
    /// ordered so that Sublime's copy is the last writer.
    metadata: usize,
    /// How many [`untangle::UNTANGLE`] rows found their text here.
    untangled: usize,
    /// What this folder turns out to answer for, by name and by scope, so that
    /// a set staged after it can be asked to leave those out.
    ours: std::collections::HashSet<String>,
}

/// A definition as it came.
fn as_is(text: &str) -> String {
    text.to_string()
}

fn stage(
    from: &Path,
    to: &Path,
    package: &str,
    report: &mut Vec<String>,
    written: &dyn Fn(&str) -> String,
    drop_if: &dyn Fn(&str, &str) -> bool,
) -> Staged {
    let mut staged = Staged {
        loaded: 0,
        skipped: 0,
        metadata: 0,
        untangled: 0,
        ours: std::collections::HashSet::new(),
    };
    if !from.is_dir() {
        return staged;
    }
    let mut files = Vec::new();
    collect(from, &mut files, &|path| is_definition(path));
    files.sort();
    for file in &files {
        let Ok(rel) = file.strip_prefix(from) else {
            continue;
        };
        let text = match std::fs::read_to_string(file) {
            Ok(text) => written(&text),
            Err(e) => {
                report.push(format!("skipped {}: {e}", rel.display()));
                staged.skipped += 1;
                continue;
            }
        };
        let (text, untangled) = untangle::untangle(&slashed(&Path::new(package).join(rel)), &text);
        staged.untangled += untangled;
        // Parsed here and thrown away: this is the question "will the set
        // still build with this in it", asked before the answer can take the
        // other 197 definitions down with it. A definition that `extends`
        // another still passes — what it inherits is resolved by the linker,
        // in `build`, and this is only asking whether the document reads.
        match SyntaxDefinition::load_from_str(&text, file.to_str()) {
            Ok(definition) => {
                if drop_if(&definition.name, &definition.scope.build_string()) {
                    staged.skipped += 1;
                    continue;
                }
                staged.ours.insert(definition.name);
                staged.ours.insert(definition.scope.build_string());
            }
            Err(e) => {
                report.push(format!("skipped {}: {e:?}", rel.display()));
                staged.skipped += 1;
                continue;
            }
        }
        let target = to.join(rel);
        if let Some(dir) = target.parent() {
            std::fs::create_dir_all(dir).expect("staging a syntax folder");
        }
        std::fs::write(&target, text.as_ref()).expect("staging a syntax");
        staged.loaded += 1;
    }

    // And the metadata, copied rather than read: `add_from_folder` picks a
    // `.tmPreferences` up out of the folder it is linking, so the two have to
    // arrive together and keep the shape they had upstream.
    let mut prefs = Vec::new();
    collect(from, &mut prefs, &|path| is_metadata(path));
    prefs.sort();
    for file in &prefs {
        let Ok(rel) = file.strip_prefix(from) else {
            continue;
        };
        let target = to.join(rel);
        if let Some(dir) = target.parent() {
            std::fs::create_dir_all(dir).expect("staging a metadata folder");
        }
        if std::fs::copy(file, &target).is_ok() {
            staged.metadata += 1;
        }
    }
    staged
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
    let source = std::env::var("MURCI_SYNTAXES_SOURCE").unwrap_or_else(|_| SOURCE.into());
    let pinned = source != SOURCE;

    if !is_asked("sublime") {
        return match packages.is_dir() {
            true => format!("not asked to fetch, cached {have}"),
            false => "not asked to fetch and no cache: the third-party set only".into(),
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
    if want.is_empty() && !pinned && packages.is_dir() {
        return not_refreshed(format!("could not ask what there is now, cached {have}"));
    }
    // The corpus and the metadata count as part of being up to date: a cache
    // from before either was fetched has the definitions and none of them, and
    // the download is what puts them there. Asked of the cache rather than
    // remembered in the stamp — the stamp says which *commit* is here, and
    // "which files of it" is a question the folder can answer itself.
    if !want.is_empty()
        && want == have
        && packages.is_dir()
        && cache.join("Tests").is_dir()
        && has_metadata(packages)
    {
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
            true => not_refreshed(format!("fetch failed ({e}), cached {have}")),
            false => {
                println!("cargo:warning=syntaxes: {e}; building with the third-party set alone");
                format!("fetch failed ({e}), no cache")
            }
        };
    }

    // The definitions and their metadata, and only after the download
    // succeeded: the cache is replaced when there is something to replace it
    // with, never emptied first and then found to be unfillable. The rest of
    // the archive is snippets, themes and completions.
    let mut files = Vec::new();
    collect(&unpacked, &mut files, &|path| {
        is_definition(path) || is_metadata(path) || is_licence(path)
    });
    // And upstream's own tests, which are the only oracle there is for what
    // these definitions are *supposed* to colour things. They are not compiled
    // into anything — 8 MB of sample code in a couple of hundred languages —
    // and nothing reads them at runtime; `make conformance` parses the lot,
    // which is how a prefilter that skips a search it should not get caught.
    // See `the_parser_agrees_with_the_engine_over_upstreams_own_tests`.
    let tests_at = cache.join("Tests");
    let mut tests = Vec::new();
    collect_tests(&unpacked, &mut tests);
    let kept = harvest(&unpacked, packages, &files).and_then(|()| harvest(&unpacked, &tests_at, &tests));
    let _ = std::fs::remove_dir_all(&unpacked);
    let _ = std::fs::remove_file(&archive);
    // Unstamped, so that the next look fetches what is missing.
    if let Err(why) = kept.and_then(|()| std::fs::write(&stamp, format!("{want}\n"))) {
        println!("cargo:warning=syntaxes: not all of them were kept: {why}");
        return format!("fetched, and not all of it could be kept ({why})");
    }
    let (definitions, prefs) = files.iter().fold((0, 0), |(d, p), file| match is_definition(file) {
        true => (d + 1, p),
        false => (d, p + 1),
    });
    match want.is_empty() {
        true => format!("fetched {definitions} definitions and {prefs} metadata files from {source}"),
        false => format!(
            "fetched {definitions} definitions and {prefs} metadata files at {}",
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

    if !is_asked("bat") {
        return match extra.is_dir() {
            true => format!("third-party: not asked to fetch, cached {}", short(&have)),
            false => "third-party: not asked to fetch and no cache, none of them".into(),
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
    // The commit, and what this build knows to keep of it. `bat` curates
    // definitions and may or may not curate a `.tmPreferences` beside any of
    // them, so "does the cache hold one" is not a question that can be asked of
    // the folder the way it can of Sublime's — a fetch that found none would
    // ask again on every build forever. The token in the stamp says it instead:
    // a cache filled before this build knew to keep them does not match, and
    // one filled after does, whether or not there was anything to keep.
    let want_stamp = format!("{want} {STAMP_SHAPE}");
    if want.is_empty() && extra.is_dir() {
        return not_refreshed(format!("third-party: could not ask what there is now, cached {}", short(&have)));
    }
    if !want.is_empty() && want_stamp == have && extra.is_dir() {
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
            true => not_refreshed(format!("third-party: fetch failed ({e}), cached {}", short(&have))),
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
        is_definition(path) || is_metadata(path)
    });
    let mut kept = harvest(&syntaxes_at, extra, &files);
    let definitions = files.iter().filter(|f| is_definition(f)).count();

    // The colour schemes, out of the same clone: around thirty `.tmTheme`
    // files, which is the format every scheme on the internet is written in
    // and the one the editor already reads out of the user's folder.
    let mut found = Vec::new();
    collect(&themes_at, &mut found, &|path| {
        path.extension().is_some_and(|e| e == "tmTheme")
    });
    kept = kept.and_then(|()| harvest(&themes_at, &themes, &found));

    // And the licences. These are other people's work, and most of the
    // licences they are under ask to travel with it — so the file that says so
    // is fetched beside the definition it is about, and compiled in with it.
    // `Code -> Acknowledgements` is where it comes out.
    let mut notices = Vec::new();
    for (root, into) in [(&syntaxes_at, "syntaxes"), (&themes_at, "themes")] {
        let mut of = Vec::new();
        collect(root, &mut of, &is_licence);
        // Some say it in what introduces them, and nowhere else.
        for folder in std::fs::read_dir(root).into_iter().flatten().flatten().map(|entry| entry.path()) {
            if folder.is_dir() && !of.iter().any(|licence| licence.starts_with(&folder)) {
                let says_it = |path: &PathBuf| std::fs::read_to_string(path).is_ok_and(|text| text.to_lowercase().contains("license"));
                let is_introduction = |path: &PathBuf| path.file_stem().is_some_and(|name| name.eq_ignore_ascii_case("readme"));
                let files = std::fs::read_dir(&folder).into_iter().flatten().flatten().map(|entry| entry.path());
                of.extend(files.filter(is_introduction).filter(says_it));
            }
        }
        kept = kept.and_then(|()| harvest(root, &licences.join(into), &of));
        notices.extend(of);
    }
    // And of what is `bat`'s own among them.
    let own: Vec<PathBuf> = std::fs::read_dir(&work).into_iter().flatten().flatten().map(|entry| entry.path()).filter(|path| is_licence(path)).collect();
    kept = kept.and_then(|()| harvest(&work, &licences.join("bat"), &own));
    notices.extend(own);

    let _ = std::fs::remove_dir_all(&work);
    if let Err(why) = kept.and_then(|()| std::fs::write(&stamp, format!("{want_stamp}\n"))) {
        println!("cargo:warning=syntaxes: not all of the third-party ones were kept: {why}");
        return format!("third-party: fetched, and not all of it could be kept ({why})");
    }
    format!(
        "third-party: fetched {} definitions, {} schemes ({patched} of {} \
         patched) and {} licences at {}",
        definitions,
        found.len(),
        patches.len(),
        notices.len(),
        short(&want)
    )
}

/// Brings each repository of `sources.json` up to date, and says what it did.
///
/// A clone without its files, and then only those that are kept: some of them
/// are a definition of a few kilobytes in somebody's whole website. One that is
/// gone, or is under another licence than its row says, leaves the copy there
/// is. Never fatal, like [`fetch`].
fn fetch_sources(cache: &Path, sources: &[sources::Source], out: &Path, report: &mut Vec<String>) {
    let commits = cache.join("sources/commits");
    let had = std::fs::read_to_string(&commits).unwrap_or_default();
    let had: std::collections::BTreeMap<&str, &str> = had.lines().filter_map(|line| line.split_once(' ')).collect();
    if !is_asked("sources") {
        report.push(format!("sources: not asked to fetch, {} cached", had.len()));
        return;
    }
    let work = out.join("fetched");
    let _ = std::fs::remove_dir_all(&work);
    // Waiting for the network is most of it.
    let at_once = 8;
    let fetched: Vec<Result<String, String>> = sources
        .chunks(at_once)
        .flat_map(|some| {
            std::thread::scope(|scope| {
                let all: Vec<_> = some
                    .iter()
                    .map(|source| {
                        let (had, work) = (had.get(source.repository.as_str()).copied(), work.join(&source.package));
                        scope.spawn(move || fetch_source(cache, source, had, &work))
                    })
                    .collect();
                all.into_iter().map(|one| one.join().unwrap_or_else(|_| Err("it could not be fetched".into()))).collect::<Vec<_>>()
            })
        })
        .collect();
    let _ = std::fs::remove_dir_all(&work);
    let mut now = String::new();
    for (source, fetched) in sources.iter().zip(fetched) {
        let had = had.get(source.repository.as_str());
        let commit = match fetched {
            Ok(commit) => Some(commit),
            Err(why) => {
                report.push(not_refreshed(format!("{}: {why}, {}", source.repository, if had.is_some() { "cached" } else { "none of it" })));
                had.map(|had| had.to_string())
            }
        };
        if let Some(commit) = commit {
            now.push_str(&format!("{} {commit}\n", source.repository));
        }
    }
    report.push(format!("sources: {} of {}", now.lines().count(), sources.len()));
    if let Err(why) = std::fs::write(&commits, now) {
        println!("cargo:warning=syntaxes: which commits they are of was not kept: {why}");
    }
}

/// One of them, and the commit it is at.
fn fetch_source(cache: &Path, source: &sources::Source, had: Option<&str>, work: &Path) -> Result<String, String> {
    let into = cache.join("sources").join(&source.package);
    let address = format!("https://github.com/{}", source.repository);
    let said = run(Command::new("git").env("GIT_TERMINAL_PROMPT", "0").args(["ls-remote", &address, "HEAD"]))?;
    let commit = said.split_whitespace().next().ok_or("it has nothing in it")?.to_string();
    let has_all = into.is_dir() && source.files.iter().all(|file| into.join(file).is_file());
    if had == Some(&commit) && has_all {
        return Ok(commit);
    }
    let here = |file: &String| format!("/{}", Path::new(&source.folder).join(file).display());
    let mut wanted: Vec<String> = match source.files.is_empty() {
        true => ["sublime-syntax", "tmPreferences"].map(|ending| format!("{}/**/*.{ending}", source.folder)).to_vec(),
        false => source.files.iter().map(here).collect(),
    };
    wanted.extend(source.notices.iter().chain(&source.licence_in).map(|file| format!("/{file}")));
    wanted.extend(["/LICEN*", "/Licen*", "/COPYING*"].map(str::to_string));
    sparse(&address, work, &wanted)?;

    // Whose licence it is before anything of it is kept.
    let mut notices = Vec::new();
    match &source.licence_in {
        Some(file) => notices.push(work.join(file)),
        None => notices.extend(std::fs::read_dir(work).map_err(|why| why.to_string())?.flatten().map(|entry| entry.path()).filter(|path| path.is_file() && is_licence(path))),
    }
    let is_under = |path: &PathBuf| std::fs::read_to_string(path).is_ok_and(|text| sources::licence_of(&text) == Some(source.licence.as_str()));
    if !notices.iter().any(is_under) {
        return Err(format!("its licence is not {} any more", source.licence));
    }
    notices.extend(source.notices.iter().map(|file| work.join(file)));
    let licences = cache.join("extra-licences/sources").join(&source.package);
    let from = work.join(&source.folder);
    let mut files = Vec::new();
    collect(&from, &mut files, &|path| is_definition(path) || is_metadata(path));
    // What only its own tests are made of.
    files.retain(|path| path.strip_prefix(&from).is_ok_and(|rel| !rel.starts_with("test") && !rel.starts_with("tests")));
    if let Some(repository) = &source.licences_from {
        let each = licences_of_each(repository, source, &files, &work.with_extension("licences"))?;
        files = each.iter().map(|(file, _)| file.clone()).collect();
        let texts: Vec<PathBuf> = each.into_iter().map(|(_, text)| text).collect();
        harvest(&work.with_extension("licences"), &licences.with_extension("each"), &texts).map_err(|why| why.to_string())?;
    }
    harvest(&from, &into, &files).and_then(|()| harvest(work, &licences, &notices)).map_err(|why| why.to_string())?;
    Ok(commit)
}

/// The definitions whose own licence may come in, each with the file that says
/// it: Linguist keeps one for every grammar it has.
fn licences_of_each(repository: &str, source: &sources::Source, files: &[PathBuf], work: &Path) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    let texts = "vendor/licenses/git_submodule";
    sparse(&format!("https://github.com/{repository}"), work, &["/grammars.yml".into(), format!("/{texts}/*")])?;
    let table = std::fs::read_to_string(work.join("grammars.yml")).map_err(|why| why.to_string())?;
    let grammars = sources::grammars(&table);
    let mut each = Vec::new();
    for file in files {
        let scope = file.file_stem().unwrap_or_default().to_string_lossy();
        let notice = grammars.get(&*scope).map(|name| work.join(texts).join(format!("{name}.dep.yml")));
        let text = notice.as_ref().and_then(|notice| std::fs::read_to_string(notice).ok()).unwrap_or_default();
        match notice.filter(|_| sources::is_permissive(sources::noticed(&text))) {
            Some(notice) => each.push((file.clone(), notice)),
            None => println!("cargo:warning=syntaxes: {}: {scope} left out, under {:?}", source.repository, sources::noticed(&text)),
        }
    }
    Ok(each)
}

/// A clone of only the files that match these, as `.gitignore` writes them.
fn sparse(address: &str, work: &Path, wanted: &[String]) -> Result<(), String> {
    let _ = std::fs::remove_dir_all(work);
    let at = work.to_string_lossy().into_owned();
    run(Command::new("git").env("GIT_TERMINAL_PROMPT", "0").args(["clone", "--quiet", "--depth=1", "--filter=blob:none", "--no-checkout", address, &at]))?;
    run(Command::new("git").args(["-C", &at, "sparse-checkout", "set", "--no-cone"]).args(wanted))?;
    run(Command::new("git").args(["-C", &at, "checkout", "--quiet"])).map(drop)
}

/// Whether `make syntaxes` is asking what there is of this: everything, or the
/// one it names.
fn is_asked(what: &str) -> bool {
    std::env::var("MURCI_SYNTAXES_FETCH").is_ok_and(|asked| asked == "1" || asked == what)
}

/// Somebody asked for what is new and has what there was: said, and not only reported.
fn not_refreshed(why: String) -> String {
    println!("cargo:warning=syntaxes: {}", why.replace('\n', " "));
    why
}

fn harvest(from: &Path, into: &Path, files: &[PathBuf]) -> std::io::Result<()> {
    harvest::harvest(from, into, files, |folder| match std::fs::remove_dir_all(folder) {
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => Ok(()),
        done => done,
    })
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

/// A relative path with `/` between its parts, as the untangle rows name files.
fn slashed(rel: &Path) -> String {
    let parts: Vec<_> = rel.iter().map(|part| part.to_string_lossy()).collect();
    parts.join("/")
}

fn is_definition(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "sublime-syntax")
}

/// A `.tmPreferences`: what a language calls a comment and how it indents.
///
/// Sublime keeps these beside the definitions — one per package, sometimes
/// several — and `syntect` reads them into a `Metadata` keyed by scope
/// selector. They are the answer to "what does Ctrl+/ insert in a Zig file",
/// for every language rather than the twenty-one the `Language` enum has rows
/// for, so they are fetched, staged and dumped exactly like the definitions.
///
/// Most of them are about things this editor does not have — symbol lists,
/// folding — and `syntect` drops those on the way in: a file with none of the
/// indentation or `shellVariables` keys becomes nothing. Keeping them anyway
/// is one copy of a small plist and no judgement here about which of upstream's
/// keys matter.
fn is_metadata(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "tmPreferences")
}

/// A licence, however it is spelled. Other people's work travels with the file
/// that says what may be done with it — the licence rule — and that is as true
/// of Sublime's own definitions as of the third-party set, which had been
/// harvesting these all along while the primary set threw its one away.
fn is_licence(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy().to_uppercase();
    name.starts_with("LICENSE") || name.starts_with("LICENCE") || name.starts_with("COPYING")
}

/// Is there at least one of them under `dir`? What says a cache was filled by
/// a build that already knew to keep them.
fn has_metadata(dir: &Path) -> bool {
    let mut found = Vec::new();
    collect(dir, &mut found, &|path| is_metadata(path));
    !found.is_empty()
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
