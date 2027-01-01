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
    // and is what an example path in a test is made of.
    let is_personal = |dir: &&std::path::Path| {
        dir.components().filter(|part| matches!(part, std::path::Component::Normal(_))).count() >= 2
    };
    let home = ["HOME", "USERPROFILE"].map(|name| std::path::PathBuf::from(std::env::var_os(name).unwrap_or_default()));
    let names: Vec<String> = home
        .iter()
        .map(std::path::PathBuf::as_path)
        .chain(root().ancestors())
        .filter(is_personal)
        .map(|dir| dir.to_string_lossy().into_owned())
        .collect();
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

/// The licences ask for their text to go with what is made of the crates.
#[test]
fn every_crate_comes_with_its_licence() {
    let texts = std::fs::read_to_string(root().join("assets/licences/crates.md")).unwrap();
    let of: std::collections::HashSet<&str> = texts.lines().filter_map(|line| line.strip_prefix("### ")).flat_map(|names| names.split(", ")).collect();
    let lock = std::fs::read_to_string(root().join("Cargo.lock")).unwrap();
    let said = |package: &str, key: &str| package.lines().find_map(|line| line.strip_prefix(key)?.strip_prefix(" = \"")?.strip_suffix('"').map(str::to_string));
    let crates = lock.split("[[package]]").skip(1).filter_map(|package| Some(format!("{} {}", said(package, "name")?, said(package, "version")?)));
    let ours = format!("{} {}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"));
    let without: Vec<String> = crates.filter(|name| *name != ours && !of.contains(name.as_str())).collect();
    assert!(without.is_empty(), "run `make licences`: {without:?}");
}

/// `std::thread::spawn` ends the program when the system has no thread to give.
#[test]
fn no_job_ends_the_editor_for_want_of_a_thread() {
    let mut found = Vec::new();
    for (file, text) in committed() {
        let is_ours = file.starts_with("src/") && file.ends_with(".rs") && !file.ends_with("tests.rs");
        // Where the one that keeps the refused jobs is started, before any other.
        if !is_ours || file == "src/workers/start.rs" {
            continue;
        }
        let program = text.split("\nmod tests {").next().unwrap_or_default();
        found.extend(program.lines().filter(|line| line.contains(concat!("thread::", "spawn("))).map(|line| format!("{file}: {}", line.trim())));
    }
    assert!(found.is_empty(), "start it with `workers::start`:\n{}", found.join("\n"));
}

