//! What a launch of the editor asks for, whichever process ends up doing it:
//! this one, or the one already running that it is handed to (`workers::ipc`).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Launch {
    pub named: Vec<Named>,
    /// What came through the pipe, for `-`: a buffer without a file.
    pub text: Option<String>,
    pub new_window: bool,
    /// Whoever started it goes on once the files named are closed: `$EDITOR`.
    pub wait: bool,
    /// The desktop's word that this launch is what the user just did, without
    /// which Wayland lets no window come forward.
    pub token: Option<String>,
}

/// A file or a folder named on the command line, by its one real name.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Named {
    #[serde(with = "on_the_wire")]
    pub path: PathBuf,
    pub what: What,
    /// Counted from one, as compilers do.
    pub place: Option<(usize, usize)>,
}

#[derive(Debug, Copy, Clone, PartialEq, Serialize, Deserialize)]
pub enum What {
    Folder,
    File,
    /// Nothing is there yet: a file to make.
    Missing,
}

/// A name that is not text is still a file's name, and has to get across.
mod on_the_wire {
    use super::*;

    pub fn serialize<S: serde::Serializer>(path: &Path, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(&crate::workers::ipc::written(path))
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(from: D) -> Result<PathBuf, D::Error> {
        String::deserialize(from).map(|text| crate::workers::ipc::read_back(&text))
    }
}

impl Named {
    /// Looks at the disk, so not from the frame loop.
    pub fn of(path: PathBuf) -> Named {
        let absolute = std::path::absolute(&path).unwrap_or(path);
        let (path, what) = match crate::disk::real(&absolute) {
            Ok(real) if real.is_dir() => (real, What::Folder),
            Ok(real) => (real, What::File),
            Err(_) if absolute.exists() => (absolute, What::File),
            Err(_) => (crate::disk::real_folder(&absolute), What::Missing),
        };
        Named { path, what, place: None }
    }

    /// `main.rs:12:3`, unless that is what a file is called. `None` for what
    /// is no file and could not be one, or an option there is not, unless it
    /// `is_name` for sure.
    fn typed(arg: OsString, is_name: bool) -> Option<Named> {
        let path = match arg.into_string() {
            Ok(text) => crate::app::path_arg(&text),
            Err(arg) => arg.into(),
        };
        if path.exists() {
            return Some(Named::of(path));
        }
        if let Some((name, line, col)) = path.to_str().and_then(|text| crate::state::paths::placed(text.trim_end_matches(':')))
            && Path::new(name).is_file()
        {
            return Some(Named { place: Some((line, col.unwrap_or(1))), ..Named::of(name.into()) });
        }
        // Anything else that is not a path is not for us.
        let is_option = !is_name && path.as_os_str().as_encoded_bytes().starts_with(b"-");
        (!is_option && makeable(&path)).then(|| Named::of(path))
    }
}

/// Whether a file could be made here: it has a name, in a folder that exists.
fn makeable(path: &Path) -> bool {
    let folder = path.parent().filter(|folder| !folder.as_os_str().is_empty());
    path.file_name().is_some() && folder.is_none_or(|folder| folder.is_dir())
}

/// This program's file, to run it again: the one in its place by now, when it
/// was installed over since, which Linux says of the old one in its name.
pub fn program() -> std::io::Result<PathBuf> {
    std::env::current_exe().map(in_place)
}

fn in_place(exe: PathBuf) -> PathBuf {
    let replaced = exe.to_str().and_then(|exe| exe.strip_suffix(" (deleted)")).map(PathBuf::from);
    replaced.filter(|now| !exe.exists() && now.exists()).unwrap_or(exe)
}

impl Launch {
    /// `piped` reads what is on the other end of `-`. Windows leaves a pattern
    /// for the program to expand, which `patterns` says.
    pub fn parse(args: impl Iterator<Item = OsString>, piped: impl FnOnce() -> String, patterns: bool) -> Launch {
        let mut launch = Launch::default();
        let mut piped = Some(piped);
        let mut only_names = false;
        for arg in args {
            match arg.to_str().filter(|_| !only_names) {
                Some("--") => only_names = true,
                Some("-") => launch.text = piped.take().map(|read| read()).or(launch.text),
                Some("-n" | "--new-window") => launch.new_window = true,
                Some("-w" | "--wait") => launch.wait = true,
                _ => {
                    let several = if patterns { matching(Path::new(&arg)) } else { Vec::new() };
                    match several.is_empty() {
                        true => launch.named.extend(Named::typed(arg, only_names)),
                        false => launch.named.extend(several.into_iter().map(Named::of)),
                    }
                }
            }
        }
        launch
    }

