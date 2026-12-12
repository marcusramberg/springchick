//! `controls wifi`: the drawer's verbs from a command line. Each runs the
//! tool as a shell would, sends what a key would have, and waits on the
//! model for how it went.

use std::io::{BufRead, Write};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use controls_model::{Message, Prompt, SecretString, Tone};
use controls_wifi::{Handle, Model};

use crate::Fail;

/// NetworkManager answers a read in well under this.
const FIRST: Duration = Duration::from_secs(5);
/// A verb that hasn't shown in the model by now won't.
const VERB: Duration = Duration::from_secs(20);
/// Joining a network: the handshake, an address, the connectivity check.
const JOIN: Duration = Duration::from_secs(90);

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Command {
    /// The drawer, in the terminal.
    Tui,
    List {
        json: bool,
    },
    Watch,
    Connect {
        ssid: String,
        stdin: bool,
    },
    Disconnect,
    Forget {
        ssid: String,
    },
    Scan,
    Radio(bool),
}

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
        ["connect", ssid] if only(&["--password-stdin"]) => Some(Command::Connect {
            ssid: ssid.to_string(),
            stdin: flag("--password-stdin"),
        }),
        ["disconnect"] if flags.is_empty() => Some(Command::Disconnect),
        ["forget", ssid] if flags.is_empty() => Some(Command::Forget {
            ssid: ssid.to_string(),
        }),
        ["scan"] if flags.is_empty() => Some(Command::Scan),
        ["on"] if flags.is_empty() => Some(Command::Radio(true)),
        ["off"] if flags.is_empty() => Some(Command::Radio(false)),
        _ => None,
    }
}

/// The tool running, and the model it last sent.
struct Session {
    tool: Handle,
    models: Receiver<Option<Model>>,
    model: Option<Model>,
}

impl Session {
    fn open() -> Result<Self, Fail> {
        let (send, models) = mpsc::channel();
        let tool = controls_wifi::watch(move |model| {
            let _ = send.send(model);
        });
        let model = models
            .recv_timeout(FIRST)
            .map_err(|_| Fail::new("NetworkManager didn't answer"))?;
        Ok(Session {
            tool,
            models,
            model,
        })
    }

    fn model(&self) -> Result<&Model, Fail> {
        self.model.as_ref().ok_or(Fail::new("no Wi-Fi device"))
    }

    /// Waits for the next model, up to `by`.
    fn next(&mut self, by: Instant) -> Result<(), Fail> {
        let left = by.saturating_duration_since(Instant::now());
        self.model = self
            .models
            .recv_timeout(left)
            .map_err(|_| Fail::new("timed out"))?;
        Ok(())
    }

    /// Waits until `done` says so, or the status line turns red.
    fn until(&mut self, limit: Duration, done: impl Fn(&Model) -> bool) -> Result<(), Fail> {
        let by = Instant::now() + limit;
        loop {
            let model = self.model()?;
            if let Some(text) = failed(model) {
                return Err(Fail::new(text));
            }
            if done(model) {
                return Ok(());
            }
            self.next(by)?;
        }
    }
}

/// What the status line says, when it says something failed.
fn failed(model: &Model) -> Option<&str> {
    let status = model.status.as_ref()?;
    (status.tone == Some(Tone::Failed)).then_some(status.text.as_str())
}

pub(crate) fn run(command: Command) -> Result<(), Fail> {
    if command == Command::Tui {
        return crate::tui::run(
            "no Wi-Fi device",
            controls_wifi::watch,
            |tool: &Handle, message| match message {
                Message::Act { row, verb } => tool.act(row.as_deref(), &verb),
                Message::Answer { row, text } => tool.answer(&row, text),
                Message::Cancel { row } => tool.cancel(&row),
            },
        );
    }
    let mut session = Session::open()?;
    match command {
        Command::Tui => {}
        Command::List { json: true } => println!("{}", json(&session.model)),
        Command::List { json: false } => print!("{}", list(session.model()?)),
        Command::Watch => loop {
            let mut out = std::io::stdout().lock();
            let written = writeln!(out, "{}", json(&session.model)).and_then(|_| out.flush());
            if written.is_err() {
                return Ok(());
            }
            drop(out);
            session.model = session.models.recv().map_err(|_| Fail::new("stopped"))?;
        },
        Command::Connect { ssid, stdin } => connect(&mut session, &ssid, stdin)?,
        Command::Disconnect => {
            let row = session.model()?.rows().find(|r| r.mark);
            let id = row.ok_or(Fail::new("not connected"))?.id.clone();
            session.tool.act(Some(&id), "disconnect");
            session.until(VERB, |m| !m.rows().any(|r| r.mark))?;
        }
        Command::Forget { ssid } => {
            let known = |m: &Model| {
                m.row(&ssid)
                    .is_some_and(|r| r.verbs.iter().any(|v| v == "forget"))
            };
            if !known(session.model()?) {
                return Err(Fail::new(format!("{ssid} is not a known network in range")));
            }
            // Asked for by name, it isn't asked twice.
            session.tool.act(Some(&ssid), "forget");
            session.tool.act(Some(&ssid), "forget");
            session.until(VERB, |m| !known(m))?;
        }
        Command::Scan => {
            session.model()?;
            session.tool.act(None, "scan");
            let over = |m: &Model| m.status.as_ref().is_some_and(|s| s.tone.is_none());
            session.until(VERB, over)?;
            let said = session.model()?.status.as_ref();
            println!("{}", said.map_or("", |s| s.text.as_str()));
        }
        Command::Radio(on) => {
            let is = |m: &Model| m.switch.as_ref().is_some_and(|s| s.on) == on;
            if !is(session.model()?) {
                session.tool.act(None, "radio");
                session.until(VERB, is)?;
            }
        }
    }
    Ok(())
}

