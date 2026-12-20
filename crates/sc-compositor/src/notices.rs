//! Notices, from sc-notices: the banner, and what the omnibar's notices
//! mode lists. What the shell itself has to say goes the same way:
//! [`State::say`].

use std::time::{Duration, Instant};

use sc_notices::{Client, Event, Item, Kind, Op, CRITICAL, DEFAULT_ACTION, LOW};
use sc_omnibar::{Mode, Notice};

use smithay::reexports::wayland_server::Resource;

use crate::state::State;

/// How long a banner stays, unless it is critical.
pub(crate) const BANNER_SHOWN: Duration = Duration::from_secs(5);
/// How long until sc-notices is looked for again, at first: a daemon that
/// starts late is found before its first banner. Doubles up to
/// [`RETRY_MOST`] while there is none, as another daemon may have the job.
const RETRY: Duration = Duration::from_secs(1);
const RETRY_MOST: Duration = Duration::from_secs(8);

#[derive(Default)]
pub(crate) struct NoticesState {
    client: Option<Client>,
    retry_at: Option<Instant>,
    retry_in: Option<Duration>,
    /// Newest first.
    items: Vec<Item>,
    pub banner: Option<Banner>,
    /// Screenshots and copies on their way in and out.
    pub kept: crate::kept::Kept,
}

