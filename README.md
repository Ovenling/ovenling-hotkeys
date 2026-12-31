# ovenling-hotkeys

Application-owned global keyboard shortcuts for Windows, native X11 and
Wayland compositors advertising `xx_hotkey_manager_v1`. No desktop portal or
privileged input device access is required. Build without the default `native` feature for just the
serializable chord model and validation.

```rust
use ovenling_hotkeys::{Binding, Event, Listener, supported};
use std::sync::mpsc;

fn listen() -> Result<(), String> {
    if !supported() { return Ok(()); }
    let (tx, rx) = mpsc::channel();
    let mut listener = Listener::start("org.example.App", move |event| {
        let _ = tx.send(event);
    })?;
    listener.set(&[Binding {
        id: 1,
        chord: "Ctrl+Shift+F8".parse()?,
        description: "Capture a screenshot".into(),
    }])?;
    while let Ok(event) = rx.recv() {
        match event {
            Event::Pressed(id) => println!("Start {id}"),
            Event::Released(id) => println!("End {id}"),
            Event::Revoked(_, reason) | Event::Disconnected(reason) => return Err(reason),
        }
    }
    Ok(())
}
```

Keep one listener alive per application session. The callback runs on the
listener thread and must return promptly. Post work to the application's
event loop. Calling `set` replaces the full set, up to 128 unique IDs and
chords. A refused addition rolls back the additions and leaves previous
registrations in place. Pass an empty slice or drop the listener to release
the keys. Cancel held actions when removing or changing their bindings.

Use Ctrl, Alt, Shift, Super and one named key or character. Text-producing
keys need Ctrl, Alt or Super. Use the unshifted symbol and specify Shift
explicitly. Key names include PrintScreen, F1–F35, Henkan and Muhenkan.
Each platform may reject reserved or unsupported keys.

On native X11 the listener requests only the configured chords with passive
key grabs on the display roots. It uses the first unshifted keysym in the
server's keyboard map, ignores Caps Lock, Num Lock and Scroll Lock, negotiates
detectable autorepeat and releases all grabs when its connection closes.
Conflicting grabs fail the change without losing the previous set. A layout
change refreshes the grabs and reports revocation if the new map cannot be
registered. If both displays are present, the Wayland backend wins. A
Wayland session never silently takes global shortcuts through XWayland.

On Wayland discovery checks the live registry. A compositor can withdraw a
registration at any time. Report revocation to the user and remove the
chord before an explicit retry. A display disconnect ends the listener.
Windows uses RegisterHotKey on a dedicated message thread. Windows reports
presses only, so the listener checks the trigger key for release while held.

## Application settings

Use `settings::Action` to give each action a stable configuration name, a
display label and a list of defaults. Overlay the `settings::Overrides` maps
from lowest to highest priority. An absent action inherits. An empty list
disables that action. `settings::check` validates the effective set, including
collisions with inherited bindings. Check `supported()` before reading the
desktop section or showing shortcut controls.

`Session<A>` maps the native registration IDs to application actions.
Call `set` with the entire desired list and a callback that wakes the owner
loop. Drain `poll` on that loop. A held gesture must track the ID, since an
action can have several triggers. A removed binding, revocation or disconnect
must cancel the gesture without confirming it. A queued press for a removed
binding is discarded.

The optional `editor` crate supplies a recording-only egui popup. Call
`Recorder::input` before application accelerators, then `Recorder::row` for
each action. A native host can forward an unshifted key with `record_name`
while the recorder is armed. The application persists `Edit::Set` as a list
and `Edit::Restore` by removing the local override. A click opens the popup.
Recording starts only on request, and Escape cancels it. On Wayland call
`Recorder::recording_window` after drawing the editor with an owned display
or window handle. Return `ShortcutCheck::owned()` from the row's callback
when a key was removed from the draft but still belongs to the live listener.

Use `Session::set_available` at startup to keep non-conflicting registrations
when one is denied. A partial startup reports the failed keys and keeps the
accepted keys active. Continue using `Session::set` for atomic replacements.

### Checking a recording

The recorder checks the effective draft for duplicates, then uses
`ShortcutCheck::start` to try a temporary native registration off the UI
thread. It releases the trigger before returning success. Keep validating
the final set on Apply since ownership may change between those operations.

Some desktops consume an already registered hotkey before the focused window
can see it. During explicit recording, `Recording` opens a temporary local
socket scoped to this user's graphical session. A participating listener
reports its application ID and registered chord there instead of running the
action. A notification can only show a conflict. It cannot assign a binding
or run a command. Cancelling or leaving the recorder closes the socket.

A recorder cannot identify a key that the OS or an unrelated application
consumes without delivering an event. On Wayland the focused recorder asks
for shortcut inhibition when available.

## Development

Run `cargo test --locked`, `cargo test --locked --no-default-features` and
`cargo clippy --locked --all-targets -- -D warnings`. To exercise live
registration, run the ignored registration test on an isolated supported
desktop with Ctrl+Alt+Shift+F7 through F9 available. Run
`cargo test --manifest-path editor/Cargo.toml` to check the recorder.
To exercise X11 registration, hold/release, lock modifiers and recording
conflicts, use `cargo test --locked --test x11 -- --ignored` on a private Xvfb
server with XTEST, an isolated XDG_RUNTIME_DIR and no Wayland variables.

Applications pin `ovenling-hotkeys` and `ovenling-shortcut-editor` to one Git
commit. When updating the pin, refresh the application lockfile and Nix source
hash together. Check that the editor and its host resolve the same egui version.
Cargo source replacements can point the pinned URL at a local Git mirror
during development.

## Sources

The chord parser comes from Cookie Cutter. Windows registration follows
Swirl's implementation. The XML is the unmodified [xx-hotkey-v1 protocol
shipped by Hyprland 0.57.2](https://github.com/hyprwm/Hyprland/blob/v0.57.2/protocols/xx-hotkey-v1.xml).
The [experimental protocol](https://wayland.app/protocols/xx-hotkey-v1)
and this library use the MIT license. See the XML header and LICENSE.
