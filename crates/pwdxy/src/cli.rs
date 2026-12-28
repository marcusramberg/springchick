use std::io::{BufRead, IsTerminal, Write};
use std::sync::mpsc;

use pwdxy::{agent, because};
use unicode_width::UnicodeWidthStr;
use webxy_vault::names::{seen, visible};
use webxy_vault::pwdxy::{Deed, Entry, Field, Fields, Said, Told, Want};
use webxy_vault::secret::Secret;

pub const HELP: &str = "\
usage: pwdxy                               the logins, in the terminal
       pwdxy list [SEARCH] [--json]        their names, without passwords
       pwdxy copy LOGIN [--code | --username]
       pwdxy show LOGIN [--code | --username]
       pwdxy add NAME [--username NAME] [--site ADDRESS] [--generate]
       pwdxy change LOGIN [--name NAME] [--username NAME] [--site ADDRESS]
                          [--password | --generate]
       pwdxy delete LOGIN                  into the vault's recycle bin
       pwdxy lock

LOGIN is a login's whole name, or its id from pwdxy list --json.

springchick's Vault drawer asks for a finger each time, or for the vault
password. A new password is read from standard input, or made up with
--generate. It is never an argument, where other programs could read it.";

#[derive(Debug, PartialEq)]
pub enum Args {
    Help,
    Tui,
    Command(Command),
}

#[derive(Debug, PartialEq)]
pub enum Command {
    List {
        search: String,
        json: bool,
    },
    Lock,
    /// `reads` a new password from standard input first.
    Do {
        want: Want,
        reads: bool,
    },
}

pub fn args(given: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut given = given.peekable();
    let Some(verb) = given.next() else {
        return Ok(Args::Tui);
    };
    let (mut names, mut flags) = (Vec::new(), Vec::new());
    let mut fields = Fields::default();
    let mut only_names = false;
    while let Some(arg) = given.next() {
        if only_names || !arg.starts_with('-') {
            names.push(arg);
            continue;
        }
        let mut value = || given.next().ok_or(format!("{arg} is missing its value"));
        match arg.as_str() {
            "--" => only_names = true,
            "--help" | "-h" => return Ok(Args::Help),
            "--name" => fields.title = Some(value()?),
            "--username" if matches!(verb.as_str(), "add" | "change") => {
                fields.name = Some(value()?);
            }
            "--site" => fields.site = Some(value()?),
            _ => flags.push(arg),
        }
    }
    let mut flag = |name: &str| {
        let before = flags.len();
        flags.retain(|flag| flag != name);
        flags.len() != before
    };
    let changes = verb == "change";
    let takes_fields = changes || verb == "add";
    if !takes_fields && fields != Fields::default() || !changes && fields.title.is_some() {
        return Err(format!("{verb} takes no such option"));
    }

    let command = match verb.as_str() {
        "help" | "--help" | "-h" => return Ok(Args::Help),
        "list" => Command::List {
            json: flag("--json"),
            search: std::mem::take(&mut names).join(" "),
        },
        "lock" => Command::Lock,
        "copy" | "show" => {
            let field = match (flag("--code"), flag("--username")) {
                (true, true) => return Err("--code or --username, not both".into()),
                (true, _) => Field::Code,
                (_, true) => Field::Username,
                _ => Field::Password,
            };
            let deed = match verb.as_str() {
                "copy" => Deed::Copy(field),
                _ => Deed::Show(field),
            };
            to(&verb, &mut names, deed)?
        }
        "delete" => to(&verb, &mut names, Deed::Delete)?,
        "add" => {
            fields.generate = flag("--generate");
            fields.title = Some(one(&verb, &mut names)?);
            Command::Do {
                reads: !fields.generate,
                want: Want::Add(fields),
            }
        }
        "change" => {
            fields.generate = flag("--generate");
            let reads = flag("--password");
            if reads && fields.generate {
                return Err("--password or --generate, not both".into());
            }
            if !reads && fields == Fields::default() {
                return Err(
                    "change what? --name, --username, --site, --password or --generate".into(),
                );
            }
            let mut command = to(&verb, &mut names, Deed::Change(fields))?;
            if let Command::Do { reads: r, .. } = &mut command {
                *r = reads;
            }
            command
        }
        _ => return Err(format!("{verb} is not a command")),
    };
    if let Some(flag) = flags.first() {
        return Err(match flag.starts_with("--password") {
            true => "a password is read from standard input, never from an argument".into(),
            false => format!("{flag} is not an option of {verb}"),
        });
    }
    match names.is_empty() {
        true => Ok(Args::Command(command)),
        false => Err(too_many(&verb)),
    }
}

fn too_many(verb: &str) -> String {
    format!("{verb} takes one login. Put its name in quotes if it has spaces")
}

