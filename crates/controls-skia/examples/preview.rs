//! The spec's bench as PNGs: the Wi-Fi drawer in each of the machine's
//! states, beside a rail, in both themes.
//!
//!     cargo run -p controls-skia --example preview [DIR]
//!
//! DIR is `target/preview` unless given.

use std::path::Path;

use controls_model::SecretString;
use controls_shell::{metrics, Key, Shell, DESK_DIM};
use controls_skia::{drawer, icons, Fonts, Ink, Theme};
use controls_wifi::{AccessPoint, Event, Icon, Snapshot, Tool};
use skia_safe::{surfaces, Canvas, Color, EncodedImageFormat, Paint, RRect, Rect};

const SCALE: f32 = 2.0;
/// The bench's screen, logical px.
const SCREEN: (f32, f32) = (420.0, 500.0);
const RAIL: f32 = 32.0;

const OPEN: u32 = 0;
const PSK: u32 = 0x188;
const SAE: u32 = 0x488;
const EAP: u32 = 0x288;

fn ap(ssid: &str, strength: u8, rsn_flags: u32) -> AccessPoint {
    AccessPoint {
        ssid: ssid.into(),
        strength,
        flags: (rsn_flags != 0) as u32,
        wpa_flags: 0,
        rsn_flags,
    }
}

fn home() -> Snapshot {
    Snapshot {
        device: "wlan0".into(),
        enabled: true,
        hardware_enabled: true,
        hotspot: false,
        state: 100,
        connectivity: 4,
        active: Some(b"fjordnett-5G".to_vec()),
        access_points: vec![
            ap("fjordnett-5G", 92, SAE),
            ap("fjordnett", 81, PSK),
            ap("Kaffebrenneriet", 64, OPEN),
            ap("Telenor-7F21", 47, PSK),
            ap("eduroam", 38, EAP),
        ],
        saved: vec![b"fjordnett-5G".to_vec(), b"fjordnett".to_vec()],
    }
}

fn idle() -> Snapshot {
    Snapshot {
        state: 30,
        active: None,
        ..home()
    }
}

fn on(ssid: &str, base: Snapshot) -> Snapshot {
    let mut saved = base.saved.clone();
    saved.push(ssid.into());
    Snapshot {
        active: Some(ssid.into()),
        saved,
        ..base
    }
}

/// A scene: what the tool went through, and the keys pressed since.
struct Scene {
    name: &'static str,
    tool: Tool,
    keys: Vec<Key>,
}

fn scene(name: &'static str, snapshot: Snapshot) -> Scene {
    let mut tool = Tool::default();
    tool.snapshot(Some(snapshot), 0);
    Scene {
        name,
        tool,
        keys: Vec::new(),
    }
}

