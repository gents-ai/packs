//! Text and key chords → keystrokes against the operator's own keymap.
//!
//! Pure (no Wayland): [`KeymapIndex::parse`] reads the XKB text the seat sent
//! in `wl_keyboard.keymap` with `kbvm` (pure-Rust XKB, MIT OR Apache-2.0) and
//! builds a reverse index *keysym / character → (keycode, modifiers, group)*
//! from the keymap's own lookup table, so a character is typed with exactly
//! the key and modifiers a client would decode back to that character. The
//! same keymap is uploaded to the virtual keyboard, which is how the
//! operator's layout is preserved.
//!
//! Search order (first hit wins): layout group 0, 1, … (the first layout is
//! preferred because the daemon cannot see the seat's active group without
//! keyboard focus); then the fewest level modifiers (none, Shift, AltGr /
//! LevelThree, Shift+AltGr, LevelFive …); then the lowest keycode. Control,
//! Alt and Super are never used to reach a character, and keys above xkb
//! keycode 255 (e.g. a dedicated `EuroSign` key) are skipped: X11 clients
//! under Xwayland cannot receive them.
//!
//! Characters that need a dead key, a compose sequence or a layout the keymap
//! does not contain are **unreachable** and reported as one typed error
//! listing them. TODO(v2): type unreachable characters by temporarily mapping
//! them to a spare keycode (wtype-style keymap swap), which needs a second
//! keymap upload and restoring the operator's keymap afterwards.

use std::collections::HashMap;

use kbvm::lookup::LookupTable;
use kbvm::xkb::Context;
use kbvm::xkb::diagnostic::Diagnostic;
use kbvm::{GroupIndex, Keysym, ModifierMask};
use thiserror::Error;

/// xkb real modifier bits (`wl_keyboard.modifiers` / `zwp_virtual_keyboard_v1.modifiers`).
pub mod mask {
    /// Shift.
    pub const SHIFT: u32 = 0x01;
    /// Lock (Caps Lock).
    pub const LOCK: u32 = 0x02;
    /// Control.
    pub const CONTROL: u32 = 0x04;
    /// Mod1 (Alt by default).
    pub const MOD1: u32 = 0x08;
    /// Mod2 (Num Lock by default).
    pub const MOD2: u32 = 0x10;
    /// Mod3 (LevelFive on some layouts).
    pub const MOD3: u32 = 0x20;
    /// Mod4 (Super by default).
    pub const MOD4: u32 = 0x40;
    /// Mod5 (LevelThree / AltGr by default).
    pub const MOD5: u32 = 0x80;
}

/// Largest usable xkb keycode (X11 keycodes are 8 bits).
const MAX_XKB_KEYCODE: u32 = 255;

/// Largest accepted keymap (the text form is ~70 KiB for one layout).
pub const MAX_KEYMAP_BYTES: usize = 4 << 20;

/// One key press: an evdev keycode plus the modifiers and layout group that
/// must be active while it is down.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeyStroke {
    /// evdev keycode (xkb keycode − 8), as sent in `key` requests.
    pub keycode: u32,
    /// Depressed real-modifier mask (see [`mask`]).
    pub mods: u32,
    /// Locked layout group (0-based).
    pub group: u32,
}

/// Modifiers of a key chord.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ChordMods {
    /// Control.
    pub ctrl: bool,
    /// Alt.
    pub alt: bool,
    /// Shift.
    pub shift: bool,
    /// Super / logo.
    pub super_: bool,
}

/// Why a keymap or a mapping failed.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum KeymapError {
    /// The keymap text is not valid XKB.
    #[error("cannot parse the seat keymap: {0}")]
    Parse(String),
    /// The keymap is empty or too large.
    #[error("unusable keymap ({0} bytes)")]
    Size(usize),
    /// Characters the current layout cannot produce with a single key.
    #[error(
        "{} not reachable with the current keyboard layout ({layouts}): {}; dead keys, compose sequences and other layouts are not supported yet",
        if chars.len() == 1 { "character is" } else { "characters are" },
        chars.iter().map(|c| format!("{c:?}")).collect::<Vec<_>>().join(", ")
    )]
    Unreachable {
        /// The unreachable characters, deduplicated, in text order.
        chars: Vec<char>,
        /// Layout names of the keymap, for the message.
        layouts: String,
    },
    /// The chord key is not a known xkb keysym name.
    #[error("unknown key name {0:?}")]
    UnknownKey(String),
    /// The chord key exists but no key of the current layout produces it.
    #[error("key {key:?} is not on the current keyboard layout ({layouts})")]
    KeyNotOnLayout {
        /// Key name.
        key: String,
        /// Layout names of the keymap.
        layouts: String,
    },
}

