//! Passive grabs only for the requested shortcuts. No root event selection,
//! raw input subscription, or privileged access is required.
use crate::{Binding, Event, KeyChord, linux::Backend};
use rustix::event::{PollFd, PollFlags, poll};
use std::{
    collections::{BTreeMap, HashMap},
    os::unix::net::UnixStream,
};
use x11rb::{
    connection::Connection,
    protocol::{
        Event as XEvent, xkb,
        xproto::{ConnectionExt, GrabMode, Mapping},
    },
    rust_connection::RustConnection,
};

type Trigger = (u32, u8, u16);
type Plan = BTreeMap<Trigger, Binding>;

fn reason(e: impl std::fmt::Display) -> String {
    format!("X11 hotkeys: {e}")
}

fn connect() -> Result<RustConnection, String> {
    let (conn, _) = x11rb::connect(None).map_err(reason)?;
    // Without detectable repeat a held key can look like repeated releases,
    // which would incorrectly commit a hold-and-steer action.
    let xkb = xkb::use_extension(&conn, 1, 0)
        .map_err(reason)?
        .reply()
        .map_err(reason)?;
    if !xkb.supported {
        return Err("X11 keyboard does not support XKB".into());
    }
    let repeat = xkb::PerClientFlag::DETECTABLE_AUTO_REPEAT;
    let flags = xkb::per_client_flags(
        &conn,
        xkb::ID::USE_CORE_KBD.into(),
        repeat,
        repeat,
        Default::default(),
        Default::default(),
        Default::default(),
    )
    .map_err(reason)?
    .reply()
    .map_err(reason)?;
    if !flags.value.contains(repeat) {
        return Err("X11 keyboard does not support detectable repeat".into());
    }
    Ok(conn)
}
pub(super) fn supported() -> bool {
    connect().is_ok()
}

struct Keymap {
    keys: Vec<(u8, u32)>,
    alt: u16,
    logo: u16,
    locks: Vec<u16>,
}
impl Keymap {
    fn read(conn: &RustConnection) -> Result<Self, String> {
        let setup = conn.setup();
        let first = setup.min_keycode;
        let n = setup
            .max_keycode
            .checked_sub(first)
            .and_then(|v| v.checked_add(1))
            .ok_or("Invalid X keycode range")?;
        let mapping = conn
            .get_keyboard_mapping(first, n)
            .map_err(reason)?
            .reply()
            .map_err(reason)?;
        let stride = usize::from(mapping.keysyms_per_keycode);
        if stride == 0 {
            return Err("Empty X keyboard mapping".into());
        }
        let symbols = |code: u8| {
            code.checked_sub(first)
                .and_then(|index| mapping.keysyms.get(usize::from(index) * stride))
                .copied()
                .unwrap_or(0)
        };
        let keys = (first..=setup.max_keycode)
            .filter_map(|code| {
                let symbol =
                    KeyChord::from_keysym(symbols(code), false, false, false, false)?.keysym;
                Some((code, symbol))
            })
            .collect();
        let modifiers = conn
            .get_modifier_mapping()
            .map_err(reason)?
            .reply()
            .map_err(reason)?;
        let mut alt = 0;
        let mut logo = 0;
        let mut ignore = 2; // Lock is the second core modifier.
        for (index, group) in modifiers
            .keycodes
            .chunks((modifiers.keycodes.len() / 8).max(1))
            .enumerate()
        {
            let bit = 1u16 << index;
            for code in group {
                match symbols(*code) {
                    0xffe9 | 0xffea => alt |= bit,
                    0xffeb | 0xffec => logo |= bit,
                    0xff7f | 0xff14 => ignore |= bit,
                    _ => {}
                }
            }
        }
        let locks = (0..=255).filter(|n| n & !ignore == 0).collect();
        Ok(Self {
            keys,
            alt,
            logo,
            locks,
        })
    }
    fn plan(&self, roots: &[u32], bindings: &[Binding]) -> Result<Plan, String> {
        let mut result = Plan::new();
        for b in bindings {
            let chord = &b.chord;
            let mut mask = u16::from(chord.shift) | (u16::from(chord.ctrl) << 2);
            for (needed, bits, name) in [
                (chord.alt, self.alt, "Alt"),
                (chord.super_key, self.logo, "Super"),
            ] {
                if needed {
                    if !bits.is_power_of_two() {
                        return Err(format!("No unique X11 modifier for {name} in {chord}"));
                    }
                    mask |= bits;
                }
            }
            let mut found = false;
            for &(key, symbol) in &self.keys {
                if chord.keysym != symbol {
                    continue;
                }
                found = true;
                for &root in roots {
                    for &lock in &self.locks {
                        if result.insert((root, key, mask | lock), b.clone()).is_some() {
                            return Err(format!("Overlapping X11 bindings for {chord}"));
                        }
                    }
                }
            }
            if !found {
                return Err(format!(
                    "{chord} is not available in the X11 keyboard layout"
                ));
            }
        }
        Ok(result)
    }
}

