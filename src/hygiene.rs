//! What the repository has to keep true about itself.
//!
//! Not about the editor: these are the checks that a *clone* is honest — that
//! nothing committed names one machine, that every command is on the list, and
//! that every environment variable is written down. Each is a thing that only
//! breaks for somebody else, which is why none of them is left to somebody
//! noticing.
//!
//! Bounded by `git ls-files`, which is how to ask what is *committed* without
//! walking whatever else is in the folder.

#![cfg(test)]

use std::path::Path;

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// Everything `git ls-files` names, as (path, contents), skipping what does not
/// read back as text. One `git` call, shared by the checks below.
fn committed() -> Vec<(String, String)> {
    let out = std::process::Command::new("git")
        .args(["ls-files", "-z"])
        .current_dir(root())
        .output()
        .expect("git ls-files");
    assert!(out.status.success(), "git ls-files failed");
    out.stdout
        .split(|b| *b == 0)
        .filter(|f| !f.is_empty())
        .filter_map(|f| {
            let path = String::from_utf8_lossy(f).into_owned();
            let text = std::fs::read_to_string(root().join(&path)).ok()?;
            Some((path, text))
        })
        .collect()
}

/// Nothing committed here names the machine it was written on.
///
/// A path out of somebody's home folder or checkout is invisible to every test
/// that runs *on that machine* — it is a string in a test literal, a command in
/// a document that works for its author, a tool that finds its corpus. It fails
/// only for the next person, silently, and the person who wrote it is the one
/// who cannot see it. So the check is derived rather than listed: whatever
/// `$HOME` and this checkout are called *now* must not appear in anything
/// tracked.
///
/// The two folders of other people's code are skipped; what is ours in among
/// them (`FORK.md`, `PATCH.md`) is not.
#[test]
fn nothing_committed_names_one_machine() {
    // What this machine is called: the home folder, this checkout, and the
    // folders it sits in — the disk a checkout lives on is as personal as the
    // home folder above it. Not a bare top-level folder, which is everybody's
    // and is what an example path in a test is made of. Three components, so
    // this comment cannot name one either: the check reads the file it is
    // written in.
    let mut names: Vec<String> = Vec::new();
    if let Ok(home) = std::env::var("HOME")
        && home.matches('/').count() >= 2
    {
        names.push(home);
    }
    let mut dir = Some(root());
    while let Some(d) = dir {
        if d.components().count() >= 3 {
            names.push(d.to_string_lossy().into_owned());
        }
        dir = d.parent();
    }
    assert!(!names.is_empty(), "no machine-specific path to check for");

    let mut found = Vec::new();
    for (file, text) in committed() {
        let ours = file.ends_with("FORK.md") || file.ends_with("PATCH.md");
        if !ours && (file.starts_with(".syntaxes/") || file.starts_with("vendor/")) {
            continue;
        }
        for name in &names {
            if let Some(at) = text.find(name.as_str()) {
                let line = text[..at].matches('\n').count() + 1;
                found.push(format!("{file}:{line} names {name}"));
            }
        }
    }
    assert!(
        found.is_empty(),
        "a path only this machine has, in {} place(s):\n  {}",
        found.len(),
        found.join("\n  ")
    );
}

/// Every `make` target is on the list `make help` prints.
///
/// That list is generated from the Makefile — a target is documented by the
/// `##` comment on its own line — so the only way for a command to go missing
/// is for somebody to add a target and not say what it is for. There is no
/// allowlist on purpose: an internal target is documented *as* internal
/// (`syntax-if-touched` says `make check` uses it) rather than hidden, because
/// a person reading the file meets it either way.
#[test]
fn every_make_target_is_on_the_help_list() {
    let makefile = std::fs::read_to_string(root().join("Makefile")).expect("Makefile");

    // `name:` at the start of a line is a target. `NAME :=` and `NAME ?=` are
    // variables, and a line that is only prerequisites (`install: a b`) belongs
    // to the target introduced above it, which is where the `##` goes.
    let mut documented: Vec<&str> = Vec::new();
    let mut undocumented: Vec<&str> = Vec::new();
    for line in makefile.lines() {
        let Some((head, _)) = line.split_once(':') else {
            continue;
        };
        if head.is_empty()
            || !head.starts_with(|c: char| c.is_ascii_alphabetic())
            || !head
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            continue;
        }
        match line.contains("##") {
            true => documented.push(head),
            false => undocumented.push(head),
        }
    }
    undocumented.retain(|name| !documented.contains(name));
    assert!(
        undocumented.is_empty(),
        "a make target with no `##`, so `make help` does not list it: {undocumented:?}"
    );
}

/// Every `MURCI_*` the code reads is in the README's table.
///
/// A variable nobody wrote down is a variable nobody can use, and the one most
/// likely to be missing is the one added last — by whoever was thinking about
/// the feature rather than about the README. `MURCI_LSP_<LANG>` is one entry
/// with a language on the end, so every spelling of it counts as that entry.
#[test]
fn every_environment_variable_is_in_the_readme() {
    let files = committed();
    let readme = &files
        .iter()
        .find(|(path, _)| path == "README.md")
        .expect("README.md")
        .1;

    let mut wanted: Vec<String> = Vec::new();
    for (path, text) in &files {
        if !(path.ends_with(".rs") && (path.starts_with("src/") || path == "build.rs")) {
            continue;
        }
        let mut rest = text.as_str();
        while let Some(at) = rest.find("MURCI_") {
            rest = &rest[at..];
            let end = rest
                .find(|c: char| !(c.is_ascii_uppercase() || c == '_' || c.is_ascii_digit()))
                .unwrap_or(rest.len());
            let (name, tail) = rest.split_at(end);
            let name = match name.starts_with("MURCI_LSP_") {
                true => "MURCI_LSP_".to_string(),
                false => name.to_string(),
            };
            if !wanted.contains(&name) {
                wanted.push(name);
            }
            rest = tail;
        }
    }
    assert!(!wanted.is_empty(), "no environment variables found to check");

    let missing: Vec<&String> = wanted.iter().filter(|n| !readme.contains(*n)).collect();
    assert!(
        missing.is_empty(),
        "read by the code, absent from README.md's Environment table: {missing:?}"
    );
}
