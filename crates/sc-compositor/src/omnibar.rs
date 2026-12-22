//! The omnibar: [`sc_omnibar`]'s model, fed this session's facts and run
//! against it. Drawn by `skia_gl::draw_omnibar_overlay`.

use std::time::{Duration, Instant};

use sc_omnibar::{
    App, Diagram, Facts, Finger, Form, Key, Mode, Note, Omnibar, Outcome, Press, Side, Target,
    Text, Window,
};
use sc_shell_model::eff;
use smithay::backend::input::TouchSlot;
use smithay::input::keyboard::{keysyms as ks, Keysym, ModifiersState};

use crate::state::State;
use crate::ui_state::{ToplevelId, ZoomOrigin};

/// How long the sheet takes to drop in or lift away.
const SLIDE: Duration = Duration::from_millis(180);

#[derive(Debug, Default)]
pub(crate) struct OmnibarState {
    pub model: Omnibar,
    pub open: bool,
    changed: Option<Instant>,
    blank: bool,
    /// A blank screen opened it, unused since: it goes with the blank.
    unasked: bool,
    /// Names given to workspaces, the latest first.
    used: Vec<String>,
    /// A finger down on a row of a phone's sheet.
    finger: Option<Resting>,
    /// The mode a phone's foot names on Home, which a tap opens the sheet in.
    pub rest: Mode,
}

#[derive(Debug)]
struct Resting {
    finger: Finger,
    slot: TouchSlot,
    since: Instant,
    /// Where it came down, and where it is.
    from: (f32, f32),
    at: (f32, f32),
}

/// How many names given before rename suggests.
const USED: usize = 8;

impl OmnibarState {
    /// 0 is hidden above the screen, 1 is fully down.
    pub fn shown(&self, now: Instant) -> f32 {
        let t = self.changed.map_or(1.0, |at| {
            now.saturating_duration_since(at).as_secs_f32() / SLIDE.as_secs_f32()
        });
        let eased = sc_anim::ease_out_cubic(t);
        if self.open {
            eased
        } else {
            1.0 - eased
        }
    }

    pub fn is_active(&self, now: Instant) -> bool {
        self.open || self.shown(now) > 0.0
    }

    /// True the moment the screen turns blank, not while it stays blank,
    /// so the omnibar opens once and Escape keeps it closed.
    pub fn turned_blank(&mut self, blank: bool) -> bool {
        let turned = blank && !self.blank;
        self.blank = blank;
        turned
    }

    /// A sheet the blank screen opened, not used since, on a screen that
    /// is blank no more.
    pub fn outstayed(&self) -> bool {
        self.unasked && !self.blank
    }

    /// Asked for or used: it is the user's now, wherever they go.
    pub fn claim(&mut self) {
        self.unasked = false;
    }

    /// A finger rests on an app's row: its hold is a timer, which needs frames.
    pub fn finger_waits(&self) -> bool {
        self.finger.as_ref().is_some_and(|r| r.finger.waits())
    }

    pub fn is_moving(&self, now: Instant) -> bool {
        self.changed
            .is_some_and(|at| now.saturating_duration_since(at) < SLIDE)
    }
}

/// What the renderer needs for one frame; owned, so the draw borrows nothing.
#[derive(Clone, Debug)]
pub(crate) struct OmnibarView {
    pub shown: f32,
    pub form: Form,
    /// What the sheet drops into, in physical px.
    pub area: sc_layout::Rect,
    /// The focused workspace, counted from 1, and how many there are.
    pub session: (usize, usize),
    /// The focused workspace's name; empty when it has none.
    pub name: String,
    pub mode: &'static str,
    pub placeholder: &'static str,
    pub field: String,
    pub caret: usize,
    /// All of the field is selected.
    pub selected: bool,
    pub rows: Vec<ViewRow>,
    pub ledger: Option<Ledger>,
    /// What an empty list says, and the ledger beside it.
    pub empty: (&'static str, &'static str),
    /// Unread notices, at the bar's right end.
    pub unread: usize,
    /// A notice dropped in while the sheet is up.
    pub banner: Option<BannerView>,
}

