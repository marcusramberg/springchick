//! Reading what `session.view` returns. Pure.

use serde_json::Value;

use crate::proto::terminal::CREATOR;

#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub id: String,
    pub label: String,
}

/// The session's terminal blocks in reading order: window by window, each
/// layout's splits first side first, then any block no layout places.
pub fn terminals(view: &Value) -> Vec<Block> {
    let mut found = Vec::new();
    let layers = view["windows"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|window| window["layers"].as_array().into_iter().flatten());
    for layer in layers {
        let mut ids = Vec::new();
        leaves(&layer["layout"], &mut ids);
        let blocks = layer["blocks"].as_array().map_or(&[][..], Vec::as_slice);
        ids.extend(blocks.iter().filter_map(|b| b["block_id"].as_str()));
        for id in ids {
            let about = blocks.iter().find(|b| b["block_id"] == id);
            let terminal = about.is_some_and(|b| b["creator_name"] == CREATOR);
            if terminal && !found.iter().any(|b: &Block| b.id == id) {
                found.push(Block {
                    id: id.to_owned(),
                    label: about.unwrap()["label"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                });
            }
        }
    }
    found
}

/// The window that holds `block`, and how many blocks that window holds.
pub fn window_of(view: &Value, block: &str) -> Option<(String, usize)> {
    view["windows"].as_array()?.iter().find_map(|window| {
        let layers = window["layers"].as_array().into_iter().flatten();
        let blocks = layers.flat_map(|layer| layer["blocks"].as_array().into_iter().flatten());
        let ids: Vec<&str> = blocks.filter_map(|b| b["block_id"].as_str()).collect();
        let id = window["window_id"].as_str()?;
        ids.contains(&block).then(|| (id.to_owned(), ids.len()))
    })
}

/// Whether `view` is session `id`'s own view and shows no window: what a
/// session is ended on. An answer of any other shape is not empty.
pub fn is_empty(view: &Value, id: &str) -> bool {
    let Some(about) = view.as_object() else {
        return false;
    };
    let absent = |key: &str| about.get(key).is_none_or(Value::is_null);
    let no_window = absent("windows") || view["windows"].as_array().is_some_and(Vec::is_empty);
    view["session_id"] == id && view["revision"].is_u64() && no_window && absent("active_window_id")
}

fn leaves<'a>(node: &'a Value, ids: &mut Vec<&'a str>) {
    if let Some(id) = node["block_id"].as_str() {
        ids.push(id);
    } else if node["split"].is_object() {
        leaves(&node["split"]["before"], ids);
        leaves(&node["split"]["after"], ids);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn blocks_come_in_layout_order_and_only_terminals() {
        let block =
            |id: &str, creator: &str| json!({"block_id": id, "label": id, "creator_name": creator});
        // As a 1.0.1 server sends it, cut down: the list is in creation
        // order, the layout says `b` was since moved in front of `a`.
        let view = json!({"windows": [
            {"layers": [{
                "kind": "tiled",
                "layout": {"split": {
                    "before": {"block_id": "b"},
                    "after": {"split": {"before": {"block_id": "a"}, "after": {"block_id": "files"}}},
                }},
                "blocks": [block("a", CREATOR), block("b", CREATOR), block("files", "com.superlogical.fs")],
            }]},
            {"layers": [{"layout": {"block_id": "c"}, "blocks": [block("c", CREATOR), block("loose", CREATOR)]}]},
        ]});
        let ids: Vec<String> = terminals(&view).into_iter().map(|b| b.id).collect();
        assert_eq!(ids, ["b", "a", "c", "loose"]);
        assert_eq!(terminals(&json!({})), []);
    }

    #[test]
    fn a_block_s_window_is_found_with_how_many_it_holds() {
        let view = json!({"windows": [
            {"window_id": "w1", "layers": [{"blocks": [{"block_id": "a"}, {"block_id": "b"}]}]},
            {"window_id": "w2", "layers": [{"blocks": [{"block_id": "c"}]}, {"blocks": [{"block_id": "d"}]}]},
        ]});
        assert_eq!(window_of(&view, "b"), Some(("w1".into(), 2)));
        assert_eq!(window_of(&view, "d"), Some(("w2".into(), 2)));
        assert_eq!(window_of(&view, "e"), None);
    }

    #[test]
    fn only_a_session_s_own_view_with_no_window_is_empty() {
        let view = |more: Value| {
            let mut view =
                json!({"revision": 10000000009u64, "session_id": "session:a", "label": "music"});
            view.as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            view
        };
        let empty = |view: &Value| is_empty(view, "session:a");
        assert!(empty(&view(json!({}))));
        assert!(empty(&view(json!({"windows": null}))));
        assert!(empty(&view(
            json!({"windows": [], "active_window_id": null})
        )));

        let window = json!([{"window_id": "w1", "layers": []}]);
        assert!(!empty(&view(
            json!({"windows": window, "active_window_id": "w1"})
        )));
        assert!(!empty(&view(json!({"windows": window}))));
        assert!(!empty(&view(json!({"active_window_id": "w1"}))));
        assert!(!empty(&view(json!({"windows": {"w1": {}}}))));
        assert!(!empty(&view(json!({"windows": "none"}))));

        assert!(!empty(&json!({})));
        assert!(!empty(&json!({"windows": []})));
        assert!(!empty(&json!({"session_id": "session:a"})));
        assert!(!empty(&json!({"session_id": "session:a", "revision": "9"})));
        assert!(!empty(&json!({"session_id": null, "revision": 9})));
        assert!(!is_empty(&view(json!({})), "session:b"));
        for other in [json!(null), json!([]), json!("ok"), json!(true), json!(0)] {
            assert!(!empty(&other));
        }
    }
}
