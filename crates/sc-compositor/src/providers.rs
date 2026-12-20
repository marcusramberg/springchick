//! The omnibar's providers: the installed tools whose manifests say they
//! answer searches (`docs/omnibar-providers.md`). The launcher's text goes
//! to each once the field has rested, the rows that come back go under the
//! built-in ones, and a row picked goes back to its tool, which alone knows
//! what it means. When to ask and which answers count is
//! `sc_omnibar::provider`'s; this is the sockets and the notices.

use std::time::{Duration, Instant};

use sc_controls_client::Event;
use sc_controls_model::protocol::{Code, Then};
use sc_controls_model::tool::clean;
use sc_controls_model::Manifest;
use sc_omnibar::provider::{self, Asking};
use sc_omnibar::Provided;
use tracing::{debug, warn};

use crate::notices::Said;
use crate::state::State;
use crate::tools::{Teller, Told};

/// A pick is answered in well under this, as any call is.
const ANSWER: Duration = Duration::from_secs(5);
/// What the notices about providers are filed under.
const SOURCE: &str = "omnibar";
/// The most characters of a tool's own words in a notice.
const SAID: usize = 120;

/// A tool that may add rows, as the omnibar has it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Provider {
    id: String,
    /// As a person reads it, for the notices.
    name: String,
    /// The label over its rows.
    label: String,
    /// The shortest query it is sent.
    min: usize,
}

/// The tools among `manifests` that answer searches and that `allowed` lets
/// be asked, in the order of their groups: the list's when there is one, and
/// otherwise by id. No two have the same label, and none has one of the
/// omnibar's own.
fn listed<'a>(
    manifests: impl Iterator<Item = &'a Manifest>,
    allowed: &sc_config::Providers,
) -> Vec<Provider> {
    let mut found: Vec<(usize, &Manifest)> = manifests
        .filter(|manifest| manifest.search.is_some())
        .filter_map(|manifest| Some((allowed.place(&manifest.id)?, manifest)))
        .collect();
    found.sort_by(|a, b| (a.0, &a.1.id).cmp(&(b.0, &b.1.id)));
    let mut taken: Vec<String> = Vec::new();
    let mut providers = Vec::new();
    for (_, manifest) in found {
        let Some(search) = &manifest.search else {
            continue;
        };
        let label = provider::label(&search.group, manifest.short(), &manifest.id, &taken);
        taken.push(label.clone());
        providers.push(Provider {
            id: manifest.id.clone(),
            name: clean(&manifest.name, SAID),
            label,
            min: search.min,
        });
    }
    providers
}

/// Where things stand with one provider.
struct Asked {
    tool: String,
    asking: Asking,
    /// Its link was up at the last look.
    up: bool,
    /// It has no `query`, for all its manifest says: not asked again on
    /// this connection.
    refused: bool,
}

pub(crate) struct Providers {
    tell: Teller,
    told: Option<calloop::channel::Channel<Told>>,
    /// `[omnibar] providers`.
    allowed: sc_config::Providers,
    asked: Vec<Asked>,
    /// The picks not answered yet: whose, and when they were sent.
    picked: Vec<(String, Instant)>,
    /// What the debounce's clock counts from.
    began: Instant,
    /// Nothing is asked and nobody is owed a word: a turn has nothing to do.
    quiet: bool,
}

impl Providers {
    pub(crate) fn new(allowed: &sc_config::Providers) -> Providers {
        let (tell, told) = calloop::channel::channel();
        Providers {
            tell,
            told: Some(told),
            allowed: allowed.clone(),
            asked: Vec::new(),
            picked: Vec::new(),
            began: Instant::now(),
            quiet: false,
        }
    }

    /// The configuration was read again. Every provider starts afresh, so
    /// one that said it had no such method is asked once more.
    pub(crate) fn set_config(&mut self, allowed: &sc_config::Providers) {
        self.allowed = allowed.clone();
        self.asked.clear();
        self.quiet = false;
    }

    /// What a tool is given to say its rows on.
    pub(crate) fn teller(&self) -> Teller {
        self.tell.clone()
    }

    /// What the tools say as providers, for the event loop to wait on; once.
    pub(crate) fn take_news(&mut self) -> Option<calloop::channel::Channel<Told>> {
        self.told.take()
    }

    fn ms(&self, now: Instant) -> u64 {
        now.saturating_duration_since(self.began).as_millis() as u64
    }
}

impl State {
    fn providers_listed(&self) -> Vec<Provider> {
        let manifests = self.drawer.tools.iter().map(|tool| &tool.manifest);
        listed(manifests, &self.providers.allowed)
    }

    /// A notice about a provider, kept.
    fn say_of_provider(&mut self, text: String) {
        self.say(SOURCE, Said::News(text));
    }

