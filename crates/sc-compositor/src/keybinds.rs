//! Keybinding glue between `sc-keys` and smithay: keysym resolution, the press
//! tracker, and running actions.

use crate::State;
use sc_config::{Action, Config, ModMask};
use sc_keys::{KeyBindings, PressOutcome, PressTracker};
use smithay::backend::input::{Event, InputEvent, InputTime, KeyState, KeyboardKeyEvent, Keycode};
use smithay::input::keyboard::{xkb, FilterResult, KeyboardSource, ModifiersState, XkbConfig};
use smithay::utils::SERIAL_COUNTER;
use smithay::wayland::virtual_keyboard::{VirtualKeyboardBackend, VirtualKeyboardSpecialEvent};
use std::process::{Child, Command};
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;
use tracing::{debug, info, warn};

pub struct Keys {
    pub tracker: PressTracker,
    /// The keys bound to each action, for the omnibar's rows. A binding of
    /// the file's own comes before the built-in one.
    pub hints: Vec<(Action, String)>,
    pub children: Vec<Child>,
    /// Keysyms whose press the blanking policy ate, so their release is eaten too.
    pub swallowed: std::collections::HashSet<u32>,
}

impl Keys {
    /// Takes the same `Config` `State::new` read, so startup never sees two
    /// versions of the file.
    pub fn from_config(config: Config) -> Keys {
        let long_press = Duration::from_millis(config.long_press_ms);
        let hints = config
            .bindings
            .iter()
            .rev()
            .map(|b| (b.action.clone(), b.keys()))
            .collect();
        let bindings = resolve(config);
        info!(
            bindings = bindings.len(),
            long_press_ms = long_press.as_millis(),
            "keybindings loaded"
        );
        Keys {
            tracker: PressTracker::new(bindings),
            hints,
            children: Vec::new(),
            swallowed: std::collections::HashSet::new(),
        }
    }
}

/// Case-sensitive.
pub fn resolve_keysym(name: &str) -> Option<u32> {
    let sym = xkb::keysym_from_name(name, xkb::KEYSYM_NO_FLAGS);
    (sym != xkb::Keysym::NoSymbol).then(|| sym.raw())
}

/// Shift is only a modifier: `P` and `p` are the same key, so bindings and
/// key events both match on the lowercase keysym. Also folds the one shifted
/// keysym xkb hands out for a non-letter (Shift+Tab's ISO_Left_Tab), so
/// non-character keysyms (F-keys, XF86…) otherwise pass through.
pub fn fold_case(keysym: u32) -> u32 {
    if keysym == xkb::keysyms::KEY_ISO_Left_Tab {
        return xkb::keysyms::KEY_Tab;
    }
    let Some(c) = xkb::Keysym::new(keysym).key_char() else {
        return keysym;
    };
    let mut lower = c.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(l), None) if l != c => xkb::Keysym::from_char(l).raw(),
        _ => keysym,
    }
}

pub fn resolve(config: Config) -> KeyBindings {
    let long_press = Duration::from_millis(config.long_press_ms);
    let (chords, singles): (Vec<_>, Vec<_>) = config
        .bindings
        .into_iter()
        .partition(|b| !b.with.is_empty());
    let resolve_or_warn = |name: &String| {
        let keysym = resolve_keysym(name).map(fold_case);
        if keysym.is_none() {
            warn!(key = %name, "skipping keybinding: unknown keysym name");
        }
        keysym
    };
    let entries = singles
        .into_iter()
        .filter_map(|b| resolve_or_warn(&b.key).map(|keysym| (keysym, b.mods, b.press, b.action)));
    let chords = chords.into_iter().filter_map(|b| {
        let keys = std::iter::once(&b.key)
            .chain(&b.with)
            .map(resolve_or_warn)
            .collect::<Option<Vec<u32>>>()?;
        Some((keys, b.action))
    });
    KeyBindings::new(entries, long_press).with_chords(chords)
}

