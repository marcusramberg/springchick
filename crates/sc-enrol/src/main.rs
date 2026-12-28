//! Fingerprints: the fingers fprintd has enrolled, and enrolling one more.
//! On a phone with its sensor under the glass the app takes the whole
//! screen and draws the sensor where it is; elsewhere it is a window with a
//! picture of one.

#![forbid(unsafe_code)]

mod draw;
mod layout;
mod screen;

use std::sync::mpsc;
use std::time::{Duration, Instant};

use sc_config::Theme;
use sc_fingerprint::enrol::{self, Cmd};
use sc_haptics::Haptics;
use sc_panel::Panel;
use sc_window::{Attributes, Gfx};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, MouseButton, TouchPhase, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::window::WindowId;

use draw::{Fonts, Scene};
use layout::{Layout, Place};
use screen::{Event, Screen, Target};

/// Not every fprintd says that its sensor waits for a finger, and the Pixel's
/// takes half a minute to: after this long it is taken to.
const PATIENCE: Duration = Duration::from_secs(40);
/// A window that is not a phone's whole screen, in logical px.
const WINDOW: (u32, u32) = (420, 640);
/// The mouse, among the touches.
const MOUSE: u64 = u64::MAX;

struct App {
    gfx: Option<Gfx>,
    screen: Screen,
    device: Option<Panel>,
    theme: Theme,
    fonts: Fonts,
    sensor: mpsc::Sender<Cmd>,
    haptics: Option<Haptics>,
    started: Instant,
    /// Since when the sensor has been getting ready.
    preparing: Option<Instant>,
    cursor: (f32, f32),
    /// The touch that is a press, and what it began on.
    press: Option<(u64, Option<Target>)>,
    /// The touch on the sensor's place.
    finger: Option<u64>,
}

impl App {
    /// The window's parts, and its pixels to a logical px.
    fn layout(&self) -> Option<(Layout, f32)> {
        let gfx = self.gfx.as_ref()?;
        let scale = gfx.window.scale_factor() as f32;
        let (w, h) = gfx.size();
        let layout = Layout::new((w / scale, h / scale), self.device.as_ref());
        Some((layout, scale))
    }

    fn apply(&mut self, event: Event) {
        if let Event::Sensor(said) = &event {
            self.feel(said);
        }
        if let Some(cmd) = self.screen.apply(event) {
            let _ = self.sensor.send(cmd);
        }
        self.preparing = if self.screen.preparing() {
            self.preparing.or_else(|| Some(Instant::now()))
        } else {
            None
        };
        if let Some(gfx) = &self.gfx {
            gfx.window.request_redraw();
        }
    }

    /// The finger covers what the screen says.
    fn feel(&self, said: &enrol::Event) {
        let Some(haptics) = &self.haptics else {
            return;
        };
        match said {
            enrol::Event::Stage => haptics.tap(),
            enrol::Event::Done => haptics.trigger("message-sent-instant"),
            enrol::Event::Retry(_) | enrol::Event::Failed(_) => haptics.trigger("bell-terminal"),
            _ => {}
        }
    }

    fn down(&mut self, id: u64, (x, y): (f32, f32)) {
        let Some((layout, scale)) = self.layout() else {
            return;
        };
        let (x, y) = (x / scale, y / scale);
        if layout.on_sensor(x, y) {
            self.finger = Some(id);
            self.apply(Event::Touch(true));
        } else if self.press.is_none() {
            let glass = matches!(layout.place, Place::Glass(_));
            let target = layout.hit(&self.screen.view(glass), x, y);
            self.press = Some((id, target));
            self.redraw();
        }
    }

    /// `at`: where the touch was lifted; `None`, it was taken away.
    fn up(&mut self, id: u64, at: Option<(f32, f32)>) {
        if self.finger == Some(id) {
            self.finger = None;
            return self.apply(Event::Touch(false));
        }
        let Some((_, target)) = self.press.take_if(|(press, _)| *press == id) else {
            return;
        };
        let Some(((x, y), (layout, scale))) = at.zip(self.layout()) else {
            return self.redraw();
        };
        let glass = matches!(layout.place, Place::Glass(_));
        let lifted = layout.hit(&self.screen.view(glass), x / scale, y / scale);
        self.apply(match target.filter(|t| lifted == Some(*t)) {
            Some(target) => Event::Tap(target),
            None => Event::Miss,
        });
    }

