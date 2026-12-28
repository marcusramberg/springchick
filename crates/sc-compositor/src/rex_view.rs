//! What is drawn of the Rex sessions: a workspace's mark on the rail, its
//! heading, and the screens of a machine that is not answering.

use std::time::{Duration, Instant};

use sc_layout::Rect;
use sc_rex::link;
use sc_rex::sessions::{Attached, HERE};
use smithay::input::keyboard::keysyms as ks;

use crate::columns::Mark;
use crate::state::State;
use crate::ui_state::{self, ToplevelId};

/// How long a block that refused a key shakes, and how far, logical px.
const SHAKE: Duration = Duration::from_millis(260);
const SHAKE_REACH: f32 = 3.0;

/// One breath of a dot that is in progress.
const BREATH: Duration = Duration::from_millis(1600);

/// What a frame draws of the sessions in view, physical px.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RexView {
    /// The blocks of a workspace whose machine is not answering: they keep
    /// their last screen, dimmed.
    pub stale: Vec<Rect>,
    pub notice: Option<Notice>,
    /// What the notice is centred in.
    pub area: Rect,
}

/// Over a workspace whose machine is not answering.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Notice {
    Reconnecting { host: String, secs: u64 },
    Offline { host: String, since: String },
}

/// A refusing block's offset, in shake reaches; `None` once it is still.
fn shake_offset(since: Duration) -> Option<f32> {
    let t = since.as_secs_f32() / SHAKE.as_secs_f32();
    (t < 1.0).then(|| -(t * std::f32::consts::TAU).sin())
}

/// A breathing dot's opacity: full, down to 0.4, and back.
fn breath(since: Duration) -> f32 {
    let t = since.as_secs_f32() / BREATH.as_secs_f32();
    0.7 + 0.3 * (t * std::f32::consts::TAU).cos()
}

impl State {
    pub(crate) fn rex_state(&self, id: &str, session: &Attached, now: Instant) -> link::State {
        let attaching = self.rex_coming().any(|(s, _)| s == id);
        self.rex.attached.state(session, attaching, now)
    }

    /// The session workspace `row` is, while it is attached.
    pub(crate) fn rex_at(&self, row: usize) -> Option<(&str, &Attached)> {
        let id = self.workspaces.session_at(row)?;
        Some((id, self.rex.attached.get(id)?))
    }

    /// The session behind a window whose screen is its server's.
    fn rex_behind(&self, id: ToplevelId) -> Option<(&str, &Attached)> {
        let shown = self.rex_windows.get(&id).filter(|s| s.kind.portable())?;
        Some((&shown.session, self.rex.attached.get(&shown.session)?))
    }

    /// Each workspace's mark on the rail, for the ones that are sessions.
    pub(crate) fn rex_marks(&self, now: Instant) -> Vec<Option<Mark>> {
        let mark = |row| {
            let (id, session) = self.rex_at(row)?;
            let state = self.rex_state(id, session, now);
            Some(Mark {
                remote: session.host != HERE,
                cut: state.cut(),
                tone: state.tone(),
            })
        };
        let rows = 0..self.workspaces.layout().0.len();
        rows.map(mark).collect()
    }

    /// What a phone's recents say of workspace `row` when it is a session's:
    /// its name, then where it runs and how its link is.
    pub(crate) fn rex_heading(
        &self,
        row: usize,
        now: Instant,
    ) -> Option<(String, String, Option<link::Tone>)> {
        let (id, session) = self.rex_at(row)?;
        let state = self.rex_state(id, session, now);
        let remote = session.host != HERE;
        let host = if remote { &session.host } else { "here" };
        let says = state.says(remote, self.rex.attached.heard(session));
        let meta: Vec<&str> = ["rex", host, &says]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect();
        Some((session.name.clone(), meta.join(" · "), state.tone()))
    }

    /// The machine of each workspace that is a remote session.
    pub(crate) fn rex_remote_hosts(&self) -> Vec<Option<String>> {
        let host = |row| {
            let (_, session) = self.rex_at(row)?;
            (session.host != HERE).then(|| session.host.clone())
        };
        let rows = 0..self.workspaces.layout().0.len();
        rows.map(host).collect()
    }

