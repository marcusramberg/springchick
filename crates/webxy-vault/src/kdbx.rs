/// What every KeePass file begins with.
const BEGINS: [u8; 8] = [0x03, 0xd9, 0xa2, 0x9a, 0x67, 0xfb, 0x4b, 0xb5];
/// About half a minute's work.
const ROUNDS: u64 = 1 << 30;
const MEMORY: u64 = 4 << 30;
const PASSES_OF_MEMORY: u64 = 32 << 30;

fn cut<'a>(from: &mut &'a [u8], len: usize) -> Option<&'a [u8]> {
    let (one, rest) = from.split_at_checked(len)?;
    *from = rest;
    Some(one)
}

fn number(bytes: &[u8]) -> Option<u64> {
    let mut all = [0; 8];
    all.get_mut(..bytes.len())?.copy_from_slice(bytes);
    Some(u64::from_le_bytes(all))
}

fn sized<'a>(from: &mut &'a [u8], digits: usize) -> Option<&'a [u8]> {
    let len = number(cut(from, digits)?)?;
    cut(from, usize::try_from(len).ok()?)
}

/// Whether this is a vault, and one that a device opens in reasonable time.
/// The header says how long to work on the password, and nothing vouches for
/// the header before that work is done.
pub fn is_sane(file: &[u8]) -> bool {
    sane(file).unwrap_or(false)
}

fn sane(mut file: &[u8]) -> Option<bool> {
    if cut(&mut file, 8)? != BEGINS {
        return Some(false);
    }
    let _minor = cut(&mut file, 2)?;
    let digits = match number(cut(&mut file, 2)?)? {
        3 => 2,
        4 => 4,
        _ => return Some(false),
    };
    let mut works = false;
    loop {
        let [id] = cut(&mut file, 1)? else {
            return None;
        };
        let value = sized(&mut file, digits)?;
        match (id, digits) {
            (0, _) => return Some(works),
            (6, 2) => works = number(value)? <= ROUNDS,
            (11, 4) => works = takes_little(value)?,
            _ => {}
        }
    }
}

fn takes_little(mut asked: &[u8]) -> Option<bool> {
    let _version = cut(&mut asked, 2)?;
    let (mut rounds, mut passes, mut memory) = (0, 0, 0);
    while let Some([kind]) = cut(&mut asked, 1) {
        if *kind == 0 {
            break;
        }
        let (name, value) = (sized(&mut asked, 4)?, sized(&mut asked, 4)?);
        match name {
            b"R" => rounds = number(value)?,
            b"I" => passes = number(value)?,
            b"M" => memory = number(value)?,
            _ => {}
        }
    }
    let all = passes.checked_mul(memory);
    Some(rounds <= ROUNDS && memory <= MEMORY && all.is_some_and(|all| all <= PASSES_OF_MEMORY))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(values: &[(&str, u64)]) -> Vec<u8> {
        let mut out = vec![0, 1];
        for (name, value) in values {
            out.push(5);
            out.extend((name.len() as u32).to_le_bytes());
            out.extend(name.as_bytes());
            out.extend(8u32.to_le_bytes());
            out.extend(value.to_le_bytes());
        }
        out.push(0);
        out
    }

    fn four(values: &[(&str, u64)]) -> Vec<u8> {
        let mut out = BEGINS.to_vec();
        out.extend([1, 0, 4, 0]);
        for (id, value) in [(2, vec![7; 16]), (11, asked(values)), (0, vec![])] {
            out.push(id);
            out.extend((value.len() as u32).to_le_bytes());
            out.extend(value);
        }
        out
    }

    fn three(rounds: u64) -> Vec<u8> {
        let mut out = BEGINS.to_vec();
        out.extend([1, 0, 3, 0, 6, 8, 0]);
        out.extend(rounds.to_le_bytes());
        out.extend([0, 0, 0]);
        out
    }

    #[test]
    fn what_people_set_in_keepassxc_is_opened() {
        assert!(is_sane(&four(&[("R", 60_000_000)])));
        assert!(is_sane(&four(&[("I", 10), ("M", 64 << 20)])));
        assert!(is_sane(&four(&[("I", 4), ("M", 1 << 30)])));
        assert!(is_sane(&three(6_000_000)));
    }

    #[test]
    fn a_vault_that_would_keep_the_core_busy_for_ever_is_not_opened() {
        assert!(!is_sane(&four(&[("R", 1 << 62)])));
        assert!(!is_sane(&four(&[("I", u64::MAX), ("M", 1 << 20)])));
        assert!(!is_sane(&four(&[("I", 1), ("M", 1 << 40)])));
        assert!(!is_sane(&three(1 << 62)));
    }

    #[test]
    fn what_is_cut_or_no_vault_is_not_opened() {
        let whole = four(&[("R", 100)]);
        assert!(is_sane(&whole));
        for len in 0..whole.len() {
            assert!(!is_sane(&whole[..len]), "{len}");
        }
        assert!(!is_sane(b"<html>a page that is long enough</html>"));
    }
}
