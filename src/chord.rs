use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{fmt, str::FromStr};

/// A normalized XKB keysym with the four modifiers used by shortcut bindings.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[allow(clippy::struct_excessive_bools)]
pub struct KeyChord {
    pub keysym: u32,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub super_key: bool,
}

impl KeyChord {
    /// Ignores modifier-only events and canonicalizes case and keypad aliases.
    /// Shift remains explicit: Caps Lock never creates a Shift shortcut.
    pub fn from_keysym(
        keysym: u32,
        ctrl: bool,
        alt: bool,
        shift: bool,
        super_key: bool,
    ) -> Option<Self> {
        Some(Self {
            keysym: normalize_keysym(keysym)?,
            ctrl,
            alt,
            shift,
            super_key,
        })
    }

    pub fn matches(
        &self,
        keysym: u32,
        ctrl: bool,
        alt: bool,
        shift: bool,
        super_key: bool,
    ) -> bool {
        Self::from_keysym(keysym, ctrl, alt, shift, super_key)
            .is_some_and(|event| self.normalized().as_ref() == Some(&event))
    }

    pub fn normalized(&self) -> Option<Self> {
        Self::from_keysym(self.keysym, self.ctrl, self.alt, self.shift, self.super_key)
    }
}

impl FromStr for KeyChord {
    type Err = String;

    fn from_str(source: &str) -> Result<Self, Self::Err> {
        let mut key = source.trim();
        let (mut ctrl, mut alt, mut shift, mut super_key) = (false, false, false, false);
        while let Some((modifier, remainder)) = key.split_once('+') {
            let flag = match modifier.trim().to_ascii_lowercase().as_str() {
                "ctrl" | "control" => &mut ctrl,
                "alt" | "option" => &mut alt,
                "shift" => &mut shift,
                "super" | "meta" | "win" | "cmd" | "command" => &mut super_key,
                _ => break,
            };
            if *flag {
                return Err(format!("duplicate modifier in shortcut {source:?}"));
            }
            *flag = true;
            key = remainder.trim();
        }
        let keysym = parse_keysym(key).ok_or_else(|| format!("unknown shortcut key {key:?}"))?;
        Self::from_keysym(keysym, ctrl, alt, shift, super_key)
            .ok_or_else(|| format!("shortcut {source:?} needs a non-modifier key"))
    }
}

impl fmt::Display for KeyChord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (enabled, name) in [
            (self.ctrl, "Ctrl"),
            (self.alt, "Alt"),
            (self.shift, "Shift"),
            (self.super_key, "Super"),
        ] {
            if enabled {
                write!(f, "{name}+")?;
            }
        }
        let keysym = normalize_keysym(self.keysym).unwrap_or(self.keysym);
        if let Some((name, _)) = NAMED_KEYS.iter().find(|(_, value)| *value == keysym) {
            return f.write_str(name);
        }
        if (0xffbe..=0xffe0).contains(&keysym) {
            return write!(f, "F{}", keysym - 0xffbd);
        }
        if let Some(character) = keysym_character(keysym) {
            if character.is_whitespace() {
                return write!(f, "U+{:04X}", u32::from(character));
            }
            let mut uppercase = character.to_uppercase();
            let first = uppercase.next().unwrap_or(character);
            let display = if uppercase.next().is_none()
                && normalize_keysym(character_keysym(first)) == Some(keysym)
            {
                first
            } else {
                character
            };
            return write!(f, "{display}");
        }
        write!(f, "0x{keysym:x}")
    }
}

// Names are independent of the keyboard layout; printable characters are also accepted.
const NAMED_KEYS: &[(&str, u32)] = &[
    ("Backspace", 0xff08),
    ("Tab", 0xff09),
    ("Clear", 0xff0b),
    ("Enter", 0xff0d),
    ("Pause", 0xff13),
    ("ScrollLock", 0xff14),
    ("SysReq", 0xff15),
    ("Henkan", 0xff23),
    ("Muhenkan", 0xff22),
    ("Esc", 0xff1b),
    ("Home", 0xff50),
    ("Left", 0xff51),
    ("Up", 0xff52),
    ("Right", 0xff53),
    ("Down", 0xff54),
    ("PageUp", 0xff55),
    ("PageDown", 0xff56),
    ("End", 0xff57),
    ("Begin", 0xff58),
    ("PrintScreen", 0xff61),
    ("Insert", 0xff63),
    ("Menu", 0xff67),
    ("Help", 0xff6a),
    ("Delete", 0xffff),
    ("Space", 0x20),
    ("Plus", 0x2b),
    ("Minus", 0x2d),
    ("Comma", 0x2c),
    ("Period", 0x2e),
    ("Slash", 0x2f),
    ("Backslash", 0x5c),
    ("Semicolon", 0x3b),
    ("Apostrophe", 0x27),
    ("BracketLeft", 0x5b),
    ("BracketRight", 0x5d),
    ("Equal", 0x3d),
    ("Backtick", 0x60),
    ("MonBrightnessUp", 0x1008_ff02),
    ("MonBrightnessDown", 0x1008_ff03),
    ("AudioLowerVolume", 0x1008_ff11),
    ("AudioMute", 0x1008_ff12),
    ("AudioRaiseVolume", 0x1008_ff13),
    ("AudioPlay", 0x1008_ff14),
    ("AudioStop", 0x1008_ff15),
    ("AudioPrev", 0x1008_ff16),
    ("AudioNext", 0x1008_ff17),
    ("HomePage", 0x1008_ff18),
    ("Mail", 0x1008_ff19),
    ("Search", 0x1008_ff1b),
    ("Calculator", 0x1008_ff1d),
    ("Sleep", 0x1008_ff2f),
    ("AudioPause", 0x1008_ff31),
];

