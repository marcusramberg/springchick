//! What BlueZ says: the default adapter and the devices it knows.

/// The default adapter and what it knows of.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// The adapter's name, such as `hci0`.
    pub adapter: String,
    /// `Powered`.
    pub powered: bool,
    /// Why it can't be powered: rfkill holds it off.
    pub blocked: Option<Blocked>,
    /// `Discovering`, by anyone.
    pub discovering: bool,
    pub devices: Vec<Device>,
}

/// Who holds the radio off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blocked {
    /// rfkill's soft block: airplane mode, from here or anywhere.
    Airplane,
    /// A switch on the machine itself.
    Hardware,
}

impl Blocked {
    /// As the switch says it, after `blocked:`.
    pub fn word(self) -> &'static str {
        match self {
            Blocked::Airplane => "airplane mode",
            Blocked::Hardware => "hardware switch",
        }
    }
}

/// Why there is nothing to show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Absent {
    /// bluetoothd isn't on the bus.
    Daemon,
    /// bluetoothd is, with no adapter.
    Adapter,
}

impl Absent {
    pub fn reason(self) -> &'static str {
        match self {
            Absent::Daemon => "bluetoothd isn't running",
            Absent::Adapter => "no Bluetooth adapter",
        }
    }
}

/// A device the adapter knows: paired, or seen in a scan.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Device {
    /// `Address`, `AC:80:0A:3F:12:9E`: what the rows go by.
    pub address: String,
    /// `Alias`, which BlueZ fills from `Name` or the address.
    pub alias: String,
    /// Whether it has said a name of its own: a device without one is
    /// mostly a beacon, and isn't listed nearby.
    pub named: bool,
    /// `Icon`, such as `audio-headphones`.
    pub icon: Option<String>,
    pub paired: bool,
    pub trusted: bool,
    pub connected: bool,
    /// `RSSI` from the last scan, dBm.
    pub rssi: Option<i16>,
    /// `org.bluez.Battery1.Percentage`.
    pub battery: Option<u8>,
}

/// The longest name BlueZ keeps, in bytes.
const NAME: usize = 248;

impl Device {
    /// Its name as the drawer shows it.
    pub fn name(&self) -> String {
        clean(&self.alias)
    }

    /// What sort of device it is, in a word.
    pub fn kind(&self) -> &'static str {
        kind(self.icon.as_deref())
    }

    /// The last two bytes of its address: `12:9E`.
    pub fn tail(&self) -> &str {
        let at = self.address.len().saturating_sub(5);
        self.address.get(at..).unwrap_or(&self.address)
    }
}

/// A device's kind from BlueZ's `Icon`.
pub fn kind(icon: Option<&str>) -> &'static str {
    match icon.unwrap_or("") {
        "audio-headphones" => "headphones",
        "audio-headset" => "headset",
        "audio-card" => "speaker",
        "input-keyboard" => "keyboard",
        "input-mouse" => "mouse",
        "input-gaming" => "controller",
        "phone" => "phone",
        "computer" => "computer",
        _ => "device",
    }
}

/// The characters that turn text's direction around, with which a name can
/// be made to read as another: embeddings, overrides and isolates.
fn bidi(c: char) -> bool {
    matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// A name anyone nearby may have chosen, made safe to show: no control
/// characters, nothing that turns its direction around, and no longer than
/// BlueZ allows.
pub fn clean(name: &str) -> String {
    let mut out = String::with_capacity(name.len().min(NAME));
    for c in name.chars().filter(|c| !c.is_control() && !bidi(*c)) {
        if out.len() + c.len_utf8() > NAME {
            break;
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kind_comes_from_bluez_s_icon() {
        let kinds = [
            ("audio-headphones", "headphones"),
            ("audio-headset", "headset"),
            ("audio-card", "speaker"),
            ("input-keyboard", "keyboard"),
            ("input-mouse", "mouse"),
            ("input-gaming", "controller"),
            ("phone", "phone"),
            ("computer", "computer"),
            ("camera-video", "device"),
        ];
        for (icon, word) in kinds {
            assert_eq!(kind(Some(icon)), word, "{icon}");
        }
        assert_eq!(kind(None), "device");
    }

    #[test]
    fn a_name_loses_its_control_characters_and_what_bluez_wouldn_t_keep() {
        assert_eq!(clean("Your\u{1b}[2J keyboard\n"), "Your[2J keyboard");
        assert_eq!(clean("WH-1000XM5"), "WH-1000XM5");
        // A right-to-left override would show this as "Keyboard.exe".
        assert_eq!(clean("Key\u{202E}exe.draob\u{2069}"), "Keyexe.draob");
        let long = "ø".repeat(200);
        let cut = clean(&long);
        assert!(cut.len() <= NAME && cut.len() == 248);
        assert!(cut.chars().all(|c| c == 'ø'));
        // A character that would cross the limit is left out whole.
        let odd = format!("a{}", "ø".repeat(200));
        assert_eq!(clean(&odd).len(), 247);
    }

    #[test]
    fn a_device_is_named_by_its_alias_and_known_by_its_address_s_end() {
        let device = Device {
            address: "D4:3F:EB:62:19:3A".into(),
            alias: "Keychron\tK8".into(),
            icon: Some("input-keyboard".into()),
            ..Device::default()
        };
        assert_eq!(device.name(), "KeychronK8");
        assert_eq!((device.kind(), device.tail()), ("keyboard", "19:3A"));
    }
}
