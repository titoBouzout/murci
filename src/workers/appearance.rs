//! Whether the desktop is in its light or its dark mode, and how large it has
//! text drawn, on Linux: winit says the first on Windows and macOS, and here
//! only the portal does.

use crossbeam_channel::Sender;
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{OwnedValue, Value};

use crate::state::action::Action;

const NAMESPACE: &str = "org.freedesktop.appearance";
const KEY: &str = "color-scheme";

/// The size of text, which GNOME alone has apart from the scale of the screen.
const GNOME: &str = "org.gnome.desktop.interface";
const TEXT_SCALE: &str = "text-scaling-factor";

/// Say what the desktop prefers now, and again whenever it changes. A desktop
/// with no portal is never heard from, and the settings' fallback stands.
/// With `has_text_scale` how large it has text drawn too, which on X11 is in
/// the scale of the screen already.
pub fn follow(actions: Sender<Action>, has_text_scale: bool) {
    crate::workers::start("appearance", move || {
        if let Err(err) = listen(&actions, has_text_scale) {
            complain!("appearance: {err}");
        }
    });
}

fn listen(actions: &Sender<Action>, has_text_scale: bool) -> zbus::Result<()> {
    let connection = Connection::session()?;
    let portal = Proxy::new(
        &connection,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.Settings",
    )?;
    // Listened for before it is asked, so a change in between is not missed.
    let changes = portal.receive_signal("SettingChanged")?;
    // A desktop that is not GNOME has none, which is no error.
    if has_text_scale
        && let Ok(scale) = portal.call::<_, _, OwnedValue>("Read", &(GNOME, TEXT_SCALE))
        && let Some(scale) = text_scale(&scale)
    {
        let _ = actions.send(Action::SystemTextScale(scale));
    }
    let now: OwnedValue = portal.call("Read", &(NAMESPACE, KEY))?;
    if actions.send(Action::SystemAppearance(is_light(&now))).is_err() {
        return Ok(());
    }
    for change in changes {
        let body = change.body();
        let (namespace, key, value): (String, String, Value) = body.deserialize()?;
        if has_text_scale
            && namespace == GNOME
            && key == TEXT_SCALE
            && let Some(scale) = text_scale(&value)
        {
            let _ = actions.send(Action::SystemTextScale(scale));
        }
        if namespace == NAMESPACE && key == KEY && actions.send(Action::SystemAppearance(is_light(&value))).is_err() {
            break;
        }
    }
    Ok(())
}

/// The portal's answer: `None` where the desktop has no preference. `Read`
/// wraps the value in a variant of its own, the signal does not.
fn is_light(value: &Value) -> Option<bool> {
    match value {
        Value::Value(inner) => is_light(inner),
        Value::U32(1) => Some(false),
        Value::U32(2) => Some(true),
        _ => None,
    }
}

fn text_scale(value: &Value) -> Option<f32> {
    match value {
        Value::Value(inner) => text_scale(inner),
        Value::F64(scale) => Some(*scale as f32),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_portal_says_light_dark_or_nothing() {
        let wrapped = |n: u32| Value::Value(Box::new(Value::U32(n)));
        for (said, light) in [(0, None), (1, Some(false)), (2, Some(true)), (7, None)] {
            assert_eq!(is_light(&Value::U32(said)), light);
            assert_eq!(is_light(&wrapped(said)), light);
        }
        assert_eq!(is_light(&Value::from("light")), None);
    }

    #[test]
    fn the_portal_says_how_large_text_is() {
        assert_eq!(text_scale(&Value::Value(Box::new(Value::F64(1.25)))), Some(1.25));
        assert_eq!(text_scale(&Value::U32(2)), None);
    }
}
