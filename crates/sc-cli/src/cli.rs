//! The command line, built with bpaf out of [`COMMANDS`]. bpaf also answers
//! `--help`, `--version` and the shells' completion requests.

use std::ffi::OsString;

use bpaf::{any, choice, construct, long, positional, pure, OptionParser, Parser, ShellComp};

use crate::commands::{token, Arg, Command, Group, Kind, COMMANDS};

/// What the command line asked for.
#[derive(Clone, Debug, PartialEq)]
pub enum Invocation {
    /// No subcommand: be the compositor.
    Compositor,
    /// One line for the control socket.
    Send(String),
    /// Serve MCP on stdio.
    Mcp,
}

type Tokens = Box<dyn Parser<Vec<String>>>;
type Candidates = Vec<(String, Option<String>)>;

fn plain(list: &[&str], typed: &str) -> Candidates {
    list.iter()
        .filter(|w| w.starts_with(typed))
        .map(|w| (w.to_string(), None))
        .collect()
}

/// The omnibar's name for it, where it has a row there.
fn actions(typed: &str) -> Candidates {
    sc_config::ACTIONS
        .iter()
        .filter(|a| a.name.starts_with(typed))
        .map(|a| {
            let label = (!a.label.is_empty()).then(|| a.label.to_string());
            (a.name.to_string(), label)
        })
        .collect()
}

/// The same scan the compositor's catalog comes from.
fn apps(typed: &str) -> Candidates {
    sc_catalog::scan_apps()
        .into_iter()
        .filter(|a| a.id.starts_with(typed))
        .map(|a| (a.id, Some(a.name)))
        .collect()
}

/// Asks the running compositor; empty when there is none.
fn layouts(typed: &str) -> Candidates {
    // `ACTIVE NAME|NAME|…`
    let Some(reply) = crate::wire::query("layout") else {
        return Vec::new();
    };
    let names = reply.split_once(' ').map_or("", |(_, names)| names);
    names
        .split('|')
        .enumerate()
        .map(|(i, name)| (i.to_string(), Some(name.to_string())))
        .filter(|(i, _)| i.starts_with(typed))
        .collect()
}

/// The wire tokens one argument puts on the line: none when it is left out.
fn tokens(arg: &'static Arg) -> Tokens {
    if arg.kind == Kind::Flag {
        return long(arg.name)
            .help(arg.help)
            .switch()
            .map(|on| on.then(|| arg.name.to_string()).into_iter().collect())
            .boxed();
    }
    let word = positional::<String>(arg.name).help(arg.help);
    if arg.kind == Kind::Text {
        let join = move |words: Vec<String>| match words.is_empty() {
            true => Ok(Vec::new()),
            false => token(arg, &words.join(" ")).map(|t| vec![t]),
        };
        return match arg.required {
            true => word.some("it needs a name").parse(join).boxed(),
            false => word.many().parse(join).boxed(),
        };
    }
    let word = match arg.kind {
        Kind::App => word.complete(|t| apps(t)).boxed(),
        Kind::Hint(list) | Kind::OneOf(list) => word.complete(move |t| plain(list, t)).boxed(),
        Kind::Action => word.complete(|t| actions(t)).boxed(),
        Kind::Layout => word.complete(|t| layouts(t)).boxed(),
        Kind::Path | Kind::File => word.complete_shell(ShellComp::File { mask: None }).boxed(),
        _ => word.boxed(),
    };
    let word = word.parse(move |value| token(arg, &value));
    match arg.required {
        true => word.map(|t| vec![t]).boxed(),
        false => word.optional().map(|t| t.into_iter().collect()).boxed(),
    }
}

fn command(cmd: &'static Command) -> Box<dyn Parser<Invocation>> {
    // bpaf wants flags ahead of positionals; the wire wants table order.
    let mut order: Vec<usize> = (0..cmd.args.len()).collect();
    order.sort_by_key(|&i| cmd.args[i].kind != Kind::Flag);
    let mut parts: Box<dyn Parser<Vec<(usize, Vec<String>)>>> = pure(Vec::new()).boxed();
    for i in order {
        let next = tokens(&cmd.args[i]);
        parts = construct!(parts, next)
            .map(move |(mut parts, next)| {
                parts.push((i, next));
                parts
            })
            .boxed();
    }
    parts
        .map(|mut parts| {
            parts.sort_by_key(|&(i, _)| i);
            let args = parts.into_iter().flat_map(|(_, tokens)| tokens);
            let line: Vec<String> = std::iter::once(cmd.name.to_string()).chain(args).collect();
            Invocation::Send(line.join(" "))
        })
        .to_options()
        .descr(cmd.help)
        .command(cmd.name)
        .help(cmd.help.lines().next().unwrap_or_default())
        .boxed()
}

fn group(group: Group) -> Box<dyn Parser<Invocation>> {
    let commands = COMMANDS
        .iter()
        .filter(move |c| c.group == group)
        .map(command);
    choice(commands).group_help(group.title()).boxed()
}

/// A shell's completion request under `ipc`, as the same request without it:
/// `ipc`'s verbs are the commands, bar the two that went by other names.
pub fn completing_ipc(mut words: Vec<OsString>) -> Vec<OsString> {
    let completing = words
        .first()
        .and_then(|w| w.to_str())
        .is_some_and(|w| w.starts_with("--bpaf-complete-"));
    // A lone `ipc` is still being typed.
    if completing && words.len() > 2 && words[1] == "ipc" {
        words.remove(1);
        if words.len() > 2 {
            match words[1].to_str() {
                Some("launch") => words[1] = "open".into(),
                Some("action") => words[1] = "run".into(),
                _ => {}
            }
        }
    }
    words
}

