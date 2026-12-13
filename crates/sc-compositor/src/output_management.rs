//! wlr-output-management-unstable-v1, wired by hand (smithay has none).
//! Every connected connector is a head. springchick mirrors, so a head
//! that is enabled shows the main head's picture, and a head has no
//! position of its own: what a client may change is which heads are on and
//! a head's scale, which takes effect while it is main (`sc_heads`).
//! Modes and transforms other than the ones in use are refused, and so is
//! a setup that leaves no head on.
//!
//! The one `wl_output`, `springchick-0`, is the main screen's picture,
//! which moves between connectors; it matches no head, so its name is no
//! head's. smithay names an output once, for good.
//!
//! The global is offered only to trusted clients ([`crate::trust`]): a
//! sandboxed app can't switch your screens off. A configuration is checked
//! here, and the backend applies it at the top of its next loop
//! ([`State::take_output_configs`]) and answers it.

use std::sync::{Arc, Mutex};

use sc_heads::{Mode, Refused, Screens};
use smithay::reexports::wayland_protocols_wlr::output_management::v1::server::{
    zwlr_output_configuration_head_v1::{self, ZwlrOutputConfigurationHeadV1},
    zwlr_output_configuration_v1::{self, ZwlrOutputConfigurationV1},
    zwlr_output_head_v1::{self, ZwlrOutputHeadV1},
    zwlr_output_manager_v1::{self, ZwlrOutputManagerV1},
    zwlr_output_mode_v1::{self, ZwlrOutputModeV1},
};
use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::protocol::wl_output::Transform;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum,
};
use tracing::{info, warn};

use crate::state::ClientState;
use crate::State;

/// The newest version both sides have; modes stop at 3.
const VERSION: u32 = 4;
const MODE_VERSION: u32 = 3;

/// A head as the protocol shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct HeadInfo {
    pub name: String,
    pub description: String,
    pub make: String,
    pub model: String,
    pub serial: String,
    pub size_mm: (i32, i32),
    pub mode: Option<Mode>,
    pub enabled: bool,
    pub scale: f64,
}

/// One client's manager, and the heads and modes it has been sent.
struct Bound {
    manager: ZwlrOutputManagerV1,
    heads: Vec<(String, ZwlrOutputHeadV1, Option<ZwlrOutputModeV1>)>,
    /// Heads the client has released: not introduced again while they
    /// are the same screen.
    released: Vec<String>,
}

#[derive(Default)]
pub struct OutputManagement {
    /// Goes up with every change, so a configuration made from what was
    /// shown before is cancelled.
    serial: u32,
    heads: Vec<HeadInfo>,
    managers: Vec<Bound>,
    /// Configurations applied by clients, for the backend.
    pending: Vec<(ZwlrOutputConfigurationV1, Asked)>,
}

/// What a client asked of one head.
#[derive(Clone, Debug, PartialEq)]
pub struct HeadAsk {
    pub name: String,
    pub enabled: bool,
    pub scale: Option<f64>,
    /// A mode other than the one the head runs at.
    pub other_mode: bool,
    /// A transform other than none.
    pub turned: bool,
}

/// A configuration as it is being built, and once applied.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Asked {
    pub serial: u32,
    pub heads: Vec<HeadAsk>,
    used: bool,
}

type ConfigData = Arc<Mutex<Asked>>;

pub struct ConfigHead {
    config: ConfigData,
    index: usize,
    /// The properties set already, each of which may be set once.
    set: Mutex<u8>,
}

/// A configuration head's properties, as bits of `ConfigHead::set`. A mode
/// and a custom mode are the one property.
const SET_MODE: u8 = 1;
const SET_POSITION: u8 = 2;
const SET_TRANSFORM: u8 = 4;
const SET_SCALE: u8 = 8;
const SET_SYNC: u8 = 16;

/// Whether `a` and `b` are the same screen as a client was told of it:
/// everything sent once per head object. A head that isn't is finished and
/// introduced again.
fn same_screen(a: &HeadInfo, b: &HeadInfo) -> bool {
    (
        &a.name,
        &a.description,
        &a.make,
        &a.model,
        &a.serial,
        a.size_mm,
        a.mode,
    ) == (
        &b.name,
        &b.description,
        &b.make,
        &b.model,
        &b.serial,
        b.size_mm,
        b.mode,
    )
}

