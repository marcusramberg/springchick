//! When a device's vault is sent to the server and fetched from it. Pure:
//! [`Sync::on`] takes what happened, [`Sync::next`] answers what to do.

use std::time::Duration;

use crate::flow::{Now, PENANCE, WRONGS};
use crate::secret::Secret;

pub const EVERY: Duration = Duration::from_secs(5 * 60);
const FIRST_RETRY: Duration = Duration::from_secs(30);

/// In place of a mark, where the server has no copy.
pub const NONE: &str = "none";

/// What is kept while the agent is not running.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Memory {
    /// The server's copy that all of is in the vault here.
    pub mark: String,
    /// The vault's file as it was when all of it was in that copy.
    pub print: String,
    /// Which vault it is.
    pub vault: String,
    pub waiting: u32,
}

impl Default for Memory {
    fn default() -> Self {
        Self {
            mark: NONE.into(),
            print: String::new(),
            vault: String::new(),
            waiting: 0,
        }
    }
}

impl Memory {
    pub fn text(&self) -> String {
        let Self {
            mark,
            print,
            vault,
            waiting,
        } = self;
        format!("mark={mark}\nprint={print}\nvault={vault}\nwaiting={waiting}\n")
    }

    /// Nothing known is where every device begins, so nothing is lost by it.
    pub fn read(text: &str) -> Self {
        let of = |name: &str| {
            text.lines()
                .find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
                .map(str::to_owned)
        };
        let whole = || {
            Some(Self {
                mark: of("mark")?,
                print: of("print")?,
                vault: of("vault")?,
                waiting: of("waiting")?.parse().ok()?,
            })
        };
        whole().unwrap_or_default()
    }
}