/// Reverse index over one keymap.
#[derive(Debug, Clone)]
pub struct KeymapIndex {
    layouts: Vec<String>,
    by_sym: HashMap<u32, KeyStroke>,
    by_char: HashMap<char, KeyStroke>,
    alt: u32,
    super_: u32,
    groups: u32,
}

impl KeymapIndex {
    /// Parses XKB keymap text (as received from `wl_keyboard.keymap`;
    /// trailing NUL bytes are ignored). Include statements are not resolved
    /// from disk: a seat keymap is always self-contained.
    pub fn parse(text: &[u8]) -> Result<Self, KeymapError> {
        let end = text.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
        let text = &text[..end];
        if text.is_empty() || text.len() > MAX_KEYMAP_BYTES {
            return Err(KeymapError::Size(text.len()));
        }
        let mut builder = Context::builder();
        builder.enable_default_includes(false);
        builder.enable_environment(false);
        let ctx = builder.build();
        let mut diagnostics: Vec<Diagnostic> = Vec::new();
        let keymap = ctx
            .keymap_from_bytes(&mut diagnostics, None, text)
            .map_err(|e| KeymapError::Parse(e.to_string()))?;

        let virtual_mask = |name: &str, fallback: u32| {
            keymap
                .virtual_modifiers()
                .find(|m| m.name().eq_ignore_ascii_case(name))
                .map(|m| m.mask().0 & 0xff)
                .filter(|m| *m != 0)
                .unwrap_or(fallback)
        };
        let alt = virtual_mask("Alt", mask::MOD1);
        let super_ = virtual_mask("Super", mask::MOD4);
        let level3 = virtual_mask("LevelThree", mask::MOD5);
        let level5 = virtual_mask("LevelFive", 0);

        // Level modifiers only; never anything that also means Control, Alt or Super.
        let forbidden = mask::CONTROL | alt | super_ | mask::LOCK | mask::MOD2;
        let mut levels: Vec<u32> = Vec::new();
        for bits in 0u32..8 {
            let mut m = 0;
            if bits & 1 != 0 {
                m |= mask::SHIFT;
            }
            if bits & 2 != 0 {
                m |= level3;
            }
            if bits & 4 != 0 {
                if level5 == 0 {
                    continue;
                }
                m |= level5;
            }
            if m & forbidden == 0 && !levels.contains(&m) {
                levels.push(m);
            }
        }
        levels.sort_by_key(|m| (m.count_ones(), *m));

        let mut keys: Vec<(kbvm::Keycode, usize)> = keymap
            .keys()
            .map(|k| (k.keycode(), k.groups().count()))
            .filter(|(kc, _)| kc.to_x11() <= MAX_XKB_KEYCODE)
            .collect();
        keys.sort_by_key(|(kc, _)| kc.to_evdev());
        let groups = keys.iter().map(|(_, n)| *n).max().unwrap_or(0);
        let table: LookupTable = keymap.to_builder().build_lookup_table();

        let mut by_sym = HashMap::new();
        let mut by_char = HashMap::new();
        for group in 0..groups {
            let group = u32::try_from(group).unwrap_or(u32::MAX);
            for &mods in &levels {
                for (keycode, n) in &keys {
                    if *n == 0 {
                        continue;
                    }
                    let lookup = table
                        .lookup(GroupIndex(group), ModifierMask(mods), *keycode)
                        .with_ctrl_fallback(false)
                        .with_ctrl_transform(false)
                        .with_caps_transform(false);
                    let syms: Vec<Keysym> = lookup.into_iter().map(|p| p.keysym()).collect();
                    // A level that emits several keysyms is not one character.
                    let [sym] = syms[..] else {
                        continue;
                    };
                    if sym.0 == 0 {
                        continue;
                    }
                    let stroke = KeyStroke {
                        keycode: keycode.to_evdev(),
                        mods,
                        group,
                    };
                    by_sym.entry(sym.0).or_insert(stroke);
                    if let Some(c) = sym.char() {
                        by_char.entry(c).or_insert(stroke);
                    }
                }
            }
        }
        Ok(Self {
            layouts: layout_names(text),
            by_sym,
            by_char,
            alt,
            super_,
            groups: u32::try_from(groups).unwrap_or(u32::MAX),
        })
    }

    /// Layout (group) names, e.g. `["English (US)", "German"]`.
    pub fn layouts(&self) -> &[String] {
        &self.layouts
    }

