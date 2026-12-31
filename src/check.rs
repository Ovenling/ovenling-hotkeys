//! Check a global shortcut without disturbing the application's live listener.
use crate::{Binding, KeyChord, Listener};
use std::sync::mpsc::{self, Receiver, TryRecvError};

/// A single recording. Dropping the receiver discards a stale result on cancel.
pub struct ShortcutCheck(Option<Receiver<Result<(), String>>>);

impl ShortcutCheck {
    /// A binding still registered by this application can be reassigned locally.
    pub fn owned() -> Self {
        Self(None)
    }

    /// Check one new trigger on a separate connection or Windows thread.
    /// Release it before reporting success. Applying the draft still needs to
    /// register it, because another client may acquire it in the meantime.
    pub fn start(
        app_id: &'static str,
        description: &'static str,
        chord: &KeyChord,
    ) -> Result<Self, String> {
        let binding = Binding {
            id: 1,
            chord: chord.clone(),
            description: description.to_owned(),
        };
        crate::validate(std::slice::from_ref(&binding))?;
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("shortcut-check".into())
            .spawn(move || {
                let result = Listener::start(app_id, |_| {}).and_then(|mut listener| {
                    listener.set(&[binding])?;
                    listener.set(&[])
                });
                let _ = tx.send(result);
            })
            .map_err(|e| format!("Could not check this shortcut: {e}"))?;
        Ok(Self(Some(rx)))
    }

    pub fn poll(&self) -> Option<Result<(), String>> {
        let Some(rx) = &self.0 else {
            return Some(Ok(()));
        };
        match rx.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                Some(Err("Shortcut check stopped unexpectedly".into()))
            }
        }
    }
}