/// A new notice, as the bar on its own.
#[derive(Clone, Debug)]
pub(crate) struct BannerView {
    pub source: String,
    pub title: String,
    pub body: String,
    /// Its time left, 1 to 0: the hairline under it.
    pub left: f32,
}

#[derive(Clone, Debug)]
pub(crate) struct ViewRow {
    pub group: Option<String>,
    pub name: String,
    pub hits: Vec<usize>,
    pub meta: String,
    /// A notice's text under its title, where no ledger shows it: a phone.
    pub sub: Option<String>,
    pub on: bool,
    pub unread: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct Ledger {
    pub text: Option<Text>,
    /// A PNG under the text, once fetched.
    pub thumb: Option<std::sync::Arc<Vec<u8>>>,
    pub diagram: Option<Diagram>,
    pub note: Option<Note>,
    pub hints: Vec<(&'static str, String)>,
}

impl State {
    pub(crate) fn toggle_omnibar(&mut self) {
        self.toggle_omnibar_in(Mode::Launch);
    }

    /// Opens the sheet in `mode`, switches an open one to it, or closes it
    /// when it is already there.
    pub(crate) fn toggle_omnibar_in(&mut self, mode: Mode) {
        self.omnibar.claim();
        if !self.omnibar.open {
            self.close_drawer();
            // The sheet opens on the last search's answer and takes the new
            // one when it lands (`rex_news`).
            self.rex_search();
            let facts = self.omnibar_facts();
            let shift = self.keyboard.modifier_state().shift;
            self.omnibar.model.open(facts, mode, shift);
            self.omnibar.open = true;
            self.omnibar.changed = Some(Instant::now());
            self.fit_omnibar();
        } else if self.omnibar.model.mode() == mode {
            self.close_omnibar();
        } else {
            self.omnibar.model.switch(mode);
        }
        self.flush_seen();
        self.needs_render = true;
    }

    /// An empty workspace on a wide output is a blank screen: open on it.
    /// A binding that leaves the workspace leaves the sheet up, so one that
    /// opened this way and was not used closes again there.
    pub(crate) fn omnibar_on_blank(&mut self) {
        let blank = self.on_bare_home()
            && self.workspaces.focused().is_none()
            && !self.session_lock.is_locked();
        if self.omnibar.turned_blank(blank) && !self.omnibar.open {
            self.toggle_omnibar();
            self.omnibar.unasked = true;
        } else if self.omnibar.outstayed() {
            self.close_omnibar();
        }
    }

    /// While open every press is the omnibar's: a row runs, the rest of the
    /// sheet stays, and anywhere else (the rail included) closes it without
    /// reaching beneath, but for a workspace's dot and a phone's keyboard.
    /// A phone's row waits for its `finger` to lift ([`Finger`]).
    pub(crate) fn omnibar_press(&mut self, x: f32, y: f32, finger: Option<TouchSlot>) -> bool {
        if self.banner_press(x, y) {
            return true;
        }
        if !self.omnibar.open {
            return false;
        }
        let scale = self.dpi as f32;
        let form = self.omnibar_form();
        let area = self.omnibar_area();
        let height = crate::omnibar_draw::height(form, area, scale);
        if x < area.x || y < area.y || y >= area.y + height {
            if form.under_layers() && self.layers.hit_test(x, y, self.dpi).is_some() {
                return false;
            }
            self.close_omnibar();
            return self.rail_dot_at(x, y).is_none();
        }
        self.omnibar.claim();
        let m = &self.omnibar.model;
        let shown = m.visible();
        let firsts = m.firsts().skip(shown.start).take(shown.len());
        let row = form.row_at(firsts, x - area.x, y - area.y, area.w, scale);
        let Some(row) = row.map(|i| shown.start + i) else {
            return true;
        };
        if !self.omnibar.model.select(row) {
            return true;
        }
        self.flush_seen();
        match finger.filter(|_| form.holds()) {
            Some(slot) => {
                let app = self.omnibar.model.app_at(row).map(str::to_string);
                self.omnibar.finger = Some(Resting {
                    finger: Finger::down(row, app),
                    slot,
                    since: Instant::now(),
                    from: (x, y),
                    at: (x, y),
                });
                self.needs_render = true;
            }
            None => self.omnibar_nav(Key::Enter),
        }
        true
    }

    /// True for the finger that came down on a row: its moves are the sheet's.
    pub(crate) fn omnibar_finger_moved(&mut self, x: f32, y: f32, slot: TouchSlot) -> bool {
        let Some(r) = self.omnibar.finger.as_mut().filter(|r| r.slot == slot) else {
            return false;
        };
        r.at = (x, y);
        let far = sc_input::home::exceeds_icon_hold_slop(x - r.from.0, y - r.from.1);
        r.finger.moved(far);
        true
    }

    /// True for the finger that came down on a row, which runs unless it strayed.
    pub(crate) fn omnibar_finger_up(&mut self, slot: TouchSlot) -> bool {
        if self.omnibar.finger.as_ref().is_none_or(|r| r.slot != slot) {
            return false;
        }
        let row = self.omnibar.finger.take().and_then(|r| r.finger.up());
        if self.omnibar.open && row.is_some_and(|row| self.omnibar.model.select(row)) {
            self.flush_seen();
            self.omnibar_nav(Key::Enter);
        }
        true
    }

    pub(crate) fn omnibar_finger_cancelled(&mut self) {
        self.omnibar.finger = None;
    }

    /// Each frame: an app's row held long enough leaves the sheet under the
    /// finger, as an icon to drag onto Home.
    pub(crate) fn omnibar_hold(&mut self) {
        let hold = Duration::from_millis(crate::arrange::HOLD_MS as u64);
        let Some(r) = &self.omnibar.finger else {
            return;
        };
        let Some(app) = r.finger.held(r.since.elapsed(), hold) else {
            return;
        };
        let (app, at, slot) = (app.to_string(), r.at, r.slot);
        self.omnibar.finger = None;
        self.close_omnibar();
        self.lift_from_search(app, Some(at), Some(slot));
    }

    /// The open sheet and the rows on it, where they are drawn, for the
    /// control socket.
    pub(crate) fn sheet_rows(&self) -> Option<Vec<crate::debug_input::SheetRow>> {
        use crate::debug_input::SheetRow;
        if !self.omnibar.open {
            return None;
        }
        let scale = self.dpi as f32;
        let form = self.omnibar_form();
        let area = self.omnibar_area();
        let width = area.w;
        let rect = |y, w, h| sc_layout::Rect {
            x: area.x,
            y: area.y + y,
            w,
            h,
        };
        let m = &self.omnibar.model;
        let shown = m.visible();
        let mut rows = vec![SheetRow {
            rect: rect(0.0, width, crate::omnibar_draw::height(form, area, scale)),
            on: false,
            kind: m.mode().word(),
            name: m.field.text().to_string(),
        }];
        let firsts = m.firsts().skip(shown.start).take(shown.len());
        let tops = form.row_tops(firsts, scale);
        let body = crate::omnibar_draw::bar_height(form, scale);
        for (i, top) in shown.clone().zip(tops) {
            rows.push(SheetRow {
                rect: rect(body + top, form.list_width(width), form.line() * scale),
                on: i == m.selected(),
                kind: m.rows()[i].kind.word(),
                name: m.rows()[i].name.clone(),
            });
        }
        Some(rows)
    }

    /// Narrow where there is no rail: a phone, however it is held.
    pub(crate) fn omnibar_form(&self) -> Form {
        if self.columns_mode() {
            Form::Wide
        } else {
            Form::Narrow
        }
    }

    /// What the sheet drops into: beside the rail, or on a phone between
    /// the bar's strip and the keyboard or the pill's band.
    pub(crate) fn omnibar_area(&self) -> sc_layout::Rect {
        let (w, h) = self.output_size_f();
        let left = self.omnibar_left();
        let all = sc_layout::Rect {
            x: left,
            y: 0.0,
            w: w - left,
            h,
        };
        let usable = self.layers.usable(self.dpi);
        self.omnibar_form()
            .area(all, usable, sc_layout::bar_rect(w, h).y)
    }

    /// Whether the shell asks for the on-screen keyboard: for its open
    /// sheet, or for a drawer that waits for a password.
    pub(crate) fn wants_keyboard(&self) -> bool {
        (self.omnibar.open || self.drawer.asks_typing())
            && self.omnibar_form().wants_keyboard(self.hw_keyboard)
    }

    /// The list holds what the sheet has height for: fewer rows above a keyboard.
    pub(crate) fn fit_omnibar(&mut self) {
        if !self.omnibar.open {
            return;
        }
        let height = self.omnibar_area().h / self.dpi as f32;
        let before = self.omnibar.model.visible();
        let room = self.omnibar_form().room(height);
        self.omnibar.model.set_room(room);
        if self.omnibar.model.visible() != before {
            self.needs_render = true;
        }
    }

    /// Where the sheet starts: right of the rail when it is shown.
    pub(crate) fn omnibar_left(&self) -> f32 {
        self.rail_column().map_or(0.0, |r| r.w)
    }

    pub(crate) fn close_omnibar(&mut self) {
        self.omnibar.claim();
        self.omnibar.finger = None;
        if self.omnibar.open {
            self.omnibar.open = false;
            self.omnibar.changed = Some(Instant::now());
            self.needs_render = true;
        }
    }

    /// The focused window, as an open sheet is told it: the switcher's
    /// view counts. `None` with the sheet closed.
    pub(crate) fn omnibar_focus(&mut self) -> Option<ToplevelId> {
        if !self.omnibar.open {
            return None;
        }
        self.pull_switcher_view();
        self.workspaces.focused()
    }

    /// The workspaces changed under an open sheet (a binding it stays up
    /// for, or its own reorder): it takes the facts again. `follow` when
    /// the focus moved and the overview's cursor is to go with it.
    pub(crate) fn refresh_omnibar(&mut self, follow: bool) {
        if !self.omnibar.open {
            return;
        }
        // A binding in the switcher has only told the switcher so far.
        self.pull_switcher_view();
        let facts = self.omnibar_facts();
        self.omnibar.model.set_facts(facts, follow);
        self.flush_seen();
        self.needs_render = true;
    }

    pub(crate) fn omnibar_facts(&self) -> Facts {
        let now = sc_env::unix_secs();
        let apps = self
            .app_catalog
            .values()
            .map(|e| App {
                id: e.id.clone(),
                name: e.name.clone(),
                frecency: self
                    .model
                    .frecency
                    .apps
                    .get(&e.id)
                    .map_or(0.0, |s| eff(s, now)),
            })
            .collect();
        let (rows, current) = self.workspaces.layout();
        let mut windows = Vec::new();
        for (workspace, row) in rows.iter().enumerate() {
            for (column, &tid) in row.iter().enumerate() {
                let Some(Some(tl)) = self.toplevels.get(tid) else {
                    continue;
                };
                let mut title = self.toplevel_title(tid);
                if title.is_empty() {
                    title = self
                        .app_catalog
                        .get(&tl.app_id)
                        .map_or_else(|| tl.app_id.clone(), |e| e.name.clone());
                }
                windows.push(Window {
                    id: tid as u64,
                    title,
                    app_id: tl.app_id.clone(),
                    workspace,
                    column,
                    width: self.workspaces.width(tid),
                });
            }
        }
        let focused = self.workspaces.focused();
        Facts {
            apps,
            windows,
            workspaces: rows.len(),
            workspace: current,
            focused: focused.map(|t| t as u64),
            row_focus: self.workspaces.focuses(),
            new_width: crate::workspaces::DEFAULT_WIDTH,
            next_width: focused.map(|t| self.workspaces.next_width(t)),
            names: self.workspaces.names(),
            locked: self.workspaces.locks(),
            rows: self.workspaces.ids().into_iter().map(|r| r.0).collect(),
            used: self.omnibar.used.clone(),
            notices: self.notice_facts(),
            now,
            sessions: self.rex_sessions(),
            hosts: self.rex_hosts(),
            keys: self.keys.hints.clone(),
            web: self.web_blocks(),
            drawers: self.drawer.rows(),
        }
    }

    /// Every key while the omnibar is open lands here instead of a client.
    pub(crate) fn omnibar_key(&mut self, sym: Keysym, mods: &ModifiersState) {
        if let Some(key) = nav_key(sym, mods.ctrl, mods.shift) {
            return self.omnibar_nav(key);
        }
        let field = &mut self.omnibar.model.field;
        let edited = match (mods.ctrl, sym.raw()) {
            (true, ks::KEY_w) => field.delete_word(),
            (true, ks::KEY_u) => field.clear(),
            (true, ks::KEY_a) => {
                field.home();
                false
            }
            (true, ks::KEY_e) => {
                field.end();
                false
            }
            // On a window in the overview it names the workspace; anywhere
            // else it is the step down it always was.
            (true, ks::KEY_n) => {
                if !self.omnibar.model.rename_here() {
                    return self.omnibar_nav(Key::Down);
                }
                false
            }
            (_, ks::KEY_BackSpace) => field.backspace(),
            (_, ks::KEY_Delete) => field.delete(),
            (_, ks::KEY_Left) => {
                field.left();
                false
            }
            (_, ks::KEY_Right) => {
                field.right();
                false
            }
            (_, ks::KEY_Home) => {
                field.home();
                false
            }
            (_, ks::KEY_End) => {
                field.end();
                false
            }
            (false, _) if !mods.alt => match sym.key_char() {
                Some(c) => {
                    field.insert(c.encode_utf8(&mut [0; 4]));
                    true
                }
                None => false,
            },
            _ => false,
        };
        if edited {
            self.omnibar.claim();
            self.omnibar.model.edited();
        }
        self.flush_seen();
        self.needs_render = true;
    }

    /// Every key event while the omnibar is open, the bindings' too, with
    /// the key if it went down. Holding Shift opens a new window left of
    /// yours and the map shows it; [`Omnibar::shift_key`] says when not.
    pub(crate) fn omnibar_shift(&mut self, mods: &ModifiersState, pressed: Option<Keysym>) {
        let press = pressed.map(|sym| shift_press(sym, mods.logo));
        if self.omnibar.model.shift_key(mods.shift, press) {
            self.needs_render = true;
        }
    }

    fn omnibar_nav(&mut self, key: Key) {
        self.omnibar.claim();
        self.needs_render = true;
        let outcome = self.omnibar.model.key(key);
        self.flush_seen();
        match outcome {
            None => {}
            Some(Outcome::Close) => self.close_omnibar(),
            Some(Outcome::Dismiss(ids)) => self.dismiss_notices(ids),
            Some(Outcome::Move { window, dy }) => {
                self.move_workspace_of(window as usize, dy);
                self.refresh_omnibar(false);
            }
            Some(Outcome::Run(Target::AddHost(entry))) => self.add_host_here(&entry),
            Some(Outcome::Run(Target::ForgetHost(entry))) => self.forget_host_here(&entry),
            Some(Outcome::Run(target)) => {
                let side = self.omnibar.model.side();
                let raises = self.omnibar_form().raises();
                self.close_omnibar();
                self.run_omnibar(target, side, raises);
            }
        }
    }

    /// `side` is where a new window opens; `raises` brings an app's own
    /// window back instead.
    fn run_omnibar(&mut self, target: Target, side: Side, raises: bool) {
        match target {
            Target::App(id) => {
                let (w, h) = self.output_size_f();
                let origin = ZoomOrigin::icon((w / 2.0, h / 2.0));
                if raises {
                    self.launch_or_raise(&id, origin);
                } else {
                    self.spawn_instance(&id, origin, side);
                }
            }
            Target::Url(url) => self.open_url(&url, side),
            Target::Page(url) => {
                if let Err(why) = self.rex_page(&url, None) {
                    let said = crate::notices::Said::News(format!("no page · {why}"));
                    self.say("rex", said);
                }
            }
            Target::Window(id) => self.raise_toplevel_centered(id as usize, true),
            Target::Workspace(row) => self.workspace_go(row),
            Target::Mode(m) => self.toggle_omnibar_in(m),
            Target::Action(action) => crate::keybinds::run_action(self, action),
            Target::Detach => {
                if let Some(session) = self.session_in_view() {
                    self.detach_session(&session);
                }
            }
            Target::End => {
                if let Some(session) = self.session_in_view() {
                    self.end_session(&session);
                }
            }
            Target::Rename(name) => {
                // By its id: its number may have changed under the sheet.
                // Once it is gone, where its windows went.
                let model = &self.omnibar.model;
                let row = model.renaming_row().map(crate::workspaces::RowId);
                let windows: Vec<usize> = model
                    .renaming_windows()
                    .into_iter()
                    .map(|w| w as usize)
                    .collect();
                let ws = row
                    .and_then(|r| self.workspaces.index_of(r))
                    .or_else(|| self.workspaces.row_of_any(&windows));
                if let Some(ws) = ws {
                    self.rename_workspace(ws, &name);
                }
            }
            Target::Notice { id, alt } => self.run_notice(id, alt),
            Target::Notices(_) => {}
            Target::Attach(id) => self.attach_session(&id),
            Target::NewSession(key) => self.rex_start_on(&key),
            Target::Web { block, port } => {
                if let Err(why) = self.open_web(&block, port) {
                    let said = format!("Can't open it as web: {why}");
                    self.say("web", crate::notices::Said::News(said));
                }
            }
            Target::AddHost(entry) => self.add_host_here(&entry),
            Target::ForgetHost(entry) => self.forget_host_here(&entry),
        }
    }

    /// The sheet stays: the host's row shows it being asked.
    fn add_host_here(&mut self, entry: &str) {
        if let Err(why) = self.rex_add_host(entry) {
            self.say("rex", crate::notices::Said::News(why));
        }
    }

    fn forget_host_here(&mut self, entry: &str) {
        if let Err(why) = self.rex_forget_host(entry) {
            self.say("rex", crate::notices::Said::News(why));
        }
    }

    /// The screenshot to take of this frame. One asked for as the sheet
    /// closes, its own `screenshot` row's too, waits for the sheet to lift
    /// away rather than be in it.
    pub(crate) fn screenshot_due(
        &mut self,
        prep: &crate::FramePrep,
    ) -> Option<crate::screenshot::Pending> {
        let lifting = prep.omnibar_view.as_ref().is_some_and(|v| v.shown > 0.0);
        if lifting && !self.omnibar.open && self.screenshot_pending.is_some() {
            self.needs_render = true;
            return None;
        }
        self.screenshot_pending.take()
    }

    pub(crate) fn rename_workspace(&mut self, ws: usize, name: &str) {
        self.workspaces.rename_at(ws, name);
        self.rex_relabel(ws, name);
        let name = name.trim();
        if !name.is_empty() {
            let used = &mut self.omnibar.used;
            used.retain(|n| !n.eq_ignore_ascii_case(name));
            used.insert(0, name.to_string());
            used.truncate(USED);
        }
    }

    /// The sheet, or a banner on its own while the sheet is away.
    pub(crate) fn omnibar_view(&self, now: Instant) -> Option<OmnibarView> {
        let banner = self.banner_view(now);
        if !self.omnibar.is_active(now) && banner.is_none() {
            return None;
        }
        let m = &self.omnibar.model;
        // A banner on its own shows where you are now, not where the sheet
        // last opened.
        let (session, name) = if self.omnibar.is_active(now) {
            let f = m.facts();
            (m.session(), f.name(f.workspace).to_string())
        } else {
            let (rows, current) = self.workspaces.layout();
            let names = self.workspaces.names();
            (
                (current + 1, rows.len().max(1)),
                names.get(current).cloned().unwrap_or_default(),
            )
        };
        let sel = m.selected();
        let shown = m.visible();
        let form = self.omnibar_form();
        let body = |target: &sc_omnibar::Target| match target {
            sc_omnibar::Target::Notice { id, .. } if form == Form::Narrow => self.notice_body(*id),
            _ => None,
        };
        let view_rows = m
            .rows()
            .iter()
            .zip(m.firsts())
            .enumerate()
            .skip(shown.start)
            .take(shown.len())
            .map(|(i, (r, first))| ViewRow {
                group: (first || i == shown.start).then(|| r.group.clone()),
                name: r.name.clone(),
                hits: r.hits.clone(),
                meta: r.meta.clone(),
                sub: body(&r.target),
                on: i == sel,
                unread: r.unread,
            })
            .collect();
        let ledger = m.plan().map(|p| Ledger {
            thumb: p.thumb.and_then(|id| self.thumb(id)),
            text: p.text,
            diagram: p.diagram,
            note: p.note,
            hints: p.hints,
        });
        Some(OmnibarView {
            shown: self.omnibar.shown(now),
            form,
            area: self.omnibar_area(),
            session,
            name,
            mode: m.mode().word(),
            placeholder: m.mode().placeholder(),
            field: m.field.text().to_string(),
            caret: m.field.caret(),
            selected: m.field.is_selected(),
            rows: view_rows,
            ledger,
            empty: m.empty(),
            unread: m.unread(),
            banner,
        })
    }
}

/// The key a press is to the list, if it is one; the rest are the field's.
fn nav_key(sym: Keysym, ctrl: bool, shift: bool) -> Option<Key> {
    Some(match (ctrl, sym.raw()) {
        (true, ks::KEY_d | ks::KEY_D) if shift => Key::DismissGroup,
        (true, ks::KEY_d) => Key::Dismiss,
        // A capital under Shift, and not when Caps Lock is on as well.
        (true, ks::KEY_j | ks::KEY_J) if shift => Key::MoveDown,
        (true, ks::KEY_k | ks::KEY_K) if shift => Key::MoveUp,
        (true, ks::KEY_j) => Key::Down,
        (true, ks::KEY_p | ks::KEY_k) => Key::Up,
        (_, ks::KEY_Escape) => Key::Escape,
        (_, ks::KEY_Return | ks::KEY_KP_Enter) if shift => Key::AltEnter,
        (_, ks::KEY_Return | ks::KEY_KP_Enter) => Key::Enter,
        (_, ks::KEY_Tab) => Key::Tab,
        (_, ks::KEY_ISO_Left_Tab) => Key::BackTab,
        (_, ks::KEY_Down) => Key::Down,
        (_, ks::KEY_Up) => Key::Up,
        _ => return None,
    })
}

/// What `sym` going down is to a held Shift; with Super it is a binding's.
fn shift_press(sym: Keysym, logo: bool) -> Press {
    match sym.raw() {
        _ if sym.is_modifier_key() => Press::Modifier,
        _ if logo => Press::Other,
        ks::KEY_Return | ks::KEY_KP_Enter => Press::Enter,
        ks::KEY_Up | ks::KEY_Down => Press::Pick,
        _ => Press::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_told_apart_for_a_held_shift() {
        let key = |raw, logo| shift_press(Keysym::new(raw), logo);
        assert_eq!(key(ks::KEY_Shift_L, false), Press::Modifier);
        assert_eq!(key(ks::KEY_Super_L, true), Press::Modifier);
        assert_eq!(key(ks::KEY_Return, false), Press::Enter);
        assert_eq!(key(ks::KEY_KP_Enter, false), Press::Enter);
        assert_eq!(key(ks::KEY_Down, false), Press::Pick);
        assert_eq!(key(ks::KEY_Up, false), Press::Pick);
        assert_eq!(key(ks::KEY_F, false), Press::Other);
        assert_eq!(key(ks::KEY_ISO_Left_Tab, false), Press::Other);
        assert_eq!(key(ks::KEY_Return, true), Press::Other, "a binding's");
        assert_eq!(key(ks::KEY_Down, true), Press::Other, "a binding's");
    }

    #[test]
    fn the_reorder_chords_leave_ctrl_j_and_k_the_cursors() {
        let key = |raw, ctrl, shift| nav_key(Keysym::new(raw), ctrl, shift);
        assert_eq!(key(ks::KEY_j, true, false), Some(Key::Down));
        assert_eq!(key(ks::KEY_k, true, false), Some(Key::Up));
        assert_eq!(key(ks::KEY_p, true, false), Some(Key::Up));
        assert_eq!(key(ks::KEY_J, true, true), Some(Key::MoveDown));
        assert_eq!(key(ks::KEY_K, true, true), Some(Key::MoveUp));
        assert_eq!(key(ks::KEY_j, true, true), Some(Key::MoveDown), "caps on");
        assert_eq!(key(ks::KEY_k, true, true), Some(Key::MoveUp), "caps on");
        assert_eq!(key(ks::KEY_J, true, false), None, "caps on, no Shift");
        // Without Ctrl they are letters for the field.
        assert_eq!(key(ks::KEY_j, false, false), None);
        assert_eq!(key(ks::KEY_K, false, true), None);
        assert_eq!(key(ks::KEY_d, true, false), Some(Key::Dismiss));
        assert_eq!(key(ks::KEY_D, true, true), Some(Key::DismissGroup));
        assert_eq!(key(ks::KEY_n, true, false), None, "rename's, or down");
    }

    #[test]
    fn enter_tab_and_the_arrows_are_the_lists_with_any_modifier() {
        let key = |raw, ctrl, shift| nav_key(Keysym::new(raw), ctrl, shift);
        assert_eq!(key(ks::KEY_Return, false, false), Some(Key::Enter));
        assert_eq!(key(ks::KEY_KP_Enter, false, true), Some(Key::AltEnter));
        assert_eq!(key(ks::KEY_Tab, false, false), Some(Key::Tab));
        assert_eq!(key(ks::KEY_ISO_Left_Tab, false, true), Some(Key::BackTab));
        assert_eq!(key(ks::KEY_Down, true, false), Some(Key::Down));
        assert_eq!(key(ks::KEY_Up, false, true), Some(Key::Up));
        assert_eq!(key(ks::KEY_Escape, false, false), Some(Key::Escape));
        assert_eq!(key(ks::KEY_BackSpace, false, false), None);
    }

    #[test]
    fn a_sheet_the_blank_screen_opened_goes_with_it_until_used() {
        let mut s = OmnibarState::default();
        assert!(s.turned_blank(true));
        (s.open, s.unasked) = (true, true);
        assert!(!s.outstayed(), "while the screen is blank");
        s.turned_blank(false);
        assert!(s.outstayed());
        s.claim();
        assert!(!s.outstayed());
    }

    #[test]
    fn a_blank_screen_opens_it_once() {
        let mut s = OmnibarState::default();
        assert!(s.turned_blank(true));
        assert!(!s.turned_blank(true));
        assert!(!s.turned_blank(false));
        assert!(s.turned_blank(true));
    }

    #[test]
    fn the_sheet_drops_in_and_lifts_away() {
        let t0 = Instant::now();
        let mut s = OmnibarState {
            open: true,
            changed: Some(t0),
            ..Default::default()
        };
        assert_eq!(s.shown(t0), 0.0);
        assert!(s.is_moving(t0));
        assert_eq!(s.shown(t0 + SLIDE), 1.0);
        assert!(!s.is_moving(t0 + SLIDE));
        s.open = false;
        s.changed = Some(t0 + SLIDE);
        assert!(s.is_active(t0 + SLIDE));
        assert!(!s.is_active(t0 + SLIDE * 2));
    }
}