pub(super) struct Endpoint {
    conn: RustConnection,
    app_id: String,
    send: Box<dyn Fn(Event) + Send>,
    bindings: Vec<Binding>,
    grabs: Plan,
    // None marks a shortcut consumed by a recorder until release.
    held: HashMap<u8, Option<u32>>,
}
impl Endpoint {
    pub(super) fn start(app_id: &str, send: Box<dyn Fn(Event) + Send>) -> Result<Self, String> {
        Ok(Self {
            conn: connect()?,
            app_id: app_id.into(),
            send,
            bindings: vec![],
            grabs: Plan::new(),
            held: HashMap::new(),
        })
    }
    fn release(&self, (root, key, mask): Trigger) -> Result<(), String> {
        self.conn
            .ungrab_key(key, root, mask.into())
            .map_err(reason)?
            .check()
            .map_err(reason)
    }
    fn on_event(&mut self, e: XEvent) -> Result<(), String> {
        match e {
            XEvent::KeyPress(key) if key.response_type & 0x80 == 0 => {
                if let Some(b) = self
                    .grabs
                    .get(&(key.root, key.detail, u16::from(key.state) & 255))
                    && !self.held.contains_key(&key.detail)
                {
                    let active = !crate::recording::report(&self.app_id, &b.chord);
                    self.held.insert(key.detail, active.then_some(b.id));
                    if active {
                        (self.send)(Event::Pressed(b.id));
                    }
                }
            }
            XEvent::KeyRelease(key) if key.response_type & 0x80 == 0 => {
                if let Some(Some(id)) = self.held.remove(&key.detail) {
                    (self.send)(Event::Released(id));
                }
            }
            XEvent::MappingNotify(change) if change.request != Mapping::POINTER => {
                let previous = self.bindings.clone();
                if let Err(e) = self.replace(&previous) {
                    self.replace(&[])?;
                    for b in previous {
                        (self.send)(Event::Revoked(
                            b.id,
                            format!("Keyboard layout changed: {e}"),
                        ));
                    }
                }
            }
            XEvent::Error(e) => return Err(format!("X11 hotkeys: {e:?}")),
            _ => {}
        }
        Ok(())
    }
}
impl Backend for Endpoint {
    fn disconnected(&self, reason: String) {
        (self.send)(Event::Disconnected(reason));
    }
    fn wait_command(&mut self, command: &UnixStream) -> Result<bool, String> {
        while let Some(e) = self.conn.poll_for_event().map_err(reason)? {
            self.on_event(e)?;
        }
        let mut fds = [
            PollFd::new(command, PollFlags::IN),
            PollFd::new(self.conn.stream(), PollFlags::IN),
        ];
        match poll(&mut fds, None) {
            Err(rustix::io::Errno::INTR) => Ok(false),
            Err(e) => Err(reason(e)),
            Ok(_) => Ok(!fds[0].revents().is_empty()),
        }
    }
    fn replace(&mut self, bindings: &[Binding]) -> Result<(), String> {
        let roots: Vec<_> = self.conn.setup().roots.iter().map(|s| s.root).collect();
        let next = Keymap::read(&self.conn)?.plan(&roots, bindings)?;
        let mut acquired = vec![];
        for (&t @ (root, key, mask), binding) in &next {
            if self.grabs.contains_key(&t) {
                continue;
            }
            let request = self
                .conn
                .grab_key(
                    false,
                    root,
                    mask.into(),
                    key,
                    GrabMode::ASYNC,
                    GrabMode::ASYNC,
                )
                .map_err(reason)?;
            if let Err(e) = request.check() {
                for t in acquired {
                    self.release(t)?;
                }
                return Err(format!(
                    "{} is already in use or unavailable on X11: {e}",
                    binding.chord
                ));
            }
            acquired.push(t);
        }
        for &t in self.grabs.keys() {
            if !next.contains_key(&t) {
                self.release(t)?;
            }
        }
        self.held.retain(|code, id| {
            next.iter()
                .any(|((_, key, _), b)| code == key && id.is_none_or(|id| b.id == id))
        });
        self.grabs = next;
        self.bindings = bindings.to_vec();
        Ok(())
    }
}
