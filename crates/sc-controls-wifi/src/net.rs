//! What NetworkManager says, and the networks it comes to.

/// The first wireless device and what is around it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// The interface, such as `wlan0`.
    pub device: String,
    /// `WirelessEnabled`.
    pub enabled: bool,
    /// `WirelessHardwareEnabled`: false with the kill switch on.
    pub hardware_enabled: bool,
    /// The only device is in AP mode.
    pub hotspot: bool,
    /// The device's `State`.
    pub state: u32,
    /// NetworkManager's `Connectivity`.
    pub connectivity: u32,
    /// The SSID being joined or joined.
    pub active: Option<Vec<u8>>,
    pub access_points: Vec<AccessPoint>,
    /// The SSIDs of the saved Wi-Fi profiles.
    pub saved: Vec<Vec<u8>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccessPoint {
    pub ssid: Vec<u8>,
    /// `Strength`, 0 to 100.
    pub strength: u8,
    pub flags: u32,
    pub wpa_flags: u32,
    pub rsn_flags: u32,
}

/// `NM_DEVICE_STATE_*`: preparing up to the secondaries is connecting.
const PREPARE: u32 = 40;
const SECONDARIES: u32 = 90;
const ACTIVATED: u32 = 100;

/// `NM_CONNECTIVITY_*`. Unknown (0), with the check switched off, counts as
/// online.
const NONE: u32 = 1;
const PORTAL: u32 = 2;
const LIMITED: u32 = 3;

/// `NM_802_11_AP_SEC_KEY_MGMT_*`.
const PSK: u32 = 0x100;
const IEEE_802_1X: u32 = 0x200;
const SAE: u32 = 0x400;
const EAP_SUITE_B_192: u32 = 0x2000;

/// The longest an SSID is, in bytes.
const SSID: usize = 32;

impl Snapshot {
    /// On, and not held off by the kill switch.
    pub fn on(&self) -> bool {
        self.enabled && self.hardware_enabled
    }

    pub fn connecting(&self) -> bool {
        (PREPARE..=SECONDARIES).contains(&self.state)
    }

    pub fn connected(&self) -> bool {
        self.state == ACTIVATED
    }

    /// A sign-in page stands between the network and the internet.
    pub fn portal(&self) -> bool {
        self.connectivity == PORTAL
    }

    pub fn online(&self) -> bool {
        !matches!(self.connectivity, NONE | PORTAL | LIMITED)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Security {
    Open,
    Wpa2,
    Wpa3,
    /// 802.1X: listed, but not joined from the drawer.
    Enterprise,
    /// WEP and the like, which the drawer doesn't join either.
    Unsupported,
}

impl Security {
    /// From an access point's flags. One that offers both SAE and PSK is
    /// `wpa3`.
    pub fn of(ap: &AccessPoint) -> Self {
        let key_mgmt = ap.wpa_flags | ap.rsn_flags;
        if ap.rsn_flags & SAE != 0 {
            Security::Wpa3
        } else if key_mgmt & PSK != 0 {
            Security::Wpa2
        } else if key_mgmt & (IEEE_802_1X | EAP_SUITE_B_192) != 0 {
            Security::Enterprise
        } else if ap.flags == 0 && key_mgmt == 0 {
            Security::Open
        } else {
            Security::Unsupported
        }
    }

    /// As a row's small print says it.
    pub fn word(self) -> &'static str {
        match self {
            Security::Open => "open",
            Security::Wpa2 => "wpa2",
            Security::Wpa3 => "wpa3",
            Security::Enterprise => "enterprise · not supported yet",
            Security::Unsupported => "not supported yet",
        }
    }

    pub fn joinable(self) -> bool {
        !matches!(self, Security::Enterprise | Security::Unsupported)
    }
}

/// A row's id: the SSID, or its bytes as hex after `x:` when it isn't UTF-8.
pub fn id(ssid: &[u8]) -> String {
    match std::str::from_utf8(ssid) {
        Ok(text) => text.to_string(),
        Err(_) => ssid.iter().fold("x:".to_string(), |mut hex, byte| {
            hex.push_str(&format!("{byte:02x}"));
            hex
        }),
    }
}

/// An SSID as a shell can draw it. It is anyone's text: no longer than an
/// SSID can be, and with its control characters spelled out.
pub fn name(ssid: &[u8]) -> String {
    let mut name = String::new();
    for c in String::from_utf8_lossy(&ssid[..ssid.len().min(SSID)]).chars() {
        if c.is_control() {
            name.push_str(&format!("\\x{:02X}", c as u32));
        } else {
            name.push(c);
        }
    }
    name
}

/// One SSID in range, as its strongest access point has it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Net {
    pub id: String,
    pub name: String,
    pub ssid: Vec<u8>,
    pub security: Security,
    pub strength: u8,
    pub saved: bool,
    /// The one being joined, or joined.
    pub active: bool,
}