/// A head's or a mode's object knows which head it is.
pub struct HeadData(String);
pub struct ModeData(String);

/// How a configuration is answered when it isn't applied.
#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    /// Made from heads that have changed since.
    Cancelled,
    Failed(String),
}

/// What to apply: each head on or off, and the scales asked for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Change {
    pub wanted: Vec<(String, bool)>,
    pub scales: Vec<(String, f64)>,
}

/// Whether `asked` may be applied to `screens`, as the heads were shown at
/// `serial`.
pub fn decide(screens: &Screens, serial: u32, asked: &Asked) -> Result<Change, Answer> {
    if asked.serial != serial || asked.heads.iter().any(|h| screens.head(&h.name).is_none()) {
        return Err(Answer::Cancelled);
    }
    let mut change = Change::default();
    for ask in &asked.heads {
        if ask.other_mode {
            return Err(Answer::Failed(format!("{}: only its own mode", ask.name)));
        }
        if ask.turned {
            return Err(Answer::Failed(format!(
                "{}: screens aren't turned",
                ask.name
            )));
        }
        if let Some(asked) = ask.scale {
            let Some(scale) = sc_heads::scale(asked) else {
                return Err(Answer::Failed(format!("{}: no scale {asked}", ask.name)));
            };
            change.scales.push((ask.name.clone(), scale));
        }
        change.wanted.push((ask.name.clone(), ask.enabled));
    }
    screens
        .check(&change.wanted)
        .map_err(|refused: Refused| Answer::Failed(refused.to_string()))?;
    Ok(change)
}

/// A configuration that may be applied, to be answered once it has been.
pub struct Accepted {
    config: ZwlrOutputConfigurationV1,
    pub change: Change,
}

impl Accepted {
    pub fn succeeded(self) {
        self.config.succeeded();
    }

    pub fn failed(self) {
        self.config.failed();
    }
}

impl OutputManagement {
    pub fn new(dh: &DisplayHandle) -> Self {
        dh.create_global::<State, ZwlrOutputManagerV1, ()>(VERSION, ());
        OutputManagement::default()
    }

    /// Shows every client the heads as they are now, if that has changed.
    fn publish(&mut self, dh: &DisplayHandle, heads: Vec<HeadInfo>) {
        if heads == self.heads {
            return;
        }
        self.serial = self.serial.wrapping_add(1);
        let before = std::mem::replace(&mut self.heads, heads);
        for bound in &mut self.managers {
            sync(dh, bound, &before, &self.heads);
            bound.manager.done(self.serial);
        }
    }
}

/// Brings one client's heads from `before` to `now`.
fn sync(dh: &DisplayHandle, bound: &mut Bound, before: &[HeadInfo], now: &[HeadInfo]) {
    // Another screen on the same connector, or a new mode, is a new head.
    let stays = |name: &str| {
        let was = before.iter().find(|h| h.name == name);
        match now.iter().find(|h| h.name == name) {
            Some(is) => was.is_none_or(|was| same_screen(was, is)),
            None => false,
        }
    };
    bound.released.retain(|name| stays(name));
    bound.heads.retain(|(name, head, mode)| {
        let stays = stays(name);
        if !stays {
            if let Some(mode) = mode {
                mode.finished();
            }
            head.finished();
        }
        stays
    });
    for info in now {
        if bound.released.contains(&info.name) {
            continue;
        }
        match bound.heads.iter().find(|(name, ..)| *name == info.name) {
            Some((_, head, mode)) => {
                if before.iter().find(|h| h.name == info.name) != Some(info) {
                    send_state(head, mode.as_ref(), info);
                }
            }
            None => {
                if let Some(made) = introduce(dh, &bound.manager, info) {
                    bound.heads.push(made);
                }
            }
        }
    }
}

