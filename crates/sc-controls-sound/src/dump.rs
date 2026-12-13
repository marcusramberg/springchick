//! What `pw-dump --monitor` has said so far. It writes a JSON array of
//! objects at a time: all of them first, then each object again when it
//! changes, `{"id": n, "info": null}` when it goes, and of a metadata object
//! only the keys that changed. [`Lines`] gathers its lines into arrays and
//! [`Dump`] keeps the objects as they stand.

use std::collections::BTreeMap;

use serde_json::Value;

/// pw-dump's lines, gathered into the arrays it writes. Each array starts
/// with a line `[` and ends with a line `]`, and nothing inside is at the
/// start of a line.
#[derive(Default)]
pub struct Lines {
    text: String,
}

impl Lines {
    /// One more line. A whole array when it ends one, or `None` while it
    /// doesn't, or when what came was not JSON.
    pub fn push(&mut self, line: &str) -> Option<Value> {
        if self.text.is_empty() && line != "[" {
            return None;
        }
        self.text.push_str(line);
        self.text.push('\n');
        if line != "]" {
            return None;
        }
        let text = std::mem::take(&mut self.text);
        serde_json::from_str(&text).ok()
    }
}

/// Reads pw-dump's arrays from `input` until it ends, handing each to
/// `each`, which says whether to go on. A name any client set can be
/// anything, so bytes that aren't UTF-8 are read as the replacement
/// character rather than ending the read. False when `each` stopped it.
pub fn batches(mut input: impl std::io::BufRead, mut each: impl FnMut(Value) -> bool) -> bool {
    let mut lines = Lines::default();
    let mut line = Vec::new();
    loop {
        line.clear();
        match input.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return true,
            Ok(_) => {}
        }
        let text = String::from_utf8_lossy(&line);
        let text = text.trim_end_matches(['\n', '\r']);
        if let Some(batch) = lines.push(text) {
            if !each(batch) {
                return false;
            }
        }
    }
}

/// PipeWire's objects by id, as pw-dump last had each.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Dump {
    objects: BTreeMap<u64, Value>,
}

const METADATA: &str = "PipeWire:Interface:Metadata";

impl Dump {
    /// Takes in one array pw-dump wrote.
    pub fn apply(&mut self, batch: Value) {
        let Value::Array(objects) = batch else {
            return;
        };
        for object in objects {
            let Some(id) = object.get("id").and_then(Value::as_u64) else {
                continue;
            };
            if object.get("info").is_some_and(Value::is_null) {
                self.objects.remove(&id);
                continue;
            }
            match self.objects.get_mut(&id) {
                Some(known) => merge(known, object),
                None => {
                    self.objects.insert(id, object);
                }
            }
        }
    }

    pub fn objects(&self) -> impl Iterator<Item = &Value> {
        self.objects.values()
    }

    pub fn get(&self, id: u64) -> Option<&Value> {
        self.objects.get(&id)
    }
}

/// An object written again: whatever it says now replaces what it said,
/// but a metadata object's keys are each news of their own.
fn merge(known: &mut Value, news: Value) {
    let Value::Object(news) = news else {
        return;
    };
    let metadata = known.get("type").and_then(Value::as_str) == Some(METADATA);
    let Some(known) = known.as_object_mut() else {
        return;
    };
    for (field, value) in news {
        match (field.as_str(), value) {
            ("metadata", Value::Array(entries)) if metadata => {
                let list = known
                    .entry("metadata")
                    .or_insert_with(|| Value::Array(Vec::new()));
                if let Value::Array(list) = list {
                    keys(list, entries);
                }
            }
            (_, value) => {
                known.insert(field, value);
            }
        }
    }
}

