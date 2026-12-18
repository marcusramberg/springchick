use xkbcommon::xkb::{self, Keysym, keysyms as raw};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Press,
    Release,
    Repeat,
}

impl Action {
    pub fn name(self) -> &'static str {
        match self {
            Action::Press => "press",
            Action::Release => "release",
            Action::Repeat => "repeat",
        }
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Mods {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub logo: bool,
    pub caps_lock: bool,
    pub num_lock: bool,
}

impl Mods {
    pub fn spelled(self) -> String {
        let parts = [
            (self.shift, "shift"),
            (self.ctrl, "ctrl"),
            (self.alt, "alt"),
            (self.logo, "super"),
            (self.caps_lock, "caps_lock"),
            (self.num_lock, "num_lock"),
        ];
        let on: Vec<&str> = parts.iter().filter(|p| p.0).map(|p| p.1).collect();
        on.join("+")
    }
}

fn position(evdev: u32) -> &'static str {
    match evdev {
        41 => "backquote",
        43 => "backslash",
        26 => "bracket_left",
        27 => "bracket_right",
        51 => "comma",
        11 => "digit_0",
        2 => "digit_1",
        3 => "digit_2",
        4 => "digit_3",
        5 => "digit_4",
        6 => "digit_5",
        7 => "digit_6",
        8 => "digit_7",
        9 => "digit_8",
        10 => "digit_9",
        13 => "equal",
        86 => "intl_backslash",
        89 => "intl_ro",
        124 => "intl_yen",
        30 => "key_a",
        48 => "key_b",
        46 => "key_c",
        32 => "key_d",
        18 => "key_e",
        33 => "key_f",
        34 => "key_g",
        35 => "key_h",
        23 => "key_i",
        36 => "key_j",
        37 => "key_k",
        38 => "key_l",
        50 => "key_m",
        49 => "key_n",
        24 => "key_o",
        25 => "key_p",
        16 => "key_q",
        19 => "key_r",
        31 => "key_s",
        20 => "key_t",
        22 => "key_u",
        47 => "key_v",
        17 => "key_w",
        45 => "key_x",
        21 => "key_y",
        44 => "key_z",
        12 => "minus",
        52 => "period",
        40 => "quote",
        39 => "semicolon",
        53 => "slash",
        56 => "alt_left",
        100 => "alt_right",
        14 => "backspace",
        58 => "caps_lock",
        127 => "context_menu",
        29 => "control_left",
        97 => "control_right",
        28 => "enter",
        125 => "meta_left",
        126 => "meta_right",
        42 => "shift_left",
        54 => "shift_right",
        57 => "space",
        15 => "tab",
        92 => "convert",
        93 => "kana_mode",
        94 => "non_convert",
        111 => "delete",
        107 => "end",
        138 => "help",
        102 => "home",
        110 => "insert",
        109 => "page_down",
        104 => "page_up",
        108 => "arrow_down",
        105 => "arrow_left",
        106 => "arrow_right",
        103 => "arrow_up",
        69 => "num_lock",
        82 => "numpad_0",
        79 => "numpad_1",
        80 => "numpad_2",
        81 => "numpad_3",
        75 => "numpad_4",
        76 => "numpad_5",
        77 => "numpad_6",
        71 => "numpad_7",
        72 => "numpad_8",
        73 => "numpad_9",
        78 => "numpad_add",
        121 => "numpad_comma",
        83 => "numpad_decimal",
        98 => "numpad_divide",
        96 => "numpad_enter",
        117 => "numpad_equal",
        55 => "numpad_multiply",
        179 => "numpad_paren_left",
        180 => "numpad_paren_right",
        74 => "numpad_subtract",
        1 => "escape",
        59 => "f1",
        60 => "f2",
        61 => "f3",
        62 => "f4",
        63 => "f5",
        64 => "f6",
        65 => "f7",
        66 => "f8",
        67 => "f9",
        68 => "f10",
        87 => "f11",
        88 => "f12",
        183 => "f13",
        184 => "f14",
        185 => "f15",
        186 => "f16",
        187 => "f17",
        188 => "f18",
        189 => "f19",
        190 => "f20",
        191 => "f21",
        192 => "f22",
        193 => "f23",
        194 => "f24",
        0x1d0 => "fn",
        99 => "print_screen",
        70 => "scroll_lock",
        119 => "pause",
        158 => "browser_back",
        156 => "browser_favorites",
        159 => "browser_forward",
        172 => "browser_home",
        173 => "browser_refresh",
        217 => "browser_search",
        128 => "browser_stop",
        161 => "eject",
        157 => "launch_app_1",
        140 => "launch_app_2",
        155 => "launch_mail",
        164 => "media_play_pause",
        226 => "media_select",
        166 => "media_stop",
        163 => "media_track_next",
        165 => "media_track_previous",
        116 => "power",
        142 => "sleep",
        114 => "audio_volume_down",
        113 => "audio_volume_mute",
        115 => "audio_volume_up",
        143 => "wake_up",
        133 => "copy",
        137 => "cut",
        135 => "paste",
        _ => "unidentified",
    }
}

