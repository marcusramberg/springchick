//! Picture-in-picture panel geometry: where a panel rests, where a release
//! sends it, and how it resizes. All in view px.

use crate::Rect;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Corner {
    fn is_left(self) -> bool {
        matches!(self, Corner::TopLeft | Corner::BottomLeft)
    }

    fn is_top(self) -> bool {
        matches!(self, Corner::TopLeft | Corner::TopRight)
    }

    fn of(left: bool, top: bool) -> Corner {
        match (left, top) {
            (true, true) => Corner::TopLeft,
            (false, true) => Corner::TopRight,
            (true, false) => Corner::BottomLeft,
            (false, false) => Corner::BottomRight,
        }
    }
}

/// The side of the view a panel is tucked past.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Rest {
    Corner(Corner),
    /// Placed by hand; its top-left.
    Free {
        x: f32,
        y: f32,
    },
    /// Off the view past `side`, its top at `y`.
    Stashed {
        side: Edge,
        y: f32,
    },
}

/// The edges a resize drags.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Edges {
    pub left: bool,
    pub right: bool,
    pub top: bool,
    pub bottom: bool,
}

/// How far ahead of a release its velocity carries the panel, seconds.
const FLING_SECS: f32 = 0.15;

/// This much of the panel's width past a side of the view stashes it.
const STASH_FRAC: f32 = 0.25;

/// A new panel's corner: top-right as on macOS, then the others for panels
/// opened while it is taken.
pub fn free_corner(taken: &[Corner]) -> Corner {
    [
        Corner::TopRight,
        Corner::BottomRight,
        Corner::TopLeft,
        Corner::BottomLeft,
    ]
    .into_iter()
    .find(|c| !taken.contains(c))
    .unwrap_or(Corner::TopRight)
}

/// `area` cut off at `y`: the phone's home-bar band below it stays the
/// shell's, so no panel rests there.
pub fn above(area: Rect, y: f32) -> Rect {
    Rect {
        h: area.h.min(y - area.y).max(0.0),
        ..area
    }
}

/// `width` held between `min` and about half of `area`, either way. `aspect`
/// is width over height.
pub fn clamp_width(width: f32, aspect: f32, area: Rect, min: f32) -> f32 {
    let max = (area.w / 2.0).min(area.h / 2.0 * aspect);
    width.min(max).max(min.min(max))
}

/// Where a panel of `size` sits at `rest`: `margin` in from the corners of
/// `area`, or wholly past a side of a view `view_w` wide.
pub fn rest_rect(rest: Rest, (w, h): (f32, f32), area: Rect, margin: f32, view_w: f32) -> Rect {
    let fit_x = |x: f32| x.min(area.x + area.w - w).max(area.x);
    let fit_y = |y: f32| y.min(area.y + area.h - h).max(area.y);
    let (x, y) = match rest {
        Rest::Corner(c) => (
            if c.is_left() {
                area.x + margin
            } else {
                area.x + area.w - margin - w
            },
            if c.is_top() {
                area.y + margin
            } else {
                area.y + area.h - margin - h
            },
        ),
        Rest::Free { x, y } => (fit_x(x), fit_y(y)),
        Rest::Stashed { side, y } => (
            match side {
                Edge::Left => -w,
                Edge::Right => view_w,
            },
            fit_y(y),
        ),
    };
    Rect { x, y, w, h }
}

/// The tab a panel stashed at `rect` leaves at its edge of the view.
pub fn tab_rect(side: Edge, rect: Rect, tab_w: f32, view_w: f32) -> Rect {
    Rect {
        x: match side {
            Edge::Left => 0.0,
            Edge::Right => view_w - tab_w,
        },
        w: tab_w,
        ..rect
    }
}

/// Where a panel let go at `rect`, moving at `velocity` px/s, comes to rest:
/// stashed when it hangs past a side of the view, else where it is (`free`),
/// else the corner it is nearest to or was flung at.
pub fn release(rect: Rect, velocity: (f32, f32), free: bool, area: Rect, view_w: f32) -> Rest {
    let past = rect.w * STASH_FRAC;
    if rect.x < -past {
        return Rest::Stashed {
            side: Edge::Left,
            y: rect.y,
        };
    }
    if rect.x + rect.w > view_w + past {
        return Rest::Stashed {
            side: Edge::Right,
            y: rect.y,
        };
    }
    if free {
        return Rest::Free {
            x: rect.x,
            y: rect.y,
        };
    }
    let x = rect.center_x() + velocity.0 * FLING_SECS;
    let y = rect.center_y() + velocity.1 * FLING_SECS;
    Rest::Corner(Corner::of(x < area.center_x(), y < area.center_y()))
}

