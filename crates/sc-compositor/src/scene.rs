//! Per-frame scene: window transforms computed from UiState.

use crate::switcher;
use crate::ui_state::{ToplevelId, UiState};
use sc_input::Tracker;

/// Physical px.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Corners {
    /// Shrunken cards (deck, lift).
    pub card: f32,
    /// The panel's own corners, where a card leaves fullscreen. 0 = square or
    /// unknown.
    pub screen: f32,
    /// `side = "left"`: the deck fans to the right.
    pub mirror: bool,
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[derive(Clone, Copy, Debug)]
pub struct WindowTransform {
    /// 1.0 = fullscreen.
    pub scale: f32,
    /// Logical px.
    pub center_x: f32,
    pub center_y: f32,
    /// Logical px.
    pub corner_radius: f32,
    /// Only the fullscreen path honours it.
    pub alpha: f32,
}

impl WindowTransform {
    pub fn fullscreen(width: f32, height: f32) -> Self {
        Self {
            scale: 1.0,
            center_x: width / 2.0,
            center_y: height / 2.0,
            corner_radius: 0.0,
            alpha: 1.0,
        }
    }

    /// Fullscreen from the start, so the window lands where it will stay.
    pub fn fade(progress: f32, width: f32, height: f32) -> Self {
        Self {
            alpha: sc_anim::ease_out_cubic(progress.clamp(0.0, 1.0)),
            ..Self::fullscreen(width, height)
        }
    }

    /// `progress`: 0 = at `origin`, 1 = fullscreen.
    pub fn from_zoom_progress(
        progress: f32,
        origin: crate::ui_state::ZoomOrigin,
        width: f32,
        height: f32,
        corners: Corners,
    ) -> Self {
        let screen_cx = width / 2.0;
        let screen_cy = height / 2.0;
        let p = progress.clamp(0.0, 1.0);

        let scale = origin.scale + p * (1.0 - origin.scale);
        let cx = origin.center.0 + (screen_cx - origin.center.0) * p;
        let cy = origin.center.1 + (screen_cy - origin.center.1) * p;
        let corner_radius = lerp(corners.card * 0.6, corners.screen, p);

        Self {
            scale,
            center_x: cx,
            center_y: cy,
            corner_radius,
            alpha: 1.0,
        }
    }

    /// `progress` 0 = below the screen, 1 = centered. Held just under fullscreen
    /// scale so the renderer keeps it on the card path until the state settles.
    pub fn slide_up(progress: f32, width: f32, height: f32, corners: Corners) -> Self {
        let p = progress.clamp(0.0, 1.0);
        let ease = sc_anim::ease_out_cubic(p);
        Self {
            scale: 0.98,
            center_x: width / 2.0,
            center_y: height * 0.5 + (1.0 - ease) * height,
            corner_radius: lerp(corners.card, corners.screen, ease),
            alpha: 1.0,
        }
    }

    /// Slides in from the left as Home is pushed right, paired with
    /// [`home_slide_out`] so they move as one sheet. Held under fullscreen scale
    /// like [`Self::slide_up`].
    pub fn slide_in_from_left(progress: f32, width: f32, height: f32, corners: Corners) -> Self {
        let ease = sc_anim::ease_out_cubic(progress);
        Self {
            scale: 0.98,
            center_x: width * 0.5 - (1.0 - ease) * width,
            center_y: height / 2.0,
            corner_radius: lerp(corners.card, corners.screen, ease),
            alpha: 1.0,
        }
    }

    /// The window follows the finger, which stays at its bottom edge.
    pub fn from_tracker(tracker: &Tracker, width: f32, height: f32, corners: Corners) -> Self {
        let up = tracker.up_progress().clamp(0.0, 1.0);

        // 1.0 → 0.20, fast enough that the top edge doesn't reach the screen top.
        let scale = 1.0 - up.powf(0.6) * 0.8;

        let finger_x = tracker.current.x * width;
        let finger_y = tracker.current.y * height;

        let card_h = height * scale;
        let center_x = finger_x;
        let center_y = finger_y - card_h / 2.0;

        // From the screen's own corners (or rounded from lift-off on a square
        // one), approaching the deck's radius at full travel so the hand-off is
        // seamless.
        let lift = if corners.screen > 0.0 {
            corners.screen
        } else {
            corners.card * 0.6
        };
        let corner_radius = lift + (1.0 - scale) * corners.card * 0.7;

        Self {
            scale,
            center_x,
            center_y,
            corner_radius,
            alpha: 1.0,
        }
    }
}

/// Pixels; the same eased curve as [`WindowTransform::slide_in_from_left`].
fn home_slide_out(progress: f32, width: f32) -> f32 {
    sc_anim::ease_out_cubic(progress) * width
}

/// Full through the switcher band, easing out across the go-home band. Also
/// drives the settle to Home.
fn grab_backdrop_blur(up: f32) -> f32 {
    use sc_input::thresholds as th;
    const SHARP_AT: f32 = 2.0 / 3.0;
    ((SHARP_AT - up) / (SHARP_AT - th::HOME_MIN_PROGRESS)).clamp(0.0, 1.0)
}

/// Home zooming up and dimming behind a window growing out of it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HomeRecede {
    pub pivot: (f32, f32),
    /// 0 = at rest, 1 = fully behind the window.
    pub amount: f32,
}

