//! Which screens are on, and which one is main. springchick mirrors: every
//! screen that is on shows the same picture, and the main one is the one
//! whose size and scale apps see. This holds the rules for both, with no
//! DRM or Wayland in it, so the compositor and the Displays tool agree:
//!
//! - A new screen comes on at once.
//! - With the built-in screen on, it is main; otherwise the first screen
//!   that is on, in connector order, is.
//! - With the lid closed the built-in screen is off, and comes back as it
//!   was when the lid opens.
//! - No setup leaves every screen off. Unplugging the only screen that is
//!   on brings the built-in one back.
//!
//! A screen's scale is remembered by what its EDID says it is
//! ([`Head::key`]), so it comes back on replug and at start.

#![forbid(unsafe_code)]

pub mod edid;

use std::collections::{BTreeMap, BTreeSet};

/// The scales a screen may be given. A client is only ever told a multiple
/// of 1/120, and past these a desktop is unusable either way.
pub const MIN_SCALE: f64 = 0.5;
pub const MAX_SCALE: f64 = 4.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mode {
    pub w: i32,
    pub h: i32,
    /// Millihertz.
    pub refresh: i32,
}

/// A connected screen.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Head {
    /// The connector's name: `eDP-1`, `DP-3`.
    pub name: String,
    pub builtin: bool,
    pub make: String,
    pub model: String,
    pub serial: String,
    /// The mode it runs at when on: its preferred one.
    pub mode: Option<Mode>,
    /// Millimetres, `(0, 0)` when not known.
    pub size_mm: (i32, i32),
}

/// The connectors of panels built into the computer.
pub fn is_builtin(connector: &str) -> bool {
    ["eDP", "LVDS", "DSI"]
        .iter()
        .any(|kind| connector.starts_with(&format!("{kind}-")))
}

impl Head {
    /// What its scale is remembered by: make, model and serial.
    pub fn key(&self) -> String {
        format!("{}|{}|{}", self.make, self.model, self.serial)
    }

    /// How a person would name it: `LG 27UL850`.
    pub fn description(&self) -> String {
        match (self.make.as_str(), self.model.as_str()) {
            (_, "") => self.make.clone(),
            ("", model) => model.to_string(),
            // EDIDs often repeat the maker in the name.
            (make, model) if model.starts_with(make) => model.to_string(),
            (make, model) => format!("{make} {model}"),
        }
    }
}

/// Of screens that are on, the main one: the built-in, else the first.
pub fn main_of<'a, I>(lit: I) -> Option<&'a Head>
where
    I: IntoIterator<Item = &'a Head>,
{
    let lit: Vec<&Head> = lit.into_iter().collect();
    lit.iter()
        .find(|h| h.builtin)
        .or_else(|| lit.first())
        .copied()
}

/// Why a setup was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refused {
    /// It would leave no screen on.
    NoneOn,
    /// It names a screen that isn't connected.
    Unknown(String),
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::NoneOn => f.write_str("it would leave no screen on"),
            Refused::Unknown(name) => write!(f, "no screen {name} is connected"),
        }
    }
}

/// The screen that was on alone went, and another was switched on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rescued {
    pub gone: String,
    pub back: String,
}

/// The connected screens, which of them are switched off, and the lid.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Screens {
    /// The built-in first, then in connector order.
    heads: Vec<Head>,
    /// Switched off by choice. A screen is on unless it is here.
    off: BTreeSet<String>,
    lid_closed: bool,
    /// The one screen on because what was chosen wouldn't light: shown,
    /// and no one's choice. Anything chosen after puts it aside.
    fallback: Option<String>,
}

impl Screens {
    pub fn heads(&self) -> &[Head] {
        &self.heads
    }

    pub fn head(&self, name: &str) -> Option<&Head> {
        self.heads.iter().find(|h| h.name == name)
    }

    pub fn lid_closed(&self) -> bool {
        self.lid_closed
    }

    /// Off because the lid is closed over it.
    pub fn lidded(&self, head: &Head) -> bool {
        head.builtin && self.lid_closed
    }

    /// The screens that are on, with what the lid hides taken out. Should
    /// that be all of them, the first that can be seen stays on, and the
    /// built-in one with no other.
    pub fn lit(&self) -> Vec<&Head> {
        if let Some(head) = self.fallback.as_deref().and_then(|name| self.head(name)) {
            return vec![head];
        }
        let chosen: Vec<&Head> = self
            .heads
            .iter()
            .filter(|h| !self.off.contains(&h.name) && !self.lidded(h))
            .collect();
        if !chosen.is_empty() {
            return chosen;
        }
        let seen = self.heads.iter().find(|h| !self.lidded(h));
        seen.or(self.heads.first()).into_iter().collect()
    }