fn is_switch_modifier(keysym: u32) -> bool {
    keysym == xkb::keysyms::KEY_Super_L || keysym == xkb::keysyms::KEY_Super_R
}

/// Lock modifiers are dropped so a stuck Caps Lock can't disable bindings.
pub fn mod_mask(mods: &ModifiersState) -> ModMask {
    ModMask {
        ctrl: mods.ctrl,
        alt: mods.alt,
        shift: mods.shift,
        logo: mods.logo,
    }
}

pub fn spawn_command(command: &str, token: Option<&str>, children: &mut Vec<Child>) {
    info!(command, "running keybinding command");
    let token = token.map(|token| ("XDG_ACTIVATION_TOKEN", token));
    match Command::new("sh").args(["-c", command]).envs(token).spawn() {
        Ok(child) => children.push(child),
        Err(e) => warn!(%e, command, "failed to spawn keybinding command"),
    }
}

pub fn reap(children: &mut Vec<Child>) {
    children.retain_mut(|c| !matches!(c.try_wait(), Ok(Some(_)) | Err(_)));
}

/// Runs inside the keyboard filter closure so `Intercept` really withholds
/// the key.
pub fn on_key_event(state: &mut State, key_code: Keycode, key_state: KeyState, time: InputTime) {
    use_keymap(state, None);
    key_input(state, KeyboardSource::MAIN, key_code, key_state, time);
}

/// wvkbd keys go through the same bindings/blank/lock path as physical ones.
pub fn on_virtual_keyboard_event(state: &mut State, event: InputEvent<VirtualKeyboardBackend>) {
    match event {
        InputEvent::DeviceAdded { device }
        | InputEvent::Special(VirtualKeyboardSpecialEvent::KeymapChanged { device }) => {
            if let Some(keymap) = device.keymap() {
                use_keymap(state, Some(keymap));
            }
        }
        InputEvent::Keyboard { event } => {
            let device = event.device();
            if let Some(keymap) = device.keymap() {
                use_keymap(state, Some(keymap));
            }
            key_input(
                state,
                device.source(),
                event.key_code(),
                event.state(),
                event.time(),
            );
        }
        InputEvent::Special(VirtualKeyboardSpecialEvent::Modifiers {
            device,
            mods_depressed,
            mods_latched,
            mods_locked,
            group,
        }) => {
            // The masks are only meaningful under the device's own keymap.
            if device
                .keymap()
                .is_some_and(|k| state.vk_keymap.as_ref() != Some(&k))
            {
                return;
            }
            let keyboard = state.keyboard.clone();
            keyboard.with_xkb_state(state, |mut ctx| {
                ctx.set_modifier_mask(mods_depressed, mods_latched, mods_locked, group)
            });
        }
        // Rebuilding the default keymap also drops modifiers the device left set.
        InputEvent::DeviceRemoved { device }
            if device
                .keymap()
                .is_some_and(|k| state.vk_keymap.as_ref() == Some(&k)) =>
        {
            use_keymap(state, None);
        }
        _ => {}
    }
}

/// Empty fields are xkbcommon's defaults (`XKB_DEFAULT_*`).
pub fn xkb_config(x: &sc_config::Xkb) -> XkbConfig<'_> {
    XkbConfig {
        rules: "",
        model: &x.model,
        layout: &x.layout,
        variant: &x.variant,
        options: (!x.options.is_empty()).then(|| x.options.clone()),
    }
}

