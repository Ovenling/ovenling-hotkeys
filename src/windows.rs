//! Win32 registrations belong to a dedicated thread, even if the application
//! has no open windows. Only check release state while a trigger is held.
use crate::{Binding, Event, KeyChord};
use std::{
    collections::BTreeMap,
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
    sync::{Arc, mpsc},
    thread,
};
use windows_sys::Win32::{
    Foundation::{ERROR_HOTKEY_ALREADY_REGISTERED, WAIT_FAILED, WAIT_OBJECT_0},
    System::Threading::{CreateEventW, INFINITE, SetEvent},
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};
use xkeysym::key;

enum Command {
    Set(Vec<Binding>, mpsc::Sender<Result<(), String>>),
    Stop,
}

/// Owns a message queue and releases all registrations on drop.
#[derive(Debug)]
pub struct Listener {
    commands: mpsc::Sender<Command>,
    wake: Arc<OwnedHandle>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Listener {
    /// The callback runs on the listener thread and should only enqueue work.
    pub fn start(app_id: &str, send: impl Fn(Event) + Send + 'static) -> Result<Self, String> {
        // SAFETY: no name or security descriptor. An auto-reset event lets
        // the thread sleep until a command or a Win32 message arrives.
        let event = unsafe { CreateEventW(null(), 0, 0, null()) };
        if event.is_null() {
            return Err(io::Error::last_os_error().to_string());
        }
        // SAFETY: CreateEventW returned a new, non-null, uniquely owned handle.
        let wake = Arc::new(unsafe { OwnedHandle::from_raw_handle(event) });
        let signal = Arc::clone(&wake);
        let app_id = app_id.to_owned();
        let (commands, rx) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("ovenling-hotkeys".into())
            .spawn(move || {
                if let Err(error) = run(&signal, rx, &send, &app_id) {
                    send(Event::Disconnected(error));
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            commands,
            wake,
            worker: Some(worker),
        })
    }

    /// Replace all bindings. Failed registration leaves the old set active.
    pub fn set(&mut self, bindings: &[Binding]) -> Result<(), String> {
        crate::validate(bindings)?;
        if self
            .worker
            .as_ref()
            .is_some_and(|w| w.thread().id() == thread::current().id())
        {
            return Err("Cannot rebind inside a hotkey callback".into());
        }
        let (tx, rx) = mpsc::channel();
        self.request(Command::Set(bindings.to_vec(), tx))?;
        rx.recv().map_err(|_| "Windows hotkey listener stopped")?
    }

    fn request(&self, command: Command) -> Result<(), String> {
        self.commands
            .send(command)
            .map_err(|_| "Windows hotkey listener stopped")?;
        // SAFETY: both threads keep this event alive until the worker exits.
        if unsafe { SetEvent(self.wake.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error().to_string());
        }
        Ok(())
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        if self.request(Command::Stop).is_ok()
            && let Some(worker) = self.worker.take()
            && worker.thread().id() != thread::current().id()
        {
            let _ = worker.join();
        }
    }
}

struct Registration {
    token: i32,
    action: u32,
    key: u16,
    chord: KeyChord,
    held: bool,
}

impl Drop for Registration {
    fn drop(&mut self) {
        // SAFETY: registrations never leave the thread that created them.
        unsafe { UnregisterHotKey(null_mut(), self.token) };
    }
}

type Registrations = BTreeMap<i32, Registration>;

fn replace(active: &mut Registrations, bindings: &[Binding]) -> Result<(), String> {
    let mut requested = BTreeMap::new();
    let mut additions = Registrations::new();
    for binding in bindings {
        let chord = &binding.chord;
        let (key, modifiers) = native_chord(chord)?;
        // The virtual key byte and four modifier bits fit in Win32's
        // application ID range. Action IDs are independent and may change.
        let token = i32::from(key) | ((modifiers as i32) << 8);
        if requested.insert(token, binding.id).is_some() {
            return Err(format!("{chord} duplicates another Windows shortcut"));
        }
        if active.contains_key(&token) {
            continue;
        }
        // SAFETY: a null HWND associates the registration with this thread.
        if unsafe { RegisterHotKey(null_mut(), token, modifiers | MOD_NOREPEAT, u32::from(key)) }
            == 0
        {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(ERROR_HOTKEY_ALREADY_REGISTERED as i32) {
                return Err(format!(
                    "{chord} is already in use by Windows or another application."
                ));
            }
            return Err(format!("Windows could not register {chord}: {error}"));
        }
        additions.insert(
            token,
            Registration {
                token,
                action: binding.id,
                key,
                chord: chord.clone(),
                held: false,
            },
        );
    }
    // Before this point an error drops only the additions. A retained
    // trigger may be assigned to another action without re-grabbing it.
    active.retain(|token, registration| {
        let Some(&action) = requested.get(token) else {
            return false;
        };
        registration.held &= registration.action == action;
        registration.action = action;
        true
    });
    active.append(&mut additions);
    Ok(())
}

fn run(
    wake: &OwnedHandle,
    commands: mpsc::Receiver<Command>,
    send: &impl Fn(Event),
    app_id: &str,
) -> Result<(), String> {
    let mut active = Registrations::new();
    let handle = wake.as_raw_handle();
    loop {
        let timeout = if active.values().any(|r| r.held) {
            10
        } else {
            INFINITE
        };
        // SAFETY: the handle is valid for the whole wait. The dedicated
        // queue has no windows and needs only thread messages.
        let result = unsafe {
            MsgWaitForMultipleObjectsEx(1, &handle, timeout, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
        };
        match result {
            WAIT_FAILED => return Err(io::Error::last_os_error().to_string()),
            WAIT_OBJECT_0 => match commands.try_recv() {
                Ok(Command::Set(bindings, reply)) => {
                    let _ = reply.send(replace(&mut active, &bindings));
                }
                Ok(Command::Stop) | Err(mpsc::TryRecvError::Disconnected) => return Ok(()),
                Err(mpsc::TryRecvError::Empty) => {}
            },
            _ => {}
        }
        // Bound work per wake so incoming messages cannot starve shutdown.
        for _ in 0..64 {
            let mut msg = MSG::default();
            // SAFETY: msg is writable and PeekMessageW only reads our queue.
            if unsafe { PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) } == 0 {
                break;
            }
            if msg.message == WM_QUIT {
                return Err("Windows hotkey message queue closed".into());
            }
            if msg.message == WM_HOTKEY
                && let Ok(token) = i32::try_from(msg.wParam)
                && let Some(registration) = active.get_mut(&token)
            {
                // MOD_NOREPEAT implies a second press had a release in
                // between, even for two taps within one polling interval.
                if registration.held {
                    send(Event::Released(registration.action));
                }
                registration.held = !crate::recording::report(app_id, &registration.chord);
                if registration.held {
                    send(Event::Pressed(registration.action));
                }
            }
        }
        for registration in active.values_mut().filter(|r| r.held) {
            // SAFETY: read the physical state of this trigger only. Like
            // Wayland, releasing an accompanying modifier does not end a hold.
            if unsafe { GetAsyncKeyState(i32::from(registration.key)) } >= 0 {
                registration.held = false;
                send(Event::Released(registration.action));
            }
        }
    }
}

fn native_chord(chord: &KeyChord) -> Result<(u16, u32), String> {
    let mut modifiers = 0;
    for (enabled, bit) in [
        (chord.ctrl, MOD_CONTROL),
        (chord.alt, MOD_ALT),
        (chord.shift, MOD_SHIFT),
        (chord.super_key, MOD_WIN),
    ] {
        if enabled {
            modifiers |= bit;
        }
    }
    let key = match chord.keysym {
        key::a..=key::z => VK_A + (chord.keysym - key::a) as u16,
        key::_0..=key::_9 => VK_0 + (chord.keysym - key::_0) as u16,
        key::F12 => return Err(format!("Windows reserves {chord} for the debugger")),
        key::F1..=key::F24 => VK_F1 + (chord.keysym - key::F1) as u16,
        key::BackSpace => VK_BACK,
        key::Tab => VK_TAB,
        key::Clear => VK_CLEAR,
        key::Return => VK_RETURN,
        key::Pause => VK_PAUSE,
        key::Scroll_Lock => VK_SCROLL,
        key::Escape => VK_ESCAPE,
        key::Muhenkan => VK_NONCONVERT,
        key::Henkan => VK_CONVERT,
        key::Home => VK_HOME,
        key::Left => VK_LEFT,
        key::Up => VK_UP,
        key::Right => VK_RIGHT,
        key::Down => VK_DOWN,
        key::Page_Up => VK_PRIOR,
        key::Page_Down => VK_NEXT,
        key::End => VK_END,
        key::Print => VK_SNAPSHOT,
        key::Insert => VK_INSERT,
        key::Menu => VK_APPS,
        key::Help => VK_HELP,
        key::Delete => VK_DELETE,
        key::space => VK_SPACE,
        key::XF86_AudioLowerVolume => VK_VOLUME_DOWN,
        key::XF86_AudioMute => VK_VOLUME_MUTE,
        key::XF86_AudioRaiseVolume => VK_VOLUME_UP,
        key::XF86_AudioPlay | key::XF86_AudioPause => VK_MEDIA_PLAY_PAUSE,
        key::XF86_AudioStop => VK_MEDIA_STOP,
        key::XF86_AudioPrev => VK_MEDIA_PREV_TRACK,
        key::XF86_AudioNext => VK_MEDIA_NEXT_TRACK,
        key::XF86_HomePage => VK_BROWSER_HOME,
        key::XF86_Mail => VK_LAUNCH_MAIL,
        key::XF86_Search => VK_BROWSER_SEARCH,
        key::XF86_Calculator => VK_LAUNCH_APP2,
        key::XF86_Sleep => VK_SLEEP,
        symbol => {
            let unsupported = || format!("Cannot map {chord} on this Windows keyboard layout");
            let character = xkeysym::Keysym::new(symbol)
                .key_char()
                .filter(|c| !c.is_control())
                .and_then(|c| u16::try_from(u32::from(c)).ok())
                .ok_or_else(unsupported)?;
            // SAFETY: VkKeyScanW takes one UTF-16 code unit by value.
            let scan = unsafe { VkKeyScanW(character) };
            if scan < 0 || scan >> 8 > 7 {
                return Err(unsupported());
            }
            // VkKeyScan's shift-state bits differ from RegisterHotKey's.
            if scan & 0x100 != 0 {
                modifiers |= MOD_SHIFT;
            }
            if scan & 0x200 != 0 {
                modifiers |= MOD_CONTROL;
            }
            if scan & 0x400 != 0 {
                modifiers |= MOD_ALT;
            }
            (scan & 0xff) as u16
        }
    };
    Ok((key, modifiers))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_named_keys_and_modifiers() {
        for (source, key, modifiers) in [
            ("PrintScreen", VK_SNAPSHOT, 0),
            ("Ctrl+Shift+Q", VK_Q, MOD_CONTROL | MOD_SHIFT),
            ("Super+Alt+5", VK_5, MOD_WIN | MOD_ALT),
            ("Ctrl+Alt+Space", VK_SPACE, MOD_CONTROL | MOD_ALT),
            ("Henkan", VK_CONVERT, 0),
            ("F15", VK_F15, 0),
            ("F16", VK_F16, 0),
            ("F24", VK_F24, 0),
        ] {
            let chord = source.parse().unwrap();
            assert_eq!(native_chord(&chord).unwrap(), (key, modifiers), "{source}");
        }
        for source in ["F12", "F25", "Ctrl+F35"] {
            assert!(native_chord(&source.parse().unwrap()).is_err());
        }
    }
}
