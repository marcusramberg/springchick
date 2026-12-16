//! The hardware keyboard: what a key is to the lock screen, when a held one
//! repeats, and what its layout is called.

use smithay_client_toolkit::seat::keyboard::Keysym;

use crate::screen::Event;

/// What a pressed key does. `utf8`: what it types. With Ctrl or Alt it types
/// nothing, and Ctrl+Backspace takes the whole password.
pub fn event(keysym: Keysym, utf8: Option<&str>, ctrl: bool, alt: bool) -> Option<Event> {
    match keysym {
        Keysym::Return | Keysym::KP_Enter => Some(Event::Submit),
        Keysym::BackSpace if ctrl => Some(Event::Clear),
        Keysym::BackSpace => Some(Event::Backspace),
        Keysym::Escape => Some(Event::Clear),
        _ if ctrl || alt => None,
        _ => {
            let mut chars = utf8?.chars();
            let c = chars.next().filter(|c| !c.is_control())?;
            chars.next().is_none().then_some(Event::Char(c))
        }
    }
}

/// A held key typing again, by this program's clock: the compositor's
/// repeats come only with calloop, which nothing else here needs.
pub struct Repeat {
    /// Seconds a key is held before it repeats, and between repeats; `None`
    /// when the compositor turned repeat off.
    pace: Option<(f64, f64)>,
    /// The key, what it does, and when it does it next.
    held: Option<(u32, Event, f64)>,
}

impl Default for Repeat {
    fn default() -> Self {
        Repeat {
            pace: Some((0.6, 0.04)),
            held: None,
        }
    }
}

impl Repeat {
    /// The compositor's word: `rate` a second after `delay` ms, or not at all.
    pub fn pace(&mut self, pace: Option<(u32, u32)>) {
        self.pace = pace.map(|(rate, delay)| (delay as f64 / 1000.0, 1.0 / rate.max(1) as f64));
        if self.pace.is_none() {
            self.held = None;
        }
    }

    /// Key `code` went down at `now` and did `event`. Only typing and
    /// deleting repeat: a held Enter must not ask PAM again and again.
    pub fn press(&mut self, code: u32, event: Event, now: f64) {
        let repeats = matches!(event, Event::Char(_) | Event::Backspace);
        self.held = self
            .pace
            .filter(|_| repeats)
            .map(|(delay, _)| (code, event, now + delay));
    }

    pub fn release(&mut self, code: u32) {
        self.held.take_if(|held| held.0 == code);
    }

    /// The keyboard went elsewhere.
    pub fn stop(&mut self) {
        self.held = None;
    }

    /// When the held key is next due.
    pub fn deadline(&self) -> Option<f64> {
        self.held.map(|held| held.2)
    }

    /// The held key's event, if it is due at `now`. One a call: a stalled
    /// loop does not type a burst.
    pub fn due(&mut self, now: f64) -> Option<Event> {
        let (_, interval) = self.pace?;
        let held = self.held.as_mut().filter(|held| now >= held.2)?;
        held.2 = now + interval;
        Some(held.1)
    }
}

/// The name of layout `index` of `layouts`, xkb's comma-separated list; the
/// first when there is no such one, `us` when there is none.
pub fn layout_name(layouts: &str, index: u32) -> &str {
    let names = || layouts.split(',').map(str::trim).filter(|n| !n.is_empty());
    names()
        .nth(index as usize)
        .or_else(|| names().next())
        .unwrap_or("us")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_type_submit_delete_and_clear() {
        let plain = |keysym, utf8| event(keysym, utf8, false, false);
        assert_eq!(plain(Keysym::a, Some("a")), Some(Event::Char('a')));
        assert_eq!(plain(Keysym::space, Some(" ")), Some(Event::Char(' ')));
        assert_eq!(plain(Keysym::aring, Some("å")), Some(Event::Char('å')));
        assert_eq!(plain(Keysym::Return, Some("\r")), Some(Event::Submit));
        assert_eq!(plain(Keysym::KP_Enter, Some("\r")), Some(Event::Submit));
        assert_eq!(
            plain(Keysym::BackSpace, Some("\u{8}")),
            Some(Event::Backspace)
        );
        assert_eq!(plain(Keysym::Escape, Some("\u{1b}")), Some(Event::Clear));
        assert_eq!(plain(Keysym::Tab, Some("\t")), None);
        assert_eq!(plain(Keysym::Delete, Some("\u{7f}")), None);
        assert_eq!(plain(Keysym::Shift_L, None), None);
    }

    #[test]
    fn ctrl_and_alt_type_nothing_and_ctrl_backspace_clears() {
        assert_eq!(event(Keysym::u, Some("\u{15}"), true, false), None);
        assert_eq!(event(Keysym::a, Some("a"), true, false), None);
        assert_eq!(event(Keysym::a, Some("a"), false, true), None);
        assert_eq!(
            event(Keysym::BackSpace, Some("\u{8}"), true, false),
            Some(Event::Clear)
        );
        assert_eq!(
            event(Keysym::Return, None, false, true),
            Some(Event::Submit)
        );
    }

    #[test]
    fn a_held_key_repeats_after_the_delay_at_the_rate() {
        let mut repeat = Repeat::default();
        repeat.pace(Some((10, 500)));
        assert_eq!(repeat.deadline(), None);
        repeat.press(30, Event::Char('a'), 1.0);
        assert_eq!(repeat.deadline(), Some(1.5));
        assert_eq!(repeat.due(1.4), None);
        assert_eq!(repeat.due(1.5), Some(Event::Char('a')));
        assert_eq!(repeat.deadline(), Some(1.6));
        // Late, it types once and starts again from there.
        assert_eq!(repeat.due(3.0), Some(Event::Char('a')));
        assert_eq!(repeat.due(3.0), None);
        assert_eq!(repeat.deadline(), Some(3.1));
    }

    #[test]
    fn it_stops_when_its_key_comes_up_and_only_typing_repeats() {
        let mut repeat = Repeat::default();
        repeat.press(30, Event::Backspace, 0.0);
        repeat.release(31);
        assert!(repeat.deadline().is_some());
        repeat.release(30);
        assert_eq!(repeat.deadline(), None);

        repeat.press(28, Event::Submit, 0.0);
        assert_eq!(repeat.deadline(), None);
        repeat.press(1, Event::Clear, 0.0);
        assert_eq!(repeat.deadline(), None);
        // The next key takes over from the held one.
        repeat.press(30, Event::Char('a'), 0.0);
        repeat.press(28, Event::Submit, 0.1);
        assert_eq!(repeat.deadline(), None);

        repeat.press(30, Event::Char('a'), 0.0);
        repeat.stop();
        assert_eq!(repeat.due(10.0), None);
        repeat.pace(None);
        repeat.press(30, Event::Char('a'), 0.0);
        assert_eq!(repeat.deadline(), None);
    }

    #[test]
    fn a_layout_is_named_by_its_place_in_the_list() {
        assert_eq!(layout_name("us,no", 0), "us");
        assert_eq!(layout_name("us, no", 1), "no");
        assert_eq!(layout_name("us,no", 5), "us");
        assert_eq!(layout_name("", 0), "us");
        assert_eq!(layout_name(",", 1), "us");
    }
}