/// Applies a changed `[xkb]` now, unless wvkbd's keymap is in use; the next
/// physical key switches back to it then.
pub fn set_xkb(state: &mut State, xkb: sc_config::Xkb) {
    if (state.xkb.repeat_delay, state.xkb.repeat_rate) != (xkb.repeat_delay, xkb.repeat_rate) {
        state
            .keyboard
            .change_repeat_info(xkb.repeat_rate as i32, xkb.repeat_delay as i32);
    }
    let same_keymap = sc_config::Xkb {
        repeat_delay: xkb.repeat_delay,
        repeat_rate: xkb.repeat_rate,
        ..state.xkb.clone()
    } == xkb;
    let old = std::mem::replace(&mut state.xkb, xkb);
    if same_keymap {
        return;
    }
    if state.vk_keymap.is_some() {
        return;
    }
    let keyboard = state.keyboard.clone();
    let x = state.xkb.clone();
    if let Err(e) = keyboard.set_xkb_config(state, xkb_config(&x)) {
        warn!(?e, xkb = ?x, "keymap doesn't compile; keeping the previous one");
        state.xkb = sc_config::Xkb {
            repeat_delay: x.repeat_delay,
            repeat_rate: x.repeat_rate,
            ..old
        };
    }
}

/// `None` is the seat's default keymap.
fn use_keymap(state: &mut State, keymap: Option<Arc<str>>) {
    if state.vk_keymap == keymap {
        return;
    }
    let keyboard = state.keyboard.clone();
    let res = match &keymap {
        Some(k) => keyboard.set_keymap_from_string(state, k.to_string()),
        None => {
            let xkb = state.xkb.clone();
            keyboard.set_xkb_config(state, xkb_config(&xkb))
        }
    };
    if let Err(e) = res {
        warn!(?e, "failed to switch keymap");
        return;
    }
    state.vk_keymap = keymap;
}

fn key_input(
    state: &mut State,
    source: KeyboardSource,
    key_code: Keycode,
    key_state: KeyState,
    time: InputTime,
) {
    let keyboard = state.keyboard.clone();
    let now = Instant::now();
    let pressed = key_state == KeyState::Pressed;
    keyboard.input_from_source::<(), _>(
        source,
        state,
        key_code,
        key_state,
        SERIAL_COUNTER.next_serial(),
        time,
        |state, mods, handle| {
            let keysym = fold_case(handle.modified_sym().raw());
            let mask = mod_mask(mods);
            // Only name bound keys and modifiers: anything else is the user's typing,
            // lock-screen passwords included.
            debug!(
                target: "springchick::debug",
                "key {} {} mods={mask:?}",
                if state.keys.tracker.bindings().binds_keysym(keysym) || mask != ModMask::NONE {
                    xkb::keysym_get_name(handle.modified_sym())
                } else {
                    "(unbound)".to_string()
                },
                if pressed { "down" } else { "up" },
            );
            // Escape leaves region-select; its release is eaten too.
            if pressed
                && state.region_select.is_some()
                && keysym == xkb::keysyms::KEY_Escape
                && !state.session_lock.is_locked()
            {
                state.region_cancel();
                state.keys.swallowed.insert(keysym);
                return FilterResult::Intercept(());
            }
            // An open drawer has the keys, as the omnibar does below, except the
            // labelled hardware ones, whose bindings move its sliders.
            let hardware = HARDWARE
                .iter()
                .any(|a| state.keys.tracker.bindings().binds_action(keysym, mask, a));
            if pressed
                && state.drawer.is_open()
                && !mods.logo
                && !hardware
                && !state.session_lock.is_locked()
            {
                state.drawer_key(handle.modified_sym(), mods);
                state.keys.swallowed.insert(keysym);
                return FilterResult::Intercept(());
            }
            if state.omnibar.open {
                state.omnibar_shift(mods, pressed.then(|| handle.modified_sym()));
            }
            // Super still reaches the bindings, so Super+Space closes it again.
            if pressed && state.omnibar.open && !mods.logo && !state.session_lock.is_locked() {
                state.omnibar_key(handle.modified_sym(), mods);
                state.keys.swallowed.insert(keysym);
                return FilterResult::Intercept(());
            }
            let outcome = if pressed {
                let wake_key = state.keys.tracker.bindings().binds_action(
                    keysym,
                    mask,
                    &Action::ToggleDisplay,
                );
                match state
                    .blank
                    .on_key_press(wake_key, state.external_display, state.hw_keyboard)
                {
                    crate::blank::KeyWhileBlanked::Woke
                    | crate::blank::KeyWhileBlanked::Swallow => {
                        // A client that gets a release without a press repeats the key forever.
                        state.keys.swallowed.insert(keysym);
                        PressOutcome::Swallow
                    }
                    crate::blank::KeyWhileBlanked::Normal
                        if crate::shortcuts_inhibit::bypasses_bindings(
                            state.shortcuts_inhibited(),
                            hardware,
                            state.session_lock.is_locked(),
                        ) =>
                    {
                        PressOutcome::Forward
                    }
                    crate::blank::KeyWhileBlanked::Normal => {
                        state.keys.tracker.on_press(keysym, mask, now)
                    }
                }
            } else {
                // The modifier is never bound, so its release still reaches the client.
                if is_switch_modifier(keysym) && !state.session_lock.is_locked() {
                    state.switcher_release();
                }
                if state.keys.swallowed.remove(&keysym) {
                    PressOutcome::Swallow
                } else {
                    state.keys.tracker.on_release(keysym, now)
                }
            };
            match outcome {
                // Lone modifiers go through: they type nothing, and their
                // release must match.
                PressOutcome::Forward
                    if pressed
                        && !handle.modified_sym().is_modifier_key()
                        && state.rex_refuses_key(keysym) =>
                {
                    state.keys.swallowed.insert(keysym);
                    FilterResult::Intercept(())
                }
                PressOutcome::Forward => FilterResult::Forward,
                PressOutcome::Swallow => FilterResult::Intercept(()),
                PressOutcome::Fire(action) => {
                    let step = matches!(action, Action::SwitcherNext | Action::SwitcherPrev);
                    run_action(state, action);
                    // Short binds fire on Tab's release, which may come after Super's.
                    if step && !mods.logo && !state.session_lock.is_locked() {
                        state.switcher_release();
                    }
                    FilterResult::Intercept(())
                }
            }
        },
    );
}

