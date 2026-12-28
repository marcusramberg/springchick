use std::f64::consts::PI;

use gtk::prelude::*;
use gtk::{cairo, gdk};
use sc_config::style::radius;
use sc_config::Theme;

pub const BAR: i32 = 40;
pub const CONTROL: i32 = 28;
pub const GAP: i32 = 4;
pub const END: i32 = 8;
const ICON: i32 = 16;
const STROKE: f64 = 2.0;
const HOVER: f32 = 0.027;
const BORDER: f32 = 0.08;
const HAIRLINE: f32 = 0.16;
const SOFT: f32 = 0.1;
const CHOSEN: f32 = 0.18;
const SELECTION: f32 = 0.35;
const OVER_VIDEO: f32 = 0.75;
const PAPER: u32 = 0xff_ffff;

fn channels(colour: u32) -> [u8; 3] {
    [(colour >> 16) as u8, (colour >> 8) as u8, colour as u8]
}

fn mix(from: u32, to: u32, t: f32) -> u32 {
    let (a, b) = (channels(from), channels(to));
    let t = t.clamp(0.0, 1.0);
    (0..3).fold(0, |all, i| {
        let c = f32::from(a[i]) + (f32::from(b[i]) - f32::from(a[i])) * t;
        (all << 8) | c.round() as u32
    })
}

fn hex(colour: u32) -> String {
    format!("#{:06x}", colour & 0xff_ffff)
}

fn washed(colour: u32, alpha: f32) -> String {
    let [r, g, b] = channels(colour);
    format!("rgba({r},{g},{b},{alpha})")
}

pub fn page_ground(uri: &str, theme: &Theme) -> u32 {
    if uri.is_empty() || uri == "about:blank" {
        theme.surface
    } else {
        PAPER
    }
}

pub fn rgba(colour: u32) -> gdk::RGBA {
    let [r, g, b] = channels(colour);
    gdk::RGBA::new(
        f32::from(r) / 255.0,
        f32::from(g) / 255.0,
        f32::from(b) / 255.0,
        1.0,
    )
}