/// What goes wrong is in `murci.log`, where somebody may find it later.
#[test]
fn what_is_only_printed_is_nowhere() {
    // The log itself, and a process that is not the editor but speaks for one.
    const OWN: &[&str] = &["src/logfile.rs", "src/workers/lsp/relay.rs", "src/state/film/mod.rs"];
    let mut found = Vec::new();
    for (file, text) in committed() {
        let is_ours = file.starts_with("src/") && file.ends_with(".rs") && !file.ends_with("tests.rs") && !file.contains("/costs") && !file.contains("/safety");
        if !is_ours || OWN.contains(&file.as_str()) {
            continue;
        }
        let program = text.split("\nmod tests {").next().unwrap_or_default();
        found.extend(program.lines().filter(|line| line.contains(concat!("eprint", "ln!("))).map(|line| format!("{file}: {}", line.trim())));
    }
    assert!(found.is_empty(), "say it with `complain!`:\n{}", found.join("\n"));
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
/// the feature rather than about the README.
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
            if !wanted.iter().any(|known| known == name) {
                wanted.push(name.to_string());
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

/// Every `Command` variant has a name `keymap.json` can call it by.
///
/// The other hard rule says a feature is a `Command` first: a variant, a
/// `parse` name, a `to_action_for` arm. Two of those three the compiler
/// enforces — an arm that does not exist is a non-exhaustive match. The name
/// it cannot: `parse` matches on `&str`, so a variant added without an arm
/// compiles perfectly and is simply not bindable, in `keymap.json` or in
/// `mousemap.json`, and nobody finds out. It was the one hard rule with
/// nothing behind it.
///
/// Read out of the source rather than matched over, because the alternative is
/// a second table of 185 names beside the one in `parse`, which is a second
/// place to be wrong about exactly this. `hygiene` is already where a check
/// that reads the repository's own files lives.
#[test]
fn every_command_has_a_name_it_can_be_bound_by() {
    let source = std::fs::read_to_string(root().join("src/keymap/command.rs"))
        .expect("src/keymap/command.rs");

    // The variants: the `pub enum Command` block, one identifier per line that
    // starts a variant. Doc comments and attributes are indented the same, so
    // it is the capital that picks them out.
    let enum_body = {
        let at = source.find("pub enum Command {").expect("no `pub enum Command`");
        let rest = &source[at..];
        let end = rest.find("\n}\n").expect("unterminated enum");
        &rest[..end]
    };
    let variants: Vec<&str> = enum_body
        .lines()
        .filter_map(|line| line.strip_prefix("    "))
        .filter(|line| line.starts_with(|c: char| c.is_ascii_uppercase()))
        .map(|line| {
            let end = line
                .find(|c: char| !c.is_ascii_alphanumeric())
                .unwrap_or(line.len());
            &line[..end]
        })
        .collect();
    assert!(variants.len() > 100, "the enum did not parse: {}", variants.len());

    // And the body of `parse`, which is where a name becomes one of them.
    let parse_body = {
        let at = source
            .find("pub fn parse(name: &str, args: &Value)")
            .expect("no `parse`");
        let rest = &source[at..];
        let end = rest.find("\n    }\n").expect("unterminated parse");
        &rest[..end]
    };

    let unnamed: Vec<&str> = variants
        .iter()
        .filter(|variant| {
            // `Command::Foo` or a bare `Foo` — `parse` writes both, depending
            // on whether the arm is inside a `use` of the enum.
            let qualified = format!("Command::{variant}");
            !parse_body.contains(&qualified)
                && !parse_body
                    .match_indices(*variant)
                    .any(|(at, _)| {
                        let after = parse_body[at + variant.len()..].chars().next();
                        !after.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
                    })
        })
        .copied()
        .collect();
    assert!(
        unnamed.is_empty(),
        "a command with no name to bind it by — add a `parse` arm in \
         src/keymap/command.rs: {unnamed:?}"
    );
}

/// Finder reads it to know what the application opens, and `make app` puts the
/// version in: neither says a word when it finds something else.
#[test]
fn the_application_of_a_mac_says_what_it_opens() {
    let plist = include_str!("../assets/desktop/Info.plist");
    let says = |key: &str, value: &str| plist.contains(&format!("<key>{key}</key><string>{value}</string>"));
    assert!(says("CFBundleExecutable", env!("CARGO_PKG_NAME")) && says("CFBundleIconFile", "murci"));
    assert!(says("CFBundleShortVersionString", "@VERSION@") && says("CFBundleVersion", "@VERSION@"));
    for kind in ["public.text", "public.data", "public.folder"] {
        assert!(plist.contains(&format!("<string>{kind}</string>")), "{kind}");
    }
    assert_eq!(plist.matches("<string>Alternate</string>").count(), plist.matches("CFBundleTypeRole").count());
}

/// A folder that is all of `PATH` to a script: links to programs of this
/// system, and programs of ours that do this.
#[cfg(unix)]
fn programs(name: &str, theirs: &[&str], ours: &[(&str, &str)]) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let bin = crate::testing::temp_path(name);
    std::fs::create_dir_all(&bin).unwrap();
    for program in theirs {
        std::os::unix::fs::symlink(crate::workers::program::on_path(program).unwrap(), bin.join(program)).unwrap();
    }
    for (program, does) in ours {
        std::fs::write(bin.join(program), format!("#!/bin/sh\n{does}\n")).unwrap();
        std::fs::set_permissions(bin.join(program), PermissionsExt::from_mode(0o755)).unwrap();
    }
    bin
}

#[cfg(unix)]
fn run_with(bin: &Path, script: &str, args: &[&str]) -> (Option<i32>, String) {
    let out = std::process::Command::new("/bin/sh").arg(root().join(script)).args(args).env("PATH", bin).output().unwrap();
    (out.status.code(), String::from_utf8(out.stdout).unwrap() + &String::from_utf8(out.stderr).unwrap())
}

/// Whoever lacks something is told what, before anything is built.
#[cfg(unix)]
#[test]
fn the_installer_says_what_is_missing() {
    let install = |name: &str, tools: bool, cargo: bool| {
        let mut ours = vec![("make", "echo \"make $*\""), ("cc", ""), ("mold", ""), ("xcode-select", if tools { "" } else { "exit 2" })];
        ours.extend(cargo.then_some(("cargo", "")));
        run_with(&programs(name, &["dirname", "uname"], &ours), "install.sh", &["INSTALL_DIR=/some where"])
    };
    assert_eq!(install("installer", true, true), (Some(0), "make install INSTALL_DIR=/some where\n".into()));
    let (code, said) = install("installer-no-cargo", true, false);
    assert!(code == Some(1) && said.starts_with("Not found: cargo."), "{said}");
    let (code, said) = install("installer-no-tools", false, true);
    match cfg!(target_os = "macos") {
        true => assert!(code == Some(1) && said.starts_with("Not found: make cc."), "{said}"),
        false => assert_eq!(code, Some(0), "{said}"),
    }
}

/// Where there is no `timeout`, which a Mac does not come with.
#[cfg(unix)]
#[test]
fn a_budget_is_kept_without_timeout() {
    let bin = programs("budget", &["perl", "sleep", "sh"], &[]);
    let run = |args: &[&str]| run_with(&bin, "tools/budget.sh", args);
    assert_eq!(run(&["20", "one", "sh", "-c", "echo said; exit 3"]), (Some(3), "said\n".into()));
    assert_eq!(run(&["20", "one", "no-such-program"]).0, Some(127));
    let begun = std::time::Instant::now();
    // What it started is stopped with it, or the pipe would stay open.
    let (code, said) = run(&["1", "one", "sh", "-c", "sleep 30 & sleep 30"]);
    assert!(code == Some(124) && said.contains("one exceeded 1s"), "{code:?} {said}");
    assert!(begun.elapsed() < std::time::Duration::from_secs(15));
}

/// Whatever is documented is printed, whatever its name is made of.
#[cfg(unix)]
#[test]
fn the_help_list_prints_every_make_target() {
    let makefile = std::fs::read_to_string(root().join("Makefile")).unwrap();
    let documented = makefile.lines().filter(|line| line.contains("##") && !line.starts_with(['#', '\t', ' ', '@'])).filter_map(|line| line.split_once(':'));
    let out = std::process::Command::new("make").arg("help").current_dir(root()).output();
    // A Mac may come without.
    let Ok(out) = out else { return };
    let printed = String::from_utf8_lossy(&out.stdout).into_owned();
    for (target, _) in documented {
        assert!(printed.contains(&format!("make {target} ")), "{target} is not on it");
    }
}

/// Windows has no `make` in CI, so what `syntax-tests` leaves out is said there
/// again.
#[test]
fn what_make_skips_is_skipped_on_windows() {
    let read = |name: &str| std::fs::read_to_string(root().join(name)).unwrap();
    let (makefile, workflow) = (read("Makefile"), read(".github/workflows/check.yml"));
    let skipped = |text: &str| -> std::collections::BTreeSet<String> {
        text.split("--skip ").skip(1).filter_map(|rest| rest.split_whitespace().next()).filter(|name| !name.contains('$')).map(str::to_owned).collect()
    };
    let make = makefile.split("\nsyntax-tests:").nth(1).and_then(|rest| rest.split("\n\n").next()).expect("the target");
    // Of other systems, or ending by themselves on Windows.
    let elsewhere = ["desktops::x11", "a_real_administrator", "what_kept_a_window", "on_a_mac"];
    let there = skipped(&workflow);
    let forgotten: Vec<String> = skipped(make).into_iter().filter(|name| !there.contains(name) && !elsewhere.contains(&name.as_str())).collect();
    assert!(forgotten.is_empty(), "check.yml runs these on Windows: {forgotten:?}");
}

/// An install in a folder with a space in its name is started by the desktop.
#[cfg(target_os = "linux")]
#[test]
fn a_desktop_entry_names_a_folder_with_a_space() {
    let dir = crate::testing::temp_path("an install");
    let applications = dir.join("the data");
    let named = |name: &str, path: &Path| format!("{name}={}", path.display());
    let made = std::process::Command::new("make")
        .args(["install-desktop", &named("INSTALL_DIR", &dir), &named("XDG_DATA", &applications)])
        .current_dir(root())
        .output()
        .unwrap();
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    let entry = std::fs::read_to_string(applications.join("applications/murci.desktop")).unwrap();
    assert!(entry.contains(&format!("Exec=\"{}/murci\" %F", dir.display())), "{entry}");
    assert!(entry.contains(&format!("Icon={}/murci.svg", dir.display())), "{entry}");
}
