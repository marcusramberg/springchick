use std::time::{Duration, Instant};

use serde::Deserialize;
use webxy_vault::wire::Login;

/// A sign-in with a second step may take a while to show whether it worked.
const PATIENCE: Duration = Duration::from_secs(3 * 60);

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Heard {
    /// Whether the page has a field to fill in.
    Fields(bool),
    Typed(Login),
    /// `asks`: whether the page wants a password still, or again.
    Settled {
        asks: bool,
    },
}

/// What was typed in one window, until it shows whether the site took it.
#[derive(Default)]
pub struct Forms {
    origin: Option<String>,
    typed: Option<(Login, Instant)>,
    /// Typed on a page of its own, before the password's.
    name: Option<(String, String)>,
}

impl Forms {
    pub fn went_to(&mut self, origin: Option<String>) {
        self.origin = origin;
    }

    pub fn origin(&self) -> Option<&str> {
        self.origin.as_deref()
    }

    pub fn typed(&mut self, mut login: Login, now: Instant) {
        if self.origin.as_deref() != Some(login.origin.as_str()) {
            return;
        }
        if login.password.expose().is_empty() {
            self.name = Some((login.origin, login.name));
            return;
        }
        if let (true, Some((origin, name))) = (login.name.is_empty(), &self.name) {
            if *origin == login.origin {
                login.name.clone_from(name);
            }
        }
        self.typed = Some((login, now));
    }

    /// The login to offer to save, if the site seems to have taken it.
    pub fn settled(&mut self, asks: bool, now: Instant) -> Option<Login> {
        let (login, since) = self.typed.take()?;
        (!asks && now - since < PATIENCE).then_some(login)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use webxy_vault::secret::Secret;

    const SITE: &str = "https://a.test";

    fn login(origin: &str, name: &str, password: &str) -> Login {
        Login {
            origin: origin.into(),
            name: name.into(),
            password: Secret::new(password),
        }
    }

    fn on(site: &str) -> Forms {
        let mut forms = Forms::default();
        forms.went_to(Some(site.into()));
        forms
    }

    #[test]
    fn a_login_the_site_took_is_offered_once_though_it_sent_the_window_elsewhere() {
        let (mut forms, now) = (on(SITE), Instant::now());
        forms.typed(login(SITE, "fox", "pw"), now);
        forms.went_to(Some("https://b.test".into()));
        assert_eq!(forms.settled(false, now), Some(login(SITE, "fox", "pw")));
        assert_eq!(forms.settled(false, now), None);
    }

    #[test]
    fn a_login_the_site_asks_for_again_is_not_offered() {
        let (mut forms, now) = (on(SITE), Instant::now());
        forms.typed(login(SITE, "fox", "wrong"), now);
        assert_eq!(forms.settled(true, now), None);
        assert_eq!(forms.settled(false, now), None);
    }

    #[test]
    fn a_login_said_to_be_for_another_site_than_the_window_shows_is_dropped() {
        let (mut forms, now) = (on("https://b.test"), Instant::now());
        forms.typed(login(SITE, "fox", "pw"), now);
        assert_eq!(forms.settled(false, now), None);
    }

    #[test]
    fn a_name_from_the_page_before_goes_with_the_password_on_the_same_site_only() {
        let now = Instant::now();
        for (site, name) in [(SITE, "fox"), ("https://b.test", "")] {
            let mut forms = on(SITE);
            forms.typed(login(SITE, "fox", ""), now);
            assert_eq!(forms.settled(false, now), None);
            forms.went_to(Some(site.into()));
            forms.typed(login(site, "", "pw"), now);
            assert_eq!(forms.settled(false, now), Some(login(site, name, "pw")));
        }
    }

    #[test]
    fn a_login_typed_long_ago_is_forgotten() {
        let (mut forms, now) = (on(SITE), Instant::now());
        forms.typed(login(SITE, "fox", "pw"), now);
        assert_eq!(forms.settled(false, now + PATIENCE), None);
    }
}