    /// Number of layout groups.
    pub fn groups(&self) -> u32 {
        self.groups
    }

    fn layouts_label(&self) -> String {
        if self.layouts.is_empty() {
            "unnamed layout".to_owned()
        } else {
            self.layouts.join(", ")
        }
    }

    /// The stroke that types `c`, if one key produces it.
    pub fn char_stroke(&self, c: char) -> Option<KeyStroke> {
        let sym = match c {
            '\n' | '\r' => kbvm::syms::Return,
            '\t' => kbvm::syms::Tab,
            c if c.is_control() => return None,
            c => Keysym::from_char(c),
        };
        self.by_sym
            .get(&sym.0)
            .or_else(|| self.by_char.get(&c).filter(|_| !c.is_control()))
            .copied()
    }

    /// Strokes typing `text` (`\r\n` and `\n` are one Return). On failure
    /// the error lists every unreachable character once.
    pub fn text(&self, text: &str) -> Result<Vec<KeyStroke>, KeymapError> {
        let mut out = Vec::with_capacity(text.len());
        let mut missing: Vec<char> = Vec::new();
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\r' && chars.peek() == Some(&'\n') {
                continue;
            }
            match self.char_stroke(c) {
                Some(s) => out.push(s),
                None if !missing.contains(&c) => missing.push(c),
                None => {}
            }
        }
        if missing.is_empty() {
            Ok(out)
        } else {
            Err(KeymapError::Unreachable {
                chars: missing,
                layouts: self.layouts_label(),
            })
        }
    }

    /// The stroke for a chord: `key` is an xkb keysym name (`Return`, `l`,
    /// `F5`, `minus`, …). The key's own level modifiers (e.g. Shift for
    /// `plus` on a US layout) are added to the chord's.
    pub fn chord(&self, mods: ChordMods, key: &str) -> Result<KeyStroke, KeymapError> {
        let sym = Keysym::from_str(key).ok_or_else(|| KeymapError::UnknownKey(key.to_owned()))?;
        let found = self
            .by_sym
            .get(&sym.0)
            .or_else(|| self.by_sym.get(&sym.to_lowercase().0))
            .copied()
            .ok_or_else(|| KeymapError::KeyNotOnLayout {
                key: key.to_owned(),
                layouts: self.layouts_label(),
            })?;
        let mut m = found.mods;
        if mods.ctrl {
            m |= mask::CONTROL;
        }
        if mods.alt {
            m |= self.alt;
        }
        if mods.shift {
            m |= mask::SHIFT;
        }
        if mods.super_ {
            m |= self.super_;
        }
        Ok(KeyStroke { mods: m, ..found })
    }
}

/// `name[Group1]="English (US)"` / `name[1]="English (US)"` entries of the
/// `xkb_symbols` section, in group order.
pub fn layout_names(text: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(text);
    let Some(start) = text.find("xkb_symbols") else {
        return Vec::new();
    };
    let mut names: Vec<(u32, String)> = Vec::new();
    let mut rest = &text[start..];
    while let Some(i) = rest.find("name[") {
        let preceded_by_ident = rest[..i]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        rest = &rest[i + 5..];
        if preceded_by_ident {
            continue;
        }
        let Some(close) = rest.find(']') else { break };
        let idx = rest[..close].trim();
        let idx = idx
            .get(..5)
            .filter(|p| p.eq_ignore_ascii_case("group"))
            .map_or(idx, |_| &idx[5..]);
        let after = rest[close + 1..].trim_start();
        let Some(after) = after.strip_prefix('=') else {
            continue;
        };
        let after = after.trim_start();
        let Some(body) = after.strip_prefix('"') else {
            continue;
        };
        let Some(end) = body.find('"') else { break };
        if let Ok(n) = idx.parse::<u32>()
            && !names.iter().any(|(g, _)| *g == n)
        {
            names.push((n, body[..end].to_owned()));
        }
        rest = &body[end + 1..];
    }
    names.sort_by_key(|(g, _)| *g);
    names.into_iter().map(|(_, n)| n).collect()
}

#[cfg(test)]
mod tests {
    //! Fixtures in `tests/fixtures/` were dumped with libxkbcommon 1.13.2:
    //! `xkbcli compile-keymap --layout us|de|us,de`. Expected keycodes were
    //! cross-checked with `xkbcli how-to-type --layout … <char>`.
    use super::*;

