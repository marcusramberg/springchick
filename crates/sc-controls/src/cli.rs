//! A tool's verbs from a command line. Each connects as a client, sends
//! what a key in the drawer would have, and waits on the model for how it
//! went.

use std::io::{BufRead, Write};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use sc_controls_client::{CallError, Client, Event, Model};
use sc_controls_model::protocol::{Code, Error, Found, Then, ID};
use sc_controls_model::{
    manifest, tool, ExposeSecret, Manifest, Message, Prompt, PromptKind, Scope, SecretString, Tone,
};

use crate::Fail;

/// A tool answers its first subscriber in well under this.
const FIRST: Duration = Duration::from_secs(5);
/// A verb that changes nothing has changed nothing by now.
const QUIET: Duration = Duration::from_secs(2);
/// Something in progress, such as joining a network, is given this long.
const LIMIT: Duration = Duration::from_secs(90);
/// As many rows as the omnibar ever keeps from one provider.
const ROWS: usize = 9;
/// A provider answers a query within this, or not at all.
const WINDOW: Duration = Duration::from_secs(2);

#[derive(Debug, PartialEq)]
pub(crate) enum Command {
    /// The drawer, in the terminal.
    Tui,
    List {
        json: bool,
    },
    Watch,
    Describe,
    Switch(bool),
    Verb {
        verb: String,
        row: Option<String>,
        /// The prompt's answer is a line of standard input.
        stdin: bool,
        wait: bool,
    },
    /// The rows a provider would add to the omnibar for these words.
    Search {
        words: Vec<String>,
        json: bool,
    },
    /// One of those rows, chosen.
    Pick {
        id: String,
    },
    /// A slider, set as a drag that ends at `level` would.
    Set {
        row: String,
        level: f32,
    },
}

/// `58%` or `0.58`: from 0 to 1, as a model has it.
fn level(text: &str) -> Option<f32> {
    let level = match text.strip_suffix('%') {
        Some(percent) => percent.parse::<f32>().ok()? / 100.0,
        None => text.parse().ok()?,
    };
    (level.is_finite() && (0.0..=1.0).contains(&level)).then_some(level)
}

/// What follows the tool's name.
pub(crate) fn parse(args: &[&str]) -> Option<Command> {
    let (flags, words): (Vec<&str>, Vec<&str>) = args.iter().partition(|a| a.starts_with("--"));
    let flag = |name: &str| flags.contains(&name);
    let only = |allowed: &[&str]| flags.iter().all(|f| allowed.contains(f));
    match words.as_slice() {
        [] if flags.is_empty() => Some(Command::Tui),
        [] if flag("--json") && flag("--watch") && flags.len() == 2 => Some(Command::Watch),
        ["list"] if only(&["--json"]) => Some(Command::List {
            json: flag("--json"),
        }),
        ["describe"] if flags.is_empty() => Some(Command::Describe),
        ["on"] if flags.is_empty() => Some(Command::Switch(true)),
        ["off"] if flags.is_empty() => Some(Command::Switch(false)),
        ["set", row, to] if flags.is_empty() => Some(Command::Set {
            row: row.to_string(),
            level: level(to)?,
        }),
        ["search", text @ ..] if !text.is_empty() && only(&["--json"]) => Some(Command::Search {
            words: text.iter().map(|word| word.to_string()).collect(),
            json: flag("--json"),
        }),
        ["pick", id] if flags.is_empty() => Some(Command::Pick { id: id.to_string() }),
        [verb, row @ ..] if row.len() <= 1 && only(&["--password-stdin", "--no-wait"]) => {
            Some(Command::Verb {
                verb: verb.to_string(),
                row: row.first().map(|row| row.to_string()),
                stdin: flag("--password-stdin"),
                wait: !flag("--no-wait"),
            })
        }
        _ => None,
    }
}

/// The tools installed, and whether each is there to talk to.
pub(crate) fn tools() -> Result<(), Fail> {
    let tools = manifest::manifests();
    if tools.is_empty() {
        return Err(Fail::new("no tools are installed"));
    }
    let wide = |pick: fn(&Manifest) -> usize| tools.iter().map(pick).max().unwrap_or(0);
    let (short, id) = (wide(|m| m.short().len()), wide(|m| m.id.len()));
    for tool in &tools {
        let there = match tool.socket_path().exists() {
            true => "",
            false => "  (no socket)",
        };
        println!(
            "{:short$}  {:id$}  {}{there}",
            tool.short(),
            tool.id,
            tool.name
        );
    }
    Ok(())
}