pub fn css(theme: &Theme) -> String {
    let background = hex(theme.background);
    let surface = hex(theme.surface);
    let foreground = hex(theme.foreground);
    let muted = hex(theme.muted);
    let dim = hex(theme.dim);
    let accent = hex(theme.accent);
    let hover = hex(mix(theme.surface, theme.foreground, HOVER));
    let border = hex(mix(theme.surface, theme.foreground, BORDER));
    let line = washed(theme.foreground, HAIRLINE);
    let soft = washed(theme.foreground, SOFT);
    let chosen = washed(theme.foreground, CHOSEN);
    let lit = hex(mix(theme.muted, theme.foreground, 0.3));
    let waits = hex(theme.charging);
    let wrong = hex(mix(theme.danger, theme.foreground, 0.3));
    let selection = washed(theme.accent, SELECTION);
    let over = washed(theme.background, OVER_VIDEO);
    let corner = radius::WINDOW;
    // GTK's `min-height` leaves out the border.
    let field = CONTROL - 2;
    let extra = GAP;
    format!(
        "\
window.webxy {{
  background: {background};
  color: {foreground};
  box-shadow: none;
  border: none;
  border-radius: 0;
}}
.webxy-bar {{
  min-height: {BAR}px;
  padding: 0 {END}px;
  background: none;
  border: none;
  box-shadow: none;
}}
button.webxy-button {{
  min-width: {CONTROL}px;
  min-height: {CONTROL}px;
  margin: 0;
  padding: 0;
  background: none;
  border: none;
  border-radius: {corner}px;
  box-shadow: none;
  outline: 0 solid transparent;
  color: {foreground};
  transition: none;
}}
button.webxy-button:hover {{
  background: {hover};
}}
button.webxy-button:disabled,
button.webxy-button:disabled > * {{
  background: none;
  color: {dim};
  opacity: 1;
  filter: none;
}}
button.webxy-button:focus-visible {{
  outline: 2px solid {accent};
  outline-offset: -2px;
}}
entry.webxy-field {{
  min-height: {field}px;
  margin: 0 0 0 {extra}px;
  padding: 0 10px;
  background: {surface};
  border: 1px solid {border};
  border-radius: {corner}px;
  box-shadow: none;
  outline: none;
  color: {foreground};
  caret-color: {foreground};
  font-family: \"IBM Plex Mono\", monospace;
  font-size: 13px;
  transition: none;
}}
entry.webxy-field:focus-within {{
  border-color: {accent};
  box-shadow: none;
  outline: none;
}}
entry.webxy-field > text {{
  min-height: 0;
  margin: 0;
  padding: 0;
  background: none;
}}
entry.webxy-field > text > placeholder {{
  color: {muted};
}}
entry.webxy-field > text > selection {{
  background-color: {selection};
  color: {foreground};
}}
label.webxy-notice {{
  padding: 0 12px 8px;
  color: {muted};
  font-family: \"IBM Plex Mono\", monospace;
  font-size: 12px;
}}
.webxy-scrim {{
  background: rgba(0,0,0,0.4);
}}
.webxy-drawer {{
  padding: 10px;
  background: {surface};
  border-radius: {corner}px;
  box-shadow: 0 0 0 1px {line}, 0 18px 40px rgba(0,0,0,0.3);
  outline: none;
  color: {foreground};
  font-family: \"IBM Plex Mono\", monospace;
  font-size: 12.5px;
}}
button.webxy-button.open {{
  background: {surface};
  border-radius: {corner}px {corner}px 0 0;
  box-shadow: 0 0 0 1px {line};
}}
.webxy-joint {{
  background: {surface};
}}
.webxy-title {{
  margin: 2px 4px 10px;
  font-family: \"IBM Plex Sans\", sans-serif;
  font-size: 15px;
  font-weight: 600;
}}
.webxy-section {{
  margin: 0 4px 4px;
  color: {muted};
  font-family: \"IBM Plex Sans\", sans-serif;
  font-size: 12px;
}}
.webxy-line {{
  min-height: 20px;
  padding: 5px 6px 5px 28px;
}}
.webxy-name {{
  color: {muted};
}}
.webxy-small,
.webxy-note,
.webxy-key,
.webxy-wrong {{
  font-size: 11px;
}}
.webxy-small,
.webxy-note {{
  color: {muted};
}}
.webxy-note {{
  padding: 4px 6px 0 28px;
}}
.webxy-wrong {{
  margin-top: 4px;
  color: {wrong};
}}
.webxy-mark {{
  color: {accent};
}}
.webxy-prompt {{
  margin: 2px 4px 6px 28px;
  padding: 6px 8px 8px;
  border-left: 2px solid {waits};
}}
.webxy-foot {{
  margin-top: 8px;
  padding-top: 4px;
  border-top: 1px solid {line};
}}
.webxy-foot > .webxy-small {{
  margin-left: 4px;
}}
.webxy-drawer button {{
  min-width: 0;
  min-height: 20px;
  margin: 0;
  padding: 5px 6px;
  background: none;
  border: none;
  border-radius: {corner}px;
  box-shadow: none;
  outline: 0 solid transparent;
  color: {foreground};
  font-weight: normal;
  transition: none;
}}
.webxy-drawer button.webxy-row {{
  padding-left: 28px;
}}
.webxy-drawer button.webxy-word {{
  padding: 5px 12px;
}}
.webxy-drawer button.webxy-hint {{
  padding: 3px 4px;
  margin-right: 4px;
}}
.webxy-drawer button.webxy-other {{
  margin: 0 0 4px 24px;
}}
.webxy-drawer button.webxy-other.webxy-word {{
  margin-left: 22px;
  padding-left: 6px;
}}
.webxy-drawer button.finger {{
  min-height: 34px;
}}
.webxy-drawer button:hover {{
  background: {hover};
}}
.webxy-drawer button.webxy-row.soft {{
  background: {soft};
}}
.webxy-drawer button.webxy-row.chosen {{
  background: {chosen};
}}
.webxy-row .webxy-small {{
  color: {lit};
}}
.webxy-drawer button.yes {{
  color: {accent};
}}
.webxy-drawer button:focus-visible {{
  outline: 2px solid {accent};
  outline-offset: -2px;
}}
.webxy-page {{
  background: {surface};
  border-radius: {corner}px {corner}px 0 0;
}}
.webxy-page.fullscreen {{
  background: #000000;
  border-radius: 0;
}}
window.webxy-pip {{
  background: #000000;
}}
.webxy-pip button.webxy-button {{
  margin: {GAP}px;
  background: {over};
}}
"
    )
}

