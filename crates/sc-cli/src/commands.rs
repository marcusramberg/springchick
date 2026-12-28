//! Every command, once: the CLI's subcommands, their completions and the MCP
//! server's tools are all read off [`COMMANDS`]. A command's name is its verb
//! on the control socket and its arguments go out in table order, so
//! `springchick tap 10 20` and `springchick ipc tap 10 20` send the same line.

/// What an argument is: how it is checked, completed, and typed for MCP.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// Physical output pixels.
    Px,
    Float,
    Int,
    /// A desktop-entry id from the catalog.
    App,
    /// Any word; these are the ones worth offering.
    Hint(&'static [&'static str]),
    /// A name out of [`sc_config::ACTIONS`].
    Action,
    /// An xkb layout's index in the running compositor.
    Layout,
    /// Made absolute before it is sent: the compositor has another cwd.
    Path,
    OneOf(&'static [&'static str]),
    /// `--name` on the command line, the bare word on the wire.
    Flag,
    /// A path as [`Kind::Path`], the rest of the line. Last.
    File,
    /// The rest of the line, spaces and all. Last.
    Text,
}

#[derive(Clone, Copy, Debug)]
pub struct Arg {
    /// The metavar, or a flag's long name.
    pub name: &'static str,
    pub kind: Kind,
    pub required: bool,
    pub help: &'static str,
}

const fn req(name: &'static str, kind: Kind, help: &'static str) -> Arg {
    Arg {
        name,
        kind,
        required: true,
        help,
    }
}

const fn opt(name: &'static str, kind: Kind, help: &'static str) -> Arg {
    Arg {
        name,
        kind,
        required: false,
        help,
    }
}

impl Arg {
    /// Its property name in an MCP tool's input.
    pub fn key(&self) -> String {
        self.name.to_lowercase()
    }
}

/// The help's sections, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    /// What the omnibar's rows do, under the verbs it shows.
    Shell,
    Input,
    Inspect,
    Session,
}

impl Group {
    pub const ALL: [Group; 4] = [Group::Shell, Group::Input, Group::Inspect, Group::Session];

