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

/// The part of a finger a read is asked of. The sensor does not say which
/// it has seen, only that a read was new to it: asking for each in turn, as
/// Android does, is what covers the whole finger.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Middle,
    /// The middle again, a little off each time.
    Around,
    Tip,
    Left,
    Right,
}

/// The share of the reads from which each part after the middle is asked
/// for: Android's.
const PARTS: [(f32, Part); 4] = [
    (0.25, Part::Around),
    (0.5, Part::Tip),
    (0.75, Part::Left),
    (0.875, Part::Right),
];

fn part(progress: f32) -> Part {
    let reached = PARTS.iter().rev().find(|(from, _)| progress >= *from);
    reached.map_or(Part::Middle, |(_, part)| *part)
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
    /// A finger left the sensor's place and nothing was said of it.
    Missed,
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
    /// While a finger is enrolled: of the reads it takes, 0 to 1.
    pub progress: Option<f32>,
    /// Something is awaited: the mark's ring turns.
    pub busy: bool,
    /// The part of the finger to show on the sensor.
    pub part: Option<Part>,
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

/// fprintd's names are only places to keep a finger in: one is told by
/// the number of its place.
fn label(finger: &str) -> String {
    match FINGERS.iter().position(|f| *f == finger) {
        Some(place) => format!("Finger {}", place + 1),
        None => "Finger".to_string(),
    }
}

fn count(fingers: usize) -> String {
    match fingers {
        0 => "No finger is enrolled".to_string(),
        1 => "1 finger enrolled".to_string(),
        n => format!("{n} fingers enrolled"),
    }
}

/// What to rest on the sensor under the glass.
fn ask(part: Part) -> &'static str {
    match part {
        Part::Middle => "Rest your finger on the ring",
        Part::Around => "Move it a little each time",
        Part::Tip => "Now the tip of your finger",
        Part::Left => "Now its left edge",
        Part::Right => "Now its right edge",
    }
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
                if let Some(enrol) = self.enrol.as_mut() {
                    enrol.step = match (enrol.step, on) {
                        // A new press: what was said of the last one is over.
                        (Step::Read | Step::Unclear(_) | Step::Missed, true) => Step::Press,
                        (Step::Press, false) => Step::Missed,
                        (step, _) => step,
                    };
                }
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
            (Some(Ok(fingers)), None) => (None, hint(&count(fingers.len()), Tone::Dim)),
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
            progress: None,
            busy: self.fingers.is_none(),
            part: None,
        }
    }

    fn enrolling(&self, enrol: Enrol, glass: bool) -> View {
        let place = if glass { "ring" } else { "sensor" };
        let done = enrol.step == Step::Done;
        let progress = match enrol.stages {
            _ if done => 1.0,
            0 => 0.0,
            stages => (enrol.passed as f32 / stages as f32).min(1.0),
        };
        let asked = matches!(
            enrol.step,
            Step::Press | Step::Read | Step::Unclear(_) | Step::Missed
        );
        // Only under the glass is it seen which part of a finger is pressed.
        let part = (glass && asked).then(|| part(progress));
        let (hint, tone, mark) = match enrol.step {
            Step::Asking => ("Asking for permission".to_string(), Tone::Plain, Tone::Dim),
            Step::Preparing => (
                "Getting the sensor ready".to_string(),
                Tone::Plain,
                Tone::Dim,
            ),
            Step::Press => {
                let hint = part.map_or("Rest your finger on the sensor", ask);
                (hint.to_string(), Tone::Plain, Tone::Plain)
            }
            Step::Read => {
                let hint = match part {
                    Some(_) if self.touching => "Lift your finger",
                    Some(part) => ask(part),
                    None => "Lift it, and rest it again",
                };
                (hint.to_string(), Tone::Plain, Tone::Accent)
            }
            Step::Missed => (
                "That one did not count".to_string(),
                Tone::Negative,
                Tone::Plain,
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
            _ if asked && enrol.stages > 0 => {
                format!("{} of {}", enrol.passed.min(enrol.stages), enrol.stages)
            }
            _ => String::new(),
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
            progress: Some(progress),
            busy: matches!(enrol.step, Step::Asking | Step::Preparing | Step::Stopping),
            part,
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
    fn the_enrolled_fingers_are_numbered_and_counted() {
        // By the place fprintd keeps each in, so that removing one renames none.
        let view = home(&["right-index-finger", "left-thumb", "any"]).view(true);
        let labels: Vec<&str> = view.rows.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(labels, ["Finger 1", "Finger 4", "Finger"]);
        assert_eq!(
            hint(&home(&["left-thumb", "any", "x"])),
            "3 fingers enrolled"
        );
        assert_eq!(hint(&home(&["left-thumb"])), "1 finger enrolled");
        assert_eq!(hint(&home(&[])), "No finger is enrolled");
        assert!(view.add && !view.busy);
        assert_eq!((view.part, view.progress), (None, None));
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
        assert_eq!(view.title, "Finger 2");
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
        let view = screen.view(false);
        assert_eq!(view.hints[0].0, "Lift it, and rest it again");
        assert_eq!(view.hints[1].0, "1 of 3");
        assert_eq!(view.mark, Tone::Accent);
        assert!((view.progress.unwrap() - 1.0 / 3.0).abs() < 1e-6);
        // Ready between two reads asks for nothing new.
        screen.apply(Event::Sensor(Sensor::Ready));
        assert_eq!(screen.view(false).hints[0].0, "Lift it, and rest it again");
    }

    /// A finger being read in twelve reads, `passed` of them had.
    fn read(passed: u32) -> Screen {
        let mut screen = home(&[]);
        screen.apply(Event::Tap(Target::Add));
        screen.apply(Event::Sensor(Sensor::Started(12)));
        screen.apply(Event::Sensor(Sensor::Ready));
        for _ in 0..passed {
            screen.apply(Event::Touch(true));
            screen.apply(Event::Sensor(Sensor::Stage));
            screen.apply(Event::Touch(false));
        }
        screen
    }

    #[test]
    fn under_the_glass_each_part_of_the_finger_is_asked_for_in_turn() {
        for (passed, part, asks) in [
            (0, Part::Middle, "Rest your finger on the ring"),
            (2, Part::Middle, "Rest your finger on the ring"),
            (3, Part::Around, "Move it a little each time"),
            (6, Part::Tip, "Now the tip of your finger"),
            (9, Part::Left, "Now its left edge"),
            (10, Part::Left, "Now its left edge"),
            (11, Part::Right, "Now its right edge"),
        ] {
            let screen = read(passed);
            let view = screen.view(true);
            assert_eq!((view.part, view.hints[0].0.as_str()), (Some(part), asks));
            assert_eq!(view.hints[1].0, format!("{passed} of 12"));
            // A sensor elsewhere is one to rest a finger on, whatever of it.
            assert_eq!(screen.view(false).part, None);
        }
        // Not before a finger is asked for, nor after the last read.
        let mut screen = read(11);
        screen.apply(Event::Sensor(Sensor::Done));
        assert_eq!(screen.view(true).part, None);
        assert_eq!(home(&[]).view(true).part, None);
    }

    #[test]
    fn a_read_that_counted_asks_to_lift_the_finger_first() {
        let mut screen = read(2);
        screen.apply(Event::Touch(true));
        assert_eq!(hint(&screen), "Rest your finger on the ring");
        screen.apply(Event::Sensor(Sensor::Stage));
        let view = screen.view(true);
        assert_eq!(view.hints[0].0, "Lift your finger");
        assert_eq!((view.mark, view.part), (Tone::Accent, Some(Part::Around)));
        screen.apply(Event::Touch(false));
        assert_eq!(hint(&screen), "Move it a little each time");
    }

    #[test]
    fn a_press_the_sensor_said_nothing_of_did_not_count() {
        let mut screen = read(1);
        screen.apply(Event::Touch(true));
        screen.apply(Event::Touch(false));
        let view = screen.view(true);
        assert_eq!(
            view.hints[0],
            ("That one did not count".to_string(), Tone::Negative)
        );
        assert_eq!(view.hints[1].0, "1 of 12");
        // The next press is asked for as the last was.
        screen.apply(Event::Touch(true));
        assert_eq!(hint(&screen), "Rest your finger on the ring");
        // A read that comes after the finger left still counts.
        screen.apply(Event::Touch(false));
        screen.apply(Event::Sensor(Sensor::Stage));
        assert_eq!(hint(&screen), "Rest your finger on the ring");
        assert_eq!(screen.view(true).hints[1].0, "2 of 12");
        // What the sensor said of a press stays when the finger leaves.
        screen.apply(Event::Touch(true));
        screen.apply(Event::Sensor(Sensor::Retry(Retry::Same)));
        screen.apply(Event::Touch(false));
        assert_eq!(hint(&screen), "Move your finger a little");
        // And a finger on the ring while the sensor gets ready is not a press.
        let mut screen = home(&[]);
        screen.apply(Event::Tap(Target::Add));
        screen.apply(Event::Sensor(Sensor::Started(12)));
        screen.apply(Event::Touch(true));
        screen.apply(Event::Touch(false));
        assert_eq!(hint(&screen), "Getting the sensor ready");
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
            assert_eq!(view.progress, Some(0.0));
        }
    }

    #[test]
    fn a_finger_enrolled_is_listed_again() {
        let mut screen = reading();
        assert_eq!(screen.apply(Event::Sensor(Sensor::Done)), Some(Cmd::List));
        let view = screen.view(true);
        assert_eq!(view.hints[0], ("Enrolled".to_string(), Tone::Accent));
        assert_eq!((view.button, view.progress), (Some("Done"), Some(1.0)));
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
        assert_eq!(hint(&screen), "Not allowed");
        screen.apply(Event::Tap(Target::Remove(0)));
        assert_eq!(hint(&screen), "1 finger enrolled");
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
