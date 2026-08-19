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
//! What is *written* is not what was downloaded: every file goes through
//! [`crate::syntax::desugar`] first, the same rewrite `build.rs` does to
//! compile the set into the binary. Without it most of upstream will not load
//! at all, and the few files that do would shadow a compiled-in definition
//! that had been rewritten properly — a folder that makes the editor worse,
//! which is the one thing this command must not do.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crossbeam_channel::Sender;

use syntect::parsing::SyntaxDefinition;

use crate::state::action::Action;
use crate::state::shelf::Job;

/// Where the definitions come from unless `syntax_source` says otherwise:
/// Sublime Text's own default packages, and the same archive `build.rs`
/// compiles the built-in set from. `codeload` is GitHub's plain-file endpoint,
/// so this is one download rather than a clone of the history.
///
/// Running this is only worth it between builds: a build of the editor already
/// fetches this archive and compiles what it holds in, so a folder written
/// here is the same definitions, read at startup instead of at build time.
pub const DEFAULT_SOURCE: &str =
    "https://codeload.github.com/sublimehq/Packages/tar.gz/refs/heads/master";

/// Files copied out of the archive. A cap, not an expectation: the archive is
/// a few hundred definitions, and anything wildly past that is not the archive
/// we think it is.
const MAX_FILES: usize = 4000;

pub fn run(actions: &Sender<Action>, dir: PathBuf, source: String) {
    let actions = actions.clone();
    std::thread::Builder::new()
        .name("syntaxes".into())
        .spawn(move || {
            let (ok, detail) = match update(&actions, &dir, &source) {
                Ok(count) => (true, format!("{count} definitions")),
                Err(err) => (false, err),
            };
            let _ = actions.send(Action::InstallFinished {
                job: Job::Syntaxes,
                ok,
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

fn update(actions: &Sender<Action>, dir: &Path, source: &str) -> Result<usize, String> {
    // Unpacked beside the destination rather than in the system temp folder,
    // so a half-finished update is visible, is on the same filesystem as what
    // it will become, and is cleaned up by the same line that makes it.
    let staging = dir.join(".download");
    let _ = crate::workers::delete::dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|e| format!("{}: {e}", staging.display()))?;

    let archive = staging.join("Packages.tar.gz");
    step(
        actions,
        &["curl", "-fsSL", "-o", &archive.to_string_lossy(), source],
    )?;

    step(
        actions,
        &[
            "tar",
            "-xzf",
            &archive.to_string_lossy(),
            "-C",
            &staging.to_string_lossy(),
        ],
    )?;

    // One directory, named for the branch it came from.
    let root = std::fs::read_dir(&staging)
        .map_err(|e| format!("{}: {e}", staging.display()))?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| path.is_dir())
        .ok_or_else(|| "the archive unpacked to nothing".to_string())?;

    let destination = dir.join("Packages");
    // Replaced wholesale rather than merged: a definition deleted upstream
    // that lingers here would go on shadowing the built-in one forever.
    let _ = crate::workers::delete::dir_all(&destination);
    let Report {
        copied,
        taken,
        skipped,
    } = copy_syntaxes(&root, &destination)?;
    let _ = crate::workers::delete::dir_all(&staging);

    if copied == 0 {
        let _ = crate::workers::delete::dir_all(&destination);
        return Err(format!(
            "none of these {} packages can be read by this editor",
            skipped.len()
        ));
    }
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
fn copy_syntaxes(root: &Path, destination: &Path) -> Result<Report, String> {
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
        let Some(name) = package.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        let mut files = Vec::new();
        let readable = collect(&package, &mut files, 0);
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
/// Rewriting and then reading them here is the point: the loader that runs at
/// startup takes the folder or leaves it, so one file it chokes on would cost
/// every other file in it. What is checked is therefore the rewritten text —
/// the bytes that will actually be written — and not what came out of the
/// archive.
fn collect(from: &Path, files: &mut Vec<(PathBuf, String)>, depth: usize) -> bool {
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
            readable &= collect(&path, files, depth + 1);
            continue;
        }
        if !kind.is_file() || path.extension().is_none_or(|e| e != "sublime-syntax") {
            continue;
        }
        // The file goes across as it is. `extends`, `meta_prepend` and
        // `meta_append` used to be flattened here, because the parser could not
        // read them; it reads them now, and what it inherits is resolved when
        // the set is linked rather than by rewriting the document.
        let source = std::fs::read_to_string(&path).ok();
        match source {
            Some(source)
                if SyntaxDefinition::load_from_str(&source, true, path.to_str()).is_ok() =>
            {
                files.push((path, source));
            }
            _ => readable = false,
        }
    }
    readable
}

/// One subprocess, its output streamed as it arrives.
fn step(actions: &Sender<Action>, argv: &[&str]) -> Result<(), String> {
    let (command, args) = argv.split_first().expect("a command to run");
    say(actions, format!("$ {}", argv.join(" ")));
    let mut child = Command::new(command)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                format!("{command} is not installed")
            } else {
                err.to_string()
            }
        })?;

    let mut streams: Vec<Box<dyn std::io::Read + Send>> = Vec::new();
    if let Some(out) = child.stdout.take() {
        streams.push(Box::new(out));
    }
    if let Some(err) = child.stderr.take() {
        streams.push(Box::new(err));
    }
    // One reader per pipe: a full pipe blocks the child, and a child blocked
    // on stderr never exits.
    let readers: Vec<_> = streams
        .into_iter()
        .map(|stream| {
            let actions = actions.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stream).lines().map_while(Result::ok).take(64) {
                    say(&actions, line);
                }
            })
        })
        .collect();
    for reader in readers {
        let _ = reader.join();
    }

    match child.wait() {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!("{command} {status}")),
        Err(err) => Err(err.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let dir = crate::testing::temp_root().join("text-editor-syntaxes-test");
        let _ = crate::workers::delete::dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");

        let (tx, rx) = crossbeam_channel::unbounded();
        let copied = update(&tx, &dir, DEFAULT_SOURCE).expect("update");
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

        assert!(!dir.join(".download").exists(), "staging was left behind");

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
        builder.add_from_folder(&dir, true).expect("the folder loads");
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
        let root = crate::testing::temp_root().join("text-editor-syntaxes-atomic");
        let _ = crate::workers::delete::dir_all(&root);
        let good = "%YAML 1.2\n---\nname: Good\nscope: source.good\nfile_extensions: [good]\ncontexts:\n  main:\n    - match: x\n      scope: keyword.good\n";

        std::fs::create_dir_all(root.join("archive/Whole")).unwrap();
        std::fs::write(root.join("archive/Whole/A.sublime-syntax"), good).unwrap();
        std::fs::create_dir_all(root.join("archive/Half/Embeddings")).unwrap();
        std::fs::write(root.join("archive/Half/B.sublime-syntax"), good).unwrap();
        std::fs::write(
            root.join("archive/Half/Embeddings/C.sublime-syntax"),
            // A context entry with no `match`: one of the shapes Sublime's
            // version 2 allows and this parser does not.
            "%YAML 1.2\n---\nname: Broken\nscope: source.broken\nversion: 2\ncontexts:\n  main:\n    - scope: keyword.broken\n",
        )
        .unwrap();

        let archive = root.join("archive");
        let report = copy_syntaxes(&archive, &root.join("out")).unwrap();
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