    pub fn title(self) -> &'static str {
        match self {
            Group::Shell => "Apps, windows and workspaces, as the omnibar does them",
            Group::Input => "Synthetic input",
            Group::Inspect => "Inspect",
            Group::Session => "Session",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Command {
    pub name: &'static str,
    pub group: Group,
    pub args: &'static [Arg],
    /// One line.
    pub help: &'static str,
    /// Wire lines the compositor's parser must take, for its tests.
    pub examples: &'static [&'static str],
}

pub const ORIENTATIONS: &[&str] = &["normal", "bottom-up", "left-up", "right-up", "undefined"];
pub const KEYBOARD: &[&str] = &["up", "down"];
pub const OMNIBAR_MODES: &[&str] = &["launch", "overview", "rename", "notices", "hosts", "close"];

/// Any keysym name works; these are the ones a phone has.
pub const KEYS: &[&str] = &[
    "XF86PowerOff",
    "XF86AudioRaiseVolume",
    "XF86AudioLowerVolume",
    "Super_L",
    "Escape",
    "Return",
    "Tab",
];

pub const HAPTICS: &[&str] = &[
    "button-pressed",
    "window-close",
    "message-new-instant",
    "bell-terminal",
];

const X: Arg = req("X", Kind::Px, "Physical output pixels, from the left");
const Y: Arg = req("Y", Kind::Px, "Physical output pixels, from the top");
const SWIPE: &[Arg] = &[
    req("X1", Kind::Px, "Where it starts"),
    req("Y1", Kind::Px, ""),
    req("X2", Kind::Px, "Where it ends"),
    req("Y2", Kind::Px, ""),
    opt("MS", Kind::Int, "How long it takes (200)"),
    opt("HOLD", Kind::Int, "How long it rests before it moves (0)"),
];
const TSWIPE: &[Arg] = &[
    req("X1", Kind::Px, "Where it starts"),
    req("Y1", Kind::Px, ""),
    req("X2", Kind::Px, "Where it ends"),
    req("Y2", Kind::Px, ""),
    opt("MS", Kind::Int, "How long it takes (200)"),
    opt("HOLD", Kind::Int, "How long it rests before it moves (0)"),
    opt("FINGERS", Kind::Int, "How many fingers, side by side (1)"),
];
const KEY: Arg = req(
    "KEY",
    Kind::Hint(KEYS),
    "An xkb keysym name: Tab, a, XF86PowerOff",
);

pub const COMMANDS: &[Command] = &[
    Command {
        name: "open",
        group: Group::Shell,
        args: &[
            req("APP", Kind::App, "A desktop-entry id"),
            opt("new", Kind::Flag, "Another window, even if it has one"),
        ],
        help: "Open an app as an icon tap would: raise its window, else launch it. From an agent's terminal the focus stays, and a new window opens beside it",
        examples: &["open org.gnome.Maps", "open org.gnome.Maps new"],
    },
    Command {
        name: "focus",
        group: Group::Shell,
        args: &[req("WINDOW", Kind::Int, "Its id, from `windows`")],
        help: "Bring a window to the front",
        examples: &["focus 2"],
    },
    Command {
        name: "go",
        group: Group::Shell,
        args: &[req(
            "WORKSPACE",
            Kind::Text,
            "Its name, else its number from 1",
        )],
        help: "Go to a workspace",
        examples: &["go 2", "go mail and chat"],
    },
    Command {
        name: "run",
        group: Group::Shell,
        args: &[req("ACTION", Kind::Action, "As in a config binding")],
        help: "Run a built-in action, as its key binding would",
        examples: &["run home", "run workspace-3"],
    },
    Command {
        name: "rename",
        group: Group::Shell,
        args: &[opt("NAME", Kind::Text, "Left out, it goes by its number")],
        help: "Name the current workspace",
        examples: &["rename", "rename mail and chat"],
    },
    Command {
        name: "omnibar",
        group: Group::Shell,
        args: &[opt(
            "MODE",
            Kind::OneOf(OMNIBAR_MODES),
            "launch (the default), overview, rename, notices, hosts, or close",
        )],
        help: "Show the omnibar in a mode, or close it",
        examples: &["omnibar", "omnibar overview", "omnibar close"],
    },
    Command {
        name: "windows",
        group: Group::Shell,
        args: &[],
        help: "List windows as the omnibar sees them: ID WORKSPACE APP TITLE, * on the focused",
        examples: &["windows"],
    },
    Command {
        name: "token",
        group: Group::Shell,
        args: &[],
        help: "An activation token for one window, opened within two minutes: it opens beside the window you run this in, and comes forward only while you're still in that one and no agent runs there\n XDG_ACTIVATION_TOKEN=$(springchick token | cut -d' ' -f2) APP",
        examples: &["token"],
    },
    Command {
        name: "hosts",
        group: Group::Shell,
        args: &[],
        help: "List the Rex servers to start a session on: LABEL KEY SOURCE STATE",
        examples: &["hosts"],
    },
    Command {
        name: "host-add",
        group: Group::Shell,
        args: &[req(
            "ADDRESS",
            Kind::Text,
            "NAME, NAME:PORT or https://NAME:PORT",
        )],
        help: "Add a Rex server to this machine's Rex server's hosts, as the omnibar's add does",
        examples: &["host-add fox.example.ts.net:7297"],
    },
    Command {
        name: "host-forget",
        group: Group::Shell,
        args: &[req("HOST", Kind::Text, "Its KEY or LABEL in hosts, or its address")],
        help: "Remove a Rex server from this machine's Rex server's hosts",
        examples: &["host-forget fox.example.ts.net:7297"],
    },
    Command {
        name: "web",
        group: Group::Shell,
        args: &[
            opt(
                "BLOCK",
                Kind::Hint(&[]),
                "A terminal block's id, as `rex block ls --short=false` shows it",
            ),
            opt(
                "PORT",
                Kind::Int,
                "One of the ports the block listens on, when it has several",
            ),
        ],
        help: "Open a Rex terminal block's server in a browser window of its own; without a block, list the ones open: BLOCK STAGE [WINDOW] [URL]",
        examples: &[
            "web",
            "web block:01a29601-1579-7de5-8239-becea79613f3",
            "web block:01a29601-1579-7de5-8239-becea79613f3 8000",
        ],
    },
    Command {
        name: "page",
        group: Group::Shell,
        args: &[req(
            "URL",
            Kind::Hint(&[]),
            "A web address; example.com is https://example.com",
        )],
        help: "Open a web page as a new block, right of the window it is asked from or else of the focused one, and answer the block's id. From an agent's terminal the focus stays",
        examples: &["page example.com", "page https://docs.rs/smithay"],
    },
    Command {
        name: "file",
        group: Group::Shell,
        args: &[req("PATH", Kind::File, "A file or directory on this machine")],
        help: "Open a file in Rex's viewer, or a directory in its file browser, as a new block, where `page` opens one, and answer the block's id",
        examples: &["file /etc/hosts", "file ~/my notes.md"],
    },
    Command {
        name: "workspaces",
        group: Group::Shell,
        args: &[],
        help: "The UI level, then each workspace's window ids: * current, [] focused",
        examples: &["workspaces"],
    },
    Command {
        name: "tap",
        group: Group::Input,
        args: &[X, Y],
        help: "A finger tap: the client under it, else the shell",
        examples: &["tap 10 20"],
    },
    Command {
        name: "swipe",
        group: Group::Input,
        args: SWIPE,
        help: "A shell gesture (home, switcher, quick-switch); clients don't see it",
        examples: &[
            "swipe 10 20 30 40",
            "swipe 10 20 30 40 500",
            "swipe 10 20 30 40 500 600",
        ],
    },
    Command {
        name: "tswipe",
        group: Group::Input,
        args: TSWIPE,
        help: "A finger drag: scrolls the client under it. Three swipe the columns",
        examples: &[
            "tswipe 10 20 30 40 300",
            "tswipe 10 20 30 40 300 600",
            "tswipe 10 20 30 40 300 0 3",
        ],
    },
    Command {
        name: "down",
        group: Group::Input,
        args: &[X, Y],
        help: "Start a shell gesture by hand: a long press, an arrange drag",
        examples: &["down 10 20"],
    },
    Command {
        name: "move",
        group: Group::Input,
        args: &[X, Y],
        help: "Move the gesture `down` started",
        examples: &["move 10 20"],
    },
    Command {
        name: "up",
        group: Group::Input,
        args: &[],
        help: "End the gesture `down` started",
        examples: &["up"],
    },
    Command {
        name: "key",
        group: Group::Input,
        args: &[KEY, opt("MS", Kind::Int, "How long it is held (0)")],
        help: "Press and release a key",
        examples: &["key Tab", "key XF86PowerOff 900"],
    },
    Command {
        name: "keydown",
        group: Group::Input,
        args: &[KEY],
        help: "Press a key and leave it held, for a chord",
        examples: &["keydown Super_L"],
    },
    Command {
        name: "keyup",
        group: Group::Input,
        args: &[KEY],
        help: "Release a held key",
        examples: &["keyup Super_L"],
    },
    Command {
        name: "drag",
        group: Group::Input,
        args: &[
            req("APP", Kind::App, "A desktop-entry id"),
            opt("X", Kind::Px, "Where the finger is, with Y"),
            opt("Y", Kind::Px, ""),
        ],
        help: "Lift an app into an arrange drag on Home, as holding its omnibar row does",
        examples: &["drag org.gnome.Maps", "drag org.gnome.Maps 10 20"],
    },
    Command {
        name: "orientation",
        group: Group::Input,
        args: &[req(
            "NAME",
            Kind::OneOf(ORIENTATIONS),
            "As iio-sensor-proxy spells it",
        )],
        help: "Fake an accelerometer report",
        examples: &["orientation left-up"],
    },
    Command {
        name: "settle",
        group: Group::Input,
        args: &[opt("MS", Kind::Int, "Give up after this long (2000)")],
        help: "Wait until nothing animates; run it before a screenshot",
        examples: &["settle", "settle 500"],
    },
    Command {
        name: "screenshot",
        group: Group::Inspect,
        args: &[opt(
            "PATH",
            Kind::Path,
            "A PNG written here; left out, it goes to the clipboard",
        )],
        help: "Capture the next frame",
        examples: &["screenshot", "screenshot /tmp/shot.png"],
    },
    Command {
        name: "layers",
        group: Group::Inspect,
        args: &[],
        help: "The output's size, then every layer surface and popup composited",
        examples: &["layers"],
    },
    Command {
        name: "busy",
        group: Group::Inspect,
        args: &[],
        help: "What keeps the frame loop running, or idle",
        examples: &["busy"],
    },
    Command {
        name: "home",
        group: Group::Inspect,
        args: &[],
        help: "The home grid as drawn, and how its ids resolve",
        examples: &["home"],
    },
    Command {
        name: "sheet",
        group: Group::Inspect,
        args: &[],
        help:
            "The omnibar as drawn: MODE RECT FIELD, then RECT KIND NAME per row, * on the selected",
        examples: &["sheet"],
    },
    Command {
        name: "foot",
        group: Group::Inspect,
        args: &[],
        help: "A phone's foot as drawn: `rest MODE RECT N/M unread=N` on Home, `toolbar RECT` \
               then RECT ICON per pad under the recents, * on the open one; the handle's RECT last",
        examples: &["foot"],
    },
    Command {
        name: "columns",
        group: Group::Inspect,
        args: &[],
        help: "The columns tiled on a wide output, and the windows stacked in each",
        examples: &["columns"],
    },
    Command {
        name: "pip",
        group: Group::Inspect,
        args: &[],
        help: "The picture-in-picture panels and where they rest",
        examples: &["pip"],
    },
    Command {
        name: "layout",
        group: Group::Session,
        args: &[opt("N", Kind::Layout, "Lock this one")],
        help: "The active xkb layout's index, then every layout's name",
        examples: &["layout", "layout 1"],
    },
    Command {
        name: "keyboard",
        group: Group::Session,
        args: &[opt(
            "SEEN",
            Kind::OneOf(KEYBOARD),
            "Answer only once it wants another than this",
        )],
        help: "Whether the shell wants the on-screen keyboard up or down",
        examples: &["keyboard", "keyboard down"],
    },
    Command {
        name: "rotation",
        group: Group::Session,
        args: &[opt(
            "STATE",
            Kind::OneOf(&["enable", "disable"]),
            "Set it, until the next reload",
        )],
        help: "Whether the whole UI turns with the device",
        examples: &["rotation", "rotation enable", "rotation disable"],
    },
    Command {
        name: "render-scale",
        group: Group::Session,
        args: &[opt(
            "SCALE",
            Kind::Text,
            "Force it (1 or more); `auto` follows the mirrors again",
        )],
        help: "How much finer than the panel the shell renders, for a mirror",
        examples: &["render-scale", "render-scale 1.2", "render-scale auto"],
    },
    Command {
        name: "haptic",
        group: Group::Session,
        args: &[opt(
            "EVENT",
            Kind::Hint(HAPTICS),
            "A feedbackd event (button-pressed)",
        )],
        help: "Buzz, as the shell's own haptics do",
        examples: &["haptic", "haptic window-close"],
    },
    Command {
        name: "record",
        group: Group::Session,
        args: &[
            req("OP", Kind::OneOf(&["start", "stop"]), "start or stop"),
            opt("PATH", Kind::Path, "start: the H.264 file to write"),
            opt("SCALE", Kind::Float, "start: scale the frames (1)"),
        ],
        help: "Record every frame with the hardware encoder; DRM only",
        examples: &[
            "record start /tmp/out.h264",
            "record start /tmp/out.h264 0.5",
            "record stop",
        ],
    },
    Command {
        name: "reload",
        group: Group::Session,
        args: &[],
        help: "Re-read config.toml and rescan the apps",
        examples: &["reload"],
    },
    Command {
        name: "quit",
        group: Group::Session,
        args: &[],
        help: "End the session",
        examples: &["quit"],
    },
];

pub fn find(name: &str) -> Option<&'static Command> {
    COMMANDS.iter().find(|c| c.name == name)
}

