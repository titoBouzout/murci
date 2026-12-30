//! Refreshing the user's folder of Sublime syntax definitions from upstream.
//!
//! The editor ships a syntax set, but it is a snapshot: languages move, and
//! Sublime's own definitions are maintained far more often than a release of
//! this editor is cut. This fetches the current ones into
//! the user folder's `syntaxes/`, which is layered over the built-in set,
//! so an update is the user's copy winning rather than the binary changing.
//!
//! A one-shot thread, like every other thing here that touches the outside
//! world: two subprocesses to fetch and unpack, then a copy this side of the
//! process boundary, streaming what it is doing back as `Action`s.
//!
//! What lands in the folder is `Packages/<Package>/<Name>.sublime-syntax`, and
//! the `Packages/` level matters: definitions reference each other by paths
//! like `Packages/HTML/HTML.sublime-syntax`, and syntect resolves those by
//! matching the end of the path a file was loaded from. Flattening the tree
//! would break every cross-package `include`, which is most of the embedding.
//!
//! What is *written* is not quite what was downloaded: every definition goes
//! through [`crate::syntax::untangle`], as `build.rs` does, or it would shadow
//! a compiled-in one whose catastrophic patterns had been rewritten — a folder
//! that makes the editor worse, which is the one thing this command must not do.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crossbeam_channel::Sender;

use syntect::parsing::SyntaxDefinition;

use crate::state::action::Action;
use crate::state::progress::{Ended, Work};
use crate::state::shelf::Job;
use crate::workers::fs::FsHandle;

/// Files copied out of the archive. A cap, not an expectation: the archive is
/// a few hundred definitions, and anything wildly past that is not the archive
/// we think it is.
const MAX_FILES: usize = 4000;

const STOPPED: &str = "stopped";

pub fn run(actions: &Sender<Action>, fs: &FsHandle, dir: PathBuf, source: String) {
    let (actions, fs) = (actions.clone(), fs.clone());
    std::thread::Builder::new()
        .name("syntaxes".into())
        .spawn(move || {
            let cancel = Arc::new(AtomicBool::new(false));
            let task = Work::new("Fetching syntax definitions").stopped_at(&cancel).start(&actions);
            let updated = update(&actions, &fs, &dir, &source, &cancel);
            task.finish(Ended::of(&updated, &cancel));
            let stopped = updated.is_err() && cancel.load(Ordering::Relaxed);
            let (ok, detail) = match updated {
                Ok(count) => (true, format!("{count} definitions")),
                Err(err) => (false, err),
            };
            let _ = actions.send(Action::InstallFinished {
                job: Job::Syntaxes,
                ok,
                stopped,
                detail,
            });
        })
        .expect("spawn syntaxes thread");
}

fn say(actions: &Sender<Action>, line: impl Into<String>) {
    let _ = actions.send(Action::InstallOutput {
        job: Job::Syntaxes,
        line: line.into(),
    });
}

fn update(actions: &Sender<Action>, fs: &FsHandle, dir: &Path, source: &str, cancel: &AtomicBool) -> Result<usize, String> {
    // Beside the folder and on its disk, never in it: what is in it is loaded.
    let staging = dir.with_extension("download");
    crate::disk::clear(&staging)?;
    std::fs::create_dir_all(&staging).map_err(|e| format!("{}: {e}", staging.display()))?;
    let updated = fetch(actions, &staging, source, cancel).and_then(|()| take(actions, fs, dir, &staging, cancel));
    match crate::disk::clear(&staging) {
        Err(left) if updated.is_ok() => say(actions, format!("\nleft behind: {left}")),
        _ => {}
    }
    updated
}

fn fetch(actions: &Sender<Action>, staging: &Path, source: &str, cancel: &AtomicBool) -> Result<(), String> {
    const ARCHIVE: &str = "Packages.tar.gz";
    // By what they are called there: see `Plan::folder`.
    step(actions, cancel, staging, &["curl", "-fsSL", "-o", ARCHIVE, source])?;
    step(actions, cancel, staging, &["tar", "-xzf", ARCHIVE])
}

