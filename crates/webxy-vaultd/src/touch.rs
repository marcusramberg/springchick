use std::fs;
use std::path::Path;

// linux/input-event-codes.h
const INPUT_PROP_DIRECT: usize = 0x01;
const ABS_MT_POSITION_X: usize = 0x35;

/// The kernel writes a bitmap as longs in hex, the lowest last.
fn has_bit(map: &str, bit: usize) -> bool {
    let long = usize::BITS as usize;
    map.split_whitespace()
        .rev()
        .nth(bit / long)
        .and_then(|word| usize::from_str_radix(word, 16).ok())
        .is_some_and(|word| word >> (bit % long) & 1 == 1)
}

fn is_touchscreen(input: &Path) -> bool {
    let has = |file, bit| fs::read_to_string(input.join(file)).is_ok_and(|map| has_bit(&map, bit));
    has("properties", INPUT_PROP_DIRECT) && has("capabilities/abs", ABS_MT_POSITION_X)
}

pub fn has_touchscreen() -> bool {
    let inputs = fs::read_dir("/sys/class/input").into_iter().flatten();
    inputs.flatten().any(|input| is_touchscreen(&input.path()))
}

#[cfg(test)]
#[cfg(target_pointer_width = "64")]
mod tests {
    use super::*;

    #[test]
    fn a_touchscreen_is_told_from_a_touchpad() {
        let dir = std::env::temp_dir().join(format!("webxy-vaultd-touch-{}", std::process::id()));
        fs::create_dir_all(dir.join("capabilities")).unwrap();
        for (properties, abs, touch) in [
            ("0", "260800000000003", false),
            ("2", "260800000000003", true),
            ("5", "2e0800000000003", false),
            ("2", "3", false),
        ] {
            fs::write(dir.join("properties"), format!("{properties}\n")).unwrap();
            fs::write(dir.join("capabilities/abs"), format!("{abs}\n")).unwrap();
            assert_eq!(is_touchscreen(&dir), touch, "{properties} {abs}");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
