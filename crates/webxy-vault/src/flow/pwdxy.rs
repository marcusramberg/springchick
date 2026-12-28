//! What pwdxy may do. Its window goes free while the vault is open. A terminal
//! asks for each deed, as any program can run a command.

use super::*;
use crate::names::site_host;
use crate::pwdxy::{Deed, Said, CLEARS, TAKEN_BACK};

pub(super) const CANCELLED: &str = "Cancelled in the Vault drawer.";
pub(super) const NO_DRAWER: &str =
    "The Vault drawer did not open, and only it can say yes to a terminal. springchick must be \
     running on this machine, with no window fullscreen.";
pub(super) const LOCKED: &str = "The vault is locked.";
const WINDOW_ONLY: &str = "Only the Passwords window can ask for that.";
const NO_SITE: &str = "That is not the address of a site. Write it like https://example.org.";

pub(super) fn failed(client: Client, said: &str) -> Do {
    Do::Reply(client, Reply::Failed { said: said.into() })
}

/// What a terminal needs no finger for while the vault is open.
fn is_free(wish: &Wish) -> bool {
    match wish {
        Wish::List => true,
        Wish::To { deed, .. } => {
            matches!(deed, Deed::Show(field) | Deed::Copy(field) if !field.is_secret())
        }
        Wish::Open | Wish::Add(_) | Wish::Generate => false,
    }
}

/// Whether the address that a login is to have says to everyone where it leads.
fn says_where(wish: &Wish) -> bool {
    let fields = match wish {
        Wish::Add(fields) => fields,
        Wish::To {
            deed: Deed::Change(fields),
            ..
        } => fields,
        _ => return true,
    };
    let site = fields.site.as_deref().unwrap_or_default();
    site.is_empty() || site_host(site).is_some()
}

impl Request {
    fn face(&self) -> Option<Face> {
        match &self.want {
            Want::Pwdxy(peer, _) => Some(peer.face),
            _ => None,
        }
    }

    pub(super) fn is_window(&self) -> bool {
        self.face() == Some(Face::Window)
    }

    pub(super) fn is_terminal(&self) -> bool {
        self.face() == Some(Face::Terminal)
    }

    pub(super) fn is_terminal_deed(&self) -> bool {
        self.is_terminal() && !matches!(self.want, Want::Pwdxy(_, Wish::List))
    }

    /// The window sits locked, and nobody types: that gives way to whatever is asked for.
    pub(super) fn is_window_waiting(&self) -> bool {
        self.is_window() && !self.typing && matches!(self.stage, Stage::Locked | Stage::Approving)
    }

    pub(super) fn is_in_drawer(&self) -> bool {
        self.typing || (self.is_terminal() && matches!(self.stage, Stage::Approving))
    }

    pub(super) fn show_pwdxy(&self) -> Do {
        let told = match self.face() {
            Some(Face::Window) => Reply::Locked {
                shut: matches!(self.stage, Stage::Locked | Stage::Unlocking),
                finger: self.finger,
                misses: self.misses,
                typing: self.typing,
                pin: self.by_pin,
                why: self.why_password().map(Into::into),
            },
            _ => Reply::Asking {
                password: self.typing,
            },
        };
        Do::Reply(self.client, told)
    }

    pub(super) fn who(&self) -> Who {
        match &self.want {
            Want::Pwdxy(peer, wish) if peer.face == Face::Terminal => Who::Terminal {
                entry: self.name.clone(),
                want: wish.clone(),
                by: peer.by.clone(),
            },
            _ => Who::Window,
        }
    }
}

impl Flow {
    pub(super) fn unlocked(&mut self, now: Now) {
        self.used = now;
        self.shut = false;
    }

    pub(super) fn shut_peers(&mut self, now: Now) -> Vec<Do> {
        let up = self.open && self.screen == Screen::Open && !self.locked(now);
        let was = std::mem::replace(&mut self.up, up);
        let tell = |client: &Client| Do::Reply(*client, Reply::Shut);
        match was && !up {
            true => self.peers.keys().map(tell).collect(),
            false => Vec::new(),
        }
    }

    /// Not while something is asked: the list would be refused.
    pub(super) fn tell_changed(&mut self) -> Vec<Do> {
        if self.request.is_some() || !std::mem::take(&mut self.changed) || !self.up {
            return Vec::new();
        }
        let windows = self.peers.iter().filter(|(_, p)| p.face == Face::Window);
        windows
            .map(|(client, _)| Do::Reply(*client, Reply::Changed))
            .collect()
    }

    pub(super) fn heard(&mut self, client: Client, said: Said, now: Now) -> Vec<Do> {
        let Some(peer) = self.peers.get(&client).cloned() else {
            return Vec::new();
        };
        let mine = self.request.as_ref().is_some_and(|r| r.client == client);
        match said {
            Said::Want(wish) => self.wished(client, peer, wish, now),
            Said::UsePassword if mine && peer.face == Face::Window => self.use_password(),
            Said::Cancel if mine => self.end(Some((NOT_ALLOWED, TAKEN_BACK, false))),
            Said::UsePassword | Said::Cancel => Vec::new(),
            Said::Lock => {
                self.shut = true;
                self.take_back(now)
            }
        }
    }