/// The networks in range: one for each SSID, hidden ones left out, the
/// connected one first and then the strongest.
pub(crate) fn nets(snapshot: &Snapshot) -> Vec<Net> {
    let mut nets: Vec<Net> = Vec::new();
    for ap in &snapshot.access_points {
        if ap.ssid.iter().all(|byte| *byte == 0) {
            continue;
        }
        let net = Net {
            id: id(&ap.ssid),
            name: name(&ap.ssid),
            ssid: ap.ssid.clone(),
            security: Security::of(ap),
            strength: ap.strength.min(100),
            saved: snapshot.saved.contains(&ap.ssid),
            active: snapshot.active.as_ref() == Some(&ap.ssid),
        };
        match nets.iter_mut().find(|n| n.ssid == ap.ssid) {
            Some(known) if known.strength >= net.strength => {}
            Some(known) => *known = net,
            None => nets.push(net),
        }
    }
    let connected = |n: &Net| n.active && snapshot.connected();
    nets.sort_by(|a, b| {
        (connected(b), b.strength)
            .cmp(&(connected(a), a.strength))
            .then_with(|| a.name.cmp(&b.name))
    });
    nets
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ap(ssid: &[u8], strength: u8) -> AccessPoint {
        AccessPoint {
            ssid: ssid.to_vec(),
            strength,
            ..AccessPoint::default()
        }
    }

    #[test]
    fn security_comes_from_the_flags() {
        let sec = |flags, wpa_flags, rsn_flags| {
            Security::of(&AccessPoint {
                flags,
                wpa_flags,
                rsn_flags,
                ..AccessPoint::default()
            })
        };
        assert_eq!(sec(0, 0, 0), Security::Open);
        assert_eq!(sec(1, 0, 0x188), Security::Wpa2);
        assert_eq!(sec(1, 0x104, 0), Security::Wpa2);
        assert_eq!(sec(1, 0, 0x488), Security::Wpa3);
        // Both on offer.
        assert_eq!(sec(1, 0, 0x588), Security::Wpa3);
        assert_eq!(sec(1, 0, 0x288), Security::Enterprise);
        // WEP: private, and nothing newer.
        assert_eq!(sec(1, 0, 0), Security::Unsupported);
    }

    #[test]
    fn an_ssid_is_its_own_id_unless_it_is_not_text() {
        assert_eq!(id(b"fjordnett-5G"), "fjordnett-5G");
        assert_eq!(id("Blåbærsyltetøy".as_bytes()), "Blåbærsyltetøy");
        assert_eq!(id(&[0xff, 0x00, 0x41]), "x:ff0041");
    }

    #[test]
    fn a_name_is_plain_text_whatever_the_ssid() {
        assert_eq!(name(b"fjordnett"), "fjordnett");
        assert_eq!(name(b"a\x1b[31mb\n"), "a\\x1B[31mb\\x0A");
        assert_eq!(name(&[0x41, 0xff]), "A\u{fffd}");
        assert_eq!(name(&[b'a'; 40]).len(), 32);
    }

    #[test]
    fn one_row_for_an_ssid_from_its_strongest_access_point() {
        let snapshot = Snapshot {
            access_points: vec![
                ap(b"mesh", 40),
                AccessPoint {
                    rsn_flags: 0x188,
                    ..ap(b"mesh", 70)
                },
                ap(b"mesh", 55),
                ap(b"", 90),
                ap(&[0, 0, 0], 90),
                ap(b"other", 60),
            ],
            saved: vec![b"other".to_vec()],
            ..Snapshot::default()
        };
        let nets = nets(&snapshot);
        let seen: Vec<_> = nets.iter().map(|n| (n.id.as_str(), n.strength)).collect();
        assert_eq!(seen, [("mesh", 70), ("other", 60)]);
        assert_eq!(nets[0].security, Security::Wpa2);
        assert!(nets[1].saved && !nets[0].saved);
    }

    #[test]
    fn the_connected_network_comes_first_and_ties_go_by_name() {
        let mut snapshot = Snapshot {
            access_points: vec![ap(b"b", 50), ap(b"weak", 20), ap(b"a", 50)],
            active: Some(b"weak".to_vec()),
            state: 50,
            ..Snapshot::default()
        };
        let order = |s: &Snapshot| nets(s).into_iter().map(|n| n.id).collect::<Vec<_>>();
        assert_eq!(order(&snapshot), ["a", "b", "weak"]);
        snapshot.state = ACTIVATED;
        assert_eq!(order(&snapshot), ["weak", "a", "b"]);
    }

    #[test]
    fn only_a_checked_connection_is_offline() {
        let at = |connectivity| Snapshot {
            connectivity,
            ..Snapshot::default()
        };
        assert!(at(0).online() && at(4).online());
        assert!(!at(1).online() && !at(2).online() && !at(3).online());
        assert!(at(2).portal() && !at(3).portal());
    }
}
