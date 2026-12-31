//! Shared worker and control channel for the two Linux window systems.
use crate::{Binding, Event};
use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
    sync::mpsc,
    thread,
};

const STOPPED: &str = "Linux hotkey listener stopped";
type Reply = mpsc::Sender<Result<(), String>>;

/// Prefer native Wayland. A DISPLAY provided only for XWayland cannot be used
/// for global shortcuts, overlays or desktop capture.
pub fn x11_session() -> bool {
    let present = |name| std::env::var_os(name).is_some_and(|s| !s.is_empty());
    present("DISPLAY")
        && !present("WAYLAND_DISPLAY")
        && !present("WAYLAND_SOCKET")
        && !std::env::var("XDG_SESSION_TYPE").is_ok_and(|t| t.eq_ignore_ascii_case("wayland"))
}

pub fn supported() -> bool {
    if x11_session() {
        crate::x11::supported()
    } else {
        crate::wayland::supported()
    }
}

pub(super) trait Backend: Send {
    fn wait_command(&mut self, command: &UnixStream) -> Result<bool, String>;
    fn replace(&mut self, bindings: &[Binding]) -> Result<(), String>;
    fn disconnected(&self, reason: String);
}

/// Owns the registrations and their private display connection.
#[derive(Debug)]
pub struct Listener {
    wake: UnixStream,
    changes: mpsc::Sender<(Vec<Binding>, Reply)>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Listener {
    /// The callback runs on the worker. Only enqueue work from it.
    pub fn start(app_id: &str, send: impl Fn(Event) + Send + 'static) -> Result<Self, String> {
        if app_id.is_empty() || app_id.contains('\0') || app_id.len() > 255 {
            return Err("Invalid hotkey application ID".into());
        }
        let mut endpoint: Box<dyn Backend> = if x11_session() {
            Box::new(crate::x11::Endpoint::start(app_id, Box::new(send))?)
        } else {
            Box::new(crate::wayland::Endpoint::start(app_id, Box::new(send))?)
        };
        let (wake, mut command) = UnixStream::pair().map_err(|e| e.to_string())?;
        let (changes, rx) = mpsc::channel::<(Vec<Binding>, Reply)>();
        let worker = thread::Builder::new()
            .name("ovenling-hotkeys".into())
            .spawn(move || {
                loop {
                    match endpoint.wait_command(&command) {
                        Ok(false) => continue,
                        Ok(true) => {
                            let mut byte = [0];
                            if command.read_exact(&mut byte).is_err() {
                                break;
                            }
                            let Ok((bindings, reply)) = rx.try_recv() else {
                                break;
                            };
                            let _ = reply.send(endpoint.replace(&bindings));
                        }
                        Err(error) => {
                            endpoint.disconnected(error);
                            break;
                        }
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            wake,
            changes,
            worker: Some(worker),
        })
    }

    /// A denied set discards only newly requested keys. An unchanged chord
    /// keeps its existing registration, even when the action IDs are reordered.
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
        self.changes
            .send((bindings.to_vec(), tx))
            .map_err(|_| STOPPED)?;
        self.wake.write_all(&[1]).map_err(|_| STOPPED)?;
        rx.recv().map_err(|_| STOPPED)?
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = self.wake.shutdown(std::net::Shutdown::Write);
        if let Some(worker) = self.worker.take()
            && worker.thread().id() != thread::current().id()
        {
            let _ = worker.join();
        }
    }
}