    pub fn folders(&self) -> impl Iterator<Item = &Path> {
        self.named.iter().filter(|named| named.what == What::Folder).map(|named| named.path.as_path())
    }

    pub fn files(&self) -> impl Iterator<Item = &Named> {
        self.named.iter().filter(|named| named.what != What::Folder)
    }

    /// What is waited for, asked of an editor that has opened the rest. None
    /// when nothing is, or a pipe was read, which nobody can read again.
    pub fn awaited(&self) -> Option<Launch> {
        let named: Vec<Named> = self.files().cloned().collect();
        (self.wait && self.text.is_none() && !named.is_empty())
            .then(|| Launch { named, wait: true, token: self.token.clone(), ..Default::default() })
    }

    /// The icon, clicked: nothing was asked for but the editor.
    pub fn is_bare(&self) -> bool {
        self.named.is_empty() && self.text.is_none()
    }
}

/// Asked by itself, which version this is and nothing else.
pub fn asks_version(mut args: impl Iterator<Item = OsString>) -> bool {
    args.next().is_some_and(|arg| arg == "--version" || arg == "-V") && args.next().is_none()
}

/// The same command line, for an editor that waits for nothing and has no pipe.
pub fn for_one_apart(args: impl Iterator<Item = OsString>) -> Vec<OsString> {
    let mut only_names = false;
    args.filter(|arg| {
        only_names |= arg == "--";
        only_names || (arg != "-w" && arg != "--wait" && arg != "-")
    })
    .collect()
}

/// The files of one folder a `*.c` stands for, by name.
fn matching(pattern: &Path) -> Vec<PathBuf> {
    let Some(name) = pattern.file_name().and_then(|name| name.to_str()).filter(|name| name.contains(['*', '?'])) else {
        return Vec::new();
    };
    let wanted: Vec<char> = name.to_lowercase().chars().collect();
    let folder = pattern.parent().filter(|folder| !folder.as_os_str().is_empty());
    let mut found: Vec<PathBuf> = std::fs::read_dir(folder.unwrap_or(Path::new(".")))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| is_like(&wanted, &entry.file_name().to_string_lossy().to_lowercase().chars().collect::<Vec<_>>()))
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .collect();
    found.sort();
    found
}

fn is_like(pattern: &[char], name: &[char]) -> bool {
    let (mut at, mut from) = (0, 0);
    // The last star, and how much of the name it has taken.
    let mut star: Option<(usize, usize)> = None;
    while from < name.len() {
        match pattern.get(at) {
            Some('*') => {
                star = Some((at, from));
                at += 1;
            }
            Some(&c) if c == '?' || c == name[from] => (at, from) = (at + 1, from + 1),
            _ => {
                let Some((back, taken)) = star else { return false };
                star = Some((back, taken + 1));
                (at, from) = (back + 1, taken + 1);
            }
        }
    }
    pattern[at..].iter().all(|c| *c == '*')
}

/// The folder the editor was started in, which it does not stay in.
pub fn folder() -> Option<&'static Path> {
    static FOLDER: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    FOLDER.get_or_init(|| std::env::current_dir().ok()).as_deref()
}

/// A path in a variable of the environment, from where that was said.
pub fn path_of_variable(name: &str) -> Option<PathBuf> {
    let named = std::env::var_os(name)?;
    Some(folder().unwrap_or(Path::new("")).join(named))
}

