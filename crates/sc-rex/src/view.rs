//! Reading what `session.view` returns. Pure.

use serde_json::Value;

use crate::proto::{files, terminal, wayland, web};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Kind {
    #[default]
    Terminal,
    /// What is drawn as a terminal is and is none, such as Rex's file
    /// browser: its creator.
    Screen(String),
    Web,
    /// A window of an app that runs on some desktop.
    Wayland,
    /// What stands for such a window where it is not, or is no more. Its
    /// block is the window's own.
    Placeholder,
}

impl Kind {
    /// As a server describes the block: by the first `ui` we know, else, where
    /// the server is too old to say one, by who made it.
    pub fn of(about: &Value) -> Option<Kind> {
        let creator = about["creator_name"].as_str()?;
        // Its `ui` is that of what stands for the window elsewhere.
        if creator == wayland::CREATOR {
            return Some(Kind::Wayland);
        }
        let shown = |ui: &str| match ui {
            terminal::UI if creator == terminal::CREATOR => Some(Kind::Terminal),
            terminal::UI => Some(Kind::Screen(creator.to_owned())),
            web::CREATOR => Some(Kind::Web),
            _ => None,
        };
        // Shown, a block that nothing will draw again can be closed.
        let left = || left(about).then(|| Kind::Screen(creator.to_owned()));
        match about["ui"].as_array() {
            Some(ui) if ui.is_empty() => None,
            Some(ui) => ui
                .iter()
                .filter_map(Value::as_str)
                .find_map(shown)
                .or_else(left),
            None if creator == terminal::CREATOR => Some(Kind::Terminal),
            None => shown(creator),
        }
    }

    /// Whose methods a block of the kind answers.
    pub fn creator(&self) -> &str {
        match self {
            Kind::Terminal => terminal::CREATOR,
            Kind::Screen(creator) => creator,
            Kind::Web => web::CREATOR,
            Kind::Wayland | Kind::Placeholder => wayland::CREATOR,
        }
    }

    /// Whether what a window shows is the server's, so that any client can
    /// open one on the block. A Wayland window is its own desktop's alone.
    pub fn portable(&self) -> bool {
        *self != Kind::Wayland
    }
}

/// Whether the block's server no longer has what made it. One whose maker is
/// starting, or crashed and starts again, comes back within seconds.
fn left(about: &Value) -> bool {
    const LEFT: [&str; 3] = ["creator_missing", "plugin_removed", "plugin_disabled"];
    let reason = about["availability"]["reason"].as_str();
    reason.is_some_and(|reason| LEFT.contains(&reason))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub id: String,
    pub label: String,
    pub kind: Kind,
    /// The block it is stacked directly under, as the lower part of a
    /// split in the vertical direction; `None` at the top of its column.
    pub over: Option<String>,
    /// It shares its Rex window with no other block that is shown.
    pub alone: bool,
}