    /// Once per loop turn: each provider hears what the launcher asks now,
    /// a debounce after the last edit, and that there is nothing to ask any
    /// more when the sheet closes. A tool is connected to the first time
    /// there is something to ask it, which is what starts one systemd has a
    /// socket for.
    pub(crate) fn poll_providers(&mut self) {
        let now = Instant::now();
        let ms = self.providers.ms(now);
        let asking = match self.omnibar.open && !self.session_lock.is_locked() {
            true => self.omnibar.model.asking().map(str::to_owned),
            false => None,
        };
        if asking.is_none() && self.providers.quiet && self.providers.picked.is_empty() {
            return;
        }
        if asking.is_some() {
            // Over a fullscreen app since the session began, nothing has
            // looked for the tools yet.
            self.drawer.start(now);
        }
        let listed = self.providers_listed();
        let providers = &mut self.providers;
        providers
            .asked
            .retain(|asked| listed.iter().any(|p| p.id == asked.tool));
        let mut first = Vec::new();
        for provider in &listed {
            if !providers.asked.iter().any(|a| a.tool == provider.id) {
                providers.asked.push(Asked {
                    tool: provider.id.clone(),
                    asking: Asking::new(provider.min),
                    up: false,
                    refused: false,
                });
            }
            let asked = providers.asked.iter_mut().find(|a| a.tool == provider.id);
            let mut tools = self.drawer.tools.iter_mut();
            let tool = tools.find(|tool| tool.manifest.id == provider.id);
            let (Some(asked), Some(tool)) = (asked, tool) else {
                continue;
            };
            if asked.up && !tool.is_up() {
                match std::mem::take(&mut asked.refused) {
                    true => asked.asking = Asking::new(provider.min),
                    false => asked.asking.lost(ms),
                }
            }
            asked.asking.edited(asking.as_deref(), ms);
            asked.up = tool.is_up();
            if asked.asking.wait(ms).is_none() {
                continue;
            }
            asked.up = tool.reach(now);
            let Some(client) = tool.client() else {
                continue;
            };
            if let Some(query) = asked.asking.due(ms) {
                if !query.text.is_empty() {
                    first.push(provider);
                }
                client.query(query.seq, &query.text, query.limit);
            }
        }
        let waiting = |asked: &Asked| asked.asking.wait(ms).is_some();
        providers.quiet = asking.is_none() && !providers.asked.iter().any(waiting);
        // The first time a tool is sent what is typed, that is said, once.
        for provider in first {
            let known = &self.model.announced_providers;
            if known.contains(&provider.id) || !self.can_say() {
                continue;
            }
            self.model.announced_providers.push(provider.id.clone());
            self.save_model();
            self.say_of_provider(format!("{} now adds results to the omnibar", provider.name));
        }
        let late = |(_, at): &(String, Instant)| now.saturating_duration_since(*at) >= ANSWER;
        let (late, waiting) = std::mem::take(&mut self.providers.picked)
            .into_iter()
            .partition(late);
        self.providers.picked = waiting;
        for (tool, _) in late {
            let name = self.provider_name(&tool);
            self.say_of_provider(format!("{name} didn't answer"));
        }
    }

    /// A tool's name as a notice says it; its id once it is gone.
    fn provider_name(&self, id: &str) -> String {
        let name = self.drawer.tool(id).map(|tool| tool.manifest.name.as_str());
        clean(name.unwrap_or(id), SAID)
    }

    /// Takes what a tool said as a provider, when it says it.
    pub(crate) fn provider_news(&mut self, (id, event): Told) {
        let now = Instant::now();
        let ms = self.providers.ms(now);
        match event {
            Event::Results { seq, rows, more } => {
                let listed = self.providers_listed();
                let Some(order) = listed.iter().position(|p| p.id == id) else {
                    return;
                };
                let asked = self.providers.asked.iter_mut().find(|a| a.tool == id);
                let Some(asked) = asked.filter(|_| self.omnibar.open) else {
                    return;
                };
                if !asked.asking.answered(seq, more, ms) {
                    return;
                }
                let Some(text) = asked.asking.text().map(str::to_owned) else {
                    return;
                };
                self.omnibar.model.set_provided(Provided {
                    tool: id,
                    group: listed[order].label.clone(),
                    order,
                    text,
                    rows: provider::cleaned(rows, sc_omnibar::PROVIDED),
                });
                self.flush_seen();
                self.needs_render = true;
            }
            Event::Refused { error, .. } if error.code == Code::MethodNotFound => {
                warn!(tool = id, "says it answers the omnibar, and has no query");
                if let Some(asked) = self.providers.asked.iter_mut().find(|a| a.tool == id) {
                    asked.asking.refused();
                    asked.refused = true;
                }
            }
            Event::Refused { error, .. } => debug!(tool = id, %error, "refused a query"),
            Event::Picked(answer) => {
                let picked = &mut self.providers.picked;
                if let Some(at) = picked.iter().position(|(tool, _)| *tool == id) {
                    picked.remove(at);
                }
                let name = self.provider_name(&id);
                match answer {
                    Ok(None) => {}
                    // Over a fullscreen app there is no rail to hang it by,
                    // and the app stays as it is.
                    Ok(Some(Then::Drawer)) if self.rail_rect().is_none() => {
                        self.say_of_provider(format!("{name} wants to show its drawer"));
                    }
                    Ok(Some(Then::Drawer)) => {
                        if !self.drawer.shows(&id) {
                            self.toggle_drawer(&id);
                        }
                    }
                    Err(error) if error.code == Code::UnknownRow => {
                        self.say_of_provider(format!("{name}: that result is gone"));
                    }
                    Err(error) => {
                        let why = clean(&error.message, SAID);
                        self.say_of_provider(format!("{name}: {why}"));
                    }
                }
            }
            Event::Model(_) | Event::Gone(_) => {}
        }
    }