fn find(name: &str) -> Result<Manifest, Fail> {
    let tools = manifest::manifests();
    let known: Vec<&str> = tools.iter().map(Manifest::short).collect();
    let none = || match known.is_empty() {
        true => Fail::usage(format!("no tool {name}: none are installed")),
        false => Fail::usage(format!("no tool {name}: there is {}", known.join(", "))),
    };
    tools.iter().find(|m| m.is(name)).cloned().ok_or_else(none)
}

/// A connection to the tool, and the model it last sent.
struct Session {
    name: String,
    tool: Client,
    events: Receiver<Event>,
    model: Option<Model>,
}

impl Session {
    fn open(manifest: &Manifest) -> Result<Self, Fail> {
        let name = manifest.name.clone();
        let (send, events) = mpsc::channel();
        let connected = sc_controls_client::connect(&manifest.socket_path(), move |event| {
            let _ = send.send(event);
        });
        let tool = connected.map_err(|e| Fail::new(format!("{name} isn't running: {e}")))?;
        let mut session = Session {
            name,
            tool,
            events,
            model: None,
        };
        session.next(Instant::now() + FIRST)?;
        // A tool may not keep its rows up while nobody looks at them: it
        // answers this once they are, with the model sent before it.
        let _ = session.tool.show(true);
        while let Ok(Event::Model(model)) = session.events.try_recv() {
            session.model = model.map(|model| *model);
        }
        Ok(session)
    }

    fn model(&self) -> Result<&Model, Fail> {
        let nothing = || Fail::new(format!("{}: nothing to control", self.name));
        let model = self.model.as_ref().ok_or_else(nothing)?;
        match &model.absent {
            Some(why) => Err(Fail::new(format!("{}: {why}", self.name))),
            None => Ok(model),
        }
    }

    /// Waits for the next model, up to `by`. False when none came.
    fn news(&mut self, by: Instant) -> Result<bool, Fail> {
        loop {
            let left = by.saturating_duration_since(Instant::now());
            match self.events.recv_timeout(left) {
                Ok(Event::Model(model)) => {
                    self.model = model.map(|model| *model);
                    return Ok(true);
                }
                Ok(Event::Gone(reason)) => {
                    return Err(Fail::new(format!("{}: {reason}", self.name)))
                }
                Ok(_) => {}
                Err(_) => return Ok(false),
            }
        }
    }

    /// Waits for the next model, which has to come by `by`.
    fn next(&mut self, by: Instant) -> Result<(), Fail> {
        match self.news(by)? {
            true => Ok(()),
            false => Err(Fail::new("timed out")),
        }
    }

    fn tell(&self, message: Message) -> Result<(), Fail> {
        self.tool.tell(message).map_err(|e| match e {
            CallError::Tool(error) => Fail::new(error.message),
            CallError::Gone => Fail::new(format!("{} has gone", self.name)),
        })
    }
}

/// What the status line says, when it says something failed.
fn failed(model: &Model) -> Option<&str> {
    let status = model.status.as_ref()?;
    (status.tone == Some(Tone::Failed)).then_some(status.text.as_str())
}

