//! Keyboard chord parsing and application-owned global hotkeys.
//! The optional native backend targets Windows, X11 and Wayland xx-hotkey-v1.

#[cfg(all(feature = "native", any(target_os = "linux", windows)))]
mod check;
mod chord;
#[cfg(all(feature = "native", any(target_os = "linux", windows)))]
mod recording;
#[cfg(all(feature = "native", any(target_os = "linux", windows)))]
mod session;
pub mod settings;

#[cfg(all(feature = "native", any(target_os = "linux", windows)))]
pub use check::ShortcutCheck;
pub use chord::KeyChord;
#[cfg(all(feature = "native", any(target_os = "linux", windows)))]
pub use recording::Recording;
#[cfg(all(feature = "native", any(target_os = "linux", windows)))]
pub use session::*;

#[cfg(all(feature = "native", target_os = "linux"))]
mod linux;
#[cfg(all(feature = "native", target_os = "linux"))]
mod wayland;
#[cfg(all(feature = "native", target_os = "linux"))]
mod x11;
#[cfg(all(feature = "native", target_os = "linux"))]
pub use linux::{Listener, supported, x11_session};
#[cfg(all(feature = "native", windows))]
mod windows;
#[cfg(all(feature = "native", windows))]
pub use windows::Listener;
#[cfg(all(feature = "native", windows))]
pub const fn supported() -> bool {
    true
}

/// Caller-defined identity, normalized trigger and human-readable action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    pub id: u32,
    pub chord: KeyChord,
    pub description: String,
}

/// A matching release belongs to the same binding. Removing a binding
/// cancels any outstanding gesture. Do not convert revocation to release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Pressed(u32),
    Released(u32),
    Revoked(u32, String),
    Disconnected(String),
}

/// Validate a complete binding set without accessing the display.
pub fn validate(bindings: &[Binding]) -> Result<(), String> {
    use std::collections::HashSet;
    if bindings.len() > 128 {
        return Err("At most 128 global shortcuts are supported".into());
    }
    let mut ids = HashSet::new();
    let mut keys = HashSet::new();
    for binding in bindings {
        let key = &binding.chord;
        if key.normalized().as_ref() != Some(key) {
            return Err("Invalid or unnormalized shortcut key".into());
        }
        if !key.ctrl
            && !key.alt
            && !key.super_key
            && xkeysym::Keysym::new(key.keysym)
                .key_char()
                .is_some_and(|c| !c.is_control())
        {
            return Err(format!("Use Ctrl, Alt or Super with the typing key {key}"));
        }
        if !ids.insert(binding.id) || !keys.insert(key) {
            return Err(format!("Duplicate global shortcut or ID for {key}"));
        }
        if binding.description.contains('\0') || binding.description.len() > 1024 {
            return Err("Invalid shortcut description".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn binding(id: u32, key: &str) -> Binding {
        Binding {
            id,
            chord: key.parse().unwrap(),
            description: "Capture".into(),
        }
    }
    #[test]
    fn registration_checks_ids_and_canonical_keys() {
        assert!(validate(&[]).is_ok());
        assert!(validate(&[binding(0, "a")]).is_err());
        assert!(validate(&[binding(0, "Shift+Space")]).is_err());
        assert!(validate(&[binding(1, "Print"), binding(2, "Ctrl+Shift+P")]).is_ok());
        assert!(validate(&[binding(1, "Print"), binding(2, "PrintScreen")]).is_err());
        assert!(validate(&[binding(1, "F15"), binding(1, "F16")]).is_err());
        assert!(validate(&[binding(1, "Super+Henkan"), binding(2, "Super+Muhenkan")]).is_ok());
    }
}