pub fn install(theme: &Theme) {
    let Some(display) = gdk::Display::default() else {
        return;
    };
    if let Some(settings) = gtk::Settings::default() {
        settings.set_gtk_application_prefer_dark_theme(true);
    }
    let provider = gtk::CssProvider::new();
    provider.load_from_data(&css(theme));
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Back,
    Forward,
    Reload,
    Key,
    Float,
    Play,
    Pause,
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Stroke {
    Line(&'static [(f64, f64)]),
    Arc((f64, f64), f64, f64, f64),
}

impl Icon {
    fn strokes(self) -> &'static [Stroke] {
        match self {
            Icon::Back => &[Stroke::Line(&[(10.0, 4.0), (6.0, 8.0), (10.0, 12.0)])],
            Icon::Forward => &[Stroke::Line(&[(6.0, 4.0), (10.0, 8.0), (6.0, 12.0)])],
            Icon::Reload => &[
                Stroke::Arc((8.0, 8.0), 5.5, 45.0, 300.0),
                Stroke::Line(&[(13.5, 2.0), (13.5, 6.0), (9.5, 6.0)]),
            ],
            Icon::Key => &[
                Stroke::Arc((10.3, 5.7), 3.6, 0.0, 360.0),
                Stroke::Line(&[(7.7, 8.3), (2.0, 14.0)]),
                Stroke::Line(&[(4.0, 12.0), (6.0, 14.0)]),
            ],
            Icon::Float => &[
                Stroke::Line(&[
                    (7.0, 13.0),
                    (2.0, 13.0),
                    (2.0, 3.0),
                    (14.0, 3.0),
                    (14.0, 6.0),
                ]),
                Stroke::Line(&[
                    (10.0, 9.0),
                    (14.0, 9.0),
                    (14.0, 13.0),
                    (10.0, 13.0),
                    (10.0, 9.0),
                ]),
            ],
            Icon::Play => &[Stroke::Line(&[
                (5.0, 3.0),
                (13.0, 8.0),
                (5.0, 13.0),
                (5.0, 3.0),
            ])],
            Icon::Pause => &[
                Stroke::Line(&[(5.0, 3.0), (5.0, 13.0)]),
                Stroke::Line(&[(11.0, 3.0), (11.0, 13.0)]),
            ],
            Icon::Close => &[
                Stroke::Line(&[(4.0, 4.0), (12.0, 12.0)]),
                Stroke::Line(&[(12.0, 4.0), (4.0, 12.0)]),
            ],
        }
    }
}

fn draw(icon: Icon, cr: &cairo::Context, width: i32, height: i32, colour: &gdk::RGBA) {
    let size = f64::from(ICON);
    cr.translate(
        ((f64::from(width) - size) / 2.0).round(),
        ((f64::from(height) - size) / 2.0).round(),
    );
    cr.set_source_rgba(
        f64::from(colour.red()),
        f64::from(colour.green()),
        f64::from(colour.blue()),
        f64::from(colour.alpha()),
    );
    cr.set_line_width(STROKE);
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_join(cairo::LineJoin::Round);
    for stroke in icon.strokes() {
        cr.new_sub_path();
        match *stroke {
            Stroke::Line(points) => {
                for &(x, y) in points {
                    cr.line_to(x, y);
                }
            }
            Stroke::Arc((x, y), r, from, to) => {
                cr.arc(x, y, r, from * PI / 180.0, to * PI / 180.0);
            }
        }
    }
    let _ = cr.stroke();
}

fn picture(icon: Icon) -> gtk::DrawingArea {
    let picture = gtk::DrawingArea::builder()
        .content_width(ICON)
        .content_height(ICON)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .build();
    picture.set_draw_func(move |area, cr, width, height| {
        draw(icon, cr, width, height, &area.color());
    });
    picture
}

pub fn set_icon(button: &gtk::Button, icon: Icon) {
    button.set_child(Some(&picture(icon)));
}

pub fn button(icon: Icon, tip: &str) -> gtk::Button {
    let button = gtk::Button::builder()
        .child(&picture(icon))
        .tooltip_text(tip)
        .has_frame(false)
        .valign(gtk::Align::Center)
        .build();
    button.add_css_class("webxy-button");
    button
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mix_runs_from_one_colour_to_the_other() {
        assert_eq!(mix(0x102030, 0xffffff, 0.0), 0x102030);
        assert_eq!(mix(0x102030, 0xffffff, 1.0), 0xffffff);
        assert_eq!(mix(0x000000, 0xff8000, 0.5), 0x804000);
        assert_eq!(mix(0x000000, 0xffffff, 7.0), 0xffffff);
    }

    #[test]
    fn the_derived_colours_are_the_designs_on_the_default_theme() {
        let theme = Theme::default();
        assert_eq!(mix(theme.surface, theme.foreground, HOVER), 0x201e1a);
        let border = channels(mix(theme.surface, theme.foreground, BORDER));
        for (got, want) in border.into_iter().zip(channels(0x2c2924)) {
            assert!(got.abs_diff(want) <= 1, "{border:?}");
        }
    }

    #[test]
    fn colours_are_written_as_css() {
        assert_eq!(hex(0x0a0b0c), "#0a0b0c");
        assert_eq!(washed(0x4a9f82, 0.35), "rgba(74,159,130,0.35)");
    }

    #[test]
    fn the_sheet_takes_its_colours_from_the_theme() {
        let theme = Theme {
            background: 0x010203,
            surface: 0x111213,
            foreground: 0xa1a2a3,
            muted: 0x717273,
            dim: 0x414243,
            accent: 0x00ff00,
            ..Theme::default()
        };
        let sheet = css(&theme);
        for colour in [
            "#010203", "#111213", "#a1a2a3", "#717273", "#414243", "#00ff00",
        ] {
            assert!(sheet.contains(colour), "{colour}");
        }
        assert!(!sheet.contains("#141210"));
        assert!(sheet.contains("border-radius: 4px 4px 0 0"));
        assert_eq!(sheet.matches('{').count(), sheet.matches('}').count());
    }

    #[test]
    fn only_an_empty_page_is_on_the_surface() {
        let theme = Theme::default();
        assert_eq!(page_ground("about:blank", &theme), theme.surface);
        assert_eq!(page_ground("", &theme), theme.surface);
        assert_eq!(page_ground("https://example.com/", &theme), PAPER);
    }

    #[test]
    fn every_icon_stays_inside_its_box() {
        let inside = |v: f64| (STROKE / 2.0..=f64::from(ICON) - STROKE / 2.0).contains(&v);
        for icon in [
            Icon::Back,
            Icon::Forward,
            Icon::Reload,
            Icon::Key,
            Icon::Float,
            Icon::Play,
            Icon::Pause,
            Icon::Close,
        ] {
            for stroke in icon.strokes() {
                match *stroke {
                    Stroke::Line(points) => {
                        assert!(points.iter().all(|&(x, y)| inside(x) && inside(y)));
                    }
                    Stroke::Arc((x, y), r, ..) => {
                        assert!(inside(x - r) && inside(x + r) && inside(y - r) && inside(y + r));
                    }
                }
            }
        }
    }
}
