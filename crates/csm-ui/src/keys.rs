//! egui keys and modifiers as keyboard-map chords (`csm_core::keymap`). The only place that knows
//! both spellings: the matcher ([`consume`]) and the settings' key capture ([`chord_of`]).

use csm_core::keymap::{Chord, Key};
use egui::{InputState, Modifiers};

/// The egui key for a map key. `None` for a key the map has no name for (never for a bindable one).
fn egui_key(key: Key) -> egui::Key {
    use egui::Key as E;
    match key {
        Key::Letter(c) => LETTERS.get(usize::from(c as u8).wrapping_sub(b'A' as usize)).copied().unwrap_or(E::A),
        Key::Digit(d) => DIGITS.get(usize::from(d)).copied().unwrap_or(E::Num0),
        Key::F(n) => FUNCTION.get(usize::from(n).wrapping_sub(1)).copied().unwrap_or(E::F1),
        Key::Left => E::ArrowLeft,
        Key::Right => E::ArrowRight,
        Key::Up => E::ArrowUp,
        Key::Down => E::ArrowDown,
        Key::Home => E::Home,
        Key::End => E::End,
        Key::PageUp => E::PageUp,
        Key::PageDown => E::PageDown,
        Key::Tab => E::Tab,
        Key::Space => E::Space,
        Key::Enter => E::Enter,
        Key::Delete => E::Delete,
        Key::Insert => E::Insert,
        Key::Comma => E::Comma,
        Key::Period => E::Period,
        Key::Slash => E::Slash,
        Key::Minus => E::Minus,
        Key::Equals => E::Equals,
    }
}

const LETTERS: [egui::Key; 26] = [
    egui::Key::A,
    egui::Key::B,
    egui::Key::C,
    egui::Key::D,
    egui::Key::E,
    egui::Key::F,
    egui::Key::G,
    egui::Key::H,
    egui::Key::I,
    egui::Key::J,
    egui::Key::K,
    egui::Key::L,
    egui::Key::M,
    egui::Key::N,
    egui::Key::O,
    egui::Key::P,
    egui::Key::Q,
    egui::Key::R,
    egui::Key::S,
    egui::Key::T,
    egui::Key::U,
    egui::Key::V,
    egui::Key::W,
    egui::Key::X,
    egui::Key::Y,
    egui::Key::Z,
];

const DIGITS: [egui::Key; 10] = [
    egui::Key::Num0,
    egui::Key::Num1,
    egui::Key::Num2,
    egui::Key::Num3,
    egui::Key::Num4,
    egui::Key::Num5,
    egui::Key::Num6,
    egui::Key::Num7,
    egui::Key::Num8,
    egui::Key::Num9,
];

const FUNCTION: [egui::Key; 12] = [
    egui::Key::F1,
    egui::Key::F2,
    egui::Key::F3,
    egui::Key::F4,
    egui::Key::F5,
    egui::Key::F6,
    egui::Key::F7,
    egui::Key::F8,
    egui::Key::F9,
    egui::Key::F10,
    egui::Key::F11,
    egui::Key::F12,
];

/// The map key for an egui key, if a chord can name it.
fn map_key(key: egui::Key) -> Option<Key> {
    use egui::Key as E;
    let found = |list: &[egui::Key]| list.iter().position(|k| *k == key);
    if let Some(i) = found(&LETTERS) {
        return char::from_u32(u32::from(b'A') + u32::try_from(i).ok()?).map(Key::Letter);
    }
    if let Some(i) = found(&DIGITS) {
        return u8::try_from(i).ok().map(Key::Digit);
    }
    if let Some(i) = found(&FUNCTION) {
        return u8::try_from(i + 1).ok().map(Key::F);
    }
    Some(match key {
        E::ArrowLeft => Key::Left,
        E::ArrowRight => Key::Right,
        E::ArrowUp => Key::Up,
        E::ArrowDown => Key::Down,
        E::Home => Key::Home,
        E::End => Key::End,
        E::PageUp => Key::PageUp,
        E::PageDown => Key::PageDown,
        E::Tab => Key::Tab,
        E::Space => Key::Space,
        E::Enter => Key::Enter,
        E::Delete => Key::Delete,
        E::Insert => Key::Insert,
        E::Comma => Key::Comma,
        E::Period => Key::Period,
        E::Slash => Key::Slash,
        E::Minus => Key::Minus,
        E::Equals => Key::Equals,
        _ => return None,
    })
}

