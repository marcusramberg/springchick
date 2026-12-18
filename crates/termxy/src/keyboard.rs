//! Key events as `client.key` wants them, with what the layout knows.

use serde_json::{Value, json};
use xkbcommon::xkb;

use crate::config::{Action as Bound, Config};
use crate::keys::{self, Action, Mods};

pub struct Keyboard {
    state: xkb::State,
    layout: u32,
}

pub struct Key<'a> {
    pub code: u32,
    pub name: &'static str,
    pub text: Option<&'a str>,
    pub action: Action,
    pub mods: Mods,
    pub composing: bool,
}

impl Keyboard {
    pub fn new(keymap: String) -> Option<Keyboard> {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let keymap = xkb::Keymap::new_from_string(
            &context,
            keymap,
            xkb::KEYMAP_FORMAT_TEXT_V1,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )?;
        Some(Keyboard {
            state: xkb::State::new(&keymap),
            layout: 0,
        })
    }

    pub fn update(&mut self, depressed: u32, latched: u32, locked: u32, layout: u32) {
        self.state
            .update_mask(depressed, latched, locked, 0, 0, layout);
        self.layout = layout;
    }

    /// What the key types with no modifier held.
    pub fn unshifted(&self, code: u32) -> Option<char> {
        let keymap = self.state.get_keymap();
        let code = xkb::Keycode::new(code + 8);
        let syms = keymap.key_get_syms_by_level(code, self.layout, 0);
        char::from_u32(xkb::keysym_to_utf32(*syms.first()?)).filter(|c| !c.is_control())
    }

    /// Whether the key would type something, were nothing being composed.
    pub fn types(&self, code: u32) -> bool {
        let code = xkb::Keycode::new(code + 8);
        let dead = (xkb::keysyms::KEY_dead_grave..=xkb::keysyms::KEY_dead_greek)
            .contains(&self.state.key_get_one_sym(code).raw());
        dead || keys::text(Some(&self.state.key_get_utf8(code))).is_some()
    }

    fn consumed(&self, code: u32, mods: Mods) -> Mods {
        let keymap = self.state.get_keymap();
        let code = xkb::Keycode::new(code + 8);
        let used = |held: bool, name: &str| {
            held && self
                .state
                .mod_index_is_consumed(code, keymap.mod_get_index(name))
        };
        Mods {
            shift: used(mods.shift, xkb::MOD_NAME_SHIFT),
            ctrl: used(mods.ctrl, xkb::MOD_NAME_CTRL),
            alt: used(mods.alt, xkb::MOD_NAME_ALT),
            caps_lock: used(mods.caps_lock, xkb::MOD_NAME_CAPS),
            ..Mods::default()
        }
    }

    pub fn encode(&self, key: &Key) -> Value {
        json!({
            "key": key.name,
            "action": key.action.name(),
            "mods": key.mods.spelled(),
            "consumed_mods": self.consumed(key.code, key.mods).spelled(),
            "text": keys::text(key.text).unwrap_or(""),
            "unshifted_codepoint": self.unshifted(key.code).map_or(0, u32::from),
            "composing": key.composing,
        })
    }

    pub fn bound(&self, config: &Config, key: &Key) -> Option<Bound> {
        let typed = keys::text(key.text);
        let plain = self.unshifted(key.code).map(String::from);
        let (name, mods) = (key.name, key.mods);
        let binds = config.keybinds.iter().rev();
        let mut binds = binds.filter(|b| {
            let others = (b.mods.ctrl, b.mods.alt, b.mods.logo) == (mods.ctrl, mods.alt, mods.logo);
            let named = Some(&b.key) == plain.as_ref() || b.key == name;
            // `+` is bound as it is typed, with or without Shift.
            let as_typed = Some(b.key.as_str()) == typed && !b.mods.shift;
            others && ((named && b.mods.shift == mods.shift) || as_typed)
        });
        binds.next().map(|b| b.action)
    }
}

/// Text from an input method, typed as a key of its own.
pub fn committed(text: &str) -> Value {
    json!({
        "key": "unidentified",
        "action": Action::Press.name(),
        "mods": "",
        "consumed_mods": "",
        "text": text,
        "unshifted_codepoint": 0,
        "composing": false,
    })
}