fn scenes() -> Vec<Scene> {
    let mut scenes = vec![scene("home", home())];

    let mut cafe = scene("cafe", home());
    cafe.tool.act(Some("Kaffebrenneriet"), "connect", 0);
    let portal = Snapshot {
        connectivity: 2,
        ..on("Kaffebrenneriet", home())
    };
    cafe.tool.snapshot(Some(portal), 0);
    scenes.push(cafe);

    scenes.push(scene(
        "no-internet",
        Snapshot {
            connectivity: 3,
            ..home()
        },
    ));

    let mut connecting = scene("connecting", home());
    connecting.tool.act(Some("fjordnett"), "connect", 0);
    let joining = Snapshot {
        state: 50,
        ..on("fjordnett", home())
    };
    connecting.tool.snapshot(Some(joining), 0);
    connecting.keys = vec![Key::Down];
    scenes.push(connecting);

    scenes.push(scene(
        "off",
        Snapshot {
            enabled: false,
            state: 20,
            active: None,
            access_points: Vec::new(),
            ..home()
        },
    ));
    scenes.push(scene(
        "blocked",
        Snapshot {
            hardware_enabled: false,
            state: 20,
            active: None,
            access_points: Vec::new(),
            ..home()
        },
    ));
    scenes.push(scene(
        "hotspot",
        Snapshot {
            hotspot: true,
            active: None,
            access_points: Vec::new(),
            ..home()
        },
    ));

    let mut expired = scene("expired", idle());
    expired.tool.event(
        Event::SecretsWanted {
            ssid: b"fjordnett-5G".to_vec(),
        },
        0,
    );
    expired.keys = "hunter".chars().map(Key::Char).collect();
    scenes.push(expired);

    let mut wrong = scene("wrong-password", home());
    wrong.keys = vec![Key::Down, Key::Down, Key::Down];
    wrong.tool.act(Some("Telenor-7F21"), "connect", 0);
    let guess = SecretString::from("not-the-one".to_string());
    wrong.tool.answer("Telenor-7F21", guess, 0);
    wrong.tool.event(Event::Failed { reason: 8 }, 0);
    scenes.push(wrong);

    let mut forget = scene("forget", home());
    forget.keys = vec![Key::Down];
    forget.tool.act(Some("fjordnett"), "forget", 0);
    scenes.push(forget);

    let mut block = home();
    let names = [
        "Telenor-4C21",
        "Altibox_88F2",
        "Get-5G-1A07",
        "NETGEAR-Hansen",
        "Telia-0D3B",
        "Lyse-77A1",
        "Altibox_03C9",
        "Telenor-B6E4",
        "iPhone (Sander)",
        "Get-2G-9F10",
        "DIRECT-7a-HP LaserJet Pro MFP M28w",
        "Telenor-21FA",
        "Nordnett",
        "Altibox_51D0",
        "Telia-E2C8",
        "Kjellerbod",
        "Get-5G-6C33",
        "Lyse-0B92",
        "TP-Link_4E1A",
        "Telenor-9D07",
        "Altibox_C410",
        "Ice-Wifi-2B",
    ];
    for (i, name) in names.into_iter().enumerate() {
        let flags = match i {
            _ if i % 7 == 3 => OPEN,
            _ if i % 3 == 0 => SAE,
            _ => PSK,
        };
        block
            .access_points
            .push(ap(name, 78 - ((i * 37) % 60) as u8, flags));
    }
    let mut top = scene("block", block.clone());
    top.keys = Vec::new();
    scenes.push(top);
    let mut middle = scene("block-scrolled", block);
    middle.keys = vec![Key::Down; 9];
    scenes.push(middle);

    scenes
}

/// The bench's own colours, around the drawer's.
struct Bench {
    theme: Theme,
    desk: u32,
    sunken: u32,
    border: u32,
}

const DARK: Bench = Bench {
    theme: Theme::DARK,
    desk: 0x0b0a09,
    sunken: 0x0e0c0a,
    border: 0x2c2924,
};

const LIGHT: Bench = Bench {
    theme: Theme::LIGHT,
    desk: 0xd9d3c6,
    sunken: 0xede8de,
    border: 0xdbd6cc,
};

fn rgb(rgb: u32, alpha: f32) -> Paint {
    let mut paint = Paint::default();
    paint.set_anti_alias(true);
    paint.set_color(Color::from(((alpha * 255.0) as u32) << 24 | rgb));
    paint
}

fn save(canvas_of: impl FnOnce(&Canvas), (w, h): (f32, f32), path: &Path) {
    let size = ((w * SCALE) as i32, (h * SCALE) as i32);
    let mut surface = surfaces::raster_n32_premul(size).expect("a surface");
    canvas_of(surface.canvas());
    let image = surface.image_snapshot();
    let png = image
        .encode(None, EncodedImageFormat::PNG, None)
        .expect("a png");
    std::fs::write(path, png.as_bytes()).expect("the preview written");
}