/// One argument's token for the wire, or why it can't go. `Text` may hold
/// spaces; nothing may hold a newline, which would start a second command.
pub fn token(arg: &Arg, value: &str) -> Result<String, String> {
    let bad = |what: &str| Err(format!("{}: {what}", arg.name));
    let value = value.trim();
    if value.is_empty() {
        return bad("empty");
    }
    // The line is split on spaces, so a path under a directory with one in
    // its name can't go either.
    let spaces = matches!(arg.kind, Kind::Text | Kind::File);
    let home = arg.kind == Kind::File && value.starts_with('~');
    let absolute = match arg.kind {
        Kind::Path | Kind::File if !home => match std::path::absolute(value) {
            Ok(path) => Some(path.to_string_lossy().into_owned()),
            Err(e) => return Err(format!("{}: {e}", arg.name)),
        },
        _ => None,
    };
    let value = absolute.as_deref().unwrap_or(value);
    if value.contains(['\n', '\r']) || (!spaces && value.contains(char::is_whitespace)) {
        return Err(format!("{}: {value:?} can't hold whitespace", arg.name));
    }
    match arg.kind {
        Kind::Px | Kind::Float if value.parse::<f64>().is_err() => bad("not a number"),
        Kind::Int | Kind::Layout if value.parse::<u32>().is_err() => bad("not a whole number"),
        Kind::Action if sc_config::Action::from_name(value).is_none() => bad("no such action"),
        Kind::OneOf(names) if !names.contains(&value) => {
            Err(format!("{}: one of {}", arg.name, names.join(", ")))
        }
        _ => Ok(value.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique_and_text_comes_last() {
        for (i, c) in COMMANDS.iter().enumerate() {
            assert!(COMMANDS[..i].iter().all(|o| o.name != c.name), "{}", c.name);
            assert!(!c.examples.is_empty(), "{}", c.name);
            for (j, a) in c.args.iter().enumerate() {
                let last = matches!(a.kind, Kind::Text | Kind::File);
                assert!(!last || j + 1 == c.args.len(), "{}", c.name);
                // Positionals are sent in order: none may follow a gap.
                let gap = c.args[..j]
                    .iter()
                    .any(|b| !b.required && b.kind != Kind::Flag);
                assert!(!(a.required && gap), "{} {}", c.name, a.name);
            }
        }
    }

    #[test]
    fn tokens_are_checked() {
        assert_eq!(token(&X, "10"), Ok("10".into()));
        assert!(token(&X, "ten").is_err());
        assert!(token(&X, "1 2").is_err());
        assert!(token(&KEY, "").is_err());
        let text = opt("NAME", Kind::Text, "");
        assert_eq!(token(&text, " mail and chat "), Ok("mail and chat".into()));
        assert!(token(&text, "a\nquit").is_err());
        let action = req("ACTION", Kind::Action, "");
        assert!(token(&action, "home").is_ok());
        assert!(token(&action, "nonsense").is_err());
        let mode = opt("MODE", Kind::OneOf(OMNIBAR_MODES), "");
        assert!(token(&mode, "overview").is_ok());
        assert!(token(&mode, "sideways").is_err());
        let path = opt("PATH", Kind::Path, "");
        assert_eq!(token(&path, "/tmp/a.png"), Ok("/tmp/a.png".into()));
        assert!(token(&path, "a.png").unwrap().starts_with('/'));
        assert!(token(&path, "/tmp/my shots/a.png").is_err());
        let file = req("PATH", Kind::File, "");
        assert_eq!(token(&file, "/tmp/a  b"), Ok("/tmp/a  b".into()));
        assert!(token(&file, "a b").unwrap().starts_with('/'));
        assert_eq!(token(&file, "~/a b"), Ok("~/a b".into()));
    }
}