/// A metadata object's changed keys, into the keys it had: a key with a
/// null value has gone, and no keys at all is all of them cleared.
fn keys(list: &mut Vec<Value>, entries: Vec<Value>) {
    if entries.is_empty() {
        list.clear();
        return;
    }
    let of = |entry: &Value| (entry.get("subject").cloned(), entry.get("key").cloned());
    for entry in entries {
        list.retain(|known| of(known) != of(&entry));
        if !entry.get("value").is_none_or(Value::is_null) {
            list.push(entry);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn lines_are_gathered_into_the_arrays_pw_dump_writes() {
        let mut lines = Lines::default();
        // Whatever comes before an array is not one.
        assert_eq!(lines.push("pw-dump: warning"), None);
        assert_eq!(lines.push("["), None);
        assert_eq!(lines.push("  {"), None);
        assert_eq!(lines.push("    \"id\": 60,"), None);
        assert_eq!(lines.push("    \"info\": null"), None);
        assert_eq!(lines.push("  }"), None);
        assert_eq!(lines.push("]"), Some(json!([{"id": 60, "info": null}])));
        assert_eq!(lines.push("["), None);
        assert_eq!(lines.push("]"), Some(json!([])));
        // A broken array is dropped, and the next one is read.
        for line in ["[", "  {", "]"] {
            assert_eq!(lines.push(line), None);
        }
        assert_eq!(lines.push("["), None);
        assert_eq!(lines.push("  {\"id\": 1}"), None);
        assert_eq!(lines.push("]"), Some(json!([{"id": 1}])));
    }

    #[test]
    fn a_name_that_is_not_utf8_doesn_t_stop_the_reading() {
        let mut text = b"[\n  {\"id\": 1, \"name\": \"bad \xff\xfe name\"}\n]\n".to_vec();
        text.extend_from_slice(b"[\n  {\"id\": 2}\n]\n");
        let mut got = Vec::new();
        let went_on = batches(std::io::Cursor::new(text), |batch| {
            got.push(batch);
            true
        });
        assert!(went_on);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0][0]["name"], "bad \u{fffd}\u{fffd} name");
        assert_eq!(got[1], json!([{"id": 2}]));
        // Told to stop, it stops.
        let two = b"[\n]\n[\n]\n".to_vec();
        let mut seen = 0;
        assert!(!batches(std::io::Cursor::new(two), |_| {
            seen += 1;
            false
        }));
        assert_eq!(seen, 1);
    }

    #[test]
    fn an_object_written_again_replaces_itself_and_one_gone_goes() {
        let mut dump = Dump::default();
        dump.apply(json!([
            {"id": 23, "type": "PipeWire:Interface:Node", "info": {"state": "suspended"}},
            {"id": 24, "type": "PipeWire:Interface:Node", "info": {"state": "idle"}},
            {"type": "no id: not an object of PipeWire's"}
        ]));
        assert_eq!(dump.objects().count(), 2);
        dump.apply(
            json!([{"id": 23, "type": "PipeWire:Interface:Node", "info": {"state": "running"}}]),
        );
        assert_eq!(dump.get(23).unwrap()["info"]["state"], "running");
        dump.apply(json!([{"id": 24, "info": null}]));
        assert!(dump.get(24).is_none());
        // What isn't an array changes nothing.
        let before = dump.clone();
        dump.apply(json!({"id": 23, "info": null}));
        assert_eq!(dump, before);
    }

    #[test]
    fn a_metadata_object_says_only_the_keys_that_changed() {
        let default = |entries: Value| json!([{"id": 33, "type": METADATA, "props": {"metadata.name": "default"}, "metadata": entries}]);
        let sink = |name: &str| json!({"subject": 0, "key": "default.audio.sink", "type": "Spa:String:JSON", "value": {"name": name}});
        let source = json!({"subject": 0, "key": "default.audio.source", "value": {"name": "mic"}});
        let mut dump = Dump::default();
        dump.apply(default(json!([sink("speakers"), source])));
        dump.apply(json!([{"id": 33, "props": {"metadata.name": "default"}, "metadata": [sink("headphones")]}]));
        let entries = |dump: &Dump| {
            dump.get(33).unwrap()["metadata"]
                .as_array()
                .unwrap()
                .clone()
        };
        assert_eq!(entries(&dump).len(), 2);
        assert!(entries(&dump).contains(&sink("headphones")));
        assert!(!entries(&dump).contains(&sink("speakers")));
        // A key with no value has gone.
        dump.apply(json!([{"id": 33, "metadata": [{"subject": 0, "key": "default.audio.source", "value": null}]}]));
        assert_eq!(entries(&dump), [sink("headphones")]);
        // And none at all is every key cleared.
        dump.apply(json!([{"id": 33, "metadata": []}]));
        assert!(entries(&dump).is_empty());
    }
}
