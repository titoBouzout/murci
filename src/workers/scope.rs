//! A language server in a systemd scope of its own, so the kernel killing it
//! cannot take the editor down with it.
//!
//! A desktop launches the editor as a unit (`app-murci@….service`), and a unit's
//! `OOMPolicy` is `stop`: when the kernel's OOM killer takes *any* process in
//! it, systemd stops all of it. tsserver at 7 GB was killed that way twice in a
//! row and the editor went with it, though the editor itself held 160 MB. In a
//! scope of its own a server dies alone, and the worker's crash handling does
//! the rest — the same as any other crash.
//!
//! The scope also has a ceiling (`server_memory_percent`), so a server that
//! grows without end is stopped there rather than by the machine running out.

use std::time::{Duration, Instant};

use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{OwnedObjectPath, Value};

/// What a server may swap on top of its share of memory. Swapping is what
/// freezes a desktop, so past this it is ended instead.
const SWAP: u64 = 1024 * 1024 * 1024;

/// How long systemd is given to say what ended a scope.
const VERDICT: Duration = Duration::from_secs(1);

/// A scope of ours. systemd keeps what it knows of it for as long as this
/// connection is open, and forgets it after.
pub struct Scope {
    connection: Connection,
    unit: OwnedObjectPath,
}

/// Move `pid` into a new transient scope on the user's systemd, bound to the
/// unit the editor is running in so it still goes when the editor does.
///
/// Waits for the job to finish, not just to be queued: the caller has not
/// spoken to the server yet, and a process it forks before the move lands
/// would be left behind in the editor's unit.
///
/// `memory_percent` is how much of the machine's memory everything in it may
/// use together, and 0 is no limit.
pub fn adopt(pid: u32, what: &str, memory_percent: u8) -> Result<Scope, String> {
    let connection = Connection::session().map_err(|e| e.to_string())?;
    let manager = Proxy::new(
        &connection,
        "org.freedesktop.systemd1",
        "/org/freedesktop/systemd1",
        "org.freedesktop.systemd1.Manager",
    )
    .map_err(|e| e.to_string())?;
    // The manager only emits job signals to clients that asked for them, and
    // the stream is opened before the call so the answer cannot be missed.
    manager.call::<_, _, ()>("Subscribe", &()).map_err(|e| e.to_string())?;
    let removed = manager.receive_signal("JobRemoved").map_err(|e| e.to_string())?;

    let own = own_unit(&connection, &manager)?;
    let mut properties: Vec<(&str, Value)> = vec![
        ("PIDs", Value::from(vec![pid])),
        ("Description", Value::from(format!("murci: {what}"))),
        // A scope the OOM killer ended is failed, and a failed unit stays
        // listed until somebody resets it; this one is nobody's to reset.
        ("CollectMode", Value::from("inactive-or-failed")),
        // Or it is forgotten before `ran_out_of_memory` can ask.
        ("AddRef", Value::from(true)),
    ];
    if memory_percent > 0 {
        let share = u64::from(u32::MAX) * u64::from(memory_percent.min(100)) / 100;
        properties.push(("MemoryMaxScale", Value::from(share as u32)));
        properties.push(("MemorySwapMax", Value::from(SWAP)));
    }
    properties.push(("BindsTo", Value::from(vec![own.as_str()])));
    let name = format!("murci-server-{pid}.scope");
    let auxiliary: Vec<(&str, Vec<(&str, Value)>)> = Vec::new();
    let job: OwnedObjectPath = manager
        .call("StartTransientUnit", &(name.as_str(), "fail", properties, auxiliary))
        .map_err(|e| e.to_string())?;

    for signal in removed {
        let (_, path, _, result): (u32, OwnedObjectPath, String, String) =
            signal.body().deserialize().map_err(|e| e.to_string())?;
        if path == job {
            return match result.as_str() {
                "done" => {
                    let unit = manager.call("GetUnit", &(name.as_str(),)).map_err(|e| e.to_string())?;
                    // A scope given a process already dead never hears that it
                    // is empty, and would be listed for ever.
                    if has_ended(pid) {
                        let _: OwnedObjectPath =
                            manager.call("StopUnit", &(name.as_str(), "replace")).map_err(|e| e.to_string())?;
                    }
                    Ok(Scope { connection, unit })
                }
                other => Err(format!("{name}: {other}")),
            };
        }
    }
    Err(format!("{name}: the bus closed before the job finished"))
}

