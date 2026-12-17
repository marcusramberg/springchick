//! A phone's foot: the strip along the bottom of Home, where the omnibar
//! rests as a bar over the handle, and of the recents, where the rail's
//! icons that have a drawer are a toolbar. The rail's bar is the strip along
//! the top; together they are the shell's own over Home (`sc_layout::Chrome`).

use sc_config::style::{foot, wash, RAIL_BAR};
use sc_config::RailIcon;
use sc_input::home::{self, FootRelease};
use sc_layout::{Chrome, Rect};
use sc_skia::{fill, rgba};
use sc_status::rail;
use skia_safe::Canvas;
use tracing::debug;

use crate::columns::RailForm;
use crate::omnibar_draw::RestView;
use crate::state::State;
use crate::ui_state::{transition, UiEvent, UiState};

/// The recents' toolbar this frame. `rect` is the foot's, physical px.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ToolbarView {
    pub rect: Rect,
    pub status: sc_status::Status,
    /// The time the icons move by, `None` while they hold still.
    pub secs: Option<f64>,
    /// `[bar] rail`.
    pub order: Option<Vec<RailIcon>>,
    /// The icon whose drawer is open.
    pub open: Option<RailIcon>,
}

/// The foot under the recents: the toolbar over the handle.
pub(crate) fn draw_toolbar(
    canvas: &Canvas,
    view: &ToolbarView,
    theme: &sc_config::Theme,
    scale: f32,
) {
    let r = view.rect;
    canvas.save();
    canvas.translate((r.x, r.y));
    let whole = skia_safe::Rect::from_wh(r.w, r.h);
    canvas.draw_rect(whole, &fill(rgba(theme.background, 1.0)));
    let rule = skia_safe::Rect::from_wh(r.w, foot::RULE * scale);
    canvas.draw_rect(rule, &fill(rgba(theme.foreground, wash::HAIRLINE)));
    canvas.save();
    canvas.translate((0.0, foot::RULE * scale));
    canvas.scale((scale, scale));
    let size = (r.w / scale, foot::BAR);
    let order = view.order.as_deref();
    rail::toolbar(
        canvas,
        size,
        &view.status,
        theme,
        view.secs,
        order,
        view.open,
    );
    canvas.restore();
    let top = (foot::RULE + foot::BAR) * scale;
    crate::omnibar_draw::handle(canvas, r.w, top, *theme, scale);
    canvas.restore();
}

impl State {
    /// The shell's own strips over Home. A wide output draws no Home, and
    /// its rail is beside it.
    pub(crate) fn chrome(&self) -> Chrome {
        let s = self.dpi as f32;
        match self.rail_form() {
            RailForm::Column => Chrome::default(),
            RailForm::Bar => Chrome {
                top: RAIL_BAR * s,
                foot: foot::HEIGHT * s,
            },
        }
    }

    /// The foot's strip, where there is one.
    pub(crate) fn foot_rect(&self) -> Option<Rect> {
        let (w, h) = self.output_size_f();
        let chrome = self.chrome();
        (chrome.foot > 0.0).then(|| chrome.band(w, h))
    }

    /// The toolbar, while a phone's recents are up.
    pub(crate) fn toolbar_view(&self) -> Option<ToolbarView> {
        let rect = self.foot_rect()?;
        matches!(self.ui, UiState::Switcher { .. }).then(|| ToolbarView {
            rect,
            status: self.rail_status.status.clone(),
            secs: self.rail_status.secs(std::time::Instant::now()),
            order: self.rail_status.order.clone(),
            open: self.drawer.open_icon(),
        })
    }

    /// The toolbar's pads, physical px.
    fn toolbar_pads(&self) -> Vec<rail::Slot> {
        let Some(view) = self.toolbar_view() else {
            return Vec::new();
        };
        let s = self.dpi as f32;
        let size = (view.rect.w / s, foot::BAR);
        let top = view.rect.y + foot::RULE * s;
        rail::toolbar_slots(size, &view.status, view.order.as_deref())
            .into_iter()
            .map(|pad| rail::Slot {
                x: view.rect.x + pad.x * s,
                y: top + pad.y * s,
                w: pad.w * s,
                h: pad.h * s,
                ..pad
            })
            .collect()
    }

    /// The pad of `icon` on the toolbar, while that is up.
    pub(crate) fn toolbar_pad(&self, icon: RailIcon) -> Option<Rect> {
        let pad = self.toolbar_pads().into_iter().find(|p| p.icon == icon)?;
        Some(Rect {
            x: pad.x,
            y: pad.y,
            w: pad.w,
            h: pad.h,
        })
    }

    /// Whether a press here is on the recents' foot: its toolbar or handle.
    pub(crate) fn on_toolbar(&self, x: f32, y: f32) -> bool {
        self.toolbar_view().is_some_and(|v| v.rect.contains(x, y))
    }

    /// The toolbar icon a press here is on: anywhere in its share of the bar.
    pub(crate) fn toolbar_icon_at(&self, x: f32, y: f32) -> Option<RailIcon> {
        let rect = self.toolbar_view()?.rect;
        let s = self.dpi as f32;
        let bar = y >= rect.y && y < rect.y + (foot::RULE + foot::BAR) * s;
        let pads = self.toolbar_pads();
        bar.then(|| rail::toolbar_at(x, &pads, rect.w)).flatten()
    }

