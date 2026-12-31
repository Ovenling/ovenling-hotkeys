#![cfg(all(feature = "native", any(windows, target_os = "linux")))]

use ovenling_hotkeys::{Binding, Listener, ShortcutCheck, supported};

fn key(id: u32, function: u32) -> Binding {
    Binding {
        id,
        chord: format!("Ctrl+Alt+Shift+F{function}").parse().unwrap(),
        description: "Check hotkey ownership".into(),
    }
}

#[test]
#[ignore = "requires an isolated desktop with Ctrl+Alt+Shift+F7, F8 and F9 free"]
fn registration_is_transactional_and_releases_on_drop() {
    assert!(supported());
    let mut a = Listener::start("org.example.First", |_| {}).unwrap();
    let mut b = Listener::start("org.example.Second", |_| {}).unwrap();
    a.set(&[key(1, 7)]).unwrap();
    b.set(&[key(1, 8)]).unwrap();
    check_recording(7).expect_err("another client owns F7");
    check_recording(9).expect("free key must be released after the probe");
    assert!(a.set(&[key(2, 9), key(3, 8)]).is_err());
    assert!(b.set(&[key(1, 7)]).is_err());
    b.set(&[key(1, 9)]).unwrap();
    a.set(&[key(2, 7), key(3, 8)]).unwrap();
    a.set(&[]).unwrap();
    b.set(&[key(1, 8)]).unwrap();
    let mut session = ovenling_hotkeys::Session::default();
    let items = [8, 9].map(|n| ovenling_hotkeys::Shortcut {
        action: n,
        chord: key(1, n).chord,
        description: "Test".into(),
    });
    assert!(
        session
            .set_available("org.example.Partial", items.to_vec(), || {})
            .is_err()
    );
    assert_eq!(session.count(), 1);
    assert!(b.set(&[key(1, 9)]).is_err());
    drop(session);
    drop(b);
    a.set(&[key(1, 8)]).unwrap();
}

fn check_recording(function: u32) -> Result<(), String> {
    let check = ShortcutCheck::start("org.example.Check", "Test", &key(1, function).chord)?;
    for _ in 0..500 {
        if let Some(result) = check.poll() {
            return result;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("Recording check timed out");
}