impl Scope {
    /// Whether what was in it was ended for want of memory, its own share or
    /// the machine's. Asked once the server is gone; waits for systemd to have
    /// noticed, so never on a thread anything waits for.
    pub fn ran_out_of_memory(&self) -> bool {
        let until = Instant::now() + VERDICT;
        loop {
            match self.ask("Scope", "Result").as_deref() {
                Ok("success") => {}
                Ok(result) => return result == "oom-kill",
                Err(_) => return false,
            }
            let over = self.ask("Unit", "ActiveState").is_ok_and(|state| state == "inactive" || state == "failed");
            // `Result` is settled before the state is, so it is read once more.
            if over || Instant::now() >= until {
                return self.ask("Scope", "Result").is_ok_and(|result| result == "oom-kill");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Asked of systemd every time: a proxy would answer from its cache.
    fn ask(&self, interface: &str, property: &str) -> zbus::Result<String> {
        let interface = format!("org.freedesktop.systemd1.{interface}");
        let reply = self.connection.call_method(
            Some("org.freedesktop.systemd1"),
            &self.unit,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(interface.as_str(), property),
        )?;
        let value: zbus::zvariant::OwnedValue = reply.body().deserialize()?;
        Ok(String::try_from(value)?)
    }
}

/// Whether a process is gone, or only waits for its parent to hear of it.
fn has_ended(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|stat| stat.rsplit_once(')').map(|(_, rest)| rest.trim_start().starts_with(['Z', 'X'])))
        .unwrap_or(true)
}

/// The unit this process runs in, as systemd names it. Not read off the
/// cgroup path: a terminal can nest cgroups of its own under its unit, and
/// their names are not units (`tab(535136).scope`).
fn own_unit(connection: &Connection, manager: &Proxy) -> Result<String, String> {
    let path: OwnedObjectPath = manager
        .call("GetUnitByPID", &(std::process::id(),))
        .map_err(|e| e.to_string())?;
    let unit = Proxy::new(connection, "org.freedesktop.systemd1", path, "org.freedesktop.systemd1.Unit")
        .map_err(|e| e.to_string())?;
    unit.get_property("Id").map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "starts a scope on the user's systemd; run with `cargo test -- --ignored adopted`"]
    fn an_adopted_process_is_in_its_own_scope() {
        let mut child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        let adopted = super::adopt(child.id(), "sleep", 0);
        let cgroup = std::fs::read_to_string(format!("/proc/{}/cgroup", child.id()));
        child.kill().unwrap();
        child.wait().unwrap();
        adopted.unwrap();
        let wanted = format!("/murci-server-{}.scope", child.id());
        assert!(cgroup.unwrap().trim_end().ends_with(&wanted));
    }

    #[test]
    #[ignore = "starts a scope on the user's systemd; run with `cargo test -- --ignored adopted`"]
    fn an_adopted_process_is_held_to_its_share() {
        // Read back and not run into: the desktop reports every process the
        // kernel ends for memory as a crash, a test's too.
        let mut child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        let adopted = super::adopt(child.id(), "sleep", 50);
        let name = format!("murci-server-{}.scope", child.id());
        let shown = std::process::Command::new("systemctl")
            .args(["--user", "show", &name, "--property=MemoryMax,MemorySwapMax"])
            .output();
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!adopted.unwrap().ran_out_of_memory());
        let shown = String::from_utf8(shown.unwrap().stdout).unwrap();
        let limit = |property: &str| shown.lines().find_map(|line| line.strip_prefix(property)?.parse::<u64>().ok());
        assert_eq!(limit("MemorySwapMax="), Some(super::SWAP), "{shown}");
        assert!(limit("MemoryMax=").is_some(), "{shown}");
    }

    #[test]
    #[ignore = "starts a scope on the user's systemd; run with `cargo test -- --ignored adopted`"]
    fn an_adopted_process_is_not_listed_once_dead() {
        let mut child = std::process::Command::new("true").spawn().unwrap();
        while !super::has_ended(child.id()) {
            std::thread::yield_now();
        }
        let adopted = super::adopt(child.id(), "true", 0);
        assert!(!adopted.is_ok_and(|scope| scope.ran_out_of_memory()));
        let name = format!("murci-server-{}.scope", child.id());
        child.wait().unwrap();
        let listed = std::process::Command::new("systemctl").args(["--user", "is-active", &name]).output().unwrap();
        assert_ne!(String::from_utf8_lossy(&listed.stdout).trim(), "active");
    }
}