    /// How opaque a breathing dot is now.
    pub(crate) fn rex_breath(&self, now: Instant) -> f32 {
        static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        breath(now.saturating_duration_since(*EPOCH.get_or_init(|| now)))
    }

    /// Something of a session is moving on its own: a dot breathes, a block
    /// shakes.
    pub(crate) fn rex_animating(&self, now: Instant) -> bool {
        let shaking = |(_, at): &(ToplevelId, Instant)| now.saturating_duration_since(*at) < SHAKE;
        self.rex.shake.as_ref().is_some_and(shaking)
            || self.rex.pages.waiting()
            || self.rex.marked.iter().flatten().any(Mark::breathes)
    }

    /// Has window `id` say no.
    pub(crate) fn shake(&mut self, id: ToplevelId) {
        self.rex.shake = Some((id, Instant::now()));
        self.needs_render = true;
    }

    /// How far right of its place a window that says no is drawn, physical
    /// px.
    pub(crate) fn rex_shake(&self, id: ToplevelId, now: Instant) -> f32 {
        let since = |(_, at): &(ToplevelId, Instant)| now.saturating_duration_since(*at);
        let shaking = self.rex.shake.as_ref().filter(|(t, _)| *t == id);
        shaking
            .and_then(|s| shake_offset(since(s)))
            .map_or(0.0, |reach| reach * SHAKE_REACH * self.dpi as f32)
    }

    /// True for a key the focused block must not get: its machine is not
    /// answering, and a key sent late lands on a screen nobody saw. The
    /// block shakes instead. A placeholder gets none, and Enter opens the app
    /// again that was there.
    pub(crate) fn rex_refuses_key(&mut self, keysym: u32) -> bool {
        let elsewhere = self.session_lock.is_locked() || self.layers.keyboard_focus().is_some();
        let front = ui_state::keyboard_focus(&self.ui).filter(|_| !elsewhere);
        let Some(id) = front else {
            return false;
        };
        if self.is_placeholder(id) {
            let enter = matches!(keysym, ks::KEY_Return | ks::KEY_KP_Enter);
            if !enter || !self.reopen_app(id) {
                self.shake(id);
            }
            return true;
        }
        let now = Instant::now();
        let cut = self
            .rex_behind(id)
            .is_some_and(|(session, about)| self.rex_state(session, about, now).cut());
        if cut {
            self.shake(id);
        }
        cut
    }

    /// What this frame draws of the sessions in view; `None` with nothing.
    pub(crate) fn rex_view(&self, now: Instant) -> Option<RexView> {
        if self.rex.attached.is_empty() {
            return None;
        }
        let mut view = RexView {
            stale: Vec::new(),
            notice: None,
            area: self.columns_area(self.layers.usable(self.dpi)),
        };
        for &(id, rect) in &self.columns {
            let Some((session, about)) = self.rex_behind(id) else {
                continue;
            };
            let state = self.rex_state(session, about, now);
            if state.cut() {
                view.stale.push(rect);
                let host = about.host.clone();
                view.notice = Some(match state {
                    link::State::Reconnecting { secs } => Notice::Reconnecting { host, secs },
                    _ => Notice::Offline {
                        host,
                        since: self.rex.attached.heard(about).to_owned(),
                    },
                });
            }
        }
        (!view.stale.is_empty()).then_some(view)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_key_shakes_the_block_and_leaves_it_in_place() {
        assert_eq!(shake_offset(Duration::ZERO), Some(-0.0));
        let quarter = shake_offset(SHAKE / 4).unwrap();
        assert!((quarter + 1.0).abs() < 1e-3, "left first: {quarter}");
        let three = shake_offset(SHAKE * 3 / 4).unwrap();
        assert!((three - 1.0).abs() < 1e-3, "then right: {three}");
        assert_eq!(shake_offset(SHAKE), None);
    }

    #[test]
    fn a_breath_goes_down_to_less_than_half_and_back() {
        assert!((breath(Duration::ZERO) - 1.0).abs() < 1e-3);
        assert!((breath(BREATH / 2) - 0.4).abs() < 1e-3);
        assert!((breath(BREATH) - 1.0).abs() < 1e-3);
    }
}
