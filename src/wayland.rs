//! Dedicated Wayland event queue. The socket pair wakes an idle listener for
//! changes and shutdown, without polling for key state or blocking the UI.
use crate::{Binding, Event, KeyChord};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::{
    io::ErrorKind,
    os::unix::net::UnixStream,
    time::{Duration, Instant},
};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
    backend::WaylandError,
    protocol::{wl_callback, wl_registry},
};

#[allow(clippy::all, dead_code)]
mod protocol {
    use wayland_client;
    use wayland_client::protocol::*;
    mod __interfaces {
        use wayland_client::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocols/xx-hotkey-v1.xml");
    }
    use self::__interfaces::*;
    wayland_scanner::generate_client_code!("protocols/xx-hotkey-v1.xml");
}
use protocol::{xx_hotkey_manager_v1 as manager, xx_hotkey_v1 as hotkey};

const TIMEOUT: Duration = Duration::from_millis(1200);

/// True only if this client can see xx_hotkey_manager_v1 on its display.
pub fn supported() -> bool {
    Endpoint::connect(Box::new(|_| {})).is_ok()
}

pub(super) struct Endpoint {
    manager: manager::XxHotkeyManagerV1,
    state: State,
    queue: EventQueue<State>,
}

struct Registered {
    object: hotkey::XxHotkeyV1,
    binding: Binding,
    held: bool,
}

struct State {
    app_id: String,
    send: Box<dyn Fn(Event) + Send>,
    global: Option<u32>,
    discovered: bool,
    active: Vec<Registered>,
    staged: Vec<Registered>,
    // A revoked trigger must be explicitly removed before it can be re-added.
    revoked: Vec<KeyChord>,
    pending: usize,
    rejected: Option<String>,
}

impl crate::linux::Backend for Endpoint {
    fn wait_command(&mut self, command: &UnixStream) -> Result<bool, String> {
        pump(&mut self.queue, &mut self.state, Some(command), None)
    }
    fn replace(&mut self, bindings: &[Binding]) -> Result<(), String> {
        Self::replace(self, bindings)
    }
    fn disconnected(&self, reason: String) {
        (self.state.send)(Event::Disconnected(reason));
    }
}

impl Endpoint {
    pub(super) fn start(app_id: &str, send: Box<dyn Fn(Event) + Send>) -> Result<Self, String> {
        let mut endpoint = Self::connect(send)?;
        endpoint.manager.set_app_id(app_id.to_owned());
        endpoint.state.app_id = app_id.to_owned();
        Ok(endpoint)
    }

    fn connect(send: Box<dyn Fn(Event) + Send>) -> Result<Self, String> {
        // A single inherited connection belongs to the application, never
        // consume it for an optional second client.
        if std::env::var_os("WAYLAND_SOCKET").is_some() {
            return Err("Global shortcuts require a dedicated Wayland connection".into());
        }
        let conn = Connection::connect_to_env().map_err(|e| e.to_string())?;
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        let mut state = State {
            app_id: String::new(),
            send,
            global: None,
            discovered: false,
            active: vec![],
            staged: vec![],
            revoked: vec![],
            pending: 0,
            rejected: None,
        };
        let registry = conn.display().get_registry(&qh, ());
        conn.display().sync(&qh, ());
        let deadline = Instant::now() + TIMEOUT;
        while !state.discovered {
            pump(&mut queue, &mut state, None, Some(deadline))?;
        }
        let name = state
            .global
            .ok_or("Wayland compositor does not offer xx-hotkey-v1")?;
        let manager = registry.bind(name, 1, &qh, ());
        Ok(Self {
            manager,
            state,
            queue,
        })
    }

    fn replace(&mut self, bindings: &[Binding]) -> Result<(), String> {
        let state = &mut self.state;
        let handle = self.queue.handle();
        if let Some(b) = bindings.iter().find(|b| state.revoked.contains(&b.chord)) {
            return Err(format!(
                "{} was revoked. Unbind it and apply before retrying.",
                b.chord
            ));
        }
        state.rejected = None;
        for binding in bindings {
            if state
                .active
                .iter()
                .any(|r| r.binding.chord == binding.chord)
            {
                continue;
            }
            let object = self.manager.create_hotkey(&handle, ());
            object.set_description(binding.description.clone());
            let (keysym, mask) = trigger(&binding.chord);
            object.set_key_trigger(keysym, mask);
            object.commit();
            state.staged.push(Registered {
                object,
                binding: binding.clone(),
                held: false,
            });
        }
        state.pending = state.staged.len();
        let deadline = Instant::now() + TIMEOUT;
        while state.pending > 0 && state.rejected.is_none() {
            if let Err(e) = pump(&mut self.queue, state, None, Some(deadline)) {
                state.rejected = Some(e);
            }
        }
        if let Some(reason) = state.rejected.take() {
            for r in state.staged.drain(..) {
                r.object.destroy();
            }
            state.pending = 0;
            self.queue.flush().map_err(|e| e.to_string())?;
            return Err(reason);
        }
        state.active.retain_mut(|r| {
            if let Some(b) = bindings.iter().find(|b| b.chord == r.binding.chord) {
                r.held &= b.id == r.binding.id;
                r.binding.id = b.id;
                true
            } else {
                r.object.destroy();
                false
            }
        });
        state.active.append(&mut state.staged);
        state.revoked.clear();
        self.queue.flush().map_err(|e| e.to_string())
    }
}