/// What the shell says of its own. Every one is a banner.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Said {
    /// What was asked for happened: gone with its banner.
    Done(String),
    /// It did not, or nobody asked: kept in the ledger.
    News(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Banner {
    pub id: u32,
    pub since: Instant,
    /// Critical: it stays until it is opened or dismissed.
    pub sticky: bool,
}

impl Banner {
    /// What is left of its time, 1 to 0; a sticky one keeps it all.
    pub fn left(&self, now: Instant) -> f32 {
        if self.sticky {
            return 1.0;
        }
        let gone = now.saturating_duration_since(self.since).as_secs_f32();
        (1.0 - gone / BANNER_SHOWN.as_secs_f32()).clamp(0.0, 1.0)
    }
}

/// Whether a new notice drops in as a banner, and whether it stays.
pub(crate) fn banners(item: &Item, locked: bool, fullscreen: bool, omnibar: bool) -> Option<bool> {
    let critical = item.urgency >= CRITICAL;
    let shows = item.kind == Kind::Notification
        && item.urgency > LOW
        && !locked
        && !omnibar
        && (!fullscreen || critical);
    shows.then_some(critical)
}

/// Whether a new notice buzzes: any that is not low, unless the list it
/// lands in is open. Silent is feedbackd's profile, which it honours itself.
pub(crate) fn buzzes(item: &Item, listed: bool) -> bool {
    item.kind == Kind::Notification && item.urgency > LOW && !listed
}

/// The window a notice came from: its sender's, or the nearest of its
/// parents'; else its app's. One process or app may have several: the
/// focused one first.
pub(crate) fn source_window(
    item: &Item,
    windows: &[(u64, Option<u32>, String)],
    focused: Option<u64>,
) -> Option<u64> {
    let pick = |mine: &mut dyn Iterator<Item = u64>| {
        let mine: Vec<u64> = mine.collect();
        focused
            .filter(|f| mine.contains(f))
            .or(mine.first().copied())
    };
    let chain = item.pid.into_iter().chain(item.parents.iter().copied());
    for pid in chain {
        let mut mine = windows
            .iter()
            .filter(|(_, p, _)| *p == Some(pid))
            .map(|(id, ..)| *id);
        if let Some(id) = pick(&mut mine) {
            return Some(id);
        }
    }
    let app = item.app.as_deref()?;
    let mut mine = windows
        .iter()
        .filter(|(.., a)| a == app)
        .map(|(id, ..)| *id);
    pick(&mut mine)
}

impl State {
    /// Connects if it isn't, and takes what sc-notices sent. Called every
    /// loop turn: the read never blocks.
    pub(crate) fn poll_notices(&mut self) {
        let now = Instant::now();
        let n = &mut self.notices;
        if n.client.is_none() && n.retry_at.is_none_or(|at| now >= at) {
            match Client::connect() {
                Ok(c) => {
                    tracing::info!("connected to sc-notices");
                    n.client = Some(c);
                    n.retry_in = None;
                }
                Err(_) => {
                    let wait = n.retry_in.unwrap_or(RETRY);
                    n.retry_at = Some(now + wait);
                    n.retry_in = Some((wait * 2).min(RETRY_MOST));
                }
            }
        }
        let events = match n.client.as_mut().map(Client::events) {
            Some(Ok(events)) => events,
            Some(Err(_)) => {
                tracing::warn!("sc-notices went away");
                n.client = None;
                Vec::new()
            }
            None => Vec::new(),
        };
        let changed = !events.is_empty();
        for event in events {
            self.notice_event(event);
        }
        if let Some(b) = self.notices.banner {
            // A locked session shows none, and has none to press.
            let gone =
                b.left(now) <= 0.0 || !self.notices.has(b.id) || self.session_lock.is_locked();
            if gone {
                self.notices.banner = None;
                self.needs_render = true;
            }
        }
        if changed {
            self.refresh_notices();
        }
        self.poll_kept();
    }

    fn notice_event(&mut self, event: Event) {
        let items = &mut self.notices.items;
        match event {
            Event::Snapshot { items: all } => *items = all,
            Event::Added { item } => {
                items.retain(|i| i.id != item.id);
                items.insert(0, item.clone());
                let listed = self.omnibar.open && self.omnibar.model.mode() == Mode::Notices;
                if buzzes(&item, listed) {
                    if let Some(h) = &self.haptics {
                        h.trigger("message-new-instant");
                    }
                }
                let stays = banners(
                    &item,
                    self.session_lock.is_locked(),
                    self.foreground_is_fullscreen(),
                    self.omnibar.open,
                );
                if let Some(sticky) = stays {
                    tracing::info!(id = item.id, sticky, "notice banner");
                    self.needs_render = true;
                    self.notices.banner = Some(Banner {
                        id: item.id,
                        since: Instant::now(),
                        sticky,
                    });
                }
            }
            Event::Updated { item } => {
                if let Some(i) = items.iter_mut().find(|i| i.id == item.id) {
                    *i = item;
                }
            }
            Event::Removed { ids } => items.retain(|i| !ids.contains(&i.id)),
            Event::Data { .. } => {}
        }
    }

    /// The omnibar's list follows, and the bar's count.
    fn refresh_notices(&mut self) {
        let notices = self.notice_facts();
        let open = self.omnibar.open;
        self.omnibar
            .model
            .set_notices(notices, sc_env::unix_secs(), open);
        self.needs_render = true;
    }

    /// What the notices mode lists: transient ones only ever banner.
    pub(crate) fn notice_facts(&self) -> Vec<Notice> {
        let windows = self.notice_windows();
        let focused = self.workspaces.focused().map(|t| t as u64);
        self.notices
            .items
            .iter()
            .filter(|i| !i.transient)
            .map(|i| Notice {
                id: i.id,
                source: i.source.clone(),
                title: i.title.clone(),
                body: i.body.clone(),
                at: i.at,
                read: i.read,
                earlier: i.earlier,
                window: source_window(i, &windows, focused),
                app: i.app.clone().filter(|a| self.app_catalog.contains_key(a)),
                alt: alt_action(i).map(|(_, label)| label.to_string()),
                kind: match i.kind {
                    Kind::Notification => sc_omnibar::Source::Notification,
                    Kind::Screenshot => sc_omnibar::Source::Screenshot,
                    Kind::Clip => sc_omnibar::Source::Clip,
                },
                path: i.path.clone(),
                thumb: i.thumb,
            })
            .collect()
    }

    /// Every window, with its client's pid and its app.
    fn notice_windows(&self) -> Vec<(u64, Option<u32>, String)> {
        self.toplevels
            .iter()
            .enumerate()
            .filter_map(|(tid, slot)| {
                let tl = slot.as_ref()?;
                let pid = tl
                    .surface
                    .wl_surface()
                    .client()
                    .and_then(|c| c.get_credentials(&self.dh).ok())
                    .map(|c| c.pid as u32);
                Some((tid as u64, pid, tl.app_id.clone()))
            })
            .collect()
    }

    /// Whether there is anyone to take what [`Self::say`] says.
    pub(crate) fn can_say(&self) -> bool {
        self.notices.client.is_some()
    }

    pub(crate) fn say(&mut self, source: &str, said: Said) {
        let (title, transient) = match said {
            Said::Done(title) => (title, true),
            Said::News(title) => (title, false),
        };
        if self.notices.client.is_none() {
            tracing::warn!(source, title, "not said: no sc-notices");
            return;
        }
        let mut item =
            crate::kept::kept_item(Kind::Notification, source, title, String::new(), None);
        item.transient = transient;
        self.tell_notices(Op::Say {
            item: Box::new(item),
        });
    }

    fn tell_notices(&mut self, op: Op) {
        if let Some(c) = &mut self.notices.client {
            if c.send(&op).is_err() {
                self.notices.client = None;
            }
        }
    }

    /// Super+N: the banner's notice in the ledger, else the notices mode.
    pub(crate) fn open_notices(&mut self) {
        let Some(banner) = self.notices.banner.take() else {
            return self.toggle_omnibar_in(Mode::Notices);
        };
        if !(self.omnibar.open && self.omnibar.model.mode() == Mode::Notices) {
            self.toggle_omnibar_in(Mode::Notices);
        }
        self.omnibar.model.show_notice(banner.id);
        self.flush_seen();
        self.needs_render = true;
    }

    pub(crate) fn dismiss_banner(&mut self) {
        if self.notices.banner.take().is_some() {
            self.needs_render = true;
        }
    }

    /// The notices the cursor landed on are read.
    pub(crate) fn flush_seen(&mut self) {
        let ids = self.omnibar.model.take_seen();
        if !ids.is_empty() {
            self.tell_notices(Op::Read { ids });
        }
    }

    /// Every notice, screenshot and copy goes.
    pub(crate) fn clear_notices(&mut self) {
        self.notices.items.clear();
        self.tell_notices(Op::Clear);
        self.refresh_notices();
    }

    pub(crate) fn dismiss_notices(&mut self, ids: Vec<u32>) {
        self.notices.items.retain(|i| !ids.contains(&i.id));
        self.tell_notices(Op::Dismiss { ids });
    }

    /// Enter on a notice: its app hears (it stays, read), and its window
    /// comes up, or its app opens.
    pub(crate) fn run_notice(&mut self, id: u32, alt: bool) {
        let Some(item) = self.notices.items.iter().find(|i| i.id == id) else {
            return;
        };
        if item.kind != Kind::Notification {
            match (alt, item.path.clone()) {
                (false, _) => self.restore(id),
                (true, Some(path)) => self.open_kept_file(&path),
                (true, None) => {}
            }
            return;
        }
        let action = if alt {
            alt_action(item).map(|(key, _)| key.to_string())
        } else {
            None
        };
        if item.live && (!alt || action.is_some()) {
            self.tell_notices(Op::Open {
                id,
                action,
                keep: true,
            });
        }
        if alt {
            return;
        }
        let goes = self
            .notice_facts()
            .into_iter()
            .find(|n| n.id == id)
            .and_then(|n| n.goes());
        match goes {
            Some(sc_omnibar::Target::Window(w)) => self.raise_toplevel_centered(w as usize, true),
            Some(sc_omnibar::Target::App(app)) => {
                let (w, h) = self.output_size_f();
                self.spawn_instance(
                    &app,
                    crate::ui_state::ZoomOrigin::icon((w / 2.0, h / 2.0)),
                    sc_omnibar::Side::Right,
                );
            }
            _ => {}
        }
    }

    /// A click or a tap on the banner opens its notice.
    pub(crate) fn banner_press(&mut self, x: f32, y: f32) -> bool {
        if self.notices.banner.is_none() || self.omnibar.open || self.session_lock.is_locked() {
            return false;
        }
        let bar = crate::omnibar_draw::bar_height(self.omnibar_form(), self.dpi as f32);
        let area = self.omnibar_area();
        if x < area.x || y < area.y || y >= area.y + bar {
            return false;
        }
        self.open_notices();
        true
    }

    /// The banner, as the omnibar's sheet draws it.
    pub(crate) fn banner_view(&self, now: Instant) -> Option<crate::omnibar::BannerView> {
        let b = self.notices.banner?;
        let item = self.notices.items.iter().find(|i| i.id == b.id)?;
        Some(crate::omnibar::BannerView {
            source: item.source.clone(),
            title: item.title.clone(),
            body: item.body.lines().collect::<Vec<_>>().join(" "),
            left: b.left(now),
        })
    }

    /// A notice's text on one line, if it has any.
    pub(crate) fn notice_body(&self, id: u32) -> Option<String> {
        let item = self.notices.items.iter().find(|i| i.id == id)?;
        let body = item.body.lines().collect::<Vec<_>>().join(" ");
        (!body.is_empty()).then_some(body)
    }

    pub(crate) fn banner_moving(&self) -> bool {
        self.notices.banner.is_some_and(|b| !b.sticky)
    }
}

impl NoticesState {
    fn has(&self, id: u32) -> bool {
        self.items.iter().any(|i| i.id == id)
    }
}

/// The first action besides the default, while its app can hear it.
fn alt_action(item: &Item) -> Option<(&str, &str)> {
    item.live
        .then(|| {
            item.actions
                .iter()
                .find(|(key, _)| key != DEFAULT_ACTION)
                .map(|(k, l)| (k.as_str(), l.as_str()))
        })
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(urgency: u8) -> Item {
        Item {
            id: 1,
            kind: Kind::Notification,
            source: "foot".into(),
            app: Some("foot".into()),
            icon: String::new(),
            title: "t".into(),
            body: String::new(),
            actions: Vec::new(),
            urgency,
            transient: false,
            pid: Some(40),
            parents: vec![30, 20],
            at: 0,
            read: false,
            live: true,
            earlier: false,
            path: None,
            thumb: false,
        }
    }

    #[test]
    fn a_banner_waits_for_the_lock_the_omnibar_and_fullscreen() {
        let normal = item(sc_notices::NORMAL);
        assert_eq!(banners(&normal, false, false, false), Some(false));
        assert_eq!(banners(&normal, true, false, false), None);
        assert_eq!(banners(&normal, false, false, true), None);
        assert_eq!(banners(&normal, false, true, false), None);
        assert_eq!(banners(&item(LOW), false, false, false), None);
        assert_eq!(banners(&item(CRITICAL), false, true, false), Some(true));
    }

    #[test]
    fn a_notice_buzzes_unless_it_is_low_or_its_list_is_open() {
        assert!(buzzes(&item(sc_notices::NORMAL), false));
        assert!(buzzes(&item(CRITICAL), false));
        assert!(!buzzes(&item(LOW), false));
        assert!(!buzzes(&item(sc_notices::NORMAL), true));
        let mut shot = item(sc_notices::NORMAL);
        shot.kind = Kind::Screenshot;
        assert!(!buzzes(&shot, false));
    }

    #[test]
    fn a_banner_runs_down_unless_it_is_critical() {
        let t0 = Instant::now();
        let b = Banner {
            id: 1,
            since: t0,
            sticky: false,
        };
        assert_eq!(b.left(t0), 1.0);
        assert_eq!(b.left(t0 + BANNER_SHOWN), 0.0);
        let sticky = Banner { sticky: true, ..b };
        assert_eq!(sticky.left(t0 + BANNER_SHOWN * 2), 1.0);
    }

    #[test]
    fn the_window_is_the_nearest_parent_with_one() {
        let windows = vec![
            (1, Some(20), "foot".to_string()),
            (2, Some(30), "foot".to_string()),
        ];
        assert_eq!(source_window(&item(1), &windows, None), Some(2));
    }

    #[test]
    fn of_one_process_windows_it_is_the_focused_one() {
        let windows = vec![
            (1, Some(30), "foot".to_string()),
            (2, Some(30), "foot".to_string()),
            (3, Some(20), "foot".to_string()),
        ];
        assert_eq!(source_window(&item(1), &windows, Some(2)), Some(2));
        assert_eq!(source_window(&item(1), &windows, Some(3)), Some(1));
        assert_eq!(source_window(&item(1), &windows, None), Some(1));
    }

    #[test]
    fn without_a_process_match_it_is_the_apps_focused_window() {
        let windows = vec![
            (1, Some(5), "foot".to_string()),
            (2, Some(6), "foot".to_string()),
        ];
        assert_eq!(source_window(&item(1), &windows, Some(2)), Some(2));
        assert_eq!(source_window(&item(1), &windows, Some(9)), Some(1));
        let mut other = item(1);
        other.app = Some("signal".into());
        assert_eq!(source_window(&other, &windows, None), None);
    }
}
