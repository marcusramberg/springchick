//! Writes a phone's bar in each of its states, in both themes, as PNGs:
//! `cargo run -p sc-status --example bar [DIR]`, `target/preview` by default.

use std::path::Path;

use sc_config::style::RAIL_BAR;
use sc_config::Theme;
use sc_skia::{fill, rgba};
use sc_status::{rail, Cellular, Status, Wifi};
use skia_safe::{surfaces, Canvas, EncodedImageFormat, Font, Rect};

const SCALE: f32 = 3.0;
const WIDTH: f32 = 390.0;
const LABEL: f32 = 20.0;
const GAP: f32 = 12.0;

fn light() -> Theme {
    Theme {
        background: 0xf7f4ee,
        surface: 0xfdfcf8,
        foreground: 0x1a1814,
        muted: 0x7c7469,
        dim: 0xa39d92,
        badge: 0xb83c3c,
        warning: 0xb35800,
        positive: 0x2f7d4c,
        charging: 0x2f6fc0,
        ..Theme::default()
    }
}

fn connected(strength: u8) -> Option<Wifi> {
    Some(Wifi::Connected {
        strength,
        online: true,
    })
}

fn bars(quality: u8) -> Option<Cellular> {
    Some(Cellular::Registered { quality })
}

fn states() -> Vec<(&'static str, Status)> {
    let phone = |battery: (f32, bool), wifi, cellular| Status {
        battery: Some(battery),
        wifi,
        cellular,
        ..Status::default()
    };
    let offline = Some(Wifi::Connected {
        strength: 90,
        online: false,
    });
    vec![
        (
            "78%, Wi-Fi, 4 bars",
            phone((78.0, false), connected(90), bars(90)),
        ),
        (
            "charging at 54%",
            phone((54.0, true), connected(90), bars(90)),
        ),
        ("low: 22%", phone((22.0, false), connected(90), bars(60))),
        ("critical: 6%", phone((6.0, false), connected(90), bars(60))),
        ("full", phone((100.0, false), connected(90), bars(90))),
        (
            "Wi-Fi weak, 2 bars",
            phone((64.0, false), connected(20), bars(40)),
        ),
        (
            "Wi-Fi connecting",
            phone((64.0, false), Some(Wifi::Connecting), bars(60)),
        ),
        (
            "Wi-Fi joined, no internet",
            phone((64.0, false), offline, bars(60)),
        ),
        (
            "Wi-Fi off, on cellular",
            phone((64.0, false), Some(Wifi::Off), bars(90)),
        ),
        (
            "cellular searching",
            phone((64.0, false), connected(90), Some(Cellular::Searching)),
        ),
        (
            "no cellular service",
            phone((64.0, false), connected(90), Some(Cellular::NoService)),
        ),
        (
            "both radios off",
            phone((64.0, false), Some(Wifi::Off), Some(Cellular::Off)),
        ),
        (
            "no modem, no battery",
            Status {
                wifi: connected(90),
                ..Status::default()
            },
        ),
    ]
}

fn sheet(canvas: &Canvas, theme: &Theme, font: &mut Font) {
    let states = states();
    canvas.scale((SCALE, SCALE));
    canvas.clear(rgba(theme.surface, 1.0));
    for (i, (label, status)) in states.iter().enumerate() {
        let top = GAP + i as f32 * (LABEL + RAIL_BAR + GAP);
        font.set_size(11.0);
        canvas.draw_str(
            label,
            (GAP, top + 13.0),
            font,
            &fill(rgba(theme.muted, 1.0)),
        );
        canvas.save();
        canvas.translate((GAP, top + LABEL));
        let strip = Rect::from_wh(WIDTH, RAIL_BAR);
        canvas.draw_rect(strip, &fill(rgba(theme.background, 1.0)));
        // Mid-step, so a connection in progress shows some of its bars.
        rail::bar(
            canvas,
            (WIDTH, RAIL_BAR),
            "14:37",
            status,
            theme,
            font,
            Some(0.7),
            None,
        );
        canvas.restore();
    }
}

fn main() {
    let dir = std::env::args().nth(1).unwrap_or("target/preview".into());
    let dir = Path::new(&dir);
    std::fs::create_dir_all(dir).expect("the preview's directory");
    let face = sc_fonts::typeface(sc_fonts::PLEX_MONO, "monospace").expect("a mono typeface");
    let mut font = Font::from_typeface(face, rail::CLOCK_SIZE);
    font.set_subpixel(true);
    let rows = states().len() as f32;
    let size = (WIDTH + 2.0 * GAP, GAP + rows * (LABEL + RAIL_BAR + GAP));
    for (look, theme) in [("dark", Theme::default()), ("light", light())] {
        let px = ((size.0 * SCALE) as i32, (size.1 * SCALE) as i32);
        let mut surface = surfaces::raster_n32_premul(px).expect("a surface");
        sheet(surface.canvas(), &theme, &mut font);
        let png = surface
            .image_snapshot()
            .encode(None, EncodedImageFormat::PNG, None)
            .expect("a png");
        let path = dir.join(format!("bar-{look}.png"));
        std::fs::write(&path, png.as_bytes()).expect("the preview written");
        println!("{}", path.display());
    }
}