/// A head the client hasn't been told of: made, and described in full.
fn introduce(
    dh: &DisplayHandle,
    manager: &ZwlrOutputManagerV1,
    info: &HeadInfo,
) -> Option<(String, ZwlrOutputHeadV1, Option<ZwlrOutputModeV1>)> {
    let client = manager.client()?;
    let version = manager.version();
    let data = HeadData(info.name.clone());
    let head = client
        .create_resource::<ZwlrOutputHeadV1, _, State>(dh, version, data)
        .ok()?;
    manager.head(&head);
    head.name(info.name.clone());
    head.description(info.description.clone());
    if info.size_mm.0 > 0 && info.size_mm.1 > 0 {
        head.physical_size(info.size_mm.0, info.size_mm.1);
    }
    let mode = info.mode.and_then(|m| {
        let data = ModeData(info.name.clone());
        let mode = client
            .create_resource::<ZwlrOutputModeV1, _, State>(dh, version.min(MODE_VERSION), data)
            .ok()?;
        head.mode(&mode);
        mode.size(m.w, m.h);
        if m.refresh > 0 {
            mode.refresh(m.refresh);
        }
        mode.preferred();
        Some(mode)
    });
    if version >= 2 {
        head.make(info.make.clone());
        head.model(info.model.clone());
        head.serial_number(info.serial.clone());
    }
    send_state(&head, mode.as_ref(), info);
    Some((info.name.clone(), head, mode))
}

/// What can change about a head.
fn send_state(head: &ZwlrOutputHeadV1, mode: Option<&ZwlrOutputModeV1>, info: &HeadInfo) {
    head.enabled(i32::from(info.enabled));
    if !info.enabled {
        return;
    }
    if let Some(mode) = mode {
        head.current_mode(mode);
    }
    // Mirrored: every head is at the origin, upright.
    head.position(0, 0);
    head.transform(Transform::Normal);
    head.scale(info.scale);
    if head.version() >= 4 {
        head.adaptive_sync(zwlr_output_head_v1::AdaptiveSyncState::Disabled);
    }
}

impl State {
    /// The heads as the protocol shows them: every connected screen, on or
    /// off, at the scale it has or would have as main.
    pub(crate) fn head_infos(&self) -> Vec<HeadInfo> {
        self.screens
            .heads()
            .iter()
            .map(|head| HeadInfo {
                name: head.name.clone(),
                description: head.description(),
                make: head.make.clone(),
                model: head.model.clone(),
                serial: head.serial.clone(),
                size_mm: head.size_mm,
                mode: head.mode,
                enabled: self.screens.is_lit(&head.name),
                scale: self.scale_of(head),
            })
            .collect()
    }

    /// The scale `head` has: the one remembered for it, else `[main] dpi`.
    pub(crate) fn scale_of(&self, head: &sc_heads::Head) -> f64 {
        sc_heads::scale_for(head, &self.model.scales, self.default_scale)
    }

    /// The main screen's scale: what apps are to be told.
    pub(crate) fn main_scale(&self) -> f64 {
        self.screens
            .main()
            .map_or(self.default_scale, |head| self.scale_of(head))
    }

    /// Tells every client of the heads as they are now.
    pub(crate) fn publish_heads(&mut self) {
        let heads = self.head_infos();
        let dh = self.dh.clone();
        self.output_management.publish(&dh, heads);
    }

    /// Remembers each screen's scale, by what it is, in `state.toml`.
    pub(crate) fn remember_scales(&mut self, scales: &[(String, f64)]) {
        let mut changed = false;
        for (name, scale) in scales {
            let Some(key) = self.screens.head(name).map(sc_heads::Head::key) else {
                continue;
            };
            changed |= self.model.scales.insert(key, *scale) != Some(*scale);
        }
        if changed {
            let path = sc_shell_model::persist::state_path();
            if let Err(e) = sc_shell_model::persist::save(&self.model, &path) {
                warn!(%e, "could not save the screens' scales");
            }
        }
    }

    /// The configurations clients have applied since last asked: those
    /// that can't be are answered here, and the rest handed back for the
    /// backend to apply and answer.
    pub(crate) fn take_output_configs(&mut self) -> Vec<Accepted> {
        let pending = std::mem::take(&mut self.output_management.pending);
        let serial = self.output_management.serial;
        let mut accepted = Vec::new();
        for (config, asked) in pending {
            match decide(&self.screens, serial, &asked) {
                Ok(change) => accepted.push(Accepted { config, change }),
                Err(Answer::Cancelled) => config.cancelled(),
                Err(Answer::Failed(why)) => {
                    info!(why, "output configuration refused");
                    config.failed();
                }
            }
        }
        accepted
    }
}

/// The one head a nested springchick has: its window.
pub const NESTED: &str = "WL-1";