    fn redraw(&self) {
        if let Some(gfx) = &self.gfx {
            gfx.window.request_redraw();
        }
    }

    fn draw(&mut self) {
        if self
            .preparing
            .is_some_and(|since| since.elapsed() > PATIENCE)
        {
            self.apply(Event::Waited);
        }
        let Some((layout, scale)) = self.layout() else {
            return;
        };
        let glass = matches!(layout.place, Place::Glass(_));
        let view = self.screen.view(glass);
        let held = self.press.and_then(|(_, target)| match target? {
            Target::Button => Some(layout.button()),
            Target::Add => Some(layout.add(view.rows.len())),
            Target::Remove(_) => None,
        });
        let scene = Scene {
            view: &view,
            layout: &layout,
            theme: &self.theme,
            held,
            time: self.started.elapsed().as_secs_f32(),
        };
        let Some(gfx) = self.gfx.as_mut() else {
            return;
        };
        gfx.frame(|canvas| draw::draw(canvas, &self.fonts, &scene, scale));
        // What turns is drawn again with the next frame.
        if view.busy {
            gfx.window.request_redraw();
        }
    }
}

impl ApplicationHandler<enrol::Event> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.gfx.is_some() {
            return;
        }
        let glass = self
            .device
            .as_ref()
            .is_some_and(|p| p.fingerprint.is_some());
        match Gfx::new(
            el,
            Attributes {
                title: "Fingerprints",
                app_id: "sc-enrol",
                // Over the whole panel, where the sensor is under it.
                size: (!glass).then_some(WINDOW),
            },
        ) {
            Ok(gfx) => self.gfx = Some(gfx),
            Err(e) => {
                eprintln!("sc-enrol: {e}");
                el.exit();
            }
        }
    }

    fn user_event(&mut self, _: &ActiveEventLoop, said: enrol::Event) {
        self.apply(Event::Sensor(said));
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::Resized(size) => {
                if let Some(gfx) = self.gfx.as_mut() {
                    gfx.resize(size.width, size.height);
                    gfx.window.request_redraw();
                }
            }
            WindowEvent::ScaleFactorChanged { .. } => self.redraw(),
            WindowEvent::RedrawRequested => self.draw(),
            WindowEvent::Touch(touch) => {
                let at = (touch.location.x as f32, touch.location.y as f32);
                match touch.phase {
                    TouchPhase::Started => self.down(touch.id, at),
                    TouchPhase::Moved => {}
                    TouchPhase::Ended => self.up(touch.id, Some(at)),
                    TouchPhase::Cancelled => self.up(touch.id, None),
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor = (position.x as f32, position.y as f32);
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => match state {
                ElementState::Pressed => self.down(MOUSE, self.cursor),
                ElementState::Released => self.up(MOUSE, Some(self.cursor)),
            },
            _ => {}
        }
    }
}

fn main() {
    let el = EventLoop::<enrol::Event>::with_user_event()
        .build()
        .expect("an event loop");
    let proxy = el.create_proxy();
    let (sensor, reader) = enrol::watch(move |event| {
        let _ = proxy.send_event(event);
    });
    let _ = sensor.send(Cmd::List);
    let mut app = App {
        gfx: None,
        screen: Screen::new(),
        device: sc_panel::detect(),
        theme: sc_config::load().theme,
        fonts: Fonts::new(),
        sensor,
        haptics: Haptics::new("sc-enrol").ok(),
        started: Instant::now(),
        preparing: None,
        cursor: (0.0, 0.0),
        press: None,
        finger: None,
    };
    if let Err(e) = el.run_app(&mut app) {
        eprintln!("sc-enrol: {e}");
    }
    // The reader stops an enrolment and lets go of the sensor before it ends.
    drop(app);
    let _ = reader.join();
}