/// Stop holding the folder the editor was started in: Windows would not let it
/// be renamed or deleted, nor any system its disk be taken out. The program's
/// own is in use as it is.
pub fn leave_folder() {
    folder();
    if let Some(own) = std::env::current_exe().ok().as_deref().and_then(Path::parent)
        && let Err(error) = std::env::set_current_dir(own)
    {
        eprintln!("murci: staying in the folder it was started in: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_installed_over_is_the_new_one() {
        let new = crate::testing::temp_path("murci-program");
        std::fs::write(&new, "").unwrap();
        let old = PathBuf::from(format!("{} (deleted)", new.display()));
        assert_eq!(in_place(old.clone()), new);
        assert_eq!(in_place(new.clone()), new);
        // That is its name after all.
        std::fs::write(&old, "").unwrap();
        assert_eq!(in_place(old.clone()), old);
    }

    fn parsed(args: &[&std::ffi::OsStr]) -> Launch {
        Launch::parse(args.iter().map(|arg| arg.to_os_string()), || "from a pipe".into(), false)
    }

    #[test]
    fn a_command_line_says_what_and_where() {
        let folder = crate::disk::real(&crate::testing::temp_path("launch")).unwrap_or_else(|_| {
            let path = crate::testing::temp_path("launch");
            std::fs::create_dir_all(&path).unwrap();
            crate::disk::real(&path).unwrap()
        });
        let at = |name: &str| folder.join(name);
        std::fs::write(at("plum.rs"), "").unwrap();
        #[cfg(unix)]
        std::fs::write(at("fig.rs:7"), "").unwrap();
        let one = |arg: PathBuf| {
            let launch = parsed(&[arg.as_os_str()]);
            launch.named.first().map(|named| (named.path.clone(), named.what, named.place))
        };
        assert_eq!(one(at("plum.rs")), Some((at("plum.rs"), What::File, None)));
        assert_eq!(one(at("plum.rs:12")), Some((at("plum.rs"), What::File, Some((12, 1)))));
        assert_eq!(one(at("plum.rs:12:3")), Some((at("plum.rs"), What::File, Some((12, 3)))));
        // As a compiler ends it.
        assert_eq!(one(at("plum.rs:12:3:")), Some((at("plum.rs"), What::File, Some((12, 3)))));
        #[cfg(unix)]
        assert_eq!(one(at("fig.rs:7")), Some((at("fig.rs:7"), What::File, None)));
        assert_eq!(one(at("new.rs")), Some((at("new.rs"), What::Missing, None)));
        assert_eq!(one(at("nowhere/new.rs")), None);
        assert_eq!(one(folder.clone()), Some((folder.clone(), What::Folder, None)));

        let launch = parsed(&["-n".as_ref(), "--wait".as_ref(), "--unknown".as_ref(), at("plum.rs").as_os_str()]);
        assert!(launch.new_window && launch.wait && launch.named.len() == 1);
        assert_eq!(parsed(&["-".as_ref()]).text.as_deref(), Some("from a pipe"));
        assert!(parsed(&[]).is_bare() && !parsed(&["-".as_ref()]).is_bare());
        let awaited = launch.awaited().unwrap();
        assert!(awaited.wait && !awaited.new_window && awaited.named == launch.named);
        assert_eq!(parsed(&["-w".as_ref(), folder.as_os_str()]).awaited(), None);
        assert_eq!(parsed(&["-w".as_ref(), "-".as_ref(), at("plum.rs").as_os_str()]).awaited(), None);
        assert_eq!(parsed(&[at("plum.rs").as_os_str()]).awaited(), None);
        let args = ["-n", "-w", "a", "-", "--wait", "--", "-w", "-"].map(OsString::from);
        assert_eq!(for_one_apart(args.into_iter()), ["-n", "a", "--", "-w", "-"]);
        for (args, asks) in [(vec!["--version"], true), (vec!["-V"], true), (vec!["--version", "a"], false), (vec!["--", "--version"], false), (vec![], false)] {
            assert_eq!(asks_version(args.iter().map(OsString::from)), asks, "{args:?}");
        }

        let dashed = parsed(&["--".as_ref(), "-n".as_ref()]);
        assert!(!dashed.new_window && dashed.named[0].path.ends_with("-n") && dashed.named[0].what == What::Missing);
    }

    #[test]
    fn a_pattern_is_the_files_it_stands_for() {
        let folder = crate::testing::temp_path("patterns");
        std::fs::create_dir_all(folder.join("d.c")).unwrap();
        for name in ["a.c", "B.C", "a.h", "ab.c"] {
            std::fs::write(folder.join(name), "").unwrap();
        }
        let names = |pattern: &str| -> Vec<String> {
            let mut names: Vec<String> = matching(&folder.join(pattern)).iter().map(|path| path.file_name().unwrap().to_string_lossy().to_lowercase()).collect();
            names.sort();
            names
        };
        assert_eq!(names("*.c"), ["a.c", "ab.c", "b.c"]);
        assert_eq!(names("?.c"), ["a.c", "b.c"]);
        assert_eq!(names("a*"), ["a.c", "a.h", "ab.c"]);
        assert_eq!(names("*b*c*"), ["ab.c", "b.c"]);
        assert!(names("a.c").is_empty() && names("*.x").is_empty());
    }

    /// Any name gets across, and one that is not text.
    #[cfg(unix)]
    #[test]
    fn a_launch_reads_back_as_it_was_written() {
        use std::os::unix::ffi::OsStringExt as _;
        let path = PathBuf::from(OsString::from_vec(b"/a b\n%\xff.rs".to_vec()));
        let named = Named { path, what: What::File, place: Some((3, 1)) };
        let launch = Launch { named: vec![named], text: Some("one\ntwo".into()), wait: true, token: Some("t".into()), ..Default::default() };
        let line = serde_json::to_string(&launch).unwrap();
        assert!(!line.contains('\n'));
        assert_eq!(serde_json::from_str::<Launch>(&line).unwrap(), launch);
    }
}
