//! Media and brightness keys. MPRIS calls go out on a short-lived thread, as a
//! hung player must not stall a frame; the backlight is set synchronously
//! through logind so the OSD shows the new level.

use std::time::Duration;

use dbus::blocking::stdintf::org_freedesktop_dbus::Properties;
use dbus::blocking::Connection;
use tracing::{debug, warn};

const MPRIS: &str = "org.mpris.MediaPlayer2.";
const MPRIS_PATH: &str = "/org/mpris/MediaPlayer2";
const MPRIS_PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const PLAYER_TIMEOUT: Duration = Duration::from_secs(2);
const LOGIND_TIMEOUT: Duration = Duration::from_millis(250);
/// Perceptual, like the volume's 5%.
const BRIGHTNESS_STEP: f32 = 0.05;

#[derive(Clone, Copy, Debug)]
pub enum Media {
    PlayPause,
    Next,
    Previous,
}

impl Media {
    fn method(self) -> &'static str {
        match self {
            Media::PlayPause => "PlayPause",
            Media::Next => "Next",
            Media::Previous => "Previous",
        }
    }
}

pub fn send(media: Media) {
    let spawned = std::thread::Builder::new()
        .name("sc-media".into())
        .spawn(move || {
            if let Err(e) = call(media) {
                warn!(%e, ?media, "media key: MPRIS call failed");
            }
        });
    if let Err(e) = spawned {
        warn!(%e, "could not start media thread");
    }
}

fn call(media: Media) -> Result<(), dbus::Error> {
    let bus = Connection::new_session()?;
    let (names,): (Vec<String>,) = bus
        .with_proxy(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            PLAYER_TIMEOUT,
        )
        .method_call("org.freedesktop.DBus", "ListNames", ())?;
    let players: Vec<String> = names.into_iter().filter(|n| n.starts_with(MPRIS)).collect();
    let playing = players.iter().find(|name| {
        bus.with_proxy(name.as_str(), MPRIS_PATH, PLAYER_TIMEOUT)
            .get::<String>(MPRIS_PLAYER, "PlaybackStatus")
            .is_ok_and(|s| s == "Playing")
    });
    let Some(name) = playing.or(players.first()) else {
        debug!(?media, "media key: no MPRIS player");
        return Ok(());
    };
    bus.with_proxy(name.as_str(), MPRIS_PATH, PLAYER_TIMEOUT)
        .method_call(MPRIS_PLAYER, media.method(), ())
}

/// The new value (0..=1) for the OSD, or `None` without a backlight.
pub fn step_brightness(up: bool) -> Option<f32> {
    let light = sc_light::Light::backlight()?;
    let delta = if up {
        BRIGHTNESS_STEP
    } else {
        -BRIGHTNESS_STEP
    };
    let level = light.step(light.level(), delta);
    let set = Connection::new_system()
        .and_then(|bus| light.set(&bus, "backlight", level, LOGIND_TIMEOUT));
    if let Err(e) = set {
        warn!(%e, "brightness key: logind SetBrightness failed");
        return None;
    }
    light.value()
}