fn character_keysym(character: char) -> u32 {
    let codepoint = u32::from(character);
    if codepoint <= 0xff {
        codepoint
    } else {
        0x0100_0000 | codepoint
    }
}

fn keysym_character(keysym: u32) -> Option<char> {
    xkeysym::Keysym::new(keysym)
        .key_char()
        .filter(|key| !key.is_control())
}

fn normalize_keysym(keysym: u32) -> Option<u32> {
    if keysym == 0
        || keysym > 0x1fff_ffff
        || matches!(keysym,
            0xffe1..=0xffee | 0xff7e..=0xff7f | 0xfe01..=0xfe13
        )
    {
        return None;
    }
    let keysym = match keysym {
        0xff80 => 0x20,            // KP_Space
        0xff89 | 0xfe20 => 0xff09, // KP_Tab / ISO_Left_Tab
        0xff8d => 0xff0d,          // KP_Enter
        0xff9e => 0x30,
        0xff9c => 0x31,
        0xff99 => 0x32,
        0xff9b => 0x33,
        0xff96 => 0x34,
        0xff9d => 0x35,
        0xff98 => 0x36,
        0xff95 => 0x37,
        0xff97 => 0x38,
        0xff9a => 0x39,
        0xffb0..=0xffb9 => 0x30 + keysym - 0xffb0,
        0xffaa => 0x2a,
        0xffab => 0x2b,
        0xffac => 0x2c,
        0xffad => 0x2d,
        0xffae | 0xff9f => 0x2e,
        0xffaf => 0x2f,
        0xffbd => 0x3d,
        _ => keysym,
    };
    if (0x0100_0000..=0x01ff_ffff).contains(&keysym) && keysym_character(keysym).is_none() {
        return None;
    }
    if let Some(character) = keysym_character(keysym) {
        if character.is_control() {
            return None;
        }
        let mut lowercase = character.to_lowercase();
        let first = lowercase.next().unwrap_or(character);
        return Some(character_keysym(if lowercase.next().is_none() {
            first
        } else {
            character
        }));
    }
    Some(keysym)
}

fn parse_keysym(source: &str) -> Option<u32> {
    let mut characters = source.chars();
    if let Some(character) = characters.next()
        && characters.next().is_none()
        && !character.is_control()
    {
        return Some(character_keysym(character));
    }
    if let Some(hex) = source
        .strip_prefix("0x")
        .or_else(|| source.strip_prefix("0X"))
    {
        return u32::from_str_radix(hex, 16).ok();
    }
    if let Some(hex) = source
        .strip_prefix("U+")
        .or_else(|| source.strip_prefix("u+"))
    {
        return char::from_u32(u32::from_str_radix(hex, 16).ok()?).map(character_keysym);
    }
    let compact = source
        .chars()
        .filter(|character| !matches!(character, '_' | '-' | ' '))
        .collect::<String>()
        .to_ascii_lowercase();
    let name = compact.strip_prefix("xf86").unwrap_or(&compact);
    if let Some((_, keysym)) = NAMED_KEYS
        .iter()
        .find(|(candidate, _)| candidate.eq_ignore_ascii_case(name))
    {
        return Some(*keysym);
    }
    if let Some(number) = name
        .strip_prefix('f')
        .and_then(|number| number.parse::<u32>().ok())
    {
        return (1..=35).contains(&number).then(|| 0xffbd + number);
    }
    if let Some(number) = name
        .strip_prefix("kp")
        .or_else(|| name.strip_prefix("numpad"))
        .and_then(|number| number.parse::<u32>().ok())
    {
        return (number <= 9).then(|| 0xffb0 + number);
    }
    Some(match name {
        "return" | "kpenter" | "numpadenter" => 0xff0d,
        "escape" => 0xff1b,
        "backspace" => 0xff08,
        "del" => 0xffff,
        "pgup" | "prior" => 0xff55,
        "pgdown" | "pgdn" | "next" => 0xff56,
        "print" | "prtsc" => 0xff61,
        "grave" | "quoteleft" => 0x60,
        "quote" | "quoteright" => 0x27,
        "equal" | "equals" | "kpequal" => 0x3d,
        "kpspace" => 0x20,
        "kptab" | "isolefttab" => 0xff09,
        "kpinsert" => 0xff9e,
        "kpend" => 0xff9c,
        "kpdown" => 0xff99,
        "kpnext" | "kppagedown" => 0xff9b,
        "kpleft" => 0xff96,
        "kpbegin" => 0xff9d,
        "kpright" => 0xff98,
        "kphome" => 0xff95,
        "kpup" => 0xff97,
        "kpprior" | "kppageup" => 0xff9a,
        "kpmultiply" => 0x2a,
        "kpadd" => 0x2b,
        "kpseparator" => 0x2c,
        "kpsubtract" => 0x2d,
        "kpdecimal" | "kpdelete" => 0x2e,
        "kpdivide" => 0x2f,
        _ => return None,
    })
}