/// Lets the debug socket inject keys through the real path.
pub fn keycode_for_keysym(state: &mut State, keysym: u32) -> Option<Keycode> {
    use_keymap(state, None);
    let keyboard = state.keyboard.clone();
    keyboard.with_xkb_state(state, |ctx| {
        let xkb = ctx.xkb().lock().unwrap();
        let layout = xkb.active_layout();
        // evdev keycodes are xkb keycodes minus 8.
        (8u32..=255).map(Keycode::from).find(|code| {
            xkb.raw_syms_for_key_in_layout(*code, layout)
                .iter()
                .any(|s| s.raw() == keysym)
        })
    })
}

/// Called once per frame (winit) or per loop wake (DRM).
pub fn poll(state: &mut State) {
    let now = Instant::now();
    while let Some(action) = state.keys.tracker.poll(now) {
        run_action(state, action);
    }
    let mut children = std::mem::take(&mut state.keys.children);
    reap(&mut children);
    state.keys.children = children;
}

/// The labelled keys an open drawer lets through to their bindings.
const HARDWARE: [Action; 8] = [
    Action::VolumeUp,
    Action::VolumeDown,
    Action::VolumeMute,
    Action::BrightnessUp,
    Action::BrightnessDown,
    Action::MediaPlayPause,
    Action::MediaNext,
    Action::MediaPrevious,
];