/// Put what was unpacked in `staging` in the place of the last ones, which stand
/// until all of these are ready.
fn take(actions: &Sender<Action>, fs: &FsHandle, dir: &Path, staging: &Path, cancel: &AtomicBool) -> Result<usize, String> {
    // One directory, named for the branch it came from.
    let root = std::fs::read_dir(staging)
        .map_err(|e| format!("{}: {e}", staging.display()))?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| path.is_dir())
        .ok_or_else(|| "the archive unpacked to nothing".to_string())?;

    let fresh = staging.join("fresh");
    let Report { copied, taken, skipped } = copy_syntaxes(&root, &fresh, cancel)?;
    if copied == 0 {
        return Err(format!("none of these {} packages can be read by this editor", skipped.len()));
    }
    let _quiet = fs.quiet().wait();
    // The last moment nothing has changed.
    if cancel.load(Ordering::Relaxed) {
        return Err(STOPPED.into());
    }
    // Replaced wholesale rather than merged: a definition deleted upstream that
    // lingers would go on shadowing the built-in one forever.
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    crate::disk::swap(&dir.join("Packages"), &fresh, &staging.join("old"), || ())?;

    say(
        actions,
        format!(
            "\n{copied} definitions in {} packages: {}",
            taken.len(),
            taken.join(", ")
        ),
    );
    if !skipped.is_empty() {
        say(
            actions,
            format!(
                "\n{} packages left alone — they use syntax features this editor cannot read,\nand half a package colours worse than none. The built-in definitions stand:\n{}",
                skipped.len(),
                skipped.join(", ")
            ),
        );
    }
    Ok(copied)
}

/// What the copy did, package by package.
struct Report {
    copied: usize,
    taken: Vec<String>,
    skipped: Vec<String>,
}

/// Copy the packages this editor can actually read, all-or-nothing per
/// package, mirroring the paths they had inside the archive.
///
/// Two things make this shape load-bearing. Definitions reference each other
/// as `Packages/<Package>/<Name>.sublime-syntax`, and the nesting goes deeper
/// than one level: PHP, Markdown, Perl and Makefile each keep an `Embeddings/`
/// folder holding the definitions that make *their* embedding work. Flatten
/// any of it and the references stop resolving.
///
/// And a package is taken whole or not at all. A package where only some files
/// parse is the bad case: the main definition would override a built-in one
/// that works, while the embedded definitions it delegates to are missing. A
/// language coloured half-right by a definition we chose over a working one is
/// worse than leaving the working one alone.
fn copy_syntaxes(root: &Path, destination: &Path, cancel: &AtomicBool) -> Result<Report, String> {
    let mut report = Report {
        copied: 0,
        taken: Vec::new(),
        skipped: Vec::new(),
    };
    let packages = std::fs::read_dir(root).map_err(|e| format!("{}: {e}", root.display()))?;
    let mut packages: Vec<PathBuf> = packages
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    packages.sort();

    for package in packages {
        if cancel.load(Ordering::Relaxed) {
            return Err(STOPPED.into());
        }
        let Some(name) = package.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        let mut files = Vec::new();
        let readable = collect(root, &package, &mut files, 0);
        if files.is_empty() {
            continue;
        }
        if !readable {
            report.skipped.push(name);
            continue;
        }
        if report.copied + files.len() > MAX_FILES {
            report.skipped.push(name);
            continue;
        }
        for (file, text) in &files {
            let relative = file.strip_prefix(root).map_err(|e| e.to_string())?;
            let into = destination.join(relative);
            if let Some(parent) = into.parent() {
                std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
            }
            std::fs::write(&into, text).map_err(|e| format!("{}: {e}", into.display()))?;
            report.copied += 1;
        }
        report.taken.push(name);
    }
    Ok(report)
}

/// Deep enough for `<Package>/Embeddings/<Name>` and a little slack; a bound
/// rather than an expectation, so a cycle cannot walk forever.
const MAX_DEPTH: usize = 8;

/// Every syntax definition under `from` as the text to write for it, and
/// whether this parser can read all of them.
///
/// The loader at startup takes the folder or leaves it, so what is checked is
/// the untangled text — the bytes that will be written — not the archive's.
fn collect(root: &Path, from: &Path, files: &mut Vec<(PathBuf, String)>, depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    let Ok(entries) = std::fs::read_dir(from) else {
        return false;
    };
    let mut readable = true;
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        // `file_type` rather than `is_dir`, so a symlink is skipped instead of
        // followed: an archive is not a thing to chase pointers out of.
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            readable &= collect(root, &path, files, depth + 1);
            continue;
        }
        if !kind.is_file() || path.extension().is_none_or(|e| e != "sublime-syntax") {
            continue;
        }
        // `extends` and `meta_*` stay as written: the linker resolves what a file inherits.
        let Ok(source) = std::fs::read_to_string(&path) else {
            readable = false;
            continue;
        };
        // Untangle rows name a file as `<Package>/<Name>`, relative to the archive's root.
        let named = path.strip_prefix(root).map(|rel| {
            rel.iter().map(|part| part.to_string_lossy()).collect::<Vec<_>>().join("/")
        });
        let text = match &named {
            Ok(named) => crate::syntax::untangle::untangle(named, &source).0.into_owned(),
            Err(_) => source,
        };
        if SyntaxDefinition::load_from_str(&text, path.to_str()).is_ok() {
            files.push((path, text));
        } else {
            readable = false;
        }
    }
    readable
}