/// A block whose creator is down (`availability`) comes back by itself under
/// the same id.
pub fn blocks(view: &Value) -> Vec<Block> {
    let mut found = Vec::new();
    let windows = view["windows"].as_array().into_iter().flatten();
    let layers = windows.flat_map(|window| {
        let layers = window["layers"].as_array().map_or(&[][..], Vec::as_slice);
        let held = |layer: &Value| {
            let blocks = layer["blocks"].as_array().into_iter().flatten();
            blocks.filter_map(Kind::of).count()
        };
        let alone = layers.iter().map(held).sum::<usize>() == 1;
        layers.iter().map(move |layer| (layer, alone))
    });
    for (layer, alone) in layers {
        let mut columns = columns(&layer["layout"]);
        let blocks = layer["blocks"].as_array().map_or(&[][..], Vec::as_slice);
        let unplaced = blocks.iter().filter_map(|b| b["block_id"].as_str());
        columns.extend(unplaced.map(|id| vec![id]));
        for column in columns {
            // The first of a column that is shown leads it.
            let mut over = None;
            for id in column {
                let about = blocks.iter().find(|b| b["block_id"] == id);
                let kind = about.and_then(Kind::of);
                let (Some(about), Some(kind)) = (about, kind) else {
                    continue;
                };
                if !found.iter().any(|b: &Block| b.id == id) {
                    found.push(Block {
                        id: id.to_owned(),
                        label: about["label"].as_str().unwrap_or_default().to_owned(),
                        kind,
                        over: over.replace(id.to_owned()),
                        alone,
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

/// The label of a block that holds a new window open until another is in it.
pub const HOLDER: &str = "springchick holder";

pub fn is_holder(block: &Value) -> bool {
    block["flavor"] == files::FLAVOR && block["label"] == HOLDER
}

/// Every block in the windows of a view, as the server describes it.
pub fn placed(view: &Value) -> impl Iterator<Item = &Value> {
    let windows = view["windows"].as_array().into_iter().flatten();
    let layers = windows.flat_map(|window| window["layers"].as_array().into_iter().flatten());
    layers.flat_map(|layer| layer["blocks"].as_array().into_iter().flatten())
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::terminal::CREATOR;
    use serde_json::json;

    /// As a 1.0.2 server sent it.
    const BESIDE: &str = include_str!("fixtures/view_terminal_and_page.json");
    const SHELL: &str = "block:01a29edf-fada-745b-a034-bab6a434571c";
    const PAGE: &str = "block:01a29ee3-1cd8-7760-b5fb-1db967077d55";

    fn beside() -> Value {
        serde_json::from_str(BESIDE).unwrap()
    }

    fn seen(view: &Value) -> Vec<(String, Kind, Option<String>)> {
        let all = blocks(view).into_iter();
        all.map(|b| (b.id, b.kind, b.over)).collect()
    }

    #[test]
    fn a_page_beside_a_terminal_is_a_block_of_its_own_kind() {
        let view = beside();
        assert_eq!(
            seen(&view),
            [
                (SHELL.to_owned(), Kind::Terminal, None),
                (PAGE.to_owned(), Kind::Web, None)
            ]
        );
        assert_eq!(blocks(&view)[1].label, "page");
    }

    #[test]
    fn a_page_stacks_with_a_terminal_as_a_terminal_does() {
        let mut view = beside();
        let layer = &mut view["windows"][0]["layers"][0];
        layer["layout"]["split"]["direction"] = "vertical".into();
        assert_eq!(
            seen(&view),
            [
                (SHELL.to_owned(), Kind::Terminal, None),
                (PAGE.to_owned(), Kind::Web, Some(SHELL.to_owned()))
            ]
        );
    }

    #[test]
    fn a_page_alone_is_a_session_s_one_block() {
        let mut view = beside();
        let layer = &mut view["windows"][0]["layers"][0];
        layer["layout"] = json!({"rect": [0, 0, 1, 1], "block_id": PAGE});
        layer["blocks"].as_array_mut().unwrap().remove(0);
        assert_eq!(seen(&view), [(PAGE.to_owned(), Kind::Web, None)]);
    }

    #[test]
    fn a_page_whose_creator_is_down_is_still_shown() {
        for state in ["unavailable", "starting"] {
            let mut view = beside();
            view["windows"][0]["layers"][0]["blocks"][1]["availability"] =
                json!({"state": state, "reason": "plugin_exited", "message": "the plugin exited"});
            assert_eq!(
                seen(&view)[1],
                (PAGE.to_owned(), Kind::Web, None),
                "{state}"
            );
        }
    }

    #[test]
    fn a_page_is_known_by_its_creator_with_or_without_a_ui() {
        let mut view = beside();
        view["windows"][0]["layers"][0]["blocks"][1]["ui"] = json!(["org.fjordxy.web"]);
        assert_eq!(seen(&view)[1].1, Kind::Web);
        let other = &mut view["windows"][0]["layers"][0]["blocks"][1];
        other["creator_name"] = "com.example.web".into();
        assert_eq!(seen(&view)[1].1, Kind::Web);
        view["windows"][0]["layers"][0]["blocks"][1]["ui"].take();
        assert_eq!(seen(&view).len(), 1);
    }

    fn kind(about: Value) -> Option<Kind> {
        Kind::of(&about)
    }

    #[test]
    fn whoever_made_a_block_with_a_terminal_s_ui_it_is_drawn_as_a_terminal() {
        let files = "com.superlogical.fs";
        let browser = kind(json!({"creator_name": files, "ui": ["terminal"]})).unwrap();
        assert_eq!(browser, Kind::Screen(files.into()));
        assert_eq!(browser.creator(), files);
        assert!(browser.portable());
        let shell = json!({"creator_name": CREATOR, "ui": ["terminal"]});
        assert_eq!(kind(shell), Some(Kind::Terminal));
    }

    #[test]
    fn a_block_is_shown_by_the_first_ui_we_know() {
        let ui = |ui: &[&str]| kind(json!({"creator_name": "com.example", "ui": ui}));
        let screen = Kind::Screen("com.example".into());
        assert_eq!(ui(&["terminal", "org.fjordxy.web"]), Some(screen));
        let page = ui(&["com.example.new", "org.fjordxy.web", "terminal"]);
        assert_eq!(page, Some(Kind::Web));
    }

    #[test]
    fn a_block_with_no_ui_we_know_is_not_shown() {
        // What `verbs::own_window` holds a window open with.
        let holder = json!({"creator_name": "com.superlogical.fs"});
        assert_eq!(kind(holder), None);
        let new = json!({"creator_name": CREATOR, "ui": ["com.example.new"]});
        assert_eq!(kind(new), None);
    }

    #[test]
    fn a_block_whose_maker_is_gone_is_shown_unless_it_never_was() {
        let left = |ui: Value, reason: &str| {
            let out = json!({"state": "unavailable", "reason": reason});
            kind(json!({"creator_name": "com.example", "ui": ui, "availability": out}))
        };
        let new = || json!(["com.example.new"]);
        let screen = Some(Kind::Screen("com.example".into()));
        assert_eq!(left(new(), "creator_missing"), screen);
        assert_eq!(left(new(), "plugin_removed"), screen);
        assert_eq!(left(new(), "plugin_crashed"), None, "it starts again");
        assert_eq!(left(json!([]), "creator_missing"), None);
        assert_eq!(left(Value::Null, "creator_missing"), None);
    }

    #[test]
    fn a_block_of_an_app_s_window_is_that_whatever_its_ui() {
        let window = json!({"creator_name": "org.fjordxy.wayland", "ui": ["terminal"]});
        assert_eq!(kind(window), Some(Kind::Wayland));
    }

    #[test]
    fn an_app_s_window_is_the_one_kind_that_is_not_its_server_s_to_keep() {
        let mut view = beside();
        view["windows"][0]["layers"][0]["blocks"][1]["creator_name"] = "org.fjordxy.wayland".into();
        assert_eq!(seen(&view)[1], (PAGE.to_owned(), Kind::Wayland, None));
        assert!(!Kind::Wayland.portable());
        for kind in [Kind::Terminal, Kind::Web, Kind::Placeholder] {
            assert!(kind.portable());
        }
    }

    #[test]
    fn a_block_is_alone_only_when_no_layer_of_its_window_holds_another_that_is_shown() {
        let block = |id: &str| json!({"block_id": id, "creator_name": CREATOR});
        let layer = |id: &str| json!({"layout": {"block_id": id}, "blocks": [block(id)]});
        let holder = json!({"blocks": [{"block_id": "h", "creator_name": "com.superlogical.fs"}]});
        let view = json!({"windows": [
            {"layers": [layer("a")]},
            {"layers": [layer("b"), layer("floating")]},
            {"layers": [layer("c"), holder]},
        ]});
        let alone = |view: &Value| -> Vec<bool> { blocks(view).iter().map(|b| b.alone).collect() };
        assert_eq!(alone(&view), [true, false, false, true]);
        assert_eq!(alone(&beside()), [false, false]);
    }

    #[test]
    fn a_detached_page_is_in_no_view_and_one_no_layout_places_is_shown() {
        let mut view = beside();
        let layer = &mut view["windows"][0]["layers"][0];
        layer["layout"] = json!({"rect": [0, 0, 1, 1], "block_id": SHELL});
        layer["blocks"].as_array_mut().unwrap().remove(1);
        assert_eq!(seen(&view), [(SHELL.to_owned(), Kind::Terminal, None)]);
        let mut view = beside();
        let layer = &mut view["windows"][0]["layers"][0];
        layer["layout"] = json!({"rect": [0, 0, 1, 1], "block_id": SHELL});
        assert_eq!(
            seen(&view),
            [
                (SHELL.to_owned(), Kind::Terminal, None),
                (PAGE.to_owned(), Kind::Web, None)
            ]
        );
    }

    #[test]
    fn a_block_no_layout_places_comes_after_the_placed_ones() {
        let mut view = beside();
        let layer = &mut view["windows"][0]["layers"][0];
        assert_eq!(layer["blocks"][0]["block_id"], SHELL);
        layer["layout"] = json!({"rect": [0, 0, 1, 1], "block_id": PAGE});
        assert_eq!(
            seen(&view),
            [
                (PAGE.to_owned(), Kind::Web, None),
                (SHELL.to_owned(), Kind::Terminal, None)
            ]
        );
    }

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
    fn blocks_come_in_layout_order_and_only_of_known_kinds() {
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
        let ids: Vec<String> = blocks(&view).into_iter().map(|b| b.id).collect();
        assert_eq!(ids, ["b", "a", "c", "loose"]);
        assert_eq!(blocks(&json!({})), []);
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
    fn blocks_name_the_block_each_is_stacked_under() {
        let block =
            |id: &str, creator: &str| json!({"block_id": id, "label": id, "creator_name": creator});
        let fs = "com.superlogical.fs";
        let view = json!({"windows": [
            {"layers": [{
                "kind": "tiled",
                // a | (files / b / c), files of no known kind.
                "layout": split("horizontal", leaf("a"),
                    split("vertical", leaf("files"), split("vertical", leaf("b"), leaf("c")))),
                "blocks": [block("a", CREATOR), block("b", CREATOR), block("c", CREATOR),
                    block("files", fs), block("loose", CREATOR)],
            }]},
            {"layers": [{"layout": split("vertical", leaf("d"), leaf("e")),
                "blocks": [block("d", CREATOR), block("e", CREATOR)]}]},
        ]});
        let seen: Vec<(String, Option<String>)> =
            blocks(&view).into_iter().map(|b| (b.id, b.over)).collect();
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
}