/// Only the labelled hardware keys (volume, brightness, media, display)
/// and sleep survive the lock; nothing that reaches the shell or spawns a
/// process.
pub fn allowed_while_locked(action: &Action) -> bool {
    match action {
        Action::VolumeUp
        | Action::VolumeDown
        | Action::VolumeMute
        | Action::BrightnessUp
        | Action::BrightnessDown
        | Action::MediaPlayPause
        | Action::MediaNext
        | Action::MediaPrevious
        | Action::ToggleDisplay
        | Action::Sleep
        // A dead locker's lock is there to take over.
        | Action::Lock => true,
        Action::Command(_)
        | Action::CloseApp
        | Action::Home
        | Action::ToggleFullscreen
        | Action::Search
        | Action::SwitcherNext
        | Action::SwitcherPrev
        | Action::WorkspaceUp
        | Action::WorkspaceDown
        | Action::MoveWindowUp
        | Action::MoveWindowDown
        | Action::Workspace(_)
        | Action::WindowLeft
        | Action::WindowRight
        | Action::WindowUp
        | Action::WindowDown
        | Action::ConsumeWindowIntoColumn
        | Action::ExpelWindowFromColumn
        | Action::MoveWindowLeft
        | Action::MoveWindowRight
        | Action::CycleColumnWidth
        | Action::GrowColumnWidth
        | Action::ShrinkColumnWidth
        | Action::MaximizeColumnWidth
        | Action::Overview
        | Action::Omnibar
        | Action::OmnibarOverview
        | Action::OmnibarRename
        | Action::OmnibarNotices
        | Action::DismissBanner
        | Action::WorkspaceLock
        | Action::Screenshot
        | Action::ScreenshotRegion
        | Action::Logout
        | Action::Restart
        | Action::PowerOff
        | Action::ClearNotices
        | Action::Wifi
        | Action::Drawer(_) => false,
    }
}

/// What leaves the omnibar open: hardware keys, moves about the workspaces, a picture.
fn keeps_omnibar(action: &Action) -> bool {
    matches!(
        action,
        Action::Omnibar
            | Action::OmnibarOverview
            | Action::OmnibarRename
            | Action::OmnibarNotices
            | Action::DismissBanner
            | Action::VolumeUp
            | Action::VolumeDown
            | Action::VolumeMute
            | Action::BrightnessUp
            | Action::BrightnessDown
            | Action::MediaPlayPause
            | Action::MediaNext
            | Action::MediaPrevious
            | Action::ToggleDisplay
            | Action::WorkspaceUp
            | Action::WorkspaceDown
            | Action::Workspace(_)
            | Action::WorkspaceLock
            | Action::WindowLeft
            | Action::WindowRight
            | Action::WindowUp
            | Action::WindowDown
            | Action::ConsumeWindowIntoColumn
            | Action::ExpelWindowFromColumn
            | Action::MoveWindowUp
            | Action::MoveWindowDown
            | Action::MoveWindowLeft
            | Action::MoveWindowRight
            | Action::CycleColumnWidth
            | Action::GrowColumnWidth
            | Action::ShrinkColumnWidth
            | Action::MaximizeColumnWidth
            | Action::Screenshot
            | Action::ScreenshotRegion
    )
}

