//! Downloading LanguageTool, and the Java it runs on, into the folder of the
//! language servers. Each comes from who makes it: neither is ours to ship.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crossbeam_channel::Sender;

use super::ProseHandle;
use super::server::{JAVA, TOOL, folder, java_runs_from};
use crate::state::action::Action;
use crate::state::progress::{Ended, Work};
use crate::state::shelf::Job;
use crate::workers::lsp::{ARCHIVE, Plan};
use crate::user::external::External;
use crate::workers::fs::FsHandle;
use crate::workers::program;

/// What Eclipse Temurin calls this machine, if it has a Java for it.
const SYSTEM: Option<&str> = if cfg!(all(target_os = "linux", target_env = "musl")) {
    Some("alpine-linux")
} else if cfg!(target_os = "linux") {
    Some("linux")
} else if cfg!(target_os = "macos") {
    Some("mac")
} else if cfg!(windows) {
    Some("windows")
} else {
    None
};
const PROCESSOR: Option<&str> = if cfg!(target_arch = "x86_64") {
    Some("x64")
} else if cfg!(target_arch = "aarch64") {
    Some("aarch64")
} else {
    None
};

fn java_url(external: &External) -> Result<String, String> {
    let said = external.said("java").unwrap_or_default();
    if !said.contains("{system}") && !said.contains("{processor}") {
        return Ok(said);
    }
    let (Some(system), Some(processor)) = (SYSTEM, PROCESSOR) else {
        return Err("there is no Java to download for this machine".into());
    };
    Ok(said.replace("{system}", system).replace("{processor}", processor))
}

pub fn run(actions: &Sender<Action>, fs: &FsHandle, prose: &ProseHandle, external: &Arc<External>) {
    let (actions, fs, prose, external) = (actions.clone(), fs.clone(), prose.clone(), external.clone());
    std::thread::Builder::new()
        .name("install".into())
        .spawn(move || {
            let cancel = Arc::new(AtomicBool::new(false));
            let task = Work::new("Installing LanguageTool").stopped_at(&cancel).start(&actions);
            let mut held = None;
            let done = folder()
                .ok_or_else(|| "there is no folder to install into".to_string())
                .and_then(|folder| install(folder, &external, &fs, || held = Some(prose.release()), &cancel));
            // One that still runs is the one that was there.
            if done.is_ok() {
                prose.stop();
            }
            drop(held);
            task.finish(Ended::of(&done, &cancel));
            // Nobody left to tell: the editor is going.
            let _ = actions.send(Action::InstallFinished {
                job: Job::LanguageTool,
                ok: done.is_ok(),
                stopped: done.is_err() && cancel.load(Ordering::Relaxed),
                detail: done.err().unwrap_or_default(),
            });
        })
        .expect("spawn install thread");
}

/// `let_go` is asked to stop the one that runs, where that is in the way.
pub fn install(folder: PathBuf, external: &External, fs: &FsHandle, let_go: impl FnOnce(), cancel: &AtomicBool) -> Result<(), String> {
    let java = java_url(external)?;
    if !java_runs_from(&folder) {
        return Err(format!("Java does not run from {}, for the letters in its name: MURCI_SERVERS_DIR can name another folder", folder.display()));
    }
    let plan = Plan {
        command: "LanguageTool".into(),
        needs: "needs curl",
        steps: Vec::new(),
        root: folder.parent().unwrap_or(&folder).to_path_buf(),
        folder: Some(folder),
    };
    let dir = plan.unfinished().ok_or("nowhere to unpack")?;
    let run = |argv: &[&str]| program::run(argv, &[], Some(&dir), cancel, |_| {});
    plan.carry_out(fs, let_go, || {
        let fetch = |url: &str| run(&["curl", "-fsSL", "--retry", "2", "-o", ARCHIVE, url]);
        fetch(&java)?;
        if cfg!(windows) {
            unzip(&dir.join(ARCHIVE), &dir.join(JAVA), cancel)?;
        } else {
            std::fs::create_dir(dir.join(JAVA)).map_err(|err| err.to_string())?;
            run(&["tar", "-xzf", ARCHIVE, "--strip-components=1", "-C", JAVA])?;
        }
        fetch(&external.said("language_tool").unwrap_or_default())?;
        // Not every Linux has a program that reads a zip.
        unzip(&dir.join(ARCHIVE), &dir.join(TOOL), cancel)
    })
}