#[derive(Clone, Debug)]
pub struct Scene {
    /// `None` = no app visible.
    pub window: Option<(ToplevelId, WindowTransform)>,
    pub show_home: bool,
    pub home_page: usize,
    /// Sorted ascending z.
    pub cards: Vec<switcher::CardRect>,
    /// Pixels, positive = up. Only while the Home bounce rings.
    pub home_lift: f32,
    /// Pixels, positive = right. Only during a slide onto the top card.
    pub home_shift: f32,
    /// Only while a window zooms from or back to its icon.
    pub home_recede: Option<HomeRecede>,
    /// 0..1 blur of what's behind the deck; 0 skips the pass.
    pub backdrop_blur: f32,
    /// The empty workspace's outline.
    pub ghost: Option<switcher::Slot>,
    pub dots: Option<Dots>,
}

/// One dot per workspace, down the edge the deck leaves free.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Dots {
    pub count: usize,
    pub current: usize,
    pub alpha: f32,
}

impl Scene {
    /// When true, home must not be drawn: it would paint over the window.
    /// Mirrors the renderer's `is_fullscreen` threshold.
    pub fn window_covers_screen(&self) -> bool {
        self.window.is_none_or(|(_, t)| t.scale >= 0.99)
    }
}

/// `usable_origin` is the physical top-left of the usable area; full-height
/// cards shift by it to sit where the real app sits.
pub fn compute_scene(
    state: &UiState,
    output_size: (i32, i32),
    usable_origin: (f32, f32),
    corners: Corners,
) -> Scene {
    let card_radius = corners.card;
    let (w, h) = (output_size.0 as f32, output_size.1 as f32);
    match state {
        UiState::Home { page, bounce, .. } => Scene {
            window: None,
            show_home: true,
            home_lift: bounce.value * h,
            home_shift: 0.0,
            home_recede: None,
            home_page: *page,
            ghost: None,
            dots: None,
            backdrop_blur: 0.0,
            cards: Vec::new(),
        },
        UiState::App { toplevel, .. } => Scene {
            window: Some((*toplevel, WindowTransform::fullscreen(w, h))),
            show_home: false,
            home_lift: 0.0,
            home_shift: 0.0,
            home_recede: None,
            home_page: 0,
            ghost: None,
            dots: None,
            backdrop_blur: 0.0,
            cards: Vec::new(),
        },
        UiState::AppOpening {
            toplevel,
            progress,
            origin,
            open_mode,
            ..
        } => {
            let p = progress.value.clamp(0.0, 1.0);
            let transform = match open_mode {
                crate::ui_state::OpenMode::SlideUp => WindowTransform::slide_up(p, w, h, corners),
                crate::ui_state::OpenMode::SlideFromLeft => {
                    WindowTransform::slide_in_from_left(p, w, h, corners)
                }
                crate::ui_state::OpenMode::Fade => WindowTransform::fade(p, w, h),
                crate::ui_state::OpenMode::Zoom => {
                    WindowTransform::from_zoom_progress(p, *origin, w, h, corners)
                }
            };
            // Only the sideways slide moves Home.
            let home_shift = match open_mode {
                crate::ui_state::OpenMode::SlideFromLeft => home_slide_out(p, w),
                _ => 0.0,
            };
            let zoom = matches!(open_mode, crate::ui_state::OpenMode::Zoom);
            // Out of the deck Home stays as the switcher left it, frosted and
            // still, until the window covers it.
            let from_deck = zoom && origin.is_card();
            Scene {
                window: Some((*toplevel, transform)),
                show_home: true,
                home_lift: 0.0,
                home_shift,
                home_recede: (zoom && !from_deck).then_some(HomeRecede {
                    pivot: origin.center,
                    amount: p,
                }),
                home_page: 0,
                ghost: None,
                dots: None,
                backdrop_blur: if from_deck { 1.0 } else { 0.0 },
                cards: Vec::new(),
            }
        }
        UiState::AppClosing {
            toplevel,
            progress,
            origin,
            ..
        } => Scene {
            window: Some((
                *toplevel,
                WindowTransform::from_zoom_progress(progress.value, *origin, w, h, corners),
            )),
            show_home: true,
            home_lift: 0.0,
            home_shift: 0.0,
            home_recede: Some(HomeRecede {
                pivot: origin.center,
                amount: progress.value.clamp(0.0, 1.0),
            }),
            home_page: 0,
            ghost: None,
            dots: None,
            backdrop_blur: 0.0,
            cards: Vec::new(),
        },
        UiState::Grabbing {
            toplevel,
            tracker,
            cards,
            ..
        } => {
            let up = tracker.up_progress();
            let t = WindowTransform::from_tracker(tracker, w, h, corners);
            let blur = grab_backdrop_blur(up);
            // Between reveal and mid: the live fan. Otherwise just the window.
            let preview = matches!(
                sc_input::live_state(tracker),
                sc_input::NavState::SwitcherPreview
            ) && cards.len() > 1;
            if preview {
                use sc_input::thresholds as th;
                // Neighbours sit at full spread and just fade in/out over FADE.
                const FADE: f32 = 0.06;
                let a_in = ((up - th::SWITCHER_REVEAL_PROGRESS) / FADE).clamp(0.0, 1.0);
                let a_out = ((th::HOME_MIN_PROGRESS - up) / FADE).clamp(0.0, 1.0);
                let alpha = a_in.min(a_out);
                let mut card_rects = switcher::fan_around(
                    t.center_x,
                    t.center_y,
                    t.scale,
                    cards,
                    alpha,
                    t.corner_radius,
                    (w, h),
                    corners.mirror,
                );
                card_rects.push(switcher::CardRect {
                    toplevel: *toplevel,
                    center_x: t.center_x,
                    center_y: t.center_y,
                    scale: t.scale,
                    corner_radius: t.corner_radius,
                    z: 1000,
                    alpha: 1.0,
                    dim: 0.0,
                    row: 0,
                    span: 1.0,
                });
                card_rects.sort_by_key(|r| r.z);
                Scene {
                    window: None,
                    show_home: true,
                    home_lift: 0.0,
                    home_shift: 0.0,
                    home_recede: None,
                    home_page: 0,
                    ghost: None,
                    dots: None,
                    backdrop_blur: blur,
                    cards: card_rects,
                }
            } else {
                Scene {
                    window: Some((*toplevel, t)),
                    show_home: true,
                    home_lift: 0.0,
                    home_shift: 0.0,
                    home_recede: None,
                    home_page: 0,
                    ghost: None,
                    dots: None,
                    backdrop_blur: blur,
                    cards: Vec::new(),
                }
            }
        }
        UiState::Settling {
            toplevel,
            target,
            progress,
            origin,
            cards,
            ..
        } => {
            use sc_input::NavTarget;
            let transform = match target {
                NavTarget::BackToApp => {
                    // From the release pose in `origin`, with `from_tracker`'s radius.
                    let p = progress.value.clamp(0.0, 1.0);
                    let mut t =
                        WindowTransform::from_zoom_progress(1.0 - p, *origin, w, h, corners);
                    let lift = if corners.screen > 0.0 {
                        corners.screen
                    } else {
                        card_radius * 0.6
                    };
                    let drag = lift + (1.0 - t.scale) * card_radius * 0.7;
                    t.corner_radius = lerp(corners.screen, drag, p);
                    t
                }
                NavTarget::Switcher => {
                    // Hold the deck's radius the whole way; `from_zoom_progress` would flash
                    // the card square before the deck rounds it again.
                    let mut t = WindowTransform::from_zoom_progress(
                        1.0 - progress.value,
                        *origin,
                        w,
                        h,
                        corners,
                    );
                    t.corner_radius = card_radius;
                    t
                }
                NavTarget::Home | NavTarget::QuickSwitch(_) => WindowTransform::from_zoom_progress(
                    1.0 - progress.value,
                    *origin,
                    w,
                    h,
                    corners,
                ),
            };
            // Keep the fan while settling so it ends exactly at the switcher layout
            // (fan_around and layout share the peek gap).
            if matches!(target, NavTarget::Switcher) && cards.len() > 1 {
                let mut card_rects = switcher::fan_around(
                    transform.center_x,
                    transform.center_y,
                    transform.scale,
                    cards,
                    1.0,
                    transform.corner_radius,
                    (w, h),
                    corners.mirror,
                );
                card_rects.push(switcher::CardRect {
                    toplevel: *toplevel,
                    center_x: transform.center_x,
                    center_y: transform.center_y,
                    scale: transform.scale,
                    corner_radius: transform.corner_radius,
                    z: 1000,
                    alpha: 1.0,
                    dim: 0.0,
                    row: 0,
                    span: 1.0,
                });
                card_rects.sort_by_key(|r| r.z);
                return Scene {
                    window: None,
                    show_home: true,
                    home_lift: 0.0,
                    home_shift: 0.0,
                    home_recede: None,
                    home_page: 0,
                    ghost: None,
                    dots: None,
                    // Hold full blur so the hand-off doesn't flash a sharp Home.
                    backdrop_blur: 1.0,
                    cards: card_rects,
                };
            }
            Scene {
                window: Some((*toplevel, transform)),
                show_home: true,
                home_lift: 0.0,
                home_shift: 0.0,
                home_recede: None,
                home_page: 0,
                ghost: None,
                dots: None,
                backdrop_blur: match target {
                    NavTarget::Home => grab_backdrop_blur(progress.value),
                    NavTarget::Switcher | NavTarget::BackToApp => 1.0,
                    _ => 0.0,
                },
                cards: Vec::new(),
            }
        }
        UiState::QuickSwitch {
            current,
            prev,
            next,
            offset,
            ..
        } => {
            // Full-height rounded cards sliding as a pair. The current card shifts by
            // `offset` widths; the neighbour sits one card plus gap away.
            const QS_SCALE: f32 = 1.0;
            let gap = w * 0.03;
            let step = w * QS_SCALE + gap;
            let off = offset.value;
            // Anchored to the usable area, where the fullscreen app sits.
            let cur_cx = usable_origin.0 + w / 2.0 + off * w;
            let cy = usable_origin.1 + h / 2.0;
            let mut cards = Vec::with_capacity(2);
            let neighbor = if off > 0.0 {
                prev.as_ref().map(|(t, _)| (*t, cur_cx - step))
            } else if off < 0.0 {
                next.as_ref().map(|(t, _)| (*t, cur_cx + step))
            } else {
                None
            };
            if let Some((tid, cx)) = neighbor {
                cards.push(switcher::CardRect {
                    toplevel: tid,
                    center_x: cx,
                    center_y: cy,
                    scale: QS_SCALE,
                    corner_radius: card_radius,
                    z: 0,
                    alpha: 1.0,
                    dim: 0.0,
                    row: 0,
                    span: 1.0,
                });
            }
            cards.push(switcher::CardRect {
                toplevel: *current,
                center_x: cur_cx,
                center_y: cy,
                scale: QS_SCALE,
                corner_radius: card_radius,
                z: 1,
                alpha: 1.0,
                dim: 0.0,
                row: 0,
                span: 1.0,
            });
            Scene {
                window: None,
                show_home: true,
                home_lift: 0.0,
                home_shift: 0.0,
                home_recede: None,
                home_page: 0,
                ghost: None,
                dots: None,
                backdrop_blur: 0.0,
                cards,
            }
        }
        UiState::Switcher {
            rows,
            row,
            row_pos,
            zoom,
            close,
            carry,
            enter,
            exit_left,
        } => {
            let view = switcher::DeckView {
                rows,
                row_pos: row_pos.value,
                zoom: zoom.value,
                mirror: corners.mirror,
                close: close.map(|c| (c.toplevel, c.progress.value)),
                corner_radius: card_radius,
            };
            let mut card_rects = view.layout((w, h));
            let mut ghost = view.ghost((w, h));
            // From Home the deck rises from below; from a grab `enter` is already 1.
            let travel = 1.0 - enter.value.clamp(0.0, 1.0);
            // Far enough that the front card clears the edge it sits by.
            let (dx, dy) = if *exit_left {
                let away = if corners.mirror { 1.7 } else { -1.7 };
                (travel * w * away, 0.0)
            } else {
                (0.0, travel * h)
            };
            for c in &mut card_rects {
                c.center_x += dx;
                c.center_y += dy;
            }
            if let Some(g) = &mut ghost {
                g.center_x += dx;
                g.center_y += dy;
            }
            if let Some(c) = carry {
                if let Some(r) = card_rects.iter_mut().find(|r| r.toplevel == c.toplevel) {
                    r.center_x += c.dx.value;
                    r.center_y += c.dy.value;
                    r.z = usize::MAX;
                    r.dim = 0.0;
                }
            }
            card_rects.sort_by_key(|r| r.z);
            Scene {
                window: None,
                show_home: true,
                home_lift: 0.0,
                home_shift: 0.0,
                home_recede: None,
                home_page: 0,
                ghost,
                // The overview shows every row; the dots would say it twice.
                dots: Some(Dots {
                    count: rows.len(),
                    current: *row,
                    alpha: enter.value.clamp(0.0, 1.0) * (1.0 - zoom.value * 2.0).clamp(0.0, 1.0),
                }),
                backdrop_blur: enter.value.clamp(0.0, 1.0),
                cards: card_rects,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_state::{OpenMode, UiState, ZoomOrigin};
    use sc_anim::Spring;

    const TEST_SIZE: (i32, i32) = (1224, 2700);
    const TEST_RADIUS: Corners = Corners {
        card: 40.0,
        screen: 0.0,
        mirror: false,
    };

    /// One workspace (plus the empty one), front card first.
    fn deck(cards: Vec<usize>, enter: Spring, exit_left: bool) -> UiState {
        let mut state = UiState::switcher(vec![(cards, 0), (vec![], 0)], 0, enter);
        if let UiState::Switcher { exit_left: e, .. } = &mut state {
            *e = exit_left;
        }
        state
    }

    #[test]
    fn home_state_no_window() {
        let state = UiState::home(0, 1);
        let scene = compute_scene(&state, TEST_SIZE, (0.0, 0.0), TEST_RADIUS);
        assert!(scene.window.is_none());
        assert!(scene.show_home);
    }

    #[test]
    fn home_recedes_with_the_zoom_and_comes_back_on_close() {
        let origin = ZoomOrigin::icon((100.0, 200.0));
        let mut progress = Spring::zoom(0.0, 1.0);
        progress.value = 0.4;
        let opening = UiState::AppOpening {
            toplevel: 0,
            app_id: String::new(),
            progress,
            origin,
            open_mode: OpenMode::Zoom,
        };
        let r = compute_scene(&opening, TEST_SIZE, (0.0, 0.0), TEST_RADIUS)
            .home_recede
            .unwrap();
        assert_eq!(r.pivot, (100.0, 200.0));
        assert!((r.amount - 0.4).abs() < 1e-6);

        let slide = UiState::AppOpening {
            toplevel: 0,
            app_id: String::new(),
            progress,
            origin,
            open_mode: OpenMode::SlideUp,
        };
        assert!(compute_scene(&slide, TEST_SIZE, (0.0, 0.0), TEST_RADIUS)
            .home_recede
            .is_none());

        let over = UiState::AppOpening {
            toplevel: 0,
            app_id: String::new(),
            progress,
            origin,
            open_mode: OpenMode::Fade,
        };
        let scene = compute_scene(&over, TEST_SIZE, (0.0, 0.0), TEST_RADIUS);
        assert!(scene.home_recede.is_none());
        assert!(scene.show_home && scene.window_covers_screen());
        let alpha = scene.window.unwrap().1.alpha;
        assert!(alpha > 0.0 && alpha < 1.0);

        let closing = UiState::AppClosing {
            toplevel: 0,
            app_id: String::new(),
            progress,
            origin,
        };
        let r = compute_scene(&closing, TEST_SIZE, (0.0, 0.0), TEST_RADIUS)
            .home_recede
            .unwrap();
        assert!((r.amount - 0.4).abs() < 1e-6);
    }

    #[test]
    fn app_opening_stops_covering_home_once_fullscreen() {
        // The window reaches fullscreen scale while still AppOpening with
        // show_home true; window_covers_screen() must say home is occluded.
        use crate::ui_state::{transition, UiEvent, ZoomOrigin};

        let mut state = UiState::home(0, 1);
        transition(
            &mut state,
            UiEvent::AppMapped {
                toplevel: 0,
                app_id: "x".into(),
                origin: ZoomOrigin::icon((100.0, 200.0)),
                open_mode: crate::ui_state::OpenMode::Zoom,
            },
        );
        assert!(matches!(state, UiState::AppOpening { .. }));

        let mut scene = compute_scene(&state, TEST_SIZE, (0.0, 0.0), TEST_RADIUS);
        for _ in 0..200 {
            if scene.window_covers_screen() {
                break;
            }
            transition(&mut state, UiEvent::Tick { dt: 1.0 / 60.0 });
            scene = compute_scene(&state, TEST_SIZE, (0.0, 0.0), TEST_RADIUS);
        }

        assert!(
            scene.window_covers_screen(),
            "window never reached fullscreen scale"
        );
        assert!(scene.show_home);
    }

    #[test]
    fn sideways_slide_drags_home_out_to_the_right() {
        use crate::ui_state::{transition, OpenMode, UiEvent, ZoomOrigin};
        let mut state = UiState::home(0, 1);
        transition(
            &mut state,
            UiEvent::AppMapped {
                toplevel: 1,
                app_id: "x".into(),
                origin: ZoomOrigin::icon((0.0, 0.0)),
                open_mode: OpenMode::SlideFromLeft,
            },
        );
        transition(&mut state, UiEvent::Tick { dt: 1.0 / 30.0 });
        let scene = compute_scene(&state, TEST_SIZE, (0.0, 0.0), TEST_RADIUS);
        assert!(scene.show_home);
        assert!(scene.home_shift > 0.0, "shift={}", scene.home_shift);
        let (_, t) = scene.window.expect("card on screen");
        assert!(
            t.center_x < TEST_SIZE.0 as f32 / 2.0,
            "card should still be entering from the left, cx={}",
            t.center_x
        );
    }

    #[test]
    fn zoom_open_leaves_home_where_it_is() {
        use crate::ui_state::{transition, OpenMode, UiEvent, ZoomOrigin};
        let mut state = UiState::home(0, 1);
        transition(
            &mut state,
            UiEvent::AppMapped {
                toplevel: 1,
                app_id: "x".into(),
                origin: ZoomOrigin::icon((100.0, 200.0)),
                open_mode: OpenMode::Zoom,
            },
        );
        transition(&mut state, UiEvent::Tick { dt: 1.0 / 30.0 });
        let scene = compute_scene(&state, TEST_SIZE, (0.0, 0.0), TEST_RADIUS);
        assert_eq!(scene.home_shift, 0.0, "only the sideways slide moves home");
    }

    #[test]
    fn home_bounce_lifts_the_whole_home_screen() {
        use crate::ui_state::{transition, UiEvent};
        let mut state = UiState::home(0, 1);
        assert_eq!(
            compute_scene(&state, TEST_SIZE, (0.0, 0.0), TEST_RADIUS).home_lift,
            0.0
        );
        transition(&mut state, UiEvent::HomeBounce);
        transition(&mut state, UiEvent::Tick { dt: 1.0 / 90.0 });
        let scene = compute_scene(&state, TEST_SIZE, (0.0, 0.0), TEST_RADIUS);
        assert!(scene.home_lift > 0.0, "lift={}", scene.home_lift);
        assert!(scene.show_home);
    }

    #[test]
    fn opening_from_a_card_keeps_the_frosted_backdrop() {
        let mk = |origin| UiState::AppOpening {
            toplevel: 0,
            app_id: "foot".into(),
            progress: sc_anim::Spring::zoom(0.0, 1.0),
            origin,
            open_mode: crate::ui_state::OpenMode::Zoom,
        };
        let card = crate::ui_state::ZoomOrigin::card((200.0, 400.0), 0.62);
        let from_card = compute_scene(&mk(card), TEST_SIZE, (0.0, 0.0), TEST_RADIUS);
        assert_eq!(from_card.backdrop_blur, 1.0);
        assert!(from_card.home_recede.is_none());
        let icon = crate::ui_state::ZoomOrigin::icon((200.0, 400.0));
        let from_icon = compute_scene(&mk(icon), TEST_SIZE, (0.0, 0.0), TEST_RADIUS);
        assert_eq!(from_icon.backdrop_blur, 0.0);
        assert!(from_icon.home_recede.is_some());
    }

    #[test]
    fn switcher_backdrop_blur_ramps_with_the_entrance() {
        let mk = |enter: f32| deck(vec![0, 1], sc_anim::Spring::new(enter), false);
        let opening = compute_scene(&mk(0.0), TEST_SIZE, (0.0, 0.0), TEST_RADIUS);
        let settled = compute_scene(&mk(1.0), TEST_SIZE, (0.0, 0.0), TEST_RADIUS);
        assert_eq!(opening.backdrop_blur, 0.0);
        assert_eq!(settled.backdrop_blur, 1.0);
        assert_eq!(
            compute_scene(&UiState::home(0, 1), TEST_SIZE, (0.0, 0.0), TEST_RADIUS).backdrop_blur,
            0.0
        );
    }

    #[test]
    fn settling_into_the_switcher_stays_blurred() {
        for cards in [vec![], vec![0, 1]] {
            let state = UiState::Settling {
                toplevel: 0,
                app_id: "x".into(),
                target: sc_input::NavTarget::Switcher,
                progress: sc_anim::Spring::new(0.2),
                origin: crate::ui_state::ZoomOrigin::icon((0.0, 0.0)),
                cards,
            };
            let scene = compute_scene(&state, TEST_SIZE, (0.0, 0.0), TEST_RADIUS);
            assert_eq!(scene.backdrop_blur, 1.0);
        }
    }

    #[test]
    fn switcher_deck_rises_from_below_while_entering() {
        let mut entering = sc_anim::Spring::new(0.0);
        entering.retarget(1.0);
        let state = deck(vec![0, 1], entering, false);
        let rising = compute_scene(&state, TEST_SIZE, (0.0, 0.0), TEST_RADIUS);
        let at_rest = compute_scene(
            &deck(vec![0, 1], sc_anim::Spring::new(1.0), false),
            TEST_SIZE,
            (0.0, 0.0),
            TEST_RADIUS,
        );
        for (r, rest) in rising.cards.iter().zip(at_rest.cards.iter()) {
            assert_eq!(r.toplevel, rest.toplevel);
            assert!(
                (r.center_y - rest.center_y - TEST_SIZE.1 as f32).abs() < 1.0,
                "card {} at {} vs rest {}",
                r.toplevel,
                r.center_y,
                rest.center_y
            );
        }
    }

    #[test]
    fn slide_enters_from_the_left_edge_as_home_leaves_right() {
        let (w, h) = (TEST_SIZE.0 as f32, TEST_SIZE.1 as f32);
        let start = WindowTransform::slide_in_from_left(0.0, w, h, TEST_RADIUS);
        assert!(
            (start.center_x + w * 0.5).abs() < 1.0,
            "cx={}",
            start.center_x
        );
        assert_eq!(home_slide_out(0.0, w), 0.0);
        assert!(start.corner_radius > 0.0, "rounded while travelling");
        let end = WindowTransform::slide_in_from_left(1.0, w, h, TEST_RADIUS);
        assert!((end.center_x - w / 2.0).abs() < 1.0);
        assert!((end.center_y - h / 2.0).abs() < 1.0);
        assert!(end.corner_radius < 0.01);
        assert!((home_slide_out(1.0, w) - w).abs() < 1.0);
        // One sheet: always exactly one screen apart.
        for p in [0.0, 0.25, 0.5, 0.75, 1.0] {
            let card = WindowTransform::slide_in_from_left(p, w, h, TEST_RADIUS);
            let home_cx = w / 2.0 + home_slide_out(p, w);
            assert!(
                (home_cx - card.center_x - w).abs() < 0.01,
                "p={p}: home {home_cx} vs card {}",
                card.center_x
            );
        }
    }

    #[test]
    fn app_state_fullscreen() {
        let state = UiState::App {
            toplevel: 0,
            app_id: "x".into(),
        };
        let scene = compute_scene(&state, TEST_SIZE, (0.0, 0.0), TEST_RADIUS);
        let (_, transform) = scene.window.unwrap();
        assert!((transform.scale - 1.0).abs() < 0.001);
        assert!(!scene.show_home);
    }

    #[test]
    fn grab_blur_is_full_until_the_go_home_band() {
        use sc_input::thresholds as th;
        assert_eq!(grab_backdrop_blur(0.0), 1.0);
        assert_eq!(grab_backdrop_blur(th::SWITCHER_REVEAL_PROGRESS), 1.0);
        assert_eq!(grab_backdrop_blur(0.25), 1.0);
        assert_eq!(grab_backdrop_blur(th::HOME_MIN_PROGRESS), 1.0);
        assert!(grab_backdrop_blur(0.5) > 0.4);
        assert_eq!(grab_backdrop_blur(2.0 / 3.0), 0.0);
    }

    #[test]
    fn grabbing_shows_blurred_home_immediately() {
        let mut tracker = Tracker::begin(sc_input::Pt { x: 0.5, y: 0.99 });
        tracker.current = sc_input::Pt { x: 0.5, y: 0.96 };
        let state = UiState::Grabbing {
            toplevel: 0,
            app_id: "x".into(),
            tapped: false,
            tracker,
            cards: Vec::new(),
        };
        let scene = compute_scene(&state, TEST_SIZE, (0.0, 0.0), TEST_RADIUS);
        assert!(scene.show_home);
        assert!(scene.backdrop_blur > 0.0);
    }

    #[test]
    fn tracker_pivot_from_finger() {
        let (w, h) = (TEST_SIZE.0 as f32, TEST_SIZE.1 as f32);
        let mut tracker = Tracker::begin(sc_input::Pt { x: 0.5, y: 0.95 });
        tracker.current = sc_input::Pt { x: 0.5, y: 0.7 };
        let t = WindowTransform::from_tracker(&tracker, w, h, TEST_RADIUS);
        assert!(t.scale < 1.0);
        let finger_y = 0.7 * h;
        assert!(t.center_y < finger_y);
        assert!(t.corner_radius > 0.0);
    }

    #[test]
    fn settling_back_to_app_starts_at_the_release_pose() {
        let (w, h) = (TEST_SIZE.0 as f32, TEST_SIZE.1 as f32);
        let mut tracker = Tracker::begin(sc_input::Pt { x: 0.5, y: 0.95 });
        tracker.current = sc_input::Pt { x: 0.3, y: 0.85 };
        let pose = WindowTransform::from_tracker(&tracker, w, h, TEST_RADIUS);
        let settle = |p: f32| {
            let state = UiState::Settling {
                toplevel: 0,
                app_id: "x".into(),
                target: sc_input::NavTarget::BackToApp,
                progress: sc_anim::Spring::new(p),
                origin: crate::ui_state::ZoomOrigin::card(
                    (pose.center_x, pose.center_y),
                    pose.scale,
                ),
                cards: Vec::new(),
            };
            compute_scene(&state, TEST_SIZE, (0.0, 0.0), TEST_RADIUS)
                .window
                .unwrap()
                .1
        };
        let start = settle(1.0);
        assert!((start.scale - pose.scale).abs() < 1e-4);
        assert!((start.center_x - pose.center_x).abs() < 1e-3);
        assert!((start.center_y - pose.center_y).abs() < 1e-3);
        assert!((start.corner_radius - pose.corner_radius).abs() < 1e-3);
        let end = settle(0.0);
        assert_eq!(
            (end.scale, end.center_x, end.center_y),
            (1.0, w / 2.0, h / 2.0)
        );
    }

    #[test]
    fn tracker_no_movement_stays_fullscreen() {
        let (w, h) = (TEST_SIZE.0 as f32, TEST_SIZE.1 as f32);
        let tracker = Tracker::begin(sc_input::Pt { x: 0.5, y: 0.95 });
        let t = WindowTransform::from_tracker(&tracker, w, h, TEST_RADIUS);
        assert!((t.scale - 1.0).abs() < 0.001);
    }

    #[test]
    fn a_known_panel_leaves_and_reaches_fullscreen_at_its_own_corners() {
        let (w, h) = (TEST_SIZE.0 as f32, TEST_SIZE.1 as f32);
        let c = Corners {
            mirror: false,
            card: 40.0,
            screen: 100.0,
        };
        let still = Tracker::begin(sc_input::Pt { x: 0.5, y: 0.95 });
        assert_eq!(
            WindowTransform::from_tracker(&still, w, h, c).corner_radius,
            100.0
        );
        let origin = crate::ui_state::ZoomOrigin::icon((100.0, 100.0));
        assert_eq!(
            WindowTransform::from_zoom_progress(1.0, origin, w, h, c).corner_radius,
            100.0
        );
        assert_eq!(WindowTransform::slide_up(1.0, w, h, c).corner_radius, 100.0);
        // Square panel: unchanged curves.
        assert_eq!(
            WindowTransform::from_zoom_progress(1.0, origin, w, h, TEST_RADIUS).corner_radius,
            0.0
        );
    }

    #[test]
    fn grabbing_band_b_unfolds_live_fan() {
        let mut tracker = Tracker::begin(sc_input::Pt { x: 0.5, y: 0.95 });
        tracker.current = sc_input::Pt { x: 0.5, y: 0.75 }; // band B
        let state = UiState::Grabbing {
            toplevel: 7,
            app_id: "x".into(),
            tapped: false,
            tracker,
            cards: vec![7, 3, 1],
        };
        let scene = compute_scene(&state, TEST_SIZE, (0.0, 0.0), TEST_RADIUS);
        assert!(scene.window.is_none(), "fan uses the card path, not window");
        assert_eq!(scene.cards.len(), 3, "front + two neighbours");
        let front = scene.cards.iter().max_by_key(|c| c.z).unwrap();
        assert_eq!(front.toplevel, 7);
        assert_eq!(front.alpha, 1.0);
        assert!(scene.cards.iter().all(|c| c.corner_radius > 0.0));
        let nb = scene.cards.iter().find(|c| c.toplevel == 3).unwrap();
        assert!(nb.alpha > 0.9, "neighbour visible in mid-band");
    }

    fn fan_neighbour_alpha(up: f32) -> Option<f32> {
        let mut tracker = Tracker::begin(sc_input::Pt { x: 0.5, y: 0.95 });
        tracker.current = sc_input::Pt {
            x: 0.5,
            y: 0.95 - up,
        };
        let state = UiState::Grabbing {
            toplevel: 7,
            app_id: "x".into(),
            tapped: false,
            tracker,
            cards: vec![7, 3, 1],
        };
        let scene = compute_scene(&state, TEST_SIZE, (0.0, 0.0), TEST_RADIUS);
        scene
            .cards
            .iter()
            .find(|c| c.toplevel == 3)
            .map(|c| c.alpha)
    }

    #[test]
    fn grabbing_fan_fades_in_and_out_at_band_edges() {
        assert!(fan_neighbour_alpha(0.05).is_none());
        let a_in = fan_neighbour_alpha(0.15).expect("fan present");
        assert!(a_in > 0.0 && a_in < 1.0, "fade-in alpha was {a_in}");
        assert!((fan_neighbour_alpha(0.23).expect("fan present") - 1.0).abs() < 1e-6);
        let a_out = fan_neighbour_alpha(0.32).expect("fan present");
        assert!(a_out > 0.0 && a_out < 1.0, "fade-out alpha was {a_out}");
    }

    #[test]
    fn grabbing_band_a_keeps_single_window() {
        let mut tracker = Tracker::begin(sc_input::Pt { x: 0.5, y: 0.95 });
        tracker.current = sc_input::Pt { x: 0.5, y: 0.92 };
        let state = UiState::Grabbing {
            toplevel: 7,
            app_id: "x".into(),
            tapped: false,
            tracker,
            cards: vec![7, 3, 1],
        };
        let scene = compute_scene(&state, TEST_SIZE, (0.0, 0.0), TEST_RADIUS);
        assert!(scene.window.is_some());
        assert!(scene.cards.is_empty());
    }

    #[test]
    fn quick_switch_cards_are_rounded_and_scaled() {
        use sc_anim::Spring;
        let mut offset = Spring::new(0.0);
        offset.value = -0.2;
        let state = UiState::QuickSwitch {
            current: 1,
            current_app: "a".into(),
            prev: Some((2, "b".into())),
            next: Some((3, "c".into())),
            offset,
            commit: None,
            releasing: false,
            start_x: 0.0,
            origin: sc_input::Pt { x: 0.5, y: 0.95 },
        };
        let scene = compute_scene(&state, TEST_SIZE, (0.0, 0.0), TEST_RADIUS);
        assert_eq!(scene.cards.len(), 2, "current + revealed neighbour");
        assert!(scene
            .cards
            .iter()
            .all(|c| (c.scale - 1.0).abs() < 1e-6 && c.corner_radius > 0.0));
        let cur = scene.cards.iter().find(|c| c.toplevel == 1).unwrap();
        let nb = scene.cards.iter().find(|c| c.toplevel == 3).unwrap();
        assert!((nb.center_x - cur.center_x).abs() > TEST_SIZE.0 as f32 * 0.9);
    }

    #[test]
    fn dismissed_deck_slides_off_the_left_edge() {
        let mk =
            |enter: f32, exit_left: bool| deck(vec![0, 1], sc_anim::Spring::new(enter), exit_left);
        let at_rest = compute_scene(&mk(1.0, true), TEST_SIZE, (0.0, 0.0), TEST_RADIUS);
        let gone = compute_scene(&mk(0.0, true), TEST_SIZE, (0.0, 0.0), TEST_RADIUS);
        let w = TEST_SIZE.0 as f32;
        for (a, b) in at_rest.cards.iter().zip(&gone.cards) {
            assert!(b.center_x < a.center_x, "cards travel left");
            assert!(b.center_x + w * b.scale / 2.0 < 0.0);
            assert_eq!(b.center_y, a.center_y, "no vertical travel on this exit");
        }
        assert_eq!(gone.backdrop_blur, 0.0, "home unblurs as the deck leaves");
    }

    #[test]
    fn switcher_scene_has_cards_back_to_front() {
        let state = deck(vec![0, 1, 2], sc_anim::Spring::new(1.0), false);
        let scene = compute_scene(&state, TEST_SIZE, (0.0, 0.0), TEST_RADIUS);
        assert_eq!(scene.cards.len(), 3);
        assert!(scene.show_home);
        assert!(scene.window.is_none());
        assert!(scene.cards[0].z < scene.cards[1].z);
        assert!(scene.cards[1].z < scene.cards[2].z);
        assert_eq!(
            scene.dots,
            Some(Dots {
                count: 2,
                current: 0,
                alpha: 1.0
            })
        );
        assert!(scene.ghost.is_some(), "the empty workspace peeks in below");
    }

    #[test]
    fn a_carried_card_rides_above_the_rest_by_its_offset() {
        let mut state = deck(vec![0, 1, 2], Spring::new(1.0), false);
        let rest = compute_scene(&state, TEST_SIZE, (0.0, 0.0), TEST_RADIUS);
        if let UiState::Switcher { carry, .. } = &mut state {
            let mut c = crate::ui_state::Carry::held(1);
            c.pin(30.0, 400.0);
            *carry = Some(c);
        }
        let scene = compute_scene(&state, TEST_SIZE, (0.0, 0.0), TEST_RADIUS);
        let top = scene.cards.last().unwrap();
        let was = rest.cards.iter().find(|c| c.toplevel == 1).unwrap();
        assert_eq!(top.toplevel, 1);
        assert_eq!(
            (top.center_x, top.center_y),
            (was.center_x + 30.0, was.center_y + 400.0)
        );
    }

    #[test]
    fn dots_fade_out_into_the_overview() {
        let mut state = deck(vec![0, 1], Spring::new(1.0), false);
        if let UiState::Switcher { zoom, .. } = &mut state {
            zoom.value = 1.0;
        }
        let scene = compute_scene(&state, TEST_SIZE, (0.0, 0.0), TEST_RADIUS);
        assert_eq!(scene.dots.unwrap().alpha, 0.0);
    }

    #[test]
    fn a_mirrored_deck_leaves_by_the_right_edge() {
        let mirrored = Corners {
            mirror: true,
            ..TEST_RADIUS
        };
        let state = deck(vec![0, 1], Spring::new(0.0), true);
        let gone = compute_scene(&state, TEST_SIZE, (0.0, 0.0), mirrored);
        let w = TEST_SIZE.0 as f32;
        assert!(gone
            .cards
            .iter()
            .all(|c| c.center_x - w * c.scale / 2.0 > w));
    }
}