    /// Takes the news that has come, for a backend with no event loop to
    /// wait on it.
    pub(crate) fn poll_provider_news(&mut self) {
        let Some(told) = self.providers.told.take() else {
            return;
        };
        while let Ok(news) = told.try_recv() {
            self.provider_news(news);
        }
        self.providers.told = Some(told);
    }

    /// Enter on a provider's row: its tool is told which, and not waited
    /// for. The answer comes as news on a later turn.
    pub(crate) fn pick_provided(&mut self, tool: &str, id: &str) {
        // The sheet has closed, with the field as it was.
        let text = self.omnibar.model.asking().unwrap_or_default().to_owned();
        let client = self.drawer.tool(tool).and_then(|tool| tool.client());
        match client {
            Some(client) => {
                client.pick(id, &text);
                self.providers
                    .picked
                    .push((tool.to_owned(), Instant::now()));
            }
            None => {
                let name = self.provider_name(tool);
                self.say_of_provider(format!("{name} didn't answer"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(id: &str, short: &str, search: Option<&str>) -> Manifest {
        let search = search.map_or(String::new(), |table| format!("[search]\n{table}\n"));
        let text =
            format!("id = \"{id}\"\nname = \"{short}\"\nsocket = \"{short}.sock\"\n{search}");
        Manifest::parse(&text).unwrap()
    }

    fn labels(providers: &[Provider]) -> Vec<(&str, &str)> {
        let providers = providers.iter();
        providers
            .map(|p| (p.id.as_str(), p.label.as_str()))
            .collect()
    }

    #[test]
    fn only_tools_that_say_they_answer_are_providers_and_they_go_by_id() {
        let tools = [
            manifest(
                "org.example.shout",
                "shout",
                Some("group = \"shout\"\nmin = 1"),
            ),
            manifest("org.example.lamp", "lamp", None),
            manifest(
                "no.azf.fjordxy.apps",
                "fjordxy-apps",
                Some("group = \"install\""),
            ),
        ];
        let all = listed(tools.iter(), &sc_config::Providers::All);
        assert_eq!(
            labels(&all),
            [
                ("no.azf.fjordxy.apps", "install"),
                ("org.example.shout", "shout")
            ]
        );
        assert_eq!((all[0].min, all[1].min), (2, 1));
        assert!(listed(tools.iter(), &sc_config::Providers::None).is_empty());
    }

    #[test]
    fn a_list_names_the_only_ones_asked_and_their_order() {
        let tools = [
            manifest("a.one", "one", Some("")),
            manifest("b.two", "two", Some("")),
            manifest("c.three", "three", Some("")),
            manifest("d.lamp", "lamp", None),
        ];
        let only = |ids: &[&str]| {
            sc_config::Providers::Only(ids.iter().map(|id| id.to_string()).collect())
        };
        let some = listed(
            tools.iter(),
            &only(&["c.three", "a.one", "d.lamp", "x.gone"]),
        );
        assert_eq!(labels(&some), [("c.three", "three"), ("a.one", "one")]);
        assert!(listed(tools.iter(), &only(&[])).is_empty());
    }

    #[test]
    fn no_provider_has_a_label_of_the_omnibar_s_or_of_another_provider() {
        let tools = [
            manifest("a.one", "one", Some("group = \"apps\"")),
            manifest("b.two", "apps", Some("group = \"recent\"")),
            manifest("c.three", "three", Some("group = \"one\"")),
            manifest("d.four", "four", Some("group = \"one\"")),
        ];
        assert_eq!(
            labels(&listed(tools.iter(), &sc_config::Providers::All)),
            [
                ("a.one", "one"),
                ("b.two", "b.two"),
                ("c.three", "three"),
                ("d.four", "four")
            ]
        );
    }
}
