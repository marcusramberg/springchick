//! Whether a passkey may be used. Pure: [`Flow::on`] takes what happened and
//! answers what to do.

use std::time::{Duration, Instant};

use serde_json::Value;

use crate::names::host;
use crate::refusal::{dom_name, NOT_ALLOWED};
use crate::secret::Secret;
use crate::wire::{Account, Ask, Finger, Kind, Said, Told};

pub const PATIENCE: Duration = Duration::from_secs(2 * 60);
pub const WRONGS: u32 = 5;
pub const PENANCE: Duration = Duration::from_secs(60);

pub type Client = u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Unknown,
    Open,
    Locked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sensor {
    Ready,
    Matched,
    Missed,
    Unclear,
    Off,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Unlocked,
    Wrong,
    Found {
        site: String,
        name: String,
        accounts: Vec<Account>,
    },
    Response(Value),
    Refused(i64),
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Said(Client, Said),
    /// In the drawer, for the question with this number.
    Typed(u32, Secret),
    Dismissed(u32),
    NoDrawer(u32),
    Gone(Client),
    Core(Answer),
    Finger(u32, Sensor),
    Screen(Screen),
    Tick,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Do {
    Tell(Client, Told),
    OpenDrawer(u32),
    Unlock(Secret),
    Find(Ask),
    Finish(String),
    Drop,
    Forget,
    Read(u32),
    StopReading,
    /// The sensor's count of misses starts again.
    FreshSensor,
}

#[derive(Clone, Debug)]
enum Stage {
    Locked,
    Unlocking,
    Finding,
    Approving,
    Checking,
    Finishing,
}

#[derive(Clone, Debug)]
struct Request {
    id: u32,
    client: Client,
    ask: Ask,
    since: Instant,
    stage: Stage,
    verified: bool,
    site: String,
    name: String,
    accounts: Vec<Account>,
    chosen: String,
    read: u32,
    finger: Finger,
    typing: bool,
    wrong: bool,
}

/// What the drawer asks the password for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub id: u32,
    pub kind: Kind,
    /// The site, or where the request came from while the vault is shut.
    pub site: String,
    pub account: Option<String>,
    pub wrong: bool,
    pub checking: bool,
}

#[derive(Debug)]
pub struct Flow {
    screen: Screen,
    open: bool,
    request: Option<Request>,
    /// A core answers in order: what it says to a request that ended is
    /// passed over by count.
    stale: u32,
    wrongs: u32,
    barred_until: Option<Instant>,
    reads: u32,
    asks: u32,
}

impl Default for Flow {
    fn default() -> Self {
        Self {
            screen: Screen::Unknown,
            open: false,
            request: None,
            stale: 0,
            wrongs: 0,
            barred_until: None,
            reads: 0,
            asks: 0,
        }
    }
}

fn failed(client: Client, name: &str, said: &str, show: bool) -> Do {
    Do::Tell(
        client,
        Told::Failed {
            name: name.into(),
            said: said.into(),
            show,
        },
    )
}

impl Request {
    fn waits_for_core(&self) -> bool {
        matches!(
            self.stage,
            Stage::Unlocking | Stage::Finding | Stage::Checking | Stage::Finishing
        )
    }

    fn lacks_account(&self) -> bool {
        self.ask.kind == Kind::Get && self.chosen.is_empty()
    }

    fn show(&self) -> Do {
        let told = match self.stage {
            Stage::Locked => Told::Unlock {
                origin: self.ask.origin.clone(),
                typing: self.typing,
            },
            Stage::Approving => Told::Approve {
                kind: self.ask.kind,
                site: self.site.clone(),
                accounts: self.accounts.clone(),
                chosen: self.chosen.clone(),
                name: self.name.clone(),
                verified: self.verified,
                finger: self.finger,
                typing: self.typing,
            },
            _ => Told::Working,
        };
        Do::Tell(self.client, told)
    }
}