/// A key's name, from the layout where it makes it a key that writes nothing,
/// as Caps Lock made Escape, and from its place on the keyboard otherwise.
/// `plain` is what it types with nothing held, for a virtual keyboard that
/// puts letters where others have no writing keys.
pub fn name(evdev: u32, sym: u32, plain: Option<char>) -> &'static str {
    let position = position(evdev);
    if let Some(function) = function(sym) {
        return function;
    }
    let writes = ["key_", "digit_", "numpad_", "intl_"]
        .iter()
        .any(|p| position.starts_with(p))
        || matches!(
            position,
            "backquote"
                | "backslash"
                | "bracket_left"
                | "bracket_right"
                | "comma"
                | "equal"
                | "minus"
                | "period"
                | "quote"
                | "semicolon"
                | "slash"
                | "space"
        );
    if writes || xkb::keysym_to_utf32(Keysym::new(sym)) == 0 {
        position
    } else {
        plain.and_then(writing).unwrap_or("unidentified")
    }
}

fn writing(c: char) -> Option<&'static str> {
    const ON: &str = "`1234567890-=qwertyuiop[]asdfghjkl;'\\zxcvbnm,./ ";
    const AT: [u32; 48] = [
        41, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27,
        30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 43, 44, 45, 46, 47, 48, 49, 50, 51, 52, 53, 57,
    ];
    ON.chars().position(|on| on == c).map(|n| position(AT[n]))
}

fn function(sym: u32) -> Option<&'static str> {
    Some(match sym {
        raw::KEY_Escape => "escape",
        raw::KEY_Return => "enter",
        raw::KEY_Tab | raw::KEY_ISO_Left_Tab => "tab",
        raw::KEY_BackSpace => "backspace",
        raw::KEY_Delete => "delete",
        raw::KEY_Insert => "insert",
        raw::KEY_Home => "home",
        raw::KEY_End => "end",
        raw::KEY_Page_Up => "page_up",
        raw::KEY_Page_Down => "page_down",
        raw::KEY_Up => "arrow_up",
        raw::KEY_Down => "arrow_down",
        raw::KEY_Left => "arrow_left",
        raw::KEY_Right => "arrow_right",
        raw::KEY_Shift_L => "shift_left",
        raw::KEY_Shift_R => "shift_right",
        raw::KEY_Control_L => "control_left",
        raw::KEY_Control_R => "control_right",
        raw::KEY_Alt_L | raw::KEY_Meta_L => "alt_left",
        raw::KEY_Alt_R | raw::KEY_Meta_R | raw::KEY_ISO_Level3_Shift => "alt_right",
        raw::KEY_Super_L => "meta_left",
        raw::KEY_Super_R => "meta_right",
        raw::KEY_Caps_Lock => "caps_lock",
        raw::KEY_Num_Lock => "num_lock",
        raw::KEY_KP_Enter => "numpad_enter",
        raw::KEY_Menu => "context_menu",
        raw::KEY_F1..=raw::KEY_F24 => FUNCTION[(sym - raw::KEY_F1) as usize],
        _ => return None,
    })
}

const FUNCTION: [&str; 24] = [
    "f1", "f2", "f3", "f4", "f5", "f6", "f7", "f8", "f9", "f10", "f11", "f12", "f13", "f14", "f15",
    "f16", "f17", "f18", "f19", "f20", "f21", "f22", "f23", "f24",
];

pub fn is_modifier(name: &str) -> bool {
    let modifier = ["shift_", "control_", "alt_", "meta_"];
    modifier.iter().any(|m| name.starts_with(m)) || matches!(name, "caps_lock" | "num_lock" | "fn")
}

