//! Map native registrations to owner-thread actions. A binding keeps its
//! identity across reorderings, but never dispatches a queued press to a new action.
use crate::{Binding, Event, KeyChord, Listener};
use std::sync::mpsc::{self, Receiver};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shortcut<A> {
    pub action: A,
    pub chord: KeyChord,
    pub description: String,
}

impl<A> Shortcut<A> {
    fn binding(&self, id: u32) -> Binding {
        Binding {
            id,
            chord: self.chord.clone(),
            description: self.description.clone(),
        }
    }
}

pub fn validate_shortcuts<A>(items: &[Shortcut<A>]) -> Result<(), String> {
    crate::validate(
        &items
            .iter()
            .zip(1..)
            .map(|(item, id)| item.binding(id))
            .collect::<Vec<_>>(),
    )
}

/// Events are drained on the owner thread. IDs distinguish two keys bound
/// to the same action, including simultaneous hold gestures.
#[derive(Debug)]
pub enum Activation<A> {
    Pressed(u32, A),
    Released(u32, A),
    Revoked(u32, String),
    Disconnected(String),
}

#[derive(Debug)]
pub struct Session<A> {
    source: Option<(Listener, Receiver<Event>)>,
    active: Vec<(u32, Shortcut<A>)>,
    last_id: u32,
}

impl<A> Default for Session<A> {
    fn default() -> Self {
        Self {
            source: None,
            active: vec![],
            last_id: 0,
        }
    }
}

impl<A: Clone + PartialEq> Session<A> {
    pub fn count(&self) -> usize {
        self.active.len()
    }

    pub fn contains(&self, id: u32) -> bool {
        self.active.iter().any(|(n, _)| *n == id)
    }

    fn assign(&mut self, items: Vec<Shortcut<A>>) -> Vec<(u32, Shortcut<A>)> {
        items
            .into_iter()
            .map(|item| {
                let id = match self.active.iter().find(|(_, old)| *old == item) {
                    Some((id, _)) => *id,
                    None => {
                        self.last_id = self.last_id.wrapping_add(1);
                        self.last_id
                    }
                };
                (id, item)
            })
            .collect()
    }

    /// Applies the full set transactionally. An empty set releases the
    /// connection too. The wake callback must only notify the owner loop.
    pub fn set(
        &mut self,
        app_id: &str,
        items: Vec<Shortcut<A>>,
        wake: impl Fn() + Send + 'static,
    ) -> Result<(), String> {
        if items.is_empty() {
            *self = Self::default();
            return Ok(());
        }
        validate_shortcuts(&items)?;
        let next = self.assign(items);
        let bindings = next
            .iter()
            .map(|(id, item)| item.binding(*id))
            .collect::<Vec<_>>();
        if let Some((listener, _)) = &mut self.source {
            listener.set(&bindings)?;
        } else {
            let (tx, rx) = mpsc::channel();
            let mut listener = Listener::start(app_id, move |event| {
                if tx.send(event).is_ok() {
                    wake();
                }
            })?;
            listener.set(&bindings)?;
            self.source = Some((listener, rx));
        }
        self.active = next;
        Ok(())
    }

    /// On startup there is no previous working set to preserve. Keep the
    /// other triggers usable if the desktop reserves one of them. Explicit
    /// settings changes should still use `set` so a rejected edit is atomic.
    pub fn set_available(
        &mut self,
        app_id: &str,
        items: Vec<Shortcut<A>>,
        wake: impl Fn() + Send + Clone + 'static,
    ) -> Result<(), String> {
        validate_shortcuts(&items)?;
        let Err(error) = self.set(app_id, items.clone(), wake.clone()) else {
            return Ok(());
        };
        // Also discard an unsuccessful replacement when restoring a previous
        // configuration after a different part of a reload failed.
        self.set(app_id, vec![], wake.clone())?;
        if items.len() < 2 {
            return Err(error);
        }
        let mut accepted = Vec::new();
        let mut errors = Vec::new();
        for item in items {
            accepted.push(item);
            if let Err(reason) = self.set(app_id, accepted.clone(), wake.clone()) {
                accepted.pop();
                errors.push(reason);
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("\n"))
        }
    }

    pub fn poll(&mut self) -> Option<Activation<A>> {
        loop {
            let event = self.source.as_ref()?.1.try_recv().ok()?;
            if let Some(activation) = self.dispatch(event) {
                return Some(activation);
            }
        }
    }

    fn dispatch(&mut self, event: Event) -> Option<Activation<A>> {
        match event {
            Event::Pressed(id) | Event::Released(id) => {
                let (_, item) = self.active.iter().find(|(n, _)| *n == id)?;
                let action = item.action.clone();
                Some(if matches!(event, Event::Pressed(_)) {
                    Activation::Pressed(id, action)
                } else {
                    Activation::Released(id, action)
                })
            }
            Event::Revoked(id, reason) => {
                self.active.retain(|(n, _)| *n != id);
                Some(Activation::Revoked(id, reason))
            }
            Event::Disconnected(reason) => {
                *self = Self::default();
                Some(Activation::Disconnected(reason))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assignment(action: &str, key: &str) -> Shortcut<String> {
        Shortcut {
            action: action.into(),
            chord: key.parse().unwrap(),
            description: action.into(),
        }
    }
    #[test]
    fn validation_is_across_all_actions() {
        let a = assignment("toggle", "Control+U");
        let b = assignment("another", "Ctrl+u");
        assert!(validate_shortcuts(&[a, b]).is_err());
    }

    #[test]
    fn reassignment_discards_stale_presses_and_revocation_removes_the_action() {
        let mut session = Session::default();
        let a = assignment("toggle", "Ctrl+U");
        let b = assignment("drag", "Alt+Space");
        session.active = session.assign(vec![a.clone(), b.clone()]);
        session.active = session.assign(vec![b, a]);
        assert!(
            matches!(session.dispatch(Event::Pressed(1)), Some(Activation::Pressed(1, a)) if a=="toggle")
        );
        session.active = session.assign(vec![assignment("drag", "Ctrl+U")]);
        assert!(session.dispatch(Event::Released(1)).is_none());
        assert!(session.dispatch(Event::Pressed(1)).is_none());
        assert!(session.contains(3));
        session.dispatch(Event::Revoked(3, "unavailable".into()));
        assert_eq!(session.count(), 0);
    }
}
