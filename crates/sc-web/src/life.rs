//! What is open as web: each block's forward, browser and window, from the
//! asking to the window's close. Pure: [`Webs::transition`] takes what
//! happened and gives what to do.
//!
//! Closing the window stops the forward and nothing else: the block's
//! server keeps running.
//!
//! A forward that ends leaves the block its browser, which has the block's
//! profile in use: opened again, the block gets a forward on the port its
//! page is at, and never a second browser.

use std::collections::BTreeMap;

/// A window, as the compositor numbers them.
pub type Window = usize;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stage {
    /// The forward was started and has not yet said where it listens.
    Forwarding,
    /// The browser was started on `url` and has no window yet.
    Opening {
        url: String,
    },
    Shown {
        url: String,
        window: Window,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tunnel {
    /// The forward was started and has not yet said where it listens.
    Starting,
    Up,
    /// It ended by itself, with the browser still there.
    Down,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Web {
    /// What the block is called, for what is said of it.
    label: String,
    stage: Stage,
    tunnel: Tunnel,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The block was asked for as web; `forward` is the command that
    /// forwards to it, on [`Webs::port`] when there is one.
    Open {
        block: String,
        label: String,
        forward: Vec<String>,
    },
    /// The block's forward listens, at `url`.
    Forwarded { block: String, url: String },
    /// The block's forward ended by itself, saying `why`.
    Unforwarded { block: String, why: String },
    /// The browser's window came.
    Mapped { block: String, window: Window },
    /// The browser ended, or was given up on, before it had a window.
    Unopened { block: String },
    /// A window closed, a web block's or not.
    Closed { window: Window },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Run the forward, and say [`Event::Forwarded`] or
    /// [`Event::Unforwarded`].
    Forward {
        block: String,
        command: Vec<String>,
    },
    /// Start the block's browser on `url`, and say [`Event::Mapped`] or
    /// [`Event::Unopened`].
    Launch {
        block: String,
        url: String,
    },
    /// The block is open already: go to its window.
    Focus(Window),
    /// Stop the block's forward, if it still runs.
    Stop(String),
    Say(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Webs {
    blocks: BTreeMap<String, Web>,
}

impl Webs {
    pub fn transition(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Open {
                block,
                label,
                forward,
            } => {
                let command = forward;
                let Some(web) = self.blocks.get_mut(&block) else {
                    let web = Web {
                        label,
                        stage: Stage::Forwarding,
                        tunnel: Tunnel::Starting,
                    };
                    self.blocks.insert(block.clone(), web);
                    return vec![Effect::Forward { block, command }];
                };
                if web.tunnel == Tunnel::Down {
                    web.tunnel = Tunnel::Starting;
                    return vec![Effect::Forward { block, command }];
                }
                match web.stage {
                    Stage::Shown { window, .. } => vec![Effect::Focus(window)],
                    _ => Vec::new(),
                }
            }
            Event::Forwarded { block, url } => match self.blocks.get_mut(&block) {
                Some(web) if web.tunnel == Tunnel::Starting => {
                    web.tunnel = Tunnel::Up;
                    match web.stage {
                        Stage::Forwarding => {
                            web.stage = Stage::Opening { url: url.clone() };
                            vec![Effect::Launch { block, url }]
                        }
                        Stage::Opening { .. } => Vec::new(),
                        Stage::Shown { window, .. } => vec![Effect::Focus(window)],
                    }
                }
                Some(_) => Vec::new(),
                None => vec![Effect::Stop(block)],
            },
            Event::Unforwarded { block, why } => {
                let Some(web) = self.blocks.get_mut(&block) else {
                    return Vec::new();
                };
                let was = std::mem::replace(&mut web.tunnel, Tunnel::Down);
                let said = match was {
                    Tunnel::Starting => format!("Can't open {} as web: {why}", web.label),
                    Tunnel::Up | Tunnel::Down => {
                        format!("The tunnel to {} closed: {why}", web.label)
                    }
                };
                if web.stage == Stage::Forwarding {
                    self.blocks.remove(&block);
                }
                vec![Effect::Say(said)]
            }
            Event::Mapped { block, window } => {
                if let Some(web) = self.blocks.get_mut(&block) {
                    if let Stage::Opening { url } = &web.stage {
                        let url = url.clone();
                        web.stage = Stage::Shown { url, window };
                    }
                }
                Vec::new()
            }
            Event::Unopened { block } => {
                let opening = |w: &Web| matches!(w.stage, Stage::Opening { .. });
                if !self.blocks.get(&block).is_some_and(opening) {
                    return Vec::new();
                }
                let web = self.blocks.remove(&block).unwrap();
                let said = format!("No browser window came for {}", web.label);
                vec![Effect::Stop(block), Effect::Say(said)]
            }
            Event::Closed { window } => match self.block_of(window).map(str::to_owned) {
                Some(block) => {
                    self.blocks.remove(&block);
                    vec![Effect::Stop(block)]
                }
                None => Vec::new(),
            },
        }
    }

    pub fn stage(&self, block: &str) -> Option<&Stage> {
        self.blocks.get(block).map(|w| &w.stage)
    }

    /// The block shown in `window`.
    pub fn block_of(&self, window: Window) -> Option<&str> {
        let shows = |w: &Web| matches!(w.stage, Stage::Shown { window: at, .. } if at == window);
        let found = self.blocks.iter().find(|(_, w)| shows(w));
        found.map(|(block, _)| block.as_str())
    }

    /// The block's window, once it has one.
    pub fn window_of(&self, block: &str) -> Option<Window> {
        match self.stage(block)? {
            Stage::Shown { window, .. } => Some(*window),
            _ => None,
        }
    }

    /// Whether the block is open or on its way, with nothing to open again.
    pub fn is_open(&self, block: &str) -> bool {
        let web = self.blocks.get(block);
        web.is_some_and(|w| w.tunnel != Tunnel::Down)
    }

    /// The port the block's browser has its page at, for the forward that
    /// brings the page back.
    pub fn port(&self, block: &str) -> Option<u16> {
        match self.stage(block)? {
            Stage::Forwarding => None,
            Stage::Opening { url } | Stage::Shown { url, .. } => crate::forward::port(url),
        }
    }

    /// Every block that is open or on its way.
    pub fn blocks(&self) -> impl Iterator<Item = &str> {
        self.blocks.keys().map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLOCK: &str = "block:1";
    const URL: &str = "http://localhost:4000";

    fn open() -> Event {
        Event::Open {
            block: BLOCK.into(),
            label: "api".into(),
            forward: vec!["rex".into(), "forward".into()],
        }
    }

    fn forwarded() -> Event {
        Event::Forwarded {
            block: BLOCK.into(),
            url: URL.into(),
        }
    }

    fn unforwarded(why: &str) -> Event {
        Event::Unforwarded {
            block: BLOCK.into(),
            why: why.into(),
        }
    }

    fn mapped(window: Window) -> Event {
        let block = BLOCK.into();
        Event::Mapped { block, window }
    }

    fn shown(window: Window) -> Webs {
        let mut webs = Webs::default();
        webs.transition(open());
        webs.transition(forwarded());
        webs.transition(mapped(window));
        webs
    }

    #[test]
    fn a_block_is_forwarded_then_opened_then_shown() {
        let mut webs = Webs::default();
        let command = vec!["rex".to_owned(), "forward".to_owned()];
        let block = BLOCK.to_owned();
        assert_eq!(
            webs.transition(open()),
            [Effect::Forward { block, command }]
        );
        assert_eq!(webs.stage(BLOCK), Some(&Stage::Forwarding));
        assert_eq!(
            webs.transition(forwarded()),
            [Effect::Launch {
                block: BLOCK.into(),
                url: URL.into()
            }]
        );
        assert_eq!(webs.window_of(BLOCK), None);
        assert_eq!(webs.transition(mapped(7)), []);
        assert_eq!(webs.window_of(BLOCK), Some(7));
        assert_eq!(webs.block_of(7), Some(BLOCK));
        assert_eq!(webs.block_of(8), None);
    }

    #[test]
    fn asking_again_starts_nothing_and_goes_to_the_window_once_there_is_one() {
        let mut webs = Webs::default();
        webs.transition(open());
        assert_eq!(webs.transition(open()), []);
        webs.transition(forwarded());
        assert_eq!(webs.transition(open()), []);
        webs.transition(mapped(7));
        assert_eq!(webs.transition(open()), [Effect::Focus(7)]);
    }

    #[test]
    fn closing_the_window_stops_the_forward_and_the_block_can_be_opened_again() {
        let mut webs = shown(7);
        assert_eq!(webs.transition(Event::Closed { window: 3 }), []);
        assert_eq!(
            webs.transition(Event::Closed { window: 7 }),
            [Effect::Stop(BLOCK.into())]
        );
        assert_eq!(webs.stage(BLOCK), None);
        assert!(matches!(
            webs.transition(open())[..],
            [Effect::Forward { .. }]
        ));
    }

    #[test]
    fn a_forward_that_never_listened_says_why() {
        let mut webs = Webs::default();
        webs.transition(open());
        let ended = Event::Unforwarded {
            block: BLOCK.into(),
            why: "nothing listens".into(),
        };
        assert_eq!(
            webs.transition(ended.clone()),
            [Effect::Say("Can't open api as web: nothing listens".into())]
        );
        assert_eq!(webs.stage(BLOCK), None);
        assert_eq!(webs.transition(ended), []);
    }

    #[test]
    fn a_forward_that_ends_under_its_window_is_started_again_without_a_second_browser() {
        let mut webs = shown(7);
        assert!(webs.is_open(BLOCK));
        assert_eq!(
            webs.transition(unforwarded("the server went away")),
            [Effect::Say(
                "The tunnel to api closed: the server went away".into()
            )]
        );
        assert!(!webs.is_open(BLOCK), "it can be asked for again");
        assert_eq!(webs.block_of(7), Some(BLOCK));
        assert_eq!(webs.port(BLOCK), Some(4000));
        assert!(matches!(
            webs.transition(open())[..],
            [Effect::Forward { .. }]
        ));
        assert!(webs.is_open(BLOCK));
        assert_eq!(webs.transition(forwarded()), [Effect::Focus(7)]);
        assert_eq!(webs.transition(open()), [Effect::Focus(7)]);
    }

    #[test]
    fn a_forward_that_does_not_come_back_leaves_the_block_its_window() {
        let mut webs = shown(7);
        webs.transition(unforwarded("the server went away"));
        webs.transition(open());
        assert_eq!(
            webs.transition(unforwarded("the port is in use")),
            [Effect::Say(
                "Can't open api as web: the port is in use".into()
            )]
        );
        assert_eq!(webs.window_of(BLOCK), Some(7));
        assert_eq!(
            webs.transition(Event::Closed { window: 7 }),
            [Effect::Stop(BLOCK.into())]
        );
        // The profile is free again: a browser of its own, on any port.
        assert_eq!(webs.port(BLOCK), None);
        webs.transition(open());
        assert!(matches!(
            webs.transition(forwarded())[..],
            [Effect::Launch { .. }]
        ));
    }

    #[test]
    fn a_forward_that_ends_before_the_window_came_leaves_the_block_its_browser() {
        let mut webs = Webs::default();
        webs.transition(open());
        webs.transition(forwarded());
        webs.transition(unforwarded("the server went away"));
        assert!(matches!(
            webs.transition(open())[..],
            [Effect::Forward { .. }]
        ));
        assert_eq!(webs.transition(forwarded()), []);
        webs.transition(mapped(7));
        assert_eq!(webs.window_of(BLOCK), Some(7));
    }

    #[test]
    fn a_browser_with_no_window_stops_the_forward() {
        let mut webs = Webs::default();
        webs.transition(open());
        let unopened = Event::Unopened {
            block: BLOCK.into(),
        };
        assert_eq!(webs.transition(unopened.clone()), []);
        webs.transition(forwarded());
        assert_eq!(
            webs.transition(unopened),
            [
                Effect::Stop(BLOCK.into()),
                Effect::Say("No browser window came for api".into())
            ]
        );
        assert_eq!(webs.stage(BLOCK), None);
    }

    #[test]
    fn a_forward_that_listens_for_a_block_no_longer_asked_for_is_stopped() {
        let mut webs = Webs::default();
        assert_eq!(webs.transition(forwarded()), [Effect::Stop(BLOCK.into())]);
    }

    #[test]
    fn a_window_that_came_late_or_twice_changes_nothing() {
        let mut webs = Webs::default();
        assert_eq!(webs.transition(mapped(7)), []);
        assert_eq!(webs.block_of(7), None);
        let mut webs = shown(7);
        webs.transition(mapped(9));
        assert_eq!(webs.window_of(BLOCK), Some(7));
    }
}