impl Flow {
    pub fn on(&mut self, event: Event, now: Instant) -> Vec<Do> {
        match event {
            Event::Said(client, Said::Ask(ask)) => self.asked(client, ask, now),
            Event::Said(client, said) => {
                if self.request.as_ref().map(|r| r.client) != Some(client) {
                    return Vec::new();
                }
                match said {
                    Said::Choose { credential } => self.chose(credential),
                    Said::UsePassword => self.use_password(),
                    Said::Approve => self.approved(),
                    Said::Ask(_) => Vec::new(),
                }
            }
            Event::Typed(id, text) => self.typed(id, text, now),
            Event::Dismissed(id) => match &mut self.request {
                Some(request) if request.id == id && request.typing => {
                    if request.waits_for_core() {
                        return self.end(Some((NOT_ALLOWED, "It was cancelled.", false)));
                    }
                    request.typing = false;
                    request.wrong = false;
                    vec![request.show()]
                }
                _ => Vec::new(),
            },
            Event::NoDrawer(id) => match &self.request {
                Some(request) if request.id == id => self.end(Some((NOT_ALLOWED, NO_DRAWER, true))),
                _ => Vec::new(),
            },
            Event::Gone(client) => match &self.request {
                Some(request) if request.client == client => self.end(None),
                _ => Vec::new(),
            },
            Event::Core(answer) => self.answered(answer, now),
            Event::Finger(read, sensor) => self.felt(read, sensor),
            Event::Screen(screen) => {
                self.screen = screen;
                if screen == Screen::Open {
                    return Vec::new();
                }
                self.end(Some((NOT_ALLOWED, "The screen is locked.", false)))
            }
            Event::Tick => self.tick(now),
        }
    }

    pub fn question(&self) -> Option<Question> {
        let request = self.request.as_ref().filter(|r| r.typing)?;
        let account = request.accounts.iter().find(|a| a.id == request.chosen);
        Some(Question {
            id: request.id,
            kind: request.ask.kind,
            site: if request.site.is_empty() {
                host(&request.ask.origin).to_owned()
            } else {
                request.site.clone()
            },
            account: account.map(|a| a.name.clone()),
            wrong: request.wrong,
            checking: request.waits_for_core(),
        })
    }

    /// The screen was asked to lock and nothing said that it did, so nothing
    /// will say that it is open again either.
    pub fn distrust_screen(&mut self) -> Vec<Do> {
        let mut out = self.end(Some((NOT_ALLOWED, "The screen is locked.", false)));
        self.open = false;
        out.push(Do::Forget);
        out
    }

    fn end(&mut self, why: Option<(&str, &str, bool)>) -> Vec<Do> {
        let Some(request) = self.request.take() else {
            return Vec::new();
        };
        if request.waits_for_core() {
            self.stale += 1;
        }
        let mut out = vec![Do::StopReading, Do::Drop];
        if let Some((name, said, show)) = why {
            out.push(failed(request.client, name, said, show));
        }
        out
    }

    fn asked(&mut self, client: Client, ask: Ask, now: Instant) -> Vec<Do> {
        match self.screen {
            Screen::Open => {}
            Screen::Locked => {
                return vec![failed(client, NOT_ALLOWED, "The screen is locked.", false)]
            }
            Screen::Unknown => {
                let said = "The vault cannot tell whether the screen is locked, so it stays shut. \
                            It needs a systemd-logind session.";
                return vec![failed(client, NOT_ALLOWED, said, true)];
            }
        }
        if self.request.is_some() {
            let said = "Another passkey request is waiting. Finish or cancel it first.";
            return vec![failed(client, NOT_ALLOWED, said, true)];
        }
        let mut out = Vec::new();
        let open = self.open;
        self.asks += 1;
        let request = Request {
            id: self.asks,
            client,
            since: now,
            stage: if open { Stage::Finding } else { Stage::Locked },
            verified: false,
            site: String::new(),
            name: String::new(),
            accounts: Vec::new(),
            chosen: String::new(),
            read: 0,
            finger: Finger::Off,
            typing: false,
            wrong: false,
            ask,
        };
        if open {
            out.push(Do::Find(request.ask.clone()));
        }
        out.push(request.show());
        self.request = Some(request);
        out
    }

    fn chose(&mut self, credential: String) -> Vec<Do> {
        let Some(request) = &mut self.request else {
            return Vec::new();
        };
        let known = request.accounts.iter().any(|a| a.id == credential);
        if !known || !request.lacks_account() || !matches!(request.stage, Stage::Approving) {
            return Vec::new();
        }
        request.chosen = credential;
        if request.verified {
            self.finish()
        } else {
            self.approve()
        }
    }