impl Serialize for KeyChord {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for KeyChord {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_layout_characters_match_unicode_config_and_caps_lock() {
        for (lower, upper, character) in [(0x06c6, 0x06e6, 'ф'), (0x07e1, 0x07c1, 'α')] {
            let configured: KeyChord = character.to_string().parse().unwrap();
            let recorded = KeyChord::from_keysym(lower, false, false, false, false).unwrap();
            assert_eq!(configured, recorded);
            assert!(configured.matches(upper, false, false, false, false));
            assert_eq!(recorded.to_string(), configured.to_string());
        }
    }

    #[test]
    fn chords_parse_named_keys_unicode_punctuation_and_all_modifiers() {
        for (source, canonical, keysym) in [
            ("control+SHIFT+f12", "Ctrl+Shift+F12", 0xffc9),
            ("Alt+Super+Plus", "Alt+Super+Plus", 0x2b),
            ("Ctrl++", "Ctrl+Plus", 0x2b),
            ("Meta+Page_Up", "Super+PageUp", 0xff55),
            ("Shift+Tab", "Shift+Tab", 0xff09),
            ("Ctrl+U+1F600", "Ctrl+😀", 0x0101_f600),
            ("Super+Ж", "Super+Ж", 0x0100_0436),
            ("Ctrl+0x1008ff12", "Ctrl+AudioMute", 0x1008_ff12),
            ("Ctrl+0x1008ffab", "Ctrl+0x1008ffab", 0x1008_ffab),
        ] {
            let chord: KeyChord = source.parse().unwrap();
            assert_eq!(chord.to_string(), canonical);
            assert_eq!(chord.keysym, keysym);
            assert_eq!(canonical.parse::<KeyChord>().unwrap(), chord);
        }
    }

    #[test]
    fn letter_case_does_not_synthesize_or_hide_shift() {
        let plain: KeyChord = "P".parse().unwrap();
        assert!(plain.matches(u32::from('P'), false, false, false, false));
        assert!(plain.matches(u32::from('p'), false, false, false, false));
        assert!(!plain.matches(u32::from('P'), false, false, true, false));
        let shifted: KeyChord = "Shift+P".parse().unwrap();
        assert!(shifted.matches(u32::from('P'), false, false, true, false));
        assert!(!shifted.matches(u32::from('p'), false, false, false, false));
        assert!(!plain.matches(u32::from('p'), false, false, false, true));
    }

    #[test]
    fn keypad_and_numlock_off_aliases_match_without_consuming_ordinary_navigation() {
        let keypad_navigation = [
            0xff9e, 0xff9c, 0xff99, 0xff9b, 0xff96, 0xff9d, 0xff98, 0xff95, 0xff97, 0xff9a,
        ];
        for digit in 0..10_u32 {
            let chord: KeyChord = digit.to_string().parse().unwrap();
            assert!(chord.matches(0xffb0 + digit, false, false, false, false));
            assert!(chord.matches(
                keypad_navigation[digit as usize],
                false,
                false,
                false,
                false
            ));
        }
        assert!(
            !"4".parse::<KeyChord>()
                .unwrap()
                .matches(0xff51, false, false, false, false)
        );
        assert_eq!("KP_Enter".parse::<KeyChord>().unwrap().to_string(), "Enter");
        assert_eq!("KP_Left".parse::<KeyChord>().unwrap().to_string(), "4");
        assert_eq!("Insert".parse::<KeyChord>().unwrap().keysym, 0xff63);
    }

    #[test]
    fn invalid_names_and_pure_modifiers_cannot_be_bound() {
        for source in [
            "",
            "Ctrl",
            "Ctrl+Shift",
            "Ctrl+Ctrl+P",
            "Ctrl+NotAKey",
            "F36",
            "F4294967295",
            "KP4294967295",
            "U+D800",
            "0x0",
        ] {
            assert!(source.parse::<KeyChord>().is_err(), "accepted {source:?}");
        }
        for keysym in [0, 0xffe1, 0xffe3, 0xffe9, 0xffeb, 0xff7f, 0xfe03] {
            assert_eq!(
                KeyChord::from_keysym(keysym, false, false, false, false),
                None
            );
        }
    }

    #[test]
    fn unicode_display_round_trips_characters_with_distinct_uppercase_mappings() {
        for source in ["Ctrl+U+00A0", "Ctrl+µ", "Ctrl+ı", "Ctrl+ſ", "Ctrl+ß"] {
            let chord: KeyChord = source.parse().unwrap();
            assert_eq!(chord.to_string().parse::<KeyChord>().unwrap(), chord);
        }
    }
}