fn one(verb: &str, names: &mut Vec<String>) -> Result<String, String> {
    let name = names.pop().filter(|name| !name.is_empty());
    let name = name.ok_or(format!("{verb} what? It takes a login's name"))?;
    match names.is_empty() {
        true => Ok(name),
        false => Err(too_many(verb)),
    }
}

fn to(verb: &str, names: &mut Vec<String>, deed: Deed) -> Result<Command, String> {
    let entry = one(verb, names)?;
    Ok(Command::Do {
        want: Want::To { entry, deed },
        reads: false,
    })
}

/// In `sgr` where someone sees it, plain in a file.
fn say(text: &str, sgr: &str) {
    let mut err = std::io::stderr().lock();
    let _ = match err.is_terminal() {
        true => writeln!(err, "\x1b[{sgr}m{text}\x1b[0m"),
        false => writeln!(err, "{text}"),
    };
}

pub fn complain(text: &str) {
    say(text, "31");
}

fn new_password() -> Result<Secret, String> {
    let stdin = std::io::stdin();
    let text = match stdin.is_terminal() {
        true => rpassword::prompt_password("the login's new password: ").map(|t| Secret::new(&t)),
        false => {
            let mut line = String::new();
            let read = stdin.lock().read_line(&mut line);
            read.map(|_| {
                let text = Secret::new(line.trim_end_matches(['\r', '\n']));
                line.replace_range(.., "");
                text
            })
        }
    };
    text.ok()
        .filter(|text| !text.expose().is_empty())
        .ok_or("no password came on standard input. Give one there, or use --generate".into())
}

/// How it went, and how it is said when it did not.
fn words(want: &Want) -> (&'static str, &'static str) {
    match want {
        Want::Add(_) => ("added", "not added"),
        Want::To { deed, .. } => match deed {
            Deed::Show(_) => ("", "not shown"),
            Deed::Copy(_) => ("copied", "not copied"),
            Deed::Change(_) => ("changed", "not changed"),
            Deed::Delete => ("deleted, it is in the vault's recycle bin", "not deleted"),
        },
        Want::List | Want::Open | Want::Generate => ("", "not listed"),
    }
}

pub fn run(command: Command) -> Result<(), String> {
    let (want, list) = match command {
        Command::Lock => (None, None),
        Command::List { search, json } => (Some(Want::List), Some((search, json))),
        Command::Do { mut want, reads } => {
            if let (
                true,
                Want::Add(fields)
                | Want::To {
                    deed: Deed::Change(fields),
                    ..
                },
            ) = (reads, &mut want)
            {
                fields.password = Some(new_password()?);
            }
            (Some(want), None)
        }
    };
    let (tx, told) = mpsc::channel();
    let agent = agent::connect(move |news| {
        let _ = tx.send(news);
    })?;
    let Some(want) = want else {
        agent.say(&Said::Lock);
        println!("locked");
        return Ok(());
    };
    let (done, not) = words(&want);
    agent.say(&Said::Want(want));
    let mut asking = None;
    for told in told {
        match told.ok_or(format!("{not}: {}", agent::GONE))? {
            Told::Asking { password } if asking != Some(password) => {
                asking = Some(password);
                let says = match password {
                    true => "type the vault password in the Vault drawer",
                    false => "touch the sensor: the Vault drawer asks",
                };
                say(says, "2");
            }
            Told::Failed { said } => return Err(format!("{not}: {}", because(&said))),
            Told::Entries(entries) => {
                let (search, json) = list.unwrap_or_default();
                return print(&listed(&entries, &search, json)?);
            }
            Told::Given { text, .. } => {
                return print(shown(&text, std::io::stdout().is_terminal()).expose());
            }
            Told::Copied { clears } => {
                match clears {
                    Some(clears) => println!("{done}, the clipboard clears in {clears} s"),
                    None => println!("{done}"),
                }
                return Ok(());
            }
            Told::Done => {
                println!("{done}");
                return Ok(());
            }
            // Only what was asked ends this.
            _ => {}
        }
    }
    Ok(())
}

/// A site may have chosen it, and a terminal obeys what it is sent.
fn shown(text: &Secret, terminal: bool) -> Secret {
    if !terminal {
        return text.clone();
    }
    let seen: String = text.expose().chars().map(seen).collect();
    Secret::new(&format!("{seen}\n"))
}

fn print(text: &str) -> Result<(), String> {
    let mut out = std::io::stdout().lock();
    out.write_all(text.as_bytes())
        .and_then(|()| out.flush())
        .map_err(|e| format!("standard output: {e}"))
}

