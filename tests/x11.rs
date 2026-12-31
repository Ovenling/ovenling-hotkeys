#![cfg(all(target_os = "linux", feature = "native"))]

use ovenling_hotkeys::{Binding, Event, Listener, Recording};
use std::{sync::mpsc, time::Duration};
use x11rb::{
    connection::Connection,
    protocol::{
        xproto::{ConnectionExt, KEY_PRESS_EVENT, KEY_RELEASE_EVENT},
        xtest,
    },
};
#[test]
#[ignore = "run only in an isolated Xvfb session with XTEST"]
fn hotkeys_on_a_private_x_display() {
    assert!(ovenling_hotkeys::x11_session());
    let (conn, screen) = x11rb::connect(None).unwrap();
    let setup = conn.setup();
    let first = setup.min_keycode;
    let syms = conn
        .get_keyboard_mapping(first, setup.max_keycode - first + 1)
        .unwrap()
        .reply()
        .unwrap();
    let key = |sym: u32, down: bool| {
        let code = syms
            .keysyms
            .chunks(usize::from(syms.keysyms_per_keycode))
            .position(|s| s[0] == sym)
            .expect("test keyboard") as u8
            + first;
        xtest::fake_input(
            &conn,
            if down {
                KEY_PRESS_EVENT
            } else {
                KEY_RELEASE_EVENT
            },
            code,
            0,
            setup.roots[screen].root,
            0,
            0,
            0,
        )
        .unwrap()
        .check()
        .unwrap();
    };
    let (tx, rx) = mpsc::channel();
    let mut listener =
        Listener::start("ing.ovenl.pantry", move |event| tx.send(event).unwrap()).unwrap();
    let binding = Binding {
        id: 7,
        chord: "Ctrl+Shift+K".parse().unwrap(),
        description: "private test".into(),
    };
    listener.set(&[binding]).unwrap();
    for lock in [None, Some(0xffe5), Some(0xff7f)] {
        if let Some(lock) = lock {
            key(lock, true);
            key(lock, false);
        }
        key(0xffe3, true);
        key(0xffe1, true);
        key(0x6b, true);
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            Event::Pressed(7)
        );
        // A held trigger must not receive a synthetic release on key repeat.
        assert!(rx.recv_timeout(Duration::from_millis(800)).is_err());
        key(0xffe1, false);
        key(0xffe3, false);
        key(0x6b, false);
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            Event::Released(7)
        );
    }
    let mut recording = Recording::start().expect("private XDG_RUNTIME_DIR");
    key(0xffe3, true);
    key(0xffe1, true);
    key(0x6b, true);
    key(0x6b, false);
    key(0xffe3, false);
    key(0xffe1, false);
    let warning = (0..100)
        .find_map(|_| {
            std::thread::sleep(Duration::from_millis(10));
            recording.poll()
        })
        .expect("conflict notification");
    assert!(warning.contains("Pantry") && warning.contains("Ctrl+Shift+K"));
    assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
}
