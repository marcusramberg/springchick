//! What tailscaled says, as the tool needs it: one reading of its status,
//! its preferences and its login profiles.

/// tailscaled's `BackendState`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Backend {
    Stopped,
    /// Coming up, or a state with no name here yet.
    #[default]
    Starting,
    NeedsLogin,
    /// Logged in, and waiting for an admin to let this machine on.
    NeedsMachineAuth,
    Running,
}

impl Backend {
    pub fn named(state: &str) -> Backend {
        match state {
            "Stopped" => Backend::Stopped,
            "NeedsLogin" => Backend::NeedsLogin,
            "NeedsMachineAuth" => Backend::NeedsMachineAuth,
            "Running" => Backend::Running,
            _ => Backend::Starting,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub state: Backend,
    /// `WantRunning`: where the switch is.
    pub want: bool,
    /// This computer's name on the tailnet.
    pub name: String,
    /// When this was read, in seconds since 1970.
    pub at: u64,
    pub peers: Vec<Peer>,
    /// The exit node in use, by its stable id.
    pub exit: Option<String>,
    /// `ExitNodeAllowLANAccess`.
    pub lan: bool,
    /// tailscaled's warnings, the first of which is shown.
    pub health: Vec<String>,
    /// The exit node tailscaled would pick.
    pub suggested: Option<String>,
    /// The login profiles, when there are several to choose between.
    pub accounts: Vec<Account>,
    /// The one in use.
    pub account: Option<String>,
}

impl Snapshot {
    pub fn peer(&self, id: &str) -> Option<&Peer> {
        self.peers.iter().find(|p| p.id == id)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Peer {
    /// Its `StableID`.
    pub id: String,
    pub name: String,
    /// Its MagicDNS name, with no dot at the end.
    pub address: String,
    pub os: String,
    pub online: bool,
    pub path: Path,
    /// When it was last online, in seconds since 1970.
    pub seen: Option<u64>,
    /// Its first Tailscale IPv4 address.
    pub ip: Option<String>,
    /// It offers to be an exit node.
    pub exit: bool,
    /// Where it is, for one of Mullvad's.
    pub place: Option<Place>,
    /// Whose it is, when shared in from another tailnet: empty for one
    /// that is nobody's in particular.
    pub owner: Option<String>,
}

/// How traffic reaches a peer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Path {
    /// Nothing has been sent lately.
    #[default]
    Idle,
    Direct,
    /// Through the DERP relay with this code: `fra`.
    Relay(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Place {
    pub country: String,
    /// `NO`.
    pub code: String,
    pub city: String,
    /// Higher is better, among one country's or one city's.
    pub priority: i64,
}

/// A login profile.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Account {
    pub id: String,
    pub name: String,
    /// Its tailnet's MagicDNS suffix.
    pub tailnet: String,
}