    fn wished(&mut self, client: Client, peer: Peer, wish: Wish, now: Now) -> Vec<Do> {
        let terminal = peer.face == Face::Terminal;
        if terminal && matches!(wish, Wish::Open | Wish::Generate) {
            return vec![failed(client, WINDOW_ONLY)];
        }
        if !says_where(&wish) {
            return vec![failed(client, NO_SITE)];
        }
        let mut out = match self.admit() {
            Ok(out) => out,
            Err((said, _)) => return vec![failed(client, said)],
        };
        let open = self.open && !self.locked(now);
        if !terminal && !open && wish != Wish::Open {
            out.push(failed(client, LOCKED));
            return out;
        }
        let verified = open && (!terminal || is_free(&wish));
        // The window's own asking goes on while a PIN is chosen in the drawer.
        if terminal && !verified {
            self.offer = None;
        }
        let name = match &wish {
            Wish::To { entry, .. } => entry.clone(),
            Wish::Add(fields) => fields.title.clone().unwrap_or_default(),
            Wish::Open | Wish::List | Wish::Generate => String::new(),
        };
        let mut request = self.request(client, Want::Pwdxy(peer, wish), now);
        request.name = name;
        request.verified = verified;
        if !self.open {
            request.typing = terminal;
            out.push(request.show());
            out.extend(terminal.then_some(Do::OpenDrawer(request.id)));
            self.request = Some(request);
            return out;
        }
        let find = request.want.find();
        self.request = Some(request);
        match find {
            Some(find) => out.push(find),
            None if verified => out.extend(self.finish(now)),
            None => out.extend(self.approve(now)),
        }
        out
    }

    /// Only now can the person see what a finger says yes to.
    pub(super) fn drawer_is_up(&mut self, id: u32, now: Now) -> Vec<Do> {
        let Some(request) = &mut self.request else {
            return Vec::new();
        };
        let waits = matches!(request.stage, Stage::Approving) && !request.verified;
        if request.id != id || !waits || request.typing || request.read != 0 {
            return Vec::new();
        }
        self.reads += 1;
        request.read = self.reads;
        request.reads_since = now;
        vec![Do::Read(request.read)]
    }

    /// The one before this question took it along: it is opened again.
    pub(super) fn drawer_is_gone(&mut self, id: u32) -> Vec<Do> {
        if self.offer.as_ref().is_some_and(|o| o.id == id) {
            return vec![Do::OpenDrawer(id)];
        }
        match &mut self.request {
            Some(request) if request.id == id && !request.waits_for_core() => {
                if !request.is_terminal() {
                    return vec![Do::OpenDrawer(id)];
                }
                request.read = 0;
                vec![Do::StopReading, Do::OpenDrawer(id)]
            }
            _ => Vec::new(),
        }
    }

    pub(super) fn finish_pwdxy(&mut self, now: Now) -> Vec<Do> {
        let Some(request) = &mut self.request else {
            return Vec::new();
        };
        let Want::Pwdxy(peer, wish) = &request.want else {
            return Vec::new();
        };
        if let Some(count) = request.matches {
            let name = &request.name;
            let said = match count {
                0 => format!("There is no login called {name}."),
                _ => {
                    format!("{count} logins are called {name}. Use its id, from pwdxy list --json.")
                }
            };
            request.stage = Stage::Approving;
            return self.end(Some((NOT_ALLOWED, &said, true)));
        }
        let id = request.chosen.clone();
        // The window shows codes by itself: that is nobody using the vault.
        let by_hand = !matches!(
            wish,
            Wish::List
                | Wish::To {
                    deed: Deed::Show(Field::Code),
                    ..
                }
        );
        let opens = match peer.face {
            Face::Window => by_hand,
            Face::Terminal => !is_free(wish) || *wish == Wish::List,
        };
        let deed = request.is_terminal_deed();
        let ask = match wish.clone() {
            Wish::Open => {
                self.unlocked(now);
                let mut out = vec![Do::StopReading];
                out.extend(self.done(now, |client| Do::Reply(client, Reply::Opened)));
                return out;
            }
            Wish::List => Do::List,
            Wish::Add(fields) => Do::Add(fields),
            Wish::Generate => Do::Generate,
            Wish::To { deed, .. } => match deed {
                Deed::Show(field) | Deed::Copy(field) => Do::Give { id, field },
                Deed::Change(fields) => Do::Change { id, fields },
                Deed::Delete => Do::Remove(id),
            },
        };
        request.stage = Stage::Finishing;
        // Listing a vault that is open already is no use of it either.
        let was_locked = self.locked(now);
        if opens && !deed && (by_hand || was_locked) {
            self.unlocked(now);
        }
        vec![Do::StopReading, ask]
    }

    pub(super) fn answered_pwdxy(&mut self, answer: Answer, now: Now) -> Vec<Do> {
        let Some(request) = &mut self.request else {
            return Vec::new();
        };
        let deed = match &request.want {
            Want::Pwdxy(_, Wish::To { deed, .. }) => Some(deed.clone()),
            _ => None,
        };
        match (&request.stage, answer) {
            (Stage::Finding, Answer::Looked(entry)) => {
                (request.chosen, request.name) = (entry.id, entry.title);
                match request.verified {
                    true => self.finish(now),
                    false => self.approve(now),
                }
            }
            (Stage::Finding, Answer::Matches(count)) => {
                request.matches = Some(count);
                // A locked vault does not say what it lacks until it is asked for.
                let tells = request.verified || !self.locked(now);
                match tells {
                    true => self.finish(now),
                    false => self.approve(now),
                }
            }
            (Stage::Finishing, Answer::Given { text, left }) => {
                self.done(now, |client| match deed {
                    Some(Deed::Copy(field)) => Do::Copy(client, text, field),
                    _ => Do::Reply(client, Reply::Given { text, left }),
                })
            }
            (Stage::Finishing, Answer::Entries(entries)) => {
                self.done(now, |client| Do::Reply(client, Reply::Entries(entries)))
            }
            (Stage::Finishing, Answer::Generated(text)) => {
                self.done(now, |client| Do::Reply(client, Reply::Generated(text)))
            }
            (Stage::Finishing, Answer::Done) => {
                self.done(now, |client| Do::Reply(client, Reply::Done))
            }
            _ => {
                request.stage = Stage::Approving;
                let said = "The vault did not answer as asked.";
                self.end(Some((NOT_ALLOWED, said, true)))
            }
        }
    }
}