pub fn text(utf8: Option<&str>) -> Option<&str> {
    utf8.filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENUM: &str = "unidentified backquote backslash bracket_left bracket_right comma digit_0 digit_1 digit_2 digit_3 digit_4 digit_5 digit_6 digit_7 digit_8 digit_9 equal intl_backslash intl_ro intl_yen key_a key_b key_c key_d key_e key_f key_g key_h key_i key_j key_k key_l key_m key_n key_o key_p key_q key_r key_s key_t key_u key_v key_w key_x key_y key_z minus period quote semicolon slash alt_left alt_right backspace caps_lock context_menu control_left control_right enter meta_left meta_right shift_left shift_right space tab convert kana_mode non_convert delete end help home insert page_down page_up arrow_down arrow_left arrow_right arrow_up num_lock numpad_0 numpad_1 numpad_2 numpad_3 numpad_4 numpad_5 numpad_6 numpad_7 numpad_8 numpad_9 numpad_add numpad_backspace numpad_clear numpad_clear_entry numpad_comma numpad_decimal numpad_divide numpad_enter numpad_equal numpad_memory_add numpad_memory_clear numpad_memory_recall numpad_memory_store numpad_memory_subtract numpad_multiply numpad_paren_left numpad_paren_right numpad_subtract numpad_separator numpad_up numpad_down numpad_right numpad_left numpad_begin numpad_home numpad_end numpad_insert numpad_delete numpad_page_up numpad_page_down escape f1 f2 f3 f4 f5 f6 f7 f8 f9 f10 f11 f12 f13 f14 f15 f16 f17 f18 f19 f20 f21 f22 f23 f24 f25 fn fn_lock print_screen scroll_lock pause browser_back browser_favorites browser_forward browser_home browser_refresh browser_search browser_stop eject launch_app_1 launch_app_2 launch_mail media_play_pause media_select media_stop media_track_next media_track_previous power sleep audio_volume_down audio_volume_mute audio_volume_up wake_up copy cut paste";

    #[test]
    fn samples() {
        assert_eq!(position(30), "key_a");
        assert_eq!(position(2), "digit_1");
        assert_eq!(position(11), "digit_0");
        assert_eq!(position(41), "backquote");
        assert_eq!(position(86), "intl_backslash");
        assert_eq!(position(89), "intl_ro");
        assert_eq!(position(124), "intl_yen");
        assert_eq!(position(92), "convert");
        assert_eq!(position(94), "non_convert");
        assert_eq!(position(93), "kana_mode");
        assert_eq!(position(28), "enter");
        assert_eq!(position(103), "arrow_up");
        assert_eq!(position(82), "numpad_0");
        assert_eq!(position(96), "numpad_enter");
        assert_eq!(position(59), "f1");
        assert_eq!(position(194), "f24");
        assert_eq!(position(164), "media_play_pause");
        assert_eq!(position(115), "audio_volume_up");
        assert_eq!(position(0), "unidentified");
        assert_eq!(position(9999), "unidentified");
    }

    #[test]
    fn the_layout_decides_what_writes_nothing() {
        let name = |code, sym| name(code, sym, None);
        assert_eq!(name(30, raw::KEY_a), "key_a");
        assert_eq!(name(30, raw::KEY_aring), "key_a");
        assert_eq!(name(58, raw::KEY_Escape), "escape");
        assert_eq!(name(15, raw::KEY_ISO_Left_Tab), "tab");
        assert_eq!(name(15, raw::KEY_n), "unidentified");
        assert_eq!(name(71, raw::KEY_KP_Home), "numpad_7");
        assert_eq!(name(194, raw::KEY_F24), "f24");
        assert_eq!(name(164, raw::KEY_NoSymbol), "media_play_pause");
    }

    #[test]
    fn a_letter_in_an_odd_place_keeps_its_name() {
        assert_eq!(name(15, raw::KEY_c, Some('c')), "key_c");
        assert_eq!(name(1, raw::KEY_slash, Some('/')), "slash");
        assert_eq!(name(1, raw::KEY_aring, Some('å')), "unidentified");
        for c in 'a'..='z' {
            assert_eq!(writing(c), Some(format!("key_{c}").as_str()));
        }
        for c in '0'..='9' {
            assert_eq!(writing(c), Some(format!("digit_{c}").as_str()));
        }
        assert_eq!(writing(' '), Some("space"));
    }

    #[test]
    fn names_are_in_schema() {
        let set: Vec<&str> = ENUM.split(' ').collect();
        for code in 0..0x300 {
            assert!(set.contains(&position(code)), "{code}");
        }
    }

    #[test]
    fn names_are_unique() {
        let mut seen = std::collections::HashMap::new();
        for code in 0..0x300 {
            let n = position(code);
            if n != "unidentified" {
                assert_eq!(seen.insert(n, code), None, "{n}");
            }
        }
    }

    #[test]
    fn modifiers() {
        assert!(is_modifier("shift_left"));
        assert!(is_modifier("meta_left"));
        assert!(is_modifier("alt_right"));
        assert!(!is_modifier("key_a"));
        assert!(!is_modifier("space"));
    }

    #[test]
    fn mods_spelling() {
        assert_eq!(Mods::default().spelled(), "");
        let m = Mods {
            shift: true,
            ctrl: true,
            ..Mods::default()
        };
        assert_eq!(m.spelled(), "shift+ctrl");
        let m = Mods {
            logo: true,
            num_lock: true,
            alt: true,
            caps_lock: true,
            ..Mods::default()
        };
        assert_eq!(m.spelled(), "alt+super+caps_lock+num_lock");
    }

    #[test]
    fn action_names() {
        assert_eq!(Action::Press.name(), "press");
        assert_eq!(Action::Release.name(), "release");
        assert_eq!(Action::Repeat.name(), "repeat");
    }

    #[test]
    fn text_filtering() {
        assert_eq!(text(None), None);
        assert_eq!(text(Some("")), None);
        assert_eq!(text(Some("a")), Some("a"));
        assert_eq!(text(Some("å")), Some("å"));
        assert_eq!(text(Some("\r")), None);
        assert_eq!(text(Some("\u{7f}")), None);
        assert_eq!(text(Some("\u{85}")), None);
        assert_eq!(text(Some("a\u{1b}")), None);
        assert_eq!(text(Some(" ")), Some(" "));
    }
}