impl State {
    /// A nested springchick's window as its one head, at the scale
    /// remembered for it.
    pub(crate) fn nested_head(&mut self, size: (i32, i32)) {
        let window = sc_heads::Head {
            name: NESTED.into(),
            builtin: false,
            make: "springchick".into(),
            model: "nested".into(),
            serial: String::new(),
            mode: Some(Mode {
                w: size.0,
                h: size.1,
                refresh: 60_000,
            }),
            size_mm: (0, 0),
        };
        self.screens.connect(vec![window]);
        let scale = self.main_scale();
        if scale != self.base_dpi {
            self.set_base_scale(scale);
        }
        self.publish_heads();
    }

    /// Nested, there is nothing to switch: only a scale is applied.
    pub(crate) fn apply_nested_output_configs(&mut self) {
        let accepted = self.take_output_configs();
        if accepted.is_empty() {
            return;
        }
        for config in accepted {
            // Checked: it can't leave the one head off.
            let _ = self.screens.apply(&config.change.wanted);
            self.remember_scales(&config.change.scales);
            let scale = self.main_scale();
            if scale != self.base_dpi {
                info!(scale, "scale of the nested head");
                self.set_base_scale(scale);
            }
            config.succeeded();
        }
        self.publish_heads();
    }
}

impl GlobalDispatch<ZwlrOutputManagerV1, ()> for State {
    fn bind(
        state: &mut Self,
        dh: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrOutputManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        let manager = data_init.init(resource, ());
        let mut bound = Bound {
            manager,
            heads: Vec::new(),
            released: Vec::new(),
        };
        let om = &mut state.output_management;
        sync(dh, &mut bound, &[], &om.heads);
        bound.manager.done(om.serial);
        om.managers.push(bound);
    }

    fn can_view(client: Client, _global_data: &()) -> bool {
        client.get_data::<ClientState>().is_some_and(|c| c.trusted)
    }
}

impl Dispatch<ZwlrOutputManagerV1, ()> for State {
    fn request(
        state: &mut Self,
        _client: &Client,
        resource: &ZwlrOutputManagerV1,
        request: zwlr_output_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            zwlr_output_manager_v1::Request::CreateConfiguration { id, serial } => {
                let asked = Asked {
                    serial,
                    ..Asked::default()
                };
                data_init.init(id, Arc::new(Mutex::new(asked)));
            }
            zwlr_output_manager_v1::Request::Stop => {
                resource.finished();
                state
                    .output_management
                    .managers
                    .retain(|b| &b.manager != resource);
            }
            _ => {}
        }
    }

    fn destroyed(state: &mut Self, _client: ClientId, resource: &ZwlrOutputManagerV1, _: &()) {
        state
            .output_management
            .managers
            .retain(|b| &b.manager != resource);
    }
}

impl Dispatch<ZwlrOutputHeadV1, HeadData> for State {
    fn request(
        state: &mut Self,
        _client: &Client,
        resource: &ZwlrOutputHeadV1,
        request: zwlr_output_head_v1::Request,
        _data: &HeadData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        if let zwlr_output_head_v1::Request::Release = request {
            for bound in &mut state.output_management.managers {
                let released = bound.heads.iter().find(|(_, h, _)| h == resource);
                if let Some((name, ..)) = released {
                    bound.released.push(name.clone());
                }
            }
            forget_head(state, resource);
        }
    }

    fn destroyed(state: &mut Self, _client: ClientId, resource: &ZwlrOutputHeadV1, _: &HeadData) {
        forget_head(state, resource);
    }
}

fn forget_head(state: &mut State, head: &ZwlrOutputHeadV1) {
    for bound in &mut state.output_management.managers {
        bound.heads.retain(|(_, h, _)| h != head);
    }
}

impl Dispatch<ZwlrOutputModeV1, ModeData> for State {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &ZwlrOutputModeV1,
        _request: zwlr_output_mode_v1::Request,
        _data: &ModeData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        // Release is the only request, and a destructor.
    }
}