pub fn run_action(state: &mut State, action: Action) {
    if state.session_lock.is_locked() && !allowed_while_locked(&action) {
        info!(
            action = action.name(),
            "keybinding suppressed (session locked)"
        );
        return;
    }
    info!(action = action.name(), "keybinding fired");
    if !keeps_omnibar(&action) {
        state.close_omnibar();
    }
    let focus = state.omnibar_focus();
    match action {
        Action::Command(cmd) => {
            // The terminal binding opens a Rex block: in the session in
            // view, or in a new session here.
            if sc_catalog::is_bare_terminal(&cmd) && state.rex_terminal(&cmd) {
                return;
            }
            let token = state.token_for(state.opening_here());
            spawn_command(&cmd, Some(&token), &mut state.keys.children);
        }
        Action::CloseApp => state.close_front_app(),
        Action::Home => state.handle_return_home(),
        Action::ToggleDisplay => state.blank.toggle(),
        Action::VolumeUp => adjust_volume(state, VolumeChange::Up),
        Action::VolumeDown => adjust_volume(state, VolumeChange::Down),
        Action::VolumeMute => adjust_volume(state, VolumeChange::Mute),
        Action::BrightnessUp => adjust_brightness(state, true),
        Action::BrightnessDown => adjust_brightness(state, false),
        Action::MediaPlayPause => crate::media::send(crate::media::Media::PlayPause),
        Action::MediaNext => crate::media::send(crate::media::Media::Next),
        Action::MediaPrevious => crate::media::send(crate::media::Media::Previous),
        Action::ToggleFullscreen => state.toggle_fullscreen(),
        Action::Search => state.open_search(),
        // Positive walks toward older apps, so Super+Tab lands on the previous app.
        Action::SwitcherNext => state.switcher_step(1),
        Action::SwitcherPrev => state.switcher_step(-1),
        Action::WorkspaceUp => state.workspace_step(-1, false),
        Action::WorkspaceDown => state.workspace_step(1, false),
        Action::MoveWindowUp => state.move_window_in_column(-1),
        Action::MoveWindowDown => state.move_window_in_column(1),
        Action::WindowUp => state.window_step_in_column(-1),
        Action::WindowDown => state.window_step_in_column(1),
        Action::ConsumeWindowIntoColumn => state.consume_window_into_column(),
        Action::ExpelWindowFromColumn => state.expel_window_from_column(),
        Action::Workspace(n) => state.workspace_go((n as usize).saturating_sub(1)),
        Action::WorkspaceLock => state.toggle_workspace_lock(),
        Action::WindowLeft => state.window_step(-1),
        Action::WindowRight => state.window_step(1),
        Action::MoveWindowLeft => state.move_window_in_row(-1),
        Action::MoveWindowRight => state.move_window_in_row(1),
        Action::CycleColumnWidth => state.cycle_column_width(),
        Action::GrowColumnWidth => state.step_column_width(true),
        Action::ShrinkColumnWidth => state.step_column_width(false),
        Action::MaximizeColumnWidth => state.toggle_maximize_column_width(),
        Action::Overview => state.toggle_overview(),
        Action::Omnibar => state.toggle_omnibar(),
        Action::OmnibarOverview => state.toggle_omnibar_in(sc_omnibar::Mode::Overview),
        Action::OmnibarRename => state.toggle_omnibar_in(sc_omnibar::Mode::Rename),
        Action::OmnibarNotices => state.open_notices(),
        Action::DismissBanner => state.dismiss_banner(),
        Action::Screenshot => {
            state.screenshot_pending = Some(crate::screenshot::Pending::full());
            state.needs_render = true;
        }
        Action::ScreenshotRegion => state.region_toggle(),
        Action::Logout => state.running = false,
        Action::Lock => state.run_locker(),
        Action::Sleep => crate::sleep::power("Suspend"),
        Action::Restart => crate::sleep::power("Reboot"),
        Action::PowerOff => crate::sleep::power("PowerOff"),
        Action::ClearNotices => state.clear_notices(),
        Action::Wifi => state.toggle_drawer(crate::drawer::WIFI),
        Action::Drawer(name) => state.toggle_drawer(&name),
    }
    // A sheet still up shows where the binding left things.
    let moved = state.omnibar_focus() != focus;
    state.refresh_omnibar(moved);
}

enum VolumeChange {
    Up,
    Down,
    Mute,
}

const SINK: &str = "@DEFAULT_SINK@";

