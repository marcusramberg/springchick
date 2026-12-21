//! Reading what `session.view` returns. Pure.

use serde_json::Value;

use crate::proto::terminal::CREATOR;

#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub id: String,
    pub label: String,
    /// The block it is stacked directly under, as the lower part of a
    /// split in the vertical direction; `None` at the top of its column.
    pub over: Option<String>,
}

/// The session's terminal blocks in reading order: window by window, each
/// layout's splits first side first, then any block no layout places.
/// Each names the one it is stacked under, if any ([`columns`]).
pub fn terminals(view: &Value) -> Vec<Block> {
    let mut found = Vec::new();
    let layers = view["windows"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|window| window["layers"].as_array().into_iter().flatten());
    for layer in layers {
        let mut columns = columns(&layer["layout"]);
        let blocks = layer["blocks"].as_array().map_or(&[][..], Vec::as_slice);
        let unplaced = blocks.iter().filter_map(|b| b["block_id"].as_str());
        columns.extend(unplaced.map(|id| vec![id]));
        for column in columns {
            // The first of a column that is shown leads it.
            let mut over = None;
            for id in column {
                let about = blocks.iter().find(|b| b["block_id"] == id);
                let terminal = about.is_some_and(|b| b["creator_name"] == CREATOR);
                if terminal && !found.iter().any(|b: &Block| b.id == id) {
                    found.push(Block {
                        id: id.to_owned(),
                        label: about.unwrap()["label"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned(),
                        over: over.replace(id.to_owned()),
                    });
                }
            }
        }
    }
    found
}

/// A layout as columns of stacks, each top to bottom, in reading order. A
/// split in the horizontal direction puts its sides side by side, as
/// columns. One in the vertical direction stacks them in one column, when
/// each side is a single column; a side that is itself side by side has no
/// place in a stack, and both sides stay columns.
pub fn columns(layout: &Value) -> Vec<Vec<&str>> {
    if let Some(id) = layout["block_id"].as_str() {
        return vec![vec![id]];
    }
    let split = &layout["split"];
    if !split.is_object() {
        return Vec::new();
    }
    let (mut before, mut after) = (columns(&split["before"]), columns(&split["after"]));
    let stacks = split["direction"] == "vertical" && before.len() == 1 && after.len() == 1;
    if stacks {
        before[0].append(&mut after[0]);
    } else {
        before.append(&mut after);
    }
    before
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

/// The window that comes after `window` in the session's order.
pub fn window_after(view: &Value, window: &str) -> Option<String> {
    let windows = view["windows"].as_array()?;
    let at = windows.iter().position(|w| w["window_id"] == window)?;
    windows.get(at + 1)?["window_id"]
        .as_str()
        .map(str::to_owned)
}

/// The windows of `blocks`, each once, in the order of `blocks`; `None`
/// when the session already has them in that order.
pub fn reordered(view: &Value, blocks: &[String]) -> Option<Vec<String>> {
    let mut wanted: Vec<String> = Vec::new();
    for block in blocks {
        if let Some((window, _)) = window_of(view, block) {
            if !wanted.contains(&window) {
                wanted.push(window);
            }
        }
    }
    let now: Vec<&str> = view["windows"]
        .as_array()?
        .iter()
        .filter_map(|w| w["window_id"].as_str())
        .filter(|w| wanted.iter().any(|x| x == w))
        .collect();
    (now != wanted).then_some(wanted)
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn windows_are_reordered_only_when_out_of_order() {
        let window = |id: &str, blocks: &[&str]| {
            let blocks: Vec<Value> = blocks.iter().map(|b| json!({"block_id": b})).collect();
            json!({"window_id": id, "layers": [{"blocks": blocks}]})
        };
        let view = json!({"windows": [
            window("w1", &["a", "b"]),
            window("w2", &["c"]),
            window("w3", &["d"]),
        ]});
        let blocks = |ids: &[&str]| ids.iter().map(|b| b.to_string()).collect::<Vec<_>>();
        assert_eq!(reordered(&view, &blocks(&["a", "b", "d"])), None);
        assert_eq!(
            reordered(&view, &blocks(&["d", "b", "a", "c"])),
            Some(vec!["w3".into(), "w1".into(), "w2".into()])
        );
        assert_eq!(reordered(&view, &blocks(&["zz"])), None);
    }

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

    fn leaf(id: &str) -> Value {
        json!({"block_id": id})
    }

    fn split(direction: &str, before: Value, after: Value) -> Value {
        json!({"split": {"split_id": "split:x", "direction": direction, "ratio": 0.5,
            "before": before, "after": after}})
    }

    #[test]
    fn a_vertical_split_is_a_stack_and_a_horizontal_one_columns() {
        // As a 1.0.2 server sends a layout, cut down.
        let side = split("horizontal", leaf("a"), leaf("b"));
        assert_eq!(columns(&side), [vec!["a"], vec!["b"]]);
        let stack = split("vertical", leaf("a"), leaf("b"));
        assert_eq!(columns(&stack), [vec!["a", "b"]]);
        assert_eq!(columns(&leaf("a")), [vec!["a"]]);
        assert!(columns(&json!(null)).is_empty());
    }

    #[test]
    fn nested_splits_become_columns_of_stacks() {
        // a | (b / c / d) | e
        let stack = split(
            "vertical",
            leaf("b"),
            split("vertical", leaf("c"), leaf("d")),
        );
        let row = split(
            "horizontal",
            leaf("a"),
            split("horizontal", stack, leaf("e")),
        );
        assert_eq!(columns(&row), [vec!["a"], vec!["b", "c", "d"], vec!["e"]]);
        // (a / b) over (c / d) is one stack of four.
        let both = split(
            "vertical",
            split("vertical", leaf("a"), leaf("b")),
            split("vertical", leaf("c"), leaf("d")),
        );
        assert_eq!(columns(&both), [vec!["a", "b", "c", "d"]]);
    }

    #[test]
    fn a_stack_holds_no_side_by_side_split() {
        // a over (b | c): the lower half is two columns, so all three are.
        let lower = split("horizontal", leaf("b"), leaf("c"));
        let tree = split("vertical", leaf("a"), lower.clone());
        assert_eq!(columns(&tree), [vec!["a"], vec!["b"], vec!["c"]]);
        // And beside another column the order is still the reading order.
        let row = split("horizontal", tree, split("vertical", leaf("d"), leaf("e")));
        assert_eq!(
            columns(&row),
            [vec!["a"], vec!["b"], vec!["c"], vec!["d", "e"]]
        );
        let tree = split("vertical", lower, leaf("a"));
        assert_eq!(columns(&tree), [vec!["b"], vec!["c"], vec!["a"]]);
    }

    #[test]
    fn terminals_name_the_block_each_is_stacked_under() {
        let block =
            |id: &str, creator: &str| json!({"block_id": id, "label": id, "creator_name": creator});
        let fs = "com.superlogical.fs";
        let view = json!({"windows": [
            {"layers": [{
                "kind": "tiled",
                // a | (files / b / c), files not a terminal.
                "layout": split("horizontal", leaf("a"),
                    split("vertical", leaf("files"), split("vertical", leaf("b"), leaf("c")))),
                "blocks": [block("a", CREATOR), block("b", CREATOR), block("c", CREATOR),
                    block("files", fs), block("loose", CREATOR)],
            }]},
            {"layers": [{"layout": split("vertical", leaf("d"), leaf("e")),
                "blocks": [block("d", CREATOR), block("e", CREATOR)]}]},
        ]});
        let seen: Vec<(String, Option<String>)> = terminals(&view)
            .into_iter()
            .map(|b| (b.id, b.over))
            .collect();
        let expect = [
            ("a", None),
            ("b", None),
            ("c", Some("b")),
            ("loose", None),
            ("d", None),
            ("e", Some("d")),
        ];
        let expect: Vec<(String, Option<String>)> = expect
            .iter()
            .map(|(id, over)| ((*id).to_owned(), over.map(str::to_owned)))
            .collect();
        assert_eq!(
            seen, expect,
            "b leads its column: what is over it is not shown"
        );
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
        assert_eq!(window_after(&view, "w1"), Some("w2".into()));
        assert_eq!(window_after(&view, "w2"), None);
        assert_eq!(window_after(&view, "w9"), None);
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
