use skia_safe::{FontMgr, FontStyle, Typeface};

/// The face in `bytes`, else the system's `generic` family, else any face it has.
pub fn typeface(bytes: &[u8], generic: &str) -> Option<Typeface> {
    let mgr = FontMgr::default();
    mgr.new_from_bytes(bytes, None)
        .or_else(|| mgr.match_family_style(generic, FontStyle::normal()))
        .or_else(|| mgr.legacy_make_typeface(None, FontStyle::normal()))
}

#[cfg(test)]
mod tests {
    use super::typeface;
    use crate::{INTER, INTER_SEMIBOLD, PLEX_MONO};

    #[test]
    fn the_built_in_faces_load_as_themselves() {
        let family = |bytes| typeface(bytes, "sans-serif").unwrap().family_name();
        assert_eq!(family(INTER), "Inter");
        assert_eq!(family(INTER_SEMIBOLD), "Inter");
        assert_eq!(family(PLEX_MONO), "IBM Plex Mono");
    }
}
