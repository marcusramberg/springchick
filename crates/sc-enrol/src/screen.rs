//! What the app shows and what it asks of fprintd, as a pure state machine:
//! the fingers enrolled, and one finger on its way in.

use sc_fingerprint::enrol::{Cmd, Event as Sensor, Failure, Retry, FINGERS};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Dim,
    Plain,
    Accent,
    Negative,
}

/// What a tap can land on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// The header's button: stop, back, look again.
    Button,
    Add,
    /// A row's `remove`.
    Remove(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Sensor(Sensor),
    Tap(Target),
    /// A tap on nothing.
    Miss,
    /// A finger came onto the sensor's place, or left it.
    Touch(bool),
    /// The sensor has been getting ready for longer than any takes.
    Waited,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    /// fprintd may be asking for a password.
    Asking,
    Preparing,
    Press,
    /// A read counted: lift, and again.
    Read,
    Unclear(Retry),
    Done,
    Failed(Failure),
    Stopping,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Enrol {
    finger: &'static str,
    step: Step,
    /// The good reads it takes, 0 unknown, and those had.
    stages: u32,
    passed: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub label: String,
    pub remove: &'static str,
    pub tone: Tone,
}

#[derive(Clone, Debug, PartialEq)]
pub struct View {
    pub title: String,
    pub button: Option<&'static str>,
    pub rows: Vec<Row>,
    pub add: bool,
    /// Over the sensor's mark, the first on top.
    pub hints: Vec<(String, Tone)>,
    pub mark: Tone,
    /// A finger is on the sensor's place.
    pub lit: bool,
    /// Of the reads it takes, 0 to 1.
    pub progress: f32,
    /// Something is awaited: the mark's ring turns.
    pub busy: bool,
}

#[derive(Default)]
pub struct Screen {
    /// `None` until fprintd has answered.
    fingers: Option<Result<Vec<String>, Failure>>,
    enrol: Option<Enrol>,
    /// The row whose `remove` was tapped once.
    armed: Option<usize>,
    /// Why the last finger removed is still there.
    kept: Option<Failure>,
    touching: bool,
}

/// `right-index-finger` as a title has it.
fn label(finger: &str) -> String {
    let mut label = finger.replace('-', " ");
    if let Some(first) = label.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    label
}

fn why(failure: Failure) -> &'static str {
    match failure {
        Failure::NoService => "No fingerprint service",
        Failure::Silent => "The service does not answer",
        Failure::NoSensor => "The service has no sensor",
        Failure::Denied => "Not allowed",
        Failure::Busy => "The sensor is in use",
        Failure::Full => "The sensor holds no more fingers",
        Failure::Duplicate => "This finger is enrolled already",
        Failure::Other => "That did not work",
    }
}

impl Screen {
    pub fn new() -> Screen {
        Screen::default()
    }

    fn listed(&self) -> &[String] {
        match &self.fingers {
            Some(Ok(fingers)) => fingers,
            _ => &[],
        }
    }

