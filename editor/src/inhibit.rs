//! Ask the compositor to deliver its own shortcuts to the focused recorder.
//! A separate event queue on the host's display can reference its wl_surface.
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    backend::{Backend, ObjectId},
    protocol::{wl_registry, wl_seat::WlSeat, wl_surface::WlSurface},
};
use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::{
    zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1 as Manager,
    zwp_keyboard_shortcuts_inhibitor_v1::ZwpKeyboardShortcutsInhibitorV1 as Inhibitor,
};

#[derive(Default)]
struct Globals {
    manager: Option<Manager>,
    seats: Vec<WlSeat>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for Globals {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            if interface == Manager::interface().name {
                state.manager = Some(registry.bind(name, 1, qh, ()));
            } else if interface == WlSeat::interface().name && version >= 5 {
                state.seats.push(registry.bind(name, 5, qh, ()));
            }
        }
    }
}
wayland_client::delegate_noop!(Globals: Manager);
wayland_client::delegate_noop!(Globals: ignore Inhibitor);
wayland_client::delegate_noop!(Globals: ignore WlSeat);

pub(super) struct Guard {
    inhibitors: Vec<Inhibitor>,
    connection: Connection,
    // The borrowed display must outlive the guest connection above.
    _owner: Box<dyn HasDisplayHandle>,
}

impl Guard {
    fn new(
        owner: impl HasDisplayHandle + 'static,
        window: &(impl HasWindowHandle + HasDisplayHandle),
    ) -> Option<Self> {
        let RawWindowHandle::Wayland(surface) = window.window_handle().ok()?.as_raw() else {
            return None;
        };
        let RawDisplayHandle::Wayland(display) = owner.display_handle().ok()?.as_raw() else {
            return None;
        };
        if window.display_handle().ok()?.as_raw() != RawDisplayHandle::Wayland(display) {
            return None;
        }
        // SAFETY: the owned display handle is kept alive until after the
        // connection is dropped. The surface is borrowed only for this call.
        let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
        let connection = Connection::from_backend(backend);
        // SAFETY: the window handle provides a valid wl_surface on this display.
        let id =
            unsafe { ObjectId::from_ptr(WlSurface::interface(), surface.surface.as_ptr().cast()) }
                .ok()?;
        let surface = WlSurface::from_id(&connection, id).ok()?;
        let mut queue = connection.new_event_queue();
        let qh = queue.handle();
        let mut globals = Globals::default();
        let _registry = connection.display().get_registry(&qh, ());
        queue.roundtrip(&mut globals).ok()?;
        let mut inhibitors = Vec::new();
        for seat in globals.seats {
            if let Some(manager) = &globals.manager {
                inhibitors.push(manager.inhibit_shortcuts(&surface, &seat, &qh, ()));
            }
            seat.release();
        }
        if let Some(manager) = globals.manager {
            manager.destroy();
        }
        let _ = connection.flush();
        Some(Self {
            inhibitors,
            connection,
            _owner: Box::new(owner),
        })
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        for inhibitor in self.inhibitors.drain(..) {
            inhibitor.destroy();
        }
        let _ = self.connection.flush();
    }
}

impl super::Recorder {
    /// Call after drawing the recorder. Use a window Arc or an owned event-loop
    /// display handle to keep the display alive for the duration of recording.
    pub fn recording_window(
        &mut self,
        owner: impl HasDisplayHandle + 'static,
        window: &(impl HasWindowHandle + HasDisplayHandle),
    ) {
        if self.recording {
            if self.guard.is_none() {
                self.guard = Guard::new(owner, window);
            }
        } else {
            self.guard = None;
        }
    }
}
