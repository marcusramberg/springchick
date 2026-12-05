//! App search ranking for the pull-down search app; the omnibar ranks its
//! rows with the same [`scored`].

use std::collections::HashMap;

use crate::{scored, AppEntry};
use sc_shell_model::{eff, AppStat, FrecencyStore};

/// The top `limit` apps whose name has `query`'s letters in order, best
/// [`scored`] first. An empty `query` matches every app alike, which leaves
/// decayed frecency to order them. Ties break on name.
pub fn rank(
    catalog: &HashMap<String, AppEntry>,
    frecency: &FrecencyStore,
    now: u64,
    query: &str,
    limit: usize,
) -> Vec<String> {
    let zero = AppStat::default();
    let mut matches: Vec<(&String, &AppEntry, f64)> = catalog
        .iter()
        .filter_map(|(id, e)| {
            let stat = frecency.apps.get(id).unwrap_or(&zero);
            Some((id, e, scored(query, &e.name, eff(stat, now))?.score))
        })
        .collect();

    matches.sort_by(|a, b| {
        b.2.partial_cmp(&a.2)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.name.to_lowercase().cmp(&b.1.name.to_lowercase()))
            .then_with(|| a.0.cmp(b.0))
    });

    matches
        .into_iter()
        .take(limit)
        .map(|(id, _, _)| id.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, name: &str) -> (String, AppEntry) {
        (
            id.to_string(),
            AppEntry {
                id: id.to_string(),
                name: name.to_string(),
                exec: "x".into(),
                ..Default::default()
            },
        )
    }

    fn catalog(items: &[(&str, &str)]) -> HashMap<String, AppEntry> {
        items.iter().map(|(id, name)| entry(id, name)).collect()
    }

    #[test]
    fn empty_query_orders_by_frecency_and_caps() {
        let cat = catalog(&[("a", "Alpha"), ("b", "Bravo"), ("c", "Charlie")]);
        let mut fr = FrecencyStore::default();
        fr.record_launch("b", 1000);
        fr.record_launch("b", 1000);
        fr.record_launch("c", 1000);
        assert_eq!(rank(&cat, &fr, 1000, "", 5), vec!["b", "c", "a"]);
        assert_eq!(rank(&cat, &fr, 1000, "", 2), vec!["b", "c"]);
    }

    #[test]
    fn a_query_keeps_names_with_its_letters_in_order_best_match_first() {
        let cat = catalog(&[("fx", "Firefox"), ("ff", "Foot"), ("gm", "GNOME Maps")]);
        let fr = FrecencyStore::default();
        assert_eq!(rank(&cat, &fr, 0, "FO", 8), vec!["ff", "fx"]);
        assert_eq!(rank(&cat, &fr, 0, "gm", 8), vec!["gm"]);
    }

    #[test]
    fn use_lifts_a_match_but_not_past_a_far_better_one() {
        let cat = catalog(&[("fx", "Firefox"), ("ff", "Foot"), ("pf", "Profiler")]);
        let mut fr = FrecencyStore::default();
        for _ in 0..3 {
            fr.record_launch("fx", 1000);
            fr.record_launch("pf", 1000);
        }
        assert_eq!(rank(&cat, &fr, 1000, "f", 8), vec!["fx", "ff", "pf"]);
    }

    #[test]
    fn tie_break_is_stable_by_name() {
        let cat = catalog(&[("z", "Zed"), ("a", "Able"), ("m", "Mid")]);
        let fr = FrecencyStore::default();
        assert_eq!(rank(&cat, &fr, 0, "", 5), vec!["a", "m", "z"]);
    }

    #[test]
    fn never_launched_apps_are_included() {
        let cat = catalog(&[("a", "Alpha")]);
        let fr = FrecencyStore::default();
        assert_eq!(rank(&cat, &fr, 0, "", 5), vec!["a"]);
        assert_eq!(rank(&cat, &fr, 0, "alp", 5), vec!["a"]);
    }
}