    fn fixture(name: &str) -> KeymapIndex {
        let path = format!(
            "{}/tests/fixtures/keymap-{name}.xkb",
            env!("CARGO_MANIFEST_DIR")
        );
        KeymapIndex::parse(&std::fs::read(path).unwrap()).unwrap()
    }

    fn s(keycode: u32, mods: u32, group: u32) -> KeyStroke {
        KeyStroke {
            keycode,
            mods,
            group,
        }
    }

    // evdev codes (xkb − 8).
    const KEY_1: u32 = 2;
    const KEY_2: u32 = 3;
    const KEY_Q: u32 = 16;
    const KEY_E: u32 = 18;
    const KEY_Y: u32 = 21;
    const KEY_ENTER: u32 = 28;
    const KEY_A: u32 = 30;
    const KEY_L: u32 = 38;
    const KEY_Z: u32 = 44;
    const KEY_H: u32 = 35;
    const KEY_COMMA: u32 = 51;
    const KEY_SPACE: u32 = 57;
    const KEY_TAB: u32 = 15;
    const KEY_EQUAL: u32 = 13;
    const KEY_F5: u32 = 63;
    const SHIFT: u32 = mask::SHIFT;

    #[test]
    fn us_layout_types_ascii() {
        let k = fixture("us");
        assert_eq!(k.layouts(), ["English (US)"]);
        assert_eq!(k.groups(), 1);
        let strokes = k.text("Hello, World!").unwrap();
        assert_eq!(strokes.len(), 13);
        assert_eq!(strokes[0], s(KEY_H, SHIFT, 0));
        assert_eq!(strokes[1], s(KEY_E, 0, 0));
        assert_eq!(strokes[5], s(KEY_COMMA, 0, 0));
        assert_eq!(strokes[6], s(KEY_SPACE, 0, 0));
        assert_eq!(strokes[12], s(KEY_1, SHIFT, 0));
        assert_eq!(k.char_stroke('@'), Some(s(KEY_2, SHIFT, 0)));
        assert_eq!(k.char_stroke('\n'), Some(s(KEY_ENTER, 0, 0)));
        assert_eq!(k.char_stroke('\t'), Some(s(KEY_TAB, 0, 0)));
        assert_eq!(k.text("a\r\nb").unwrap().len(), 3);
        // Every printable ASCII character is on a US keyboard.
        let ascii: String = (' '..='~').collect();
        assert_eq!(k.text(&ascii).unwrap().len(), ascii.len());
    }

    #[test]
    fn de_layout_uses_its_own_keys_and_altgr() {
        let k = fixture("de");
        assert_eq!(k.layouts(), ["German"]);
        // QWERTZ: y and z swap.
        assert_eq!(k.char_stroke('z'), Some(s(KEY_Y, 0, 0)));
        assert_eq!(k.char_stroke('y'), Some(s(KEY_Z, 0, 0)));
        // @ is AltGr+q (LevelThree = Mod5).
        assert_eq!(k.char_stroke('@'), Some(s(KEY_Q, mask::MOD5, 0)));
        // " is Shift+2, € is AltGr+e, ä and ß are direct.
        assert_eq!(k.char_stroke('"'), Some(s(KEY_2, SHIFT, 0)));
        assert_eq!(k.char_stroke('€'), Some(s(KEY_E, mask::MOD5, 0)));
        assert!(k.char_stroke('ä').is_some_and(|x| x.mods == 0));
        assert!(k.char_stroke('ß').is_some_and(|x| x.mods == 0));
        assert_eq!(k.text("Hello, World!").unwrap().len(), 13);
    }

    #[test]
    fn unreachable_characters_are_listed_once() {
        let k = fixture("us");
        let e = k.text("café ✓ é ok").unwrap_err();
        assert_eq!(
            e,
            KeymapError::Unreachable {
                chars: vec!['é', '✓'],
                layouts: "English (US)".into()
            }
        );
        let msg = e.to_string();
        assert!(
            msg.contains("'é', '✓'") && msg.contains("English (US)"),
            "{msg}"
        );
        // Control characters other than newline and tab are refused too.
        assert!(matches!(
            k.text("a\u{7}"),
            Err(KeymapError::Unreachable { chars, .. }) if chars == ['\u{7}']
        ));
        // `é` needs a dead key on German, which is not supported.
        assert!(fixture("de").text("é").is_err());
    }

