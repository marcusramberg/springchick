//! What the lock screen knows and shows: the password so far, the check in
//! flight, the misses, the sensor, the pad. [`Screen::apply`] takes what
//! happened and says what `main` is to do about it; [`Screen::view`] is what
//! to draw. The rules and the words are fjord's lock's, with a PIN pad for
//! fingers and a cover for phones.

/// Characters a password may have: a cat on the keyboard must not fill memory.
const MAX_PASSWORD: usize = 256;

/// A key of the PIN pad.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Digit(u8),
    /// Deletes the last digit, or puts the pad away when there is none.
    Back,
    Submit,
}

/// What the fingerprint sensor says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Finger {
    Reading,
    /// A finger it does not know.
    Missed,
    /// A finger it could not read: too short, off centre.
    Unclear,
    Matched,
    /// It reads no more: none there, paused, or too many misses.
    Off,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Char(char),
    Backspace,
    /// Escape: the password goes, and the pad with it.
    Clear,
    Submit,
    /// A finger on the pad, on this key if any.
    Down(Option<Key>),
    Move(Option<Key>),
    Up,
    /// The compositor took the finger away.
    Cancel,
    /// A touch where there is no pad: it comes up.
    Reveal,
    /// What PAM made of the password.
    Auth(bool),
    Finger(Finger),
    /// Asked to lock while locked: back to the first screen. The misses stay.
    Reset,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    None,
    Redraw,
    /// Ask PAM, and answer with [`Event::Auth`].
    Check(String),
    Unlock,
    /// Redraw, and buzz: a wrong password or finger.
    Refused,
}

#[derive(Default)]
pub struct Screen {
    password: String,
    /// PAM has the password; the dots it had.
    checking: Option<usize>,
    fails: u32,
    /// The last miss was a finger's, not a password's.
    missed: bool,
    finger: bool,
    pad: bool,
    pressed: Option<Key>,
}

/// The colours a part can take, by what they say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Dim,
    Plain,
    Accent,
    /// In progress.
    Info,
    Negative,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Face {
    /// A phone at rest: the clock over the notifications.
    Cover,
    /// The fingerprint where the field would be.
    Glyph,
    Field,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    pub edge: Tone,
    pub dots: usize,
    pub ink: Tone,
    pub placeholder: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    pub face: Face,
    /// With [`Face::Field`].
    pub field: Option<Field>,
    /// The fingerprint, while the sensor reads and there is a place for it.
    pub glyph: Option<Tone>,
    pub pad: bool,
    pub pressed: Option<Key>,
    /// One line, or two.
    pub hints: Vec<(String, Tone)>,
}

impl Screen {
    pub fn pad(&self) -> bool {
        self.pad
    }

    /// Nothing typed and nothing asked: a phone shows its cover.
    fn at_rest(&self) -> bool {
        !self.pad && self.password.is_empty() && self.checking.is_none()
    }

    pub fn apply(&mut self, event: Event) -> Effect {
        match event {
            Event::Reset => {
                *self = Screen {
                    fails: self.fails,
                    missed: self.missed,
                    ..Screen::default()
                };
                Effect::Redraw
            }
            Event::Auth(ok) => {
                if self.checking.take().is_none() {
                    return Effect::None;
                }
                if ok {
                    return Effect::Unlock;
                }
                self.fails += 1;
                self.missed = false;
                Effect::Refused
            }
            Event::Finger(Finger::Reading) => {
                self.finger = true;
                Effect::Redraw
            }
            Event::Finger(Finger::Off) => {
                self.finger = false;
                Effect::Redraw
            }
            Event::Finger(Finger::Matched) => Effect::Unlock,
            Event::Finger(Finger::Missed) => {
                self.fails += 1;
                self.missed = true;
                Effect::Refused
            }
            Event::Finger(Finger::Unclear) => Effect::Refused,
            Event::Reveal => {
                self.pad = true;
                Effect::Redraw
            }
            Event::Cancel => {
                self.pressed = None;
                Effect::Redraw
            }
            // PAM has the last password: the next one waits for its answer.
            _ if self.checking.is_some() => Effect::None,
            Event::Char(c) => {
                if self.password.chars().count() < MAX_PASSWORD {
                    self.password.push(c);
                }
                Effect::Redraw
            }
            Event::Backspace => {
                self.password.pop();
                Effect::Redraw
            }
            Event::Clear => {
                self.password.clear();
                self.pad = false;
                self.pressed = None;
                Effect::Redraw
            }
            Event::Submit => self.submit(),
            Event::Down(key) => {
                self.pressed = key;
                Effect::Redraw
            }
            Event::Move(key) => {
                if self.pressed.is_none() || key == self.pressed {
                    return Effect::None;
                }
                // Slid off: lifting there presses nothing.
                self.pressed = None;
                Effect::Redraw
            }
            Event::Up => match self.pressed.take() {
                None => Effect::None,
                Some(Key::Digit(d)) => self.apply(Event::Char(char::from(b'0' + d.min(9)))),
                Some(Key::Back) if self.password.is_empty() => {
                    self.pad = false;
                    Effect::Redraw
                }
                Some(Key::Back) => self.apply(Event::Backspace),
                Some(Key::Submit) => match self.submit() {
                    Effect::None => Effect::Redraw,
                    check => check,
                },
            },
        }
    }

