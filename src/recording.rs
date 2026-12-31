//! Some global shortcuts are consumed before an editor sees them. While one of our editors is explicitly recording,
//! report a conflict there instead of firing an existing Ovenling action.
//! This channel can only report conflicts. It cannot assign or activate keys.
use crate::KeyChord;
#[cfg(target_os = "linux")]
use std::os::unix::net::{UnixListener, UnixStream};
use std::{
    fs,
    io::{self, Read, Write},
    path::PathBuf,
    time::{Duration, Instant},
};
#[cfg(windows)]
use uds_windows::{UnixListener, UnixStream};

#[cfg(target_os = "linux")]
fn address() -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let dir = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
    let meta = dir.metadata().ok()?;
    if !dir.is_absolute()
        || !meta.is_dir()
        || meta.mode() & 0o077 != 0
        || meta.uid() != rustix::process::geteuid().as_raw()
    {
        return None;
    }
    if crate::x11_session() {
        use std::hash::{Hash, Hasher};
        // A local X socket may be abstract. Scope the rendezvous to this
        // display, and never interpolate a user-controlled host into a path.
        let mut display = std::collections::hash_map::DefaultHasher::new();
        std::env::var_os("DISPLAY")?.hash(&mut display);
        return Some(dir.join(format!("ing.ovenl.record-x11-{:x}.sock", display.finish())));
    }
    let display = dir
        .join(std::env::var_os("WAYLAND_DISPLAY")?)
        .metadata()
        .ok()?;
    Some(dir.join(format!(
        "ing.ovenl.record-{:x}-{:x}.sock",
        display.dev(),
        display.ino()
    )))
}

#[cfg(windows)]
fn address() -> Option<PathBuf> {
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    let mut session = 0;
    // SAFETY: session points to a writable DWORD.
    if !dir.is_absolute() || unsafe { ProcessIdToSessionId(std::process::id(), &mut session) } == 0
    {
        return None;
    }
    Some(dir.join(format!("ing.ovenl.record-{session}.sock")))
}

pub(crate) fn report(app_id: &str, key: &KeyChord) -> bool {
    let Some(path) = address() else { return false };
    if !path.exists() {
        return false;
    }
    // No listener, including a stale socket left by a crashed recorder,
    // must ever prevent the normal action.
    let Ok(mut stream) = UnixStream::connect(path) else {
        return false;
    };
    let message = format!("{app_id} {key}\n");
    stream.set_nonblocking(true).is_ok() && stream.write_all(message.as_bytes()).is_ok()
}

/// Exists only until the focused editor stops recording. No key history is saved.
pub struct Recording {
    listener: Option<UnixListener>,
    address: PathBuf,
    pending: Option<(UnixStream, Instant, Vec<u8>)>,
}

impl Recording {
    pub fn start() -> Option<Self> {
        Self::bind(address()?).ok()
    }

    fn bind(path: PathBuf) -> io::Result<Self> {
        // Never replace a regular file or another active recorder.
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::FileTypeExt;
            if path
                .symlink_metadata()
                .is_ok_and(|m| m.file_type().is_socket())
                && UnixStream::connect(&path)
                    .is_err_and(|e| e.kind() == io::ErrorKind::ConnectionRefused)
            {
                fs::remove_file(&path)?;
            }
        }
        let listener = UnixListener::bind(&path)?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener: Some(listener),
            address: path,
            pending: None,
        })
    }

    pub fn poll(&mut self) -> Option<String> {
        if self.pending.is_none() {
            let (stream, _) = self.listener.as_ref()?.accept().ok()?;
            stream.set_nonblocking(true).ok()?;
            self.pending = Some((stream, Instant::now(), Vec::new()));
        }
        let (mut stream, start, mut message) = self.pending.take()?;
        let mut bytes = [0; 384];
        match stream.read(&mut bytes) {
            Ok(0) => return None,
            Ok(n) => message.extend_from_slice(&bytes[..n]),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => (),
            Err(_) => return None,
        }
        if !message.ends_with(b"\n") {
            if start.elapsed() < Duration::from_millis(200) && message.len() < bytes.len() {
                self.pending = Some((stream, start, message));
            }
            return None;
        }
        let (app, key) = std::str::from_utf8(&message)
            .ok()?
            .trim_end()
            .split_once(' ')?;
        let owner = match app {
            "ing.ovenl.cookie_cutter" => "Cookie Cutter",
            "ing.ovenl.parchment" => "Parchment",
            "ing.ovenl.pantry" => "Pantry",
            "ing.ovenl.rolling_pin" => "Rolling Pin",
            "ing.ovenl.swirl" => "Swirl",
            _ => "another application",
        };
        let key: KeyChord = key.parse().ok()?;
        Some(format!("{key} is already in use by {owner}."))
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        drop(self.listener.take());
        let _ = fs::remove_file(&self.address);
    }
}