/// Through the Sound tool, which steps, caps at 100% and unmutes as its
/// drawer's keys do. Without it, `wpctl` directly: synchronous (a few ms)
/// so the read-back reflects the change.
fn adjust_volume(state: &mut State, change: VolumeChange) {
    let verb = match change {
        VolumeChange::Up => "more",
        VolumeChange::Down => "less",
        VolumeChange::Mute => "mute",
    };
    if state.sound_key(verb).is_some() {
        return;
    }
    let set_args: &[&str] = match change {
        VolumeChange::Up => &["set-volume", "-l", "1.0", SINK, "5%+"],
        VolumeChange::Down => &["set-volume", SINK, "5%-"],
        VolumeChange::Mute => &["set-mute", SINK, "toggle"],
    };
    if let Err(e) = Command::new("wpctl").args(set_args).status() {
        warn!(%e, "wpctl set failed");
        return;
    }
    match Command::new("wpctl").args(["get-volume", SINK]).output() {
        Ok(out) => {
            let text = String::from_utf8_lossy(&out.stdout);
            if let Some(sound) = sc_status::sound::parse(&text) {
                let (level, muted) = (sound.volume, sound.muted);
                // The meter only: the rail's speaker is the Sound tool's,
                // and without it there is none to keep up to date.
                state
                    .osd
                    .show(crate::osd::Level::Volume, level, muted, Instant::now());
            } else {
                warn!(output = %text.trim(), "could not parse wpctl volume");
            }
        }
        Err(e) => warn!(%e, "wpctl get-volume failed"),
    }
}

