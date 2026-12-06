//! System-wide hotkey for the dropdown (Quake) terminal. X11 only: a passive
//! key grab on the root window from a private connection, reported to the UI
//! thread over a channel. Wayland has no global grab; there the in-app action
//! and the palette still toggle the dropdown.
use purrminal_keymap::{Key, Keystroke, NamedKey};

/// X keysym for a Tabby key, for the subset that makes sense as a global hotkey.
pub fn keysym(key: &Key) -> Option<u32> {
    Some(match key {
        Key::Char(c) if c.is_ascii_graphic() => c.to_ascii_lowercase() as u32,
        Key::Char(_) => return None,
        Key::F(n) if (1..=24).contains(n) => 0xffbe + (*n as u32 - 1),
        Key::F(_) => return None,
        Key::Named(n) => match n {
            NamedKey::Space => 0x20,
            NamedKey::Enter => 0xff0d,
            NamedKey::Tab => 0xff09,
            NamedKey::Escape => 0xff1b,
            NamedKey::Backspace => 0xff08,
            NamedKey::Delete => 0xffff,
            NamedKey::Insert => 0xff63,
            NamedKey::Home => 0xff50,
            NamedKey::End => 0xff57,
            NamedKey::PageUp => 0xff55,
            NamedKey::PageDown => 0xff56,
            NamedKey::Left => 0xff51,
            NamedKey::Up => 0xff52,
            NamedKey::Right => 0xff53,
            NamedKey::Down => 0xff54,
        },
    })
}

/// X modifier mask (Shift=1, Control=4, Mod1/Alt=8, Mod4/Super=64).
pub fn modmask(ks: &Keystroke) -> u16 {
    let m = ks.modifiers;
    (if m.shift { 1 } else { 0 }) | (if m.ctrl { 4 } else { 0 }) | (if m.alt { 8 } else { 0 }) | (if m.meta { 64 } else { 0 })
}

/// Lock-key variants a grab must cover so Caps/Num Lock do not defeat it.
pub const LOCK_VARIANTS: [u16; 4] = [0, 2 /* Lock */, 16 /* Mod2 = NumLock */, 2 | 16];

pub fn parse(hotkey: &str) -> Option<(u32, u16)> {
    let ks = Keystroke::parse(hotkey).ok()?;
    let sym = keysym(ks.key.as_ref()?)?;
    Some((sym, modmask(&ks)))
}

/// A global grab can only safely take function keys or a chord with a
/// modifier: grabbing a bare letter would stop it from being typed anywhere.
pub fn is_safe(hotkey: &str) -> bool {
    let Ok(ks) = Keystroke::parse(hotkey) else { return false };
    let Some(key) = ks.key.as_ref() else { return false };
    keysym(key).is_some() && (matches!(key, Key::F(_)) || modmask(&ks) & !1 != 0)
}

/// A live grab. Dropping it releases the key (the listener thread notices
/// within ~50 ms and ungrabs), so the hotkey can be rebound at runtime.
pub struct Grab {
    pub events: flume::Receiver<()>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Grab {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Start the grab. `None` without an X display or when the key cannot be grabbed.
#[cfg(target_os = "linux")]
pub fn spawn(hotkey: &str) -> Option<Grab> {
    use std::sync::atomic::{AtomicBool, Ordering};
    use x11rb::connection::Connection;
    use x11rb::protocol::Event;
    use x11rb::protocol::xproto::{ConnectionExt, GrabMode, ModMask};

    if !is_safe(hotkey) {
        return None;
    }
    let (sym, mods) = parse(hotkey)?;
    std::env::var_os("DISPLAY")?;
    let (tx, rx) = flume::unbounded();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<bool>();
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let stop_thread = stop.clone();
    let thread = std::thread::Builder::new().name("quake-hotkey".into()).spawn(move || {
        let Ok((conn, screen)) = x11rb::connect(None) else { let _ = ready_tx.send(false); return };
        let root = conn.setup().roots[screen].root;
        let (min, max) = (conn.setup().min_keycode, conn.setup().max_keycode);
        let Some(map) = conn.get_keyboard_mapping(min, max - min + 1).ok().and_then(|c| c.reply().ok()) else {
            let _ = ready_tx.send(false);
            return;
        };
        let per = map.keysyms_per_keycode.max(1) as usize;
        let keycode = map.keysyms.chunks(per).position(|syms| syms.contains(&sym)).map(|i| min + i as u8);
        let Some(keycode) = keycode else { let _ = ready_tx.send(false); return };
        let mut ok = true;
        for extra in LOCK_VARIANTS {
            let cookie = conn.grab_key(true, root, ModMask::from(mods | extra), keycode, GrabMode::ASYNC, GrabMode::ASYNC);
            ok &= cookie.map(|c| c.check().is_ok()).unwrap_or(false);
        }
        let _ = conn.flush();
        let _ = ready_tx.send(ok);
        if !ok {
            return;
        }
        while !stop_thread.load(Ordering::Relaxed) {
            match conn.poll_for_event() {
                Ok(Some(Event::KeyPress(_))) => {
                    if tx.send(()).is_err() {
                        break;
                    }
                }
                Ok(Some(_)) => {}
                Ok(None) => std::thread::sleep(std::time::Duration::from_millis(40)),
                Err(_) => break,
            }
        }
        for extra in LOCK_VARIANTS {
            let _ = conn.ungrab_key(keycode, root, ModMask::from(mods | extra));
        }
        let _ = conn.flush();
    }).ok()?;
    match ready_rx.recv_timeout(std::time::Duration::from_secs(2)) {
        Ok(true) => Some(Grab { events: rx, stop, thread: Some(thread) }),
        _ => {
            log::warn!("quake hotkey {hotkey:?}: global grab unavailable");
            stop.store(true, Ordering::Relaxed);
            let _ = thread.join();
            None
        }
    }
}

#[cfg(not(target_os = "linux"))]
pub fn spawn(_hotkey: &str) -> Option<Grab> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_common_hotkeys_to_keysyms_and_masks() {
        assert_eq!(parse("F12"), Some((0xffc9, 0)));
        assert_eq!(parse("Ctrl-`"), Some((0x60, 4)));
        assert_eq!(parse("Ctrl-Alt-T"), Some((0x74, 4 | 8)));
        assert_eq!(parse("Shift-Space"), Some((0x20, 1)));
        assert_eq!(parse("Meta-Enter"), Some((0xff0d, 64)));
    }

    #[test]
    fn rejects_modifier_only_and_garbage() {
        assert_eq!(parse("Ctrl"), None);
        assert_eq!(parse(""), None);
    }

    #[test]
    fn only_function_keys_and_modified_chords_are_safe_to_grab_globally() {
        assert!(is_safe("F12"));
        assert!(is_safe("Ctrl-`"));
        assert!(is_safe("Alt-Space"));
        assert!(!is_safe("T"), "a bare letter would be stolen from every app");
        assert!(!is_safe("Shift-A"), "Shift alone still types a letter");
        assert!(!is_safe("Enter"));
        assert!(!is_safe("garbage-"));
    }
}