/// The rail, the dimmed desk, and the drawer with its foot by the icon.
fn screen(canvas: &Canvas, scene: &Scene, bench: &Bench, fonts: &Fonts) {
    let (w, h) = SCREEN;
    let theme = &bench.theme;
    let model = scene.tool.model();
    canvas.save();
    canvas.scale((SCALE, SCALE));
    let dim = if model.is_some() { DESK_DIM } else { 1.0 };
    canvas.draw_rect(Rect::from_wh(w, h), &rgb(0, 1.0));
    canvas.draw_rect(Rect::from_wh(w, h), &rgb(bench.desk, dim));
    canvas.draw_rect(Rect::from_wh(RAIL, h), &rgb(bench.sunken, 1.0));
    canvas.draw_rect(Rect::from_xywh(RAIL, 0.0, 1.0, h), &rgb(bench.border, 1.0));
    for i in 0..3 {
        let paint = match i {
            0 => rgb(theme.primary, 1.0),
            _ => rgb(theme.fg, 0.18),
        };
        canvas.draw_circle((RAIL / 2.0, 17.0 + 20.0 * i as f32), 3.0, &paint);
    }
    if let Some(model) = &model {
        let lit = Rect::from_xywh((RAIL - 22.0) / 2.0, h - 14.0 - 19.0, 22.0, 19.0);
        canvas.draw_rrect(RRect::new_rect_xy(lit, 3.0, 3.0), &rgb(theme.fg, 0.16));
        canvas.save();
        canvas.translate((
            lit.center_x() - icons::WIFI.0 / 2.0,
            lit.center_y() - icons::WIFI.1 / 2.0,
        ));
        icons::wifi(canvas, &model.icon, &Ink::new(theme), Some(0.6));
        canvas.restore();
    }
    canvas.restore();

    let Some(model) = model else {
        return;
    };
    let mut shell = Shell::default();
    for key in &scene.keys {
        shell.key(&model, *key);
    }
    shell.tick(1.0);
    let layout = shell.layout(&model, fonts, h - 2.0 * metrics::MARGIN);
    canvas.save();
    canvas.translate((
        (RAIL + metrics::MARGIN) * SCALE,
        (h - metrics::MARGIN - layout.height) * SCALE,
    ));
    drawer(canvas, &layout, fonts, theme, SCALE, shell.entering());
    canvas.restore();
}

/// Every state of the icon, as the spec's table has them.
fn icon_sheet(canvas: &Canvas, bench: &Bench) {
    use controls_wifi::{Alert, State};
    let icon = |state, strength, online, status| Icon {
        state,
        strength,
        online,
        status,
    };
    let states = [
        (icon(State::Off, None, None, None), None),
        (icon(State::Searching, None, None, None), None),
        (icon(State::Connecting, None, None, None), Some(0.3)),
        (icon(State::Connecting, None, None, None), Some(0.6)),
        (icon(State::Connecting, None, None, None), None),
        (icon(State::Connected, Some(92), Some(true), None), None),
        (icon(State::Connected, Some(50), Some(true), None), None),
        (icon(State::Connected, Some(20), Some(true), None), None),
        (icon(State::Connected, Some(92), Some(false), None), None),
        (icon(State::Connected, Some(64), Some(false), None), None),
        (
            icon(State::Searching, None, None, Some(Alert::Failed)),
            None,
        ),
        (
            icon(State::Searching, None, None, Some(Alert::Attention)),
            None,
        ),
        (icon(State::Hotspot, None, None, None), None),
    ];
    canvas.scale((SCALE * 2.0, SCALE * 2.0));
    canvas.draw_rect(Rect::from_wh(1000.0, 100.0), &rgb(bench.theme.surface, 1.0));
    let ink = Ink::new(&bench.theme);
    for (i, (icon, t)) in states.iter().enumerate() {
        let tile = Rect::from_xywh(6.0 + 32.0 * i as f32, 6.0, 26.0, 22.0);
        canvas.draw_rrect(RRect::new_rect_xy(tile, 3.0, 3.0), &rgb(bench.sunken, 1.0));
        canvas.save();
        canvas.translate((tile.left() + 5.5, tile.top() + 4.5));
        icons::wifi(canvas, icon, &ink, *t);
        canvas.restore();
    }
}

fn main() {
    let dir = std::env::args().nth(1).unwrap_or("target/preview".into());
    let dir = Path::new(&dir);
    std::fs::create_dir_all(dir).expect("the preview's directory");
    let fonts = Fonts::system();
    println!(
        "set in {}, {}",
        fonts.mono.family_name(),
        fonts.sans.family_name()
    );
    for (look, bench) in [("dark", &DARK), ("light", &LIGHT)] {
        for scene in scenes() {
            let path = dir.join(format!("{}-{look}.png", scene.name));
            save(
                |canvas| screen(canvas, &scene, bench, &fonts),
                SCREEN,
                &path,
            );
        }
        let path = dir.join(format!("icons-{look}.png"));
        save(|canvas| icon_sheet(canvas, bench), (844.0, 68.0), &path);
    }
    println!("previews are in {}", dir.display());
}