fn listed(entries: &[Entry], search: &str, json: bool) -> Result<String, String> {
    let found: Vec<&Entry> = entries.iter().filter(|e| e.matches(search)).collect();
    if json {
        let json = serde_json::to_string_pretty(&found).map_err(|e| e.to_string())?;
        return Ok(format!("{json}\n"));
    }
    if found.is_empty() {
        return Err("no login matches".into());
    }
    let rows: Vec<[String; 3]> = found
        .iter()
        .map(|e| [visible(&e.title), visible(&e.name), e.kinds()])
        .collect();
    let widest = |column: usize| rows.iter().map(|r| r[column].width()).max().unwrap_or(0);
    let (title, name) = (widest(0), widest(1));
    let pad = |text: &str, to: usize| " ".repeat(to - text.width());
    let line = |[t, n, kinds]: &[String; 3]| {
        let line = format!("{t}{}  {n}{}  {kinds}", pad(t, title), pad(n, name));
        format!("{}\n", line.trim_end())
    };
    Ok(rows.iter().map(line).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(line: &[&str]) -> Result<Args, String> {
        args(line.iter().map(|arg| (*arg).to_owned()))
    }

    fn want(line: &[&str]) -> (Want, bool) {
        match parsed(line) {
            Ok(Args::Command(Command::Do { want, reads })) => (want, reads),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_password_cannot_drive_the_terminal_and_reaches_a_program_as_it_is() {
        let text = Secret::new("a\u{1b}]52;c;eA==\u{7}b");
        assert_eq!(
            shown(&text, true).expose(),
            "a\u{fffd}]52;c;eA==\u{fffd}b\n"
        );
        assert_eq!(shown(&text, false), text);
    }

    #[test]
    fn a_command_says_what_to_do_to_which_login() {
        let to = |entry: &str, deed| {
            let entry = entry.into();
            (Want::To { entry, deed }, false)
        };
        assert_eq!(parsed(&[]), Ok(Args::Tui));
        assert_eq!(
            want(&["copy", "Havn Forge"]),
            to("Havn Forge", Deed::Copy(Field::Password))
        );
        assert_eq!(
            want(&["show", "--code", "router"]),
            to("router", Deed::Show(Field::Code))
        );
        assert_eq!(
            want(&["copy", "--username", "--", "-x"]),
            to("-x", Deed::Copy(Field::Username))
        );
        assert_eq!(want(&["delete", "router"]), to("router", Deed::Delete));
        let (added, reads) = want(&["add", "Router", "--username", "admin"]);
        let fields = Fields {
            title: Some("Router".into()),
            name: Some("admin".into()),
            ..Fields::default()
        };
        assert_eq!((added, reads), (Want::Add(fields), true));
        let (_, reads) = want(&["change", "Router", "--site", "a.test"]);
        assert!(!reads);
        assert!(want(&["change", "Router", "--password"]).1);
    }

    #[test]
    fn a_password_is_never_an_argument() {
        for line in [
            &["add", "Router", "--password", "swordfish"][..],
            &["add", "Router", "--password=swordfish"],
            &["change", "Router", "--password", "swordfish"],
            &[
                "change",
                "Router",
                "--password=swordfish",
                "--site",
                "a.test",
            ],
        ] {
            let said = parsed(line).unwrap_err();
            assert!(!said.contains("swordfish"), "{said}");
        }
        let said = parsed(&["add", "Router", "--password=x"]).unwrap_err();
        assert_eq!(
            said,
            "a password is read from standard input, never from an argument"
        );
    }

    #[test]
    fn what_makes_no_sense_is_said_before_the_vault_is_asked() {
        for (line, said) in [
            (&["copy"][..], "copy what? It takes a login's name"),
            (
                &["copy", "Havn", "Forge"],
                "copy takes one login. Put its name in quotes if it has spaces",
            ),
            (&["copy", "a", "--json"], "--json is not an option of copy"),
            (&["copy", "a", "--site", "b"], "copy takes no such option"),
            (
                &["lock", "a"],
                "lock takes one login. Put its name in quotes if it has spaces",
            ),
            (&["paste", "a"], "paste is not a command"),
        ] {
            assert_eq!(parsed(line).unwrap_err(), said);
        }
        assert!(parsed(&["change", "a"])
            .unwrap_err()
            .starts_with("change what?"));
    }

    #[test]
    fn a_list_lines_up_and_a_name_cannot_drive_the_terminal() {
        let entry = |title: &str, name: &str, code| Entry {
            title: title.into(),
            name: name.into(),
            code,
            ..Entry::default()
        };
        let entries = [
            entry("Havn Forge", "ada", Some(30)),
            entry("Havn Forge, admin", "havn\x1b[2J-admin", None),
        ];
        let list = listed(&entries, "havn", false).unwrap();
        let lines: Vec<_> = list.lines().collect();
        assert_eq!(
            lines,
            [
                "Havn Forge         ada            code",
                "Havn Forge, admin  havn[2J-admin",
            ]
        );
        assert_eq!(
            listed(&entries, "router", false),
            Err("no login matches".into())
        );
        assert_eq!(listed(&entries, "router", true), Ok("[]\n".into()));
    }
}