    fn use_password(&mut self) -> Vec<Do> {
        let Some(request) = &mut self.request else {
            return Vec::new();
        };
        match request.stage {
            Stage::Locked => {}
            Stage::Approving if !request.verified && !request.lacks_account() => {}
            _ => return Vec::new(),
        }
        request.typing = true;
        vec![request.show(), Do::OpenDrawer(request.id)]
    }

    fn typed(&mut self, id: u32, text: Secret, now: Instant) -> Vec<Do> {
        let Some(request) = &mut self.request else {
            return Vec::new();
        };
        if request.id != id || !request.typing {
            return Vec::new();
        }
        request.stage = match request.stage {
            Stage::Locked => Stage::Unlocking,
            Stage::Approving if !request.verified => Stage::Checking,
            _ => return Vec::new(),
        };
        if self.barred_until.is_some_and(|until| now < until) {
            request.stage = Stage::Locked;
            return self.end(Some((NOT_ALLOWED, BARRED, true)));
        }
        vec![Do::StopReading, request.show(), Do::Unlock(text)]
    }

    fn approved(&mut self) -> Vec<Do> {
        match &self.request {
            Some(request)
                if request.verified
                    && !request.lacks_account()
                    && matches!(request.stage, Stage::Approving) =>
            {
                self.finish()
            }
            _ => Vec::new(),
        }
    }

    fn finish(&mut self) -> Vec<Do> {
        let Some(request) = &mut self.request else {
            return Vec::new();
        };
        request.stage = Stage::Finishing;
        vec![
            Do::StopReading,
            request.show(),
            Do::Finish(request.chosen.clone()),
        ]
    }

    fn approve(&mut self) -> Vec<Do> {
        let Some(request) = &mut self.request else {
            return Vec::new();
        };
        request.stage = Stage::Approving;
        if request.verified || request.lacks_account() {
            return vec![request.show()];
        }
        self.reads += 1;
        request.read = self.reads;
        request.finger = Finger::Off;
        vec![request.show(), Do::Read(request.read)]
    }

    fn answered(&mut self, answer: Answer, now: Instant) -> Vec<Do> {
        let after_the_end = self.stale > 0;
        if after_the_end {
            self.stale -= 1;
        }
        match &answer {
            // The screen may have locked since it was typed.
            Answer::Unlocked if after_the_end => {
                self.open = false;
                return vec![Do::Forget];
            }
            Answer::Unlocked => {
                self.wrongs = 0;
                self.open = true;
            }
            Answer::Wrong => {
                self.wrongs += 1;
                if self.wrongs >= WRONGS {
                    self.wrongs = 0;
                    self.barred_until = Some(now + PENANCE);
                }
            }
            _ => {}
        }
        if after_the_end {
            return Vec::new();
        }
        let Some(request) = &mut self.request else {
            return Vec::new();
        };
        match (&request.stage, answer) {
            (Stage::Unlocking, Answer::Unlocked) => {
                request.verified = true;
                request.typing = false;
                request.stage = Stage::Finding;
                vec![Do::FreshSensor, Do::Find(request.ask.clone())]
            }
            (Stage::Checking, Answer::Unlocked) => {
                request.verified = true;
                request.typing = false;
                let mut out = vec![Do::FreshSensor];
                out.extend(self.finish());
                out
            }
            (Stage::Unlocking | Stage::Checking, Answer::Wrong) => {
                if self.barred_until.is_some_and(|until| now < until) {
                    request.stage = Stage::Approving;
                    return self.end(Some((NOT_ALLOWED, BARRED, true)));
                }
                request.wrong = true;
                if matches!(request.stage, Stage::Unlocking) {
                    request.stage = Stage::Locked;
                    return vec![request.show()];
                }
                self.approve()
            }
            (
                Stage::Finding,
                Answer::Found {
                    site,
                    name,
                    accounts,
                },
            ) => {
                if accounts.is_empty() && request.ask.kind == Kind::Get {
                    request.stage = Stage::Approving;
                    let said = format!("There is no passkey for {site} in the vault.");
                    return self.end(Some((NOT_ALLOWED, &said, true)));
                }
                request.chosen = match accounts.as_slice() {
                    [only] => only.id.clone(),
                    [first, ..] if request.ask.kind == Kind::Create => first.id.clone(),
                    _ => String::new(),
                };
                (request.site, request.name, request.accounts) = (site, name, accounts);
                self.approve()
            }
            (Stage::Finishing, Answer::Response(response)) => {
                let client = request.client;
                self.request = None;
                vec![Do::Tell(client, Told::Done { response })]
            }
            (_, Answer::Refused(code)) => {
                request.stage = Stage::Approving;
                self.end(Some((dom_name(code), "The passkey was refused.", false)))
            }
            (_, Answer::Error(why)) => {
                request.stage = Stage::Approving;
                self.end(Some((
                    NOT_ALLOWED,
                    &format!("The vault said: {why}."),
                    true,
                )))
            }
            (_, _) => {
                request.stage = Stage::Approving;
                self.end(Some((
                    NOT_ALLOWED,
                    "The vault did not answer as asked.",
                    true,
                )))
            }
        }
    }

