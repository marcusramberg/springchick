//! A phone's foot: the strip along the bottom of Home, where the omnibar
//! rests as a bar over the handle. The rail's bar is the strip along the
//! top; together they are the shell's own over Home (`sc_layout::Chrome`).

use sc_config::style::{foot, RAIL_BAR};
use sc_input::home::{self, FootRelease};
use sc_layout::{Chrome, Rect};
use tracing::debug;

use crate::columns::RailForm;
use crate::omnibar_draw::RestView;
use crate::state::State;
use crate::ui_state::{transition, UiEvent};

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

    /// A finger that came down on Home's foot at `start` lifts at (`x`, `y`).
    pub(crate) fn release_foot(&mut self, start: (f32, f32), x: f32, y: f32) {
        let Some(rect) = self.foot_rect() else {
            return;
        };
        let (w, h) = self.output_size_f();
        let on_handle = start.1 >= rect.y + rect.h - foot::HANDLE * self.dpi as f32;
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