    /// A tap on the recents' foot: an icon opens its drawer or puts it
    /// away, the handle goes Home.
    pub(crate) fn tap_toolbar(&mut self, x: f32, y: f32) {
        match self.toolbar_icon_at(x, y) {
            Some(icon) => {
                if let Some(tool) = crate::drawer::tool_of(icon) {
                    self.toggle_drawer(tool);
                }
            }
            None if self.on_foot_handle(y) => self.leave_recents(),
            None => {}
        }
    }

    /// A phone's recents list the sessions to attach: looks for them anew.
    pub(crate) fn search_for_recents(&mut self) {
        if self.foot_rect().is_some() {
            self.rex_search();
        }
    }

    /// The recents go, and Home is under them.
    pub(crate) fn leave_recents(&mut self) {
        self.close_drawer();
        transition(&mut self.ui, UiEvent::SwitcherDismiss);
        self.needs_render = true;
    }

    /// Whether `y` is in the handle's strip of the foot.
    pub(crate) fn on_foot_handle(&self, y: f32) -> bool {
        self.foot_rect()
            .is_some_and(|r| y >= r.y + r.h - foot::HANDLE * self.dpi as f32)
    }

    /// Whether a surface layered over the shell is under (`x`, `y`): a
    /// phone's keyboard.
    pub(crate) fn on_layer(&self, x: f32, y: f32) -> bool {
        self.layers.hit_test(x, y, self.dpi).is_some()
    }

    /// The omnibar as it rests on Home's foot: where you are, the mode a
    /// tap opens it in, and what is unread.
    pub(crate) fn rest_view(&self) -> Option<RestView> {
        let rect = self.foot_rect()?;
        let (rows, current) = self.workspaces.layout();
        let mode = self.omnibar.rest;
        Some(RestView {
            rect,
            session: (current + 1, rows.len().max(1)),
            mode: mode.word(),
            placeholder: mode.brief(),
            unread: self.notice_facts().iter().filter(|n| !n.read).count(),
        })
    }

    /// The foot as drawn, for the `foot` verb: what is on it and where, in
    /// physical px, the handle's strip last. `none` where there is no foot
    /// or nothing on it.
    pub(crate) fn foot_dump(&self) -> String {
        let at = |r: Rect| format!("{:.0},{:.0}+{:.0}x{:.0}", r.x, r.y, r.w, r.h);
        let Some(foot) = self.foot_rect() else {
            return "none".to_string();
        };
        let strip = foot::HANDLE * self.dpi as f32;
        let handle = Rect {
            y: foot.y + foot.h - strip,
            h: strip,
            ..foot
        };
        let mut records = Vec::new();
        if let Some(toolbar) = self.toolbar_view() {
            records.push(format!("toolbar {}", at(toolbar.rect)));
            for pad in self.toolbar_pads() {
                let star = if toolbar.open == Some(pad.icon) {
                    "*"
                } else {
                    ""
                };
                let rect = Rect {
                    x: pad.x,
                    y: pad.y,
                    w: pad.w,
                    h: pad.h,
                };
                records.push(format!("{star}{} {}", at(rect), pad.icon.name()));
            }
        } else if let Some(rest) = self
            .rest_view()
            .filter(|_| matches!(self.ui, UiState::Home { .. }))
        {
            let (here, of) = rest.session;
            let (mode, unread) = (rest.mode, rest.unread);
            records.push(format!(
                "rest {mode} {} {here:02}/{of:02} unread={unread}",
                at(rest.rect)
            ));
        } else {
            return "none".to_string();
        }
        records.push(format!("{} handle", at(handle)));
        records.join(" | ")
    }

    /// A finger that came down on Home's foot at `start` lifts at (`x`, `y`).
    pub(crate) fn release_foot(&mut self, start: (f32, f32), x: f32, y: f32) {
        let Some(rect) = self.foot_rect() else {
            return;
        };
        let (w, h) = self.output_size_f();
        let on_handle = rect.contains(start.0, start.1) && self.on_foot_handle(start.1);
        let verdict = home::classify_foot_release(x - start.0, start.1 - y, w, h, on_handle);
        debug!(target: "springchick::debug", "foot release {verdict:?}");
        match verdict {
            FootRelease::Open => {
                if !self.omnibar.open {
                    self.toggle_omnibar_in(self.omnibar.rest);
                }
            }
            FootRelease::Mode(by) => self.omnibar.rest = self.omnibar.rest.step(by),
            FootRelease::Recents => {
                self.search_for_recents();
                let (decks, row) = self.workspaces.decks();
                transition(&mut self.ui, UiEvent::OpenRecents { decks, row });
            }
            FootRelease::SlideToTop => match self.workspaces.focused() {
                Some(tid) => self.slide_toplevel_from_home(tid),
                None => {
                    transition(&mut self.ui, UiEvent::HomeBounce);
                }
            },
            FootRelease::None => {}
        }
        self.needs_render = true;
    }
}