/// A shortcut as this OS names its keys, for labels, tooltips, captions and toasts. On macOS
/// `Ctrl` reads `Cmd` (the bindings take Command there: [`chord_of`]) and `Alt` reads `Option`;
/// elsewhere the text is unchanged. Stored chords (`Keymap`, `keymap_set`) keep `Ctrl`.
pub fn os_label(text: &str) -> std::borrow::Cow<'_, str> {
    os_label_on(text, cfg!(target_os = "macos"))
}

/// [`os_label`], macOS names when `mac`. Whole words only (`Ctrl+T`, `Ctrl T`, `Ctrl-click`).
pub fn os_label_on(text: &str, mac: bool) -> std::borrow::Cow<'_, str> {
    if !mac || !(text.contains("Ctrl") || text.contains("Alt")) {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 8);
    let mut rest = text;
    let mut prev: Option<char> = None;
    while let Some(c) = rest.chars().next() {
        let boundary_before = prev.is_none_or(|p| !p.is_alphanumeric());
        let swap = [("Ctrl", "Cmd"), ("Alt", "Option")].into_iter().find(|(word, _)| {
            boundary_before && rest.starts_with(word) && rest.get(word.len()..).and_then(|r| r.chars().next()).is_none_or(|n| !n.is_alphanumeric())
        });
        if let Some((word, mac_word)) = swap {
            out.push_str(mac_word);
            rest = rest.get(word.len()..).unwrap_or_default();
            prev = word.chars().last();
        } else {
            out.push(c);
            rest = rest.get(c.len_utf8()..).unwrap_or_default();
            prev = Some(c);
        }
    }
    std::borrow::Cow::Owned(out)
}

/// The chord a key press with these modifiers makes, when the map can name it. Ctrl is the
/// command key on Windows and Linux, so `command` and `ctrl` count alike.
pub fn chord_of(key: egui::Key, m: Modifiers) -> Option<Chord> {
    Some(Chord { ctrl: m.ctrl || m.command, alt: m.alt, shift: m.shift, key: map_key(key)? })
}

/// Takes the key press of `c` from this frame's input, if there was one (exact modifiers, so Ctrl+T
/// never takes Ctrl+Shift+T). Returns whether it did. Ctrl arrives as `command` or as `ctrl`
/// depending on the input (egui sets both on Windows), so either one is accepted.
pub fn consume(i: &mut InputState, c: &Chord) -> bool {
    // Ctrl+Alt is AltGr on Windows. When the OS made a character of the press (AltGr+2 is @ on a
    // Danish keyboard), the character is what was meant: no shortcut runs, and the text goes on to
    // the terminal or the field.
    if c.ctrl && c.alt && c.key.types_text() && typed_text(i) {
        return false;
    }
    let key = egui_key(c.key);
    let base = Modifiers { alt: c.alt, shift: c.shift, ..Modifiers::NONE };
    // A shiftless punctuation chord also matches the same press with Shift (layouts where the
    // character needs it). When another binding owns that Shift chord, the more specific one wins:
    // this one takes only the press without Shift.
    let lenient = !shadowed_by_shift_chord(c);
    if c.ctrl {
        crate::app::consume_modifiers(i, Modifiers { command: true, ..base }, key, lenient)
            || crate::app::consume_modifiers(i, Modifiers { ctrl: true, ..base }, key, lenient)
    } else {
        crate::app::consume_modifiers(i, base, key, lenient)
    }
}