pub(crate) fn run(tool: &str, command: Command) -> Result<(), Fail> {
    let manifest = find(tool)?;
    let command = own_verbs(command, manifest.search.is_some())?;
    if command == Command::Tui {
        return crate::tui::run(&manifest.name, &manifest.socket_path());
    }
    match &command {
        Command::Search { words, json } => return search(&manifest, &words.join(" "), *json),
        Command::Pick { id } => return choose(&manifest, id),
        _ => {}
    }
    let mut session = Session::open(&manifest)?;
    match command {
        Command::Tui | Command::Search { .. } | Command::Pick { .. } => {}
        Command::List { json: true } => println!("{}", json(&session.model)),
        Command::List { json: false } => print!("{}", list(session.model()?)),
        Command::Watch => loop {
            let mut out = std::io::stdout().lock();
            let written = writeln!(out, "{}", json(&session.model)).and_then(|_| out.flush());
            if written.is_err() {
                return Ok(());
            }
            drop(out);
            session.next(Instant::now() + Duration::from_secs(u32::MAX.into()))?;
        },
        Command::Describe => {
            let described = session.tool.describe();
            let described = described.map_err(|e| Fail::new(e.to_string()))?;
            let pretty = serde_json::to_string_pretty(&described);
            println!("{}", pretty.unwrap_or_default());
        }
        Command::Switch(on) => {
            let is = |m: &Model| m.switch.as_ref().is_some_and(|s| s.on) == on;
            let model = session.model()?;
            if model.switch.is_none() {
                return Err(Fail::new(format!("{} has no switch", session.name)));
            }
            if !is(model) {
                // The key that flips the switch, in every drawer with one.
                let flips = |v: &&sc_controls_model::Verb| v.scope == Scope::Drawer && v.key == "t";
                let verb = model.verbs.iter().find(flips).map(|v| v.id.clone());
                let verb = verb.ok_or(Fail::new("the switch can't be flipped from here"))?;
                session.tell(Message::Act { row: None, verb })?;
                let by = Instant::now() + LIMIT;
                loop {
                    session.next(by)?;
                    let model = session.model()?;
                    if let Some(text) = failed(model) {
                        return Err(Fail::new(text));
                    }
                    if is(model) {
                        break;
                    }
                }
            }
        }
        Command::Verb {
            verb,
            row,
            stdin,
            wait,
        } => act(&mut session, &verb, row, stdin, wait)?,
        Command::Set { row, level } => {
            let model = session.model()?;
            let slider = model
                .row(&row)
                .or_else(|| model.rows().find(|r| r.name == row))
                .ok_or_else(|| Fail::new(format!("{row} is not listed")))?;
            if !slider.is_slider() {
                return Err(Fail::new(format!("{row} is not a slider")));
            }
            let row = slider.id.clone();
            session.tell(Message::Set { row, level })?;
        }
    }
    Ok(())
}

/// `search` and `pick` are a provider's commands only for a tool that
/// searches: for any other, a verb by that name is the tool's own.
fn own_verbs(command: Command, searches: bool) -> Result<Command, Fail> {
    let verb = |verb: &str, row: String| Command::Verb {
        verb: verb.into(),
        row: Some(row),
        stdin: false,
        wait: true,
    };
    match command {
        Command::Pick { id } if !searches => Ok(verb("pick", id)),
        Command::Search {
            mut words,
            json: false,
        } if !searches && words.len() == 1 => Ok(verb("search", words.remove(0))),
        Command::Search { .. } if !searches => Err(Fail::usage(crate::HELP)),
        command => Ok(command),
    }
}

/// A connection to a provider, which is not asked for a model: it need not
/// have one.
fn provider(manifest: &Manifest) -> Result<(Client, Receiver<Event>), Fail> {
    let name = &manifest.name;
    let (send, events) = mpsc::channel();
    let connected = sc_controls_client::connect(&manifest.socket_path(), move |event| {
        let _ = send.send(event);
    });
    let client = connected.map_err(|e| Fail::new(format!("{name} isn't running: {e}")))?;
    Ok((client, events))
}

/// Why a provider would not take a call.
fn refusal(name: &str, error: Error) -> Fail {
    match error.code {
        Code::MethodNotFound => Fail::new(format!("{name} doesn't answer searches")),
        _ => Fail::new(error.message),
    }
}