/// The Displays tool's, when it is there; otherwise straight through logind.
fn adjust_brightness(state: &mut State, up: bool) {
    if state.brightness_key(up) {
        return;
    }
    if let Some(value) = crate::media::step_brightness(up) {
        state
            .osd
            .show(crate::osd::Level::Brightness, value, false, Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_the_fp5_button_keysym_names() {
        assert!(resolve_keysym("XF86AudioRaiseVolume").is_some());
        assert!(resolve_keysym("XF86AudioLowerVolume").is_some());
        assert!(resolve_keysym("XF86PowerOff").is_some());
        assert!(resolve_keysym("XF86MonBrightnessUp").is_some());
        assert!(resolve_keysym("XF86AudioPlay").is_some());
        assert!(resolve_keysym("Return").is_some());
        assert!(resolve_keysym("Escape").is_some());
        assert!(resolve_keysym("ISO_Left_Tab").is_some());
        assert_eq!(resolve_keysym("NotAKeysym"), None);
    }

    #[test]
    fn shift_is_only_a_modifier() {
        let p = resolve_keysym("p").unwrap();
        assert_eq!(fold_case(resolve_keysym("P").unwrap()), p);
        assert_eq!(fold_case(p), p);
        // Beyond ASCII too.
        assert_eq!(
            fold_case(resolve_keysym("Oslash").unwrap()),
            resolve_keysym("oslash").unwrap()
        );
        // Shift+Tab arrives as ISO_Left_Tab but matches a Tab binding.
        assert_eq!(
            fold_case(resolve_keysym("ISO_Left_Tab").unwrap()),
            resolve_keysym("Tab").unwrap()
        );
        for name in ["Print", "exclam", "F5", "XF86PowerOff", "Escape"] {
            let sym = resolve_keysym(name).unwrap();
            assert_eq!(fold_case(sym), sym, "{name}");
        }
    }

    #[test]
    fn a_binding_written_as_the_capital_matches_the_folded_press() {
        let cfg = Config::parse(
            "[[keybinds.binding]]\nkey = \"P\"\nmods = [\"Super\", \"Shift\"]\naction = \"screenshot\"\n",
        );
        let bindings = resolve(cfg);
        let mask = ModMask {
            shift: true,
            logo: true,
            ..ModMask::NONE
        };
        // What Shift+p's modified keysym (P) folds to.
        let pressed = fold_case(resolve_keysym("P").unwrap());
        assert!(bindings.binds_action(pressed, mask, &Action::Screenshot));
    }

    #[test]
    fn every_default_binding_resolves() {
        for binding in Config::defaults().bindings {
            for name in std::iter::once(&binding.key).chain(&binding.with) {
                assert!(resolve_keysym(name).is_some(), "{name}");
            }
        }
    }

    #[test]
    fn unresolvable_names_are_dropped_not_fatal() {
        let cfg = Config::parse(
            "[keybinds]\n[[keybinds.binding]]\nkey = \"Nonsense\"\npress = \"short\"\ncommand = \"true\"\n",
        );
        assert!(resolve(cfg).is_empty());
    }

    #[test]
    fn spawns_a_shell_command_and_reaps_it() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("fired");
        let mut children = Vec::new();
        spawn_command(&format!("touch {}", marker.display()), None, &mut children);
        assert_eq!(children.len(), 1);
        children[0].wait().unwrap();
        assert!(marker.exists());
        reap(&mut children);
        assert!(children.is_empty());
    }

    #[test]
    fn a_command_has_the_token_of_the_press_that_ran_it() {
        let dir = tempfile::tempdir().unwrap();
        let has = dir.path().join("has");
        let mut children = Vec::new();
        let command = format!("printenv XDG_ACTIVATION_TOKEN > {}", has.display());
        spawn_command(&command, Some("t0k3n"), &mut children);
        children[0].wait().unwrap();
        assert_eq!(std::fs::read_to_string(has).unwrap(), "t0k3n\n");
    }

    #[test]
    fn shell_metacharacters_work() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("piped");
        let mut children = Vec::new();
        spawn_command(
            &format!("echo hi | tee {} > /dev/null", marker.display()),
            None,
            &mut children,
        );
        children[0].wait().unwrap();
        assert_eq!(std::fs::read_to_string(&marker).unwrap().trim(), "hi");
    }

    #[test]
    fn session_lock_suppresses_shell_actions() {
        assert!(!allowed_while_locked(&Action::Home));
        assert!(!allowed_while_locked(&Action::CloseApp));
        assert!(!allowed_while_locked(&Action::Logout));
        assert!(!allowed_while_locked(&Action::Command("foot".into())));
        assert!(allowed_while_locked(&Action::VolumeUp));
        assert!(allowed_while_locked(&Action::VolumeDown));
        assert!(allowed_while_locked(&Action::VolumeMute));
        assert!(allowed_while_locked(&Action::BrightnessUp));
        assert!(allowed_while_locked(&Action::MediaPlayPause));
        assert!(allowed_while_locked(&Action::ToggleDisplay));
        assert!(allowed_while_locked(&Action::Lock));
    }

    #[test]
    fn the_omnibar_stays_up_for_moving_about_and_for_screenshots() {
        for action in [
            Action::WorkspaceUp,
            Action::WorkspaceDown,
            Action::Workspace(3),
            Action::WindowLeft,
            Action::WindowRight,
            Action::WindowUp,
            Action::WindowDown,
            Action::ConsumeWindowIntoColumn,
            Action::ExpelWindowFromColumn,
            Action::MoveWindowUp,
            Action::MoveWindowDown,
            Action::MoveWindowLeft,
            Action::MoveWindowRight,
            Action::CycleColumnWidth,
            Action::GrowColumnWidth,
            Action::ShrinkColumnWidth,
            Action::MaximizeColumnWidth,
            Action::Screenshot,
            Action::ScreenshotRegion,
            Action::VolumeUp,
            Action::OmnibarOverview,
        ] {
            assert!(keeps_omnibar(&action), "{}", action.name());
        }
        for action in [
            Action::Command("foot".into()),
            Action::CloseApp,
            Action::Home,
            Action::Overview,
            Action::SwitcherNext,
            Action::ToggleFullscreen,
            Action::Lock,
        ] {
            assert!(!keeps_omnibar(&action), "{}", action.name());
        }
    }

    #[test]
    fn lock_modifiers_are_ignored() {
        let mods = ModifiersState {
            caps_lock: true,
            num_lock: true,
            ..Default::default()
        };
        assert_eq!(mod_mask(&mods), ModMask::NONE);
    }
}
