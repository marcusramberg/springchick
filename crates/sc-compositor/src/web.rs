//! Web blocks: a terminal block's server in a browser window of its own.
//! `rex forward open` carries a free local port to the block and keeps the
//! tunnel's block in its session; the browser is one process per block, on
//! a profile of its own, launched as an app is, so its window is
//! attributed to the block ([`sc_web::browser::app_id`]). What is open, and
//! what each step does next, is [`sc_web::life`].
//!
//! The browser shows no chrome of its own, so the window has a band of the
//! shell's over it with back and forward ([`sc_web::band`]).

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use sc_layout::Rect;
use sc_web::band::{self, Button};
use sc_web::life::{Effect, Event, Webs};
use sc_web::{browser, forward};
use smithay::backend::input::{InputTime, KeyState};
use smithay::input::keyboard::FilterResult;
use smithay::utils::SERIAL_COUNTER;
use tracing::{debug, info, warn};

use crate::notices::Said;
use crate::rex::RexNews;
use crate::state::State;
use crate::ui_state::{self, ToplevelId};

/// How long a press on a band waits for its window to take the keyboard.
const PRESS_LIFE: Duration = Duration::from_secs(1);

/// What a forward's thread tells; `forward` is the number it was started as.
pub(crate) enum Told {
    Listening {
        block: String,
        forward: u64,
        url: String,
    },
    Ended {
        block: String,
        forward: u64,
        why: String,
    },
}

#[derive(Default)]
pub(crate) struct Web {
    webs: Webs,
    /// Each block's running forward, and the number it was started as.
    forwards: HashMap<String, (u64, Child)>,
    numbered: u64,
    /// What each attached session's blocks listen on, by endpoint and then
    /// by block.
    ports: HashMap<String, HashMap<String, Vec<u16>>>,
    /// A band's button pressed while its window had not the keyboard yet.
    press: Option<(ToplevelId, Button, Instant)>,
}

impl Web {
    fn ports_of(&self, endpoint: &str, block: &str) -> &[u16] {
        let ports = self.ports.get(endpoint).and_then(|of| of.get(block));
        ports.map_or(&[], Vec::as_slice)
    }
}

/// Asks a forward to end as an interrupt does, so that it closes its
/// tunnel; killed outright it would leave the tunnel orphaned.
fn interrupt(child: &Child) {
    let pid = rustix::process::Pid::from_child(child);
    if let Err(e) = rustix::process::kill_process(pid, rustix::process::Signal::TERM) {
        debug!(%e, "a web block's forward was already gone");
    }
}

/// A band over a web block's window, as drawn.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BandView {
    pub rect: Rect,
    pub title: String,
    pub focused: bool,
}

fn block_id(block: &str) -> String {
    match block.split_once(':') {
        Some(_) => block.to_owned(),
        None => format!("block:{block}"),
    }
}

impl State {
    /// Opens `block`'s server in a browser window, or goes to the window
    /// it has. `port` names one of several the block listens on.
    pub(crate) fn open_web(&mut self, block: &str, port: Option<u16>) -> Result<(), String> {
        let block = block_id(block);
        if browser::app_id(&block).is_none() {
            return Err(format!("{block} is no block id"));
        }
        let Some((session, endpoint, label)) = self.rex_block_place(&block) else {
            return Err(format!("no session known here has {block}"));
        };
        let known = self.web.ports_of(&endpoint, &block);
        let target = forward::choose(known, port).map_err(|refusal| refusal.says())?;
        let forward = forward::command(&endpoint, &session, &block, target);
        let effects = self.web.webs.transition(Event::Open {
            block,
            label,
            forward,
        });
        self.web_run(effects);
        Ok(())
    }

    fn web_take(&mut self, event: Event) {
        let effects = self.web.webs.transition(event);
        self.web_run(effects);
    }