fn connect(session: &mut Session, ssid: &str, stdin: bool) -> Result<(), Fail> {
    let row = session.model()?.row(ssid);
    let row = row.ok_or(Fail::new(format!("{ssid} is not in range")))?;
    if row.mark {
        return Ok(());
    }
    session.tool.act(Some(ssid), "connect");
    let by = Instant::now() + JOIN;
    // The question last answered: the model may not have caught up yet.
    let mut answered: Option<Prompt> = None;
    loop {
        let model = session.model()?;
        if let Some(text) = failed(model) {
            return Err(Fail::new(text));
        }
        if model.row(ssid).is_some_and(|r| r.mark) {
            return Ok(());
        }
        let prompt = model.prompt.clone().filter(|p| p.row == ssid);
        if let Some(prompt) = prompt.filter(|p| answered.as_ref() != Some(p)) {
            let password = match (stdin, &answered) {
                // Standard input had one password, and it didn't do.
                (true, Some(_)) => {
                    let error = prompt.error.unwrap_or("the password wasn't taken".into());
                    session.tool.cancel(ssid);
                    return Err(Fail::new(error));
                }
                (true, None) => from_stdin()?,
                (false, _) => from_tty(&prompt)?,
            };
            session.tool.answer(ssid, password);
            answered = Some(prompt);
        }
        session.next(by)?;
    }
}

/// One line of standard input. A password is never an argument, where `ps`
/// shows it to everyone.
fn from_stdin() -> Result<SecretString, Fail> {
    let mut line = String::new();
    let read = std::io::stdin().lock().read_line(&mut line);
    read.map_err(|_| Fail::new("no password on standard input"))?;
    let password = line.trim_end_matches(['\n', '\r']).to_string();
    Ok(SecretString::from(password))
}

fn from_tty(prompt: &Prompt) -> Result<SecretString, Fail> {
    let ask = match &prompt.error {
        Some(error) => format!("{error}\n{}: ", prompt.label),
        None => format!("{}: ", prompt.label),
    };
    let password = rpassword::prompt_password(ask);
    let password = password
        .map_err(|_| Fail::new("no terminal to ask for the password on; use --password-stdin"))?;
    Ok(SecretString::from(password))
}

fn json(model: &Option<Model>) -> String {
    serde_json::to_string(model).unwrap_or("null".into())
}

/// The rows as the drawer has them: a dot by the connected one, each
/// section under its heading.
fn list(model: &Model) -> String {
    let wide = |pick: fn(&controls_model::Row) -> usize| model.rows().map(pick).max().unwrap_or(0);
    let name = wide(|r| r.name.chars().count());
    let sub = wide(|r| r.sub.as_deref().unwrap_or("").chars().count());
    let mut out = String::new();
    for section in &model.sections {
        if let Some(title) = &section.title {
            let count = section
                .count
                .as_deref()
                .map_or(String::new(), |c| format!(" {c}"));
            out += &format!("{title}{count}\n");
        }
        for row in &section.rows {
            let mark = if row.mark { "●" } else { " " };
            let line = format!(
                "{mark} {:name$}  {:sub$}  {}",
                row.name,
                row.sub.as_deref().unwrap_or(""),
                row.trailing.as_deref().unwrap_or(""),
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

    #[test]
    fn reads_the_spec_s_commands() {
        assert_eq!(parse(&[]), Some(Command::Tui));
        assert_eq!(parse(&["list"]), Some(Command::List { json: false }));
        assert_eq!(
            parse(&["list", "--json"]),
            Some(Command::List { json: true })
        );
        assert_eq!(parse(&["--json", "--watch"]), Some(Command::Watch));
        assert_eq!(parse(&["--watch", "--json"]), Some(Command::Watch));
        assert_eq!(
            parse(&["connect", "fjordnett"]),
            Some(Command::Connect {
                ssid: "fjordnett".into(),
                stdin: false
            })
        );
        assert_eq!(
            parse(&["connect", "--password-stdin", "fjordnett"]),
            Some(Command::Connect {
                ssid: "fjordnett".into(),
                stdin: true
            })
        );
        assert_eq!(parse(&["disconnect"]), Some(Command::Disconnect));
        assert_eq!(
            parse(&["forget", "fjordnett"]),
            Some(Command::Forget {
                ssid: "fjordnett".into()
            })
        );
        assert_eq!(parse(&["scan"]), Some(Command::Scan));
        assert_eq!(parse(&["on"]), Some(Command::Radio(true)));
        assert_eq!(parse(&["off"]), Some(Command::Radio(false)));
    }

    #[test]
    fn takes_no_password_as_an_argument_and_nothing_it_doesn_t_know() {
        assert_eq!(parse(&["connect", "fjordnett", "hunter2-hunter2"]), None);
        assert_eq!(parse(&["connect", "fjordnett", "--password=hunter2"]), None);
        assert_eq!(parse(&["connect"]), None);
        assert_eq!(parse(&["--json"]), None);
        assert_eq!(parse(&["--watch"]), None);
        assert_eq!(parse(&["scan", "--json"]), None);
        assert_eq!(parse(&["forget"]), None);
        assert_eq!(parse(&["bluetooth"]), None);
    }
}