/// One subprocess, its output streamed as it arrives.
fn step(actions: &Sender<Action>, cancel: &AtomicBool, dir: &Path, argv: &[&str]) -> Result<(), String> {
    crate::workers::program::run(argv, &[], Some(dir), cancel, |line| say(actions, line))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An update that fails or is stopped leaves the definitions there were, and
    /// nothing of its own.
    #[test]
    fn an_update_takes_the_place_of_the_last_one_or_changes_nothing() {
        let home = crate::testing::temp_path("syntaxes-update");
        let (dir, archive) = (home.join("syntaxes"), home.join("served"));
        let packages = dir.join("Packages");
        std::fs::create_dir_all(packages.join("Old")).unwrap();
        std::fs::write(packages.join("Old/Old.sublime-syntax"), "old").unwrap();
        let serve = |text: &str| {
            std::fs::create_dir_all(archive.join("main/Pear")).unwrap();
            std::fs::write(archive.join("main/Pear/Pear.sublime-syntax"), text).unwrap();
        };
        let (tx, _rx) = crossbeam_channel::unbounded();
        let fs = crate::workers::Workers::new().0.fs.clone();
        let is_old = || packages.join("Old/Old.sublime-syntax").exists() && !packages.join("Pear").exists();
        let staging = dir.with_extension("download");
        let unpack = || {
            std::fs::create_dir_all(&staging).unwrap();
            std::fs::rename(archive.join("main"), staging.join("main")).unwrap();
        };

        serve("contexts: [broken");
        unpack();
        assert!(take(&tx, &fs, &dir, &staging, &AtomicBool::new(false)).is_err());
        assert!(is_old());

        let pear = "%YAML 1.2\n---\nname: Pear\nscope: source.pear\ncontexts:\n  main:\n    - match: pear\n      scope: keyword.pear\n";
        crate::disk::clear(&staging).unwrap();
        serve(pear);
        unpack();
        assert_eq!(take(&tx, &fs, &dir, &staging, &AtomicBool::new(true)), Err(STOPPED.into()));
        assert!(is_old(), "stopped after the download");

        crate::disk::clear(&staging).unwrap();
        serve(pear);
        unpack();
        assert_eq!(take(&tx, &fs, &dir, &staging, &AtomicBool::new(false)), Ok(1));
        assert!(packages.join("Pear/Pear.sublime-syntax").exists() && !packages.join("Old").exists());

        // Nothing there to fetch, and what is loaded holds nothing of the try.
        let nowhere = format!("file://{}", home.join("nothing").display());
        assert!(update(&tx, &fs, &dir, &nowhere, &AtomicBool::new(false)).is_err());
        assert!(!staging.exists() && packages.join("Pear").exists());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    }

    /// The real thing, against the real archive — so it is `#[ignore]`d and
    /// not part of `make check`. Run it with
    /// `cargo test -- --ignored syntaxes` when the source, or the shape of
    /// what it serves, might have moved under us.
    ///
    /// What it guards is the part that degrades silently: definitions
    /// reference each other by path, so a copy that reshapes the tree or takes
    /// half a package loads without complaint and simply stops embedding
    /// anything.
    #[test]
    #[ignore = "downloads from the network"]
    fn a_real_update_lands_a_set_that_links() {
        let dir = crate::testing::temp_root().join("murci-syntaxes-test");
        let _ = crate::workers::delete::dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");

        let (tx, rx) = crossbeam_channel::unbounded();
        let copied = update(&tx, &crate::workers::Workers::new().0.fs, &dir, &crate::user::external::External::default().syntaxes, &AtomicBool::new(false)).expect("update");
        drop(tx);
        assert!(copied > 0);
        let said: Vec<String> = rx
            .iter()
            .filter_map(|a| match a {
                Action::InstallOutput { line, .. } => Some(line),
                _ => None,
            })
            .collect();
        assert!(!said.is_empty(), "it said nothing about what it did");

        assert!(!dir.with_extension("download").exists(), "staging was left behind");

        // Only syntax definitions came across.
        let stray = walk(&dir.join("Packages"))
            .filter(|p| p.extension().is_none_or(|e| e != "sublime-syntax"))
            .count();
        assert_eq!(stray, 0, "the copy brought files that are not syntaxes");

        // Every package that was taken has to load, whole, on top of the set
        // the editor actually ships — that is the promise package-atomicity
        // makes, and layering it on anything else would be testing a set
        // nobody runs. An unresolved reference is a context the parser cannot
        // enter, and it fails at colouring time rather than here.
        let mut builder = crate::syntax::sublime::compiled_set().into_builder();
        builder.add_from_folder(&dir).expect("the folder loads");
        let set = builder.build();
        // What the build itself reports and accepts is allowed here too, and
        // nothing else. A *new* unresolved reference is what this is watching
        // for, so it is the unresolved *scope* that is asserted and not a
        // count: upstream adding another reference to a scope nobody declares
        // is not a regression, and one definition losing a reference to
        // another is, however the two happen to add up.
        //
        // - `<text.html>`: Ruby and its Rails/HAML variants ask for it, and
        //   Sublime's HTML declares `text.html.basic`. Several 3-atom
        //   candidates tie, so guessing one embeds Markdown in a heredoc.
        // - `<source.json>`: `Dockerfile (with bash)`, a third-party
        //   definition, wants a sub-context of JSON that Sublime's JSON does
        //   not have.
        let unlinked = set.find_unlinked_contexts();
        let known = ["<text.html>", "<source.json>"];
        let strays: Vec<&String> = unlinked
            .iter()
            .filter(|one| !known.iter().any(|scope| one.contains(scope)))
            .collect();
        assert!(
            strays.is_empty(),
            "unlinked contexts: {strays:?}\n\nwhat the linker said: {:?}",
            set.warnings()
        );

        // And the editor still knows every language it names.
        for language in crate::syntax::Language::ALL {
            if let Some(name) = language.syntax_name() {
                assert!(
                    set.find_syntax_by_name(name).is_some(),
                    "{name} went missing"
                );
            }
        }

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// A package with one file this parser cannot read is left alone
    /// entirely — the built-in definition for it is better than half of a
    /// newer one.
    #[test]
    fn a_package_is_taken_whole_or_not_at_all() {
        let root = crate::testing::temp_root().join("murci-syntaxes-atomic");
        let _ = crate::workers::delete::dir_all(&root);
        let good = "%YAML 1.2\n---\nname: Good\nscope: source.good\nfile_extensions: [good]\ncontexts:\n  main:\n    - match: x\n      scope: keyword.good\n";

        std::fs::create_dir_all(root.join("archive/Whole")).unwrap();
        std::fs::write(root.join("archive/Whole/A.sublime-syntax"), good).unwrap();
        std::fs::create_dir_all(root.join("archive/Half/Embeddings")).unwrap();
        std::fs::write(root.join("archive/Half/B.sublime-syntax"), good).unwrap();
        std::fs::write(
            root.join("archive/Half/Embeddings/C.sublime-syntax"),
            "%YAML 1.2\n---\nname: Broken\nscope: source.broken\nversion: 2\ncontexts:\n  main:\n    - match: 'x('\n",
        )
        .unwrap();

        let archive = root.join("archive");
        let report = copy_syntaxes(&archive, &root.join("out"), &AtomicBool::new(false)).unwrap();
        assert_eq!(report.taken, vec!["Whole".to_string()]);
        assert_eq!(report.skipped, vec!["Half".to_string()]);
        assert_eq!(report.copied, 1);
        assert!(root.join("out/Whole/A.sublime-syntax").exists());
        assert!(!root.join("out/Half").exists(), "half a package was taken");

        let _ = crate::workers::delete::dir_all(&root);
    }

    fn walk(dir: &Path) -> Box<dyn Iterator<Item = PathBuf>> {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Box::new(std::iter::empty());
        };
        Box::new(entries.filter_map(Result::ok).flat_map(|entry| {
            let path = entry.path();
            if path.is_dir() {
                walk(&path)
            } else {
                Box::new(std::iter::once(path))
            }
        }))
    }
}