    fn felt(&mut self, read: u32, sensor: Sensor) -> Vec<Do> {
        let Some(request) = &mut self.request else {
            return Vec::new();
        };
        let reading = matches!(request.stage, Stage::Approving) && !request.verified;
        if !reading || request.read != read {
            return Vec::new();
        }
        request.finger = match sensor {
            Sensor::Matched => {
                request.verified = true;
                request.typing = false;
                return self.finish();
            }
            Sensor::Ready => Finger::Reading,
            Sensor::Missed => Finger::Missed,
            Sensor::Unclear => Finger::Unclear,
            Sensor::Off => Finger::Off,
        };
        vec![request.show()]
    }

    fn tick(&mut self, now: Instant) -> Vec<Do> {
        match &self.request {
            Some(request)
                if matches!(request.stage, Stage::Locked | Stage::Approving)
                    && now - request.since >= PATIENCE =>
            {
                self.end(Some((NOT_ALLOWED, "The passkey request timed out.", false)))
            }
            _ => Vec::new(),
        }
    }
}

const NO_DRAWER: &str =
    "springchick did not open the drawer for the vault's password. If a window is fullscreen, leave fullscreen and try again.";
const BARRED: &str = "Too many wrong passwords. Try again in a minute.";

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ME: Client = 1;

    struct Trial {
        flow: Flow,
        now: Instant,
    }

    impl Trial {
        fn new() -> Self {
            let mut flow = Flow::default();
            flow.on(Event::Screen(Screen::Open), Instant::now());
            Self {
                flow,
                now: Instant::now(),
            }
        }

        fn unlocked() -> Self {
            let mut trial = Self::new();
            trial.ask(Kind::Get);
            trial.password();
            trial.on(Event::Core(Answer::Unlocked));
            trial.on(Event::Gone(ME));
            trial.on(found(&["a"]));
            trial
        }

        fn on(&mut self, event: Event) -> Vec<Do> {
            self.flow.on(event, self.now)
        }

        fn ask(&mut self, kind: Kind) -> Vec<Do> {
            self.on(Event::Said(ME, Said::Ask(ask(kind))))
        }

        fn password(&mut self) -> Vec<Do> {
            self.on(Event::Said(ME, Said::UsePassword));
            self.typed()
        }

        fn typed(&mut self) -> Vec<Do> {
            let id = self.flow.question().map_or(0, |q| q.id);
            self.on(Event::Typed(id, Secret::new("typed")))
        }

        /// Asked and found, with the sensor reading: the number of the read.
        fn waiting(&mut self) -> u32 {
            self.ask(Kind::Get);
            let out = self.on(found(&["a"]));
            let read = out.iter().find_map(|d| match d {
                Do::Read(read) => Some(*read),
                _ => None,
            });
            read.expect("the sensor is read")
        }
    }

    fn ask(kind: Kind) -> Ask {
        Ask {
            kind,
            origin: "https://a.test".into(),
            public_key: json!({}),
        }
    }

    fn found(ids: &[&str]) -> Event {
        let account = |id: &&str| Account {
            id: (*id).into(),
            name: format!("user {id}"),
        };
        Event::Core(Answer::Found {
            site: "a.test".into(),
            name: "new".into(),
            accounts: ids.iter().map(account).collect(),
        })
    }

    fn finishes(out: &[Do]) -> Option<&str> {
        out.iter().find_map(|d| match d {
            Do::Finish(id) => Some(id.as_str()),
            _ => None,
        })
    }

    fn failure(out: &[Do]) -> Option<&str> {
        out.iter().find_map(|d| match d {
            Do::Tell(_, Told::Failed { said, .. }) => Some(said.as_str()),
            _ => None,
        })
    }

    fn asks_password(out: &[Do]) -> bool {
        out.iter()
            .any(|d| matches!(d, Do::Tell(_, Told::Unlock { .. })))
    }

    #[test]
    fn nothing_is_asked_of_the_vault_while_the_screen_is_locked_or_unheard_of() {
        for screen in [Screen::Locked, Screen::Unknown] {
            let mut trial = Trial::unlocked();
            trial.on(Event::Screen(screen));
            let out = trial.ask(Kind::Get);
            assert!(failure(&out).is_some());
            assert_eq!(out.len(), 1, "{out:?}");
        }
        let out = Flow::default().on(Event::Said(ME, Said::Ask(ask(Kind::Get))), Instant::now());
        assert!(failure(&out).unwrap().contains("systemd-logind"));
    }

    #[test]
    fn an_open_vault_signs_only_after_a_finger_or_the_password() {
        let mut trial = Trial::unlocked();
        let read = trial.waiting();
        assert_eq!(trial.on(Event::Said(ME, Said::Approve)), []);
        for sensor in [Sensor::Ready, Sensor::Missed, Sensor::Unclear, Sensor::Off] {
            let out = trial.on(Event::Finger(read, sensor));
            assert_eq!(finishes(&out), None, "{sensor:?}");
        }
        let out = trial.on(Event::Finger(read, Sensor::Matched));
        assert_eq!(finishes(&out), Some("a"));

        let mut trial = Trial::unlocked();
        trial.waiting();
        assert_eq!(finishes(&trial.password()), None);
        assert_eq!(finishes(&trial.on(Event::Core(Answer::Wrong))), None);
        trial.password();
        let out = trial.on(Event::Core(Answer::Unlocked));
        assert_eq!(finishes(&out), Some("a"));
    }

    #[test]
    fn a_finger_read_for_an_earlier_request_does_not_approve_this_one() {
        let mut trial = Trial::unlocked();
        let earlier = trial.waiting();
        trial.on(Event::Gone(ME));
        trial.waiting();
        let out = trial.on(Event::Finger(earlier, Sensor::Matched));
        assert_eq!(out, []);
    }

    #[test]
    fn a_shut_vault_takes_the_password_and_then_a_yes_and_no_finger() {
        let mut trial = Trial::new();
        assert!(asks_password(&trial.ask(Kind::Get)));
        trial.password();
        let out = trial.on(Event::Core(Answer::Unlocked));
        assert!(out.contains(&Do::Find(ask(Kind::Get))));
        let out = trial.on(found(&["a"]));
        assert!(!out.iter().any(|d| matches!(d, Do::Read(_))));
        assert_eq!(finishes(&out), None);
        let out = trial.on(Event::Said(ME, Said::Approve));
        assert_eq!(finishes(&out), Some("a"));
    }

    #[test]
    fn the_password_is_asked_for_only_when_the_strip_asked_and_until_it_proves_right() {
        let mut trial = Trial::unlocked();
        trial.waiting();
        assert_eq!(trial.flow.question(), None);
        assert_eq!(trial.on(Event::Typed(2, Secret::new("typed"))), []);
        let out = trial.on(Event::Said(ME, Said::UsePassword));
        let asked = trial.flow.question().unwrap();
        assert!(out.contains(&Do::OpenDrawer(asked.id)));
        assert_eq!((asked.site.as_str(), asked.wrong), ("a.test", false));
        assert_eq!(asked.account.as_deref(), Some("user a"));
        trial.typed();
        assert!(trial.flow.question().unwrap().checking);
        trial.on(Event::Core(Answer::Wrong));
        assert!(trial.flow.question().unwrap().wrong);
        trial.typed();
        trial.on(Event::Core(Answer::Unlocked));
        assert_eq!(trial.flow.question(), None);
    }

    #[test]
    fn a_drawer_put_away_goes_back_to_the_finger() {
        let mut trial = Trial::unlocked();
        let read = trial.waiting();
        trial.on(Event::Said(ME, Said::UsePassword));
        let id = trial.flow.question().unwrap().id;
        assert_eq!(trial.on(Event::Dismissed(id + 1)), []);
        trial.on(Event::Dismissed(id));
        assert_eq!(trial.flow.question(), None);
        assert_eq!(trial.on(Event::Typed(id, Secret::new("typed"))), []);
        let out = trial.on(Event::Finger(read, Sensor::Matched));
        assert_eq!(finishes(&out), Some("a"));
    }

    #[test]
    fn a_drawer_put_away_while_the_password_is_checked_signs_nothing() {
        let mut trial = Trial::unlocked();
        trial.waiting();
        trial.password();
        let id = trial.flow.question().unwrap().id;
        assert!(failure(&trial.on(Event::Dismissed(id))).is_some());
        assert_eq!(finishes(&trial.on(Event::Core(Answer::Unlocked))), None);
    }

    #[test]
    fn a_password_typed_for_an_ended_request_does_not_approve_the_next() {
        let mut trial = Trial::unlocked();
        trial.waiting();
        trial.on(Event::Said(ME, Said::UsePassword));
        let id = trial.flow.question().unwrap().id;
        trial.on(Event::Gone(ME));
        assert_eq!(trial.flow.question(), None);
        trial.waiting();
        trial.on(Event::Said(ME, Said::UsePassword));
        assert_eq!(trial.on(Event::Typed(id, Secret::new("typed"))), []);
    }

    #[test]
    fn a_drawer_that_does_not_open_ends_the_request_and_says_so() {
        let mut trial = Trial::new();
        trial.ask(Kind::Get);
        trial.on(Event::Said(ME, Said::UsePassword));
        let id = trial.flow.question().unwrap().id;
        assert_eq!(failure(&trial.on(Event::NoDrawer(id))), Some(NO_DRAWER));
    }

    #[test]
    fn a_screen_that_locks_ends_the_request_and_one_that_opens_needs_no_password() {
        let mut trial = Trial::unlocked();
        let read = trial.waiting();
        let out = trial.on(Event::Screen(Screen::Locked));
        assert!(out.contains(&Do::Drop) && out.contains(&Do::StopReading));
        assert_eq!(failure(&out), Some("The screen is locked."));
        assert_eq!(trial.on(Event::Finger(read, Sensor::Matched)), []);
        trial.on(Event::Screen(Screen::Open));
        assert!(!asks_password(&trial.ask(Kind::Get)));
    }

    #[test]
    fn a_lock_nothing_confirms_forgets_the_key() {
        let mut trial = Trial::unlocked();
        assert!(trial.flow.distrust_screen().contains(&Do::Forget));
        assert!(asks_password(&trial.ask(Kind::Get)));
    }

    #[test]
    fn a_password_that_proves_right_after_the_screen_locked_opens_nothing() {
        let mut trial = Trial::new();
        trial.ask(Kind::Get);
        trial.password();
        trial.on(Event::Screen(Screen::Locked));
        assert_eq!(trial.on(Event::Core(Answer::Unlocked)), [Do::Forget]);
        trial.on(Event::Screen(Screen::Open));
        assert!(asks_password(&trial.ask(Kind::Get)));
    }

    #[test]
    fn what_the_core_says_to_an_ended_request_does_not_reach_the_next() {
        let mut trial = Trial::unlocked();
        let read = trial.waiting();
        trial.on(Event::Finger(read, Sensor::Matched));
        trial.on(Event::Gone(ME));
        trial.ask(Kind::Get);
        assert_eq!(trial.on(Event::Core(Answer::Response(json!("old")))), []);
        assert!(trial
            .on(found(&["b"]))
            .iter()
            .any(|d| matches!(d, Do::Read(_))));
    }

    #[test]
    fn five_wrong_passwords_bar_the_sixth_for_a_minute() {
        let mut trial = Trial::new();
        for _ in 0..WRONGS {
            trial.ask(Kind::Get);
            assert_eq!(trial.password().len(), 3);
            trial.on(Event::Core(Answer::Wrong));
            trial.on(Event::Gone(ME));
        }
        trial.ask(Kind::Get);
        assert_eq!(failure(&trial.password()), Some(BARRED));
        trial.now += PENANCE;
        trial.ask(Kind::Get);
        assert_eq!(failure(&trial.password()), None);
    }

    #[test]
    fn the_password_is_typed_once_however_long_the_agent_runs() {
        let mut trial = Trial::unlocked();
        trial.now += Duration::from_secs(30 * 24 * 60 * 60);
        assert_eq!(trial.on(Event::Tick), []);
        assert!(!asks_password(&trial.ask(Kind::Get)));
    }

    #[test]
    fn with_no_sensor_a_vault_opened_for_one_request_does_not_approve_the_next() {
        let mut trial = Trial::unlocked();
        let read = trial.waiting();
        trial.on(Event::Finger(read, Sensor::Off));
        assert_eq!(trial.on(Event::Said(ME, Said::Approve)), []);
        trial.password();
        let out = trial.on(Event::Core(Answer::Unlocked));
        assert_eq!(finishes(&out), Some("a"));
    }

    #[test]
    fn a_request_nobody_answers_ends() {
        let mut trial = Trial::unlocked();
        trial.waiting();
        trial.now += PATIENCE;
        assert!(failure(&trial.on(Event::Tick)).is_some());
        assert!(failure(&trial.ask(Kind::Get)).is_none());
    }

    #[test]
    fn one_request_waits_at_a_time_and_only_its_own_client_answers_it() {
        let mut trial = Trial::unlocked();
        let read = trial.waiting();
        let other = trial.on(Event::Said(2, Said::Ask(ask(Kind::Get))));
        assert!(failure(&other).is_some());
        assert_eq!(trial.on(Event::Said(2, Said::UsePassword)), []);
        assert_eq!(trial.on(Event::Gone(2)), []);
        let out = trial.on(Event::Finger(read, Sensor::Matched));
        assert_eq!(finishes(&out), Some("a"));
    }

    #[test]
    fn of_several_accounts_one_that_was_found_is_chosen_before_a_finger_is_read() {
        let choose = |credential: &str| {
            let credential = credential.into();
            Event::Said(ME, Said::Choose { credential })
        };
        let mut trial = Trial::unlocked();
        trial.ask(Kind::Get);
        let out = trial.on(found(&["a", "b"]));
        assert!(!out.iter().any(|d| matches!(d, Do::Read(_))));
        assert_eq!(trial.password(), []);
        assert_eq!(trial.on(choose("of another site")), []);
        let out = trial.on(choose("b"));
        let read = out.iter().find_map(|d| match d {
            Do::Read(read) => Some(*read),
            _ => None,
        });
        assert_eq!(trial.on(choose("a")), []);
        let out = trial.on(Event::Finger(read.unwrap(), Sensor::Matched));
        assert_eq!(finishes(&out), Some("b"));

        let mut trial = Trial::new();
        trial.ask(Kind::Get);
        trial.password();
        trial.on(Event::Core(Answer::Unlocked));
        trial.on(found(&["a", "b"]));
        assert_eq!(trial.on(Event::Said(ME, Said::Approve)), []);
        assert_eq!(finishes(&trial.on(choose("b"))), Some("b"));
    }

    #[test]
    fn a_site_without_a_passkey_is_told_no_more_than_a_refusal() {
        let mut trial = Trial::unlocked();
        trial.ask(Kind::Get);
        let out = trial.on(found(&[]));
        let told = out.iter().find_map(|d| match d {
            Do::Tell(_, Told::Failed { name, .. }) => Some(name.as_str()),
            _ => None,
        });
        assert_eq!(told, Some(NOT_ALLOWED));
        trial.ask(Kind::Create);
        assert!(failure(&trial.on(found(&[]))).is_none());
    }
}