    pub fn is_lit(&self, name: &str) -> bool {
        self.lit().iter().any(|h| h.name == name)
    }

    pub fn main(&self) -> Option<&Head> {
        main_of(self.lit())
    }

    /// The screens connected now, as the connectors say. A new one comes on.
    /// When the one screen on has gone, the built-in comes back, or the
    /// first there is.
    /// What was chosen wouldn't light, and `name` alone is on instead,
    /// until something else is chosen, plugged in or the lid moves.
    pub fn fall_back(&mut self, name: &str) {
        self.fallback = Some(name.to_string());
    }

    pub fn connect(&mut self, mut heads: Vec<Head>) -> Option<Rescued> {
        self.fallback = None;
        let was: Vec<String> = self.lit().iter().map(|h| h.name.clone()).collect();
        // Stable: connector order within each kind.
        heads.sort_by_key(|h| !h.builtin);
        self.off
            .retain(|name| heads.iter().any(|h| &h.name == name));
        self.heads = heads;
        let chosen = self
            .heads
            .iter()
            .any(|h| !self.off.contains(&h.name) && !self.lidded(h));
        if chosen || self.heads.is_empty() {
            return None;
        }
        let gone = was.iter().find(|name| self.head(name).is_none())?.clone();
        let back = self
            .heads
            .iter()
            .find(|h| h.builtin)
            .or(self.heads.first())?
            .name
            .clone();
        // Under a closed lid it stays on all the same: see `lit`.
        self.off.remove(&back);
        Some(Rescued { gone, back })
    }

    /// The lid closed or opened. What was chosen before is kept, so opening
    /// it brings back the same setup.
    pub fn set_lid(&mut self, closed: bool) -> bool {
        self.fallback = None;
        let changed = self.lid_closed != closed;
        self.lid_closed = closed;
        changed
    }

    /// Whether `wanted`, each screen by name and whether it is to be on,
    /// may be applied. A screen left out keeps what it has.
    pub fn check(&self, wanted: &[(String, bool)]) -> Result<(), Refused> {
        if let Some((name, _)) = wanted.iter().find(|(n, _)| self.head(n).is_none()) {
            return Err(Refused::Unknown(name.clone()));
        }
        let on = |head: &Head| match wanted.iter().find(|(n, _)| *n == head.name) {
            Some((_, on)) => *on,
            None => !self.off.contains(&head.name),
        };
        if !self.heads.iter().any(|h| on(h) && !self.lidded(h)) {
            return Err(Refused::NoneOn);
        }
        Ok(())
    }

    /// Applies `wanted`, as [`Screens::check`] allows. The built-in under a
    /// closed lid is shown off, so a client that hands back what it was
    /// shown asks for it off: that is no choice, and it comes back as it
    /// was when the lid opens.
    pub fn apply(&mut self, wanted: &[(String, bool)]) -> Result<(), Refused> {
        self.check(wanted)?;
        self.fallback = None;
        for (name, on) in wanted {
            let lidded = self.head(name).is_some_and(|h| self.lidded(h));
            if *on {
                self.off.remove(name);
            } else if !lidded {
                self.off.insert(name.clone());
            }
        }
        Ok(())
    }
}

/// A scale that may be set: in range, and a multiple of 1/120 as clients
/// are told it.
pub fn scale(asked: f64) -> Option<f64> {
    (asked.is_finite() && (MIN_SCALE..=MAX_SCALE).contains(&asked))
        .then(|| (asked * 120.0).round() / 120.0)
}