/// The corner a stashed panel at `rect` comes back to.
pub fn unstash(side: Edge, rect: Rect, area: Rect) -> Rest {
    Rest::Corner(Corner::of(
        side == Edge::Left,
        rect.center_y() < area.center_y(),
    ))
}

/// The edges a press at (`x`, `y`) takes hold of: within `outside` of the
/// border beyond `rect`, or `inside` of it within.
pub fn edges_at(rect: Rect, x: f32, y: f32, inside: f32, outside: f32) -> Option<Edges> {
    let (right, bottom) = (rect.x + rect.w, rect.y + rect.h);
    let within = x >= rect.x - outside
        && x < right + outside
        && y >= rect.y - outside
        && y < bottom + outside;
    if !within {
        return None;
    }
    let edges = Edges {
        left: x < rect.x + inside,
        right: x >= right - inside,
        top: y < rect.y + inside,
        bottom: y >= bottom - inside,
    };
    (edges != Edges::default()).then_some(edges)
}

/// `start` after dragging `edges` by (`dx`, `dy`), its aspect kept and its
/// width held to `min..=max`. The edges not dragged stay put; a top or bottom
/// edge alone grows the panel about its middle.
pub fn resize(start: Rect, edges: Edges, (dx, dy): (f32, f32), (min, max): (f32, f32)) -> Rect {
    let aspect = start.w / start.h;
    let across = match (edges.left, edges.right) {
        (true, _) => Some(start.w - dx),
        (_, true) => Some(start.w + dx),
        _ => None,
    };
    let down = match (edges.top, edges.bottom) {
        (true, _) => Some((start.h - dy) * aspect),
        (_, true) => Some((start.h + dy) * aspect),
        _ => None,
    };
    // A corner follows whichever axis asks for more.
    let w = match (across, down) {
        (Some(a), Some(d)) => a.max(d),
        (Some(w), None) | (None, Some(w)) => w,
        (None, None) => start.w,
    };
    let w = w.min(max).max(min.min(max));
    let h = w / aspect;
    Rect {
        x: match (edges.left, edges.right) {
            (true, _) => start.x + start.w - w,
            (_, true) => start.x,
            _ => start.center_x() - w / 2.0,
        },
        y: match (edges.top, edges.bottom) {
            (true, _) => start.y + start.h - h,
            (_, true) => start.y,
            _ => start.center_y() - h / 2.0,
        },
        w,
        h,
    }
}

