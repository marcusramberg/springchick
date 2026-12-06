//! Interactive region screenshot: the `screenshot-region` action arms it, a
//! drag marks the rectangle, release captures it, Escape (or a stray tap)
//! leaves it. Pure state here; the input claims live in `touch.rs` and the
//! capture in the backends.

use smithay::utils::{Buffer, Rectangle};

/// Smaller drags cancel: they read as a stray tap, not a selection.
pub const MIN_SIZE: i32 = 8;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RegionSelect {
    /// Waiting for the first press.
    Armed,
    /// View px.
    Dragging { start: (f32, f32), cur: (f32, f32) },
}

/// Snapshot for the renderer.
#[derive(Clone, Copy, Debug)]
pub struct Overlay {
    /// The marked rectangle; `None` while armed.
    pub rect: Option<(f32, f32, f32, f32)>,
}

impl RegionSelect {
    pub fn begin(&mut self, x: f32, y: f32) {
        *self = RegionSelect::Dragging {
            start: (x, y),
            cur: (x, y),
        };
    }

    pub fn update(&mut self, x: f32, y: f32) {
        if let RegionSelect::Dragging { cur, .. } = self {
            *cur = (x, y);
        }
    }

    /// The marked `(x, y, w, h)`, view px, whichever corner the drag started.
    pub fn rect(&self) -> Option<(f32, f32, f32, f32)> {
        let RegionSelect::Dragging { start, cur } = self else {
            return None;
        };
        let (x0, x1) = (start.0.min(cur.0), start.0.max(cur.0));
        let (y0, y1) = (start.1.min(cur.1), start.1.max(cur.1));
        Some((x0, y0, x1 - x0, y1 - y0))
    }

    /// The pixels to capture, clamped to the output; `None` cancels (no drag,
    /// off-screen, or too small to be meant).
    pub fn commit(&self, output: (i32, i32)) -> Option<Rectangle<i32, Buffer>> {
        let (x, y, w, h) = self.rect()?;
        let x0 = (x.round() as i32).clamp(0, output.0);
        let y0 = (y.round() as i32).clamp(0, output.1);
        let x1 = ((x + w).round() as i32).clamp(0, output.0);
        let y1 = ((y + h).round() as i32).clamp(0, output.1);
        (x1 - x0 >= MIN_SIZE && y1 - y0 >= MIN_SIZE)
            .then(|| Rectangle::new((x0, y0).into(), (x1 - x0, y1 - y0).into()))
    }
}

impl crate::State {
    /// The bound action: arm, or disarm if already up (a second press is a
    /// way out that doesn't need Escape).
    pub(crate) fn region_toggle(&mut self) {
        match self.region_select {
            Some(_) => self.region_cancel(),
            None => {
                self.region_select = Some(RegionSelect::Armed);
                self.needs_render = true;
            }
        }
    }

    pub(crate) fn region_cancel(&mut self) {
        if self.region_select.take().is_some() {
            self.needs_render = true;
        }
    }

    pub(crate) fn region_begin(&mut self, x: f32, y: f32) {
        if let Some(sel) = &mut self.region_select {
            sel.begin(x, y);
            self.needs_render = true;
        }
    }

    pub(crate) fn region_update(&mut self, x: f32, y: f32) {
        if let Some(sel) = &mut self.region_select {
            sel.update(x, y);
            self.needs_render = true;
        }
    }

    /// Capture the marked rectangle; a stray tap just leaves the mode.
    pub(crate) fn region_commit(&mut self) {
        let Some(sel) = self.region_select.take() else {
            return;
        };
        self.needs_render = true;
        if let Some(rect) = sel.commit(self.output_size()) {
            self.screenshot_pending = Some(crate::screenshot::Pending::region(rect));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drag_marks_a_rect_from_any_corner() {
        let mut sel = RegionSelect::Armed;
        assert_eq!(sel.rect(), None);
        sel.begin(100.0, 200.0);
        sel.update(40.0, 260.0);
        assert_eq!(sel.rect(), Some((40.0, 200.0, 60.0, 60.0)));
    }

    #[test]
    fn commit_rounds_and_clamps_to_the_output() {
        let mut sel = RegionSelect::Armed;
        sel.begin(-20.0, 10.4);
        sel.update(50.6, 3000.0);
        let r = sel.commit((1224, 2700)).unwrap();
        assert_eq!((r.loc.x, r.loc.y, r.size.w, r.size.h), (0, 10, 51, 2690));
    }

    #[test]
    fn a_tap_or_tiny_drag_commits_nothing() {
        assert_eq!(RegionSelect::Armed.commit((1224, 2700)), None);
        let mut sel = RegionSelect::Armed;
        sel.begin(100.0, 100.0);
        sel.update(104.0, 300.0);
        assert_eq!(sel.commit((1224, 2700)), None, "too narrow");
    }

    #[test]
    fn a_drag_entirely_off_screen_commits_nothing() {
        let mut sel = RegionSelect::Armed;
        sel.begin(-200.0, -200.0);
        sel.update(-10.0, -10.0);
        assert_eq!(sel.commit((1224, 2700)), None);
    }
}