    /// The first finger not enrolled.
    fn next(&self) -> Option<&'static str> {
        let listed = self.listed();
        let free = |finger: &&str| !listed.iter().any(|l| l == finger);
        match self.fingers {
            Some(Ok(_)) => FINGERS.into_iter().find(free),
            _ => None,
        }
    }

    /// The sensor is getting ready, and has not said that it is.
    pub fn preparing(&self) -> bool {
        matches!(self.enrol, Some(e) if e.step == Step::Preparing)
    }

    pub fn apply(&mut self, event: Event) -> Option<Cmd> {
        match event {
            Event::Sensor(event) => self.sensor(event),
            Event::Tap(target) => self.tap(target),
            Event::Miss => {
                self.armed = None;
                None
            }
            Event::Touch(on) => {
                self.touching = on;
                None
            }
            Event::Waited => {
                if let Some(enrol) = self.enrol.as_mut().filter(|e| e.step == Step::Preparing) {
                    enrol.step = Step::Press;
                }
                None
            }
        }
    }

    fn sensor(&mut self, event: Sensor) -> Option<Cmd> {
        let ended = matches!(event, Sensor::Stopped | Sensor::Done | Sensor::Failed(_));
        match event {
            Sensor::Fingers(fingers) => {
                self.fingers = Some(fingers);
                self.armed = None;
                return None;
            }
            Sensor::Kept(failure) => {
                self.kept = Some(failure);
                return None;
            }
            _ => {}
        }
        let enrol = self.enrol.as_mut()?;
        let stopping = enrol.step == Step::Stopping;
        match event {
            Sensor::Stopped => self.enrol = None,
            // Stopped by hand, it need not say why else it ended.
            Sensor::Failed(_) if stopping => self.enrol = None,
            Sensor::Done => enrol.step = Step::Done,
            Sensor::Failed(failure) => enrol.step = Step::Failed(failure),
            _ if stopping => {}
            Sensor::Started(stages) => {
                enrol.stages = stages;
                enrol.step = Step::Preparing;
            }
            Sensor::Ready if enrol.step == Step::Preparing => enrol.step = Step::Press,
            Sensor::Stage => {
                enrol.passed += 1;
                enrol.step = Step::Read;
            }
            Sensor::Retry(retry) => enrol.step = Step::Unclear(retry),
            Sensor::Ready | Sensor::Fingers(_) | Sensor::Kept(_) => {}
        }
        ended.then_some(Cmd::List)
    }

    fn tap(&mut self, target: Target) -> Option<Cmd> {
        let armed = self.armed.take();
        self.kept = None;
        match (target, self.enrol.as_mut()) {
            (Target::Button, Some(enrol)) => match enrol.step {
                Step::Done | Step::Failed(_) => {
                    self.enrol = None;
                    None
                }
                Step::Stopping => None,
                _ => {
                    enrol.step = Step::Stopping;
                    Some(Cmd::Stop)
                }
            },
            (Target::Button, None) if matches!(self.fingers, Some(Err(_))) => {
                self.fingers = None;
                Some(Cmd::List)
            }
            (Target::Add, None) => {
                let finger = self.next()?;
                self.enrol = Some(Enrol {
                    finger,
                    step: Step::Asking,
                    stages: 0,
                    passed: 0,
                });
                Some(Cmd::Enrol(finger))
            }
            (Target::Remove(row), None) if armed == Some(row) => {
                self.listed().get(row).cloned().map(Cmd::Delete)
            }
            (Target::Remove(row), None) => {
                self.armed = Some(row).filter(|row| *row < self.listed().len());
                None
            }
            _ => None,
        }
    }

    /// `glass`: the mark is on a sensor under the glass, where its ring is
    /// the place to press.
    pub fn view(&self, glass: bool) -> View {
        match self.enrol {
            Some(enrol) => self.enrolling(enrol, glass),
            None => self.home(),
        }
    }

    fn home(&self) -> View {
        let hint = |s: &str, tone| vec![(s.to_string(), tone)];
        let (button, hints) = match (&self.fingers, self.kept) {
            (None, _) => (None, hint("Looking for the sensor", Tone::Dim)),
            (Some(Err(failure)), _) => (Some("Again"), hint(why(*failure), Tone::Negative)),
            (Some(Ok(_)), Some(failure)) => (None, hint(why(failure), Tone::Negative)),
            (Some(Ok(fingers)), None) if fingers.is_empty() => {
                (None, hint("No finger is enrolled", Tone::Dim))
            }
            (Some(Ok(_)), None) => (None, Vec::new()),
        };
        let row = |(i, finger): (usize, &String)| {
            let armed = self.armed == Some(i);
            Row {
                label: label(finger),
                remove: if armed { "Sure?" } else { "Remove" },
                tone: if armed { Tone::Negative } else { Tone::Dim },
            }
        };
        View {
            title: "Fingerprints".to_string(),
            button,
            rows: self.listed().iter().enumerate().map(row).collect(),
            add: self.next().is_some(),
            hints,
            mark: Tone::Dim,
            lit: self.touching,
            progress: 0.0,
            busy: self.fingers.is_none(),
        }
    }

    fn enrolling(&self, enrol: Enrol, glass: bool) -> View {
        let place = if glass { "ring" } else { "sensor" };
        let (hint, tone, mark) = match enrol.step {
            Step::Asking => ("Asking for permission".to_string(), Tone::Plain, Tone::Dim),
            Step::Preparing => (
                "Getting the sensor ready".to_string(),
                Tone::Plain,
                Tone::Dim,
            ),
            Step::Press => (
                format!("Rest your finger on the {place}"),
                Tone::Plain,
                Tone::Plain,
            ),
            Step::Read => (
                "Lift it, and rest it again".to_string(),
                Tone::Plain,
                Tone::Accent,
            ),
            Step::Unclear(retry) => {
                let hint = match retry {
                    Retry::Unclear => "Not read. Rest it again".to_string(),
                    Retry::OffCentre => format!("On the middle of the {place}"),
                    Retry::Same => "Move your finger a little".to_string(),
                };
                (hint, Tone::Negative, Tone::Plain)
            }
            Step::Done => ("Enrolled".to_string(), Tone::Accent, Tone::Accent),
            Step::Failed(failure) => (why(failure).to_string(), Tone::Negative, Tone::Negative),
            Step::Stopping => ("Stopping".to_string(), Tone::Dim, Tone::Dim),
        };
        let under = match enrol.step {
            Step::Preparing => "Keep your finger off it".to_string(),
            Step::Press | Step::Read | Step::Unclear(_) if enrol.stages > 0 => {
                format!("{} of {}", enrol.passed.min(enrol.stages), enrol.stages)
            }
            _ => String::new(),
        };
        let done = enrol.step == Step::Done;
        let progress = match enrol.stages {
            _ if done => 1.0,
            0 => 0.0,
            stages => (enrol.passed as f32 / stages as f32).min(1.0),
        };
        View {
            title: label(enrol.finger),
            button: match enrol.step {
                Step::Stopping => None,
                Step::Done => Some("Done"),
                Step::Failed(_) => Some("Back"),
                _ => Some("Stop"),
            },
            rows: Vec::new(),
            add: false,
            hints: vec![(hint, tone), (under, Tone::Dim)],
            mark,
            lit: self.touching,
            progress,
            busy: matches!(enrol.step, Step::Asking | Step::Preparing | Step::Stopping),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fingers(names: &[&str]) -> Event {
        let names = names.iter().map(|n| n.to_string()).collect();
        Event::Sensor(Sensor::Fingers(Ok(names)))
    }

    /// A screen with these fingers enrolled.
    fn home(names: &[&str]) -> Screen {
        let mut screen = Screen::new();
        assert_eq!(screen.apply(fingers(names)), None);
        screen
    }

    /// One whose first finger is being read.
    fn reading() -> Screen {
        let mut screen = home(&[]);
        screen.apply(Event::Tap(Target::Add));
        screen.apply(Event::Sensor(Sensor::Started(3)));
        screen.apply(Event::Sensor(Sensor::Ready));
        screen
    }

    fn hint(screen: &Screen) -> String {
        screen.view(true).hints[0].0.clone()
    }

    #[test]
    fn it_looks_for_the_sensor_until_fprintd_answers() {
        let screen = Screen::new();
        let view = screen.view(true);
        assert_eq!(view.title, "Fingerprints");
        assert_eq!(view.hints[0].0, "Looking for the sensor");
        assert!(view.busy && !view.add && view.button.is_none());
    }

    #[test]
    fn the_enrolled_fingers_are_listed_by_name() {
        let view = home(&["right-index-finger", "left-thumb"]).view(true);
        let labels: Vec<&str> = view.rows.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(labels, ["Right index finger", "Left thumb"]);
        assert!(view.add && !view.busy && view.hints.is_empty());
    }

    #[test]
    fn without_a_sensor_it_can_look_again() {
        let mut screen = Screen::new();
        screen.apply(Event::Sensor(Sensor::Fingers(Err(Failure::NoSensor))));
        let view = screen.view(false);
        assert_eq!(
            view.hints[0],
            ("The service has no sensor".to_string(), Tone::Negative)
        );
        assert_eq!((view.button, view.add), (Some("Again"), false));
        assert_eq!(screen.apply(Event::Tap(Target::Add)), None);
        assert_eq!(screen.apply(Event::Tap(Target::Button)), Some(Cmd::List));
        assert!(screen.view(false).busy);
    }

    #[test]
    fn adding_enrols_the_first_finger_that_is_free() {
        let mut screen = home(&["right-index-finger"]);
        assert_eq!(
            screen.apply(Event::Tap(Target::Add)),
            Some(Cmd::Enrol("left-index-finger"))
        );
        let view = screen.view(true);
        assert_eq!(view.title, "Left index finger");
        assert_eq!(view.hints[0].0, "Asking for permission");
        assert_eq!(view.button, Some("Stop"));
        assert!(view.busy && view.rows.is_empty());
    }

    #[test]
    fn with_every_finger_enrolled_there_is_none_to_add() {
        let mut screen = home(&FINGERS);
        assert!(!screen.view(true).add);
        assert_eq!(screen.apply(Event::Tap(Target::Add)), None);
    }

    #[test]
    fn the_sensor_gets_ready_before_a_finger_is_asked_for() {
        let mut screen = home(&[]);
        screen.apply(Event::Tap(Target::Add));
        screen.apply(Event::Sensor(Sensor::Started(12)));
        assert!(screen.preparing());
        let view = screen.view(true);
        assert_eq!(view.hints[0].0, "Getting the sensor ready");
        assert_eq!(view.hints[1].0, "Keep your finger off it");
        assert!(view.busy);

        screen.apply(Event::Sensor(Sensor::Ready));
        assert!(!screen.preparing());
        let view = screen.view(true);
        assert_eq!(view.hints[0].0, "Rest your finger on the ring");
        assert_eq!(view.hints[1].0, "0 of 12");
        assert!(!view.busy);
        assert_eq!(
            screen.view(false).hints[0].0,
            "Rest your finger on the sensor"
        );
    }

    #[test]
    fn a_sensor_that_never_says_it_is_ready_is_taken_to_be_after_a_while() {
        let mut screen = home(&[]);
        screen.apply(Event::Tap(Target::Add));
        // Not while fprintd still asks.
        screen.apply(Event::Waited);
        assert_eq!(hint(&screen), "Asking for permission");
        screen.apply(Event::Sensor(Sensor::Started(12)));
        screen.apply(Event::Waited);
        assert_eq!(hint(&screen), "Rest your finger on the ring");
    }

    #[test]
    fn each_good_read_fills_the_ring() {
        let mut screen = reading();
        screen.apply(Event::Sensor(Sensor::Stage));
        let view = screen.view(true);
        assert_eq!(view.hints[0].0, "Lift it, and rest it again");
        assert_eq!(view.hints[1].0, "1 of 3");
        assert_eq!(view.mark, Tone::Accent);
        assert!((view.progress - 1.0 / 3.0).abs() < 1e-6);
        // Ready between two reads asks for nothing new.
        screen.apply(Event::Sensor(Sensor::Ready));
        assert_eq!(hint(&screen), "Lift it, and rest it again");
    }

    #[test]
    fn a_read_that_did_not_count_says_why() {
        let mut screen = reading();
        for (retry, hint) in [
            (Retry::Unclear, "Not read. Rest it again"),
            (Retry::OffCentre, "On the middle of the ring"),
            (Retry::Same, "Move your finger a little"),
        ] {
            screen.apply(Event::Sensor(Sensor::Retry(retry)));
            let view = screen.view(true);
            assert_eq!(view.hints[0], (hint.to_string(), Tone::Negative));
            assert_eq!(view.progress, 0.0);
        }
    }

    #[test]
    fn a_finger_enrolled_is_listed_again() {
        let mut screen = reading();
        assert_eq!(screen.apply(Event::Sensor(Sensor::Done)), Some(Cmd::List));
        let view = screen.view(true);
        assert_eq!(view.hints[0], ("Enrolled".to_string(), Tone::Accent));
        assert_eq!((view.button, view.progress), (Some("Done"), 1.0));
        screen.apply(fingers(&["right-index-finger"]));
        assert_eq!(screen.apply(Event::Tap(Target::Button)), None);
        assert_eq!(screen.view(true).rows.len(), 1);
    }

    #[test]
    fn a_failure_says_why_and_goes_back() {
        let mut screen = home(&[]);
        screen.apply(Event::Tap(Target::Add));
        assert_eq!(
            screen.apply(Event::Sensor(Sensor::Failed(Failure::Denied))),
            Some(Cmd::List)
        );
        let view = screen.view(true);
        assert_eq!(view.hints[0], ("Not allowed".to_string(), Tone::Negative));
        assert_eq!(view.button, Some("Back"));
        assert_eq!(screen.apply(Event::Tap(Target::Button)), None);
        assert_eq!(screen.view(true).title, "Fingerprints");
    }

    #[test]
    fn stopping_waits_for_the_sensor_to_let_go() {
        let mut screen = reading();
        assert_eq!(screen.apply(Event::Tap(Target::Button)), Some(Cmd::Stop));
        let view = screen.view(true);
        assert_eq!((view.hints[0].0.as_str(), view.button), ("Stopping", None));
        // What the sensor still says is nothing to show, and a second tap nothing to send.
        screen.apply(Event::Sensor(Sensor::Stage));
        assert_eq!(hint(&screen), "Stopping");
        assert_eq!(screen.apply(Event::Tap(Target::Button)), None);
        assert_eq!(
            screen.apply(Event::Sensor(Sensor::Stopped)),
            Some(Cmd::List)
        );
        assert_eq!(screen.view(true).title, "Fingerprints");
    }

    #[test]
    fn stopped_while_fprintd_asks_it_ends_however_the_asking_does() {
        let mut screen = home(&[]);
        screen.apply(Event::Tap(Target::Add));
        assert_eq!(screen.apply(Event::Tap(Target::Button)), Some(Cmd::Stop));
        screen.apply(Event::Sensor(Sensor::Started(12)));
        assert_eq!(hint(&screen), "Stopping");
        assert_eq!(
            screen.apply(Event::Sensor(Sensor::Failed(Failure::Denied))),
            Some(Cmd::List)
        );
        assert_eq!(screen.view(true).title, "Fingerprints");
    }

    #[test]
    fn removing_a_finger_takes_two_taps_on_its_row() {
        let mut screen = home(&["right-index-finger", "left-thumb"]);
        assert_eq!(screen.apply(Event::Tap(Target::Remove(1))), None);
        let view = screen.view(true);
        assert_eq!(
            (view.rows[1].remove, view.rows[1].tone),
            ("Sure?", Tone::Negative)
        );
        assert_eq!(view.rows[0].remove, "Remove");
        assert_eq!(
            screen.apply(Event::Tap(Target::Remove(1))),
            Some(Cmd::Delete("left-thumb".to_string()))
        );
        screen.apply(fingers(&["right-index-finger"]));
        assert_eq!(screen.view(true).rows.len(), 1);
    }

    #[test]
    fn a_tap_elsewhere_takes_the_question_back() {
        for other in [Event::Miss, Event::Tap(Target::Remove(0))] {
            let mut screen = home(&["right-index-finger", "left-thumb"]);
            screen.apply(Event::Tap(Target::Remove(1)));
            screen.apply(other);
            assert_eq!(screen.view(true).rows[1].remove, "Remove");
            assert_eq!(screen.apply(Event::Tap(Target::Remove(1))), None);
        }
    }

    #[test]
    fn a_finger_that_could_not_be_removed_says_why() {
        let mut screen = home(&["right-index-finger"]);
        screen.apply(Event::Sensor(Sensor::Kept(Failure::Denied)));
        let view = screen.view(true);
        assert_eq!(view.hints[0], ("Not allowed".to_string(), Tone::Negative));
        screen.apply(Event::Miss);
        assert_eq!(screen.view(true).hints.len(), 1);
        screen.apply(Event::Tap(Target::Remove(0)));
        assert!(screen.view(true).hints.is_empty());
    }

    #[test]
    fn a_finger_on_the_sensor_lights_its_ring() {
        let mut screen = home(&[]);
        assert!(!screen.view(true).lit);
        screen.apply(Event::Touch(true));
        assert!(screen.view(true).lit);
        screen.apply(Event::Tap(Target::Add));
        assert!(screen.view(true).lit);
        screen.apply(Event::Touch(false));
        assert!(!screen.view(true).lit);
    }
}
