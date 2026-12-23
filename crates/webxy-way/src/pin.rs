use aws_lc_rs::digest;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pin([u8; 32]);

impl Pin {
    pub fn of(cert_der: &[u8]) -> Pin {
        let mut out = [0u8; 32];
        out.copy_from_slice(digest::digest(&digest::SHA256, cert_der).as_ref());
        Pin(out)
    }

    pub fn parse(text: &str) -> Option<Pin> {
        let text = text.trim();
        if !crate::hex64(text) {
            return None;
        }
        let mut out = [0u8; 32];
        for (byte, pair) in out.iter_mut().zip(text.as_bytes().chunks(2)) {
            *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
        }
        Some(Pin(out))
    }

    pub fn hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }
}