fn trigger(chord: &KeyChord) -> (u32, manager::Modifiers) {
    // KeyChord stores Unicode canonically. XKB also has older symbolic
    // encodings for Cyrillic, Greek, etc. Use the keymap's conventional form.
    let mut symbol = chord.keysym;
    if (0x0100_0000..=0x0110_ffff).contains(&symbol)
        && let Some(c) = char::from_u32(symbol & 0x00ff_ffff)
    {
        let raw = xkeysym::Keysym::from_char(c).raw();
        if raw != 0 {
            symbol = raw;
        }
    }
    let bits = u32::from(chord.shift)
        | (u32::from(chord.ctrl) << 1)
        | (u32::from(chord.alt) << 2)
        | (u32::from(chord.super_key) << 3);
    (symbol, manager::Modifiers::from_bits_retain(bits))
}

// Wait for a display event or a command. Discovery and all bind responses
// share a deadline per operation. Idle listeners sleep indefinitely.
fn pump(
    queue: &mut EventQueue<State>,
    state: &mut State,
    command: Option<&UnixStream>,
    deadline: Option<Instant>,
) -> Result<bool, String> {
    if deadline.is_some_and(|d| Instant::now() >= d) {
        return Err("Wayland hotkey request timed out".into());
    }
    let dispatched = queue.dispatch_pending(state).map_err(|e| e.to_string())?;
    if state.discovered && state.global.is_none() {
        return Err("Wayland compositor does not offer xx-hotkey-v1".into());
    }
    if dispatched > 0 {
        return Ok(false);
    }
    queue.flush().map_err(|e| e.to_string())?;
    let Some(guard) = queue.prepare_read() else {
        return Ok(false);
    };
    let mut fds = vec![PollFd::from_borrowed_fd(
        guard.connection_fd(),
        PollFlags::IN,
    )];
    if let Some(command) = command {
        fds.push(PollFd::new(command, PollFlags::IN));
    }
    let timeout =
        deadline.map(|d| Timespec::try_from(d.saturating_duration_since(Instant::now())).unwrap());
    match poll(&mut fds, timeout.as_ref()) {
        Ok(0) => return Err("Wayland hotkey request timed out".into()),
        Err(rustix::io::Errno::INTR) => return Ok(false),
        Err(e) => return Err(e.to_string()),
        _ => {}
    }
    if fds.get(1).is_some_and(|fd| !fd.revents().is_empty()) {
        return Ok(true);
    }
    if !fds[0].revents().contains(PollFlags::IN) {
        return Err("Wayland hotkey listener stopped".into());
    }
    match guard.read() {
        Ok(_) => Ok(false),
        Err(WaylandError::Io(e)) if e.kind() == ErrorKind::WouldBlock => Ok(false),
        Err(e) => Err(e.to_string()),
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        s: &mut Self,
        _: &wl_registry::WlRegistry,
        e: wl_registry::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } if interface == manager::XxHotkeyManagerV1::interface().name && version >= 1 => {
                s.global = Some(name)
            }
            wl_registry::Event::GlobalRemove { name } if s.global == Some(name) => s.global = None,
            _ => {}
        }
    }
}
impl Dispatch<wl_callback::WlCallback, ()> for State {
    fn event(
        s: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        s.discovered = true;
    }
}
wayland_client::delegate_noop!(State: ignore manager::XxHotkeyManagerV1);

impl Dispatch<hotkey::XxHotkeyV1, ()> for State {
    fn event(
        s: &mut Self,
        key: &hotkey::XxHotkeyV1,
        e: hotkey::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use hotkey::Event as Wire;
        if let Some(r) = s.staged.iter().find(|r| r.object == *key) {
            match e {
                Wire::Bound => s.pending = s.pending.saturating_sub(1),
                Wire::Denied { message, .. } | Wire::Revoked { message } => {
                    s.rejected = Some(format!("Cannot register {}: {message}", r.binding.chord))
                }
                _ => {}
            }
            return;
        }
        let Some(index) = s.active.iter().position(|r| r.object == *key) else {
            return;
        };
        let r = &mut s.active[index];
        let id = r.binding.id;
        match e {
            Wire::Triggered { .. }
                if !r.held && !crate::recording::report(&s.app_id, &r.binding.chord) =>
            {
                r.held = true;
                (s.send)(Event::Pressed(id));
            }
            Wire::Released { .. } if r.held => {
                r.held = false;
                (s.send)(Event::Released(id));
            }
            Wire::Revoked { message } => {
                let removed = s.active.remove(index);
                s.revoked.push(removed.binding.chord);
                removed.object.destroy();
                if !s.staged.is_empty() {
                    s.rejected = Some("Shortcut revoked during registration".into());
                }
                (s.send)(Event::Revoked(id, message));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wire_modifiers_and_unshifted_symbols() {
        let (key, mods) = trigger(&"Ctrl+Alt+Shift+Super+B".parse().unwrap());
        assert_eq!((key, mods.bits()), (u32::from('b'), 15));
        assert_eq!(trigger(&"Ctrl+Print".parse().unwrap()).1.bits(), 2);
        assert_eq!(trigger(&"Shift+Ф".parse().unwrap()).0, 0x06c6);
    }
}
