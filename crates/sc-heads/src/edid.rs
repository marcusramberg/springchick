//! What a screen says of itself: the maker, the model and the serial from
//! its EDID's base block. The monitor supplies all of it, so it is cut to
//! printable text and to [`NAME`] characters.

/// The most of any one name that is kept.
pub const NAME: usize = 40;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Edid {
    /// The maker's name where it is a well-known one, else its three
    /// letter PNP id: `LG`, `GSM`.
    pub make: String,
    /// The display name descriptor, else the product code in hex.
    pub model: String,
    /// The serial descriptor, else the serial number, else empty.
    pub serial: String,
}

/// The PNP ids of makers whose screens are common enough to be named.
const MAKERS: [(&str, &str); 24] = [
    ("ACR", "Acer"),
    ("AOC", "AOC"),
    ("AUO", "AU Optronics"),
    ("AUS", "ASUS"),
    ("BNQ", "BenQ"),
    ("BOE", "BOE"),
    ("CMN", "Chimei Innolux"),
    ("DEL", "Dell"),
    ("ENC", "Eizo"),
    ("GSM", "LG"),
    ("HPN", "HP"),
    ("HWP", "HP"),
    ("IVM", "Iiyama"),
    ("LEN", "Lenovo"),
    ("LGD", "LG Display"),
    ("MEI", "Panasonic"),
    ("MSI", "MSI"),
    ("NEC", "NEC"),
    ("PHL", "Philips"),
    ("SAM", "Samsung"),
    ("SDC", "Samsung Display"),
    ("SHP", "Sharp"),
    ("SNY", "Sony"),
    ("VSC", "ViewSonic"),
];

/// Printable ASCII only, trimmed and cut to [`NAME`].
pub fn clean(text: &str) -> String {
    let kept: String = text
        .chars()
        .filter(|c| c.is_ascii_graphic() || *c == ' ')
        .take(NAME)
        .collect();
    kept.trim().to_string()
}

/// The base block's maker, model and serial. `None` for anything that
/// isn't an EDID.
pub fn parse(bytes: &[u8]) -> Option<Edid> {
    const HEADER: [u8; 8] = [0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00];
    if bytes.len() < 128 || bytes[..8] != HEADER {
        return None;
    }
    // Three letters of five bits each, 1 for A.
    let id = u16::from_be_bytes([bytes[8], bytes[9]]);
    let letter = |shift: u16| char::from(b'A' - 1 + ((id >> shift) & 0x1f) as u8);
    let pnp: String = [letter(10), letter(5), letter(0)].into_iter().collect();
    let make = MAKERS
        .iter()
        .find(|(code, _)| *code == pnp)
        .map_or(pnp.clone(), |(_, name)| name.to_string());
    let product = u16::from_le_bytes([bytes[10], bytes[11]]);
    let number = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);

    // Four 18-byte descriptors; a display descriptor starts with three zeros.
    let mut name = None;
    let mut serial = None;
    for at in [54, 72, 90, 108] {
        let d = &bytes[at..at + 18];
        if d[..3] != [0, 0, 0] {
            continue;
        }
        let text = d[5..18]
            .iter()
            .take_while(|b| **b != b'\n')
            .map(|b| char::from(*b))
            .collect::<String>();
        match d[3] {
            0xfc => name = Some(clean(&text)),
            0xff => serial = Some(clean(&text)),
            _ => {}
        }
    }
    let model = name
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| format!("0x{product:04X}"));
    let serial = serial
        .filter(|s| !s.is_empty())
        .or_else(|| (number != 0).then(|| number.to_string()))
        .unwrap_or_default();
    Some(Edid {
        make: clean(&make),
        model,
        serial,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A base block from LG with a name and a serial descriptor.
    pub fn lg() -> Vec<u8> {
        let mut e = vec![0u8; 128];
        e[..8].copy_from_slice(&[0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00]);
        // GSM: G=7, S=19, M=13.
        let id: u16 = (7 << 10) | (19 << 5) | 13;
        e[8..10].copy_from_slice(&id.to_be_bytes());
        e[10..12].copy_from_slice(&0x5b7f_u16.to_le_bytes());
        e[12..16].copy_from_slice(&1234_u32.to_le_bytes());
        let mut desc = |at: usize, tag: u8, text: &str| {
            e[at..at + 5].copy_from_slice(&[0, 0, 0, tag, 0]);
            let mut field = [b' '; 13];
            let bytes = text.as_bytes();
            field[..bytes.len()].copy_from_slice(bytes);
            if bytes.len() < 13 {
                field[bytes.len()] = b'\n';
            }
            e[at + 5..at + 18].copy_from_slice(&field);
        };
        desc(90, 0xfc, "LG 27UL850");
        desc(108, 0xff, "905NTAB1C123");
        e
    }

    #[test]
    fn reads_the_maker_the_name_and_the_serial() {
        let edid = parse(&lg()).unwrap();
        assert_eq!(
            edid,
            Edid {
                make: "LG".into(),
                model: "LG 27UL850".into(),
                serial: "905NTAB1C123".into(),
            }
        );
    }

    #[test]
    fn without_descriptors_it_falls_back_to_the_codes() {
        let mut e = lg();
        e[90] = 1;
        e[108] = 1;
        let edid = parse(&e).unwrap();
        assert_eq!(edid.model, "0x5B7F");
        assert_eq!(edid.serial, "1234");
        // An unknown maker keeps its PNP id.
        let id: u16 = (24 << 10) | (25 << 5) | 26;
        e[8..10].copy_from_slice(&id.to_be_bytes());
        assert_eq!(parse(&e).unwrap().make, "XYZ");
    }

    #[test]
    fn what_isn_t_an_edid_is_nothing() {
        assert_eq!(parse(&[0; 128]), None);
        assert_eq!(parse(&lg()[..100]), None);
    }

    #[test]
    fn a_name_is_plain_text_and_not_too_long() {
        assert_eq!(clean("  LG\u{1b}[31m  "), "LG[31m");
        assert_eq!(clean(&"x".repeat(80)).len(), NAME);
    }
}
