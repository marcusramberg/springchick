//! The Rex forward a web block is shown through: `rex forward open`, which
//! listens on a free local port, prints the URL and runs until it is
//! interrupted.

pub const REX: &str = "rex";

/// What the forward goes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// The one port the block's programs listen on, which Rex finds.
    Block,
    /// This one of the ports they listen on.
    Port(u16),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The block listens on these, and none was asked for.
    Several(Vec<u16>),
    /// The block isn't known to listen on the port asked for.
    NotListening(u16),
}

impl Refusal {
    pub fn says(&self) -> String {
        match self {
            Refusal::Several(ports) => {
                let ports: Vec<String> = ports.iter().map(u16::to_string).collect();
                format!("it listens on several ports: {}", ports.join(", "))
            }
            Refusal::NotListening(port) => format!("nothing of it listens on port {port}"),
        }
    }
}

/// Where a forward to a block goes: `known` are the ports its programs
/// were last seen listening on, `asked` the one to take. A port is only
/// taken when the block is known to hold it; with none known Rex is left
/// to look, since what is known here can be minutes old.
pub fn choose(known: &[u16], asked: Option<u16>) -> Result<Target, Refusal> {
    match asked {
        Some(port) if known.contains(&port) => Ok(Target::Port(port)),
        Some(port) => Err(Refusal::NotListening(port)),
        None if known.len() > 1 => Err(Refusal::Several(known.to_vec())),
        None => Ok(Target::Block),
    }
}

/// An endpoint as `rex --server` takes it: a socket's path gets its scheme.
pub fn server(endpoint: &str) -> String {
    if endpoint.contains("://") {
        endpoint.to_owned()
    } else {
        format!("unix://{endpoint}")
    }
}

/// The command that forwards port `on` of 127.0.0.1, or a free one, to
/// `block` of `session` on the server at `endpoint`, and keeps the tunnel's
/// block in that session.
pub fn command(
    endpoint: &str,
    session: &str,
    block: &str,
    target: Target,
    on: Option<u16>,
) -> Vec<String> {
    let on = on.map(|port| format!("--port={port}"));
    let target = match target {
        Target::Block => block.to_owned(),
        Target::Port(port) => port.to_string(),
    };
    [REX, "--server", &server(endpoint), "forward", "open"]
        .into_iter()
        .chain(["--url-only"])
        .chain(on.as_deref())
        .chain(["--session", session, &target])
        .map(str::to_owned)
        .collect()
}

/// The URL in a line the forward printed, if it is one to open.
pub fn url(line: &str) -> Option<String> {
    let line = line.trim();
    let rest = line
        .strip_prefix("http://")
        .or_else(|| line.strip_prefix("https://"))?;
    let plain = !line.contains(|c: char| c.is_whitespace() || c.is_control());
    (plain && !rest.is_empty()).then(|| line.to_owned())
}

/// The port a forward's URL names.
pub fn port(url: &str) -> Option<u16> {
    let (_, rest) = url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    authority.rsplit_once(':')?.1.parse().ok()
}

/// Why a forward ended, from what it wrote to stderr: the CLI's error
/// without its prefix, or else its last line.
pub fn why(stderr: &str) -> String {
    let lines = || stderr.lines().map(str::trim).filter(|l| !l.is_empty());
    let error = lines().find_map(|l| l.strip_prefix("Error: "));
    let said = error.or_else(|| lines().next_back());
    let said = said.unwrap_or("the forward ended").trim_end_matches(':');
    said.chars().filter(|c| !c.is_control()).take(160).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_with_one_port_or_none_known_is_left_to_rex() {
        assert_eq!(choose(&[8000], None), Ok(Target::Block));
        assert_eq!(choose(&[], None), Ok(Target::Block));
    }

    #[test]
    fn several_ports_need_one_named() {
        assert_eq!(
            choose(&[3000, 8000], None),
            Err(Refusal::Several(vec![3000, 8000]))
        );
        assert_eq!(choose(&[3000, 8000], Some(8000)), Ok(Target::Port(8000)));
    }

    #[test]
    fn a_port_is_taken_only_when_the_block_holds_it() {
        assert_eq!(choose(&[8000], Some(22)), Err(Refusal::NotListening(22)));
        assert_eq!(choose(&[], Some(8000)), Err(Refusal::NotListening(8000)));
        assert_eq!(
            Refusal::Several(vec![3000, 8000]).says(),
            "it listens on several ports: 3000, 8000"
        );
    }

    #[test]
    fn the_forward_names_its_server_session_and_block() {
        let words = command(
            "/run/user/1000/rex/server.sock",
            "session:1",
            "block:2",
            Target::Block,
            None,
        );
        assert_eq!(
            words.join(" "),
            "rex --server unix:///run/user/1000/rex/server.sock forward open --url-only \
             --session session:1 block:2"
        );
        let words = command(
            "https://fox.ts.net:7297",
            "session:1",
            "block:2",
            Target::Port(8000),
            Some(41000),
        );
        assert_eq!(
            words.join(" "),
            "rex --server https://fox.ts.net:7297 forward open --url-only --port=41000 \
             --session session:1 8000"
        );
    }

    #[test]
    fn a_forward_s_url_names_its_port() {
        assert_eq!(port("http://localhost:46763"), Some(46763));
        assert_eq!(port("https://127.0.0.1:8000/app?at=1:2"), Some(8000));
        assert_eq!(port("http://localhost/a:80"), None);
    }

    #[test]
    fn only_a_web_url_on_a_line_of_its_own_is_opened() {
        assert_eq!(
            url("http://localhost:46763\n").as_deref(),
            Some("http://localhost:46763")
        );
        assert_eq!(
            url("https://localhost:1/app").as_deref(),
            Some("https://localhost:1/app")
        );
        assert_eq!(url("Forwarding http://localhost:1"), None);
        assert_eq!(url("http://"), None);
        assert_eq!(url("file:///etc/passwd"), None);
        assert_eq!(url("http://localhost:1 --profile x"), None);
    }

    #[test]
    fn a_forward_that_ended_says_its_last_line() {
        let said = "warning: slow\nError: block target \"block:2\" not found\n\n";
        assert_eq!(why(said), "block target \"block:2\" not found");
        assert_eq!(why(""), "the forward ended");
        let several = "Error: the programs listen on 2 ports; forward one with:\n  rex forward open 127.0.0.1:1\n";
        assert_eq!(
            why(several),
            "the programs listen on 2 ports; forward one with"
        );
        assert_eq!(why("a\nb\n"), "b");
    }
}