/// The rows a provider has for `text`: the last lot it sends within the
/// window.
fn search(manifest: &Manifest, text: &str, json: bool) -> Result<(), Fail> {
    let (client, events) = provider(manifest)?;
    client.query(1, text, ROWS);
    let by = Instant::now() + WINDOW;
    let mut rows = Vec::new();
    loop {
        let left = by.saturating_duration_since(Instant::now());
        match events.recv_timeout(left) {
            Ok(Event::Results {
                seq: 1,
                rows: lot,
                more,
            }) => {
                rows = lot;
                if !more {
                    break;
                }
            }
            Ok(Event::Refused { error, .. }) => return Err(refusal(&manifest.name, error)),
            Ok(Event::Gone(reason)) => {
                return Err(Fail::new(format!("{}: {reason}", manifest.name)))
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    rows.truncate(ROWS);
    match json {
        true => println!("{}", serde_json::to_string(&rows).unwrap_or("[]".into())),
        false => print!("{}", found(&rows)),
    }
    Ok(())
}

/// A row of a provider's, chosen.
fn choose(manifest: &Manifest, id: &str) -> Result<(), Fail> {
    let (client, events) = provider(manifest)?;
    client.pick(id, "");
    let by = Instant::now() + FIRST;
    loop {
        let left = by.saturating_duration_since(Instant::now());
        match events.recv_timeout(left) {
            Ok(Event::Picked(Ok(None))) => return Ok(()),
            Ok(Event::Picked(Ok(Some(Then::Drawer)))) => {
                println!("then: drawer");
                return Ok(());
            }
            Ok(Event::Picked(Err(error))) => return Err(refusal(&manifest.name, error)),
            Ok(Event::Gone(reason)) => {
                return Err(Fail::new(format!("{}: {reason}", manifest.name)))
            }
            Ok(_) => {}
            Err(_) => return Err(Fail::new(format!("{} didn't answer", manifest.name))),
        }
    }
}

/// A provider's rows a line each: id, name and what is worth knowing, with
/// nothing in them a terminal would act on.
fn found(rows: &[Found]) -> String {
    let rows: Vec<(String, String, String)> = rows
        .iter()
        .map(|row| {
            let meta = row.meta.as_deref().unwrap_or("");
            let (id, name) = (tool::clean(&row.id, ID), tool::clean(&row.name, 80));
            (id, name, tool::clean(meta, 60))
        })
        .collect();
    let wide =
        |pick: fn(&(String, String, String)) -> usize| rows.iter().map(pick).max().unwrap_or(0);
    let id = wide(|r| r.0.chars().count());
    let name = wide(|r| r.1.chars().count());
    let mut out = String::new();
    for (row_id, row_name, meta) in &rows {
        out += format!("{row_id:id$}  {row_name:name$}  {meta}").trim_end();
        out += "\n";
    }
    out
}

/// One of the model's verbs, as its key in the drawer would do it.
fn act(
    session: &mut Session,
    verb: &str,
    row: Option<String>,
    stdin: bool,
    wait: bool,
) -> Result<(), Fail> {
    let model = session.model()?;
    let known: Vec<&str> = model.verbs.iter().map(|v| v.id.as_str()).collect();
    let scope = model.verb(verb).map(|v| v.scope).ok_or_else(|| {
        Fail::usage(format!(
            "{} has no verb {verb}: there is {}",
            session.name,
            known.join(", ")
        ))
    })?;
    let row = match scope {
        Scope::Drawer if row.is_some() => return Err(Fail::usage(format!("{verb} takes no row"))),
        Scope::Drawer => None,
        Scope::Row => Some(pick(model, verb, row.as_deref())?),
    };
    // What a shell does itself, a command line does by saying it: the
    // address to copy, the link to open.
    if model.verb(verb).is_some_and(|v| v.shell.is_some()) {
        let value = row.as_ref().and_then(|id| model.row(id)?.values.get(verb));
        let value = value.ok_or(Fail::new(format!("nothing to {verb}")))?;
        println!("{value}");
        return Ok(());
    }
    let message = || Message::Act {
        row: row.clone(),
        verb: verb.to_string(),
    };
    session.tell(message())?;
    if !wait {
        return Ok(());
    }

    let ours = |about: &str| row.as_deref().is_none_or(|row| row == about);
    let mut confirmed = false;
    // The question last answered: the model may not have caught up yet.
    let mut answered: Option<Prompt> = None;
    let mut by = Instant::now() + QUIET;
    loop {
        if !session.news(by)? {
            // No news since it was asked, and nothing asked back: there
            // was nothing to wait for.
            let idle = answered.is_none() && !confirmed && !in_progress(session);
            return match idle {
                true => Ok(()),
                false => Err(Fail::new("timed out")),
            };
        }
        let model = session.model()?;
        if let Some(text) = failed(model) {
            return Err(Fail::new(text));
        }
        let confirm = model
            .confirm
            .as_ref()
            .filter(|c| c.verb == verb && ours(&c.row));
        if confirm.is_some() && !confirmed {
            // Asked for by name on a command line, it isn't asked twice.
            confirmed = true;
            session.tell(message())?;
            by = Instant::now() + LIMIT;
            continue;
        }
        let prompt = model.prompt.clone().filter(|p| ours(&p.row));
        if let Some(prompt) = prompt.filter(|p| answered.as_ref() != Some(p)) {
            // A code to type on the other device is only to be read: said
            // again only as more of it is typed.
            if prompt.kind == PromptKind::Show {
                println!("{}", shown(&prompt));
                answered = Some(prompt);
                by = Instant::now() + LIMIT;
                continue;
            }
            if prompt.kind == PromptKind::Compare {
                let row = prompt.row.clone();
                match yes(&prompt, stdin)? {
                    true => session.tell(Message::Answer {
                        row,
                        text: SecretString::from(String::new()),
                    })?,
                    false => {
                        session.tell(Message::Cancel { row })?;
                        return Err(Fail::new("not paired: the answer was no"));
                    }
                }
                answered = Some(prompt);
                by = Instant::now() + LIMIT;
                continue;
            }
            let text = match (stdin, &answered) {
                // Standard input had one answer, and it didn't do.
                (true, Some(_)) => {
                    let error = prompt.error.unwrap_or("the answer wasn't taken".into());
                    session.tell(Message::Cancel { row: prompt.row })?;
                    return Err(Fail::new(error));
                }
                (true, None) => from_stdin()?,
                (false, _) => from_tty(&prompt)?,
            };
            let row = prompt.row.clone();
            session.tell(Message::Answer { row, text })?;
            answered = Some(prompt);
            by = Instant::now() + LIMIT;
            continue;
        }
        if model.prompt.as_ref().is_some_and(|p| ours(&p.row)) || in_progress(session) {
            by = Instant::now() + LIMIT;
            continue;
        }
        if let Some(status) = &session.model()?.status {
            println!("{}", status.text);
        }
        return Ok(());
    }
}

/// The id of the row a verb is meant for, named by its id or its name.
fn pick(model: &Model, verb: &str, named: Option<&str>) -> Result<String, Fail> {
    let takes = |row: &&sc_controls_model::Row| row.verbs.iter().any(|v| v == verb);
    let named = named.ok_or_else(|| Fail::usage(format!("{verb} what? It takes a row")))?;
    if let Some(found) = model.row(named) {
        if takes(&found) {
            return Ok(found.id.clone());
        }
    }
    let by_name = || model.rows().filter(|row| row.name == named);
    let mut takers = by_name().filter(takes);
    match (takers.next(), takers.next()) {
        (Some(only), None) => Ok(only.id.clone()),
        (Some(_), Some(_)) => Err(Fail::new(format!(
            "more than one row is called {named}: use its id, from list --json"
        ))),
        (None, _) => match model.row(named).or_else(|| by_name().next()) {
            None => Err(Fail::new(format!("{named} is not listed"))),
            Some(found) => {
                let can = match found.verbs.is_empty() {
                    true => "nothing can be done with it from here".to_string(),
                    false => format!("it takes {}", found.verbs.join(", ")),
                };
                Err(Fail::new(format!("{named} doesn't take {verb}: {can}")))
            }
        },
    }
}

fn in_progress(session: &Session) -> bool {
    let status = session.model.as_ref().and_then(|m| m.status.as_ref());
    status.is_some_and(|s| s.tone == Some(Tone::Progress))
}

/// One line of standard input. A password is never an argument, where `ps`
/// shows it to everyone.
fn from_stdin() -> Result<SecretString, Fail> {
    let mut line = String::new();
    let read = std::io::stdin().lock().read_line(&mut line);
    read.map_err(|_| Fail::new("no answer on standard input"))?;
    let answer = line.trim_end_matches(['\n', '\r']).to_string();
    Ok(SecretString::from(answer))
}

/// A prompt that is only read: its code, and how much of it has been typed.
fn shown(prompt: &Prompt) -> String {
    let code = prompt.code.as_deref().unwrap_or("");
    let digits = code.chars().filter(char::is_ascii_alphanumeric).count();
    match prompt.entered {
        Some(entered) if entered > 0 => {
            format!("{} {code}  ({entered} of {digits} typed)", prompt.label)
        }
        _ => format!("{} {code}", prompt.label),
    }
}

/// The answer to a comparison, y or yes. Never taken for granted.
fn yes(prompt: &Prompt, stdin: bool) -> Result<bool, Fail> {
    let code = prompt
        .code
        .as_deref()
        .map_or(String::new(), |c| format!(" {c}"));
    let ask = format!("{}{code} [y/n] ", prompt.label);
    let line = match stdin {
        true => {
            println!("{ask}");
            from_stdin()?
        }
        false => {
            let tty = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open("/dev/tty");
            let mut tty = tty.map_err(|_| Fail::new("no terminal to ask on"))?;
            tty.write_all(ask.as_bytes())
                .map_err(|_| Fail::new("no terminal to ask on"))?;
            let mut line = String::new();
            std::io::BufReader::new(tty)
                .read_line(&mut line)
                .map_err(|_| Fail::new("no answer"))?;
            SecretString::from(line)
        }
    };
    let answer = line.expose_secret().trim().to_lowercase();
    Ok(answer == "y" || answer == "yes")
}

fn from_tty(prompt: &Prompt) -> Result<SecretString, Fail> {
    let ask = match &prompt.error {
        Some(error) => format!("{error}\n{}: ", prompt.label),
        None => format!("{}: ", prompt.label),
    };
    let answer = rpassword::prompt_password(ask);
    let answer = answer.map_err(|_| Fail::new("no terminal to ask on; use --password-stdin"))?;
    Ok(SecretString::from(answer))
}

fn json(model: &Option<Model>) -> String {
    serde_json::to_string(model).unwrap_or("null".into())
}

/// The rows as the drawer has them, each section under its heading.
fn list(model: &Model) -> String {
    // A series has no small print of its own: when it starts stands in.
    let small = |row: &sc_controls_model::Row| match (&row.sub, row.series.is_empty()) {
        (Some(sub), _) => sub.clone(),
        (None, false) => sc_controls_shell::Chart::new(&row.series).since,
        (None, true) => String::new(),
    };
    let wide =
        |pick: &dyn Fn(&sc_controls_model::Row) -> usize| model.rows().map(pick).max().unwrap_or(0);
    let name = wide(&|r| r.name.chars().count());
    let sub = wide(&|r| small(r).chars().count());
    let mut out = String::new();
    for section in &model.sections {
        if let Some(title) = &section.title {
            let count = section.count.as_deref();
            let count = count.map_or(String::new(), |c| format!(" {c}"));
            out += &format!("{title}{count}\n");
        }
        for row in &section.rows {
            let mark = if row.mark { "●" } else { " " };
            let choice = row.choice.as_ref().map(|c| c.shown());
            let line = format!(
                "{mark} {:name$}  {:sub$}  {}",
                row.name,
                small(row),
                choice.or(row.trailing.as_deref()).unwrap_or(""),
            );
            out += line.trim_end();
            out += "\n";
        }
    }
    if let Some(status) = model.status.as_ref().filter(|_| model.sections.is_empty()) {
        out += &format!("{}\n", status.text);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verb(verb: &str, row: Option<&str>) -> Command {
        Command::Verb {
            verb: verb.into(),
            row: row.map(Into::into),
            stdin: false,
            wait: true,
        }
    }

    #[test]
    fn a_code_to_type_elsewhere_is_printed_with_how_far_it_has_got() {
        let mut prompt = Prompt {
            row: "D4:3F:EB:62:19:3A".into(),
            kind: PromptKind::Show,
            label: "Type this on Keychron K8, then press Enter.".into(),
            code: Some("291 604".into()),
            entered: Some(0),
            ..Prompt::default()
        };
        assert_eq!(
            shown(&prompt),
            "Type this on Keychron K8, then press Enter. 291 604"
        );
        prompt.entered = Some(4);
        assert_eq!(
            shown(&prompt),
            "Type this on Keychron K8, then press Enter. 291 604  (4 of 6 typed)"
        );
    }

    #[test]
    fn what_follows_the_tool_s_name_is_a_command() {
        assert_eq!(parse(&[]), Some(Command::Tui));
        assert_eq!(parse(&["list"]), Some(Command::List { json: false }));
        assert_eq!(
            parse(&["list", "--json"]),
            Some(Command::List { json: true })
        );
        assert_eq!(parse(&["--json", "--watch"]), Some(Command::Watch));
        assert_eq!(parse(&["--watch", "--json"]), Some(Command::Watch));
        assert_eq!(parse(&["describe"]), Some(Command::Describe));
        assert_eq!(parse(&["on"]), Some(Command::Switch(true)));
        assert_eq!(parse(&["off"]), Some(Command::Switch(false)));
        // Anything else is one of the tool's own verbs, with a row or not.
        assert_eq!(parse(&["scan"]), Some(verb("scan", None)));
        assert_eq!(
            parse(&["connect", "fjordnett"]),
            Some(verb("connect", Some("fjordnett")))
        );
        assert_eq!(
            parse(&["connect", "--password-stdin", "fjordnett", "--no-wait"]),
            Some(Command::Verb {
                verb: "connect".into(),
                row: Some("fjordnett".into()),
                stdin: true,
                wait: false,
            })
        );
        let set = |level| {
            Some(Command::Set {
                row: "volume".into(),
                level,
            })
        };
        assert_eq!(parse(&["set", "volume", "50%"]), set(0.5));
        assert_eq!(parse(&["set", "volume", "0.25"]), set(0.25));
        assert_eq!(parse(&["set", "volume", "120%"]), None);
        assert_eq!(parse(&["set", "volume", "loud"]), None);
        // A provider's commands, for a tool that is one.
        let search = |words: &[&str], json| {
            Some(Command::Search {
                words: words.iter().map(|word| word.to_string()).collect(),
                json,
            })
        };
        assert_eq!(parse(&["search", "hello"]), search(&["hello"], false));
        assert_eq!(
            parse(&["search", "hello", "world", "--json"]),
            search(&["hello", "world"], true)
        );
        assert_eq!(parse(&["search"]), Some(verb("search", None)));
        assert_eq!(
            parse(&["pick", "x"]),
            Some(Command::Pick { id: "x".into() })
        );
        assert_eq!(
            parse(&["pick", "x", "--no-wait"]),
            Some(Command::Verb {
                verb: "pick".into(),
                row: Some("x".into()),
                stdin: false,
                wait: false,
            })
        );
        // With a row and no level, `set` is a verb like any other.
        assert_eq!(parse(&["set", "volume"]), Some(verb("set", Some("volume"))));
    }

    #[test]
    fn a_tool_that_does_not_search_keeps_search_and_pick_as_verbs() {
        let pick = || Command::Pick {
            id: "coffee".into(),
        };
        let search = |words: &[&str], json| Command::Search {
            words: words.iter().map(|word| word.to_string()).collect(),
            json,
        };
        assert!(matches!(own_verbs(pick(), true), Ok(Command::Pick { .. })));
        assert_eq!(
            own_verbs(pick(), false).ok(),
            Some(verb("pick", Some("coffee")))
        );
        assert_eq!(
            own_verbs(search(&["tea"], false), false).ok(),
            Some(verb("search", Some("tea")))
        );
        // A row's name may have a space in it.
        assert_eq!(
            own_verbs(search(&["earl grey"], false), false).ok(),
            Some(verb("search", Some("earl grey")))
        );
        assert!(own_verbs(search(&["a", "b"], false), false).is_err());
        assert!(own_verbs(search(&["a"], true), false).is_err());
        assert!(own_verbs(search(&["a", "b"], true), true).is_ok());
    }

    #[test]
    fn found_rows_are_a_line_each_in_columns_without_control_characters() {
        let row = |id: &str, name: &str, meta: Option<&str>| Found {
            id: id.into(),
            name: name.into(),
            meta: meta.map(Into::into),
            verb: None,
            note: None,
            confirm: false,
        };
        let rows = [
            row("a", "Install Firefox", Some("nixpkgs · 133.0")),
            row("pkg:long", "Fox\x1b[31m", None),
        ];
        assert_eq!(
            found(&rows),
            "a         Install Firefox  nixpkgs · 133.0\npkg:long  Fox[31m\n"
        );
        assert_eq!(found(&[]), "");
    }

    #[test]
    fn a_password_is_never_an_argument() {
        assert_eq!(parse(&["connect", "fjordnett", "hunter2-hunter2"]), None);
        assert_eq!(parse(&["connect", "fjordnett", "--password=hunter2"]), None);
        assert_eq!(parse(&["--json"]), None);
        assert_eq!(parse(&["--watch"]), None);
        assert_eq!(parse(&["list", "--watch"]), None);
    }
}