    fn web_run(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::Forward { block, command } => self.web_forward(block, &command),
                Effect::Launch { block, url } => {
                    if !self.web_launch(&block, &url) {
                        self.web_take(Event::Unopened { block });
                    }
                }
                Effect::Focus(window) => {
                    self.raise_toplevel_centered(window, true);
                    self.needs_render = true;
                }
                Effect::Stop(block) => {
                    if let Some((_, child)) = self.web.forwards.remove(&block) {
                        info!(block, "stopping a web block's forward");
                        interrupt(&child);
                        self.children.push(child);
                    }
                }
                Effect::Say(text) => self.say("web", Said::News(text)),
            }
        }
    }

    /// Starts the forward, and a thread that tells where it listens and
    /// when it ended.
    fn web_forward(&mut self, block: String, command: &[String]) {
        let Some((program, args)) = command.split_first() else {
            return;
        };
        let mut forward = Command::new(program);
        forward
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Interrupted when the compositor goes, however it goes: a forward
        // left running would keep its tunnel open with nothing to show it.
        // SAFETY: between fork and exec this only makes one prctl call.
        unsafe {
            forward.pre_exec(|| {
                let term = Some(rustix::process::Signal::TERM);
                Ok(rustix::process::set_parent_process_death_signal(term)?)
            });
        }
        let spawned = forward.spawn();
        let mut child = match spawned {
            Ok(child) => child,
            Err(e) => {
                let why = format!("{program} did not start: {e}");
                return self.web_take(Event::Unforwarded { block, why });
            }
        };
        self.web.numbered += 1;
        let number = self.web.numbered;
        info!(
            block,
            pid = child.id(),
            ?command,
            "forwarding to a web block"
        );
        let (out, err) = (child.stdout.take(), child.stderr.take());
        let tell = self.rex.teller();
        let of = block.clone();
        let follow = move || {
            let lines = out.map(|out| BufReader::new(out).lines());
            let mut listening = false;
            for line in lines.into_iter().flatten().map_while(Result::ok) {
                let url = forward::url(&line).filter(|_| !listening);
                if let Some(url) = url {
                    listening = true;
                    let (block, forward) = (of.clone(), number);
                    let told = Told::Listening {
                        block,
                        forward,
                        url,
                    };
                    let _ = tell.send(RexNews::Web(told));
                }
            }
            let mut said = String::new();
            if let Some(mut err) = err {
                let _ = err.read_to_string(&mut said);
            }
            let (block, forward, why) = (of, number, forward::why(&said));
            let told = Told::Ended {
                block,
                forward,
                why,
            };
            let _ = tell.send(RexNews::Web(told));
        };
        let thread = std::thread::Builder::new().name("web-forward".into());
        if let Err(e) = thread.spawn(follow) {
            warn!(%e, "no thread to follow a web block's forward");
            interrupt(&child);
            self.children.push(child);
            let why = "no thread to follow the forward".to_owned();
            return self.web_take(Event::Unforwarded { block, why });
        }
        self.web.forwards.insert(block, (number, child));
    }

    /// Takes what a forward's thread told, unless the forward is one
    /// stopped since.
    pub(crate) fn web_told(&mut self, told: Told) {
        let current = |web: &Web, block: &str, forward: u64| {
            web.forwards.get(block).map(|(number, _)| *number) == Some(forward)
        };
        match told {
            Told::Listening {
                block,
                forward,
                url,
            } if current(&self.web, &block, forward) => {
                info!(block, url, "a web block's forward listens");
                self.web_take(Event::Forwarded { block, url });
            }
            Told::Ended {
                block,
                forward,
                why,
            } if current(&self.web, &block, forward) => {
                info!(block, why, "a web block's forward ended");
                if let Some((_, child)) = self.web.forwards.remove(&block) {
                    self.children.push(child);
                }
                self.web_take(Event::Unforwarded { block, why });
                self.resize_web_windows();
            }
            Told::Listening { .. } | Told::Ended { .. } => {}
        }
    }

    /// Starts the block's browser on `url` as an app is launched. False if
    /// nothing was started.
    fn web_launch(&mut self, block: &str, url: &str) -> bool {
        let Some(app_id) = browser::app_id(block) else {
            return false;
        };
        let home = sc_env::state_home(std::env::var_os);
        let Some(profile) = home.and_then(|home| browser::profile(&home, block)) else {
            warn!(block, "no state directory for a web block's profile");
            return false;
        };
        for (path, says) in browser::files(&profile) {
            let written = path
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(&path, says));
            if let Err(e) = written {
                warn!(%e, ?path, "a web block's profile could not be made");
                return false;
            }
        }
        let argv = browser::command(&profile, url);
        let entry = sc_catalog::AppEntry {
            id: app_id.clone(),
            name: browser::BROWSER.to_owned(),
            exec: argv.join(" "),
            ..Default::default()
        };
        let command = sc_catalog::LaunchCommand { argv, cwd: None };
        self.launch_with(&entry, Some(command), &app_id, sc_layout::Side::Right)
    }

    /// The web block window `id` was launched for, by its launch's name.
    pub(crate) fn web_window_came(&mut self, id: ToplevelId, app_id: &str) {
        if let Some(block) = browser::block_of(app_id) {
            info!(toplevel = id, block, "a web block's window came");
            self.web_take(Event::Mapped { block, window: id });
        }
    }

    /// The launch named `app_id` was given up on with no window.
    pub(crate) fn web_unopened(&mut self, app_id: &str) {
        if let Some(block) = browser::block_of(app_id) {
            self.web_take(Event::Unopened { block });
        }
    }

    /// Window `id` closed: a web block's forward stops with its window.
    pub(crate) fn web_closed(&mut self, id: ToplevelId) {
        if self.web.press.is_some_and(|(window, _, _)| window == id) {
            self.web.press = None;
        }
        self.web_take(Event::Closed { window: id });
    }

    /// What `endpoint`'s watch told of its blocks' ports.
    pub(crate) fn web_ports(&mut self, endpoint: &str, ports: &HashMap<String, Vec<u16>>) {
        if self.web.ports.get(endpoint) == Some(ports) {
            return;
        }
        if ports.is_empty() {
            self.web.ports.remove(endpoint);
        } else {
            self.web.ports.insert(endpoint.to_owned(), ports.clone());
        }
    }

    /// The attached sessions' blocks whose programs listen and that are
    /// not open as web yet, in the sessions' order.
    pub(crate) fn web_blocks(&self) -> Vec<sc_omnibar::Web> {
        let listening = self.rex_blocks().filter_map(|(about, block)| {
            let ports = self.web.ports_of(&about.endpoint, block);
            let open = self.web.webs.stage(block).is_some();
            if ports.is_empty() || open {
                return None;
            }
            let (_, _, title) = self.rex_block_place(block)?;
            Some(sc_omnibar::Web {
                block: block.to_owned(),
                title,
                session: about.name.clone(),
                ports: ports.to_vec(),
            })
        });
        listening.collect()
    }

    /// Whether `surface` is a web block's window.
    pub(crate) fn is_web_window(
        &self,
        surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    ) -> bool {
        let id = self.toplevel_id(surface);
        id.is_some_and(|id| self.web.webs.block_of(id).is_some())
    }

    /// The height of the band over window `id`, physical px: a web block's
    /// window has one where columns are tiled, and is that much shorter.
    pub(crate) fn web_band(&self, id: ToplevelId) -> f32 {
        if self.web.webs.block_of(id).is_some() && self.columns_mode() {
            (band::HEIGHT * self.dpi as f32).round()
        } else {
            0.0
        }
    }

    /// The bands of the columns in view, each over its window.
    fn web_bands(&self) -> impl Iterator<Item = (ToplevelId, Rect)> + '_ {
        self.columns.iter().filter_map(|&(id, rect)| {
            let height = self.web_band(id);
            let band = Rect {
                y: rect.y - height,
                h: height,
                ..rect
            };
            (height > 0.0).then_some((id, band))
        })
    }

    pub(crate) fn web_view(&self) -> Vec<BandView> {
        let front = ui_state::desired_focus(&self.ui);
        self.web_bands()
            .map(|(id, rect)| BandView {
                rect,
                title: self.toplevel_title(id),
                focused: front == Some(id),
            })
            .collect()
    }

    /// A press on a web block's band: its window takes the focus, and a
    /// button goes to it as the key the browser knows it by. False when
    /// the press is on no band.
    pub(crate) fn press_web_band(&mut self, x: f32, y: f32) -> bool {
        let Some((id, rect)) = self.web_bands().find(|(_, band)| band.contains(x, y)) else {
            return false;
        };
        if ui_state::desired_focus(&self.ui) != Some(id) {
            self.raise_toplevel_centered(id, true);
        }
        if let Some(button) = band::hit(rect, self.dpi as f32, x, y) {
            self.web.press = Some((id, button, Instant::now()));
            self.sync_keyboard_focus();
            self.web_tick();
        }
        self.needs_render = true;
        true
    }

    /// Once per loop turn: sends a pressed button's keys once its window
    /// has the keyboard, so that they reach that window and no other.
    pub(crate) fn web_tick(&mut self) {
        let Some((id, button, at)) = self.web.press else {
            return;
        };
        let surface = self.toplevels.get(id).and_then(|tl| tl.as_ref());
        let surface = surface.map(|tl| tl.surface.wl_surface().clone());
        if surface.is_none() || at.elapsed() > PRESS_LIFE {
            self.web.press = None;
            return;
        }
        if self.focused_surface != surface {
            self.needs_render = true;
            return;
        }
        self.web.press = None;
        let chord = button.chord(|key| {
            let keysym = crate::keybinds::resolve_keysym(key)?;
            crate::keybinds::keycode_for_keysym(self, keysym)
        });
        let Some(chord) = chord else {
            warn!(?button, "the keymap has no keys for a web block's band");
            return;
        };
        let keyboard = self.keyboard.clone();
        let down = chord.iter().map(|code| (*code, KeyState::Pressed));
        let up = chord.iter().rev().map(|code| (*code, KeyState::Released));
        for (code, state) in down.chain(up) {
            let serial = SERIAL_COUNTER.next_serial();
            let time = InputTime::now();
            keyboard.input::<(), _>(self, code, state, serial, time, |_, _, _| {
                FilterResult::Forward
            });
        }
        debug!(toplevel = id, ?button, "a web block's band sent its keys");
    }

    /// A band that went leaves its window the height it gave up.
    fn resize_web_windows(&mut self) {
        let shown: Vec<ToplevelId> = self.columns.iter().map(|(id, _)| *id).collect();
        for id in shown {
            self.resize_if_stale(id);
        }
    }

    /// The web blocks open or on their way, one a line: BLOCK STAGE, and
    /// for one shown its window and where its forward listens.
    pub(crate) fn web_dump(&self) -> String {
        use sc_web::life::Stage;
        let lines = self.web.webs.blocks().filter_map(|block| {
            Some(match self.web.webs.stage(block)? {
                Stage::Forwarding => format!("{block} forwarding"),
                Stage::Opening { url } => format!("{block} opening {url}"),
                Stage::Shown { url, window } => format!("{block} shown {window} {url}"),
            })
        });
        lines.collect::<Vec<_>>().join(" | ")
    }
}
