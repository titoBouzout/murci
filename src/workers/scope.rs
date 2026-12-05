//! A language server in a systemd scope of its own, so the kernel killing it
//! cannot take the editor down with it.
//!
//! A desktop launches the editor as a unit (`app-murci@….service`), and a unit's
//! `OOMPolicy` is `stop`: when the kernel's OOM killer takes *any* process in
//! it, systemd stops all of it. tsserver at 7 GB was killed that way twice in a
//! row and the editor went with it, though the editor itself held 160 MB. In a
//! scope of its own a server dies alone, and the worker's crash handling does
//! the rest — the same as any other crash.

use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{OwnedObjectPath, Value};

/// Move `pid` into a new transient scope on the user's systemd, bound to the
/// unit the editor is running in so it still goes when the editor does.
///
/// Waits for the job to finish, not just to be queued: the caller has not
/// spoken to the server yet, and a process it forks before the move lands
/// would be left behind in the editor's unit.
pub fn adopt(pid: u32, what: &str) -> Result<(), String> {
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
    ];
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
                "done" => Ok(()),
                other => Err(format!("{name}: {other}")),
            };
        }
    }
    Err(format!("{name}: the bus closed before the job finished"))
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
        let adopted = super::adopt(child.id(), "sleep");
        let cgroup = std::fs::read_to_string(format!("/proc/{}/cgroup", child.id()));
        child.kill().unwrap();
        child.wait().unwrap();
        adopted.unwrap();
        let wanted = format!("/murci-server-{}.scope", child.id());
        assert!(cgroup.unwrap().trim_end().ends_with(&wanted));
    }
}
