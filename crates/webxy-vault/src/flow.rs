//! Whether a passkey may be used, a login filled in, saved, shown or changed. Pure: [`Flow::on`] takes
//! what happened and answers what to do.

mod pwdxy;
pub use pwdxy::copied;

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use serde_json::Value;

use crate::names::host;
use crate::pwdxy::{Entry, Face, Field, Fields, Told as Reply, Want as Wish};
use crate::refusal::{dom_name, NOT_ALLOWED};
use crate::secret::Secret;
pub use crate::wire::Purpose;
use crate::wire::{Account, Ask, Finger, Kind, Login, Said, Told};

pub const PATIENCE: Duration = Duration::from_secs(2 * 60);
pub const WRONGS: u32 = 5;
pub const PENANCE: Duration = Duration::from_secs(60);
pub const PIN_OFF: &str = "the PIN is off until you type the vault password";
const PIN_WRONGS: u32 = 5;
pub const PIN_DIGITS: usize = 6;

pub type Client = u64;

/// Since the machine started, with the time it slept.
pub type Now = Duration;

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
    /// And whether this device has a PIN in the vault.
    Unlocked {
        pin: bool,
    },
    Wrong,
    PinRight,
    PinWrong,
    NoPin,
    PinSet,
    Found {
        site: String,
        name: String,
        accounts: Vec<Account>,
        /// The login a new passkey goes into.
        joins: Option<String>,
    },
    Response(Value),
    Login {
        name: String,
        password: Secret,
    },
    New {
        /// It goes into the entry of a passkey.
        joins: bool,
    },
    Same,
    Differs(Account),
    Saved,
    Entries(Vec<Entry>),
    /// The one login that was looked for.
    Looked(Entry),
    /// None, or more than one.
    Matches(usize),
    Given {
        text: Secret,
        left: Option<u32>,
    },
    Done,
    Generated(Secret),
    Refused(i64),
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Said(Client, Said),
    /// pwdxy, before anything it says.
    Came(Client, Peer),
    Asked(Client, crate::pwdxy::Said),
    /// In the drawer, for the question with this number.
    Typed(u32, Secret),
    Dismissed(u32),
    /// "use the password" was picked there.
    PickedPassword(u32),
    NoDrawer(u32),
    /// The drawer is on the screen, with this question in it.
    Drawer(u32),
    /// It closed, and nobody dismissed the question.
    DrawerGone(u32),
    Gone(Client),
    Core(Answer),
    Finger(u32, Sensor),
    Screen(Screen),
    Tick,
}

/// A pwdxy, as the agent found it to be.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Peer {
    pub face: Face,
    /// `fish in foot`, to recognise a request by. It proves nothing.
    pub by: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Do {
    Tell(Client, Told),
    Reply(Client, Reply),
    /// Put on the clipboard, and then the client is told so.
    Copy(Client, Secret, Field),
    OpenDrawer(u32),
    Unlock(Secret),
    CheckPin(Secret),
    SetPin(Secret),
    Find(Ask),
    Finish(String),
    Logins(String),
    Login {
        origin: String,
        id: String,
    },
    Compare(Login),
    /// In place of the login with this id, or as a new one.
    Save(Login, Option<String>),
    List,
    Look(String),
    Give {
        id: String,
        field: Field,
    },
    Add(Fields),
    Change {
        id: String,
        fields: Fields,
    },
    Remove(String),
    Generate,
    Drop,
    Forget,
    Read(u32),
    StopReading,
    /// The sensor's count of misses starts again.
    FreshSensor,
}

impl Do {
    fn is_answered(&self) -> bool {
        match self {
            Do::Unlock(_)
            | Do::CheckPin(_)
            | Do::SetPin(_)
            | Do::Find(_)
            | Do::Finish(_)
            | Do::Logins(_)
            | Do::Login { .. }
            | Do::Compare(_)
            | Do::Save(..)
            | Do::List
            | Do::Look(_)
            | Do::Give { .. }
            | Do::Add(_)
            | Do::Change { .. }
            | Do::Remove(_)
            | Do::Generate => true,
            Do::Tell(..)
            | Do::Reply(..)
            | Do::Copy(..)
            | Do::OpenDrawer(_)
            | Do::Drop
            | Do::Forget
            | Do::Read(_)
            | Do::StopReading
            | Do::FreshSensor => false,
        }
    }
}

#[derive(Clone, Debug)]
enum Want {
    Passkey(Ask),
    Fill { origin: String },
    Save(Login),
    Pwdxy(Peer, Wish),
}

impl Want {
    fn origin(&self) -> &str {
        match self {
            Want::Passkey(ask) => &ask.origin,
            Want::Fill { origin } => origin,
            Want::Save(login) => &login.origin,
            Want::Pwdxy(..) => "",
        }
    }

    fn purpose(&self) -> Option<Purpose> {
        match self {
            Want::Passkey(ask) => Some(Purpose::Passkey(ask.kind)),
            Want::Fill { .. } => Some(Purpose::Fill),
            Want::Save(_) => Some(Purpose::Save),
            Want::Pwdxy(..) => None,
        }
    }

    /// Nothing, when there is nothing to look up first.
    fn find(&self) -> Option<Do> {
        match self {
            Want::Passkey(ask) => Some(Do::Find(ask.clone())),
            Want::Fill { origin } => Some(Do::Logins(origin.clone())),
            Want::Save(login) => Some(Do::Compare(login.clone())),
            Want::Pwdxy(_, Wish::To { entry, .. }) => Some(Do::Look(entry.clone())),
            Want::Pwdxy(..) => None,
        }
    }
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
    want: Want,
    since: Now,
    stage: Stage,
    verified: bool,
    site: String,
    name: String,
    accounts: Vec<Account>,
    chosen: String,
    login_to_join: Option<String>,
    joins_passkey: bool,
    read: u32,
    finger: Finger,
    misses: u32,
    typing: bool,
    by_pin: bool,
    pin_off: bool,
    /// After too many strange fingers, and not for want of a sensor.
    sensor_off: bool,
    trouble: Option<Trouble>,
    /// "save" was pressed.
    pressed: bool,
    /// How many logins have the name pwdxy gave, when that is not one.
    matches: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// How many wrong ones there have been.
    Password(u32),
    Pin(u32),
    PinOff,
    NotAPin,
    NotTheSame,
    NotSaved,
}