    fn submit(&mut self) -> Effect {
        if self.password.is_empty() {
            return Effect::None;
        }
        self.checking = Some(self.password.chars().count());
        Effect::Check(std::mem::take(&mut self.password))
    }

    /// What to draw. `phone`: it has a cover. `under_glass`: the sensor has a
    /// place on the screen, which the fingerprint marks whatever else shows.
    /// `layout`: the keyboard layout's name, for whoever types a password
    /// wrong in the wrong one.
    pub fn view(&self, phone: bool, under_glass: bool, layout: &str) -> View {
        let checking = self.checking.is_some();
        let wrong = self.fails > 0 && self.password.is_empty() && !checking;
        let tries = format!(
            "{} {}",
            self.fails,
            if self.fails == 1 { "try" } else { "tries" }
        );
        let not_this = || (format!("Not this finger · {tries}"), Tone::Negative);
        let face = if phone && self.at_rest() {
            Face::Cover
        } else if self.finger && self.at_rest() && (self.missed || !wrong) {
            Face::Glyph
        } else {
            Face::Field
        };
        let finger_tone = if wrong && self.missed {
            Tone::Negative
        } else {
            Tone::Accent
        };
        let mut hints = Vec::new();
        let field = match face {
            Face::Cover | Face::Glyph => {
                // Said even once the sensor has had enough of wrong fingers.
                if wrong && self.missed {
                    hints.push(not_this());
                } else if self.finger {
                    hints.push(("Touch the sensor".into(), Tone::Plain));
                }
                let other = match (face, self.finger) {
                    (Face::Cover, true) => "or tap for the PIN",
                    (Face::Cover, false) => "Tap to unlock",
                    _ => "or type the password",
                };
                hints.push((other.into(), Tone::Dim));
                None
            }
            Face::Field => {
                let pad = self.pad;
                hints.push(if checking {
                    ("Checking".into(), Tone::Info)
                } else if wrong && self.missed {
                    not_this()
                } else if wrong && pad {
                    (format!("Wrong PIN · {tries}"), Tone::Negative)
                } else if wrong {
                    (
                        format!("Wrong password · {tries} · layout {layout}"),
                        Tone::Negative,
                    )
                } else if !self.password.is_empty() {
                    let how = if pad { "OK unlock" } else { "Enter unlock" };
                    (how.into(), Tone::Dim)
                } else {
                    let how = match (self.finger, pad) {
                        (true, true) => "Touch the sensor, or enter the PIN",
                        (true, false) => "Touch the sensor, or type the password",
                        (false, true) => "Enter the PIN",
                        (false, false) => "Type the password",
                    };
                    (how.into(), Tone::Dim)
                });
                Some(Field {
                    edge: if checking {
                        Tone::Info
                    } else if wrong {
                        Tone::Negative
                    } else {
                        Tone::Accent
                    },
                    dots: self.checking.unwrap_or(self.password.chars().count()),
                    ink: if checking { Tone::Info } else { Tone::Plain },
                    placeholder: if pad { "PIN" } else { "password" },
                })
            }
        };
        View {
            face,
            field,
            glyph: (self.finger && (face != Face::Field || under_glass)).then_some(finger_tone),
            pad: self.pad,
            pressed: self.pressed,
            hints,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(s: &str) -> Screen {
        let mut screen = Screen::default();
        for c in s.chars() {
            assert_eq!(screen.apply(Event::Char(c)), Effect::Redraw);
        }
        screen
    }

    fn tap(screen: &mut Screen, key: Key) -> Effect {
        screen.apply(Event::Down(Some(key)));
        screen.apply(Event::Up)
    }

    fn hint(screen: &Screen, phone: bool) -> String {
        let hints = screen.view(phone, false, "us").hints;
        hints.into_iter().map(|h| h.0).collect::<Vec<_>>().join("|")
    }

    #[test]
    fn enter_hands_the_password_to_pam_and_a_right_one_unlocks() {
        let mut screen = typed("hunter2");
        assert_eq!(screen.view(false, false, "us").field.unwrap().dots, 7);
        assert_eq!(hint(&screen, false), "Enter unlock");
        assert_eq!(screen.apply(Event::Submit), Effect::Check("hunter2".into()));
        let field = screen.view(false, false, "us").field.unwrap();
        assert_eq!(
            (field.edge, field.ink, field.dots),
            (Tone::Info, Tone::Info, 7)
        );
        assert_eq!(hint(&screen, false), "Checking");
        assert_eq!(screen.apply(Event::Auth(true)), Effect::Unlock);
    }

    #[test]
    fn nothing_goes_in_while_pam_has_the_password() {
        let mut screen = typed("1");
        screen.apply(Event::Submit);
        assert_eq!(screen.apply(Event::Char('2')), Effect::None);
        assert_eq!(screen.apply(Event::Submit), Effect::None);
        assert_eq!(screen.apply(Event::Clear), Effect::None);
        screen.apply(Event::Down(Some(Key::Digit(3))));
        assert_eq!(screen.apply(Event::Up), Effect::None);
        assert_eq!(screen.apply(Event::Auth(false)), Effect::Refused);
        assert_eq!(screen.view(false, false, "us").field.unwrap().dots, 0);
    }

    #[test]
    fn a_wrong_password_is_counted_and_named_with_the_layout() {
        let mut screen = typed("x");
        screen.apply(Event::Submit);
        assert_eq!(screen.apply(Event::Auth(false)), Effect::Refused);
        assert_eq!(hint(&screen, false), "Wrong password · 1 try · layout us");
        assert_eq!(
            screen.view(false, false, "us").field.unwrap().edge,
            Tone::Negative
        );
        screen.apply(Event::Char('y'));
        assert_eq!(hint(&screen, false), "Enter unlock");
        screen.apply(Event::Submit);
        screen.apply(Event::Auth(false));
        assert_eq!(hint(&screen, false), "Wrong password · 2 tries · layout us");
    }

    #[test]
    fn an_answer_nobody_asked_for_does_nothing() {
        let mut screen = Screen::default();
        assert_eq!(screen.apply(Event::Auth(true)), Effect::None);
        assert_eq!(screen.apply(Event::Auth(false)), Effect::None);
    }

    #[test]
    fn enter_on_an_empty_field_asks_nothing() {
        let mut screen = Screen::default();
        assert_eq!(screen.apply(Event::Submit), Effect::None);
        screen.apply(Event::Reveal);
        assert_eq!(tap(&mut screen, Key::Submit), Effect::Redraw);
        assert_eq!(hint(&screen, true), "Enter the PIN");
    }

    #[test]
    fn backspace_takes_one_and_escape_takes_all() {
        let mut screen = typed("abc");
        screen.apply(Event::Backspace);
        assert_eq!(screen.view(false, false, "us").field.unwrap().dots, 2);
        screen.apply(Event::Clear);
        assert_eq!(screen.view(false, false, "us").field.unwrap().dots, 0);
        assert_eq!(hint(&screen, false), "Type the password");
    }

    #[test]
    fn a_password_stops_growing() {
        let mut screen = typed(&"é".repeat(MAX_PASSWORD + 10));
        let Effect::Check(password) = screen.apply(Event::Submit) else {
            panic!("not checked");
        };
        assert_eq!(password.chars().count(), MAX_PASSWORD);
    }

    #[test]
    fn the_pad_types_digits_and_ok_submits_them() {
        let mut screen = Screen::default();
        assert_eq!(screen.view(true, false, "us").face, Face::Cover);
        assert_eq!(hint(&screen, true), "Tap to unlock");
        screen.apply(Event::Reveal);
        let view = screen.view(true, false, "us");
        assert_eq!((view.face, view.pad), (Face::Field, true));
        assert_eq!(view.field.unwrap().placeholder, "PIN");
        tap(&mut screen, Key::Digit(1));
        tap(&mut screen, Key::Digit(5));
        tap(&mut screen, Key::Digit(0));
        tap(&mut screen, Key::Back);
        tap(&mut screen, Key::Digit(9));
        assert_eq!(hint(&screen, true), "OK unlock");
        assert_eq!(tap(&mut screen, Key::Submit), Effect::Check("159".into()));
        screen.apply(Event::Auth(false));
        assert_eq!(hint(&screen, true), "Wrong PIN · 1 try");
        // The pad stays for the next try.
        assert!(screen.view(true, false, "us").pad);
    }

    #[test]
    fn a_key_shows_pressed_and_sliding_off_it_presses_nothing() {
        let mut screen = Screen::default();
        screen.apply(Event::Reveal);
        screen.apply(Event::Down(Some(Key::Digit(4))));
        assert_eq!(screen.view(true, false, "us").pressed, Some(Key::Digit(4)));
        assert_eq!(screen.apply(Event::Move(Some(Key::Digit(4)))), Effect::None);
        assert_eq!(
            screen.apply(Event::Move(Some(Key::Digit(5)))),
            Effect::Redraw
        );
        assert_eq!(screen.apply(Event::Up), Effect::None);
        assert_eq!(screen.view(true, false, "us").field.unwrap().dots, 0);

        screen.apply(Event::Down(Some(Key::Digit(4))));
        assert_eq!(screen.apply(Event::Cancel), Effect::Redraw);
        assert_eq!(screen.apply(Event::Up), Effect::None);
    }

    #[test]
    fn cancel_on_an_empty_pad_and_escape_go_back_to_the_cover() {
        let mut screen = Screen::default();
        screen.apply(Event::Reveal);
        tap(&mut screen, Key::Back);
        assert_eq!(screen.view(true, false, "us").face, Face::Cover);
        screen.apply(Event::Reveal);
        tap(&mut screen, Key::Digit(1));
        screen.apply(Event::Clear);
        assert_eq!(screen.view(true, false, "us").face, Face::Cover);
    }

    #[test]
    fn a_keyboard_on_a_phone_types_into_the_field_without_the_pad() {
        let screen = typed("a");
        let view = screen.view(true, false, "us");
        assert_eq!((view.face, view.pad), (Face::Field, false));
        assert_eq!(view.field.unwrap().placeholder, "password");
    }

    #[test]
    fn a_reading_sensor_shows_the_fingerprint_until_something_is_typed() {
        let mut screen = Screen::default();
        assert_eq!(screen.view(false, false, "us").face, Face::Field);
        screen.apply(Event::Finger(Finger::Reading));
        let view = screen.view(false, false, "us");
        assert_eq!((view.face, view.glyph), (Face::Glyph, Some(Tone::Accent)));
        assert_eq!(
            hint(&screen, false),
            "Touch the sensor|or type the password"
        );
        assert_eq!(hint(&screen, true), "Touch the sensor|or tap for the PIN");

        screen.apply(Event::Char('a'));
        let view = screen.view(false, false, "us");
        assert_eq!((view.face, view.glyph), (Face::Field, None));
        // Under the glass the sensor's place is still marked.
        assert_eq!(screen.view(false, true, "us").glyph, Some(Tone::Accent));
        screen.apply(Event::Backspace);
        assert_eq!(
            hint(&screen, false),
            "Touch the sensor|or type the password"
        );
        screen.apply(Event::Reveal);
        assert_eq!(hint(&screen, true), "Touch the sensor, or enter the PIN");
    }

    #[test]
    fn a_finger_it_does_not_know_is_counted_and_a_poor_read_is_not() {
        let mut screen = Screen::default();
        screen.apply(Event::Finger(Finger::Reading));
        assert_eq!(
            screen.apply(Event::Finger(Finger::Unclear)),
            Effect::Refused
        );
        assert_eq!(hint(&screen, true), "Touch the sensor|or tap for the PIN");
        assert_eq!(screen.apply(Event::Finger(Finger::Missed)), Effect::Refused);
        let view = screen.view(false, false, "us");
        assert_eq!((view.face, view.glyph), (Face::Glyph, Some(Tone::Negative)));
        assert_eq!(
            hint(&screen, false),
            "Not this finger · 1 try|or type the password"
        );
        // The sensor gave up: the field says why it is back.
        screen.apply(Event::Finger(Finger::Off));
        assert_eq!(screen.view(false, false, "us").face, Face::Field);
        assert_eq!(hint(&screen, false), "Not this finger · 1 try");
        assert_eq!(screen.apply(Event::Finger(Finger::Matched)), Effect::Unlock);
    }

    #[test]
    fn a_wrong_password_takes_the_fingerprint_off_the_field() {
        let mut screen = typed("x");
        screen.apply(Event::Finger(Finger::Reading));
        screen.apply(Event::Submit);
        screen.apply(Event::Auth(false));
        assert_eq!(screen.view(false, false, "us").face, Face::Field);
        assert_eq!(hint(&screen, false), "Wrong password · 1 try · layout us");
    }

    #[test]
    fn locking_again_goes_back_to_the_first_screen_and_keeps_the_count() {
        let mut screen = Screen::default();
        screen.apply(Event::Reveal);
        tap(&mut screen, Key::Digit(1));
        tap(&mut screen, Key::Submit);
        screen.apply(Event::Auth(false));
        tap(&mut screen, Key::Digit(2));
        screen.apply(Event::Finger(Finger::Reading));
        assert_eq!(screen.apply(Event::Reset), Effect::Redraw);
        let view = screen.view(true, false, "us");
        assert_eq!(
            (view.face, view.pad, view.glyph),
            (Face::Cover, false, None)
        );
        screen.apply(Event::Reveal);
        assert_eq!(hint(&screen, true), "Wrong PIN · 1 try");
        // A check in flight then is no longer waited for.
        tap(&mut screen, Key::Digit(3));
        tap(&mut screen, Key::Submit);
        screen.apply(Event::Reset);
        assert_eq!(screen.apply(Event::Char('4')), Effect::Redraw);
    }
}