thread_local! {
    /// The Shift-bearing punctuation chords of the keymap in force (set by [`note_keymap`]).
    static SHIFTED_PUNCTUATION: std::cell::RefCell<Vec<Chord>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Remembers which Shift-bearing punctuation chords the keymap binds, so [`consume`] can let them
/// take their press before the same chord without Shift does.
pub fn note_keymap(map: &csm_core::keymap::Keymap) {
    let shifted: Vec<Chord> = map.entries().iter().flat_map(|e| e.chords().iter().copied()).filter(|c| c.shift && is_punctuation(c.key)).collect();
    SHIFTED_PUNCTUATION.with(|s| *s.borrow_mut() = shifted);
}

fn is_punctuation(key: Key) -> bool {
    matches!(key, Key::Comma | Key::Period | Key::Slash | Key::Equals)
}

fn shadowed_by_shift_chord(c: &Chord) -> bool {
    !c.shift && is_punctuation(c.key) && SHIFTED_PUNCTUATION.with(|s| s.borrow().iter().any(|x| x.key == c.key && x.ctrl == c.ctrl && x.alt == c.alt))
}

/// Whether this frame's input has a typed character (not a control character).
fn typed_text(i: &InputState) -> bool {
    i.events.iter().any(|e| matches!(e, egui::Event::Text(t) if !t.is_empty() && t.chars().all(|c| !c.is_control())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcut_labels_name_cmd_and_option_on_a_mac() {
        assert_eq!(os_label_on("New session  Ctrl+T", true), "New session  Cmd+T");
        assert_eq!(os_label_on("Ctrl Alt C", true), "Cmd Option C");
        assert_eq!(os_label_on("Ctrl-click or Shift-click selects.", true), "Cmd-click or Shift-click selects.");
        assert_eq!(os_label_on("Ctrl+Alt+C copies (Ctrl+Shift+F5)", true), "Cmd+Option+C copies (Cmd+Shift+F5)");
        // Whole words only.
        assert_eq!(os_label_on("Alternatively, CtrlX or Salt", true), "Alternatively, CtrlX or Salt");
        // Windows and Linux: unchanged.
        assert_eq!(os_label_on("Ctrl+Alt+T", false), "Ctrl+Alt+T");
        assert!(matches!(os_label_on("Ctrl+T", false), std::borrow::Cow::Borrowed(_)));
    }

    fn press(key: egui::Key, text: Option<&str>) -> egui::RawInput {
        let m = Modifiers { ctrl: true, alt: true, command: true, ..Modifiers::NONE };
        let mut events = vec![egui::Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers: m }];
        if let Some(t) = text {
            events.push(egui::Event::Text(t.into()));
        }
        egui::RawInput { events, ..Default::default() }
    }

    fn consumed(raw: egui::RawInput, chord: &Chord) -> (bool, bool) {
        let ctx = egui::Context::default();
        let mut got = (false, false);
        let mut out = ctx.run_ui(raw, |ui| {
            let ctx = ui.ctx().clone();
            got.0 = ctx.input_mut(|i| consume(i, chord));
            got.1 = ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Text(_))));
        });
        out.textures_delta.clear();
        got
    }

    #[test]
    fn an_altgr_character_is_not_a_shortcut_and_its_text_goes_on() {
        let chord = Chord { ctrl: true, alt: true, shift: false, key: Key::Digit(2) };
        let (took, text_left) = consumed(press(egui::Key::Num2, Some("@")), &chord);
        assert!(!took, "AltGr+2 that typed @ is not a shortcut");
        assert!(text_left, "the @ is still there for the terminal or the field");
        let (took, _) = consumed(press(egui::Key::Num2, None), &chord);
        assert!(took, "the same chord with no character is a shortcut");
        let dup = Chord { ctrl: true, alt: true, shift: false, key: Key::Letter('T') };
        assert!(consumed(press(egui::Key::T, None), &dup).0, "Ctrl+Alt+T types nothing: the shortcut runs");
        assert!(!consumed(press(egui::Key::T, Some("t")), &dup).0, "but not if a layout makes a character of it");
        let arrow = Chord { ctrl: true, alt: true, shift: false, key: Key::Left };
        assert!(consumed(press(egui::Key::ArrowLeft, Some("x")), &arrow).0, "arrows are never AltGr characters");
    }

    #[test]
    fn every_bindable_map_key_has_an_egui_key_and_back() {
        let mut keys: Vec<Key> = (b'A'..=b'Z').map(|c| Key::Letter(char::from(c))).collect();
        keys.extend((0..=9).map(Key::Digit));
        keys.extend((1..=12).map(Key::F));
        keys.extend([
            Key::Left,
            Key::Right,
            Key::Up,
            Key::Down,
            Key::Home,
            Key::End,
            Key::PageUp,
            Key::PageDown,
            Key::Tab,
            Key::Space,
            Key::Enter,
            Key::Delete,
            Key::Insert,
            Key::Comma,
            Key::Period,
            Key::Slash,
            Key::Minus,
            Key::Equals,
        ]);
        for k in keys {
            assert_eq!(map_key(egui_key(k)), Some(k), "{k:?}");
        }
    }

    #[test]
    fn capture_reads_the_modifiers_the_way_the_matcher_takes_them() {
        let ctrl = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
        let c = chord_of(egui::Key::T, ctrl).unwrap_or_else(|| panic!("Ctrl+T"));
        assert_eq!(c.to_string(), "Ctrl+T");
        let shifted = Modifiers { shift: true, ..ctrl };
        assert_eq!(chord_of(egui::Key::PageUp, shifted).map(|c| c.to_string()).as_deref(), Some(concat!("Ctrl+Shift+", "PgUp")));
        assert_eq!(chord_of(egui::Key::Escape, ctrl), None, "Escape is never bound");
    }
}