/// The rest of the agent, as it is now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sees {
    pub open: bool,
    pub screen: bool,
    /// No one waits for the core.
    pub idle: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Here,
    There,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// Which file the vault is now. Empty when there is none.
    Print(String),
    /// The file it is a copy of.
    Copied {
        print: String,
        vault: String,
    },
    /// The vault's file after it, and whether the server's copy lacks
    /// something of it.
    Merged {
        print: String,
        vault: String,
        more: bool,
    },
    OtherKey,
    Unrelated,
    /// The key does not open this device's own vault any more.
    Shut,
    /// The core or the disk did not do it.
    Failed(String),
    /// The fetched copy took the vault's place, or stays beside it.
    Placed(String),
    /// The server's copy is fetched.
    Got(String),
    Same,
    Empty,
    Sent(String),
    Stale,
    Away(String),
    Refused(String),
    /// In the drawer, for the fetched copy.
    Typed(Secret),
    Keep(Side),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Do {
    Copy,
    Merge(Option<Secret>),
    Fetch {
        have: String,
    },
    Send {
        base: String,
    },
    /// The fetched copy becomes this device's vault, as it has none.
    Install,
    /// The vault that is not kept is left beside it.
    Keep(Side),
    /// The core forgets its key.
    Shut,
    Remember(Memory),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Copying,
    Sending,
    Fetching,
    /// Until no one waits for the core.
    ToMerge,
    Merging {
        typed: bool,
    },
    Placing(Option<Side>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Stuck {
    OtherKey { wrongs: u32 },
    Unrelated,
}

/// What the drawer says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum View {
    /// Not since the restart.
    Locked,
    /// Neither here nor there, or not here yet.
    NoVault,
    Fine,
    Sending,
    Merging,
    Away {
        minutes: u64,
        why: String,
    },
    Trouble(String),
    OtherKey {
        checking: bool,
        wrongs: u32,
        barred: bool,
    },
    Unrelated,
}

#[derive(Debug, Default)]
pub struct Sync {
    memory: Memory,
    print: Option<String>,
    step: Option<Step>,
    /// The mark of the copy that was fetched last.
    fetched: String,
    sending: (String, String),
    fetch_at: Now,
    retry_at: Now,
    tries: u32,
    away: Option<(Now, String)>,
    trouble: Option<String>,
    stuck: Option<Stuck>,
    barred_until: Now,
    typed: Option<Secret>,
    keep: Option<Side>,
    saw: Option<Sees>,
}

impl Sync {
    pub fn new(memory: Memory) -> Self {
        Self {
            memory,
            ..Self::default()
        }
    }

    pub fn waiting(&self) -> u32 {
        self.memory.waiting
    }

    fn has_vault(&self) -> bool {
        self.print.as_deref().is_some_and(|print| !print.is_empty())
    }

    fn unsent(&self) -> bool {
        self.print.as_ref() != Some(&self.memory.print)
    }

    fn remember(&mut self, now: Memory) -> Vec<Do> {
        if self.memory == now {
            return Vec::new();
        }
        self.memory = now;
        vec![Do::Remember(self.memory.clone())]
    }

    fn answered(&mut self) {
        self.away = None;
        self.trouble = None;
        self.tries = 0;
        self.retry_at = Now::ZERO;
    }

    fn later(&mut self, now: Now) {
        self.retry_at = now + EVERY;
        self.fetch_at = self.retry_at;
    }

    /// The vault here has all of the copy `mark`; the file `print` has no
    /// more than it.
    fn level(&mut self, mark: String, print: String, vault: String) -> Vec<Do> {
        let waiting = u32::from(self.print.as_ref() != Some(&print));
        self.remember(Memory {
            mark,
            print,
            vault,
            waiting,
        })
    }

    pub fn on(&mut self, event: Event, now: Now) -> Vec<Do> {
        match event {
            Event::Print(print) => return self.printed(print, now),
            Event::Typed(password) => {
                let asks = matches!(self.stuck, Some(Stuck::OtherKey { .. }));
                if asks && self.step.is_none() && now >= self.barred_until {
                    self.typed = Some(password);
                }
                return Vec::new();
            }
            Event::Keep(side) => {
                if self.stuck == Some(Stuck::Unrelated) && self.step.is_none() {
                    self.keep = Some(side);
                }
                return Vec::new();
            }
            _ => {}
        }
        let Some(step) = self.step.take() else {
            return Vec::new();
        };
        match (step, event) {
            (Step::Copying, Event::Copied { print, vault }) => {
                let known = &self.memory.vault;
                if !known.is_empty() && *known != vault {
                    // Another vault is in its place. The server's copy is not
                    // to be written over, but fetched and looked at.
                    self.memory.mark = NONE.into();
                    self.memory.vault.clear();
                    self.fetch_at = now;
                    return vec![Do::Remember(self.memory.clone())];
                }
                self.sending = (print, vault);
                self.step = Some(Step::Sending);
                vec![Do::Send {
                    base: self.memory.mark.clone(),
                }]
            }
            (Step::Sending, Event::Sent(mark)) => {
                self.answered();
                self.fetch_at = now + EVERY;
                let (print, vault) = std::mem::take(&mut self.sending);
                self.level(mark, print, vault)
            }
            (Step::Sending, Event::Stale) => {
                self.answered();
                self.fetch()
            }
            (Step::Fetching, Event::Got(mark)) => {
                self.answered();
                self.fetched = mark;
                self.fetch_at = now + EVERY;
                if self.has_vault() {
                    self.step = Some(Step::ToMerge);
                    return Vec::new();
                }
                self.step = Some(Step::Placing(None));
                vec![Do::Install]
            }
            (Step::Fetching, Event::Same) => {
                self.answered();
                self.fetch_at = now + EVERY;
                Vec::new()
            }
            (Step::Fetching, Event::Empty) => {
                self.answered();
                self.stuck = None;
                self.fetch_at = now + EVERY;
                self.remember(Memory {
                    mark: NONE.into(),
                    print: String::new(),
                    ..self.memory.clone()
                })
            }
            (Step::Merging { .. }, Event::Merged { print, vault, more }) => {
                self.stuck = None;
                self.trouble = None;
                self.print = Some(print.clone());
                let mark = std::mem::take(&mut self.fetched);
                if !more {
                    return self.level(mark, print, vault);
                }
                self.remember(Memory {
                    mark,
                    print: String::new(),
                    vault,
                    waiting: self.memory.waiting,
                })
            }
            (Step::Merging { typed }, Event::OtherKey) => {
                let before = match self.stuck {
                    Some(Stuck::OtherKey { wrongs }) => wrongs,
                    _ => 0,
                };
                let wrongs = before + u32::from(typed);
                if typed && wrongs % WRONGS == 0 {
                    self.barred_until = now + PENANCE;
                }
                self.stuck = Some(Stuck::OtherKey { wrongs });
                Vec::new()
            }
            (Step::Merging { .. }, Event::Unrelated) => {
                self.stuck = Some(Stuck::Unrelated);
                Vec::new()
            }
            (Step::Placing(side), Event::Placed(print)) => {
                self.stuck = None;
                self.trouble = None;
                let mark = std::mem::take(&mut self.fetched);
                if side == Some(Side::Here) {
                    return self.remember(Memory {
                        mark,
                        ..Memory::default()
                    });
                }
                self.print = Some(print.clone());
                // Merged once it opens, which says which vault it is.
                let mut out = self.level(NONE.into(), print, String::new());
                if side.is_some() {
                    out.push(Do::Shut);
                }
                out
            }
            (_, Event::Shut) => vec![Do::Shut],
            (_, Event::Away(why)) => {
                let since = self.away.take().map_or(now, |(since, _)| since);
                self.away = Some((since, why));
                let wait = FIRST_RETRY * 2u32.pow(self.tries.min(4));
                self.tries += 1;
                self.retry_at = now + wait.min(EVERY);
                Vec::new()
            }
            (_, Event::Refused(why)) => {
                self.answered();
                self.trouble = Some(why);
                self.later(now);
                Vec::new()
            }
            (_, Event::Failed(why)) => {
                self.trouble = Some(why);
                self.later(now);
                Vec::new()
            }
            (step, _) => {
                self.step = Some(step);
                Vec::new()
            }
        }
    }

    fn printed(&mut self, print: String, now: Now) -> Vec<Do> {
        let first = self.print.is_none();
        if self.print.as_ref() == Some(&print) {
            return Vec::new();
        }
        self.print = Some(print);
        if !self.has_vault() {
            self.fetch_at = now;
            return Vec::new();
        }
        // It is worth a try, whatever went wrong before.
        self.retry_at = now;
        if self.stuck.is_some() {
            self.fetched.clear();
            self.fetch_at = now;
        }
        let counted = first && self.memory.waiting > 0;
        if !self.unsent() || counted || (first && self.memory.print.is_empty()) {
            return Vec::new();
        }
        self.remember(Memory {
            waiting: self.memory.waiting + 1,
            ..self.memory.clone()
        })
    }

    fn fetch(&mut self) -> Vec<Do> {
        self.step = Some(Step::Fetching);
        let have = match self.stuck {
            Some(_) => self.fetched.clone(),
            None => self.memory.mark.clone(),
        };
        vec![Do::Fetch { have }]
    }

    pub fn next(&mut self, sees: Sees, now: Now) -> Vec<Do> {
        let before = self.saw.replace(sees);
        let came = |of: fn(Sees) -> bool| of(sees) && !before.is_some_and(of);
        if came(|s| s.screen) || came(|s| s.open) {
            self.retry_at = now;
            self.fetch_at = now;
        }
        if !sees.screen || self.print.is_none() {
            return Vec::new();
        }
        if self.step == Some(Step::ToMerge) && sees.open && sees.idle {
            self.step = Some(Step::Merging { typed: false });
            return vec![Do::Merge(None)];
        }
        if self.step == Some(Step::ToMerge) && !sees.open {
            self.step = None;
        }
        if self.step.is_some() || (self.has_vault() && !sees.open) {
            return Vec::new();
        }
        if self.stuck.is_some() && sees.idle {
            if let Some(password) = self.typed.take() {
                self.step = Some(Step::Merging { typed: true });
                return vec![Do::Merge(Some(password))];
            }
            if let Some(side) = self.keep.take() {
                self.step = Some(Step::Placing(Some(side)));
                return vec![Do::Keep(side)];
            }
        }
        if now < self.retry_at {
            return Vec::new();
        }
        let sends = self.has_vault() && self.unsent() && self.stuck.is_none();
        // The first word of a server is what it has.
        if sends && self.memory.vault.is_empty() && self.memory.mark == NONE && now >= self.fetch_at
        {
            return self.fetch();
        }
        if sends {
            if !sees.idle {
                return Vec::new();
            }
            self.step = Some(Step::Copying);
            return vec![Do::Copy];
        }
        if now >= self.fetch_at {
            return self.fetch();
        }
        Vec::new()
    }

    pub fn view(&self, sees: Sees, now: Now) -> View {
        if let Some(why) = &self.trouble {
            return View::Trouble(why.clone());
        }
        if let Some((since, why)) = &self.away {
            return View::Away {
                minutes: now.saturating_sub(*since).as_secs() / 60,
                why: why.clone(),
            };
        }
        if self.print.is_some() && !self.has_vault() {
            return View::NoVault;
        }
        if !sees.open {
            return View::Locked;
        }
        match self.stuck {
            Some(Stuck::OtherKey { wrongs }) => {
                return View::OtherKey {
                    checking: self.typed.is_some()
                        || matches!(self.step, Some(Step::Merging { .. })),
                    wrongs,
                    barred: now < self.barred_until,
                }
            }
            Some(Stuck::Unrelated) => return View::Unrelated,
            None => {}
        }
        match self.step {
            Some(Step::ToMerge | Step::Merging { .. } | Step::Placing(_)) => View::Merging,
            Some(Step::Copying | Step::Sending) => View::Sending,
            Some(Step::Fetching) | None => View::Fine,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEES: Sees = Sees {
        open: true,
        screen: true,
        idle: true,
    };
    const VAULT: &str = "the vault";

    /// A device, with its vault as the numbers of what was saved in it.
    struct Device {
        sync: Sync,
        sees: Sees,
        now: Now,
        did: Vec<Do>,
    }

    fn print(text: &str) -> Event {
        Event::Print(text.into())
    }

    fn copied(text: &str) -> Event {
        Event::Copied {
            print: text.into(),
            vault: VAULT.into(),
        }
    }

    fn merged(text: &str, more: bool) -> Event {
        Event::Merged {
            print: text.into(),
            vault: VAULT.into(),
            more,
        }
    }

    fn got(mark: &str) -> Event {
        Event::Got(mark.into())
    }

    fn fetch(have: &str) -> Do {
        Do::Fetch { have: have.into() }
    }

    fn send(base: &str) -> Do {
        Do::Send { base: base.into() }
    }

    impl Device {
        fn new(memory: Memory, vault: &str) -> Self {
            let mut one = Self {
                sync: Sync::new(memory),
                sees: SEES,
                now: Duration::from_secs(1000),
                did: Vec::new(),
            };
            one.did = one.sync.on(print(vault), one.now);
            one
        }

        /// All that was here is on the server, as `m1`.
        fn level() -> Self {
            let memory = Memory {
                mark: "m1".into(),
                print: "a".into(),
                vault: VAULT.into(),
                waiting: 0,
            };
            let mut one = Self::new(memory, "a");
            assert_eq!(one.next(), [fetch("m1")]);
            assert_eq!(one.on(Event::Same), []);
            one
        }

        /// What it does but remember.
        fn on(&mut self, event: Event) -> Vec<Do> {
            let mut out = self.sync.on(event, self.now);
            out.extend(self.sync.next(self.sees, self.now));
            self.did.extend(out.clone());
            out.retain(|one| !matches!(one, Do::Remember(_)));
            out
        }

        fn next(&mut self) -> Vec<Do> {
            self.sync.next(self.sees, self.now)
        }

        fn after(&mut self, time: Duration) -> Vec<Do> {
            self.now += time;
            self.next()
        }

        fn view(&self) -> View {
            self.sync.view(self.sees, self.now)
        }

        fn stuck(event: Event) -> Self {
            let mut one = Self::level();
            assert_eq!(one.after(EVERY), [fetch("m1")]);
            assert_eq!(one.on(got("m2")), [Do::Merge(None)]);
            assert_eq!(one.on(event), []);
            one
        }

        fn typed(&mut self) -> Vec<Do> {
            self.on(Event::Typed(Secret::new("typed")))
        }
    }

    #[test]
    fn a_saved_vault_is_sent_on_the_copy_it_holds_all_of() {
        let mut one = Device::level();
        assert_eq!(one.on(print("b")), [Do::Copy]);
        assert_eq!((one.sync.waiting(), one.view()), (1, View::Sending));
        assert_eq!(one.on(copied("b")), [send("m1")]);
        assert_eq!(one.on(Event::Sent("m2".into())), []);
        assert_eq!((one.sync.waiting(), one.view()), (0, View::Fine));
        assert_eq!(one.on(print("c")), [Do::Copy]);
        assert_eq!(one.on(copied("c")), [send("m2")]);
    }

    #[test]
    fn a_refused_copy_is_fetched_merged_and_sent_on_the_newer_one() {
        let mut one = Device::level();
        one.on(print("b"));
        one.on(copied("b"));
        assert_eq!(one.on(Event::Stale), [fetch("m1")]);
        assert_eq!(one.on(got("m2")), [Do::Merge(None)]);
        assert_eq!(one.on(merged("c", true)), [Do::Copy]);
        assert_eq!(one.sync.waiting(), 1);
        assert_eq!(one.on(copied("c")), [send("m2")]);
        one.on(Event::Sent("m3".into()));
        assert_eq!((one.on(print("c")), one.sync.waiting()), (vec![], 0));
    }

    #[test]
    fn a_merge_that_took_all_the_server_had_and_had_no_more_sends_nothing() {
        let mut one = Device::level();
        assert_eq!(one.after(EVERY), [fetch("m1")]);
        assert_eq!(one.on(got("m2")), [Do::Merge(None)]);
        assert_eq!(one.on(merged("b", false)), []);
        assert_eq!(one.on(print("b")), []);
        assert_eq!(one.after(EVERY), [fetch("m2")]);
    }

    #[test]
    fn the_server_is_asked_every_five_minutes_and_when_the_vault_or_the_screen_opens() {
        let mut one = Device::level();
        assert_eq!(one.after(EVERY - Duration::from_secs(1)), []);
        assert_eq!(one.after(Duration::from_secs(1)), [fetch("m1")]);
        one.on(Event::Same);
        for of in [
            |sees: &mut Sees| sees.screen ^= true,
            |sees: &mut Sees| sees.open ^= true,
        ] {
            of(&mut one.sees);
            assert_eq!(one.after(EVERY * 3), []);
            assert_eq!(one.on(print("b")), []);
            assert_eq!(one.on(print("a")), []);
            of(&mut one.sees);
            assert_eq!(one.next(), [fetch("m1")]);
            one.on(Event::Same);
        }
    }

    #[test]
    fn the_core_is_left_alone_while_a_site_waits_for_it() {
        let mut one = Device::level();
        one.sees.idle = false;
        assert_eq!(one.on(print("b")), []);
        one.sees.idle = true;
        assert_eq!(one.next(), [Do::Copy]);
        one.on(copied("b"));
        one.on(Event::Stale);
        one.sees.idle = false;
        assert_eq!(one.on(got("m2")), []);
        one.sees.idle = true;
        assert_eq!(one.next(), [Do::Merge(None)]);
    }

    #[test]
    fn changes_wait_while_the_server_is_away_and_go_out_when_it_is_back() {
        let mut one = Device::level();
        one.on(print("b"));
        one.on(copied("b"));
        assert_eq!(one.on(Event::Away("no route".into())), []);
        assert_eq!(one.after(Duration::from_secs(29)), []);
        assert_eq!(one.on(print("c")), [Do::Copy]);
        one.on(copied("c"));
        one.on(Event::Away("no route".into()));
        one.now += Duration::from_secs(60);
        let away = |minutes| View::Away {
            minutes,
            why: "no route".into(),
        };
        assert_eq!((one.sync.waiting(), one.view()), (2, away(1)));
        let mut tries = 0;
        for _ in 0..60 {
            if one.after(Duration::from_secs(60)) == [Do::Copy] {
                tries += 1;
                one.on(copied("c"));
                one.on(Event::Away("no route".into()));
            }
        }
        assert!((12..=16).contains(&tries), "{tries}");
        assert_eq!(one.after(EVERY), [Do::Copy]);
        one.on(copied("c"));
        one.on(Event::Sent("m2".into()));
        assert_eq!((one.sync.waiting(), one.view()), (0, View::Fine));
    }

    #[test]
    fn what_waits_is_known_after_a_restart() {
        let mut one = Device::level();
        one.on(print("b"));
        let Some(Do::Remember(memory)) = one.did.iter().rfind(|d| matches!(d, Do::Remember(_)))
        else {
            panic!("nothing is remembered");
        };
        let memory = Memory::read(&memory.text());
        let mut again = Device::new(memory, "b");
        assert_eq!(again.sync.waiting(), 1);
        assert_eq!(again.next(), [Do::Copy]);
        let mut changed_by_keepassxc = Device::new(Device::level().sync.memory, "x");
        assert_eq!(changed_by_keepassxc.sync.waiting(), 1);
        assert_eq!(changed_by_keepassxc.next(), [Do::Copy]);
    }

    #[test]
    fn a_memory_that_cannot_be_read_is_none() {
        for text in ["", "mark=m1", "mark=m\nprint=a\nvault=v\nwaiting=x"] {
            assert_eq!(Memory::read(text), Memory::default());
        }
    }

    #[test]
    fn the_first_of_a_server_is_what_it_has() {
        let mut one = Device::new(Memory::default(), "a");
        assert_eq!(one.next(), [fetch(NONE)]);
        assert_eq!(one.on(Event::Same), [Do::Copy]);
        assert_eq!(one.on(copied("a")), [send(NONE)]);

        let mut two = Device::new(Memory::default(), "a");
        two.next();
        assert_eq!(two.on(got("m1")), [Do::Merge(None)]);
    }

    #[test]
    fn a_device_with_no_vault_gets_the_servers_before_any_password() {
        let mut one = Device::new(Memory::default(), "");
        one.sees.open = false;
        assert_eq!((one.next(), one.view()), (vec![fetch(NONE)], View::NoVault));
        assert_eq!(one.on(Event::Same), []);
        assert_eq!(one.after(EVERY), [fetch(NONE)]);
        assert_eq!(one.on(got("m1")), [Do::Install]);
        assert_eq!(one.on(Event::Placed("a".into())), []);
        assert_eq!(one.view(), View::Locked);
        one.sees.open = true;
        assert_eq!(one.next(), [fetch(NONE)]);
        assert_eq!(one.on(got("m1")), [Do::Merge(None)]);
        assert_eq!(one.on(merged("a", false)), []);
        assert_eq!(one.sync.memory.vault, VAULT);
    }

    #[test]
    fn a_server_that_lost_its_copy_gets_this_one() {
        let mut one = Device::level();
        one.after(EVERY);
        assert_eq!(one.on(Event::Empty), [Do::Copy]);
        assert_eq!(one.on(copied("a")), [send(NONE)]);
    }

    #[test]
    fn another_vault_in_the_files_place_is_not_written_over_the_servers() {
        let mut one = Device::level();
        one.on(print("x"));
        let other = Event::Copied {
            print: "x".into(),
            vault: "another".into(),
        };
        assert_eq!(one.on(other), [fetch(NONE)]);
        assert_eq!(one.on(got("m1")), [Do::Merge(None)]);
        assert_eq!(one.on(Event::Unrelated), []);
        assert_eq!(one.view(), View::Unrelated);
    }

    #[test]
    fn of_two_vaults_that_are_not_the_same_a_person_says_which_to_keep() {
        for _ in 0..2 {
            let mut one = Device::stuck(Event::Unrelated);
            assert_eq!(one.on(print("b")), [fetch("")]);
            assert_eq!(one.on(got("m2")), [Do::Merge(None)]);
            assert_eq!(one.on(Event::Unrelated), []);
            assert_eq!(one.on(Event::Keep(Side::Here)), [Do::Keep(Side::Here)]);
            assert_eq!(one.on(Event::Placed(String::new())), [Do::Copy]);
            assert_eq!(one.on(copied("b")), [send("m2")]);
        }
        let mut one = Device::stuck(Event::Unrelated);
        assert_eq!(one.after(EVERY), [fetch("m2")]);
        assert_eq!(one.on(Event::Same), []);
        assert_eq!(one.on(Event::Keep(Side::There)), [Do::Keep(Side::There)]);
        assert_eq!(one.on(Event::Placed("theirs".into())), [Do::Shut]);
        assert_eq!(one.on(print("theirs")), []);
        assert_eq!(one.sync.waiting(), 0);
    }

    #[test]
    fn a_choice_between_vaults_is_heard_only_when_one_is_asked_for() {
        let mut one = Device::level();
        assert_eq!(one.on(Event::Keep(Side::There)), []);
        assert_eq!(one.typed(), []);
        assert_eq!(one.after(EVERY), [fetch("m1")]);
    }

    #[test]
    fn a_copy_with_another_password_takes_it_and_nothing_is_sent_before() {
        let mut one = Device::stuck(Event::OtherKey);
        let asks = |wrongs, barred| View::OtherKey {
            checking: false,
            wrongs,
            barred,
        };
        assert_eq!(one.view(), asks(0, false));
        assert_eq!(one.after(EVERY), [fetch("m2")]);
        assert_eq!(one.on(got("m3")), [Do::Merge(None)]);
        assert_eq!(one.on(Event::OtherKey), []);
        assert_eq!(one.view(), asks(0, false));
        for wrongs in 1..=WRONGS {
            assert!(matches!(one.typed()[..], [Do::Merge(Some(_))]));
            assert_eq!(one.on(Event::OtherKey), []);
            assert_eq!(one.view(), asks(wrongs, wrongs == WRONGS));
        }
        assert_eq!(one.typed(), []);
        one.now += PENANCE;
        assert!(matches!(one.typed()[..], [Do::Merge(Some(_))]));
        assert_eq!(one.on(merged("b", true)), [Do::Copy]);
        assert_eq!(one.on(copied("b")), [send("m3")]);
    }

    #[test]
    fn a_vault_whose_own_password_was_changed_is_shut() {
        let mut one = Device::level();
        one.on(print("b"));
        assert_eq!(one.sync.on(Event::Shut, one.now), [Do::Shut]);
        one.sees.open = false;
        assert_eq!((one.next(), one.view()), (vec![], View::Locked));
        one.sees.open = true;
        assert_eq!(one.next(), [Do::Copy]);
    }

    #[test]
    fn what_went_wrong_is_said_until_it_goes_well_and_is_not_tried_at_once() {
        let mut one = Device::level();
        one.on(print("b"));
        one.on(copied("b"));
        assert_eq!(one.on(Event::Refused("too large".into())), []);
        assert_eq!(one.view(), View::Trouble("too large".into()));
        assert_eq!(one.after(Duration::from_secs(60)), []);
        assert_eq!(one.after(EVERY), [Do::Copy]);
        one.on(copied("b"));
        one.on(Event::Sent("m2".into()));
        assert_eq!(one.view(), View::Fine);
    }

    #[test]
    fn a_vault_saved_again_while_it_is_sent_is_sent_again() {
        let mut one = Device::level();
        one.on(print("b"));
        one.on(copied("b"));
        assert_eq!(one.on(print("c")), []);
        assert_eq!(one.on(Event::Sent("m2".into())), [Do::Copy]);
        assert_eq!(one.sync.waiting(), 1);
    }
}