/// The scale for `head`: the one remembered for it, else `default`.
pub fn scale_for(head: &Head, remembered: &BTreeMap<String, f64>, default: f64) -> f64 {
    remembered
        .get(&head.key())
        .copied()
        .and_then(scale)
        .unwrap_or(default)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn head(name: &str) -> Head {
        Head {
            name: name.into(),
            builtin: is_builtin(name),
            make: "LG".into(),
            model: format!("model {name}"),
            serial: "1".into(),
            mode: Some(Mode {
                w: 1920,
                h: 1080,
                refresh: 60_000,
            }),
            size_mm: (600, 340),
        }
    }

    fn screens(names: &[&str]) -> Screens {
        let mut s = Screens::default();
        s.connect(names.iter().map(|n| head(n)).collect());
        s
    }

    fn lit(s: &Screens) -> Vec<&str> {
        s.lit().iter().map(|h| h.name.as_str()).collect()
    }

    fn main(s: &Screens) -> Option<&str> {
        s.main().map(|h| h.name.as_str())
    }

    fn want(pairs: &[(&str, bool)]) -> Vec<(String, bool)> {
        pairs.iter().map(|(n, on)| (n.to_string(), *on)).collect()
    }

    #[test]
    fn built_in_panels_are_known_by_their_connector() {
        assert!(is_builtin("eDP-1") && is_builtin("DSI-1") && is_builtin("LVDS-1"));
        assert!(!is_builtin("DP-3") && !is_builtin("HDMI-A-1") && !is_builtin("Virtual-1"));
    }

    #[test]
    fn every_screen_comes_on_and_the_built_in_is_main_with_both() {
        let s = screens(&["DP-3", "eDP-1"]);
        assert_eq!(lit(&s), ["eDP-1", "DP-3"]);
        assert_eq!(main(&s), Some("eDP-1"));
    }

    #[test]
    fn on_a_desktop_the_first_connector_is_main() {
        let s = screens(&["DP-1", "HDMI-A-1"]);
        assert_eq!(main(&s), Some("DP-1"));
    }

    #[test]
    fn only_one_makes_it_main() {
        let mut s = screens(&["eDP-1", "DP-3"]);
        s.apply(&want(&[("eDP-1", false), ("DP-3", true)])).unwrap();
        assert_eq!(lit(&s), ["DP-3"]);
        assert_eq!(main(&s), Some("DP-3"));
        s.apply(&want(&[("eDP-1", true)])).unwrap();
        assert_eq!(main(&s), Some("eDP-1"));
    }

    #[test]
    fn a_setup_with_nothing_on_or_a_stranger_is_refused() {
        let mut s = screens(&["eDP-1", "DP-3"]);
        let off = want(&[("eDP-1", false), ("DP-3", false)]);
        assert_eq!(s.apply(&off), Err(Refused::NoneOn));
        assert_eq!(lit(&s), ["eDP-1", "DP-3"]);
        assert_eq!(
            s.check(&want(&[("DP-9", true)])),
            Err(Refused::Unknown("DP-9".into()))
        );
        // One left out keeps what it has: off with the other on is fine.
        s.apply(&want(&[("DP-3", false)])).unwrap();
        assert_eq!(s.check(&want(&[("eDP-1", false)])), Err(Refused::NoneOn));
    }

    #[test]
    fn a_new_monitor_mirrors_at_once() {
        let mut s = screens(&["eDP-1"]);
        assert_eq!(s.connect(vec![head("eDP-1"), head("DP-3")]), None);
        assert_eq!(lit(&s), ["eDP-1", "DP-3"]);
    }

    #[test]
    fn unplugging_the_only_screen_on_brings_the_built_in_back() {
        let mut s = screens(&["eDP-1", "DP-3"]);
        s.apply(&want(&[("eDP-1", false)])).unwrap();
        let rescued = s.connect(vec![head("eDP-1")]);
        assert_eq!(
            rescued,
            Some(Rescued {
                gone: "DP-3".into(),
                back: "eDP-1".into()
            })
        );
        assert_eq!(lit(&s), ["eDP-1"]);
        // Plugged in again, it mirrors, and the built-in stays on.
        s.connect(vec![head("eDP-1"), head("DP-3")]);
        assert_eq!(lit(&s), ["eDP-1", "DP-3"]);
    }

    #[test]
    fn unplugging_a_mirror_rescues_nothing() {
        let mut s = screens(&["eDP-1", "DP-3"]);
        assert_eq!(s.connect(vec![head("eDP-1")]), None);
    }

    #[test]
    fn a_desktop_falls_back_to_its_first_connector() {
        let mut s = screens(&["DP-1", "HDMI-A-1"]);
        s.apply(&want(&[("DP-1", false)])).unwrap();
        let rescued = s.connect(vec![head("DP-1")]).unwrap();
        assert_eq!(rescued.back, "DP-1");
        assert_eq!(lit(&s), ["DP-1"]);
    }

    #[test]
    fn the_lid_takes_the_built_in_off_and_gives_it_back() {
        let mut s = screens(&["eDP-1", "DP-3"]);
        assert!(s.set_lid(true));
        assert_eq!(lit(&s), ["DP-3"]);
        assert_eq!(main(&s), Some("DP-3"));
        assert!(s.lidded(s.head("eDP-1").unwrap()));
        assert!(!s.set_lid(true));
        s.set_lid(false);
        assert_eq!(lit(&s), ["eDP-1", "DP-3"]);
        assert_eq!(main(&s), Some("eDP-1"));
    }

    #[test]
    fn closing_the_lid_on_the_only_screen_chosen_lights_the_monitor() {
        let mut s = screens(&["eDP-1", "DP-3"]);
        s.apply(&want(&[("DP-3", false)])).unwrap();
        s.set_lid(true);
        assert_eq!(lit(&s), ["DP-3"]);
        // And opening it gives back what was chosen.
        s.set_lid(false);
        assert_eq!(lit(&s), ["eDP-1"]);
        // A laptop alone with its lid shut keeps its panel: logind decides.
        let mut alone = screens(&["eDP-1"]);
        alone.set_lid(true);
        assert_eq!(lit(&alone), ["eDP-1"]);
    }

    #[test]
    fn a_setup_applied_under_a_closed_lid_doesn_t_switch_the_built_in_off() {
        let mut s = screens(&["eDP-1", "DP-3"]);
        s.set_lid(true);
        // What a client was shown, handed back: the built-in off.
        s.apply(&want(&[("eDP-1", false), ("DP-3", true)])).unwrap();
        assert_eq!(lit(&s), ["DP-3"]);
        s.set_lid(false);
        assert_eq!(lit(&s), ["eDP-1", "DP-3"]);
        // Switched off before the lid closed, it stays off after.
        s.apply(&want(&[("eDP-1", false)])).unwrap();
        s.set_lid(true);
        s.apply(&want(&[("eDP-1", false), ("DP-3", true)])).unwrap();
        s.set_lid(false);
        assert_eq!(lit(&s), ["DP-3"]);
        // And switched on under the lid, it is on when the lid opens.
        s.set_lid(true);
        s.apply(&want(&[("eDP-1", true), ("DP-3", true)])).unwrap();
        s.set_lid(false);
        assert_eq!(lit(&s), ["eDP-1", "DP-3"]);
    }

    #[test]
    fn a_fallback_is_shown_and_never_taken_for_a_choice() {
        let mut s = screens(&["eDP-1", "DP-3"]);
        s.set_lid(true);
        // The monitor won't light: the built-in under the lid stands in.
        s.fall_back("eDP-1");
        assert_eq!(lit(&s), ["eDP-1"]);
        assert_eq!(main(&s), Some("eDP-1"));
        // Choosing again puts it aside, with nothing recorded as off.
        s.apply(&want(&[("DP-3", true)])).unwrap();
        assert_eq!(lit(&s), ["DP-3"]);
        s.set_lid(false);
        assert_eq!(lit(&s), ["eDP-1", "DP-3"]);
        // And so does a hotplug.
        s.fall_back("DP-3");
        assert_eq!(lit(&s), ["DP-3"]);
        s.connect(vec![head("eDP-1"), head("DP-3")]);
        assert_eq!(lit(&s), ["eDP-1", "DP-3"]);
    }

    #[test]
    fn under_a_closed_lid_the_built_in_can_t_be_all_that_is_on() {
        let mut s = screens(&["eDP-1", "DP-3"]);
        s.set_lid(true);
        let only_builtin = want(&[("eDP-1", true), ("DP-3", false)]);
        assert_eq!(s.check(&only_builtin), Err(Refused::NoneOn));
    }

    #[test]
    fn unplugging_the_monitor_under_a_closed_lid_opens_the_way_for_the_built_in() {
        let mut s = screens(&["eDP-1", "DP-3"]);
        s.set_lid(true);
        s.apply(&want(&[("eDP-1", false)])).unwrap();
        let rescued = s.connect(vec![head("eDP-1")]).unwrap();
        assert_eq!(rescued.back, "eDP-1");
        assert_eq!(lit(&s), ["eDP-1"]);
    }

    #[test]
    fn scales_are_in_range_and_in_steps_clients_can_be_told() {
        assert_eq!(scale(1.25), Some(1.25));
        assert_eq!(scale(1.2501), Some(1.25));
        assert_eq!(scale(0.0), None);
        assert_eq!(scale(-1.0), None);
        assert_eq!(scale(f64::NAN), None);
        assert_eq!(scale(9.0), None);
    }

    #[test]
    fn a_screen_s_scale_is_remembered_by_what_it_is() {
        let lg = head("DP-3");
        assert_eq!(lg.key(), "LG|model DP-3|1");
        let mut remembered = BTreeMap::new();
        assert_eq!(scale_for(&lg, &remembered, 3.0), 3.0);
        remembered.insert(lg.key(), 1.25);
        assert_eq!(scale_for(&lg, &remembered, 3.0), 1.25);
        // On another connector it is the same screen.
        let moved = Head {
            name: "HDMI-A-1".into(),
            ..lg.clone()
        };
        assert_eq!(scale_for(&moved, &remembered, 3.0), 1.25);
        // A file edited by hand to something unusable is ignored.
        remembered.insert(lg.key(), 0.0);
        assert_eq!(scale_for(&lg, &remembered, 3.0), 3.0);
    }

    #[test]
    fn a_screen_is_named_by_its_maker_and_model() {
        let mut h = head("DP-3");
        h.model = "27UL850".into();
        assert_eq!(h.description(), "LG 27UL850");
        h.model = "LG 27UL850".into();
        assert_eq!(h.description(), "LG 27UL850");
        h.make.clear();
        assert_eq!(h.description(), "LG 27UL850");
    }
}