pub fn options(version: &'static str) -> OptionParser<Invocation> {
    let commands = choice(Group::ALL.map(group));
    let ipc = any::<String, _, _>("WORDS", Some)
        .help("A verb and its arguments, sent as they are")
        .some("ipc needs a verb")
        .map(|words| Invocation::Send(words.join(" ")))
        .to_options()
        .descr("Send one line over the control socket, unchecked")
        .command("ipc")
        .help("Send one line over the control socket, unchecked");
    let mcp = pure(Invocation::Mcp)
        .to_options()
        .descr("Serve these commands as MCP tools on stdio, for an agent to drive springchick")
        .command("mcp")
        .help("Serve these commands as MCP tools on stdio");
    let other = construct!([ipc, mcp]).group_help("Other ways in");
    construct!([commands, other])
        .fallback(Invocation::Compositor)
        .to_options()
        .version(version)
        .descr("springchick: a phone shell compositor")
        .header(
            "With no command it starts the compositor. A command drives the one already \
             running, over its control socket.",
        )
        .footer(
            "SPRINGCHICK_BACKEND=drm selects the DRM backend; the default is a nested winit \
             window. SPRINGCHICK_IPC_SOCK names the control socket.",
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(line: &str) -> Result<Invocation, String> {
        let words: Vec<&str> = line.split_whitespace().collect();
        options("0")
            .run_inner(words.as_slice())
            .map_err(|e| format!("{e:?}"))
    }

    fn sent(line: &str) -> String {
        match parse(line) {
            Ok(Invocation::Send(line)) => line,
            other => panic!("{line}: {other:?}"),
        }
    }

    #[test]
    fn bpaf_takes_the_table() {
        options("0").check_invariants(true);
    }

    #[test]
    fn no_command_is_the_compositor() {
        assert_eq!(parse(""), Ok(Invocation::Compositor));
        assert_eq!(parse("mcp"), Ok(Invocation::Mcp));
        assert!(parse("nonsense").is_err());
    }

    #[test]
    fn commands_become_their_wire_line() {
        assert_eq!(sent("tap 10 20"), "tap 10 20");
        assert_eq!(sent("swipe 1 2 3 4"), "swipe 1 2 3 4");
        assert_eq!(sent("swipe 1 2 3 4 500"), "swipe 1 2 3 4 500");
        assert_eq!(sent("open org.gnome.Maps"), "open org.gnome.Maps");
        assert_eq!(sent("open --new org.gnome.Maps"), "open org.gnome.Maps new");
        assert_eq!(sent("run home"), "run home");
        assert_eq!(sent("go mail and chat"), "go mail and chat");
        assert_eq!(sent("rename"), "rename");
        assert_eq!(sent("rename mail"), "rename mail");
        assert_eq!(sent("omnibar"), "omnibar");
        assert_eq!(
            sent("record start /tmp/a.h264 0.5"),
            "record start /tmp/a.h264 0.5"
        );
        assert_eq!(sent("up"), "up");
    }

    #[test]
    fn the_shell_line_in_token_s_help_hands_the_token_on_as_it_is_copied() {
        let help = options("0").run_inner(&["token", "--help"]);
        let help = help.unwrap_err().unwrap_stdout();
        let line = "XDG_ACTIVATION_TOKEN=$(springchick token | cut -d' ' -f2) APP";
        assert!(help.lines().any(|l| l == line), "{help}");
        let line = line
            .replace("springchick token", "echo ok t0k3n")
            .replace("APP", "printenv XDG_ACTIVATION_TOKEN");
        let mut shell = std::process::Command::new("sh");
        let ran = shell.args(["-c", &line]).output().unwrap();
        assert_eq!(ran.stdout, b"t0k3n\n");
    }

    #[test]
    fn arguments_are_checked_before_anything_is_sent() {
        assert!(parse("tap 10").is_err());
        assert!(parse("tap ten 20").is_err());
        assert!(parse("tap 10 20 30").is_err());
        assert!(parse("settle soon").is_err());
        assert!(parse("run nonsense").is_err());
        assert!(parse("omnibar sideways").is_err());
        assert!(parse("go").is_err());
    }

    #[test]
    fn ipc_sends_the_words_as_they_are() {
        assert_eq!(
            sent("ipc launch org.gnome.Maps new"),
            "launch org.gnome.Maps new"
        );
        assert_eq!(sent("ipc anything at all"), "anything at all");
        assert!(parse("ipc").is_err());
    }

    #[test]
    fn ipc_completes_as_the_commands_do() {
        let as_typed = |line: &str| -> Vec<OsString> {
            let words = line.split(' ').map(OsString::from).collect();
            completing_ipc(words)
        };
        let rev = "--bpaf-complete-rev=9";
        assert_eq!(
            as_typed(&format!("{rev} ipc ta")),
            as_typed(&format!("{rev} ta"))
        );
        assert_eq!(
            as_typed(&format!("{rev} ipc launch org.")),
            as_typed(&format!("{rev} open org."))
        );
        assert_eq!(
            as_typed(&format!("{rev} ipc action ")),
            as_typed(&format!("{rev} run "))
        );
        // Still typing `ipc`, or `launch`; and nothing is touched when sending.
        assert_eq!(as_typed(&format!("{rev} ipc")).len(), 2);
        assert_eq!(as_typed(&format!("{rev} ipc launch"))[1], "launch");
        assert_eq!(as_typed("ipc launch a")[0], "ipc");
    }
}