/// What the password or the PIN is asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct About {
    pub purpose: Purpose,
    /// The site, or where the request came from while the vault is shut.
    pub site: String,
    pub account: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Who {
    Webxy(About),
    Window,
    Terminal {
        /// The login's name in the vault, or what the terminal called it
        /// while nobody can look.
        entry: String,
        want: Wish,
        by: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asks {
    Password(Who),
    Pin(Who),
    NewPin {
        again: bool,
    },
    Finger {
        who: Who,
        finger: Finger,
        /// Strange ones since this was asked.
        misses: u32,
        /// The vault's PIN does in the password's place.
        pin: bool,
    },
}

/// What the drawer asks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub id: u32,
    pub asks: Asks,
    pub trouble: Option<Trouble>,
    /// Why it takes the password, where there is a reason to give.
    pub why: Option<&'static str>,
    pub checking: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pin {
    Unset,
    Set,
    /// Until the vault's password is typed.
    Off,
}

/// To set a PIN, once the password was typed and what it was for is done.
#[derive(Debug)]
struct Offer {
    id: u32,
    since: Now,
    first: Option<Secret>,
    saving: bool,
    trouble: Option<Trouble>,
}

fn is_pin(text: &Secret) -> bool {
    let text = text.expose();
    text.len() >= PIN_DIGITS && text.bytes().all(|b| b.is_ascii_digit())
}

#[derive(Debug)]
pub struct Flow {
    screen: Screen,
    open: bool,
    request: Option<Request>,
    /// Whose answers the core owes, in order.
    owed: VecDeque<u32>,
    wrongs: u32,
    barred_until: Option<Now>,
    /// Without use for this long, a login takes a finger or the password too.
    lock_after: Option<Duration>,
    used: Now,
    /// Locked by hand, or opened with the password for one deed alone.
    shut: bool,
    peers: BTreeMap<Client, Peer>,
    /// What the peers may have on their screens is still theirs to show.
    up: bool,
    pin: Pin,
    pin_wrongs: u32,
    /// This is a device with a touchscreen.
    offers_pin: bool,
    offer_due: bool,
    offer: Option<Offer>,
    /// "not now", until the agent ends.
    declined: bool,
    reads: u32,
    asks: u32,
}

impl Default for Flow {
    fn default() -> Self {
        Self {
            screen: Screen::Unknown,
            open: false,
            request: None,
            owed: VecDeque::new(),
            wrongs: 0,
            barred_until: None,
            lock_after: None,
            used: Now::ZERO,
            shut: false,
            peers: BTreeMap::new(),
            up: false,
            pin: Pin::Unset,
            pin_wrongs: 0,
            offers_pin: false,
            offer_due: false,
            offer: None,
            declined: false,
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

    fn why_password(&self) -> Option<&'static str> {
        if matches!(self.stage, Stage::Locked | Stage::Unlocking) {
            Some("vault password, once. The finger and PIN work after it")
        } else if self.pin_off {
            Some(PIN_OFF)
        } else if self.sensor_off && !self.by_pin {
            Some("the sensor is off until you type the vault password")
        } else {
            None
        }
    }

    fn lacks_account(&self) -> bool {
        let one = matches!(
            self.want.purpose(),
            Some(Purpose::Passkey(Kind::Get) | Purpose::Fill)
        );
        one && self.chosen.is_empty()
    }

    /// Nobody has pressed "save": the offer gives way to whatever is asked for.
    fn is_offer(&self) -> bool {
        matches!(self.want, Want::Save(_))
            && !self.pressed
            && matches!(
                self.stage,
                Stage::Locked | Stage::Finding | Stage::Approving
            )
    }

    /// "save" was pressed, and the vault is locked.
    fn asks_who(&self) -> bool {
        matches!(self.stage, Stage::Approving) && self.pressed && !self.verified
    }

    fn failed(&self, name: &str, said: &str, show: bool) -> Do {
        match &self.want {
            Want::Pwdxy(..) => pwdxy::failed(self.client, said),
            _ => failed(self.client, name, said, show),
        }
    }

    fn show(&self) -> Do {
        let Some(purpose) = self.want.purpose() else {
            return self.show_pwdxy();
        };
        let told = match (&self.stage, &self.want) {
            (Stage::Locked | Stage::Approving, Want::Save(login)) if !self.asks_who() => {
                Told::Offer {
                    site: host(&login.origin).to_owned(),
                    name: self.name.clone(),
                    known: !self.chosen.is_empty(),
                    joins: self.joins_passkey,
                    locked: matches!(self.stage, Stage::Locked),
                    typing: self.typing,
                }
            }
            (Stage::Locked, want) => Told::Unlock {
                origin: want.origin().to_owned(),
                typing: self.typing,
            },
            (Stage::Approving, Want::Fill { .. }) if self.lacks_account() => Told::Accounts {
                site: self.site.clone(),
                accounts: self.accounts.clone(),
            },
            (Stage::Approving, want) => Told::Approve {
                what: purpose,
                site: if self.site.is_empty() {
                    host(want.origin()).to_owned()
                } else {
                    self.site.clone()
                },
                accounts: self.accounts.clone(),
                chosen: self.chosen.clone(),
                name: self.name.clone(),
                joins: self.login_to_join.clone(),
                verified: self.verified,
                finger: self.finger,
                misses: self.misses,
                pin: self.by_pin,
                typing: self.typing,
            },
            _ => Told::Working,
        };
        Do::Tell(self.client, told)
    }
}

impl Flow {
    pub fn lock_after(&mut self, unused: Option<Duration>) {
        self.lock_after = unused;
    }

    pub fn offers_pin(&mut self, yes: bool) {
        self.offers_pin = yes;
    }

    fn locked(&self, now: Now) -> bool {
        let unused = now.saturating_sub(self.used);
        self.shut || self.lock_after.is_some_and(|limit| unused >= limit)
    }

    pub fn on(&mut self, event: Event, now: Now) -> Vec<Do> {
        let mut out = self.react(event, now);
        let used = |one: &Do| matches!(one, Do::Finish(_) | Do::Login { .. } | Do::Save(..));
        if out.iter().any(used) {
            self.unlocked(now);
        }
        for one in out.iter().filter(|one| one.is_answered()) {
            let whose = match one {
                Do::SetPin(_) => self.offer.as_ref().map(|o| o.id),
                _ => self.request.as_ref().map(|r| r.id),
            };
            self.owed.push_back(whose.unwrap_or_default());
        }
        out.extend(self.shut_peers(now));
        out
    }

    fn react(&mut self, event: Event, now: Now) -> Vec<Do> {
        match event {
            Event::Said(client, Said::Ask(ask)) => self.asked(client, Want::Passkey(ask), now),
            Event::Said(client, Said::Fill { origin }) => {
                self.asked(client, Want::Fill { origin }, now)
            }
            Event::Said(client, Said::Save(login)) => self.asked(client, Want::Save(login), now),
            Event::Said(client, said) => {
                if self.request.as_ref().map(|r| r.client) != Some(client) {
                    return Vec::new();
                }
                match said {
                    Said::Choose { credential } => self.chose(credential, now),
                    Said::UsePassword => self.use_password(),
                    Said::Approve => self.approved(now),
                    Said::Ask(_) | Said::Fill { .. } | Said::Save(_) => Vec::new(),
                }
            }
            Event::Came(client, peer) => {
                self.peers.insert(client, peer);
                Vec::new()
            }
            Event::Asked(client, said) => self.heard(client, said, now),
            Event::Drawer(id) => self.drawer_is_up(id),
            Event::DrawerGone(id) => self.drawer_is_gone(id),
            Event::PickedPassword(id) => match &mut self.request {
                Some(request) if request.id == id && request.is_terminal() => {
                    request.typing = true;
                    vec![request.show()]
                }
                _ => Vec::new(),
            },
            Event::Typed(id, text) => self.typed(id, text, now),
            Event::Dismissed(id) if self.offer.as_ref().is_some_and(|o| o.id == id) => {
                self.declined = true;
                self.offer = None;
                Vec::new()
            }
            Event::NoDrawer(id) if self.offer.as_ref().is_some_and(|o| o.id == id) => {
                self.offer = None;
                Vec::new()
            }
            Event::Dismissed(id) => match &mut self.request {
                Some(request) if request.id == id && request.is_terminal() => {
                    self.end(Some((NOT_ALLOWED, pwdxy::CANCELLED, false)))
                }
                Some(request) if request.id == id && request.typing => {
                    let shut = matches!(request.stage, Stage::Locked);
                    // The key button is still there to press.
                    let again = shut && matches!(request.want, Want::Fill { .. });
                    if request.waits_for_core() || again {
                        return self.end(Some((NOT_ALLOWED, "It was cancelled.", false)));
                    }
                    request.typing = false;
                    request.pressed &= !shut;
                    request.trouble = None;
                    vec![request.show()]
                }
                _ => Vec::new(),
            },
            Event::NoDrawer(id) => match &self.request {
                Some(request) if request.id == id => {
                    let said = match request.is_terminal() {
                        true => pwdxy::NO_DRAWER,
                        false => NO_DRAWER,
                    };
                    self.end(Some((NOT_ALLOWED, said, true)))
                }
                _ => Vec::new(),
            },
            Event::Gone(client) => {
                self.peers.remove(&client);
                match &self.request {
                    Some(request) if request.client == client => self.end(None),
                    _ => Vec::new(),
                }
            }
            Event::Core(answer) => self.answered(answer, now),
            Event::Finger(read, sensor) => self.felt(read, sensor, now),
            Event::Screen(screen) => {
                self.screen = screen;
                if screen == Screen::Open {
                    return Vec::new();
                }
                self.offer = None;
                self.end(Some((NOT_ALLOWED, "The screen is locked.", false)))
            }
            Event::Tick => self.tick(now),
        }
    }

    pub fn question(&self) -> Option<Question> {
        if let Some(offer) = &self.offer {
            return Some(Question {
                id: offer.id,
                asks: Asks::NewPin {
                    again: offer.first.is_some(),
                },
                trouble: offer.trouble,
                why: None,
                checking: offer.saving,
            });
        }
        let request = self.request.as_ref().filter(|r| r.is_in_drawer())?;
        let account = request.accounts.iter().find(|a| a.id == request.chosen);
        let who = match request.want.purpose() {
            None => request.who(),
            Some(purpose) => Who::Webxy(About {
                purpose,
                site: if request.site.is_empty() {
                    host(request.want.origin()).to_owned()
                } else {
                    request.site.clone()
                },
                account: match &request.want {
                    Want::Save(_) => Some(request.name.clone()).filter(|name| !name.is_empty()),
                    _ => account.map(|a| a.name.clone()),
                },
            }),
        };
        Some(Question {
            id: request.id,
            asks: match (request.typing, request.by_pin) {
                (false, pin) => Asks::Finger {
                    who,
                    finger: request.finger,
                    misses: request.misses,
                    pin,
                },
                (true, true) => Asks::Pin(who),
                (true, false) => Asks::Password(who),
            },
            trouble: request.trouble,
            why: request.why_password(),
            checking: request.waits_for_core(),
        })
    }

    /// The screen was asked to lock and nothing said that it did, so nothing
    /// will say that it is open again either.
    pub fn distrust_screen(&mut self) -> Vec<Do> {
        self.offer = None;
        let mut out = self.end(Some((NOT_ALLOWED, "The screen is locked.", false)));
        self.open = false;
        out.push(Do::Forget);
        out.extend(self.shut_peers(Now::ZERO));
        out
    }

    /// What was asked for is done.
    fn done(&mut self, now: Now, tell: impl FnOnce(Client) -> Do) -> Vec<Do> {
        let Some(request) = self.request.take() else {
            return Vec::new();
        };
        let mut out = vec![tell(request.client)];
        if std::mem::take(&mut self.offer_due) && self.offers_pin && !self.declined {
            self.asks += 1;
            self.offer = Some(Offer {
                id: self.asks,
                since: now,
                first: None,
                saving: false,
                trouble: None,
            });
            out.push(Do::OpenDrawer(self.asks));
        }
        out
    }

    fn typed_new_pin(&mut self, text: Secret) -> Vec<Do> {
        let Some(offer) = self.offer.as_mut().filter(|o| !o.saving) else {
            return Vec::new();
        };
        offer.trouble = None;
        match offer.first.take() {
            None if is_pin(&text) => offer.first = Some(text),
            None => offer.trouble = Some(Trouble::NotAPin),
            Some(first) if first == text => {
                offer.saving = true;
                return vec![Do::SetPin(text)];
            }
            Some(_) => offer.trouble = Some(Trouble::NotTheSame),
        }
        Vec::new()
    }

    fn end(&mut self, why: Option<(&str, &str, bool)>) -> Vec<Do> {
        let Some(request) = self.request.take() else {
            return Vec::new();
        };
        let mut out = vec![Do::StopReading, Do::Drop];
        if let Some((name, said, show)) = why {
            out.push(request.failed(name, said, show));
        }
        out
    }

    fn asked(&mut self, client: Client, want: Want, now: Now) -> Vec<Do> {
        // Nobody asked for an offer, so nobody is told that there is none.
        let show = !matches!(want, Want::Save(_));
        let mut out = match self.admit() {
            Ok(out) => out,
            Err((said, always)) => {
                return vec![failed(client, NOT_ALLOWED, said, show && always)];
            }
        };
        // A page's own offer comes up while a PIN is typed.
        if show {
            self.offer = None;
        }
        let open = self.open;
        let request = self.request(client, want, now);
        if open {
            out.extend(request.want.find());
        }
        if !open || show {
            out.push(request.show());
        }
        let fill = matches!(request.want, Want::Fill { .. });
        self.request = Some(request);
        if fill && !open {
            return self.use_password();
        }
        out
    }

    /// Whether anything may be asked just now, and what is put aside for it.
    /// A refusal says whether it is news to who asked.
    fn admit(&mut self) -> Result<Vec<Do>, (&'static str, bool)> {
        match self.screen {
            Screen::Open => {}
            Screen::Locked => return Err(("The screen is locked.", false)),
            Screen::Unknown => {
                return Err((
                    "The vault cannot tell whether the screen is locked, so it stays shut. \
                     It needs a systemd-logind session.",
                    true,
                ))
            }
        }
        match &self.request {
            Some(waiting) if waiting.is_offer() || waiting.is_window_waiting() => {
                Ok(self.end(Some((NOT_ALLOWED, "Something else was asked for.", false))))
            }
            Some(_) => Err((
                "The vault is waiting for an answer already. Finish or cancel that first.",
                true,
            )),
            None => Ok(Vec::new()),
        }
    }

    fn request(&mut self, client: Client, want: Want, now: Now) -> Request {
        let open = self.open;
        self.asks += 1;
        Request {
            id: self.asks,
            client,
            since: now,
            stage: if open { Stage::Finding } else { Stage::Locked },
            verified: !matches!(want, Want::Passkey(_)) && !self.locked(now),
            site: String::new(),
            name: match &want {
                Want::Save(login) => login.name.clone(),
                _ => String::new(),
            },
            accounts: Vec::new(),
            chosen: String::new(),
            login_to_join: None,
            joins_passkey: false,
            read: 0,
            finger: Finger::Off,
            misses: 0,
            typing: false,
            by_pin: false,
            pin_off: self.pin == Pin::Off,
            sensor_off: false,
            trouble: None,
            pressed: false,
            matches: None,
            want,
        }
    }

    fn chose(&mut self, credential: String, now: Now) -> Vec<Do> {
        let Some(request) = &mut self.request else {
            return Vec::new();
        };
        let known = request.accounts.iter().any(|a| a.id == credential);
        if !known || !request.lacks_account() || !matches!(request.stage, Stage::Approving) {
            return Vec::new();
        }
        request.chosen = credential;
        if request.verified {
            self.finish(now)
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
        self.offer = None;
        request.typing = true;
        request.pressed = true;
        vec![request.show(), Do::OpenDrawer(request.id)]
    }

    fn typed(&mut self, id: u32, text: Secret, now: Now) -> Vec<Do> {
        if self.offer.as_ref().is_some_and(|o| o.id == id) {
            return self.typed_new_pin(text);
        }
        let Some(request) = &mut self.request else {
            return Vec::new();
        };
        if request.id != id || !request.typing {
            return Vec::new();
        }
        if request.by_pin && !is_pin(&text) {
            request.trouble = Some(Trouble::NotAPin);
            return Vec::new();
        }
        request.stage = match request.stage {
            Stage::Locked => Stage::Unlocking,
            Stage::Approving if !request.verified => Stage::Checking,
            _ => return Vec::new(),
        };
        if request.by_pin {
            return vec![Do::StopReading, request.show(), Do::CheckPin(text)];
        }
        if self.barred_until.is_some_and(|until| now < until) {
            request.stage = Stage::Locked;
            return self.end(Some((NOT_ALLOWED, BARRED, true)));
        }
        vec![Do::StopReading, request.show(), Do::Unlock(text)]
    }

    fn approved(&mut self, now: Now) -> Vec<Do> {
        match &mut self.request {
            Some(request)
                if request.lacks_account() || !matches!(request.stage, Stage::Approving) =>
            {
                Vec::new()
            }
            Some(request) if request.verified => self.finish(now),
            Some(request) if request.is_offer() => {
                request.pressed = true;
                self.approve()
            }
            _ => Vec::new(),
        }
    }

    fn finish(&mut self, now: Now) -> Vec<Do> {
        let Some(request) = &mut self.request else {
            return Vec::new();
        };
        request.stage = Stage::Finishing;
        request.pressed = true;
        let id = request.chosen.clone();
        let finish = match &request.want {
            Want::Passkey(_) => Do::Finish(id),
            Want::Fill { origin } => Do::Login {
                origin: origin.clone(),
                id,
            },
            Want::Save(login) => Do::Save(login.clone(), Some(id).filter(|id| !id.is_empty())),
            Want::Pwdxy(..) => return self.finish_pwdxy(now),
        };
        vec![Do::StopReading, request.show(), finish]
    }

    fn approve(&mut self) -> Vec<Do> {
        let Some(request) = &mut self.request else {
            return Vec::new();
        };
        request.stage = Stage::Approving;
        request.by_pin = self.pin == Pin::Set;
        request.pin_off = self.pin == Pin::Off;
        if request.verified || request.lacks_account() || request.is_offer() {
            return vec![request.show()];
        }
        // The finger is read once the drawer says for what.
        if request.is_terminal() {
            return match request.typing {
                true => vec![request.show()],
                false => vec![request.show(), Do::OpenDrawer(request.id)],
            };
        }
        self.reads += 1;
        request.read = self.reads;
        request.finger = Finger::Off;
        vec![request.show(), Do::Read(request.read)]
    }

    fn answered(&mut self, answer: Answer, now: Now) -> Vec<Do> {
        let whose = self.owed.pop_front();
        let for_offer = whose.is_some() && whose == self.offer.as_ref().map(|o| o.id);
        let for_request = whose.is_some() && whose == self.request.as_ref().map(|r| r.id);
        let after_the_end = !for_offer && !for_request;
        match &answer {
            // The screen may have locked since it was typed.
            Answer::Unlocked { .. } if after_the_end => {
                self.open = false;
                return vec![Do::Forget];
            }
            Answer::Unlocked { pin } => {
                self.wrongs = 0;
                let first = !std::mem::replace(&mut self.open, true);
                // Whoever used up the tries may have forgotten it.
                self.offer_due = !pin || self.pin == Pin::Off;
                self.pin_wrongs = 0;
                self.pin = if *pin { Pin::Set } else { Pin::Unset };
                match &self.request {
                    // One approval, one deed: the vault does not open with it.
                    Some(request) if request.is_terminal_deed() => self.shut |= first,
                    _ => self.unlocked(now),
                }
            }
            Answer::PinRight => self.pin_wrongs = 0,
            Answer::PinWrong => {
                self.pin_wrongs += 1;
                if self.pin_wrongs >= PIN_WRONGS {
                    self.pin = Pin::Off;
                }
            }
            Answer::NoPin => self.pin = Pin::Unset,
            Answer::PinSet => {
                self.pin_wrongs = 0;
                self.pin = Pin::Set;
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
        if let Some(offer) = self.offer.as_mut().filter(|_| for_offer) {
            if answer == Answer::PinSet {
                self.offer = None;
            } else {
                offer.saving = false;
                offer.trouble = Some(Trouble::NotSaved);
            }
            return Vec::new();
        }
        let Some(request) = &mut self.request else {
            return Vec::new();
        };
        match (&request.stage, answer) {
            (Stage::Unlocking, Answer::Unlocked { .. }) => {
                request.verified = true;
                request.typing = false;
                request.stage = Stage::Finding;
                let mut out = vec![Do::FreshSensor];
                match request.want.find() {
                    Some(find) => out.push(find),
                    None => out.extend(self.finish(now)),
                }
                out
            }
            (Stage::Checking, Answer::Unlocked { .. } | Answer::PinRight) => {
                request.verified = true;
                request.typing = false;
                let mut out = vec![Do::FreshSensor];
                out.extend(self.finish(now));
                out
            }
            (Stage::Checking, Answer::PinWrong) => {
                request.trouble = Some(match self.pin {
                    Pin::Off => Trouble::PinOff,
                    _ => Trouble::Pin(self.pin_wrongs),
                });
                self.approve()
            }
            (Stage::Checking, Answer::NoPin) => {
                request.trouble = None;
                self.approve()
            }
            (Stage::Unlocking | Stage::Checking, Answer::Wrong) => {
                if self.barred_until.is_some_and(|until| now < until) {
                    request.stage = Stage::Approving;
                    return self.end(Some((NOT_ALLOWED, BARRED, true)));
                }
                request.trouble = Some(Trouble::Password(self.wrongs));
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
                    joins,
                },
            ) => {
                let purpose = request.want.purpose();
                let what = match purpose {
                    Some(Purpose::Passkey(Kind::Get)) => "passkey",
                    _ => "login",
                };
                let create = purpose == Some(Purpose::Passkey(Kind::Create));
                if accounts.is_empty() && !create {
                    request.stage = Stage::Approving;
                    let said = format!("There is no {what} for {site} in the vault.");
                    return self.end(Some((NOT_ALLOWED, &said, true)));
                }
                request.chosen = match accounts.as_slice() {
                    [only] => only.id.clone(),
                    [first, ..] if create => first.id.clone(),
                    _ => String::new(),
                };
                (request.site, request.name, request.accounts) = (site, name, accounts);
                request.login_to_join = joins;
                if purpose == Some(Purpose::Fill) && request.verified && !request.lacks_account() {
                    return self.finish(now);
                }
                self.approve()
            }
            (Stage::Finding, Answer::New { .. }) if request.pressed => self.finish(now),
            (Stage::Finding, Answer::New { joins }) => {
                request.joins_passkey = joins;
                self.approve()
            }
            (Stage::Finding, Answer::Differs(account)) => {
                (request.chosen, request.name) = (account.id.clone(), account.name.clone());
                request.accounts = vec![account];
                self.approve()
            }
            (Stage::Finding, Answer::Same) | (Stage::Finishing, Answer::Saved) => {
                self.done(now, |client| Do::Tell(client, Told::Saved))
            }
            (Stage::Finishing, Answer::Login { name, password }) => self.done(now, |client| {
                Do::Tell(client, Told::Login { name, password })
            }),
            (Stage::Finishing, Answer::Response(response)) => {
                self.done(now, |client| Do::Tell(client, Told::Done { response }))
            }
            (Stage::Finding | Stage::Finishing, answer)
                if matches!(request.want, Want::Pwdxy(..))
                    && !matches!(answer, Answer::Error(_)) =>
            {
                self.answered_pwdxy(answer, now)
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

    fn felt(&mut self, read: u32, sensor: Sensor, now: Now) -> Vec<Do> {
        let Some(request) = &mut self.request else {
            return Vec::new();
        };
        let reading = matches!(request.stage, Stage::Approving) && !request.verified;
        if !reading || request.read != read {
            return Vec::new();
        }
        request.sensor_off = sensor == Sensor::Off && request.misses > 0;
        request.finger = match sensor {
            Sensor::Matched => {
                request.verified = true;
                request.typing = false;
                return self.finish(now);
            }
            Sensor::Ready => Finger::Reading,
            Sensor::Missed => {
                request.misses += 1;
                Finger::Missed
            }
            Sensor::Unclear => Finger::Unclear,
            Sensor::Off => {
                // Its drawer has the one other way to ask.
                request.typing |= request.is_terminal();
                Finger::Off
            }
        };
        vec![request.show()]
    }

    fn tick(&mut self, now: Now) -> Vec<Do> {
        let old = |o: &Offer| !o.saving && now.saturating_sub(o.since) >= PATIENCE;
        if self.offer.as_ref().is_some_and(old) {
            self.offer = None;
        }
        match &self.request {
            Some(request)
                if matches!(request.stage, Stage::Locked | Stage::Approving)
                    && now - request.since >= PATIENCE =>
            {
                self.end(Some((NOT_ALLOWED, "The request timed out.", false)))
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
    const UNLOCKED: Answer = Answer::Unlocked { pin: false };

    struct Trial {
        flow: Flow,
        now: Now,
    }

    impl Trial {
        fn new() -> Self {
            let mut flow = Flow::default();
            flow.on(Event::Screen(Screen::Open), Now::ZERO);
            Self {
                flow,
                now: Now::ZERO,
            }
        }

        fn unlocked() -> Self {
            let mut trial = Self::new();
            trial.ask(Kind::Get);
            trial.password();
            trial.on(Event::Core(UNLOCKED));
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
            title: String::new(),
        };
        Event::Core(Answer::Found {
            site: "a.test".into(),
            name: "new".into(),
            accounts: ids.iter().map(account).collect(),
            joins: None,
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
        let out = Flow::default().on(Event::Said(ME, Said::Ask(ask(Kind::Get))), Now::ZERO);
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
        let out = trial.on(Event::Core(UNLOCKED));
        assert_eq!(finishes(&out), Some("a"));
    }

    #[test]
    fn strange_fingers_are_counted_anew_for_each_request() {
        let count = |out: &[Do]| match out {
            [Do::Tell(_, Told::Approve { misses, .. })] => *misses,
            _ => panic!("{out:?}"),
        };
        let mut trial = Trial::unlocked();
        for _ in 0..2 {
            let read = trial.waiting();
            assert_eq!(count(&trial.on(Event::Finger(read, Sensor::Missed))), 1);
            assert_eq!(count(&trial.on(Event::Finger(read, Sensor::Missed))), 2);
            trial.on(Event::Gone(ME));
        }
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
        let out = trial.on(Event::Core(UNLOCKED));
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
        assert_eq!(asked.trouble, None);
        let about = About {
            purpose: Purpose::Passkey(Kind::Get),
            site: "a.test".into(),
            account: Some("user a".into()),
        };
        assert_eq!(asked.asks, Asks::Password(Who::Webxy(about)));
        trial.typed();
        assert!(trial.flow.question().unwrap().checking);
        trial.on(Event::Core(Answer::Wrong));
        assert_eq!(
            trial.flow.question().unwrap().trouble,
            Some(Trouble::Password(1))
        );
        trial.typed();
        trial.on(Event::Core(UNLOCKED));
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
        assert_eq!(finishes(&trial.on(Event::Core(UNLOCKED))), None);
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

    fn login() -> Login {
        Login {
            origin: "https://a.test".into(),
            name: "fox".into(),
            password: Secret::new("site-pw"),
        }
    }

    fn offers(out: &[Do]) -> Option<bool> {
        out.iter().find_map(|d| match d {
            Do::Tell(_, Told::Offer { known, .. }) => Some(*known),
            _ => None,
        })
    }

    fn saves(out: &[Do]) -> Option<Option<&str>> {
        out.iter().find_map(|d| match d {
            Do::Save(_, id) => Some(id.as_deref()),
            _ => None,
        })
    }

    const NEW: Answer = Answer::New { joins: false };

    fn differs() -> Event {
        Event::Core(Answer::Differs(Account {
            id: "old".into(),
            name: "fox".into(),
            title: String::new(),
        }))
    }

    #[test]
    fn a_login_is_saved_only_when_save_is_pressed() {
        let mut trial = Trial::unlocked();
        assert_eq!(
            trial.on(Event::Said(ME, Said::Save(login()))),
            [Do::Compare(login())]
        );
        let out = trial.on(Event::Core(NEW));
        assert_eq!((offers(&out), saves(&out)), (Some(false), None));
        assert_eq!(saves(&trial.on(Event::Said(ME, Said::Approve))), Some(None));
        let out = trial.on(Event::Core(Answer::Saved));
        assert_eq!(out, [Do::Tell(ME, Told::Saved)]);

        trial.on(Event::Said(ME, Said::Save(login())));
        let out = trial.on(differs());
        assert_eq!((offers(&out), saves(&out)), (Some(true), None));
        let out = trial.on(Event::Said(ME, Said::Approve));
        assert_eq!(saves(&out), Some(Some("old")));
    }

    #[test]
    fn what_a_new_one_goes_into_is_said_before_it_is_approved() {
        let mut trial = Trial::unlocked();
        trial.ask(Kind::Create);
        let out = trial.on(Event::Core(Answer::Found {
            site: "a.test".into(),
            name: "fox".into(),
            accounts: Vec::new(),
            joins: Some("Fox Forge".into()),
        }));
        let said = out.iter().any(|d| {
            matches!(d, Do::Tell(_, Told::Approve { joins: Some(login), .. }) if login == "Fox Forge")
        });
        assert!(said && finishes(&out).is_none());

        let mut trial = Trial::unlocked();
        trial.on(Event::Said(ME, Said::Save(login())));
        let out = trial.on(Event::Core(Answer::New { joins: true }));
        assert!(matches!(
            out[..],
            [Do::Tell(ME, Told::Offer { joins: true, .. })]
        ));
    }

    #[test]
    fn a_login_the_vault_has_is_not_offered() {
        let mut trial = Trial::unlocked();
        trial.on(Event::Said(ME, Said::Save(login())));
        let out = trial.on(Event::Core(Answer::Same));
        assert_eq!(out, [Do::Tell(ME, Told::Saved)]);
    }

    #[test]
    fn with_the_vault_shut_save_asks_for_its_password_and_an_update_asks_once_more() {
        for answer in [Event::Core(NEW), differs()] {
            let mut trial = Trial::new();
            let new = answer == Event::Core(NEW);
            let out = trial.on(Event::Said(ME, Said::Save(login())));
            assert_eq!(offers(&out), Some(false));
            assert!(!out.iter().any(|d| matches!(d, Do::OpenDrawer(_))));
            let out = trial.on(Event::Said(ME, Said::UsePassword));
            assert!(out.iter().any(|d| matches!(d, Do::OpenDrawer(_))));
            let asks = trial.flow.question().unwrap().asks;
            assert!(matches!(asks, Asks::Password(Who::Webxy(a)) if a.purpose == Purpose::Save));
            trial.typed();
            assert!(trial
                .on(Event::Core(UNLOCKED))
                .contains(&Do::Compare(login())));
            assert_eq!(saves(&trial.on(answer)).is_some(), new);
        }
    }

    #[test]
    fn an_offer_gives_way_and_is_silent_when_it_cannot_be_made() {
        for pressed in [false, true] {
            let mut trial = Trial::unlocked();
            trial.on(Event::Said(2, Said::Save(login())));
            trial.on(Event::Core(NEW));
            if pressed {
                trial.on(Event::Said(2, Said::Approve));
            }
            let asked = trial.ask(Kind::Get);
            let found = asked.iter().any(|d| matches!(d, Do::Find(_)));
            assert_eq!(found, !pressed);
        }
        let mut trial = Trial::unlocked();
        trial.waiting();
        let out = trial.on(Event::Said(2, Said::Save(login())));
        assert!(matches!(
            out.as_slice(),
            [Do::Tell(2, Told::Failed { show: false, .. })]
        ));
    }

    #[test]
    fn the_key_fills_the_only_login_and_asks_which_of_several() {
        let fill = || Said::Fill {
            origin: "https://a.test".into(),
        };
        let gets = |out: &[Do]| {
            out.iter().find_map(|d| match d {
                Do::Login { id, .. } => Some(id.clone()),
                _ => None,
            })
        };
        let mut trial = Trial::unlocked();
        let out = trial.on(Event::Said(ME, fill()));
        assert!(out.contains(&Do::Logins("https://a.test".into())));
        assert_eq!(gets(&trial.on(found(&["a"]))).as_deref(), Some("a"));
        let password = Secret::new("site-pw");
        let given = Answer::Login {
            name: "fox".into(),
            password,
        };
        let out = trial.on(Event::Core(given));
        assert!(matches!(out.as_slice(), [Do::Tell(ME, Told::Login { .. })]));

        trial.on(Event::Said(ME, fill()));
        let out = trial.on(found(&["a", "b"]));
        assert!(gets(&out).is_none() && !out.iter().any(|d| matches!(d, Do::Read(_))));
        let choose = |id: &str| Said::Choose {
            credential: id.into(),
        };
        assert_eq!(trial.on(Event::Said(ME, choose("c"))), []);
        let out = trial.on(Event::Said(ME, choose("b")));
        assert_eq!(gets(&out).as_deref(), Some("b"));

        let mut trial = Trial::unlocked();
        trial.on(Event::Said(ME, fill()));
        let out = trial.on(found(&[]));
        assert_eq!(
            failure(&out),
            Some("There is no login for a.test in the vault.")
        );
    }

    #[test]
    fn the_key_opens_the_drawer_when_the_vault_is_shut_and_escape_there_ends_it() {
        let mut trial = Trial::new();
        let origin = "https://a.test".to_owned();
        let out = trial.on(Event::Said(ME, Said::Fill { origin }));
        assert!(out.iter().any(|d| matches!(d, Do::OpenDrawer(_))));
        let id = trial.flow.question().unwrap().id;
        assert!(failure(&trial.on(Event::Dismissed(id))).is_some());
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
        assert_eq!(trial.on(Event::Core(UNLOCKED)), [Do::Forget]);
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
    fn a_vault_unused_for_its_time_asks_who_fills_and_saves_and_a_used_one_does_not() {
        const LIMIT: Duration = Duration::from_secs(600);
        let fill = || Said::Fill {
            origin: "https://a.test".into(),
        };
        let read = |out: &[Do]| {
            out.iter().find_map(|d| match d {
                Do::Read(read) => Some(*read),
                _ => None,
            })
        };
        let gives = |out: &[Do]| out.iter().any(|d| matches!(d, Do::Login { .. }));
        let given = || {
            Event::Core(Answer::Login {
                name: "fox".into(),
                password: Secret::new("site-pw"),
            })
        };
        let mut trial = Trial::unlocked();
        trial.flow.lock_after(Some(LIMIT));
        for _ in 0..3 {
            trial.now += LIMIT - Duration::from_secs(1);
            trial.on(Event::Said(ME, fill()));
            assert!(gives(&trial.on(found(&["a"]))));
            trial.on(given());
        }

        trial.now += LIMIT;
        trial.on(Event::Said(ME, fill()));
        let out = trial.on(found(&["a"]));
        assert!(!gives(&out));
        assert_eq!(trial.on(Event::Said(ME, Said::Approve)), []);
        let out = trial.on(Event::Finger(read(&out).unwrap(), Sensor::Matched));
        assert!(gives(&out));
        trial.on(given());

        trial.now += LIMIT;
        let out = trial.on(Event::Said(ME, Said::Save(login())));
        assert_eq!(offers(&out), None);
        let out = trial.on(Event::Core(NEW));
        assert_eq!((offers(&out), read(&out)), (Some(false), None));
        let out = trial.on(Event::Said(ME, Said::Approve));
        assert_eq!((saves(&out), offers(&out)), (None, None));
        let out = trial.on(Event::Finger(read(&out).unwrap(), Sensor::Matched));
        assert_eq!(saves(&out), Some(None));
    }

    #[test]
    fn a_locked_vault_takes_the_password_in_the_fingers_place_and_escape_goes_back_to_the_finger() {
        for want in [
            Said::Save(login()),
            Said::Fill {
                origin: "https://a.test".into(),
            },
        ] {
            let mut trial = Trial::unlocked();
            trial.flow.lock_after(Some(Duration::from_secs(600)));
            trial.now += Duration::from_secs(600);
            let saving = matches!(want, Said::Save(_));
            trial.on(Event::Said(ME, want));
            if saving {
                trial.on(Event::Core(NEW));
                trial.on(Event::Said(ME, Said::Approve));
            } else {
                trial.on(found(&["a"]));
            }
            trial.on(Event::Said(ME, Said::UsePassword));
            let id = trial.flow.question().unwrap().id;
            let out = trial.on(Event::Dismissed(id));
            assert!(matches!(
                out.as_slice(),
                [Do::Tell(ME, Told::Approve { typing: false, .. })]
            ));
            trial.password();
            let out = trial.on(Event::Core(UNLOCKED));
            let done = |d: &Do| matches!(d, Do::Login { .. } | Do::Save(..));
            assert!(out.iter().any(done), "{out:?}");
        }
    }

    #[test]
    fn with_no_sensor_a_vault_opened_for_one_request_does_not_approve_the_next() {
        let mut trial = Trial::unlocked();
        let read = trial.waiting();
        trial.on(Event::Finger(read, Sensor::Off));
        assert_eq!(trial.on(Event::Said(ME, Said::Approve)), []);
        trial.password();
        let out = trial.on(Event::Core(UNLOCKED));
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
        trial.on(Event::Core(UNLOCKED));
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

    const PIN: &str = "246810";

    /// Open, on a phone with a PIN, and a passkey waiting to be approved.
    fn with_pin() -> Trial {
        let mut trial = Trial::new();
        trial.flow.offers_pin(true);
        trial.ask(Kind::Get);
        trial.password();
        trial.on(Event::Core(Answer::Unlocked { pin: true }));
        trial.on(Event::Gone(ME));
        trial.on(found(&["a"]));
        trial.waiting();
        trial.on(Event::Said(ME, Said::UsePassword));
        trial
    }

    /// Open, on a phone with no PIN, and its first passkey just used.
    fn without_pin() -> (Trial, Vec<Do>) {
        let mut trial = Trial::new();
        trial.flow.offers_pin(true);
        let out = opened(&mut trial, false);
        (trial, out)
    }

    fn opened(trial: &mut Trial, pin: bool) -> Vec<Do> {
        trial.ask(Kind::Get);
        trial.password();
        trial.on(Event::Core(Answer::Unlocked { pin }));
        trial.on(found(&["a"]));
        trial.on(Event::Said(ME, Said::Approve));
        trial.on(Event::Core(Answer::Response(json!({}))))
    }

    fn enter(trial: &mut Trial, text: &str) -> Vec<Do> {
        let id = trial.flow.question().map_or(0, |q| q.id);
        trial.on(Event::Typed(id, Secret::new(text)))
    }

    fn asks_pin(trial: &Trial) -> bool {
        let asked = trial.flow.question();
        asked.is_some_and(|q| matches!(q.asks, Asks::Pin(_)))
    }

    fn offered(trial: &Trial) -> Option<(bool, Option<Trouble>)> {
        match trial.flow.question()? {
            Question {
                asks: Asks::NewPin { again },
                trouble,
                ..
            } => Some((again, trouble)),
            _ => None,
        }
    }

    #[test]
    fn a_right_pin_approves_what_the_password_would() {
        let mut trial = with_pin();
        assert!(asks_pin(&trial));
        let out = enter(&mut trial, PIN);
        assert!(out.contains(&Do::CheckPin(Secret::new(PIN))));
        assert_eq!(finishes(&out), None);
        let out = trial.on(Event::Core(Answer::PinRight));
        assert_eq!(finishes(&out), Some("a"));
    }

    #[test]
    fn a_shut_vault_never_takes_the_pin() {
        let mut trial = with_pin();
        trial.flow.distrust_screen();
        trial.ask(Kind::Get);
        trial.on(Event::Said(ME, Said::UsePassword));
        let asked = trial.flow.question().unwrap();
        assert!(matches!(asked.asks, Asks::Password(_)));
        let out = enter(&mut trial, PIN);
        assert!(out.contains(&Do::Unlock(Secret::new(PIN))));
    }

    #[test]
    fn five_wrong_pins_over_any_requests_turn_the_pin_off_until_the_password_is_typed() {
        let mut trial = with_pin();
        for wrongs in 1..PIN_WRONGS {
            enter(&mut trial, "000000");
            let out = trial.on(Event::Core(Answer::PinWrong));
            assert_eq!(finishes(&out), None);
            let trouble = trial.flow.question().unwrap().trouble;
            assert_eq!(trouble, Some(Trouble::Pin(wrongs)));
            trial.on(Event::Gone(ME));
            trial.waiting();
            trial.on(Event::Said(ME, Said::UsePassword));
        }
        enter(&mut trial, "000000");
        trial.on(Event::Core(Answer::PinWrong));
        let asked = trial.flow.question().unwrap();
        assert!(matches!(asked.asks, Asks::Password(_)));
        assert_eq!(asked.trouble, Some(Trouble::PinOff));

        trial.on(Event::Gone(ME));
        trial.waiting();
        trial.on(Event::Said(ME, Said::UsePassword));
        assert!(!asks_pin(&trial));
        assert!(enter(&mut trial, PIN).contains(&Do::Unlock(Secret::new(PIN))));
        trial.on(Event::Core(Answer::Wrong));
        assert!(!asks_pin(&trial));
        enter(&mut trial, "typed");
        let out = trial.on(Event::Core(Answer::Unlocked { pin: true }));
        assert_eq!(finishes(&out), Some("a"));
        trial.on(Event::Core(Answer::Response(json!({}))));
        assert_eq!(offered(&trial), Some((false, None)), "it may be forgotten");
        trial.waiting();
        trial.on(Event::Said(ME, Said::UsePassword));
        assert!(asks_pin(&trial));
    }

    #[test]
    fn a_wrong_pin_counts_though_its_request_ended() {
        let mut trial = with_pin();
        for _ in 0..5 {
            enter(&mut trial, "000000");
            trial.on(Event::Gone(ME));
            assert_eq!(trial.on(Event::Core(Answer::PinWrong)), []);
            trial.waiting();
            trial.on(Event::Said(ME, Said::UsePassword));
        }
        assert!(!asks_pin(&trial));
    }

    #[test]
    fn what_cannot_be_a_pin_is_not_a_try() {
        for text in ["", "24681", "24681a", "２４６８１０"] {
            let mut trial = with_pin();
            assert_eq!(enter(&mut trial, text), [], "{text}");
            let asked = trial.flow.question().unwrap();
            assert_eq!(asked.trouble, Some(Trouble::NotAPin));
            assert!(!asked.checking && asks_pin(&trial));
        }
    }

    #[test]
    fn a_pin_that_is_gone_from_the_vault_gives_way_to_the_password() {
        let mut trial = with_pin();
        enter(&mut trial, PIN);
        assert_eq!(finishes(&trial.on(Event::Core(Answer::NoPin))), None);
        let asked = trial.flow.question().unwrap();
        assert!(matches!(asked.asks, Asks::Password(_)));
    }

    #[test]
    fn a_pin_is_offered_once_the_password_has_done_what_it_was_typed_for() {
        let (mut trial, out) = without_pin();
        assert!(matches!(
            out.as_slice(),
            [Do::Tell(ME, Told::Done { .. }), Do::OpenDrawer(_)]
        ));
        assert_eq!(offered(&trial), Some((false, None)));
        assert_eq!(enter(&mut trial, PIN), []);
        assert_eq!(offered(&trial), Some((true, None)));
        assert_eq!(enter(&mut trial, PIN), [Do::SetPin(Secret::new(PIN))]);
        trial.on(Event::Core(Answer::PinSet));
        assert_eq!(trial.flow.question(), None);
        trial.waiting();
        trial.on(Event::Said(ME, Said::UsePassword));
        assert!(asks_pin(&trial));
    }

    #[test]
    fn a_new_pin_is_typed_twice_the_same_and_has_six_digits() {
        let (mut trial, _) = without_pin();
        enter(&mut trial, "24681");
        assert_eq!(offered(&trial), Some((false, Some(Trouble::NotAPin))));
        enter(&mut trial, PIN);
        assert_eq!(enter(&mut trial, "246811"), []);
        assert_eq!(offered(&trial), Some((false, Some(Trouble::NotTheSame))));
        enter(&mut trial, PIN);
        enter(&mut trial, PIN);
        trial.on(Event::Core(Answer::Error("full".into())));
        assert_eq!(offered(&trial), Some((false, Some(Trouble::NotSaved))));
    }

    #[test]
    fn no_pin_is_offered_without_a_touchscreen_or_with_a_pin_or_after_not_now() {
        let mut trial = Trial::new();
        opened(&mut trial, false);
        assert_eq!(offered(&trial), None);

        let mut trial = Trial::new();
        trial.flow.offers_pin(true);
        opened(&mut trial, true);
        assert_eq!(offered(&trial), None);

        let (mut trial, _) = without_pin();
        let id = trial.flow.question().unwrap().id;
        trial.on(Event::Dismissed(id));
        assert_eq!(offered(&trial), None);
        trial.flow.distrust_screen();
        opened(&mut trial, false);
        assert_eq!(offered(&trial), None);
    }

    #[test]
    fn a_pin_on_offer_gives_way_to_a_request_and_to_the_lock_and_to_time() {
        let (mut trial, _) = without_pin();
        trial.ask(Kind::Get);
        assert_eq!(offered(&trial), None);

        let (mut trial, _) = without_pin();
        trial.on(Event::Screen(Screen::Locked));
        assert_eq!(offered(&trial), None);

        let (mut trial, _) = without_pin();
        trial.now += PATIENCE;
        trial.on(Event::Tick);
        assert_eq!(offered(&trial), None);
    }

    #[test]
    fn a_page_s_own_offer_leaves_the_pin_being_set() {
        let (mut trial, _) = without_pin();
        enter(&mut trial, PIN);
        trial.on(Event::Said(ME, Said::Save(login())));
        assert_eq!(enter(&mut trial, PIN), [Do::SetPin(Secret::new(PIN))]);
        assert_eq!(offers(&trial.on(differs())), Some(true));
        assert!(trial.flow.question().unwrap().checking);
        trial.on(Event::Core(Answer::PinSet));
        assert_eq!(trial.flow.question(), None);
    }

    #[test]
    fn a_locked_vault_opens_with_the_pin_for_a_login() {
        const LIMIT: Duration = Duration::from_secs(600);
        let mut trial = with_pin();
        trial.on(Event::Gone(ME));
        trial.flow.lock_after(Some(LIMIT));
        trial.now += LIMIT;
        let origin = "https://a.test".to_owned();
        trial.on(Event::Said(ME, Said::Fill { origin }));
        trial.on(found(&["a"]));
        trial.on(Event::Said(ME, Said::UsePassword));
        assert!(asks_pin(&trial));
        enter(&mut trial, PIN);
        let out = trial.on(Event::Core(Answer::PinRight));
        assert!(out.iter().any(|d| matches!(d, Do::Login { .. })));
    }
}