/// What a client is told once its text is on the clipboard.
pub fn copied(field: Field) -> Reply {
    Reply::Copied {
        clears: field.is_secret().then_some(CLEARS.as_secs()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UNLOCKED: Answer = Answer::Unlocked { pin: false };
    const WINDOW: Client = 7;
    const TERMINAL: Client = 8;
    const WEBXY: Client = 9;
    const DAY: Now = Now::from_secs(24 * 60 * 60);

    struct Trial {
        flow: Flow,
        now: Now,
    }

    impl Trial {
        /// Nothing has been typed since the restart.
        fn new() -> Self {
            let mut flow = Flow::default();
            flow.lock_after(Some(DAY));
            let mut trial = Self {
                flow,
                now: Now::ZERO,
            };
            trial.on(Event::Screen(Screen::Open));
            for (client, face) in [(WINDOW, Face::Window), (TERMINAL, Face::Terminal)] {
                let by = "fish in foot".into();
                trial.on(Event::Came(client, Peer { face, by }));
            }
            trial
        }

        fn unlocked() -> Self {
            let mut trial = Self::new();
            trial.want(WINDOW, Wish::Open);
            trial.on(Event::Asked(WINDOW, Said::UsePassword));
            trial.typed();
            let out = trial.on(Event::Core(UNLOCKED));
            assert!(out.contains(&Do::Reply(WINDOW, Reply::Opened)), "{out:?}");
            trial
        }

        fn on(&mut self, event: Event) -> Vec<Do> {
            if matches!(event, Event::Finger(_, Sensor::Matched)) {
                self.now += DEAF;
            }
            self.flow.on(event, self.now)
        }

        fn want(&mut self, client: Client, wish: Wish) -> Vec<Do> {
            self.on(Event::Asked(client, Said::Want(wish)))
        }

        fn typed(&mut self) -> Vec<Do> {
            let id = self.flow.question().map_or(0, |q| q.id);
            self.on(Event::Typed(id, Secret::new("typed")))
        }

        fn asks_password(&self) -> bool {
            matches!(self.flow.question().unwrap().asks, Asks::Password(_))
        }

        /// The drawer comes up, and a finger that is known touches the sensor.
        fn finger(&mut self) -> Vec<Do> {
            let id = self.flow.question().expect("the drawer has a question").id;
            let read = read(&self.on(Event::Drawer(id))).expect("the sensor is read");
            self.on(Event::Finger(read, Sensor::Matched))
        }

        /// A terminal's deed, approved by a finger, up to what the core is asked.
        fn approved(&mut self, deed: Deed) -> Vec<Do> {
            self.want(TERMINAL, to("forge", deed));
            self.on(looked());
            self.finger()
        }
    }

    fn to(entry: &str, deed: Deed) -> Wish {
        Wish::To {
            entry: entry.into(),
            deed,
        }
    }

    fn looked() -> Event {
        Event::Core(Answer::Looked(Entry {
            id: "1".into(),
            title: "Havn Forge".into(),
            ..Entry::default()
        }))
    }

    fn given() -> Event {
        Event::Core(Answer::Given {
            text: Secret::new("swordfish"),
            left: None,
        })
    }

    fn read(out: &[Do]) -> Option<u32> {
        out.iter().find_map(|d| match d {
            Do::Read(read) => Some(*read),
            _ => None,
        })
    }

    fn failure(out: &[Do]) -> Option<&str> {
        out.iter().find_map(|d| match d {
            Do::Reply(_, Reply::Failed { said }) => Some(said.as_str()),
            _ => None,
        })
    }

    /// Whether the core is asked to do something with the vault.
    fn acts(out: &[Do]) -> bool {
        out.iter().any(|d| {
            matches!(
                d,
                Do::List
                    | Do::Give { .. }
                    | Do::Add(_)
                    | Do::Change { .. }
                    | Do::Remove(_)
                    | Do::Generate
            )
        })
    }

    fn deeds() -> Vec<Deed> {
        vec![
            Deed::Show(Field::Password),
            Deed::Copy(Field::Password),
            Deed::Show(Field::Code),
            Deed::Copy(Field::Code),
            Deed::Change(Fields::default()),
            Deed::Delete,
        ]
    }

    #[test]
    fn a_vault_with_another_password_takes_what_is_shown_of_it() {
        let mut trial = Trial::unlocked();
        trial.want(TERMINAL, to("forge", Deed::Show(Field::Password)));
        let out = trial.on(Event::KeyLost);
        assert_eq!(failure(&out), Some("The vault has another password now."));
        assert!(out.contains(&Do::Reply(WINDOW, Reply::Shut)), "{out:?}");
        trial.want(WINDOW, Wish::Open);
        trial.on(Event::Asked(WINDOW, Said::UsePassword));
        assert!(trial.asks_password());
    }

    #[test]
    fn a_window_hears_that_the_vault_was_saved_once_nothing_is_asked() {
        let heard = |out: &[Do]| out.contains(&Do::Reply(WINDOW, Reply::Changed));
        let mut trial = Trial::unlocked();
        assert_eq!(
            trial.on(Event::Changed),
            [Do::Reply(WINDOW, Reply::Changed)]
        );
        assert!(!heard(&trial.on(Event::Tick)));

        trial.want(TERMINAL, to("forge", Deed::Show(Field::Password)));
        assert!(!heard(&trial.on(Event::Changed)));
        assert!(heard(&trial.on(Event::Asked(TERMINAL, Said::Cancel))));

        // It lists the vault when it opens.
        trial.on(Event::Asked(WINDOW, Said::Lock));
        assert!(!heard(&trial.on(Event::Changed)));
    }

    #[test]
    fn a_terminal_asks_for_a_finger_for_each_deed_though_the_vault_is_open() {
        for deed in deeds() {
            let mut trial = Trial::unlocked();
            for _ in 0..2 {
                trial.want(TERMINAL, to("forge", deed.clone()));
                let out = trial.on(looked());
                assert!(!acts(&out), "{deed:?}");
                assert!(out.contains(&Do::Reply(TERMINAL, Reply::Asking { password: false })));
                assert!(acts(&trial.finger()), "{deed:?}");
                trial.on(match deed {
                    Deed::Show(_) | Deed::Copy(_) => given(),
                    _ => Event::Core(Answer::Done),
                });
                assert_eq!(trial.flow.question(), None);
            }
        }
        let mut trial = Trial::unlocked();
        let out = trial.want(TERMINAL, Wish::Add(Fields::default()));
        assert!(!acts(&out));
        assert!(acts(&trial.finger()));
    }

    #[test]
    fn a_terminal_lists_an_open_vault_freely() {
        let mut trial = Trial::unlocked();
        assert!(trial.want(TERMINAL, Wish::List).contains(&Do::List));
        let out = trial.on(Event::Core(Answer::Entries(Vec::new())));
        assert_eq!(out, [Do::Reply(TERMINAL, Reply::Entries(Vec::new()))]);
    }

    #[test]
    fn the_window_needs_no_finger_while_the_vault_is_open() {
        for deed in deeds() {
            let mut trial = Trial::unlocked();
            assert_eq!(
                trial.want(WINDOW, to("1", deed.clone())),
                [Do::Look("1".into())]
            );
            assert!(acts(&trial.on(looked())), "{deed:?}");
        }
    }

    #[test]
    fn a_terminal_is_refused_what_is_the_windows_alone() {
        for wish in [Wish::Open, Wish::Generate] {
            let out = Trial::unlocked().want(TERMINAL, wish);
            assert_eq!(out, [failed(TERMINAL, WINDOW_ONLY)]);
        }
    }

    #[test]
    fn a_login_gets_no_address_that_two_readers_may_read_differently() {
        let site = |site: &str| Fields {
            site: Some(site.into()),
            ..Fields::default()
        };
        for client in [WINDOW, TERMINAL] {
            let mut trial = Trial::unlocked();
            for wish in [
                Wish::Add(site("https://bank.test@evil.test")),
                to("1", Deed::Change(site("https://bank.test\\@evil.test"))),
            ] {
                assert_eq!(trial.want(client, wish), [failed(client, NO_SITE)]);
            }
            for fine in ["", "https://bank.test/login", "bank.test:8443"] {
                let out = trial.want(client, to("1", Deed::Change(site(fine))));
                assert_eq!(failure(&out), None, "{fine}");
                trial.on(Event::Asked(client, Said::Cancel));
                trial.on(looked());
            }
        }
    }

    #[test]
    fn a_window_s_deed_that_is_under_way_as_the_vault_locks_is_not_done() {
        let mut trial = Trial::unlocked();
        trial.want(WINDOW, to("1", Deed::Copy(Field::Password)));
        let out = trial.on(Event::Asked(WINDOW, Said::Lock));
        assert_eq!(failure(&out), Some(LOCKED));
        assert!(!acts(&trial.on(looked())));
    }

    #[test]
    fn a_password_typed_for_one_deed_does_it_though_it_leaves_the_vault_shut() {
        let mut trial = Trial::new();
        trial.want(TERMINAL, to("forge", Deed::Show(Field::Password)));
        trial.typed();
        trial.on(Event::Core(UNLOCKED));
        assert_eq!(trial.on(Event::Tick), []);
        assert!(acts(&trial.on(looked())));
    }

    #[test]
    fn nobody_is_heard_before_the_agent_has_said_who_it_is() {
        assert_eq!(Trial::unlocked().want(99, Wish::List), []);
    }

    #[test]
    fn an_approval_is_used_up_by_its_deed() {
        let mut trial = Trial::unlocked();
        let out = trial.approved(Deed::Show(Field::Password));
        let give = Do::Give {
            id: "1".into(),
            field: Field::Password,
        };
        assert_eq!(out, [Do::StopReading, give]);
        trial.on(given());
        trial.want(TERMINAL, to("router", Deed::Show(Field::Password)));
        assert!(!acts(&trial.on(looked())));
    }

    #[test]
    fn closing_the_connection_takes_the_request_back() {
        let mut trial = Trial::unlocked();
        trial.want(TERMINAL, to("forge", Deed::Delete));
        trial.on(looked());
        let id = trial.flow.question().unwrap().id;
        let read = read(&trial.on(Event::Drawer(id))).unwrap();
        trial.on(Event::Gone(TERMINAL));
        assert_eq!(trial.flow.question(), None);
        assert_eq!(trial.on(Event::Finger(read, Sensor::Matched)), []);
    }

    #[test]
    fn no_finger_is_read_until_the_drawer_shows_what_for() {
        let mut trial = Trial::unlocked();
        trial.want(TERMINAL, to("forge", Deed::Copy(Field::Password)));
        let out = trial.on(looked());
        let question = trial.flow.question().unwrap();
        assert!(out.contains(&Do::OpenDrawer(question.id)));
        assert_eq!(read(&out), None);
        assert_eq!(
            question.asks,
            Asks::Finger {
                who: Who::Terminal {
                    entry: "Havn Forge".into(),
                    want: to("forge", Deed::Copy(Field::Password)),
                    by: "fish in foot".into(),
                },
                finger: Finger::Off,
                misses: 0,
                pin: false,
            }
        );
        assert_eq!(trial.on(Event::Drawer(question.id + 1)), []);
        assert!(read(&trial.on(Event::Drawer(question.id))).is_some());
        assert_eq!(trial.on(Event::Drawer(question.id)), []);
    }

    #[test]
    fn a_drawer_that_closed_with_the_question_before_reads_no_finger_until_it_is_back() {
        let mut trial = Trial::unlocked();
        trial.want(TERMINAL, to("forge", Deed::Delete));
        trial.on(looked());
        let id = trial.flow.question().unwrap().id;
        let unseen = read(&trial.on(Event::Drawer(id))).unwrap();
        let out = trial.on(Event::DrawerGone(id));
        assert_eq!(out, [Do::StopReading, Do::OpenDrawer(id)]);
        assert_eq!(trial.on(Event::Finger(unseen, Sensor::Matched)), []);
        assert!(acts(&trial.finger()));
    }

    #[test]
    fn without_the_drawer_a_terminal_is_refused_and_told_what_to_do() {
        let mut trial = Trial::unlocked();
        trial.want(TERMINAL, to("forge", Deed::Show(Field::Password)));
        trial.on(looked());
        let id = trial.flow.question().unwrap().id;
        let out = trial.on(Event::NoDrawer(id));
        assert_eq!(failure(&out), Some(NO_DRAWER));
        assert!(NO_DRAWER.contains("springchick must be running on this machine"));
    }

    #[test]
    fn escape_in_the_drawer_cancels_a_terminals_request() {
        for password in [false, true] {
            let mut trial = Trial::unlocked();
            trial.want(TERMINAL, to("forge", Deed::Show(Field::Password)));
            trial.on(looked());
            let id = trial.flow.question().unwrap().id;
            if password {
                trial.on(Event::PickedPassword(id));
            }
            assert_eq!(failure(&trial.on(Event::Dismissed(id))), Some(CANCELLED));
        }
    }

    #[test]
    fn with_no_sensor_or_when_picked_the_drawer_takes_the_password_instead() {
        for picked in [false, true] {
            let mut trial = Trial::unlocked();
            trial.want(TERMINAL, to("forge", Deed::Show(Field::Password)));
            trial.on(looked());
            let id = trial.flow.question().unwrap().id;
            let read = read(&trial.on(Event::Drawer(id))).unwrap();
            assert!(!trial.asks_password());
            trial.on(match picked {
                true => Event::PickedPassword(id),
                false => Event::Finger(read, Sensor::Off),
            });
            assert!(trial.asks_password());
            trial.typed();
            assert!(!acts(&trial.on(Event::Core(Answer::Wrong))));
            assert_eq!(
                trial.flow.question().unwrap().trouble,
                Some(Trouble::Password(1))
            );
            trial.typed();
            assert!(acts(&trial.on(Event::Core(UNLOCKED))));
        }
    }

    #[test]
    fn a_locked_vault_asks_for_a_list_too_and_the_window_gets_none() {
        let mut trial = Trial::unlocked();
        trial.now += DAY;
        assert!(!acts(&trial.want(TERMINAL, Wish::List)));
        assert!(trial.finger().contains(&Do::List));
        trial.on(Event::Core(Answer::Entries(Vec::new())));
        assert!(trial.want(TERMINAL, Wish::List).contains(&Do::List));

        for wish in [Wish::List, Wish::Generate, to("1", Deed::Delete)] {
            let mut trial = Trial::unlocked();
            trial.now += DAY;
            assert_eq!(failure(&trial.want(WINDOW, wish)), Some(LOCKED));
        }
    }

    #[test]
    fn a_vault_locked_by_hand_opens_with_a_finger() {
        let mut trial = Trial::unlocked();
        let out = trial.on(Event::Asked(WINDOW, Said::Lock));
        assert!(out.contains(&Do::Reply(WINDOW, Reply::Shut)));
        assert!(out.contains(&Do::Reply(TERMINAL, Reply::Shut)));
        assert_eq!(failure(&trial.want(WINDOW, Wish::List)), Some(LOCKED));
        let read = read(&trial.want(WINDOW, Wish::Open)).unwrap();
        let out = trial.on(Event::Finger(read, Sensor::Matched));
        assert!(out.contains(&Do::Reply(WINDOW, Reply::Opened)));
        assert!(trial.want(WINDOW, Wish::List).contains(&Do::List));
    }

    #[test]
    fn a_terminals_deed_does_not_open_the_vault_for_the_next() {
        let mut trial = Trial::unlocked();
        trial.on(Event::Asked(WINDOW, Said::Lock));
        trial.approved(Deed::Show(Field::Password));
        trial.on(given());
        assert_eq!(failure(&trial.want(WINDOW, Wish::List)), Some(LOCKED));

        let mut trial = Trial::new();
        trial.want(TERMINAL, to("forge", Deed::Show(Field::Password)));
        trial.typed();
        trial.on(Event::Core(UNLOCKED));
        assert!(acts(&trial.on(looked())));
        trial.on(given());
        assert_eq!(failure(&trial.want(WINDOW, Wish::List)), Some(LOCKED));
    }

    #[test]
    fn a_locked_vault_does_not_tell_a_terminal_what_it_lacks() {
        let mut trial = Trial::unlocked();
        let missing = || Event::Core(Answer::Matches(0));
        trial.want(TERMINAL, to("forge", Deed::Show(Field::Password)));
        let out = trial.on(missing());
        assert_eq!(failure(&out), Some("There is no login called forge."));

        trial.on(Event::Asked(WINDOW, Said::Lock));
        trial.want(TERMINAL, to("forge", Deed::Show(Field::Password)));
        assert_eq!(failure(&trial.on(missing())), None);
        let out = trial.finger();
        assert_eq!(failure(&out), Some("There is no login called forge."));
    }

    #[test]
    fn several_logins_of_one_name_are_told_apart_by_id() {
        let mut trial = Trial::unlocked();
        trial.want(TERMINAL, to("forge", Deed::Delete));
        let out = trial.on(Event::Core(Answer::Matches(2)));
        let said = "2 logins are called forge. Use its id, from pwdxy list --json.";
        assert_eq!(failure(&out), Some(said));
    }

    #[test]
    fn a_locked_screen_refuses_everyone_and_shuts_what_is_shown() {
        let mut trial = Trial::unlocked();
        let out = trial.on(Event::Screen(Screen::Locked));
        assert!(out.contains(&Do::Reply(WINDOW, Reply::Shut)));
        for client in [WINDOW, TERMINAL] {
            for wish in [Wish::Open, Wish::List, to("1", Deed::Show(Field::Username))] {
                if client == TERMINAL && wish == Wish::Open {
                    continue;
                }
                let out = trial.want(client, wish);
                assert_eq!(out, [failed(client, "The screen is locked.")]);
            }
        }
    }

    #[test]
    fn a_screen_nobody_can_vouch_for_shuts_what_is_shown() {
        let out = Trial::unlocked().flow.distrust_screen();
        assert!(out.contains(&Do::Reply(WINDOW, Reply::Shut)));
    }

    #[test]
    fn five_wrong_passwords_bar_a_terminal_as_they_bar_webxy() {
        let mut trial = Trial::unlocked();
        trial.want(TERMINAL, to("forge", Deed::Delete));
        trial.on(looked());
        let id = trial.flow.question().unwrap().id;
        trial.on(Event::PickedPassword(id));
        for _ in 0..4 {
            trial.typed();
            assert_eq!(failure(&trial.on(Event::Core(Answer::Wrong))), None);
        }
        trial.typed();
        assert_eq!(failure(&trial.on(Event::Core(Answer::Wrong))), Some(BARRED));
        trial.want(TERMINAL, to("forge", Deed::Delete));
        trial.on(looked());
        let id = trial.flow.question().unwrap().id;
        trial.on(Event::PickedPassword(id));
        assert_eq!(failure(&trial.typed()), Some(BARRED));
    }

    #[test]
    fn one_request_waits_at_a_time_but_a_window_left_locked_gives_way() {
        let fill = || {
            let origin = "https://a.test".into();
            Event::Said(WEBXY, crate::wire::Said::Fill { origin })
        };
        let mut trial = Trial::unlocked();
        trial.want(TERMINAL, to("forge", Deed::Delete));
        trial.on(looked());
        assert!(matches!(
            trial.on(fill()).as_slice(),
            [Do::Tell(WEBXY, Told::Failed { .. })]
        ));
        assert!(failure(&trial.want(WINDOW, Wish::List)).is_some());
        trial.on(Event::Asked(WINDOW, Said::Cancel));
        assert!(trial.flow.question().is_some(), "only its own to cancel");
        trial.on(Event::Asked(TERMINAL, Said::Cancel));

        trial.on(Event::Asked(WINDOW, Said::Lock));
        trial.want(WINDOW, Wish::Open);
        let out = trial.want(TERMINAL, to("forge", Deed::Delete));
        assert!(out.contains(&Do::Look("forge".into())));
    }

    #[test]
    fn who_asks_while_only_the_core_works_waits_for_it_and_is_not_refused() {
        let listed = || Event::Core(Answer::Entries(Vec::new()));
        let mut trial = Trial::unlocked();
        trial.want(TERMINAL, Wish::List);
        assert_eq!(trial.want(WINDOW, Wish::Open), []);
        assert_eq!(trial.want(9, Wish::List), [], "nobody knows who it is");
        let out = trial.on(listed());
        assert_eq!(
            out,
            [
                Do::Reply(TERMINAL, Reply::Entries(Vec::new())),
                Do::StopReading,
                Do::Reply(WINDOW, Reply::Opened)
            ]
        );

        // What it says next waits with it, and nobody's own cancel does.
        trial.want(WINDOW, Wish::List);
        assert_eq!(trial.want(TERMINAL, Wish::List), []);
        assert_eq!(trial.on(Event::Asked(TERMINAL, Said::Cancel)), []);
        let out = trial.on(Event::Asked(WINDOW, Said::Cancel));
        let back = |client| failed(client, TAKEN_BACK);
        assert!(out.contains(&back(WINDOW)) && out.contains(&back(TERMINAL)));
        trial.on(listed());

        trial.want(WINDOW, Wish::List);
        let origin = "https://a.test".into();
        trial.on(from_webxy(crate::wire::Said::Fill { origin }));
        trial.on(Event::Gone(WEBXY));
        assert_eq!(
            trial.on(listed()),
            [Do::Reply(WINDOW, Reply::Entries(Vec::new()))]
        );
    }

    #[test]
    fn a_lock_waits_for_nobody_and_who_waited_is_refused() {
        let mut trial = Trial::unlocked();
        trial.want(TERMINAL, Wish::List);
        trial.want(WINDOW, to("1", Deed::Copy(Field::Password)));
        let out = trial.on(Event::Asked(WINDOW, Said::Lock));
        assert!(out.contains(&Do::Reply(WINDOW, Reply::Shut)), "{out:?}");
        let out = trial.on(Event::Core(Answer::Entries(Vec::new())));
        assert_eq!(failure(&out), Some(LOCKED));

        let mut trial = Trial::unlocked();
        trial.want(TERMINAL, Wish::List);
        trial.want(WINDOW, Wish::List);
        let out = trial.on(Event::Screen(Screen::Locked));
        for client in [TERMINAL, WINDOW] {
            assert!(out.contains(&failed(client, "The screen is locked.")));
        }
        assert_eq!(trial.on(Event::Core(Answer::Entries(Vec::new()))), []);
    }

    fn typed_login() -> Event {
        from_webxy(crate::wire::Said::Save(crate::wire::Login {
            origin: "https://a.test".into(),
            name: "ada".into(),
            password: Secret::new("typed"),
        }))
    }

    /// webxy offers to save a login, and then the window shows a code.
    fn beside_an_offer() -> Trial {
        let mut trial = Trial::unlocked();
        trial.on(typed_login());
        trial.on(Event::Core(Answer::New { joins: None }));
        assert_eq!(
            trial.want(WINDOW, to("1", Deed::Show(Field::Code))),
            [Do::Look("1".into())]
        );
        trial
    }

    fn from_webxy(said: crate::wire::Said) -> Event {
        Event::Said(WEBXY, said)
    }

    fn saves(out: &[Do]) -> bool {
        out.iter().any(|d| matches!(d, Do::Save(..)))
    }

    fn tells_webxy(out: &[Do]) -> bool {
        out.iter().any(|d| matches!(d, Do::Tell(WEBXY, _)))
    }

    #[test]
    fn an_offer_to_save_stays_while_the_window_is_used() {
        for early in [false, true] {
            let mut trial = beside_an_offer();
            if early {
                assert_eq!(trial.on(from_webxy(crate::wire::Said::Approve)), []);
            }
            assert!(!tells_webxy(&trial.on(looked())));
            let mut out = trial.on(given());
            assert!(out.contains(&Do::Reply(
                WINDOW,
                Reply::Given {
                    text: Secret::new("swordfish"),
                    left: None
                }
            )));
            if !early {
                assert!(!tells_webxy(&out));
                out = trial.on(from_webxy(crate::wire::Said::Approve));
            }
            assert!(saves(&out), "{out:?}");
        }

        let mut trial = Trial::unlocked();
        trial.on(typed_login());
        assert_eq!(trial.want(WINDOW, Wish::List), [], "nor before it is made");
        let out = trial.on(Event::Core(Answer::New { joins: None }));
        assert!(tells_webxy(&out) && out.contains(&Do::List));
        assert!(!tells_webxy(
            &trial.on(Event::Core(Answer::Entries(Vec::new())))
        ));
    }

    #[test]
    fn an_offer_that_a_locked_vault_comes_between_takes_a_finger() {
        let mut trial = beside_an_offer();
        trial.on(looked());
        trial.on(Event::Asked(WINDOW, Said::Lock));
        trial.on(given());
        let out = trial.on(from_webxy(crate::wire::Said::Approve));
        assert!(!saves(&out));
        let read = read(&out).unwrap();
        assert!(saves(&trial.on(Event::Finger(read, Sensor::Matched))));
    }

    #[test]
    fn an_offer_ends_with_its_page_with_the_screen_and_with_what_asks_somebody() {
        let mut trial = beside_an_offer();
        trial.on(Event::Gone(WEBXY));
        trial.on(looked());
        trial.on(given());
        assert!(trial.flow.request.is_none());

        let mut trial = beside_an_offer();
        assert!(tells_webxy(&trial.on(Event::Screen(Screen::Locked))));
        assert!(trial.flow.request.is_none());

        // The vault locks before a terminal has the name it asked for.
        let mut trial = beside_an_offer();
        trial.on(looked());
        trial.on(given());
        trial.want(TERMINAL, to("1", Deed::Show(Field::Username)));
        trial.on(Event::Asked(WINDOW, Said::Lock));
        assert!(tells_webxy(&trial.on(looked())));
        assert!(trial.finger().contains(&Do::Give {
            id: "1".into(),
            field: Field::Username
        }));
        trial.on(given());
        assert!(trial.flow.request.is_none());
    }

    #[test]
    fn the_window_ends_no_notice_that_a_site_has_no_passkey() {
        let mut trial = Trial::unlocked();
        trial.on(from_webxy(crate::wire::Said::Ask(crate::wire::Ask {
            kind: Kind::Get,
            origin: "https://a.test".into(),
            public_key: serde_json::json!({}),
        })));
        trial.on(Event::Core(Answer::Found {
            site: "a.test".into(),
            name: String::new(),
            accounts: Vec::new(),
            joins: None,
        }));
        let out = trial.want(WINDOW, Wish::List);
        assert!(!tells_webxy(&out) && out.contains(&Do::List));
        assert!(!tells_webxy(
            &trial.on(Event::Core(Answer::Entries(Vec::new())))
        ));
        assert!(tells_webxy(
            &trial.on(from_webxy(crate::wire::Said::Approve))
        ));
    }

    #[test]
    fn a_code_the_window_keeps_showing_does_not_keep_the_vault_open() {
        let mut trial = Trial::unlocked();
        trial.now += DAY / 2;
        trial.want(WINDOW, to("1", Deed::Show(Field::Code)));
        trial.on(looked());
        trial.on(given());
        trial.want(TERMINAL, Wish::List);
        trial.on(Event::Core(Answer::Entries(Vec::new())));
        trial.now += DAY / 2;
        assert!(trial
            .on(Event::Tick)
            .contains(&Do::Reply(WINDOW, Reply::Shut)));

        let mut trial = Trial::unlocked();
        trial.now += DAY / 2;
        trial.want(WINDOW, to("1", Deed::Show(Field::Password)));
        trial.on(looked());
        trial.on(given());
        trial.now += DAY / 2;
        assert_eq!(trial.on(Event::Tick), []);
    }

    #[test]
    fn what_is_copied_goes_to_the_clipboard_and_not_to_who_asked() {
        for client in [WINDOW, TERMINAL] {
            let mut trial = Trial::unlocked();
            let deed = Deed::Copy(Field::Password);
            match client {
                TERMINAL => trial.approved(deed),
                _ => {
                    trial.want(client, to("1", deed));
                    trial.on(looked())
                }
            };
            let out = trial.on(given());
            let text = Secret::new("swordfish");
            assert_eq!(out, [Do::Copy(client, text, Field::Password)]);
        }
        assert_eq!(copied(Field::Password), Reply::Copied { clears: Some(30) });
        assert_eq!(copied(Field::Username), Reply::Copied { clears: None });
    }

    #[test]
    fn with_no_sensor_the_vaults_pin_approves_one_deed_at_a_time() {
        let mut trial = Trial::new();
        trial.want(TERMINAL, to("forge", Deed::Delete));
        trial.typed();
        trial.on(Event::Core(Answer::Unlocked { pin: true }));
        trial.on(looked());
        trial.on(Event::Core(Answer::Done));
        for _ in 0..2 {
            trial.want(TERMINAL, to("forge", Deed::Show(Field::Password)));
            trial.on(looked());
            let id = trial.flow.question().unwrap().id;
            let read = read(&trial.on(Event::Drawer(id))).unwrap();
            trial.on(Event::Finger(read, Sensor::Off));
            let asks = trial.flow.question().unwrap().asks;
            assert!(matches!(asks, Asks::Pin(Who::Terminal { .. })), "{asks:?}");
            assert!(!acts(&trial.on(Event::Typed(id, Secret::new("246810")))));
            assert!(acts(&trial.on(Event::Core(Answer::PinRight))));
            trial.on(given());
        }
        assert_eq!(failure(&trial.want(WINDOW, Wish::List)), Some(LOCKED));
    }

    #[test]
    fn it_says_why_it_takes_the_password_when_it_knows() {
        let why = |trial: &Trial| trial.flow.question().unwrap().why;
        let mut trial = Trial::new();
        trial.want(WINDOW, Wish::Open);
        trial.on(Event::Asked(WINDOW, Said::UsePassword));
        assert!(why(&trial).unwrap().starts_with("vault password, once."));
        for (misses, said) in [(0, None), (5, Some("the sensor is off"))] {
            let mut trial = Trial::unlocked();
            trial.on(Event::Asked(WINDOW, Said::Lock));
            let read = read(&trial.want(WINDOW, Wish::Open)).unwrap();
            for _ in 0..misses {
                trial.on(Event::Finger(read, Sensor::Missed));
            }
            trial.on(Event::Finger(read, Sensor::Off));
            trial.on(Event::Asked(WINDOW, Said::UsePassword));
            let why = why(&trial);
            assert_eq!(why.is_some(), said.is_some(), "{why:?}");
            assert!(why.unwrap_or_default().starts_with(said.unwrap_or("")));
        }
    }

    #[test]
    fn the_window_is_told_that_five_wrong_pins_turned_it_off() {
        let mut trial = Trial::unlocked();
        trial.flow.pin = Pin::Set;
        trial.on(Event::Asked(WINDOW, Said::Lock));
        trial.want(WINDOW, Wish::Open);
        trial.on(Event::Asked(WINDOW, Said::UsePassword));
        let mut told = Vec::new();
        for _ in 0..PIN_WRONGS {
            let id = trial.flow.question().unwrap().id;
            trial.on(Event::Typed(id, Secret::new("000000")));
            told = trial.on(Event::Core(Answer::PinWrong));
        }
        let off = |d: &Do| {
            let Do::Reply(WINDOW, Reply::Locked { pin, why, .. }) = d else {
                return false;
            };
            why.as_deref() == Some(PIN_OFF) && !pin
        };
        assert!(told.iter().any(off), "{told:?}");
    }

    #[test]
    fn the_window_lists_on_while_a_pin_is_chosen_in_the_drawer() {
        let mut trial = Trial::new();
        trial.flow.offers_pin(true);
        trial.want(WINDOW, Wish::Open);
        trial.on(Event::Asked(WINDOW, Said::UsePassword));
        trial.typed();
        trial.on(Event::Core(UNLOCKED));
        let chooses = |trial: &Trial| {
            let asks = trial.flow.question().map(|q| q.asks);
            matches!(asks, Some(Asks::NewPin { .. }))
        };
        assert!(chooses(&trial));
        let id = trial.flow.question().unwrap().id;
        assert_eq!(trial.on(Event::DrawerGone(id)), [Do::OpenDrawer(id)]);
        assert!(trial.want(WINDOW, Wish::List).contains(&Do::List));
        assert!(chooses(&trial));
    }
}