    #[test]
    fn chords_add_level_modifiers_and_resolve_names() {
        let k = fixture("us");
        let ctrl = ChordMods {
            ctrl: true,
            ..ChordMods::default()
        };
        assert_eq!(k.chord(ctrl, "l").unwrap(), s(KEY_L, mask::CONTROL, 0));
        assert_eq!(
            k.chord(
                ChordMods {
                    ctrl: true,
                    shift: true,
                    ..ChordMods::default()
                },
                "a"
            )
            .unwrap(),
            s(KEY_A, mask::CONTROL | SHIFT, 0)
        );
        assert_eq!(
            k.chord(ctrl, "plus").unwrap(),
            s(KEY_EQUAL, mask::CONTROL | SHIFT, 0)
        );
        assert_eq!(
            k.chord(
                ChordMods {
                    alt: true,
                    super_: true,
                    ..ChordMods::default()
                },
                "F5"
            )
            .unwrap(),
            s(KEY_F5, mask::MOD1 | mask::MOD4, 0)
        );
        assert_eq!(
            k.chord(ChordMods::default(), "Return").unwrap(),
            s(KEY_ENTER, 0, 0)
        );
        assert_eq!(
            k.chord(ChordMods::default(), "NoSuchKey"),
            Err(KeymapError::UnknownKey("NoSuchKey".into()))
        );
        assert!(matches!(
            k.chord(ChordMods::default(), "adiaeresis"),
            Err(KeymapError::KeyNotOnLayout { .. })
        ));
        // German ctrl+z is the key labelled Z (evdev KEY_Y).
        assert_eq!(
            fixture("de").chord(ctrl, "z").unwrap(),
            s(KEY_Y, mask::CONTROL, 0)
        );
    }

    #[test]
    fn multi_layout_prefers_the_first_group() {
        let k = fixture("us-de");
        assert_eq!(k.layouts(), ["English (US)", "German"]);
        assert_eq!(k.groups(), 2);
        // US positions win for shared characters.
        assert_eq!(k.char_stroke('z'), Some(s(KEY_Z, 0, 0)));
        assert_eq!(k.char_stroke('@'), Some(s(KEY_2, SHIFT, 0)));
        // German-only characters come from group 1 (locked group switch).
        let a = k.char_stroke('ä').unwrap();
        assert_eq!(a.group, 1);
        assert_eq!(a.mods, 0);
        assert_eq!(k.char_stroke('€').map(|x| x.group), Some(1));
    }

    #[test]
    fn minimal_hand_written_keymap() {
        let text = br#"xkb_keymap {
            xkb_keycodes { <a> = 38; <lfsh> = 50; <ae01> = 10; };
            xkb_types {
                virtual_modifiers NumLock;
                type "ONE_LEVEL" { modifiers = none; map[none] = Level1; };
                type "TWO_LEVEL" { modifiers = Shift; map[Shift] = Level2; };
                type "ALPHABETIC" { modifiers = Shift+Lock; map[Shift] = Level2; map[Lock] = Level2; };
            };
            xkb_compat { };
            xkb_symbols {
                name[group1] = "Tiny";
                key <a> { type = "ALPHABETIC", [ a, A ] };
                key <ae01> { type = "TWO_LEVEL", [ 1, exclam ] };
                key <lfsh> { [ Shift_L ] };
            };
        };"#;
        let k = KeymapIndex::parse(text).unwrap();
        assert_eq!(k.layouts(), ["Tiny"]);
        assert_eq!(k.text("aA1!").unwrap().len(), 4);
        assert_eq!(k.char_stroke('A'), Some(s(KEY_A, SHIFT, 0)));
        assert!(k.text("b").is_err());
    }

    #[test]
    fn bad_keymaps_are_typed_errors() {
        assert_eq!(KeymapIndex::parse(b"").unwrap_err(), KeymapError::Size(0));
        assert_eq!(
            KeymapIndex::parse(b"\0\0").unwrap_err(),
            KeymapError::Size(0)
        );
        assert!(matches!(
            KeymapIndex::parse(b"xkb_keymap { garbage"),
            Err(KeymapError::Parse(_))
        ));
        // Includes are never resolved from disk.
        assert!(
            KeymapIndex::parse(br#"xkb_keymap { xkb_symbols { include "us" }; };"#)
                .map(|k| k.text("a").is_err())
                .unwrap_or(true)
        );
    }

    #[test]
    fn layout_names_accept_both_spellings() {
        assert_eq!(
            layout_names(b"xkb_types { level_name[1]=\"x\"; }; xkb_symbols \"x\" { name[Group2]=\"B\"; name[ group1 ] = \"A\"; };"),
            ["A", "B"]
        );
        assert!(layout_names(b"no symbols").is_empty());
    }
}