/// Unpack what is in the one folder a release is zipped as.
fn unzip(archive: &Path, into: &Path, cancel: &AtomicBool) -> Result<(), String> {
    let file = std::fs::File::open(archive).map_err(|err| err.to_string())?;
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file)).map_err(|err| err.to_string())?;
    for index in 0..zip.len() {
        if cancel.load(Ordering::Relaxed) {
            return Err("stopped".into());
        }
        let mut entry = zip.by_index(index).map_err(|err| err.to_string())?;
        // A name that leads out of the folder has no such path.
        let path = entry.enclosed_name().ok_or("the archive names a place outside its folder")?;
        let to = into.join(path.components().skip(1).collect::<PathBuf>());
        let said = |err: std::io::Error| format!("{}: {err}", to.display());
        if entry.is_dir() {
            std::fs::create_dir_all(&to).map_err(said)?;
            continue;
        }
        std::fs::create_dir_all(to.parent().unwrap_or(into)).map_err(said)?;
        let mut out = std::fs::File::create(&to).map_err(said)?;
        std::io::copy(&mut entry, &mut out).map_err(said)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn zipped(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let path = crate::testing::temp_path(name);
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        for (name, text) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        path
    }

    #[test]
    fn a_release_is_unpacked_without_the_folder_it_came_in() {
        let archive = zipped("release.zip", &[("Tool-6/server.jar", "jar"), ("Tool-6/libs/a.jar", "a")]);
        let into = crate::testing::temp_path("unzipped");
        unzip(&archive, &into, &AtomicBool::new(false)).unwrap();
        assert_eq!(std::fs::read_to_string(into.join("server.jar")).unwrap(), "jar");
        assert_eq!(std::fs::read_to_string(into.join("libs/a.jar")).unwrap(), "a");
        assert_eq!(unzip(&archive, &into, &AtomicBool::new(true)).unwrap_err(), "stopped");
    }

    #[test]
    fn nothing_is_unpacked_outside_its_folder() {
        let archive = zipped("evil.zip", &[("Tool/../../evil", "x")]);
        let into = crate::testing::temp_path("contained").join("in");
        assert!(unzip(&archive, &into, &AtomicBool::new(false)).is_err());
        assert!(!into.parent().unwrap().join("evil").exists());
    }

    #[test]
    fn java_is_downloaded_from_where_the_user_said() {
        let at = |java: &str| java_url(&External { java: java.into(), ..External::default() });
        assert_eq!(at("https://mirror.test/java.zip").unwrap(), "https://mirror.test/java.zip");
        if let (Some(system), Some(processor)) = (SYSTEM, PROCESSOR) {
            assert_eq!(at("https://mirror.test/{system}-{processor}").unwrap(), format!("https://mirror.test/{system}-{processor}"));
            assert!(at("").unwrap().ends_with(&format!("/{system}/{processor}/jre/hotspot/normal/eclipse")));
        }
    }

    /// Said before anything is downloaded.
    #[cfg(windows)]
    #[test]
    fn a_folder_java_does_not_run_from_is_refused() {
        // SAFETY: it takes nothing.
        let page = unsafe { windows_sys::Win32::Globalization::GetACP() };
        assert!(java_runs_from(Path::new("C:\\plain")));
        assert!(java_runs_from(Path::new("C:\\é")) || ![1252, 65001].contains(&page));
        if page != 65001 {
            let folder = crate::testing::temp_path("😀").join("languagetool");
            let why = install(folder.clone(), &External::default(), &crate::workers::Workers::new().0.fs, || panic!("nothing runs"), &AtomicBool::new(false)).unwrap_err();
            assert!(why.contains("MURCI_SERVERS_DIR"), "{why}");
            assert!(!folder.exists());
        }
    }

    /// Installed for real, asked, killed under us, asked again, and removed.
    #[test]
    #[ignore = "downloads LanguageTool and Java"]
    fn languagetool_for_real() {
        use super::super::{ask, server::Local, tests::assert_it_finds_the_mistakes};
        let folder = crate::testing::temp_path(if cfg!(windows) { "sérvers" } else { "sérvers 中" }).join("languagetool");
        std::fs::create_dir_all(folder.parent().unwrap()).unwrap();
        install(folder.clone(), &External::default(), &crate::workers::Workers::new().0.fs, || panic!("nothing runs"), &AtomicBool::new(false)).unwrap();
        let (actions, _heard) = crossbeam_channel::unbounded();
        let mut local = Local::at(Some(folder.clone()));
        // Killed under us in between, and started again.
        for _ in 0..2 {
            assert_it_finds_the_mistakes(|check| local.ask(&actions, |server, wait| ask(check, server, wait)));
            local.kill_for_a_test();
        }
        local.uninstall().unwrap();
        assert_eq!(std::fs::read_dir(folder.parent().unwrap()).unwrap().count(), 0, "nothing left behind");
    }
}