/// `rect`, resized from `start`, moved back so the sides at `corner` stay
/// where they were: a cornered panel grows out of its corner.
pub fn keep_corner(rect: Rect, start: Rect, corner: Corner) -> Rect {
    Rect {
        x: if corner.is_left() {
            start.x
        } else {
            start.x + start.w - rect.w
        },
        y: if corner.is_top() {
            start.y
        } else {
            start.y + start.h - rect.h
        },
        ..rect
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cornered_panel_grows_out_of_its_corner() {
        let start = Rect {
            x: 100.0,
            y: 50.0,
            w: 320.0,
            h: 180.0,
        };
        let left = Edges {
            left: true,
            ..Edges::default()
        };
        let r = resize(start, left, (-160.0, 0.0), (0.0, f32::MAX));
        let r = keep_corner(r, start, Corner::of(false, true));
        assert_eq!((r.x, r.y, r.w, r.h), (-60.0, 50.0, 480.0, 270.0));
    }

    const AREA: Rect = Rect {
        x: 32.0,
        y: 0.0,
        w: 1568.0,
        h: 900.0,
    };
    const VIEW_W: f32 = 1600.0;
    const SIZE: (f32, f32) = (320.0, 180.0);

    fn at(x: f32, y: f32) -> Rect {
        Rect {
            x,
            y,
            w: SIZE.0,
            h: SIZE.1,
        }
    }

    #[test]
    fn panels_open_top_right_then_take_the_corners_left() {
        assert_eq!(free_corner(&[]), Corner::TopRight);
        assert_eq!(free_corner(&[Corner::TopRight]), Corner::BottomRight);
        assert_eq!(
            free_corner(&[Corner::BottomRight, Corner::TopRight]),
            Corner::TopLeft
        );
        let all = [
            Corner::TopLeft,
            Corner::TopRight,
            Corner::BottomLeft,
            Corner::BottomRight,
        ];
        assert_eq!(free_corner(&all), Corner::TopRight);
    }

    #[test]
    fn the_area_ends_where_the_home_bar_band_begins() {
        let cut = above(AREA, 870.0);
        assert_eq!((cut.x, cut.y, cut.w, cut.h), (32.0, 0.0, 1568.0, 870.0));
        // The OSK already ends the area higher up.
        assert_eq!(above(AREA, 2000.0), AREA);
        assert_eq!(above(AREA, -5.0).h, 0.0);
    }

    #[test]
    fn a_corner_is_a_margin_in_from_the_usable_area() {
        let r = rest_rect(Rest::Corner(Corner::TopRight), SIZE, AREA, 12.0, VIEW_W);
        assert_eq!((r.x, r.y), (1600.0 - 12.0 - 320.0, 12.0));
        let r = rest_rect(Rest::Corner(Corner::BottomLeft), SIZE, AREA, 12.0, VIEW_W);
        assert_eq!((r.x, r.y), (44.0, 900.0 - 12.0 - 180.0));
    }

    #[test]
    fn a_hand_placed_panel_stays_inside_the_area() {
        let rest = Rest::Free {
            x: 5000.0,
            y: -40.0,
        };
        let r = rest_rect(rest, SIZE, AREA, 12.0, VIEW_W);
        assert_eq!((r.x, r.y), (1600.0 - 320.0, 0.0));
        let r = rest_rect(Rest::Free { x: 0.0, y: 100.0 }, SIZE, AREA, 12.0, VIEW_W);
        assert_eq!((r.x, r.y), (32.0, 100.0));
    }

    #[test]
    fn a_stashed_panel_is_wholly_off_the_view_and_leaves_a_tab() {
        let rest = Rest::Stashed {
            side: Edge::Right,
            y: 300.0,
        };
        let r = rest_rect(rest, SIZE, AREA, 12.0, VIEW_W);
        assert_eq!((r.x, r.y), (VIEW_W, 300.0));
        let tab = tab_rect(Edge::Right, r, 16.0, VIEW_W);
        assert_eq!((tab.x, tab.y, tab.w, tab.h), (1584.0, 300.0, 16.0, 180.0));

        let rest = Rest::Stashed {
            side: Edge::Left,
            y: 2000.0,
        };
        let r = rest_rect(rest, SIZE, AREA, 12.0, VIEW_W);
        assert_eq!((r.x, r.y), (-320.0, 720.0));
        assert_eq!(tab_rect(Edge::Left, r, 16.0, VIEW_W).x, 0.0);
    }

    #[test]
    fn a_release_springs_to_the_nearest_corner() {
        let still = (0.0, 0.0);
        assert_eq!(
            release(at(200.0, 100.0), still, false, AREA, VIEW_W),
            Rest::Corner(Corner::TopLeft)
        );
        assert_eq!(
            release(at(1000.0, 600.0), still, false, AREA, VIEW_W),
            Rest::Corner(Corner::BottomRight)
        );
    }

    #[test]
    fn a_fling_carries_to_the_corner_it_was_thrown_at() {
        // Resting top-left, thrown right and down.
        let rest = release(at(200.0, 100.0), (4000.0, 3000.0), false, AREA, VIEW_W);
        assert_eq!(rest, Rest::Corner(Corner::BottomRight));
        // Too slow to cross the middle.
        let rest = release(at(200.0, 100.0), (400.0, 300.0), false, AREA, VIEW_W);
        assert_eq!(rest, Rest::Corner(Corner::TopLeft));
    }

    #[test]
    fn super_leaves_the_panel_where_it_was_let_go() {
        let rest = release(at(700.0, 400.0), (4000.0, 0.0), true, AREA, VIEW_W);
        assert_eq!(rest, Rest::Free { x: 700.0, y: 400.0 });
    }

    #[test]
    fn a_panel_hanging_past_a_side_is_stashed_there() {
        let still = (0.0, 0.0);
        // A pointer holding the middle of the panel at the view's edge.
        assert_eq!(
            release(at(VIEW_W - 160.0, 300.0), still, false, AREA, VIEW_W),
            Rest::Stashed {
                side: Edge::Right,
                y: 300.0
            }
        );
        assert_eq!(
            release(at(-100.0, 50.0), still, true, AREA, VIEW_W),
            Rest::Stashed {
                side: Edge::Left,
                y: 50.0
            }
        );
        // Only just over the edge is still a corner.
        assert_eq!(
            release(at(VIEW_W - 300.0, 300.0), still, false, AREA, VIEW_W),
            Rest::Corner(Corner::TopRight)
        );
    }

    #[test]
    fn a_stashed_panel_comes_back_to_a_corner_on_its_side() {
        assert_eq!(
            unstash(Edge::Right, at(VIEW_W, 600.0), AREA),
            Rest::Corner(Corner::BottomRight)
        );
        assert_eq!(
            unstash(Edge::Left, at(-320.0, 10.0), AREA),
            Rest::Corner(Corner::TopLeft)
        );
    }

    #[test]
    fn the_border_takes_a_resize_and_the_middle_does_not() {
        let r = at(100.0, 100.0);
        assert_eq!(edges_at(r, 200.0, 200.0, 4.0, 10.0), None);
        assert_eq!(edges_at(r, 80.0, 200.0, 4.0, 10.0), None);
        assert_eq!(
            edges_at(r, 95.0, 200.0, 4.0, 10.0),
            Some(Edges {
                left: true,
                ..Edges::default()
            })
        );
        assert_eq!(
            edges_at(r, 418.0, 282.0, 4.0, 10.0),
            Some(Edges {
                right: true,
                bottom: true,
                ..Edges::default()
            })
        );
        assert_eq!(
            edges_at(r, 250.0, 101.0, 4.0, 10.0),
            Some(Edges {
                top: true,
                ..Edges::default()
            })
        );
    }

    #[test]
    fn a_resize_keeps_the_aspect_and_the_opposite_corner() {
        let start = at(1000.0, 100.0);
        let edges = Edges {
            left: true,
            bottom: true,
            ..Edges::default()
        };
        let r = resize(start, edges, (-160.0, 0.0), (160.0, 800.0));
        assert_eq!((r.w, r.h), (480.0, 270.0));
        // Top-right stays.
        assert_eq!((r.x + r.w, r.y), (1320.0, 100.0));
    }

    #[test]
    fn a_corner_resize_follows_the_axis_that_asks_for_more() {
        let edges = Edges {
            right: true,
            bottom: true,
            ..Edges::default()
        };
        let r = resize(at(0.0, 0.0), edges, (10.0, 90.0), (160.0, 800.0));
        assert_eq!((r.w, r.h), (480.0, 270.0));
    }

    #[test]
    fn a_resize_stops_at_the_minimum_and_the_maximum() {
        let edges = Edges {
            right: true,
            ..Edges::default()
        };
        let r = resize(at(0.0, 0.0), edges, (-1000.0, 0.0), (160.0, 800.0));
        assert_eq!((r.w, r.h), (160.0, 90.0));
        let r = resize(at(0.0, 0.0), edges, (5000.0, 0.0), (160.0, 800.0));
        assert_eq!((r.w, r.h), (800.0, 450.0));
    }

    #[test]
    fn a_top_or_bottom_edge_grows_the_panel_about_its_middle() {
        let edges = Edges {
            bottom: true,
            ..Edges::default()
        };
        let r = resize(at(100.0, 100.0), edges, (0.0, 90.0), (160.0, 800.0));
        assert_eq!((r.w, r.h), (480.0, 270.0));
        assert_eq!((r.center_x(), r.y), (260.0, 100.0));
    }

    #[test]
    fn the_width_is_held_to_about_half_the_area() {
        let aspect = 16.0 / 9.0;
        assert_eq!(clamp_width(320.0, aspect, AREA, 160.0), 320.0);
        assert_eq!(clamp_width(5000.0, aspect, AREA, 160.0), 784.0);
        assert_eq!(clamp_width(10.0, aspect, AREA, 160.0), 160.0);
        // A tall video is held by the height.
        assert_eq!(clamp_width(5000.0, 0.5, AREA, 160.0), 225.0);
        // An area too small for the minimum wins over it.
        let small = Rect {
            x: 0.0,
            y: 0.0,
            w: 200.0,
            h: 400.0,
        };
        assert_eq!(clamp_width(320.0, aspect, small, 160.0), 100.0);
    }
}