impl Dispatch<ZwlrOutputConfigurationV1, ConfigData> for State {
    fn request(
        state: &mut Self,
        _client: &Client,
        resource: &ZwlrOutputConfigurationV1,
        request: zwlr_output_configuration_v1::Request,
        data: &ConfigData,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        use zwlr_output_configuration_v1::{Error, Request};
        let mut asked = data.lock().unwrap_or_else(|p| p.into_inner());
        let used = asked.used;
        let mut add = |head: &ZwlrOutputHeadV1, enabled: bool| -> Option<usize> {
            let name = head.data::<HeadData>()?.0.clone();
            if asked.heads.iter().any(|h| h.name == name) {
                resource.post_error(Error::AlreadyConfiguredHead, format!("{name} twice"));
                return None;
            }
            asked.heads.push(HeadAsk {
                name,
                enabled,
                scale: None,
                other_mode: false,
                turned: false,
            });
            Some(asked.heads.len() - 1)
        };
        match request {
            _ if used && !matches!(request, Request::Destroy) => {
                resource.post_error(Error::AlreadyUsed, "already applied or tested");
            }
            Request::EnableHead { id, head } => {
                let index = add(&head, true).unwrap_or(usize::MAX);
                let config = Arc::clone(data);
                let set = Mutex::new(0);
                data_init.init(id, ConfigHead { config, index, set });
            }
            Request::DisableHead { head } => {
                add(&head, false);
            }
            Request::Apply | Request::Test => {
                asked.used = true;
                // Made from heads shown before a hotplug: cancelled, before
                // the heads it couldn't have named count against it.
                if asked.serial != state.output_management.serial {
                    resource.cancelled();
                    return;
                }
                let shown = &state.output_management.heads;
                let missing = shown
                    .iter()
                    .find(|h| !asked.heads.iter().any(|a| a.name == h.name));
                if let Some(head) = missing {
                    let why = format!("{} is in no configuration", head.name);
                    resource.post_error(Error::UnconfiguredHead, why);
                    return;
                }
                if matches!(request, Request::Test) {
                    let serial = state.output_management.serial;
                    match decide(&state.screens, serial, &asked) {
                        Ok(_) => resource.succeeded(),
                        Err(Answer::Cancelled) => resource.cancelled(),
                        Err(Answer::Failed(_)) => resource.failed(),
                    }
                    return;
                }
                let asked = asked.clone();
                state
                    .output_management
                    .pending
                    .push((resource.clone(), asked));
                // The backend's loop applies it; make sure it turns.
                state.needs_render = true;
            }
            Request::Destroy => {}
            _ => {}
        }
    }
}

impl Dispatch<ZwlrOutputConfigurationHeadV1, ConfigHead> for State {
    fn request(
        state: &mut Self,
        _client: &Client,
        resource: &ZwlrOutputConfigurationHeadV1,
        request: zwlr_output_configuration_head_v1::Request,
        data: &ConfigHead,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        use zwlr_output_configuration_head_v1::{Error, Request};
        let bit = match &request {
            Request::SetMode { .. } | Request::SetCustomMode { .. } => SET_MODE,
            Request::SetPosition { .. } => SET_POSITION,
            Request::SetTransform { .. } => SET_TRANSFORM,
            Request::SetScale { .. } => SET_SCALE,
            Request::SetAdaptiveSync { .. } => SET_SYNC,
            _ => 0,
        };
        {
            let mut set = data.set.lock().unwrap_or_else(|p| p.into_inner());
            if *set & bit != 0 {
                resource.post_error(Error::AlreadySet, "a property set twice");
                return;
            }
            *set |= bit;
        }
        let mut asked = data.config.lock().unwrap_or_else(|p| p.into_inner());
        let Some(ask) = asked.heads.get_mut(data.index) else {
            return;
        };
        let runs_at = state
            .output_management
            .heads
            .iter()
            .find(|h| h.name == ask.name)
            .and_then(|h| h.mode);
        match request {
            Request::SetMode { mode } => {
                if mode.data::<ModeData>().is_none_or(|m| m.0 != ask.name) {
                    resource.post_error(Error::InvalidMode, "not this head's mode");
                }
            }
            Request::SetCustomMode {
                width,
                height,
                refresh,
            } => {
                let same = runs_at.is_some_and(|m| {
                    (m.w, m.h) == (width, height)
                        && (refresh == 0 || (refresh - m.refresh).abs() < 500)
                });
                ask.other_mode |= !same;
            }
            Request::SetTransform { transform } => match transform {
                WEnum::Value(Transform::Normal) => {}
                WEnum::Value(_) => ask.turned = true,
                WEnum::Unknown(_) => {
                    resource.post_error(Error::InvalidTransform, "no such transform");
                }
            },
            Request::SetScale { scale } => {
                if scale <= 0.0 {
                    resource.post_error(Error::InvalidScale, "scale must be positive");
                } else {
                    ask.scale = Some(scale);
                }
            }
            // Mirrored, every head is at the origin; adaptive sync is the
            // backend's to decide.
            Request::SetPosition { .. } | Request::SetAdaptiveSync { .. } => {}
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_heads::Head;

    fn screens(names: &[&str]) -> Screens {
        let mut s = Screens::default();
        let heads = names
            .iter()
            .map(|n| Head {
                name: n.to_string(),
                builtin: sc_heads::is_builtin(n),
                ..Head::default()
            })
            .collect();
        s.connect(heads);
        s
    }

    fn ask(name: &str, enabled: bool) -> HeadAsk {
        HeadAsk {
            name: name.into(),
            enabled,
            scale: None,
            other_mode: false,
            turned: false,
        }
    }

    fn asked(serial: u32, heads: Vec<HeadAsk>) -> Asked {
        Asked {
            serial,
            heads,
            used: true,
        }
    }

    #[test]
    fn a_head_switched_off_with_another_on_is_applied() {
        let s = screens(&["eDP-1", "DP-3"]);
        let change = decide(
            &s,
            4,
            &asked(4, vec![ask("eDP-1", false), ask("DP-3", true)]),
        );
        assert_eq!(
            change,
            Ok(Change {
                wanted: vec![("eDP-1".into(), false), ("DP-3".into(), true)],
                scales: vec![],
            })
        );
    }

    #[test]
    fn every_head_off_is_refused() {
        let s = screens(&["eDP-1", "DP-3"]);
        let all_off = asked(1, vec![ask("eDP-1", false), ask("DP-3", false)]);
        assert!(matches!(decide(&s, 1, &all_off), Err(Answer::Failed(_))));
        let alone = screens(&["eDP-1"]);
        let off = asked(1, vec![ask("eDP-1", false)]);
        assert!(matches!(decide(&alone, 1, &off), Err(Answer::Failed(_))));
    }

    #[test]
    fn a_configuration_made_from_what_has_changed_since_is_cancelled() {
        let s = screens(&["eDP-1"]);
        let old = asked(3, vec![ask("eDP-1", true)]);
        assert_eq!(decide(&s, 4, &old), Err(Answer::Cancelled));
        // A head unplugged since.
        let gone = asked(4, vec![ask("eDP-1", true), ask("DP-3", true)]);
        assert_eq!(decide(&s, 4, &gone), Err(Answer::Cancelled));
    }

    #[test]
    fn a_scale_is_taken_in_steps_and_a_bad_one_fails() {
        let s = screens(&["eDP-1"]);
        let mut head = ask("eDP-1", true);
        head.scale = Some(1.2501);
        let change = decide(&s, 1, &asked(1, vec![head.clone()])).unwrap();
        assert_eq!(change.scales, [("eDP-1".to_string(), 1.25)]);
        head.scale = Some(40.0);
        assert!(matches!(
            decide(&s, 1, &asked(1, vec![head])),
            Err(Answer::Failed(_))
        ));
    }

    fn info(name: &str) -> HeadInfo {
        HeadInfo {
            name: name.into(),
            description: "LG 27UL850".into(),
            make: "LG".into(),
            model: "LG 27UL850".into(),
            serial: "1".into(),
            size_mm: (600, 340),
            mode: Some(Mode {
                w: 3840,
                h: 2160,
                refresh: 60_000,
            }),
            enabled: true,
            scale: 2.0,
        }
    }

    #[test]
    fn a_head_is_the_same_screen_while_only_its_state_changes() {
        let lg = info("DP-3");
        let off = HeadInfo {
            enabled: false,
            scale: 1.25,
            ..lg.clone()
        };
        assert!(same_screen(&lg, &off));
        // Another monitor on the connector, or a new mode, is a new head.
        let dell = HeadInfo {
            make: "Dell".into(),
            ..lg.clone()
        };
        assert!(!same_screen(&lg, &dell));
        let hd = HeadInfo {
            mode: Some(Mode {
                w: 1920,
                h: 1080,
                refresh: 60_000,
            }),
            ..lg.clone()
        };
        assert!(!same_screen(&lg, &hd));
    }

    #[test]
    fn other_modes_and_turned_screens_fail() {
        let s = screens(&["eDP-1"]);
        let mut head = ask("eDP-1", true);
        head.other_mode = true;
        assert!(decide(&s, 1, &asked(1, vec![head.clone()])).is_err());
        head.other_mode = false;
        head.turned = true;
        assert!(decide(&s, 1, &asked(1, vec![head])).is_err());
    }
}
